"""Owner-requested, single-file local updates. No patch language or external commands from a guest."""

from contextlib import ExitStack, contextmanager
import ctypes
import fcntl
import hashlib
import os
from pathlib import Path
import signal
import stat
import subprocess
import sys

import bundle
from evolution import synthesis
from evolution.image import DIAGNOSTIC, check, equal
from probe import digest, encode

MODULE = Path("libraryOS/linux_libos/src/projection/generated.rs")
_DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
_READ = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
_ARCHIVE = "exchange.rs"
_MAXIMUM = 3000


def authorization(work):
    return {**DIAGNOSTIC, "effect_class": "local_source_update",
            "authorization_mode": "explicit_owner_flag", "scope": str(MODULE),
            "evidence_root": str(work), "rollback": "exchange_exact_provisional_inode_only",
            "commit": False, "publish": False}


def validate(old, proposal):
    base = synthesis.parse(old)
    new = proposal["source"]
    model = synthesis.parse(new)
    plan = proposal["inference"]
    equal(model, plan["next"], "Rust bytes do not implement the inference")
    key = next((k for k in ("bytes", "mark") if base[k] is None), None)
    check(key is not None and plan["advanced"] == key, "not an advancing transition")
    check(key == "mark" or base["mark"] is None, "unexpected parent")
    expected = dict(base)
    expected[key] = plan["learned"][key]
    check(expected[key] is not None, "empty proposal")
    equal(expected, model, "rewrite exceeds one new family")
    return synthesis.render(expected)


def stamp(st):
    check(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_uid == os.getuid()
          and stat.S_IMODE(st.st_mode) in (0o600, 0o640, 0o644) and 0 < st.st_size <= _MAXIMUM,
          "unexpected source owner, mode, link count or size")
    return (st.st_dev, st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns)


def inspect(directory, name):
    fd = os.open(name, _READ, dir_fd=directory)
    with os.fdopen(fd, "rb") as f:
        info = os.fstat(fd)
        identity = stamp(info)
        raw = f.read(_MAXIMUM + 1)
        check(len(raw) == info.st_size and stamp(os.fstat(fd)) == identity
              and stamp(os.stat(name, dir_fd=directory, follow_symlinks=False)) == identity,
              "source changed during read")
    text = raw.decode("ascii")
    synthesis.parse(text)
    return identity, text


@contextmanager
def directory(path):
    path = Path(path)
    check(path.is_absolute() and ".." not in path.parts, "directory must be absolute")
    fd = os.open(path.anchor, _DIRECTORY)
    try:
        for part in path.parts[1:]:
            before = fd
            fd = os.open(part, _DIRECTORY, dir_fd=before)
            os.close(before)
        yield fd
    finally:
        os.close(fd)


def current(root=bundle.ROOT):
    with directory(root / MODULE.parent) as at:
        return inspect(at, MODULE.name)


def surrounding(root=bundle.ROOT):
    """Include HEAD, index, changed working files and all untracked source except this module."""
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, timeout=45,
                                       stdin=subprocess.DEVNULL)

    head = git("rev-parse", "HEAD")
    index = digest(git("ls-files", "--stage", "-z"))
    names = git("ls-files", "-zm", "--others", "--exclude-standard")
    files = []
    for name in sorted(set(names.split(b"\0")) - {b"", bytes(MODULE)}):
        path = root / os.fsdecode(name)
        try:
            before = path.lstat()
        except FileNotFoundError:
            files.append([name.hex(), None])
            continue
        if stat.S_ISLNK(before.st_mode):
            content = digest(os.fsencode(os.readlink(path)))
        else:
            check(stat.S_ISREG(before.st_mode), "unrecognized working file")
            with os.fdopen(os.open(path, _READ), "rb") as f:
                content = hashlib.file_digest(f, "sha256").hexdigest()
        after = path.lstat()
        check((before.st_ino, before.st_mode, before.st_size, before.st_mtime_ns)
              == (after.st_ino, after.st_mode, after.st_size, after.st_mtime_ns),
              "source set changed during capture")
        files.append([name.hex(), before.st_mode, content])
    return digest(encode([head.hex(), index, files]))


@contextmanager
def writer():
    """Serialize this writer only. Do not rely on a lock to exclude other editors."""
    with directory(bundle.ROOT / "out/run") as parent:
        fd = os.open("abi-derive.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW | os.O_NONBLOCK,
                     0o600, dir_fd=parent)
        try:
            info = os.fstat(fd)
            check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == os.getuid()
                  and stat.S_IMODE(info.st_mode) == 0o600, "unexpected writer lock")
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            yield
        finally:
            os.close(fd)


@contextmanager
def critical():
    # Delay catchable cancellation only over the filesystem exchange.
    old = signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGINT, signal.SIGTERM, signal.SIGHUP})
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, old)


def exchange(at, store):
    """Preserve the displaced inode under the diagnostic directory even on a race."""
    check(sys.platform == "darwin", "atomic source exchange requires Darwin")
    libc = ctypes.CDLL(None, use_errno=True)
    swap = libc.renameatx_np
    swap.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    if swap(at, os.fsencode(MODULE.name), store, _ARCHIVE.encode(), 0x2 | 0x10):
        code = ctypes.get_errno()
        raise OSError(code, os.strerror(code))


