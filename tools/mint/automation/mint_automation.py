"""Explicitly attach to a Windows Mint profile and review terminal actions."""

import argparse
import ctypes
from ctypes import wintypes
from contextlib import contextmanager, nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time


MINT = Path(__file__).resolve().parent.parent


def _flavor(root):
    manifest = root / "mint-package.json"
    if not manifest.is_file():
        return "debug"
    profile = json.loads(manifest.read_text(encoding="utf-8-sig")).get("profile")
    if profile not in ("dev", "release"):
        raise ValueError("Unrecognized Mint package profile")
    return "release" if profile == "release" else "debug"


FLAVOR = _flavor(MINT.parents[1])
TERN = MINT.parents[1] / "target" / FLAVOR / "tern.exe"
LUAU = MINT / "luau" / "target" / FLAVOR / "mint-luau.exe"


class Refused(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise Refused(message)


def _object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate JSON key")
    return result


def _invoke(program, *args, env=None):
    """Run a trusted local program. Never relay the command line or stderr on failure."""
    try:
        result = subprocess.run(
            [program, *args], env=env, timeout=8, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=True,
            creationflags=subprocess.CREATE_NO_WINDOW,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        raise Refused(f"{program.name} failed ({type(exc).__name__})") from None
    require(len(result.stdout) <= 4 * 1024 * 1024, "CLI output too large")
    return json.loads(result.stdout.decode("utf-8-sig"), object_pairs_hook=_object)


def load_plan(path, *, luau=None):
    with Path(path).open("rb") as source:
        data = source.read(65537)
    require(len(data) <= 65536, "Plan exceeds 64 KiB")
    plan = json.loads(data.decode("utf-8-sig"), object_pairs_hook=_object)
    if luau is not None:
        require(isinstance(plan, dict) and plan.get("steps") == [], "Luau requires empty steps")
        plan["steps"] = _invoke(LUAU, Path(luau).resolve(strict=True))
    return plan


def _id(value):
    return type(value) is int and 0 < value < 2**64


def _text(value):
    return isinstance(value, str) and value.isprintable() and 0 < len(value.encode()) <= 1024


def _validate(plan, profile):
    require(isinstance(plan, dict) and set(plan) <= {
        "version", "profile", "session", "blocks", "snippets", "steps"
    }, "Unexpected plan fields")
    require(type(plan.get("version")) is int and plan["version"] == 1, "Expected version 1")
    require(plan.get("profile") == profile, "Profile mismatch")
    session, blocks = plan.get("session"), plan.get("blocks")
    require(isinstance(session, dict) and set(session) == {"id", "name"}
            and _id(session["id"]) and _text(session["name"]), "Invalid session")
    require(isinstance(blocks, list) and 1 <= len(blocks) <= 16 and all(map(_id, blocks))
            and len(set(blocks)) == len(blocks), "Expected 1-16 distinct integer block IDs")
    snippets = plan.get("snippets", {})
    require(isinstance(snippets, dict) and len(snippets) <= 64
            and all(_text(k) and _text(v) for k, v in snippets.items()), "Invalid snippets")
    steps = plan.get("steps")
    require(isinstance(steps, list) and 1 <= len(steps) <= 32, "Expected 1-32 steps")
    actions = []
    for step in steps:
        if step == {"op": "capture"}:
            actions.append({"op": "capture"})
            continue
        require(isinstance(step, dict) and step.get("op") in ("send", "snippet"), "Unknown action")
        key = "name" if step["op"] == "snippet" else "text"
        require(set(step) <= {"op", key, "enter"} and _text(step.get(key))
                and type(step.get("enter", False)) is bool, "Invalid action or unsafe text")
        text = snippets.get(step[key]) if key == "name" else step[key]
        require(text is not None, "Unknown snippet")
        actions.append({**step, "text": text, "enter": step.get("enter", False)})
    return actions


# An exclusive writer creates this Windows event. A second caller can only
# signal it to request a stop at the next boundary. No stale lock after exit.
@contextmanager
def _control(socket, *, takeover=False):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateEventW.argtypes = [ctypes.c_void_p, wintypes.BOOL, wintypes.BOOL, wintypes.LPCWSTR]
    kernel.CreateEventW.restype = wintypes.HANDLE
    kernel.SetEvent.argtypes = kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    name = "Global\\MintAutomation-" + hashlib.sha256(socket.encode()).hexdigest()
    handle = kernel.CreateEventW(None, True, False, name)
    exists = ctypes.get_last_error() == 183  # ERROR_ALREADY_EXISTS
    require(handle, "Cannot open the writer event")
    try:
        if takeover:
            require(exists and kernel.SetEvent(handle), "No active cooperative writer")
        else:
            require(not exists, "Writer busy. Request takeover and review a fresh preview")
        yield lambda: kernel.WaitForSingleObject(handle, 0) != 258  # WAIT_TIMEOUT
    finally:
        kernel.CloseHandle(handle)


def _profile(name):
    require(re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,39}", name), "Invalid lowercase profile name")
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    env = dict(os.environ, MINT_SCRIPT=str(MINT / "Start-Mint.ps1"), MINT_NAME=name)
    return _invoke(shell, "-NoProfile", "-NonInteractive", "-Command",
                   "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); "
                   "& $env:MINT_SCRIPT -Profile $env:MINT_NAME -Describe | ConvertTo-Json -Compress",
                   env=env)


class Mint:
    """One explicit profile, always the first window. No daemon is started."""

    def __init__(self, profile, executable=TERN):
        desc = _profile(profile)
        self.profile = profile
        self.socket = desc["Socket"]
        require(desc["Profile"] == profile and self.socket.startswith(r"\\.\pipe\ternmint-")
                and self.socket.endswith(f"-{desc['Level']}-{profile}"), "Unexpected profile route")
        self.exe = Path(executable).resolve(strict=True)
        require(self.exe.suffix.lower() == ".exe", "Expected a trusted Tern executable")
        self.env = os.environ.copy()
        for key in ("TERN_PANE", "TERN_PANE_SOCKET", "TERN_WINDOW_KEY", "TERN_WINDOW_SOCKET",
                    "TERN_WINDOW_PANE", "TERN_IDENTITY"):
            self.env.pop(key, None)
        self.env.update(TERN_CONFIG_DIR=desc["Config"], TERN_DAEMON_SOCKET=self.socket)

    def _cli(self, *words):
        return _invoke(self.exe, *words, env=self.env)

    def targets(self):
        """Expose IDs and names only. Ignore detached, parked and sleeping blocks."""
        tree = self._cli("ls", "--json")
        return [
            {"session": {"id": s["id"], "name": s["name"]},
             "blocks": [b["id"] for tab in s["tabs"] for b in tab["blocks"]
                        if b["live"] and b["exited"] is None and not b["hibernated"]]}
            for s in tree["sessions"]
        ]

    def _check(self, session, blocks):
        match = [s for s in self.targets() if s["session"] == session]
        require(len(match) == 1 and all(match[0]["blocks"].count(b) == 1 for b in blocks),
                "Session changed or target missing, inactive or ambiguous")

    def _binding(self, session, block):
        result = self._cli("process", f"{session['id']}/{block}", "--json")
        child = result.get("child")
        require(result["pane"] == block and child and _id(child.get("pid")), "Missing terminal process")
        foreground = result.get("foreground")
        require(foreground and _id(foreground.get("pid")), "Foreground process unavailable")
        return {"pid": child["pid"], "name": child["name"], "foreground": foreground["pid"],
                "foreground_name": foreground["name"]}

    def takeover(self):
        with _control(self.socket, takeover=True):
            return {"profile": self.profile, "status": "stop_requested"}

    def run(self, plan, *, apply=None, cancel=None):
        """Preview by default. Apply only the exact previously reviewed expansion."""
        actions = _validate(plan, self.profile)
        session, blocks = dict(plan["session"]), list(plan["blocks"])
        self._check(session, blocks)
        bindings = {b: self._binding(session, b) for b in blocks}
        view = {"profile": self.profile, "session": session, "blocks": blocks,
                "processes": bindings, "actions": actions}
        binding = json.dumps([self.socket, str(self.exe), view], sort_keys=True).encode()
        approval = hashlib.sha256(binding).hexdigest()
        if apply is None:
            return {**view, "approval": approval}
        require(approval == apply, "Preview changed. Review the current targets and actions")
        writes = any(a["op"] != "capture" for a in actions)
        results = []
        failed = False
        deadline = time.monotonic() + 120
        with (_control(self.socket) if writes else nullcontext(lambda: False)) as stopping:
            for index, action in enumerate(actions):
                for block in blocks:
                    row = {"step": index, "block": block, "op": action["op"], "status": "skipped"}
                    results.append(row)
                    if failed:
                        continue
                    try:
                        require(not stopping() and not (cancel and cancel.is_set()), "Takeover requested")
                        self._check(session, blocks)
                        current = self._binding(session, block)
                        require(current["pid"] == bindings[block]["pid"], "Terminal process changed")
                        if action["op"] != "capture":
                            require(current == bindings[block], "Foreground process changed")
                        require(time.monotonic() < deadline and not stopping(), "Expired or revoked")
                        target = f"{session['id']}/{block}"
                        require(not (cancel and cancel.is_set()), "Stop requested")
                        if action["op"] == "capture":
                            reply = self._cli("capture", target, "--json")
                            require(reply["block"] == block, "Snapshot target mismatch")
                            text = reply["text"]
                            row.update(status="captured", text=text[:8192], truncated=len(text) > 8192)
                        else:
                            words = ["run", target] if action["enter"] else ["send", target, "text"]
                            row["status"] = "unknown"
                            reply = self._cli(*words, "--json", "--", action["text"])
                            require(reply["block"] == block, "Write acknowledgement mismatch")
                            row["status"] = "sent"
                    except (ValueError, TypeError, KeyError, OSError) as exc:
                        row["error"] = str(exc) if isinstance(exc, Refused) else "CLI response error"
                        failed = True
        return {"profile": self.profile, "session": session, "ok": not failed, "results": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--profile", required=True)
    parser.add_argument("--executable", type=Path, default=TERN)
    parser.add_argument("--luau", type=Path)
    parser.add_argument("plan", nargs="?", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--list", action="store_true")
    mode.add_argument("--takeover", action="store_true")
    mode.add_argument("--apply", metavar="APPROVAL")
    args = parser.parse_args()
    if (args.list or args.takeover) and (args.plan or args.luau):
        parser.error("Listing and takeover cannot run a plan")
    if not (args.list or args.takeover or args.plan):
        parser.error("Supply a plan, --list or --takeover")
    try:
        mint = Mint(args.profile, args.executable)
        if args.list:
            result = {"profile": mint.profile, "targets": mint.targets()}
        elif args.takeover:
            result = mint.takeover()
        else:
            result = mint.run(load_plan(args.plan, luau=args.luau), apply=args.apply)
    except (ValueError, TypeError, KeyError, OSError, RecursionError) as exc:
        print(json.dumps({"error": str(exc) if isinstance(exc, Refused) else type(exc).__name__}))
        return 2
    print(json.dumps(result, indent=2))
    return 0 if result.get("ok", True) else 1


if __name__ == "__main__":
    sys.exit(main())
