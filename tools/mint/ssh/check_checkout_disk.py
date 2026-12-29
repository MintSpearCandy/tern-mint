"""Offline Linux worker tests. Use a non-root account, /usr/bin/git and Python 3.9+."""
import importlib.util
import json
import os
from pathlib import Path
import secrets
import signal
import struct
import subprocess
import sys

import checkout_fixture as data

RUNNER = Path(__file__).resolve().parent / "src/checkout/runner.py"
BOOT = ("import os,pwd,runpy,sys,types; pwd.getpwuid=lambda uid: "
        "types.SimpleNamespace(pw_dir=os.environ['HOME']); runpy.run_path(sys.argv[1],run_name='__main__')")
EDIT = b"remote edit\n"


def run(root, heads, tips=None, checked=True, error=None, late=False):
    base = root / "base"
    repos = [dict(path=name, head=head, index_sha256=None) for name, head in zip(data.REPOS, heads)]
    if tips:
        for idx, tip in enumerate(tips):
            repos[idx].update(base=heads[idx], head=tip, commits=2 if idx == 0 else 1)
    entries = []
    upload = bytearray()
    for name, value in data.CHANGES.items():
        idx = next((i for i, repo in enumerate(data.REPOS) if name.startswith(repo + "/")), 0)
        origin = "overlay" if name == "root.txt" else "disk" if idx == 2 else "commit"
        disk = not tips or origin != "commit"
        item = dict(repo=idx, path=name, modified=disk and name != "extra.bin", staged=False,
                    untracked=disk and name == "extra.bin", deleted=value is None,
                    bytes=len(value or b""), sha256=None if value is None else data.sha(value))
        if tips:
            item["origin"] = origin
        if disk and value:
            upload.extend(value)
        entries.append(item)
    manifest = json.dumps(dict(format="mint-local-changes-v2" if tips else "mint-local-changes-v1",
                               project="test", checkout="test", repositories=repos, files=entries,
                               payload_bytes=sum(e["bytes"] for e in entries))).encode()
    run_id = secrets.token_hex(16)
    cfg = dict(format="mint-remote-build-v1", manifest_sha256=data.sha(manifest), base=str(base),
               run_id=run_id, artifacts=["started"],
               argv=["/usr/bin/python3", "-I", "-S", "-c", "open('started', 'x').write('[]')"])
    if checked:
        cfg["compare_disk"] = True
    if tips:
        cfg.update(format="mint-remote-build-verified-v1", upload_bytes=len(upload))
    plan = json.dumps(cfg).encode()
    env = dict(HOME=str(root / "home"), PATH="/usr/bin:/bin", LANG="C.UTF-8")
    sent = False
    failure = None
    before = data.audit(base)
    with subprocess.Popen([sys.executable, "-I", "-S", "-B", "-uc", BOOT, str(RUNNER)], env=env,
                          cwd=root, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as p:
        p.stdin.write(data.sha(plan).encode() + struct.pack(">II", len(plan), len(manifest)) + plan + manifest)
        p.stdin.flush()
        while True:
            tag, length = struct.unpack(">cI", p.stdout.read(5))
            chunk = p.stdout.read(length)
            assert EDIT.strip() not in chunk and data.sha(EDIT).encode() not in chunk
            if tag in (b"B", b"V"):
                assert not sent and tag == (b"V" if tips else b"B")
                sent = True
                p.stdin.write(upload)
                p.stdin.flush()
            elif tag == b"G":
                if late:
                    (base / "root.txt").write_bytes(EDIT)
                    before = data.audit(base)
                p.stdin.write(b"RUN\n")
                p.stdin.flush()
            elif tag == b"X":
                failure = chunk.decode()
            elif tag == b"D":
                assert p.wait(timeout=5) == chunk[0] == (125 if error else 0), failure
                break
    assert sent == (late or not error)
    assert (failure is not None and failure.endswith(error) if error else failure is None), failure
    assert before == data.audit(base)
    record = data.remote(root, "audit", run_id)
    if error:
        assert record["started"] is None and record["result"] is None
    else:
        assert record["exact"] and record["result"]["exit_code"] == 0


def check_disk_limits(root):
    spec = importlib.util.spec_from_file_location("worker", RUNNER)
    worker = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(worker)
    folder = root / "scratch"
    folder.mkdir()
    item = folder / "file"
    item.write_bytes(b"abc")
    assert worker.disk_input(item, 3) == (3, data.sha(b"abc"), 0o600)

    def rejected(path, limit=3):
        try:
            worker.disk_input(path, limit)
        except (OSError, worker.Stop):
            return
        raise AssertionError("Unchecked file")

    rejected(item, 2)
    item.chmod(0)
    rejected(item)
    item.chmod(0o600)
    os.link(item, folder / "hardlink")
    rejected(item)
    (folder / "hardlink").unlink()
    rejected(folder / "missing" / "file")
    (root / "alias").symlink_to(folder)
    rejected(root / "alias/file")
    os.mkfifo(folder / "pipe")
    rejected(folder / "pipe")
    original = worker.digest_file

    def replace(raw, limit):
        result = original(raw, limit)
        item.rename(folder / "old")
        item.write_bytes(b"abc")
        return result

    worker.digest_file = replace
    rejected(item)


def verify(root, heads):
    check_disk_limits(root)
    tips = data.remote(root, "existing", "-")["tips"]
    base = root / "base"
    file = base / "root.txt"
    file.write_bytes(EDIT)
    run(root, heads, checked=False)
    for history in (None, tips):
        run(root, heads, history, error="root.txt")
        file.write_bytes(b"root\n")
        run(root, heads, history)
        run(root, heads, history, late=True, error="root.txt")
    file.unlink()
    run(root, heads, error="root.txt")
    file.symlink_to("keep.txt")
    run(root, heads, error="root.txt")
    file.unlink()
    file.write_bytes(data.CHANGES["root.txt"])
    file.chmod(0o700)
    run(root, heads, error="root.txt")
    file.chmod(0o600)
    (base / "remove.txt").write_bytes(EDIT)
    run(root, heads, tips, error="remove.txt")
    (base / "remove.txt").unlink()
    (base / "extra.bin").write_bytes(EDIT)
    run(root, heads, tips, error="extra.bin")
    (base / "extra.bin").write_bytes(data.CHANGES["extra.bin"])
    run(root, heads, tips)
    (base / "Components/core/value.py").write_bytes(EDIT)
    run(root, heads, tips, error="Components/core/value.py")
    (base / "Components/core/value.py").write_bytes(data.CHANGES["Components/core/value.py"])
    (base / "Libs/core/value.py").write_bytes(EDIT)
    run(root, heads, tips, error="Libs/core/value.py")
    print("PASS opt-in, base and selected matches, verified ranges, concurrent edits, paths and deletes")


if __name__ == "__main__":
    if sys.platform != "linux" or os.geteuid() == 0 or not __debug__:
        sys.exit("Run on Linux as non-root with assertions enabled")
    signal.alarm(90)
    folder = Path("/tmp/mint-checkout-" + secrets.token_hex(16))
    initial = data.remote(folder, "init", "-")
    try:
        verify(folder, initial["heads"])
    finally:
        data.remote(folder, "clean", "-")
