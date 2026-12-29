"""Embedded Linux worker. The only SSH command is the fixed Python bootstrap.

All paths, argv and bytes are data, never shell source. The trusted build
runs with the dedicated account's permissions. This is not an OS sandbox.
"""
import codecs
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import select
import signal
import stat
import struct
import subprocess
import sys

MiB = 1024 * 1024
INVALID = "Invalid plan or manifest"
UNSAFE = "Unsafe or conflicting path"
GIT = "Unsupported or corrupt Git baseline"
LIMIT = "Build input exceeds limits"
DRIFT = "Baseline HEAD mismatch"
HASH = "Snapshot size or SHA-256 mismatch"
VERIFIED = "mint-remote-build-verified-v1"
RANGE = "Commit range mismatch. Build stopped"
MISSING = "Required Git object missing on host. Build stopped without fallback"


class Stop(Exception):
    pass


def check(ok, reason=INVALID):
    if not ok:
        raise Stop(reason)


def send(tag, data=b""):
    frame = memoryview(tag + struct.pack(">I", len(data)) + data)
    while frame:
        frame = frame[os.write(sys.stdout.fileno(), frame):]


def note(line):
    send(b"M", line.encode("utf8"))


def take(size):
    data = sys.stdin.buffer.read(size)
    check(len(data) == size, "Incomplete transmission")
    return data


def object_pairs(pairs):
    obj = dict(pairs)
    check(len(obj) == len(pairs))
    return obj


def fields(obj, names):
    check(type(obj) is dict and set(obj) == set(names.split()))


def text(value, limit):
    return (type(value) is str and len(value.encode()) <= limit
            and not re.search(r"[\0-\x1f\x7f-\x9f\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]", value))


def hexadecimal(value, *sizes):
    return type(value) is str and len(value) in sizes and re.fullmatch("[0-9a-f]+", value)


def part(name):
    return (text(name, 255) and name not in ("", ".", "..") and name.lower() != ".git"
            and not any(c in name for c in "/\\:"))


def relative(name):
    check(text(name, 512) and len(name.split("/")) <= 16, UNSAFE)
    for component in name.split("/"):
        check(part(component) and component == component.strip(" .")
              and len(component.encode()) <= 128
              and re.fullmatch(r"[A-Za-z0-9 ._+\-\u4e00-\u9fff]+", component), UNSAFE)


def owns(roots, path):
    return max((r for r in roots if not r or path == r or path.startswith(r + "/")),
               key=len, default=None)


