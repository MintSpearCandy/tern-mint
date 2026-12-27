"""Exercise a disposable profile. Never start, stop or inspect another daemon."""

import argparse
from copy import deepcopy
import json
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from threading import Event
import uuid

from mint_automation import LUAU, TERN, Mint, Refused, _control, _validate, load_plan


def refused(action):
    try:
        action()
    except Refused:
        return
    raise AssertionError("Action should have been rejected")


def exercise(mint, luau):
    def terminal(kind, name):
        return mint._cli("new", kind, str(name), "--json", "--", "cmd.exe", "/d", "/q")

    first = terminal("session", "demo")
    second = terminal("tab", first["session"])
    other = terminal("session", "other")
    blocks = [first["block"], second["block"]]
    session = {"id": first["session"], "name": "demo"}
    plan = {"version": 1, "profile": mint.profile, "session": session, "blocks": blocks,
            "snippets": {"hello": "echo mint-probe"}, "steps": [
                {"op": "snippet", "name": "hello", "enter": True}, {"op": "capture"}]}

    for bad in (
        {"blocks": [True]}, {"blocks": ["@focused"]}, {"blocks": [blocks[0], blocks[0]]},
        {"steps": [{"op": "send", "text": "abc\r"}]}, {"steps": [{"op": "exec"}]},
        {"steps": [{"op": "send", "text": "abc", "enter": 1}]},
        {"steps": [{"op": "snippet", "name": "absent"}]}, {"profile": "other"},
    ):
        refused(lambda: _validate({**plan, **bad}, mint.profile))

    # A launch can report the parent shell briefly before cmd.exe is in front.
    deadline = time.monotonic() + 15
    for block in blocks:
        while True:
            proc = mint._cli("process", str(block), "--json")
            if (proc.get("foreground") or {}).get("name", "").lower() == "cmd.exe":
                break
            if time.monotonic() > deadline:
                raise AssertionError("cmd.exe did not become the foreground process")
            time.sleep(0.1)
    preview = mint.run(plan)
    assert preview["actions"][0]["text"] == "echo mint-probe"
    assert not any("mint-probe" in mint._cli("capture", str(b), "--json")["text"] for b in blocks)
    refused(lambda: mint.run({**plan, "blocks": [blocks[0], other["block"]]}))
    refused(lambda: mint.run({**plan, "session": {**session, "name": "fake"}}))
    changed = deepcopy(plan)
    changed["snippets"]["hello"] = "echo changed"
    refused(lambda: mint.run(changed, apply=preview["approval"]))
    with _control(mint.socket) as stopping:
        refused(lambda: mint.run(plan, apply=preview["approval"]))
        assert not stopping()
        mint.takeover()
        assert stopping()
    refused(mint.takeover)

    cancel = Event()
    cancel.set()
    aborted = mint.run(plan, apply=preview["approval"], cancel=cancel)
    assert not aborted["ok"] and all(r["status"] == "skipped" for r in aborted["results"])
    assert not any("mint-probe" in mint._cli("capture", str(b), "--json")["text"] for b in blocks)
    report = mint.run(plan, apply=preview["approval"])
    assert report["ok"], report
    assert [r["status"] for r in report["results"]] == ["sent", "sent", "captured", "captured"]
    read = {**plan, "steps": [{"op": "capture"}]}
    report = mint.run(read, apply=mint.run(read)["approval"])
    assert all("mint-probe" in r["text"] for r in report["results"]), report
    assert "mint-probe" not in mint._cli("capture", str(other["block"]), "--json")["text"]

    check_cli(mint, plan, preview, luau, blocks)

    # Request handoff after a real, acknowledged write. The next target must stay untouched.
    class HandoffMint(Mint):
        def _cli(self, *words):
            result = super()._cli(*words)
            if words[0] == "send":
                mint.takeover()
            return result

    handoff = HandoffMint(mint.profile, mint.exe)
    literal = {**plan, "steps": [{"op": "send", "text": "--window literal-text"}]}
    partial = handoff.run(literal, apply=handoff.run(literal)["approval"])
    assert not partial["ok"] and [r["status"] for r in partial["results"]] == ["sent", "skipped"]
    assert "literal-text" in mint._cli("capture", str(blocks[0]), "--json")["text"]
    assert "literal-text" not in mint._cli("capture", str(blocks[1]), "--json")["text"]


def check_cli(mint, plan, preview, luau, blocks):
    with TemporaryDirectory() as folder:
        file = Path(folder) / "steps file.json"
        file.write_text('{"steps":[],"steps":[]}', encoding="utf8")
        refused(lambda: load_plan(file))
        file.write_text(json.dumps(plan), encoding="utf8")
        cmd = [sys.executable, "-B", str(Path(__file__).with_name("mint_automation.py")),
               "--profile", mint.profile, "--executable", str(mint.exe), str(file)]
        cli = json.loads(subprocess.check_output(cmd, timeout=20))
        assert cli["approval"] == preview["approval"]
        if luau:
            source = Path(folder) / "test.luau"
            source.write_text("mint.send('echo luau-probe', true)\nmint.capture()", encoding="utf8")
            refused(lambda: load_plan(file, luau=source))
            file.write_text(json.dumps({**plan, "steps": []}), encoding="utf8")
            cmd += ["--luau", str(source)]
            review = json.loads(subprocess.check_output(cmd, timeout=20))
            assert review["actions"][0]["text"] == "echo luau-probe"
            result = json.loads(subprocess.check_output(cmd + ["--apply", review["approval"]], timeout=30))
            assert result["ok"] and len(result["results"]) == 4, result
            assert all("luau-probe" in mint._cli("capture", str(b), "--json")["text"] for b in blocks)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--executable", type=Path, default=TERN)
    parser.add_argument("--luau", action="store_true")
    args = parser.parse_args()
    if not __debug__:
        raise RuntimeError("Run the test without -O")
    if args.luau and not LUAU.is_file():
        raise RuntimeError("Build mint-luau first")
    name = "qa-" + uuid.uuid4().hex
    mint = Mint(name, args.executable)
    root = Path(mint.env["TERN_CONFIG_DIR"])
    if root.exists() or root.name not in {f"user-{name}", f"admin-{name}"} or (
        root.parent.parts[-2:] != ("TernMint", "Profiles") or root.resolve() != root
    ):
        raise RuntimeError("Expected a new isolated profile")
    root.mkdir(parents=True)
    daemon = None
    try:
        daemon = subprocess.Popen([mint.exe, "daemon"], env=mint.env, stdin=subprocess.DEVNULL,
                                  creationflags=subprocess.CREATE_NO_WINDOW)
        deadline = time.monotonic() + 20
        while True:
            try:
                initial = mint.targets()
                break
            except Refused:
                if daemon.poll() is not None or time.monotonic() > deadline:
                    raise
                time.sleep(0.1)
        assert initial == [] and daemon.poll() is None
        exercise(mint, args.luau)
    finally:
        if daemon and daemon.poll() is None:
            try:
                subprocess.run([mint.exe, "daemon", "stop"], env=mint.env, timeout=8, check=True)
                daemon.wait(timeout=10)
            finally:
                if daemon.poll() is None:
                    daemon.kill()
                    daemon.wait()
        if root.resolve() == root:
            shutil.rmtree(root)
    print(f"PASS: two terminals, session isolation, approval, takeover, snapshots, CLI. Luau={args.luau}")


if __name__ == "__main__":
    main()
