# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Real ConPTY client + loopback SSH + WSL Ubuntu. No real accounts or repos.

--serve ABSOLUTE_NEW_JSON publishes a short-lived GUI fixture. Create its
'stop' sentinel to close it. Only a fixed test compiler can run. Requires
non-root Ubuntu with /usr/bin/git, Python 3.9+, and Git for Windows.
"""

import argparse
import asyncio
from contextlib import suppress
import json
from pathlib import Path
import secrets
import struct
import sys
import subprocess
import tempfile

import asyncssh

import checkout_fixture as data
from conpty_fixture import console

HERE = Path(__file__).resolve().parent
SOURCE = (HERE / "src/checkout/runner.py").read_bytes().replace(b"\r\n", b"\n")
BOOT = (f'import sys; n={len(SOURCE)}; s=sys.stdin.buffer.read(n); len(s)==n or '
        'sys.exit(125); exec(compile(s,"<mint-build>","exec"))')
# Only the disposable user's home lookup is simulated. No login shell,
# mounts, sudo, account changes or changes to the embedded runner.
TEST_BOOT = ("import os,pwd,types; pwd.getpwuid=lambda uid: "
             "types.SimpleNamespace(pw_dir=os.environ['HOME']); " + BOOT)


async def ubuntu(home, *args):
    pipe = asyncio.subprocess.PIPE
    return await asyncio.create_subprocess_exec(
        "wsl.exe", "-d", "Ubuntu", "--cd", "/tmp", "--exec", "/usr/bin/env", "-i",
        "HOME=" + home, "PATH=/usr/bin:/bin", "LANG=C.UTF-8",
        "/usr/bin/python3", "-I", "-S", "-u", *args,
        stdin=pipe, stdout=pipe, stderr=pipe, creationflags=subprocess.CREATE_NO_WINDOW)


def directory_id(path):
    """The same volume, file index and FILETIME used in native review."""
    import ctypes as c
    from ctypes import wintypes as w
    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.CreateFileW.argtypes = [w.LPCWSTR, w.DWORD, w.DWORD, c.c_void_p, w.DWORD, w.DWORD, w.HANDLE]
    kernel.CreateFileW.restype = w.HANDLE
    handle = kernel.CreateFileW(str(path), 0, 7, None, 3, 0x02200000, None)
    assert handle not in (None, w.HANDLE(-1).value)
    try:
        fields = (w.DWORD * 13)()
        if not kernel.GetFileInformationByHandle(w.HANDLE(handle), c.byref(fields)):
            raise c.WinError(c.get_last_error())
        return "".join(f"{fields[i]:08x}" for i in (7, 11, 12, 2, 1))
    finally:
        kernel.CloseHandle(w.HANDLE(handle))


def publish(path, obj):
    tmp = path.with_suffix(".part")
    tmp.write_text(json.dumps(obj, indent=2), encoding="utf8")
    tmp.replace(path)


class Service(asyncssh.SSHServer):
    def __init__(self, root):
        self.root = root
        self.remote = "/tmp/mint-checkout-" + secrets.token_hex(16)
        self.home = self.remote + "/home"
        self.base = self.remote + "/base"
        self.key = asyncssh.generate_private_key("ssh-ed25519")
        self.host = asyncssh.generate_private_key("ssh-ed25519")
        self.password = secrets.token_hex(12)
        self.status = root / "status.json"
        self.runs = []
        self.idle = asyncio.Event()
        self.idle.set()
        self.connections = 0
        self.corrupt = False
        self.tamper = False
        self.damage = None
        self.conflict = None
        self.handshake = None

    def begin_auth(self, username):
        self.connections += 1
        return True

    def public_key_auth_supported(self):
        return True

    def validate_public_key(self, username, key):
        return username == "one" and key == self.key.convert_to_public()

    def password_auth_supported(self):
        return True

    def validate_password(self, username, password):
        return username == "one" and password == self.password

    async def admin(self, operation, run_id="-"):
        proc = await ubuntu("/tmp", "-", self.remote, operation, run_id)
        out, err = await asyncio.wait_for(proc.communicate((HERE / "checkout_fixture.py").read_bytes()), 45)
        if proc.returncode:
            raise RuntimeError(err.decode(errors="replace")[-1500:])
        return json.loads(out)

    async def process(self, proc):
        if not self.idle.is_set() or proc.command != "python3 -I -S -u -c '" + BOOT + "'":
            proc.exit(126)
            return
        self.idle.clear()
        try:
            async with asyncio.timeout(90):
                await self.execute(proc)
        except Exception as e:
            print("Fixture stopped:", type(e).__name__, str(e)[:120], flush=True)
            proc.exit(126)
        finally:
            self.idle.set()

    async def execute(self, proc):
        if await proc.stdin.readexactly(len(SOURCE)) != SOURCE:
            raise ValueError("Only the embedded runner is supported")
        header = await proc.stdin.readexactly(72)
        p, m = struct.unpack(">II", header[64:])
        if p > 65536 or m > 1048576:
            raise ValueError("Frame too large")
        plan, manifest = await proc.stdin.readexactly(p), await proc.stdin.readexactly(m)
        cfg, package = json.loads(plan), json.loads(manifest)
        argv = cfg["argv"]
        if (cfg["base"] != self.base or argv[:len(data.ARGV)] != data.ARGV
                or any(r["path"] not in data.REPOS for r in package["repositories"])
                or any(f["path"] not in data.CHANGES for f in package["files"])):
            raise ValueError("Fixture-only paths and command required")
        if self.handshake is not None:
            # A mismatched readiness frame must not elicit file bytes or
            # a launch decision. Stop here without starting a worker.
            frame, received = self.handshake
            proc.stdout.write(frame + bytes(4))
            await proc.stdout.drain()
            received.set_result(await asyncio.wait_for(proc.stdin.read(1), 10))
            return
        run_id = cfg["run_id"]
        publish(self.status, dict(phase="running", run_id=run_id))
        child = await ubuntu(self.home, "-c", TEST_BOOT)

        async def upload():
            try:
                child.stdin.write(SOURCE + header + plan + manifest)
                await child.stdin.drain()
                remaining = cfg.get("upload_bytes", package["payload_bytes"])
                while chunk := await proc.stdin.read(65536):
                    if remaining == 0 and self.tamper:
                        self.tamper = False
                        await self.admin("tamper", run_id)
                    remaining -= len(chunk)
                    if self.corrupt:
                        chunk = bytes([chunk[0] ^ 1]) + chunk[1:]
                        self.corrupt = False
                    child.stdin.write(chunk)
                    await child.stdin.drain()
            finally:
                child.stdin.close()

        discard = False
        task = asyncio.create_task(upload())
        try:
            while header := await child.stdout.read(1):
                size = await child.stdout.readexactly(4)
                chunk = await child.stdout.readexactly(int.from_bytes(size, "big"))
                if self.conflict and header == b"R":
                    self.conflict.mkdir()
                    (self.conflict / "marker").write_bytes(b"occupied")
                    self.conflict = None
                if discard:
                    continue
                if self.damage == "pause" and header == b"A":
                    discard = True
                    self.damage = None
                    await asyncio.sleep(1)
                    continue
                if self.damage and header == b"R" and self.damage not in ("bytes", "pause"):
                    discard = True
                    receipt = json.loads(chunk)
                    if self.damage == "directory":
                        receipt["directory"] = "/different/mint-build-" + run_id
                    else:
                        receipt[self.damage] = "0" * 64
                    chunk = json.dumps(receipt).encode()
                    size = len(chunk).to_bytes(4, "big")
                    self.damage = None
                if self.damage == "bytes" and header == b"A":
                    chunk = bytes([chunk[0] ^ 1]) + chunk[1:]
                    self.damage = None
                with suppress(asyncssh.Error, BrokenPipeError):
                    proc.stdout.write(header + size + chunk)
            code = await child.wait()
            if err := await child.stderr.read():
                print("Ubuntu error:", err[-512:], flush=True)
        finally:
            task.cancel()
            with suppress(asyncio.CancelledError, asyncssh.Error, OSError):
                await task
            if child.returncode is None:
                await asyncio.wait_for(child.wait(), 10)
        record = await self.admin("audit", run_id)
        record.update(phase="done", code=code, base_unchanged=record["baseline"] == self.baseline)
        self.runs.append(record)
        publish(self.status, record)
        proc.exit(code)

    def prepare(self, port, heads):
        root = self.root
        self.project = root / "checkout"
        assert data.checkout(self.project) == heads
        self.catalog = root / "hosts.json"
        key = root / "client"
        key.write_bytes(self.key.export_private_key("openssh"))
        self.profile = dict(id="one", group="fixture", user="one", host="127.0.0.1", port=port,
                            identity=str(key), fingerprint=self.host.get_fingerprint())
        publish(self.catalog, [self.profile])
        package = root / "snapshot"
        package.mkdir()
        (package / ".mint-change-package").touch()
        self.plan = package / "build.json"
        self.manifest = package / "manifest.json"
        files = []
        for name, value in data.CHANGES.items():
            local = self.project / name
            if value is None:
                local.unlink()
            else:
                local.write_bytes(value)
                dst = package / "files" / name
                dst.parent.mkdir(parents=True, exist_ok=True)
                dst.write_bytes(value)
            idx = next((i for i, path in enumerate(data.REPOS) if name.startswith(path + "/")), 0)
            files.append(dict(repo=idx, path=name, modified=name != "extra.bin", staged=False,
                              untracked=name == "extra.bin", deleted=value is None,
                              bytes=len(value or b""), sha256=data.sha(value) if value is not None else None))
        repos = [dict(path=name, head=head, index_sha256=data.sha((self.project / name / ".git/index").read_bytes()))
                 for name, head in zip(data.REPOS, heads)]
        self.package = dict(format="mint-local-changes-v1", project="fixture", checkout="checkout",
                            repositories=repos, files=files, payload_bytes=sum(f["bytes"] for f in files))
        publish(self.manifest, self.package)
        cfg = self.new()
        return dict(**self.profile, project=str(self.project), catalog=str(self.catalog), plan=str(self.plan),
                    home=self.home, directory=self.home + "/mint-build-" + cfg["run_id"],
                    stop=str(root / "stop"), status=str(self.status), **cfg)

    def ahead(self):
        """Two real linear histories. The final build inputs stay identical."""
        package = json.loads(json.dumps(self.package))
        package["format"] = "mint-local-changes-v2"
        for repo in package["repositories"]:
            repo["index_sha256"] = None
        for index, head in enumerate(data.ahead(self.project)):
            repo = package["repositories"][index]
            repo.update(base=repo["head"], head=head, commits=2 if index == 0 else 1)
        (self.project / "root.txt").write_bytes(data.CHANGES["root.txt"])
        (self.project / "Components/core/value.py").write_bytes(b"excluded working copy\n")
        for item in package["files"]:
            if item["path"] == "root.txt":
                item["origin"] = "overlay"
            elif item["repo"] == 2:
                item["origin"] = "disk"
            else:
                item.update(origin="commit", staged=False, modified=False, untracked=False)
        return package

    def new(self, *args, artifact=data.ARTIFACT):
        cfg = dict(format="mint-remote-build-v1", manifest_sha256=data.sha(self.manifest.read_bytes()),
                   base=self.base, run_id=secrets.token_hex(16), argv=data.ARGV + list(args), artifacts=[artifact])
        publish(self.plan, cfg)
        return cfg


async def verify(service, binary):
    async def launch(code=0, visible=(), attempts=(), steps=(), checked=True, receive=()):
        await console(binary, service.catalog, attempts, code == 0, checked=checked,
                      action=["build-checkout", service.plan, data.sha(service.plan.read_bytes()), *receive],
                      visible=visible, timeout=45, steps=steps, expected_code=code)
        await asyncio.wait_for(service.idle.wait(), 20)

    await launch(visible=("COMPILING", "BUILD-STDERR", "Artifact"))
    record = service.runs[-1]
    assert record["exact"] and record["base_unchanged"] and record["started"] == []
    assert record["artifact"] == record["result"]["artifacts"][0]["sha256"]
    print("PASS raw bytes, clean Git objects, exact deletion, compiler output and artifact", flush=True)
    await launch(125, visible=("No replay",))
    assert service.runs[-1]["result"] == record["result"]
    before = service.connections
    await launch(1, checked=False)
    proc = await asyncio.create_subprocess_exec(
        binary, "--expected-sha256", data.sha(service.catalog.read_bytes()), service.catalog, "one",
        "build-checkout", service.plan, data.sha(service.plan.read_bytes()),
        stdin=asyncio.subprocess.DEVNULL, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
    out, err = await asyncio.wait_for(proc.communicate(), 10)
    assert proc.returncode == 1 and not out and b"console" in err
    await console(binary, service.catalog, [], False, checked=True, steps=[],
                  action=["build-checkout", service.plan, "1" * 64], visible=("Build plan changed",))
    changed = service.plan.parent / "files/root.txt"
    changed.write_bytes(b"0" * changed.stat().st_size)
    await launch(1, visible=("Snapshot file changed",))
    changed.write_bytes(data.CHANGES["root.txt"])
    service.manifest.write_bytes(service.manifest.read_bytes() + b" ")
    await launch(1, visible=("Manifest changed",))
    package = json.loads(json.dumps(service.package))
    package["files"][-1]["repo"] = 0
    publish(service.manifest, package)
    service.new()
    await launch(1, visible=("Invalid or incomplete",))
    assert service.connections == before
    print("PASS duplicate run, pipe, missing review, stale plan, changed package, wrong repository", flush=True)

    package = json.loads(json.dumps(service.package))
    package["repositories"][-1]["head"] = "a" * 40
    publish(service.manifest, package)
    service.new()
    await launch(125, visible=("HEAD mismatch",))
    assert service.runs[-1]["started"] is None
    publish(service.manifest, service.package)
    service.new()
    service.corrupt = True
    await launch(125, visible=("SHA-256 mismatch",))
    assert service.runs[-1]["started"] is None
    service.new()
    service.tamper = True
    await launch(125, visible=("Unsafe or conflicting",))
    assert not service.tamper and service.runs[-1]["started"] is None
    print("PASS wrong HEAD, corrupt upload and restored deletion never launched", flush=True)

    original = service.base
    for mode, message in [("conflict", "Tracked child"), ("symlink", "Links and submodules"),
                          ("include", "Unsupported or corrupt")]:
        heads = await service.admin(mode)
        package = json.loads(json.dumps(service.package))
        package["repositories"][0]["head"] = heads[0]
        publish(service.manifest, package)
        service.base = service.remote + "/" + mode
        service.new()
        await launch(125, visible=(message,))
        assert service.runs[-1]["started"] is None
    service.base = original
    publish(service.manifest, service.package)
    print("PASS overlapping repository trees, Git symlinks and config includes", flush=True)

    publish(service.catalog, [dict(service.profile, auth="password", identity="")])
    literal = "a; $(printf hello) '单引号'"
    service.new("exit7", literal)
    await launch(7, visible=("Build exit 7",), attempts=[service.password])
    assert service.runs[-1]["started"] == ["exit7", literal]
    assert service.runs[-1]["result"]["exit_code"] == 7
    publish(service.catalog, [service.profile])
    service.new("link")
    await launch(125, visible=("Build exit 0", "Cannot verify artifact"))
    assert service.runs[-1]["result"] is None
    print("PASS password, literal arguments, exit code, unsafe artifact", flush=True)

    before = service.connections
    bad = json.loads(json.dumps(service.package))
    bad["files"][0]["origin"] = None
    publish(service.manifest, bad)
    service.new()
    await launch(1, visible=("Invalid or incomplete",))
    assert service.connections == before
    ahead = await asyncio.to_thread(service.ahead)
    publish(service.manifest, ahead)
    service.new()
    await launch(visible=("Local HEAD", "net files only", "Artifact"))
    receipt = service.runs[-1]
    assert receipt["exact"] and receipt["base_unchanged"]
    assert receipt["result"]["repositories"] == ahead["repositories"]
    assert receipt["artifact"] == receipt["result"]["artifacts"][0]["sha256"]
    before = service.connections
    for key, value in [("commits", 33), ("base", ahead["repositories"][0]["head"])]:
        bad = json.loads(json.dumps(ahead))
        bad["repositories"][0][key] = value
        publish(service.manifest, bad)
        service.new()
        await launch(1, visible=("Invalid or incomplete",))
    bad = json.loads(json.dumps(ahead))
    bad["files"][-1]["origin"] = "overlay"
    publish(service.manifest, bad)
    service.new()
    await launch(1, visible=("Invalid or incomplete",))
    assert before == service.connections
    ahead["repositories"][1]["base"] = "b" * 40
    publish(service.manifest, ahead)
    service.new()
    await launch(125, visible=("HEAD mismatch",))
    assert service.runs[-1]["started"] is None and service.runs[-1]["artifact"] is None
    publish(service.manifest, service.package)
    print("PASS earlier bases, source labels, sub-repository mismatch and exact net inputs", flush=True)

    ahead["repositories"][1]["base"] = service.package["repositories"][1]["head"]
    publish(service.manifest, ahead)

    def strict():
        cfg = service.new()
        cfg.update(format="mint-remote-build-verified-v1",
                   upload_bytes=sum(f["bytes"] for f in ahead["files"] if f["origin"] != "commit"))
        publish(service.plan, cfg)
        return cfg

    for use_strict, frame in [(True, b"B"), (False, b"V"), (True, b"G")]:
        if use_strict:
            strict()
        else:
            service.new()
        received = asyncio.get_running_loop().create_future()
        service.handshake = frame, received
        try:
            await launch(1, visible=(("Invalid build response" if frame == b"G"
                                      else "Unexpected verification mode"),))
            assert received.done() and received.result() == b""
        finally:
            service.handshake = None
    print("PASS incompatible verification and premature launch frames send no file or launch bytes", flush=True)

    cfg = strict()
    before = service.connections
    publish(service.plan, dict(cfg, upload_bytes=cfg["upload_bytes"] + 1))
    await launch(1, visible=("Invalid or incomplete",))
    publish(service.plan, dict(cfg, format="mint-remote-build-v1"))
    await launch(1, visible=("Invalid remote build plan",))
    assert service.connections == before
    strict()
    await launch(125, visible=("Required Git object missing",))
    assert service.runs[-1]["started"] is None and service.runs[-1]["base_unchanged"]
    seeded = await service.admin("existing")
    assert seeded["tips"] == [r["head"] for r in ahead["repositories"][:2]]
    service.baseline = seeded["baseline"]
    strict()
    await launch(visible=("Verified range", "All ranges verified", "Artifact"))
    record = service.runs[-1]
    assert record["base_unchanged"] and record["exact"] and record["started"] == []
    assert [r["head"] for r in record["result"]["verified_ranges"]] == seeded["tips"]
    ahead["repositories"][0]["commits"] = 1
    publish(service.manifest, ahead)
    strict()
    await launch(125, visible=("Commit range mismatch",))
    assert service.runs[-1]["started"] is None and service.runs[-1]["base_unchanged"]
    publish(service.manifest, service.package)
    print("PASS verified existing commits, disk-only overlay, missing tip and wrong parent count", flush=True)

    folder = service.root / "产物 目录"
    folder.mkdir()
    receive = ["--receive", folder, directory_id(folder)]
    cfg = service.new("more")
    cfg["artifacts"] += ["build/固件/app.bin", "build/zero"]
    publish(service.plan, cfg)
    await launch(receive=receive, visible=("Artifacts verified and saved",))
    record = service.runs[-1]
    saved = folder / ("mint-build-" + cfg["run_id"])
    receipt = json.loads((saved / "receipt.json").read_bytes())
    assert receipt["run_id"] == cfg["run_id"] and receipt["directory"] == record["directory"]
    assert receipt["artifacts"] == record["result"]["artifacts"]
    assert receipt["plan_sha256"] == data.sha(service.plan.read_bytes())
    assert receipt["manifest_sha256"] == cfg["manifest_sha256"]
    assert (saved / "files/build/固件/app.bin").read_bytes() == bytes(range(256)) * 1024
    assert (saved / "files/build/zero").read_bytes() == b""
    for item in receipt["artifacts"]:
        assert data.sha((saved / "files" / item["path"]).read_bytes()) == item["sha256"]
    before = service.connections
    await launch(1, receive=receive)
    service.new()
    await launch(1, receive=[*receive[:2], "0" * 40])
    assert service.connections == before
    switch = service.root / "switch"
    switch.mkdir()
    old = directory_id(switch)
    switch.rename(service.root / "old")
    switch.mkdir()
    await launch(1, receive=["--receive", switch, old])
    assert service.connections == before
    # Occupy the destination after preflight, before publication.
    cfg = service.new()
    target = switch / ("mint-build-" + cfg["run_id"])
    service.conflict = target
    await launch(1, receive=["--receive", switch, directory_id(switch)], visible=("No artifacts published",))
    assert service.conflict is None and service.runs[-1]["code"] == 0
    assert list(target.iterdir()) == [target / "marker"] and (target / "marker").read_bytes() == b"occupied"
    for key in ("bytes", "plan_sha256", "run_id", "directory", "input_sha256"):
        service.new()
        service.damage = key
        await launch(1, receive=receive, visible=("Build return rejected",))
        assert service.damage is None
    service.new()
    service.damage = "pause"
    await launch(1, steps=[(b"Receiving verified artifacts", b"\x03")], receive=receive)
    assert service.damage is None and service.runs[-1]["code"] == 0
    print("PASS Ctrl+C during transfer does not publish or repeat a successful build", flush=True)
    service.new("exit7")
    await launch(7, receive=receive, visible=("No artifacts published",))
    service.new("link")
    await launch(125, receive=receive, visible=("Cannot verify artifact",))
    service.new("large")
    await launch(125, receive=receive, visible=("64 MiB combined return limit",))
    assert list(folder.iterdir()) == [saved]
    print("PASS verified return, Unicode folders, no overwrite, corrupt bytes and receipt, failed builds and limits", flush=True)
    service.new("slow")
    before = service.connections
    await launch(1, steps=[(b"BUILD-STDERR", b"\x03")], receive=receive)
    assert list(folder.iterdir()) == [saved]
    assert service.connections == before + 1
    assert service.runs[-1]["artifact"] is None and service.runs[-1]["code"] != 0
    assert all(run["base_unchanged"] for run in service.runs)
    print("PASS Ctrl+C stops the test compiler without retry or baseline writes", flush=True)


async def main():
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path, nargs="?", default=HERE / "target/debug/mint-ssh.exe")
    parser.add_argument("--serve", type=Path)
    parser.add_argument("--ahead", action="store_true", help="GUI fixture with local-only commits")
    parser.add_argument("--existing", action="store_true", help="Preseed the same commits on the fixture host")
    args = parser.parse_args()
    if args.existing and not args.ahead:
        parser.error("Use --existing with --ahead and --serve.")
    if args.ahead and not args.serve:
        parser.error("Use --ahead with --serve.")
    if args.serve and (not args.serve.is_absolute() or args.serve.exists()):
        parser.error("Use a new absolute info.json path")
    with tempfile.TemporaryDirectory(prefix="checkout-") as root:
        service = Service(Path(root))
        initial = await service.admin("init")
        try:
            service.baseline = initial["baseline"]
            server = await asyncssh.listen(
                    "127.0.0.1", 0, server_factory=lambda: service, server_host_keys=[service.host],
                    process_factory=service.process, encoding=None)
            try:
                info = await asyncio.to_thread(service.prepare, server.get_port(), initial["heads"])
                if args.serve:
                    if args.ahead:
                        ahead = await asyncio.to_thread(service.ahead)
                        if args.existing:
                            seeded = await service.admin("existing")
                            assert seeded["tips"] == [r["head"] for r in ahead["repositories"][:2]]
                            service.baseline = seeded["baseline"]
                        publish(service.manifest, ahead)
                        info.update(service.new(), ranges=ahead["repositories"])
                        info["directory"] = service.home + "/mint-build-" + info["run_id"]
                    with args.serve.open("x", encoding="utf8") as out:
                        json.dump(info, out, indent=2)
                    print("READY", flush=True)
                    for _ in range(900):
                        if Path(info["stop"]).exists():
                            break
                        await asyncio.sleep(1)
                else:
                    await verify(service, args.executable.resolve(strict=True))
            finally:
                # A cancelled ConPTY can reset an active Proactor transport.
                # Bound the listener drain so fixture cleanup always runs.
                server.close()
                await asyncio.wait_for(server.wait_closed(), 8)
        finally:
            await asyncio.wait_for(service.idle.wait(), 100)
            await service.admin("clean")


if __name__ == "__main__":
    asyncio.run(main())