def validate(plan, manifest):
    strict = plan["format"] == VERIFIED
    fields(plan, "format manifest_sha256 base run_id argv artifacts"
           + (" upload_bytes" if strict else "")
           + (" compare_disk" if plan.get("compare_disk") is True else ""))
    check((strict or plan["format"] == "mint-remote-build-v1") and hexadecimal(plan["run_id"], 32))
    base = plan["base"]
    check(text(base, 1024) and base.startswith("/") and all(map(part, base[1:].split("/"))), UNSAFE)
    args = plan["argv"]
    check(type(args) is list and 1 <= len(args) <= 64 and all(text(a, 4096) for a in args)
          and args[0].strip())
    artifacts = plan["artifacts"]
    check(type(artifacts) is list and len(artifacts) <= 16)
    for name in artifacts:
        relative(name)
    check(len(set(map(str.casefold, artifacts))) == len(artifacts))
    fields(manifest, "format project checkout repositories files payload_bytes")
    extended = manifest["format"] == "mint-local-changes-v2"
    check(extended or (not strict and manifest["format"] == "mint-local-changes-v1"))
    check(all(text(manifest[k], 4096) and manifest[k] for k in ("project", "checkout")))
    repos = manifest["repositories"]
    files = manifest["files"]
    check(type(repos) is list and 1 <= len(repos) <= 32 and type(files) is list and 1 <= len(files) <= 128)
    roots = []
    ranges = set()
    for i, repo in enumerate(repos):
        older = extended and "base" in repo
        fields(repo, "path head index_sha256" + (" base commits" if older else ""))
        if extended:
            check(repo["index_sha256"] is None)
        if older:
            check(type(repo["commits"]) is int and 1 <= repo["commits"] <= 32
                  and hexadecimal(repo["base"], 40, 64) and repo["base"] != repo["head"]
                  and len(repo["head"]) == len(repo["base"]))
            ranges.add(i)
        if repo["path"] != ".":
            relative(repo["path"])
        roots.append("" if repo["path"] == "." else repo["path"])
        check(hexadecimal(repo["head"], 40, 64)
              and (repo["index_sha256"] is None or hexadecimal(repo["index_sha256"], 64)))
    check(len(set(map(str.casefold, roots))) == len(roots), UNSAFE)
    check(bool(ranges) == extended)
    pending = ranges.copy()
    total = upload = 0
    names = set()
    for change in files:
        fields(change, "repo path staged modified untracked deleted bytes sha256"
               + (" origin" if extended else ""))
        name = change["path"]
        relative(name)
        idx = change["repo"]
        check(type(idx) is int and 0 <= idx < len(roots)
              and owns(roots, name) == roots[idx] and name not in roots, UNSAFE)
        check(name.casefold() not in names, UNSAFE)
        names.add(name.casefold())
        flags = [change[k] for k in ("staged", "modified", "untracked", "deleted")]
        check(all(type(v) is bool for v in flags))
        if strict:
            check(not (change["modified"] and change["untracked"]))
        if extended:
            source = change["origin"]
            check(source in ("commit", "overlay", "disk")
                  and (source == "commit") != any(flags[:3]))
            if source != "disk":
                check(idx in ranges)
                pending.discard(idx)
        else:
            check(any(flags))
        size = change["bytes"]
        check(type(size) is int and 0 <= size <= 8 * MiB)
        if change["deleted"]:
            check(not change["untracked"] and size == 0 and change["sha256"] is None)
        else:
            check(hexadecimal(change["sha256"], 64))
        total += size
        if strict and change["origin"] != "commit":
            upload += size
    check(type(manifest["payload_bytes"]) is int and total == manifest["payload_bytes"] <= 64 * MiB, LIMIT)
    if strict:
        check(type(plan["upload_bytes"]) is int and upload == plan["upload_bytes"])
    check(not pending)
    return roots


def directory(path):
    check(path.is_absolute(), UNSAFE)
    for p in [*reversed(path.parents), path]:
        check(stat.S_ISDIR(p.lstat().st_mode), UNSAFE)


def new(path, mode=0o600):
    directory(path.parent)
    flags = os.O_CREAT | os.O_WRONLY | os.O_EXCL | os.O_NOFOLLOW
    return os.fdopen(os.open(path, flags, mode), "wb")


def save(path, data):
    with new(path) as out:
        out.write(data)


def open_parent(path):
    # Never follow links, including in intermediate directory components.
    flags = os.O_RDONLY | os.O_NOFOLLOW
    fd = os.open("/", flags | os.O_DIRECTORY)
    try:
        for name in path.parts[1:-1]:
            child = os.open(name, flags | os.O_DIRECTORY, dir_fd=fd)
            os.close(fd)
            fd = child
        return fd
    except BaseException:
        os.close(fd)
        raise


def digest(path, limit, blocks=None):
    fd = open_parent(path)
    try:
        raw = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=fd)
    finally:
        os.close(fd)
    return digest_file(raw, limit, blocks)


def digest_file(raw, limit, blocks=None):
    sha = hashlib.sha256()
    with os.fdopen(raw, "rb") as file:
        before = os.fstat(raw)
        check(stat.S_ISREG(before.st_mode) and before.st_nlink == 1, UNSAFE)
        check(before.st_size <= limit, LIMIT)
        count = 0
        while block := file.read(128 * 1024):
            count += len(block)
            check(count <= limit, LIMIT)
            sha.update(block)
            if blocks is not None:
                blocks.append(block)
        after = os.fstat(raw)
        check(before.st_size == count == after.st_size and before.st_mtime_ns == after.st_mtime_ns
              and before.st_ctime_ns == after.st_ctime_ns, HASH)
    return count, sha.hexdigest()


def disk_entry(path):
    # Only absence of the final name is evidence of deletion. O_PATH lets
    # us reject special files without opening a device or waiting on a pipe.
    parent = open_parent(path)
    try:
        try:
            return os.open(path.name, os.O_PATH | os.O_NOFOLLOW, dir_fd=parent)
        except FileNotFoundError:
            return None
    finally:
        os.close(parent)


