"""Synthetic multi-repo fixture shared by Windows and isolated Ubuntu tests."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

REPOS = [".", "Components/core", "Libs/core"]
CHANGES = {
    "root.txt": b"local root\r\n",
    "remove.txt": None,
    "extra.bin": bytes(range(256)) * 1100,
    "Components/core/value.py": b"value = 123\r\n",
    "Libs/core/value.py": b"value = 456\n",
}
ARGV = ["python3", "-I", "-S", "scripts/build.py"]
ARTIFACT = "build/app.pyc"
PROGRAM = r'''import json, os, py_compile, sys, time
from pathlib import Path
print("COMPILING", flush=True)
print("BUILD-STDERR", file=sys.stderr, flush=True)
assert Path("keep.txt").read_bytes() == b"clean\n"
assert not Path(".git").exists() and not Path("dirty.txt").exists()
Path("started").open("x").write(json.dumps(sys.argv[1:]))
if "slow" in sys.argv:
    time.sleep(30)
if "exit7" in sys.argv:
    sys.exit(7)
os.mkdir("build")
if "more" in sys.argv:
    Path("build/固件").mkdir()
    Path("build/固件/app.bin").write_bytes(bytes(range(256)) * 1024)
    Path("build/zero").touch()
if "large" in sys.argv:
    with open("build/app.pyc", "wb") as f:
        f.truncate(64 * 1024 * 1024 + 1)
elif "link" in sys.argv:
    os.symlink("../keep.txt", "build/app.pyc")
else:
    py_compile.compile("Components/core/value.py", cfile="build/app.pyc", doraise=True)
'''


def sha(data):
    return hashlib.sha256(data).hexdigest()


def git(repo, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(HOME=str(repo.parent), GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull,
               GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0")
    for tag in ("AUTHOR", "COMMITTER"):
        env.update({f"GIT_{tag}_NAME": "Fixture", f"GIT_{tag}_EMAIL": "test@example.invalid",
                    f"GIT_{tag}_DATE": "1700000000 +0000"})
    return subprocess.check_output(
        ["git", "-c", "core.autocrlf=false", "-c", "core.filemode=false",
         "-c", "core.hooksPath=" + str(repo / "no-hooks"), *args], cwd=repo, env=env,
        stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL).decode().strip()


def checkout(root):
    heads = []
    for i, name in enumerate(REPOS):
        repo = root / name
        repo.mkdir(parents=True)
        git(repo, "init", "--template=", "-q", "-b", "main")
        files = {"value.py": f"value = {i}\n"} if i else {
            "keep.txt": "clean\n", "root.txt": "root\n",
            "remove.txt": "remove\n", "scripts/build.py": PROGRAM,
        }
        for path, s in files.items():
            (repo / path).parent.mkdir(exist_ok=True)
            (repo / path).write_bytes(s.encode())
        git(repo, "add", "-f", "--", *files)
        git(repo, "commit", "-qm", "fixture")
        heads.append(git(repo, "rev-parse", "HEAD"))
    return heads


def audit(base):
    return sha(json.dumps([(p.relative_to(base).as_posix(), sha(p.read_bytes()))
                           for p in sorted(base.rglob("*")) if p.is_file()]).encode())


def ahead(project):
    """Build the same two deterministic histories on either test machine."""
    (project / "remove.txt").unlink(missing_ok=True)
    (project / "extra.bin").write_bytes(CHANGES["extra.bin"])
    (project / "root.txt").write_bytes(b"intermediate-only\n")
    git(project, "add", "--", "root.txt", "extra.bin", "remove.txt")
    git(project, "commit", "-qm", "private subject")
    (project / "root.txt").write_bytes(b"overridden by selected disk bytes\n")
    git(project, "add", "--", "root.txt")
    part = project / REPOS[1]
    (part / "value.py").write_bytes(CHANGES["Components/core/value.py"])
    git(part, "add", "--", "value.py")
    for repo in (project, part):
        git(repo, "commit", "-qm", "fixture source")
    return [git(repo, "rev-parse", "HEAD") for repo in (project, part)]


def remote(root, operation, run_id):
    if not re.fullmatch("/tmp/mint-checkout-[a-f0-9]{32}", str(root)):
        raise ValueError("Invalid test path")
    base = root / "base"
    home = root / "home"
    marker = root / ".fixture"
    if operation == "init":
        root.mkdir(mode=0o700)
        marker.write_text(root.name)
        home.mkdir()
        heads = checkout(base)
        (base / "keep.txt").write_bytes(b"staged")
        git(base, "add", "keep.txt")
        (base / "keep.txt").write_bytes(b"dirty")
        (base / "dirty.txt").write_bytes(b"private")
        return dict(heads=heads, baseline=audit(base))
    if root.is_symlink() or marker.read_text() != root.name:
        raise ValueError("Expected a test workspace")
    if operation == "existing":
        # Seed only a disposable fixture, preserving its dirty worktree,
        # staged file and original HEAD. Do not use a remote or alternates.
        other = root / "existing"
        checkout(other)
        tips = ahead(other)
        for repo in REPOS[:2]:
            for obj in (other / repo / ".git/objects").glob("??/*"):
                dest = base / repo / ".git/objects" / obj.parent.name / obj.name
                if not dest.exists():
                    dest.parent.mkdir(exist_ok=True)
                    with dest.open("xb") as file:
                        file.write(obj.read_bytes())
        return dict(tips=tips, baseline=audit(base))
    if operation in ("conflict", "symlink", "include"):
        other = root / operation
        heads = checkout(other)
        if operation == "include":
            git(other, "config", "include.path", "../absent-config")
        else:
            mode, name = (("120000", "link") if operation == "symlink"
                          else ("100644", "Components/core/tracked.txt"))
            blob = git(other, "rev-parse", "HEAD:keep.txt")
            git(other, "update-index", "--add", "--cacheinfo", mode + "," + blob + "," + name)
            git(other, "commit", "-qm", "variant")
            heads[0] = git(other, "rev-parse", "HEAD")
        return heads
    if operation == "tamper" and re.fullmatch("[a-f0-9]{32}", run_id):
        (home / ("mint-build-" + run_id) / "src/remove.txt").open("xb").close()
        return True
    if operation == "clean":
        shutil.rmtree(root)
        return True
    if operation == "audit" and re.fullmatch("[a-f0-9]{32}", run_id):
        run = home / ("mint-build-" + run_id)
        receipt = run / "result.json"
        src = run / "src"
        artifact = src / ARTIFACT
        start = src / "started"
        return dict(run_id=run_id, baseline=audit(base), directory=str(run),
                    result=json.loads(receipt.read_bytes()) if receipt.is_file() else None,
                    started=json.loads(start.read_bytes()) if start.is_file() else None,
                    artifact=sha(artifact.read_bytes()) if artifact.is_file() and not artifact.is_symlink() else None,
                    exact=src.exists() and all((src / p).read_bytes() == b if b is not None and
                                                (src / p).is_file() else b is None and not (src / p).exists()
                                                for p, b in CHANGES.items()))
    raise ValueError("Unknown test operation")


if __name__ == "__main__":
    print(json.dumps(remote(Path(sys.argv[1]), *sys.argv[2:])))