def _file_identity(parent, name):
    # An editor's save may be arbitrary bytes, outside the source grammar.
    st = os.stat(name, dir_fd=parent, follow_symlinks=False)
    check(stat.S_ISREG(st.st_mode) and st.st_uid == os.getuid() and st.st_nlink == 1,
          "unexpected displaced entry, retained both files")
    return st.st_dev, st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns


def _checked_exchange(at, store, expected, incoming):
    """Detect a save between the last inspection and the atomic exchange.

    An editor does not participate in the writer lock. Undo a displacement
    only while the exact version we installed is still at the source path.
    Never interpret an editor's file as a proposal or discard either inode.
    """
    exchange(at, store)
    check(inspect(at, MODULE.name) == incoming, "installed version changed")
    moved = _file_identity(store, _ARCHIVE)
    if moved == expected[0]:
        try:
            if inspect(store, _ARCHIVE) == expected:
                return
        except ValueError:
            # An in-place write can preserve the size and timestamp.
            pass
    check(_file_identity(store, _ARCHIVE) == moved and inspect(at, MODULE.name) == incoming,
          "second change during exchange, retained both files")
    exchange(at, store)
    check(_file_identity(at, MODULE.name) == moved and inspect(store, _ARCHIVE) == incoming,
          "second change during recovery, retained both files")
    raise ValueError("concurrent save restored to source path")


def _check_paths(root, work, at, store):
    for path, fd in ((root / MODULE.parent, at), (work, store)):
        with directory(path) as fresh:
            a, b = os.fstat(fd), os.fstat(fresh)
            check((a.st_dev, a.st_ino) == (b.st_dev, b.st_ino), "changed directory binding")


def _record(store, name, entry):
    """Resolve transaction records relative to the already opened directory."""
    fd = os.open(name, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600, dir_fd=store)
    with os.fdopen(fd, "wb") as out:
        raw = encode(entry)
        check(out.write(raw) == len(raw), "short transaction record")
        out.flush()
        os.fsync(fd)


@contextmanager
def series():
    """A failure in a later round or its replay also undoes earlier rounds."""
    with ExitStack() as journal:
        yield journal
        journal.pop_all()


def _restore(root, work, baseline, candidate, entry, directories):
    """Undo only this exact pair of inodes, most recent exchange first."""
    with critical(), directory(root / MODULE.parent) as at, directory(work) as store:
        check(all(os.path.samestat(old, os.fstat(fd))
                  for old, fd in zip(directories, (at, store), strict=True)),
              "rollback directories changed, retained both files")
        try:
            _check_paths(root, work, at, store)
            check(inspect(at, MODULE.name) == candidate and inspect(store, _ARCHIVE) == baseline,
                  "rollback conflict, retained both files")
            _checked_exchange(at, store, candidate, baseline)
        except BaseException:
            _record(store, "conflict.json", entry)
            raise
        _record(store, "restored.json", entry)


@contextmanager
def provisional(work, baseline, proposal, snapshot, *, root=bundle.ROOT, journal=None):
    """Exchange a canonical module, restoring it on any failed validation.

    On concurrent modification preserve both versions for owner review. Never
    put the old module over an unrelated edit or delete the displaced inode.
    """
    check(work.is_relative_to(root / "out/review") and work.resolve(strict=True) == work,
          "unbound work directory")
    body = validate(baseline[1], proposal)
    check(surrounding(root) == snapshot, "changed checkout")
    with directory(root / MODULE.parent) as at, directory(work) as store:
        info = os.fstat(store)
        check(info.st_dev == os.fstat(at).st_dev and info.st_uid == os.getuid()
              and stat.S_IMODE(info.st_mode) == 0o700, "expected a private local work directory")
        check(inspect(at, MODULE.name) == baseline, "parent changed")
        fd = os.open(_ARCHIVE, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW,
                     0o600, dir_fd=store)
        with os.fdopen(fd, "wb") as out:
            raw = body.encode("ascii")
            check(out.write(raw) == len(raw), "short candidate write")
            out.flush()
            os.fchmod(fd, stat.S_IMODE(baseline[0][2]))
            os.fsync(fd)
        candidate = inspect(store, _ARCHIVE)
        check(candidate[1] == body, "modified provisional file")
        entry = {**authorization(work), "before": digest(baseline[1].encode("ascii")),
                 "after": digest(raw), "surrounding": snapshot}
        directories = os.fstat(at), info
        _record(store, "intent.json", entry)
        pending = False
        try:
            with critical():
                _check_paths(root, work, at, store)
                check(inspect(store, _ARCHIVE) == candidate and inspect(at, MODULE.name) == baseline,
                      "exchange inputs changed")
                try:
                    _checked_exchange(at, store, baseline, candidate)
                except BaseException:
                    _record(store, "conflict.json", entry)
                    raise
                pending = True
            check(inspect(at, MODULE.name) == candidate and inspect(store, _ARCHIVE) == baseline,
                  "exchange displaced an unexpected version")
            check(snapshot == surrounding(root), "source changed before rebuild")
            yield candidate
            check(snapshot == surrounding(root), "source changed during rebuild")
            with critical():
                _check_paths(root, work, at, store)
                check(inspect(store, _ARCHIVE) == baseline and inspect(at, MODULE.name) == candidate,
                      "source changed before acceptance")
                _record(store, "accepted.json", entry)
                if journal is not None:
                    journal.callback(_restore, root, work, baseline, candidate, entry, directories)
                pending = False
        finally:
            if pending:
                _restore(root, work, baseline, candidate, entry, directories)