def disk_input(path, limit):
    entry = disk_entry(path)
    if entry is None:
        return None
    try:
        before = os.fstat(entry)
        check(stat.S_ISREG(before.st_mode) and before.st_nlink == 1, UNSAFE)
        raw = os.open(f"/proc/self/fd/{entry}", os.O_RDONLY)
        size, sha = digest_file(raw, limit)
        # Resolve again from the root to detect replacement during the read.
        current = disk_entry(path)
        check(current is not None, UNSAFE)
        try:
            after = os.fstat(current)
            check(os.path.samestat(before, after) and before.st_ctime_ns == after.st_ctime_ns
                  and before.st_mtime_ns == after.st_mtime_ns and before.st_size == size, UNSAFE)
        finally:
            os.close(current)
        return size, sha, 0o700 if before.st_mode & stat.S_IXUSR else 0o600
    finally:
        os.close(entry)


def isolated_env(home, tmp):
    return {"HOME": str(home), "TMPDIR": str(tmp), "PATH": "/usr/local/bin:/usr/bin:/bin",
            "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8"}


class Repo:
    """Read only the pinned Git object graph. No checkout, index or filters."""

    def __init__(self, root, expected, env, src, strict=False):
        self.expected = expected
        self.strict = strict
        self.width = len(expected) // 2
        self.git = root / ".git"
        self.command = ["/usr/bin/git", "--git-dir=" + str(self.git),
                        "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"]
        self.env = dict(env, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
                        GIT_OPTIONAL_LOCKS="0", GIT_NO_REPLACE_OBJECTS="1", GIT_NO_LAZY_FETCH="1",
                        GIT_ALLOW_PROTOCOL="", GIT_TERMINAL_PROMPT="0",
                        GIT_WORK_TREE=str(src), GIT_INDEX_FILE=str(src.parent / "unused-index"))
        directory(self.git)
        directory(self.git / "objects")
        for path in ("commondir", "gitdir", "shallow", "config.worktree", "info/grafts",
                     "objects/info/alternates", "objects/info/http-alternates"):
            check(not os.path.lexists(self.git / path), GIT)
        pending = [self.git]
        entries = 0
        while pending:
            with os.scandir(pending.pop()) as listing:
                for entry in listing:
                    entries += 1
                    check(entries <= 250000 and not entry.name.endswith(".promisor"), GIT)
                    if entry.is_dir(follow_symlinks=False):
                        pending.append(entry.path)
                    else:
                        check(entry.is_file(follow_symlinks=False)
                              and entry.stat(follow_symlinks=False).st_nlink == 1, GIT)
        # Inspect keys in isolation before allowing Git to open the repository.
        # Never load external includes or use a partial clone's lazy fetch.
        config = self.git / "config"
        check(config.stat().st_size <= MiB, LIMIT)
        cmd = ["/usr/bin/git", "--git-dir=/dev/null", "config", "--no-includes",
               "--file", str(config), "--null", "--name-only", "--list"]
        with subprocess.Popen(cmd, env=self.env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as p:
            keys = p.stdout.read(MiB + 1)
            if len(keys) > MiB:
                p.kill()
            check(p.wait() == 0 and len(keys) <= MiB, GIT)
        for key in keys.lower().split(b"\0"):
            check(not key.startswith((b"include.", b"includeif.", b"extensions.partialclone"))
                  and not key.endswith(b".promisor"), GIT)
            if strict:
                check(key not in (b"extensions.refstorage", b"extensions.worktreeconfig", b"core.worktree"), GIT)
        if strict:
            for name in ("refs/replace", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD",
                         "rebase-apply", "rebase-merge", "sequencer", "index.lock"):
                check(not os.path.lexists(self.git / name), GIT)
            packed = self.git / "packed-refs"
            if packed.exists():
                with packed.open("rb") as refs:
                    data = refs.read(8 * MiB + 1)
                check(len(data) <= 8 * MiB and b" refs/replace/" not in data, GIT)
        self.check_head()

    def check_head(self):
        with subprocess.Popen(self.command + ["rev-parse", "--verify", "HEAD"], env=self.env,
                              stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as p:
            actual = p.stdout.read(66)
            if len(actual) == 66:
                p.kill()
            check(p.wait() == 0 and actual == self.expected.encode() + b"\n", DRIFT)

    def fetch(self, oid, kind, limit, out=None):
        # Framing and independent Git object hashes guard against truncated
        # output, missing objects and metadata pointing at different bytes.
        self.proc.stdin.write(oid.encode() + b"\n")
        self.proc.stdin.flush()
        header = self.proc.stdout.readline(128).split()
        if self.strict:
            check(header != [oid.encode(), b"missing"], MISSING)
        check(len(header) == 3 and header[:2] == [oid.encode(), kind], GIT)
        size = int(header[2])
        check(0 <= size <= limit, LIMIT)
        h = hashlib.new("sha1" if self.width == 20 else "sha256")
        h.update(kind + b" " + str(size).encode() + b"\0")
        sha = hashlib.sha256()
        buf = bytearray()
        remaining = size
        while remaining:
            chunk = self.proc.stdout.read(min(remaining, 128 * 1024))
            check(chunk, GIT)
            remaining -= len(chunk)
            h.update(chunk)
            sha.update(chunk)
            if out is not None:
                out.write(chunk)
            elif kind != b"blob":
                buf.extend(chunk)
        check(self.proc.stdout.read(1) == b"\n" and h.hexdigest() == oid, GIT)
        if kind == b"blob":
            return size, sha.hexdigest()
        return bytes(buf)

    def tree(self, oid, limit):
        commit = self.fetch(oid, b"commit", limit)
        first = commit.split(b"\n", 1)[0]
        check(first.startswith(b"tree "), GIT)
        tree = first[5:].decode("ascii")
        check(hexadecimal(tree, 2 * self.width), GIT)
        return tree

    def walk(self, ws, prefix, tree):
        pending = [(prefix, tree)]
        while pending:
            folder, oid = pending.pop()
            raw = self.fetch(oid, b"tree", 16 * MiB)
            if self.strict:
                ws.metadata -= len(raw)
                check(ws.metadata >= 0, LIMIT)
            seen = set()
            i = 0
            while i < len(raw):
                zero = raw.index(0, i)
                mode, name = raw[i:zero].split(b" ", 1)
                i = zero + 1
                target = raw[i:i + self.width].hex()
                i += self.width
                check(len(target) == self.width * 2 and b"/" not in name, GIT)
                name = name.decode("utf8")
                key = name.casefold() if self.strict else name
                check(part(name) and key not in seen, UNSAFE)
                seen.add(key)
                path = folder + "/" + name if folder else name
                check(len(path.encode()) <= 2048 and path.count("/") < 64, LIMIT)
                check(owns(ws.roots, path) == prefix, "Tracked child repository conflict")
                if mode == b"40000":
                    yield path, target, None
                    pending.append((path, target))
                else:
                    check(mode in (b"100644", b"100755"), "Links and submodules are unsupported")
                    yield path, target, 0o700 if mode == b"100755" else 0o600

    def lineage(self, ws, record):
        # Read only raw, hash-checked commit headers, never revision
        # expressions, replace refs, log output or a remote-tracking ref.
        oid = record["head"]
        for depth in range(record["commits"]):
            raw = self.fetch(oid, b"commit", MiB)
            ws.metadata -= len(raw)
            check(ws.metadata >= 0, LIMIT)
            header, blank, _ = raw.partition(b"\n\n")
            lines = header.split(b"\n")
            check(blank and len(lines) >= 4 and lines[0].startswith(b"tree ")
                  and lines[1].startswith(b"parent ")
                  and not any(l.startswith((b"parent ", b"tree ")) for l in lines[2:]), RANGE)
            tree = lines[0][5:].decode("ascii")
            oid = lines[1][7:].decode("ascii")
            check(hexadecimal(tree, 2 * self.width) and hexadecimal(oid, 2 * self.width), RANGE)
            if depth == 0:
                tip = tree
        check(oid == self.expected, RANGE)
        return tip

    def baseline(self, ws, prefix, tree):
        # An endpoint map lives only for one repository. Never extract
        # the old files to disk, including deleted or overlaid paths.
        old = {}
        for path, oid, mode in self.walk(ws, prefix, tree):
            ws.old_nodes -= 1
            ws.metadata -= len(path.encode())
            check(ws.old_nodes >= 0 and ws.metadata >= 0, LIMIT)
            if mode is not None:
                size, sha = self.fetch(oid, b"blob", min(128 * MiB, ws.old_bytes))
                if path in ws.baselines:
                    ws.baselines[path] = size, sha, mode
                ws.old_bytes -= size
                old[path] = oid, mode
        return old

    def extract(self, ws, prefix, record, delta):
        with subprocess.Popen(self.command + ["cat-file", "--batch"], env=self.env,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as self.proc:
            try:
                tree = self.tree(self.expected, MiB if delta is not None else 4 * MiB)
                if delta is not None:
                    check(delta, RANGE)
                    base_tree = tree
                    tree = self.lineage(ws, record)
                    old = self.baseline(ws, prefix, base_tree)
                    net_bytes = 0
                for path, oid, mode in self.walk(ws, prefix, tree):
                    if mode is None:
                        ws.directory(path)
                        continue
                    change = None
                    if delta is not None:
                        previous = old.pop(path, None)
                        if previous != (oid, mode):
                            change = delta.pop(path, None)
                            check(change and mode == (previous[1] if previous else 0o600), RANGE)
                    size, sha = ws.blob(self, oid, path, mode)
                    if delta is None and path in ws.baselines:
                        ws.baselines[path] = size, sha, mode
                    if change:
                        net_bytes += size
                        check(size <= 8 * MiB and net_bytes <= 64 * MiB, LIMIT)
                        if change["origin"] == "commit":
                            check(not change["deleted"] and size == change["bytes"]
                                  and sha == change["sha256"], RANGE)
                if delta is not None:
                    for path, (_, mode) in old.items():
                        change = delta.pop(path, None)
                        check(change and mode == 0o600
                              and (change["deleted"] or change["origin"] == "overlay"), RANGE)
                    check(not delta, RANGE)
            finally:
                self.proc.stdin.close()
            check(self.proc.wait() == 0, GIT)
        if delta is not None:
            return dict(path=record["path"], base=self.expected, head=record["head"],
                        commits=record["commits"], base_tree=base_tree, head_tree=tree)


class Workspace:
    def __init__(self, src, roots, changes, compare):
        # A verified range extracts the tip, but its comparison base is
        # the older tree. Include commit-only entries even with no upload.
        self.baselines = {c["path"]: None for c in compare}
        self.src = src
        self.roots = roots
        self.changes = {c["path"]: c for c in changes}
        self.nodes = {}
        self.inputs = {}
        self.modes = {}
        self.remaining = 2 * 1024 * MiB
        self.old_bytes = self.remaining
        self.old_nodes = 150000
        self.metadata = 256 * MiB
        self.count = 0
        for root in roots:
            if root:
                self.parents(root)
                self.reserve(root, True)

    def reserve(self, path, folder):
        key = path.casefold()
        if key in self.nodes:
            check(folder and self.nodes[key] == (path, True), UNSAFE)
            return
        self.nodes[key] = path, folder
        check(len(self.nodes) <= 150000, LIMIT)
        if folder:
            directory((self.src / path).parent)
            (self.src / path).mkdir(mode=0o700)

    def parents(self, path):
        for parent in reversed(Path(path).parents):
            if parent != Path("."):
                self.reserve(str(parent), True)

    def directory(self, path):
        self.reserve(path, True)

    def blob(self, repo, oid, path, mode):
        self.count += 1
        check(self.count <= 100000, LIMIT)
        self.reserve(path, False)
        limit = min(128 * MiB, self.remaining)
        if path in self.changes:
            self.modes[path] = mode
            size, sha = repo.fetch(oid, b"blob", limit)
        else:
            with new(self.src / path, mode) as out:
                size, sha = repo.fetch(oid, b"blob", limit, out)
            self.inputs[path] = size, sha, mode
        self.remaining -= size
        return size, sha

    def validate_changes(self):
        for path, change in self.changes.items():
            if path not in self.modes:
                # A local addition subsequently deleted on disk has no
                # baseline file to omit. Never create it as an intermediate.
                ranged = change.get("origin") in ("commit", "overlay")
                if change["deleted"] and change.get("origin") == "overlay":
                    continue
                check(not change["deleted"] and (ranged or change["staged"] or change["untracked"]),
                      "Missing tracked baseline path")
                self.parents(path)
                self.reserve(path, False)
            elif change["untracked"] and change.get("origin") != "overlay":
                check(change["staged"], "Unexpected tracked baseline path")

    def compare_disk(self, base, files):
        if not self.baselines:
            return
        remaining = 256 * MiB
        for change in files:
            path = change["path"]
            original = self.baselines[path]
            selected = None
            if not change["deleted"]:
                mode = self.inputs[path][2] if path in self.inputs else self.modes.get(path, 0o600)
                selected = change["bytes"], change["sha256"], mode
            try:
                actual = disk_input(base / path, min(remaining, 128 * MiB))
            except (Stop, OSError):
                raise Stop(f"Cannot check remote file. Build stopped: {path}") from None
            if actual is not None:
                remaining -= actual[0]
            if actual not in (original, selected):
                reason = "Remote edit" if original == selected else "Conflicting edits"
                raise Stop(f"{reason}. Compare before rebuilding: {path}")
        note("Remote disk check passed for listed paths")

    def apply(self):
        for path, change in self.changes.items():
            if change["deleted"]:
                note("Omit " + path)
                continue
            size, sha = change["bytes"], change["sha256"]
            data = take(size)
            check(hashlib.sha256(data).hexdigest() == sha, HASH)
            mode = self.modes.get(path, 0o600)
            with new(self.src / path, mode) as out:
                out.write(data)
            self.inputs[path] = size, sha, mode
            note("File " + path + " SHA256 " + sha)

    def verify(self):
        # The directory must contain exactly the approved graph. In particular
        # a deleted file may not reappear before launch.
        pending = [self.src]
        while pending:
            for entry in pending.pop().iterdir():
                name = entry.relative_to(self.src).as_posix()
                mode = entry.lstat().st_mode
                if stat.S_ISDIR(mode):
                    check(self.nodes.get(name.casefold()) == (name, True), UNSAFE)
                    pending.append(entry)
                else:
                    check(stat.S_ISREG(mode) and name in self.inputs, UNSAFE)
        inventory = hashlib.sha256()
        for path, (size, sha, mode) in sorted(self.inputs.items()):
            actual = self.src / path
            check(digest(actual, size) == (size, sha) and stat.S_IMODE(actual.lstat().st_mode) == mode, HASH)
            inventory.update(json.dumps([path, size, sha, mode], separators=(",", ":")).encode() + b"\n")
        return inventory.hexdigest()


def build(argv, src, env):
    child = subprocess.Popen(argv, cwd=src, env=env, shell=False, start_new_session=True,
                             stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        streams = {child.stdout: b"O", child.stderr: b"E"}
        decoders = {f: codecs.getincrementaldecoder("utf8")("replace") for f in streams}
        while streams or child.poll() is None:
            readable, _, _ = select.select([sys.stdin.buffer, *streams], [], [], .25)
            for stream in readable:
                if stream is sys.stdin.buffer:
                    raise Stop("Cancelled or disconnected")
                data = os.read(stream.fileno(), 16384)
                text = decoders[stream].decode(data, final=not data)
                if text:
                    send(streams[stream], text.encode("utf8"))
                if not data:
                    del streams[stream]
        return child.returncode if child.returncode >= 0 else 128 - child.returncode
    finally:
        if child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGTERM)
                try:
                    child.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    os.killpg(child.pid, signal.SIGKILL)
                    child.wait()
            except ProcessLookupError:
                pass
        child.stdout.close()
        child.stderr.close()


def main():
    check(sys.platform == "linux" and sys.version_info >= (3, 9) and os.geteuid() != 0,
          "Expected a dedicated non-root Linux account and Python 3.9+")
    os.umask(0o077)
    expected = take(64).decode("ascii")
    psize, msize = struct.unpack(">II", take(8))
    check(psize <= 65536 and msize <= MiB, LIMIT)
    raw, catalog = take(psize), take(msize)
    check(hashlib.sha256(raw).hexdigest() == expected, HASH)
    plan = json.loads(raw.decode("utf8"), object_pairs_hook=object_pairs)
    check(hashlib.sha256(catalog).hexdigest() == plan["manifest_sha256"], HASH)
    manifest = json.loads(catalog.decode("utf8"), object_pairs_hook=object_pairs)
    roots = validate(plan, manifest)
    home = Path(pwd.getpwuid(os.geteuid()).pw_dir)
    check(str(home) == os.environ.get("HOME") and home != Path("/") and text(str(home), 2048), UNSAFE)
    base = Path(plan["base"])
    directory(home)
    directory(base)
    run = home / ("mint-build-" + plan["run_id"])
    check(base != run and base not in run.parents and run not in base.parents, UNSAFE)
    check(not os.path.lexists(run), "Run directory already exists. No replay")
    run.mkdir(mode=0o700)
    note(f"Run {run} · plan SHA256 {expected}")
    note("Manifest SHA256 " + plan["manifest_sha256"])
    for folder in ("src", "home", "tmp"):
        (run / folder).mkdir(mode=0o700)
    save(run / "build.json", raw)
    save(run / "manifest.json", catalog)
    src = run / "src"
    env = isolated_env(run / "home", run / "tmp")
    os.chdir(run)
    strict = plan["format"] == VERIFIED
    records = manifest["repositories"]
    repos = [Repo(base / name, r.get("base", r["head"]), env, src, strict) for name, r in zip(roots, records)]
    files = manifest["files"]
    ws = Workspace(src, roots, [f for f in files if not strict or f["origin"] != "commit"],
                   files if plan.get("compare_disk") else [])
    verified = []
    for idx, (prefix, repo, record) in enumerate(zip(roots, repos, records)):
        note(f"HEAD {prefix or '.'} {repo.expected}")
        delta = None
        if "base" in record:
            if strict:
                note(f"Checking local HEAD {record['head']} on host")
                delta = {f["path"]: f for f in files if f["repo"] == idx and f["origin"] != "disk"}
            else:
                note(f"Local HEAD {record['head']} · {record['commits']} commits · net files only")
        proof = repo.extract(ws, prefix, record, delta)
        if proof:
            verified.append(proof)
            note(f"Verified range {prefix or '.'} · {proof['commits']} commits · "
                 f"{proof['base']} -> {proof['head']} · trees {proof['base_tree']} -> {proof['head_tree']}")
    ws.validate_changes()
    if strict:
        check(len(verified) == sum("base" in r for r in records) > 0, RANGE)
        note(f"Verified all ranges · disk upload {plan['upload_bytes']} bytes")
    ws.compare_disk(base, files)
    send(b"V" if strict else b"B")
    ws.apply()
    for repo in repos:
        repo.check_head()
    send(b"G")
    decision = take(4)
    check(decision in (b"RUN\n", b"GET\n"), "Launch cancelled")
    receive = decision == b"GET\n"
    check(not receive or plan["artifacts"])
    inputs = ws.verify()
    note("Input SHA256 " + inputs)
    ws.compare_disk(base, files)
    for repo in repos:
        repo.check_head()
    check(not select.select([sys.stdin.buffer], [], [], 0)[0], "Launch cancelled")
    note(f"Launching once in {src}")
    if receive:
        identity = dict(directory=str(run), input_sha256=inputs)
        send(b"H", json.dumps(identity, ensure_ascii=False).encode("utf8"))
    code = build(plan["argv"], src, env)
    note(f"Build exit {code}")
    products = []
    # Buffer the same bounded bytes we hash. Never reopen a product after
    # verification or stream unverified file names to the client.
    blocks = [] if receive else None
    remaining = 64 * MiB
    if code == 0:
        for path in plan["artifacts"]:
            try:
                size, sha = digest(src / path, remaining if receive else 512 * MiB, blocks)
                if receive:
                    remaining -= size
            except (Stop, OSError):
                suffix = " (64 MiB combined return limit)" if receive else ""
                raise Stop(f"Cannot verify artifact {path}{suffix}") from None
            products.append(dict(path=path, bytes=size, sha256=sha))
            note(f"Artifact {path} · {size} bytes · SHA256 {sha}")
    receipt = dict(run_id=plan["run_id"], plan_sha256=expected, manifest_sha256=plan["manifest_sha256"],
                   input_sha256=inputs, repositories=manifest["repositories"], exit_code=code, artifacts=products)
    if strict:
        receipt["verified_ranges"] = verified
    save(run / "result.json", json.dumps(receipt, sort_keys=True, indent=2).encode())
    if receive and code == 0:
        report = dict(receipt, directory=str(run))
        del report["repositories"]
        report.pop("verified_ranges", None)
        send(b"R", json.dumps(report, ensure_ascii=False).encode("utf8"))
        for block in blocks:
            for i in range(0, len(block), 65536):
                send(b"A", block[i:i + 65536])
    return code


if __name__ == "__main__":
    try:
        result = main()
    except Stop as exc:
        send(b"X", str(exc).encode("utf8"))
        result = 125
    except Exception:
        send(b"X", b"Build stopped: invalid metadata, inaccessible path, missing tool or artifact")
        result = 125
    send(b"D", bytes([result]))
    sys.exit(result)
