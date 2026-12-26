#!/usr/bin/env python3
"""Create independent local repositories for concurrent broker build/test work.

This is a Git/bootstrap helper, not an execution authority or a new broker.
Only committed source and the exact optional compat rootfs input (with the
digest and package manifests that kernel/build.rs and xtask read) are copied.
On APFS the rootfs is a copy-on-write clone: an independent inode whose
unchanged blocks are shared, so a lane does not add another full copy.
A portable host admission checkout config is placed from the creator's
checkout or from an explicitly named file; `prepare` adds it to an existing
lane. Leases, entry-locks and broker state are never copied. Of out/, only
the source's Cargo output is given to the lane, as copy-on-write clones
re-rooted to the lane (`seed_cargo_output`), so a new lane compiles what its
commit changes and stores only what it rebuilds. Normal creates reserve
bootstrap growth on the destination volume, sharing a short admission lock
with creators under the same root. This is not a quota for later builds.
"""

import sys

if __name__ == "__main__" and (not sys.flags.isolated or not sys.flags.no_site):
    sys.stderr.write("use python3 -I -S for parallel workspace bootstrap\n")
    raise SystemExit(64)

import argparse
import ast
from contextlib import ExitStack
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import stat
import subprocess
import time

SCHEMA = "kagiroi.parallel_workspace.v1"
MANIFEST = Path(".git/kagiroi/parallel-workspace.json")
LEASE = Path(".git/kagiroi/parallel-workspace-lease.json")
LEASE_SCHEMA = "kagiroi.parallel_workspace_lease.v1"
MAX_TTL_HOURS = 720
OWNER_PATTERN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:/@-]{0,127}\Z")
# The lease owner of a Task's lane (`kagiroi-task:<id>`, the Task runtime's
# canonical.rs `lane_owner`); the storage lifecycle's TASK_OWNER_PREFIX.
TASK_OWNER_PREFIX = "kagiroi-task:"
# The retired importer left this marker on disk. Its lanes must never
# become normal lanes eligible for seeding, command execution or reclaim.
RETIRED_TASK_MARKER = "task_bootstrap"
COMPAT_ROOTFS = Path("dist/compat/rootfs.cpio")
# kernel/build.rs reads this digest manifest beside the rootfs on every build.
COMPAT_ROOTFS_MANIFEST = Path("dist/compat/rootfs.cpio.sha256")
# xtask treats a rootfs without its package manifest as stale and rebuilds it,
# which the broker then rejects as a changed external compile input.
COMPAT_ROOTFS_PACKAGES = Path("dist/compat/rootfs.packages.txt")
COMPAT_ROOTFS_INPUTS_STAMP = Path("dist/compat/rootfs.cpio.inputs.json")
COMPAT_ROOTFS_BUILDER = Path("scripts/build_compat_rootfs.py")
COMPAT_ROOTFS_INPUTS_SCHEMA = "kagiroi.compat_rootfs.builder_inputs.v1"
COMPAT_ROOTFS_BOOTSTRAP_INPUTS_SCHEMA = "kagiroi.compat_rootfs.bootstrap_inputs.v1"
NAME_PATTERN = re.compile(r"[a-z][a-z0-9]*(?:-[a-z0-9]+)*\Z")


class WorkspaceError(RuntimeError):
    pass


def git_environment():
    environment = {key: value for key, value in os.environ.items()
                   if not key.startswith("GIT_")}
    environment.update(GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1",
                       GIT_TERMINAL_PROMPT="0")
    return environment


def git(repo, *arguments):
    executable = ("/Library/Developer/CommandLineTools/usr/bin/git"
                  if sys.platform == "darwin" else "/usr/bin/git")
    result = subprocess.run(
        [executable, "-c", "core.hooksPath=/dev/null", "-C", str(repo), *arguments],
        env=git_environment(), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
    )
    if result.returncode:
        raise WorkspaceError("git_command_failed:" + arguments[0])
    return result.stdout.decode("utf-8").strip()


def local_path(raw):
    path = Path(os.path.abspath(os.fspath(raw)))
    if any(ord(character) < 32 or ord(character) == 127 for character in str(path)):
        raise WorkspaceError("path_control_character_forbidden")
    for component in (path, *path.parents):
        if component.name in {"Mobile Documents", "CloudStorage"}:
            raise WorkspaceError("cloud_backed_path_forbidden")
        if component.is_symlink():
            raise WorkspaceError("symlink_path_forbidden")
    existing = path
    while not existing.exists():
        existing = existing.parent
    # Reject remote/unknown mounts rather than claiming local filesystem
    # isolation from a pathname alone. No cloud/network fallback is provided.
    if sys.platform == "darwin":
        result = subprocess.run(["/sbin/mount"], capture_output=True, text=True,
                                check=True, env=git_environment())
        mounts = []
        for line in result.stdout.splitlines():
            match = re.fullmatch(r".+ on (.+) \((.+)\)", line)
            if match:
                mounts.append((Path(match[1]), match[2].split(", ")))
        containing = [(mount, flags) for mount, flags in mounts
                      if existing == mount or mount in existing.parents]
        if not containing or "local" not in max(
                containing, key=lambda entry: len(entry[0].parts))[1]:
            raise WorkspaceError("local_filesystem_required")
    elif sys.platform.startswith("linux"):
        local_types = {"ext2", "ext3", "ext4", "xfs", "btrfs", "zfs",
                       "tmpfs", "ramfs", "overlay", "squashfs"}
        containing = []
        for line in Path("/proc/self/mountinfo").read_text().splitlines():
            before, after = line.split(" - ", 1)
            mount = Path(re.sub(r"\\([0-7]{3})",
                                lambda value: chr(int(value[1], 8)), before.split()[4]))
            if existing == mount or mount in existing.parents:
                containing.append((mount, after.split()[0]))
        if not containing or max(containing, key=lambda entry: len(entry[0].parts))[1] not in local_types:
            raise WorkspaceError("local_filesystem_required")
    else:
        raise WorkspaceError("unsupported_platform")
    return path


def repository(raw):
    path = local_path(raw)
    return local_path(git(path, "rev-parse", "--show-toplevel"))


def validate_name(name):
    if len(name) > 64 or not NAME_PATTERN.fullmatch(name):
        raise WorkspaceError("workspace_name_invalid")


def validate_owner(owner):
    if not isinstance(owner, str) or not OWNER_PATTERN.fullmatch(owner):
        raise WorkspaceError("workspace_owner_invalid")


def validate_ttl_hours(ttl_hours):
    if (not isinstance(ttl_hours, int) or isinstance(ttl_hours, bool)
            or not 1 <= ttl_hours <= MAX_TTL_HOURS):
        raise WorkspaceError("workspace_ttl_hours_invalid")


def lease_record(name, owner, state, expires_at, generation, now):
    return {"schema": LEASE_SCHEMA, "contract": "ParallelWorkspaceLeaseV1",
            "name": name, "owner": owner, "state": state,
            "lease_expires_at_unix": expires_at, "generation": generation,
            "updated_at_unix": now,
            # A lease only states the owner's claim on the lane; it never grants
            # deletion of owner changes, acceptance, or execution authority.
            "reclaim_requires": "storage_lifecycle_plan_digest",
            "acceptance_eligible": False, "release_proof": False, "direct_merge": False}


def write_lease(destination, record):
    path = destination / LEASE
    temporary = path.with_name(path.name + ".%d.tmp" % os.getpid())
    payload = (json.dumps(record, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode()
    descriptor = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(descriptor, "wb") as output:
            output.write(payload)
            output.flush()
            os.fsync(output.fileno())
        os.replace(temporary, path)
    except BaseException:
        if temporary.exists():
            temporary.unlink()
        raise
    parent_fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(parent_fd)
    finally:
        os.close(parent_fd)


def read_lease(destination, name):
    """Return the lane lease, or None for a lane created before LeaseV1."""
    path = destination / LEASE
    if path.is_symlink():
        raise WorkspaceError("workspace_lease_invalid")
    if not os.path.lexists(path):
        return None
    try:
        lease = json.loads(path.read_text())
    except (OSError, ValueError) as error:
        raise WorkspaceError("workspace_lease_invalid") from error
    return validate_lease(lease, name)


def validate_lease(lease, name):
    if (not isinstance(lease, dict) or lease.get("schema") != LEASE_SCHEMA
            or lease.get("name") != name or lease.get("state") not in {"active", "released"}
            or not isinstance(lease.get("lease_expires_at_unix"), int)
            or not isinstance(lease.get("generation"), int)
            or any(lease.get(flag) is not False for flag in
                   ("acceptance_eligible", "release_proof", "direct_merge"))):
        raise WorkspaceError("workspace_lease_invalid")
    validate_owner(lease.get("owner"))
    return lease


def lease_state(lease, now):
    if lease is None:
        return "legacy_unleased"
    if lease["state"] == "released":
        return "released"
    return "active" if lease["lease_expires_at_unix"] > now else "expired"


def validate_output_environment():
    for name in ("CARGO_TARGET_DIR", "KAGIROI_OUT_DIR", "CARGO_BUILD_TARGET_DIR",
                 "KAGIROI_BUILD_BROKER_STATE_DIR", "KAGIROI_BUILD_BROKER_EVIDENCE_DIR"):
        if name in os.environ:
            raise WorkspaceError("shared_output_environment_forbidden:" + name)


def write_json_exclusive(path, value):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    payload = (json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode()
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, "wb") as output:
        output.write(payload)
        output.flush()
        os.fsync(output.fileno())
    parent_fd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(parent_fd)
    finally:
        os.close(parent_fd)


def file_identity(metadata):
    return (metadata.st_dev, metadata.st_ino, metadata.st_mode, metadata.st_size,
            metadata.st_mtime_ns, metadata.st_ctime_ns)


CLONE_NOFOLLOW = 0x0001
CLONE_NOOWNERCOPY = 0x0002
AT_FDCWD = -2


def clone_file(input_fd, output_path):
    """Create `output_path` as an APFS clone of `input_fd` (a new inode with
    nlink 1).  False when the platform or filesystem cannot clone; the caller
    then copies bytes."""
    if sys.platform != "darwin":
        return False
    import ctypes
    import errno
    clone = getattr(ctypes.CDLL(None, use_errno=True), "fclonefileat", None)
    if clone is None:
        return False
    clone.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
    clone.restype = ctypes.c_int
    if clone(input_fd, AT_FDCWD, os.fsencode(output_path),
             CLONE_NOFOLLOW | CLONE_NOOWNERCOPY) == 0:
        return True
    error = ctypes.get_errno()
    if error in (errno.ENOTSUP, errno.EXDEV, errno.ENOSYS):
        return False
    raise WorkspaceError("compat_rootfs_clone_failed:" + errno.errorcode.get(error, str(error)))


PROVENANCE_XATTR = b"com.apple.provenance"
# The working tree's clones use their own binding of the same clone call, so
# the compat rootfs copy and the working tree can be exercised separately.
clone_working_tree_file = clone_file


def strip_xattrs(fd):
    """Remove every extended attribute of a clone (git writes files without
    any) apart from the system's provenance attribute, which no process can
    remove and every file this process writes gets anyway."""
    if sys.platform != "darwin":
        return
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    libc.flistxattr.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_size_t, ctypes.c_int]
    libc.flistxattr.restype = ctypes.c_ssize_t
    libc.fremovexattr.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
    libc.fremovexattr.restype = ctypes.c_int
    size = libc.flistxattr(fd, None, 0, 0)
    if size < 0:
        raise WorkspaceError("working_tree_clone_xattr_list")
    if size == 0:
        return
    names = ctypes.create_string_buffer(size)
    size = libc.flistxattr(fd, names, size, 0)
    if size < 0:
        raise WorkspaceError("working_tree_clone_xattr_list")
    for name in names.raw[:size].split(b"\0"):
        if name and name != PROVENANCE_XATTR and libc.fremovexattr(fd, name, 0) != 0:
            raise WorkspaceError("working_tree_clone_xattr_remove")


def git_status_code(repo, *arguments):
    """Exit status of a git command whose status is its answer (0 or 1)."""
    executable = ("/Library/Developer/CommandLineTools/usr/bin/git"
                  if sys.platform == "darwin" else "/usr/bin/git")
    return subprocess.run(
        [executable, "-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false",
         "-C", str(repo), *arguments],
        env=git_environment(), stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False,
    ).returncode


def tree_files(repo, commit):
    """(path, executable) of every file of the commit's tree, or why the tree
    cannot be cloned file by file (an entry other than a regular file)."""
    executable = ("/Library/Developer/CommandLineTools/usr/bin/git"
                  if sys.platform == "darwin" else "/usr/bin/git")
    result = subprocess.run(
        [executable, "-c", "core.hooksPath=/dev/null", "-C", str(repo), "ls-tree", "-r", "-z",
         "--full-tree", "--format=%(objectmode) %(path)", commit],
        env=git_environment(), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False,
    )
    if result.returncode:
        raise WorkspaceError("git_command_failed:ls-tree")
    files = []
    for record in result.stdout.split(b"\0"):
        if not record:
            continue
        mode, _, path = record.partition(b" ")
        if mode not in (b"100644", b"100755"):
            return None, "tree_entry_not_regular"
        parts = path.split(b"/")
        if not path or any(part in (b"", b".", b"..") or part.lower() == b".git" for part in parts):
            return None, "tree_path_not_cloneable"
        files.append((os.fsdecode(path), mode == b"100755"))
    return files, None


def clone_tracked_files(source, destination, files):
    """Clone each listed file of the source's working tree into the lane.
    Returns (files cloned, bytes cloned, why cloning stopped or None)."""
    umask = os.umask(0)
    os.umask(umask)
    cloned = cloned_bytes = 0
    made = set()
    for relative, executable in files:
        original, target = source / relative, destination / relative
        parent = target.parent
        if parent not in made:
            parent.mkdir(parents=True, exist_ok=True)
            made.add(parent)
        try:
            input_fd = os.open(original, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except OSError as error:
            return cloned, cloned_bytes, "source_open:" + (errno_name(error.errno))
        try:
            before = os.fstat(input_fd)
            if not stat.S_ISREG(before.st_mode):
                return cloned, cloned_bytes, "source_entry_not_regular"
            try:
                if not clone_working_tree_file(input_fd, target):
                    return cloned, cloned_bytes, "clone_unsupported"
            except WorkspaceError as error:
                return cloned, cloned_bytes, str(error).replace("compat_rootfs_", "")
        finally:
            os.close(input_fd)
        output_fd = os.open(target, os.O_RDONLY | os.O_NOFOLLOW)
        try:
            metadata = os.fstat(output_fd)
            if (not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
                    or (metadata.st_dev, metadata.st_ino) == (before.st_dev, before.st_ino)):
                raise WorkspaceError("working_tree_clone_not_independent")
            os.fchmod(output_fd, (0o777 if executable else 0o666) & ~umask)
            if getattr(metadata, "st_flags", 0):
                os.chflags(target, 0, follow_symlinks=False)
            strip_xattrs(output_fd)
        finally:
            os.close(output_fd)
        cloned += 1
        cloned_bytes += metadata.st_size
    return cloned, cloned_bytes, None


CARGO_OUTPUT = Path("out/cargo")
BROKER_ACTIVE = Path(".git/kagiroi/build-broker/active.json")
CARGO_SEED_TIMEOUT_SECS = 600


RUSTC_SESSION = re.compile(r"(s-[0-9a-z]{10}-[0-9a-z]{7})-(working|[0-9a-z]{25})\Z")


def cargo_seed_omissions(origin, *, keep_incremental=True):
    """Skip retired rustc sessions when making a *new* lane's seed.

    An APFS clone keeps old blocks alive after rustc replaces them in the
    source. A unit (including its hash) gets its latest finished session,
    never a second generation or a failed -working directory. The final
    name encodes the fixed-width start timestamp before the disambiguator.
    Only recognise Cargo's host and target profile layouts. No attempt is
    made to interpret a build script's outputs or a future session format.
    """
    omitted = set()
    for directory, children, _ in os.walk(origin):
        profile = Path(directory)
        if ".fingerprint" not in children:
            if len(profile.relative_to(origin).parts) >= 2:
                children.clear()
            continue
        children.clear()
        incremental = profile / "incremental"
        if (profile / ".fingerprint").is_symlink() or incremental.is_symlink() or not incremental.is_dir():
            continue
        if not keep_incremental:
            # The profile's artifacts and fingerprints remain reusable. Only
            # rustc's regenerable state would retain another generation of blocks.
            omitted.add(incremental)
            continue
        for unit in incremental.iterdir():
            if (not re.fullmatch(r".+-[0-9a-z]{10,16}", unit.name)
                    or unit.is_symlink() or not unit.is_dir()):
                continue
            sessions = {}
            complete = []
            for entry in unit.iterdir():
                match = RUSTC_SESSION.fullmatch(entry.name)
                if not match or entry.is_symlink() or not entry.is_dir():
                    continue
                lock = unit / (match[1] + ".lock")
                sessions[entry] = lock
                if (match[2] != "working" and not lock.is_symlink() and lock.is_file()
                        and all(not path.is_symlink() and path.is_file()
                                for path in (entry / "dep-graph.bin", entry / "work-products.bin"))):
                    complete.append(entry)
            newest = max(complete, default=None)
            for entry, lock in sessions.items():
                if entry != newest:
                    omitted.add(entry)
                    if lock != sessions.get(newest) and not lock.is_symlink() and lock.is_file():
                        omitted.add(lock)
    return omitted


def clone_cargo_seed(origin, target, active, *, keep_incremental=True):
    """Clone unfiltered subtrees in bulk, with one deadline for the entire seed."""
    deadline = time.monotonic() + CARGO_SEED_TIMEOUT_SECS
    omitted = cargo_seed_omissions(origin, keep_incremental=keep_incremental)
    split = {parent for path in omitted for parent in path.parents
             if parent == origin or origin in parent.parents}

    def copy(entries, destination):
        if os.path.lexists(active):
            raise WorkspaceError("source_flight_started")
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise WorkspaceError("clone_failed")
        # -c clones each file, -p keeps its times; nothing follows a link.
        done = subprocess.run(["/bin/cp", "-cRPp", *map(str, entries), str(destination)],
                              stdin=subprocess.DEVNULL, capture_output=True, check=False,
                              timeout=remaining)
        if done.returncode:
            raise WorkspaceError("clone_failed")

    def selected(directory, destination):
        metadata = directory.lstat()
        if not stat.S_ISDIR(metadata.st_mode):
            raise WorkspaceError("clone_failed")
        destination.mkdir(mode=0o700)
        bulk = []
        for path in directory.iterdir():
            if path in split:
                selected(path, destination / path.name)
            elif path not in omitted:
                bulk.append(path)
        for start in range(0, len(bulk), 64):
            copy(bulk[start:start + 64], destination)
        os.utime(destination, ns=(metadata.st_atime_ns, metadata.st_mtime_ns))

    if omitted:
        selected(origin, target)
    else:
        copy([origin], target)
    return sum(RUSTC_SESSION.fullmatch(path.name) is not None for path in omitted)


def seed_cargo_output(source, destination, working_tree, *, keep_incremental=True):
    """Give the new lane the source's Cargo output as APFS clones.

    A lane created without it compiles every crate again and stores a second
    copy of each artifact. The clones cost no blocks until a file is
    rewritten, so the lane stores only what it rebuilds.

    Cargo decides what is fresh by comparing each source file's modification
    time with the time of the artifact's fingerprint. That stays correct here
    because the lane's files and the output arrive in the state the source
    built them in: a file that is a clone of the source's keeps the source's
    time (and bytes), and a file git wrote for the lane (another commit, or a
    whole checkout) has a time later than every cloned artifact, so its crate
    and the crates that use it are compiled again. Registry dependencies are
    not judged by time. Later checkouts in the lane are ordinary git writes.
    The output names the source checkout in places; relocate_cargo_output
    makes it name the lane, or leaves a unit for Cargo to compile again.

    Nothing is taken while a flight runs in the source: an artifact may be
    half written. The record says what happened; none of it is evidence."""
    origin, target = source / CARGO_OUTPUT, destination / CARGO_OUTPUT
    active = source / BROKER_ACTIVE

    def record(state, **fields):
        return {"state": state, "source": str(origin), "seeded": state == "cloned",
                "working_tree": working_tree.get("copy_mechanism"), **fields}
    if sys.platform != "darwin":
        return record("unsupported_platform")
    try:
        metadata = os.lstat(origin)
    except FileNotFoundError:
        return record("source_has_no_output")
    if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid():
        return record("source_output_not_an_owned_directory")
    if metadata.st_dev != os.stat(destination).st_dev:
        return record("source_on_another_volume")
    if os.path.lexists(active):
        return record("source_flight_active")
    if os.path.lexists(target):
        return record("lane_output_exists")
    refusal = cargo_seed_refusal(source, destination)
    if refusal is not None:
        return record(refusal)
    target.parent.mkdir(mode=0o700, exist_ok=True)
    try:
        omitted = clone_cargo_seed(origin, target, active, keep_incremental=keep_incremental)
        failure = None
    except WorkspaceError as error:
        failure = str(error)
    except (OSError, subprocess.TimeoutExpired):
        failure = "clone_failed"
    if failure is None and os.path.lexists(active):
        failure = "source_flight_started"
    relocation = None
    if failure is None:
        try:
            relocation = relocate_cargo_output(target, source, destination)
        except (OSError, ValueError, WorkspaceError):
            failure = "relocation_failed"
    if failure is not None:
        # The lane is new and this directory is only what was just cloned.
        import shutil
        shutil.rmtree(target, ignore_errors=True)
        return record(failure)
    return record("cloned", relocation=relocation,
                  **({} if keep_incremental else {"incremental": "omitted"}),
                  **({"incremental_sessions_omitted": omitted} if omitted else {}))


# A checkout path whose seeded output can be re-rooted: rustc writes these
# bytes into dep-info unescaped, so replacing them is exact.
CARGO_SEED_ROOT = re.compile(r"(?:/[A-Za-z0-9._@+-]+)+\Z")
PATH_CHARACTER = re.compile(rb"[A-Za-z0-9._@+-]")
CARGO_UNIT_HASH = re.compile(r"-([0-9a-f]{16})\Z")
# cargo/src/cargo/core/compiler/fingerprint/dep_info.rs `EncodedDepInfo`: a
# fake entry count of one, the u8::MAX marker, then format version 1.
CARGO_DEP_INFO_HEADER = b"\x01\x00\x00\x00\xff\x01"
CARGO_SEED_RELOCATION_SCHEMA = "kagiroi.parallel_workspace.cargo_seed_relocation.v1"


def cargo_seed_refusal(source, destination):
    """Why the source's output cannot become the lane's, or None."""
    if not all(CARGO_SEED_ROOT.fullmatch(str(path)) for path in (source, destination)):
        return "checkout_path_not_relocatable"
    try:
        manifest = json.loads((source / MANIFEST).read_bytes())
    except (FileNotFoundError, NotADirectoryError):
        return None
    except (OSError, ValueError):
        return "source_manifest_unreadable"
    seed = manifest.get("cargo_seed") if isinstance(manifest, dict) else None
    # A lane seeded before relocation existed still names the checkout it was
    # seeded from, which this lane's relocation cannot know.
    if isinstance(seed, dict) and seed.get("seeded") is True and "relocation" not in seed:
        return "source_seed_not_relocated"
    return None


def relocate_cargo_output(output, source, destination):
    """Make a cloned Cargo output name the lane instead of the source checkout.

    Cargo keeps the output fresh after the move: it records a unit's inputs
    relative to its package or to the output where it can, and it re-roots a
    build script's recorded OUT_DIR when it reads the script's output. What
    it leaves naming the source is handled here:

    - rustc's dep-info (`deps/*.d`, `build/*/*.d`, `<profile>/*.d`) holds
      absolute paths. Cargo does not read it again, xtask does (the storage
      guest image takes each unit's inputs from it). It is rewritten.
    - The dep-info Cargo keeps in `.fingerprint` records an input outside the
      unit's package (`include!("../../other/x.rs")`) by its absolute path,
      so Cargo would judge the lane's artifact by the source's file. Those
      paths are rewritten, after a strict parse of the binary format.
    - A unit whose artifact or fingerprint holds a source path cannot be
      rewritten: an `env!` value (CARGO_MANIFEST_DIR, which a test compares
      with the one Cargo gives it, or a build script's path), an input rustc
      read by an absolute source path, a tracked environment value, a
      fingerprint that hashes a source path, or a build script whose output
      names the source outside its OUT_DIR. Its fingerprint and rustc dep-info
      are removed, so Cargo compiles it (and what uses it) again.

    Paths inside the source's Cargo output (OUT_DIR, an embedded artifact)
    move with the output, as Cargo treats them. Each rewritten file keeps its
    times: Cargo compares input times with the time of its dep-info file."""
    old, new = os.fsencode(source), os.fsencode(destination)
    names = re.compile(rb"(?<![A-Za-z0-9._@+/-])" + re.escape(old) + rb"(?![A-Za-z0-9._@+-])")
    inside = old + b"/" + os.fsencode(CARGO_OUTPUT)
    profiles = []
    for directory, subdirectories, _ in os.walk(output):
        if ".fingerprint" in subdirectories:
            fingerprints = Path(directory) / ".fingerprint"
            if fingerprints.is_symlink() or not fingerprints.is_dir():
                raise WorkspaceError("cargo_seed_fingerprint_not_a_directory")
            profiles.append(Path(directory))
            subdirectories[:] = []
    summary = {"schema": CARGO_SEED_RELOCATION_SCHEMA, "units_reused": 0, "units_rebuilt": [],
               "files_rewritten": 0}
    for profile in profiles:
        relocate_cargo_profile(profile, output, names, inside, new, summary)
    summary["units_rebuilt"].sort()
    return summary


def relocate_cargo_profile(profile, output, names, inside, new, summary):
    """Relocate one profile directory (the one holding `.fingerprint`)."""
    import shutil
    units = {entry.name: Path(entry.path) for entry in os.scandir(profile / ".fingerprint")
             if entry.is_dir(follow_symlinks=False)}
    # rustc names a unit's files with the hash Cargo names its fingerprint by.
    hashes = {name: match.group(1) for name in units if (match := CARGO_UNIT_HASH.search(name))}
    rustc = {}
    for path in rustc_dep_info_files(profile):
        match = CARGO_UNIT_HASH.search(path.name[:-2])
        rustc.setdefault(match.group(1) if match else None, []).append(path)
    staged, rebuilt = {}, set()
    for name, unit in units.items():
        moved = relocated_unit(unit, rustc.get(hashes[name], []) if name in hashes else [],
                               profile / "build" / name, names, inside, new)
        if moved is None:
            rebuilt.add(name)
        else:
            staged.update(moved)
    removed = {hashes[name] for name in rebuilt if name in hashes}
    for name in rebuilt:
        shutil.rmtree(units[name])
    for digest, paths in rustc.items():
        for path in paths:
            if digest in removed:
                os.unlink(path)
                staged.pop(path, None)
            elif path not in staged:
                # Cargo's copy for other tools, or a unit Cargo no longer
                # tracks: no artifact depends on it, so it only moves.
                data = path.read_bytes()
                if names.search(data):
                    staged[path] = names.sub(new, data)
    for path, data in staged.items():
        replace_keeping_times(path, data)
    summary["files_rewritten"] += len(staged)
    summary["units_reused"] += len(units) - len(rebuilt)
    summary["units_rebuilt"].extend(
        str((profile / name).relative_to(output)) for name in rebuilt)


def rustc_dep_info_files(profile):
    """rustc's dep-info of a profile: deps/, examples/, build/<unit>/, and
    the copies Cargo leaves beside the final artifacts."""
    directories = [profile, profile / "deps", profile / "examples"]
    if (profile / "build").is_dir():
        directories += [Path(entry.path) for entry in os.scandir(profile / "build")
                        if entry.is_dir(follow_symlinks=False)]
    for directory in directories:
        if directory.is_dir() and not directory.is_symlink():
            with os.scandir(directory) as listing:
                yield from (Path(entry.path) for entry in listing
                            if entry.name.endswith(".d") and entry.is_file(follow_symlinks=False))


def names_outside(data, names, inside):
    """Whether `data` names the source checkout outside its Cargo output."""
    for found in names.finditer(data):
        if not names_prefix(data, found.start(), inside):
            return True
    return False


def names_prefix(data, at, prefix):
    """Whether the path at `at` in `data` is `prefix` or below it."""
    following = data[at + len(prefix):at + len(prefix) + 1]
    return (data.startswith(prefix, at)
            and (following == b"/" or PATH_CHARACTER.fullmatch(following) is None))


def relocated_unit(unit, rustc, build, names, inside, new):
    """The rewritten files of one Cargo unit, or None when it must be built
    again (see relocate_cargo_output)."""
    staged, compiled, script_run = {}, False, False
    with os.scandir(unit) as listing:
        entries = list(listing)
    for entry in entries:
        if not entry.is_file(follow_symlinks=False):
            return None
        path = Path(entry.path)
        if entry.name.startswith("dep-"):
            compiled = True
            data = path.read_bytes()
            moved = rewrite_cargo_dep_info(data, names, new)
            if moved is None:
                return None
            if moved != data:
                staged[path] = moved
        elif entry.name.endswith(".json"):
            script_run = script_run or entry.name.startswith("run-")
            if names.search(path.read_bytes()):
                return None
    if compiled and not rustc:
        return None
    for path in rustc:
        data = path.read_bytes()
        if names_outside(data, names, inside):
            return None
        if names.search(data):
            staged[path] = names.sub(new, data)
    if script_run:
        # Cargo replaces the recorded OUT_DIR (root-output) in the script's
        # output with the lane's; any other source path would stay.
        try:
            output = (build / "output").read_bytes()
            recorded = (build / "root-output").read_bytes()
        except FileNotFoundError:
            return None
        if not recorded or any(not names_prefix(output, found.start(), recorded)
                               for found in names.finditer(output)):
            return None
    return staged


def rewrite_cargo_dep_info(data, names, new):
    """Cargo's binary dep-info with each path that names the source checkout
    re-rooted to the lane, or None when it is not exactly that format or a
    tracked environment value names the source."""
    if not data.startswith(CARGO_DEP_INFO_HEADER):
        return None
    out, at = bytearray(CARGO_DEP_INFO_HEADER), len(CARGO_DEP_INFO_HEADER)

    def take(size):
        nonlocal at
        if at + size > len(data):
            raise ValueError("truncated")
        at += size
        return data[at - size:at]

    def count():
        value = take(4)
        out.extend(value)
        return int.from_bytes(value, "little")

    def blob():
        return take(int.from_bytes(take(4), "little"))

    def put(value):
        out.extend(len(value).to_bytes(4, "little") + value)

    def flag():
        value = take(1)
        if value not in (b"\x00", b"\x01"):
            raise ValueError("flag")
        out.extend(value)
        return value == b"\x01"
    try:
        for _ in range(count()):
            flag()  # package-relative (0) or output-relative/absolute (1)
            put(names.sub(new, blob()))
            if flag():  # length and checksum of the input
                out.extend(take(8))
                put(blob())
        for _ in range(count()):
            put(blob())
            if flag():
                value = blob()
                if names.search(value):
                    return None
                put(value)
    except ValueError:
        return None
    if at != len(data) or names.search(bytes(out)):
        return None
    return bytes(out)


def replace_keeping_times(path, data):
    before = os.lstat(path)
    if not stat.S_ISREG(before.st_mode):
        raise WorkspaceError("cargo_seed_entry_not_regular")
    descriptor = os.open(path, os.O_WRONLY | os.O_TRUNC | os.O_NOFOLLOW)
    try:
        view = memoryview(data)
        while view:
            view = view[os.write(descriptor, view):]
    finally:
        os.close(descriptor)
    os.utime(path, ns=(before.st_atime_ns, before.st_mtime_ns), follow_symlinks=False)


# Swift's module caches are keyed by compiler inputs. A lane builds its own
# executable, plugins and producer receipt. Each VM run verifies its disk inputs.
VM_SEED_DIRECTORIES = (
    "out/run/containerization-boot-input-materialization-v1",
    "out/run/containerization-boundary-policy-builder-input-v1",
    "out/swiftpm/containerization-controller-v1/repositories",
    "out/swiftpm/containerization-controller-v1/out/CompilationCache.noindex",
    "out/swiftpm/containerization-controller-v1/out/ModuleCache.noindex",
    "out/swiftpm/containerization-controller-v1/out/SDKExplicitPrecompiledModules",
)


def seed_boundary_vm_inputs(lane):
    if sys.platform != "darwin" or not (lane / MANIFEST).is_file():
        return []
    record = json.loads((lane / MANIFEST).read_bytes())
    if (record.get("schema") != SCHEMA or record.get("complete") is not True
            or record.get("workspace") != str(lane) or RETIRED_TASK_MARKER in record):
        return []
    source = local_path(Path(record["source_repository"]))
    if (not (source / ".git").is_dir() or source == lane
            or source.stat().st_dev != lane.stat().st_dev):
        return []
    needed = [rel for rel in VM_SEED_DIRECTORIES
              if not os.path.lexists(lane / rel) and (source / rel).is_dir()]
    if not needed:
        return []
    # The source broker may enter and leave during a recursive clone. Hold
    # its scheduler lock across the copy, just as maintenance does.
    api = storage_lifecycle()
    copied = []
    try:
        import tempfile
        with api.checkout_mutation_guard(lane), api.checkout_mutation_guard(source):
            for relative in needed:
                src, dst = local_path(source / relative), local_path(lane / relative)
                if os.path.lexists(dst):
                    continue
                dst.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
                fd = os.open(src, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                try:
                    with tempfile.TemporaryDirectory(dir=dst.parent) as staging:
                        clone = Path(staging) / "input"
                        if os.fstat(fd).st_uid == os.geteuid() and clone_file(fd, clone):
                            os.rename(clone, dst)
                            copied.append(relative)
                finally:
                    os.close(fd)
    except api.LifecycleError as error:
        if str(error) not in ("scheduler_busy_keep", "broker_active_keep", "singleflight_active_keep"):
            raise
    return copied


def errno_name(code):
    import errno
    return errno.errorcode.get(code, str(code))


def checkout_working_tree(source, destination, commit, branch, source_dirty):
    """Check out `commit` on `branch` in the new lane (#195 R2).

    When the source's working tree is clean at exactly this commit and on the
    same volume, the lane's files are APFS clones of the source's tracked
    files (new inodes, nothing written to the source, unchanged blocks
    shared). Git then reads the commit into the lane's index and hashes every
    clone; a file git does not find clean is rewritten from the lane's own
    objects (`read-tree --reset -u`), and the working tree must then be clean
    with nothing untracked. Otherwise git checks the commit out as before.
    The record says which, and why."""
    reason = None
    if source_dirty:
        reason = "source_dirty"
    elif git(source, "rev-parse", "HEAD") != commit:
        reason = "source_head_differs"
    elif os.stat(source).st_dev != os.stat(destination).st_dev:
        reason = "source_on_another_volume"
    files = None
    if reason is None:
        files, reason = tree_files(destination, commit)
    cloned = cloned_bytes = 0
    if reason is None:
        cloned, cloned_bytes, reason = clone_tracked_files(source, destination, files)
    if not cloned:
        git(destination, "checkout", "--quiet", "-b", branch, commit)
        return {"copy_mechanism": "git_checkout", "clone_stopped": reason,
                "cloned_files": 0, "cloned_logical_bytes": 0}
    git(destination, "update-ref", "refs/heads/" + branch, commit)
    git(destination, "symbolic-ref", "HEAD", "refs/heads/" + branch)
    git(destination, "read-tree", commit)
    git_status_code(destination, "update-index", "-q", "--refresh")
    verdict = "verified_clone"
    if git_status_code(destination, "diff-files", "--quiet") != 0:
        git(destination, "read-tree", "--reset", "-u", "HEAD")
        verdict = "rewritten_by_git"
    if (git_status_code(destination, "diff-files", "--quiet") != 0
            or git(destination, "status", "--porcelain=v1", "--untracked-files=all")):
        raise WorkspaceError("working_tree_clone_unverified")
    return {"copy_mechanism": "apfs_clone_checked", "clone_stopped": reason,
            "cloned_files": cloned, "cloned_logical_bytes": cloned_bytes,
            "content_check": verdict}


def rootfs_remote_url_allowed(value):
    if (not isinstance(value, str) or not value or value.strip() != value
            or len(value.encode()) > 512 or any(ord(c) < 32 or ord(c) == 127 for c in value)
            or not value.startswith("https://") or "?" in value or "#" in value):
        return False
    host, separator, path = value[len("https://"):].partition("/")
    return bool(separator and host and "@" not in host and ":" not in host and path
                and all(part and part not in (".", "..") for part in path.split("/")))


# Without the address itself: it can hold a password or a token.
COMPAT_ROOTFS_REMOTE_REPAIR = (
    "the address of this repository must be https://HOST/PATH without a user name, password, port, "
    "'?' or '#'. An origin can also be git@github.com:OWNER/NAME.git or "
    "ssh://git@github.com/OWNER/NAME.git. Set KAGIROI_AGENT_WORKSPACE_REMOTE_URL to the https "
    "address of the same repository, and keep it set for the commands that follow")


def github_ssh_as_https(origin):
    """The HTTPS address of the repository that one of GitHub's two SSH
    addresses names, else None. xtask build.rs reads an origin the same way."""
    match = re.fullmatch(r"(?:git@github\.com:|ssh://git@github\.com/)"
                         r"([A-Za-z0-9_-]+)/([A-Za-z0-9._-]+)\.git", origin)
    if match is None or match[2] in (".", ".."):
        return None
    return f"https://github.com/{match[1]}/{match[2]}.git"


def rootfs_remote_input(source):
    """Capture the creator's explicit input, never infer it from a stamp."""
    inherited_present, inherited = False, None
    manifest = local_path(source / MANIFEST)
    if manifest.exists():
        try:
            value = json.loads(manifest.read_bytes())
        except (ValueError, UnicodeError) as error:
            raise WorkspaceError("compat_rootfs_bootstrap_inputs_invalid") from error
        if not isinstance(value, dict) or not isinstance(value.get("compat_rootfs", {}), dict):
            raise WorkspaceError("compat_rootfs_bootstrap_inputs_invalid")
        rootfs = value.get("compat_rootfs", {})
        if "input_contract" in rootfs:
            inputs = rootfs["input_contract"]
            if (value.get("schema") != SCHEMA or value.get("complete") is not True
                    or value.get("workspace") != str(source) or rootfs.get("copied") is not True
                    or not isinstance(inputs, dict)
                    or inputs.get("schema") != COMPAT_ROOTFS_BOOTSTRAP_INPUTS_SCHEMA
                    or inputs.get("acceptance_eligible") is not False
                    or inputs.get("release_proof") is not False
                    or "agent_workspace_remote_url" not in inputs):
                raise WorkspaceError("compat_rootfs_bootstrap_inputs_invalid")
            inherited_present = True
            inherited = inputs["agent_workspace_remote_url"]
            if inherited is not None and not rootfs_remote_url_allowed(inherited):
                raise WorkspaceError("compat_rootfs_bootstrap_inputs_invalid")
            expected = hashlib.sha256(inherited.encode()).hexdigest() if inherited is not None else None
            if ("agent_workspace_remote_url_sha256" not in inputs
                    or inputs["agent_workspace_remote_url_sha256"] != expected):
                raise WorkspaceError("compat_rootfs_bootstrap_inputs_invalid")
    requested = os.environ.get("KAGIROI_AGENT_WORKSPACE_REMOTE_URL")
    if requested is None and "origin" in git(source, "remote").splitlines():
        requested = git(source, "remote", "get-url", "origin")
        requested = github_ssh_as_https(requested) or requested
    if requested is not None:
        if not rootfs_remote_url_allowed(requested):
            raise WorkspaceError("compat_rootfs_remote_url_invalid: " + COMPAT_ROOTFS_REMOTE_REPAIR)
        if inherited_present and requested != inherited:
            raise WorkspaceError("compat_rootfs_bootstrap_remote_conflict")
        return requested
    return inherited


def copy_compat_rootfs(source, destination):
    input_path = local_path(source / COMPAT_ROOTFS)
    if not input_path.exists():
        return {"state": "not_present_in_source", "copied": False}
    output_path = destination / COMPAT_ROOTFS
    output_path.parent.mkdir(mode=0o700, parents=True)
    stamp_path = local_path(source / COMPAT_ROOTFS_INPUTS_STAMP)
    input_paths = [source / COMPAT_ROOTFS_MANIFEST, source / COMPAT_ROOTFS_PACKAGES, stamp_path]
    if stamp_path.exists():
        input_paths.append(source / COMPAT_ROOTFS_BUILDER)
    input_identities = {}
    for path in input_paths:
        path = local_path(path)
        metadata = path.lstat() if path.exists() else None
        if metadata is not None and not stat.S_ISREG(metadata.st_mode):
            raise WorkspaceError("compat_rootfs_input_regular_file_required")
        input_identities[path] = file_identity(metadata) if metadata is not None else None
    remote_input = rootfs_remote_input(source) if stamp_path.exists() else None
    input_fd = os.open(input_path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(input_fd, "rb") as incoming:
        before = os.fstat(incoming.fileno())
        if not stat.S_ISREG(before.st_mode):
            raise WorkspaceError("compat_rootfs_regular_file_required")
        digest = hashlib.sha256()
        cloned = clone_file(incoming.fileno(), output_path)
        if cloned:
            while chunk := incoming.read(1024 * 1024):
                digest.update(chunk)
            output_fd = os.open(output_path, os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(output_fd, "rb") as outgoing:
                metadata = os.fstat(outgoing.fileno())
                if (not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
                        or (metadata.st_dev, metadata.st_ino) == (before.st_dev, before.st_ino)):
                    raise WorkspaceError("compat_rootfs_clone_not_independent")
                os.fchmod(outgoing.fileno(), 0o600)
                os.fsync(outgoing.fileno())
        else:
            output_fd = os.open(output_path,
                                os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
            with os.fdopen(output_fd, "wb") as outgoing:
                while chunk := incoming.read(1024 * 1024):
                    digest.update(chunk)
                    outgoing.write(chunk)
                outgoing.flush()
                os.fsync(outgoing.fileno())
        if (file_identity(before) != file_identity(os.fstat(incoming.fileno()))
                or file_identity(before) != file_identity(input_path.lstat())):
            raise WorkspaceError("compat_rootfs_changed_during_copy")
    copied_digest = hashlib.sha256()
    with output_path.open("rb") as copied:
        while chunk := copied.read(1024 * 1024):
            copied_digest.update(chunk)
    if copied_digest.digest() != digest.digest():
        raise WorkspaceError("compat_rootfs_copy_digest_mismatch")
    source_manifest = local_path(source / COMPAT_ROOTFS_MANIFEST)
    if source_manifest.exists():
        fields = source_manifest.read_text(encoding="utf-8").split()
        if fields != [digest.hexdigest(), COMPAT_ROOTFS.name]:
            raise WorkspaceError("compat_rootfs_manifest_mismatch")
    packages = local_path(source / COMPAT_ROOTFS_PACKAGES)
    if packages.exists():
        packages_fd = os.open(packages, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(packages_fd, "rb") as incoming:
            if not stat.S_ISREG(os.fstat(incoming.fileno()).st_mode):
                raise WorkspaceError("compat_rootfs_packages_regular_file_required")
            packages_raw = incoming.read()
        packages_out = os.open(destination / COMPAT_ROOTFS_PACKAGES,
                               os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(packages_out, "wb") as outgoing:
            outgoing.write(packages_raw)
            outgoing.flush()
            os.fsync(outgoing.fileno())
    manifest_fd = os.open(destination / COMPAT_ROOTFS_MANIFEST,
                          os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(manifest_fd, "w", encoding="utf-8") as manifest:
        manifest.write(f"{digest.hexdigest()}  {COMPAT_ROOTFS.name}\n")
        manifest.flush()
        os.fsync(manifest.fileno())
    input_contract = None
    if stamp_path.exists():
        if stamp_path.stat().st_size > 1024 * 1024:
            raise WorkspaceError("compat_rootfs_inputs_stamp_invalid")
        stamp_bytes = stamp_path.read_bytes()
        try:
            stamp = json.loads(stamp_bytes)
        except (ValueError, UnicodeError) as error:
            raise WorkspaceError("compat_rootfs_inputs_stamp_invalid") from error
        remote_digest = hashlib.sha256(remote_input.encode()).hexdigest() if remote_input is not None else None
        builder_digest = hashlib.sha256((source / COMPAT_ROOTFS_BUILDER).read_bytes()).hexdigest()
        if (not isinstance(stamp, dict) or stamp.get("schema") != COMPAT_ROOTFS_INPUTS_SCHEMA
                or stamp.get("rootfs_sha256") != digest.hexdigest()
                or stamp.get("builder_sha256") != builder_digest
                or "agent_workspace_remote_url_sha256" not in stamp
                or stamp["agent_workspace_remote_url_sha256"] != remote_digest):
            raise WorkspaceError("compat_rootfs_inputs_stamp_mismatch")
        stamp_fd = os.open(destination / COMPAT_ROOTFS_INPUTS_STAMP,
                           os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(stamp_fd, "wb") as outgoing:
            outgoing.write(stamp_bytes)
            outgoing.flush()
            os.fsync(outgoing.fileno())
        input_contract = {
            "schema": COMPAT_ROOTFS_BOOTSTRAP_INPUTS_SCHEMA,
            "agent_workspace_remote_url": remote_input,
            "agent_workspace_remote_url_sha256": remote_digest,
            "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
        }
    for path, identity in input_identities.items():
        metadata = path.lstat() if path.exists() else None
        if (file_identity(metadata) if metadata is not None else None) != identity:
            raise WorkspaceError("compat_rootfs_inputs_changed_during_copy")
    if file_identity(input_path.lstat()) != file_identity(before):
        raise WorkspaceError("compat_rootfs_changed_during_copy")
    if input_contract is not None and rootfs_remote_input(source) != remote_input:
        raise WorkspaceError("compat_rootfs_inputs_changed_during_copy")
    return {"state": "copied", "copied": True, "path": COMPAT_ROOTFS.as_posix(),
            "manifest_path": COMPAT_ROOTFS_MANIFEST.as_posix(),
            "packages_copied": packages.exists(),
            "sha256": digest.hexdigest(), "byte_len": before.st_size,
            "inputs_stamp_copied": input_contract is not None,
            **({"input_contract": input_contract} if input_contract is not None else {}),
            "copy_mechanism": "apfs_clone" if cloned else "byte_copy",
            "hardlinked": False}


def validate_isolation(destination, source):
    local_path(destination)
    if not (destination / ".git").is_dir() or (destination / ".git").is_symlink():
        raise WorkspaceError("independent_git_directory_required")
    if repository(destination) != destination:
        raise WorkspaceError("workspace_git_root_changed")
    common_raw = Path(git(destination, "rev-parse", "--git-common-dir"))
    common = local_path(common_raw if common_raw.is_absolute() else destination / common_raw)
    if common != destination / ".git" or (common / "commondir").exists():
        raise WorkspaceError("shared_git_common_directory_forbidden")
    if (common / "objects/info/alternates").exists():
        raise WorkspaceError("shared_git_objects_forbidden")
    source_text, destination_text = str(source).casefold(), str(destination).casefold()
    if source_text in destination_text or destination_text in source_text:
        # Singleflight's process scan also considers absolute command paths.
        # Reject substring aliases as well as directories nested in the source.
        raise WorkspaceError("source_workspace_path_overlap")
    for relative in ("out", "out/cargo", "out/run", "out/run/build-broker"):
        local_path(destination / relative)
    return common


def validate_source_worktrees(source, destination):
    inventory = git(source, "worktree", "list", "--porcelain", "-z")
    for line in inventory.split("\0"):
        if line.startswith("worktree "):
            worktree = line.removeprefix("worktree ").casefold()
            candidate = str(destination).casefold()
            if worktree in candidate or candidate in worktree:
                raise WorkspaceError("source_workspace_path_overlap")


def destination_storage_contract(helper):
    """AUTO_SCHEMA, REVERSIBLE_KINDS and AUTO_KINDS_RULE of the lane's own
    lifecycle helper, read statically (the destination code is never run)."""
    found = {}
    if helper.is_file() and not helper.is_symlink():
        for node in ast.parse(helper.read_text()).body:
            if isinstance(node, ast.Assign):
                for target in node.targets:
                    if isinstance(target, ast.Name) and target.id in (
                            "AUTO_SCHEMA", "REVERSIBLE_KINDS", "AUTO_KINDS_RULE"):
                        try:
                            found[target.id] = ast.literal_eval(node.value)
                        except ValueError:
                            pass
    return found


def destination_accepts_kinds(contract, kinds):
    """Whether the lane's helper would accept `kinds`: helpers that predate the
    subset rule accept only their full reversible set."""
    reversible = contract.get("REVERSIBLE_KINDS")
    if not isinstance(reversible, tuple) or not kinds or len(set(kinds)) != len(kinds):
        return False
    if contract.get("AUTO_KINDS_RULE") == "reversible_subset":
        return set(kinds) <= set(reversible)
    return list(kinds) == list(reversible)


def inherit_storage_policy(source, destination, owner):
    """Carry the operator's local maintenance opt-in, never leases or caches.

    The lane keeps exactly the kinds the source opted into.  A lane whose own
    helper would reject that config (another schema, or a helper that only
    accepts its full kind set) gets no config instead of a broken one.  A
    Task's lane gets none: its lifecycle is the Task's own retirement and
    sweep (`task_lane_retire`), and it holds candidate changes applied as data.
    This changes only a freshly created lane, never an existing agent's checkout.
    """
    if owner.startswith(TASK_OWNER_PREFIX):
        return {"inherited": False, "reason": "task_lane_lifecycle_owned_by_task"}
    return apply_storage_policy(storage_policy_snapshot(source), destination)


def storage_lifecycle():
    spec = importlib.util.spec_from_file_location(
        "storage_lifecycle_workspace_policy", Path(__file__).with_name("kagiroi_storage_lifecycle.py"))
    lifecycle = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(lifecycle)
    return lifecycle


def storage_policy_snapshot(source):
    """Trusted source preflight, before the source-independent importer runs."""
    config_path = local_path(source / ".git/kagiroi/storage-lifecycle/auto.json")
    if not config_path.is_file():
        return None
    lifecycle = storage_lifecycle()
    try:
        config = lifecycle.validate_auto_config(json.loads(config_path.read_text()))
    except lifecycle.LifecycleError as error:
        raise WorkspaceError(str(error)) from error
    return lifecycle, config, str(config_path)


def apply_storage_policy(snapshot, destination):
    if snapshot is None:
        return {"inherited": False, "reason": "source_auto_disabled"}
    lifecycle, config, config_path = snapshot
    contract = destination_storage_contract(destination / "scripts/kagiroi_storage_lifecycle.py")
    if contract.get("AUTO_SCHEMA") != config["schema"]:
        return {"inherited": False, "reason": "destination_storage_schema_unsupported"}
    if not destination_accepts_kinds(contract, config["kinds"]):
        return {"inherited": False, "reason": "destination_storage_kinds_unsupported",
                "kinds": config["kinds"]}
    # A pressure check on another volume must not evict caches here. Do not
    # silently grant cleanup authority over the new lane's siblings either.
    configured = config.get("workspace_root")
    if configured:
        existing = Path(configured)
        while not existing.exists() and existing != existing.parent:
            existing = existing.parent
        if existing.stat().st_dev != destination.stat().st_dev:
            return {"inherited": False, "reason": "storage_root_on_another_volume"}
    lifecycle.enable_auto(destination, config["policy"], config["workspace_root"],
                          config["excluded"], config["flight_end_interval_secs"],
                          config["flight_end_max_seconds"], config["budget_unmet_max_seconds"],
                          config["min_free_bytes"], config["kinds"])
    return {"inherited": True, "schema": config["schema"], "kinds": config["kinds"],
            "source_config": str(config_path), "leases_or_cache_copied": False}


# Match dev-cycle doctor's low-space threshold and the guest preflight
# growth allowance. No disk blocks are allocated as placeholders.
CREATE_MIN_FREE_BYTES = 30 << 30
CREATE_GROWTH_BYTES = 3_000_000_000
# Three sets of four workers. A released lease does not free disk blocks.
MAX_RESIDENT_LANES = 12
CARGO_SEED_MODES = ("auto", "no-incremental", "none")


def _lock_directory(fd, reason):
    import fcntl
    deadline = time.monotonic() + LANE_LOCK_WAIT_SECS
    while True:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return
        except BlockingIOError:
            if time.monotonic() >= deadline:
                raise WorkspaceError(reason) from None
            time.sleep(0.05)


def _marked_lane(fd):
    """Look for our markers without following a sibling's .git or reading its files."""
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    try:
        with ExitStack() as stack:
            for name in (".git", "kagiroi"):
                if not stat.S_ISDIR(os.stat(name, dir_fd=fd, follow_symlinks=False).st_mode):
                    return False
                fd = os.open(name, flags, dir_fd=fd)
                stack.callback(os.close, fd)
            for name in (MANIFEST.name, "parallel-workspace-failure.json"):
                try:
                    if stat.S_ISREG(os.stat(name, dir_fd=fd, follow_symlinks=False).st_mode):
                        return True
                except FileNotFoundError:
                    pass
    except (FileNotFoundError, NotADirectoryError):
        pass
    return False


def _lane_counts(root_fd, archive_depth=0):
    """Count a creator exactly once, including the interval before it writes a manifest."""
    import fcntl
    creating = resident = 0
    with os.scandir(root_fd) as entries:
        for entry in entries:
            if not entry.is_dir(follow_symlinks=False):
                continue
            archive = archive_depth == 0 and entry.name == ".released"
            if (not archive and archive_depth != 1 and
                    (not NAME_PATTERN.fullmatch(entry.name) or len(entry.name) > 64)):
                continue
            try:
                fd = os.open(entry.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                             dir_fd=root_fd)
            except FileNotFoundError:
                continue  # A released lane was archived during admission.
            try:
                if archive or archive_depth == 1:
                    # archive_released_workspace moves the checkout under a private bucket.
                    resident += _lane_counts(fd, archive_depth + 1)[1]
                    continue
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
                resident += int(_marked_lane(fd))
            except BlockingIOError:
                creating += 1
                resident += 1
            finally:
                os.close(fd)
    return creating, resident


def _available_bytes(fd):
    fs = os.fstatvfs(fd)
    return fs.f_bavail * fs.f_frsize


def _reserve_creation(root, name, minimum):
    """Serialize just observation and claim. The new lane directory holds
    the claim until its FD closes, even on failure or process death. This
    lock is separate from lease operations on .git/kagiroi."""
    import fcntl
    parent = _HeldDirectory(root)
    try:
        _lock_directory(parent.fd, "workspace_capacity_busy")
        parent.check()
        peers, resident = _lane_counts(parent.fd)
        if resident >= MAX_RESIDENT_LANES:
            raise WorkspaceError(f"workspace_lane_limit:resident={resident},limit={MAX_RESIDENT_LANES},"
                                 "reuse_or_retire_idle_lanes")
        available = _available_bytes(parent.fd)
        reserved = peers * CREATE_GROWTH_BYTES
        needed = minimum + reserved + CREATE_GROWTH_BYTES
        if available < needed:
            raise WorkspaceError(f"workspace_capacity_insufficient:available={available},"
                                 f"required={needed},creating={peers},min_free={minimum}")
        try:
            os.mkdir(name, 0o700, dir_fd=parent.fd)
        except FileExistsError as error:
            raise WorkspaceError("workspace_already_exists") from error
        fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                     dir_fd=parent.fd)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            parent.check()
            return fd, {"available_bytes": available, "min_free_bytes": minimum,
                        "resident_lanes_before": resident, "lane_limit": MAX_RESIDENT_LANES,
                        "peer_growth_bytes": reserved, "growth_bytes": CREATE_GROWTH_BYTES}
        except BaseException:
            os.close(fd)
            raise
    finally:
        parent.close()


def create_workspace(source, root, name, ref="HEAD", copy_rootfs=True, *, owner, ttl_hours,
                     host_admission_from=None, from_worktree=None, cargo_seed_mode="auto"):
    validate_output_environment()
    if cargo_seed_mode not in CARGO_SEED_MODES:
        raise WorkspaceError("cargo_seed_mode_invalid")
    validate_name(name)
    validate_owner(owner)
    validate_ttl_hours(ttl_hours)
    source, root = repository(source), local_path(root)
    destination = root / name
    source_text, destination_text = str(source).casefold(), str(destination).casefold()
    if source_text in destination_text or destination_text in source_text:
        raise WorkspaceError("source_workspace_path_overlap")
    validate_source_worktrees(source, destination)
    # Explicit preparation inputs are read and checked before the lane exists,
    # and the bytes read here are the bytes placed: the input is never reopened.
    explicit_admission = None
    if host_admission_from is not None:
        explicit_admission = (local_path(host_admission_from),
                              read_portable_host_admission(host_admission_from, host_home()))
    origin = repository(from_worktree) if from_worktree is not None else source
    if from_worktree is not None:
        if ref != "HEAD":
            raise WorkspaceError("from_worktree_requires_head")
        validate_source_worktrees(origin, destination)
    source_dirty = bool(git(origin, "status", "--porcelain", "--untracked-files=normal"))
    if from_worktree is not None and source_dirty:
        raise WorkspaceError("作業ツリーに未コミットの変更があります。検査する変更をコミットしてから再実行してください")
    commit = git(origin, "rev-parse", "--verify", "--end-of-options", ref + "^{commit}")
    minimum = CREATE_MIN_FREE_BYTES
    # Lifecycle's min_free_bytes triggers maintenance. It is a reason to
    # retain fewer blocks, never to refuse a checkout capable of recovery.
    seed_floor = minimum + CREATE_GROWTH_BYTES
    if not owner.startswith(TASK_OWNER_PREFIX):
        snapshot = storage_policy_snapshot(source)
        if snapshot is not None:
            seed_floor = max(seed_floor, snapshot[1]["min_free_bytes"])
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    claim, capacity = _reserve_creation(root, name, minimum)
    try:
        git(destination, "init", "--quiet", "--template=")
        # A local fetch transfers objects into a new object store. There is no
        # linked worktree, --shared/--reference clone, origin, or external push.
        git(destination, "fetch", "--quiet", "--no-tags", "--depth=1", "--", str(origin), commit)
        branch = "codex/" + name
        working_tree = checkout_working_tree(origin, destination, commit, branch, source_dirty)
        common = validate_isolation(destination, source)
        rootfs = (copy_compat_rootfs(source, destination) if copy_rootfs else
                  {"state": "explicitly_skipped", "copied": False})
        # Recheck after the Git import and rootfs copy. A non-cooperating
        # writer may have consumed the free space observed at admission.
        available = _available_bytes(claim)
        if available < minimum:
            raise WorkspaceError(f"workspace_capacity_lost:available={available},min_free={minimum}")
        capacity["before_seed_bytes"] = available
        capacity["incremental_min_free_bytes"] = seed_floor
        if origin != source:
            cargo_seed = {"state": "different_worktree_source", "seeded": False}
        elif cargo_seed_mode == "none":
            cargo_seed = {"state": "explicitly_skipped", "seeded": False}
        else:
            # Charge this bootstrap and its peers before deciding whether
            # to pin incremental generations from the source.
            keep = (cargo_seed_mode == "auto" and
                    available >= seed_floor + capacity["peer_growth_bytes"] + CREATE_GROWTH_BYTES)
            cargo_seed = seed_cargo_output(source, destination, working_tree, keep_incremental=keep)
        manifest = {
            "schema": SCHEMA, "contract": "ParallelWorkspaceV1",
            "role": "local_workspace_bootstrap", "name": name, "branch": branch,
            "source_repository": str(source), "source_commit": commit,
            "source_dirty_at_creation": source_dirty, "source_working_tree_copied": False,
            # #195 R2: how the committed files were written (clones of the
            # clean source's files, each checked by git, or a checkout).
            "working_tree": working_tree,
            "workspace": str(destination), "git_common_directory": str(common),
            "cargo_target_directory": str(destination / "out/cargo"),
            "evidence_directory": str(destination / "out/run/build-broker"),
            "compat_rootfs": rootfs, "cargo_seed": cargo_seed,
            "bootstrap_capacity": capacity,
            "created_at_unix": int(time.time()),
            "owner": owner, "lease_path": str(destination / LEASE),
            "effect_class": "local_git_workspace_bootstrap",
            "authorization_mode": "explicit_local_bootstrap_invocation",
            "scope": str(destination), "evidence_root": str(destination / MANIFEST.parent),
            "execution_entry": "out/broker/bin/kagiroi-broker",
            "rollback_posture": "retain_workspace_and_review_owned_changes",
            "lifecycle_contract": "ParallelWorkspaceLeaseV1",
            "host_descendant_containment_claim": False, "acceptance_eligible": False,
            "release_proof": False, "direct_merge": False, "complete": True,
        }
        if from_worktree is not None:
            if (git(origin, "rev-parse", "HEAD") != commit or
                    git(origin, "status", "--porcelain", "--untracked-files=normal")):
                raise WorkspaceError("worktree_changed_during_copy")
            manifest["worktree_source"] = str(origin)
        manifest["storage_maintenance"] = inherit_storage_policy(source, destination, owner)
        manifest["host_admission"] = inherit_host_admission(source, destination, owner, explicit_admission)
        write_json_exclusive(destination / MANIFEST, manifest)
        now = int(time.time())
        lease = lease_record(name, owner, "active", now + ttl_hours * 3600, 1, now)
        write_lease(destination, lease)
    except Exception as error:
        # Keep incomplete work for review. Never delete or repair another lane,
        # an ActiveV2 lease, or the source worktree on a bootstrap failure.
        failure = {"schema": "kagiroi.parallel_workspace.bootstrap_failure.v1",
                   "workspace": str(destination), "blocked": True,
                   "blocking_reason": str(error) if isinstance(error, WorkspaceError) else type(error).__name__,
                   "complete": False, "acceptance_eligible": False,
                   "release_proof": False, "direct_merge": False}
        write_json_exclusive(destination / ".git/kagiroi/parallel-workspace-failure.json", failure)
        raise
    finally:
        os.close(claim)
    # The lane is complete here. What it still lacks, with the repair for each
    # item, before any slot wait (read-only; not persisted: the lane changes).
    try:
        summary = readiness_summary(execution_readiness(destination, "dev-cycle"))
    except (WorkspaceError, OSError, ValueError, KeyError, TypeError) as error:
        summary = {"available": False, "reason": f"{type(error).__name__}: {str(error)[:200]}"}
    return {**manifest, "lease": lease, "execution_readiness_summary": summary}


def workspace_status(root, name):
    validate_output_environment()
    validate_name(name)
    destination = local_path(root) / name
    manifest_path = local_path(destination / MANIFEST)
    try:
        manifest = json.loads(manifest_path.read_text())
    except (OSError, ValueError) as error:
        raise WorkspaceError("workspace_manifest_missing_or_invalid") from error
    if (not isinstance(manifest, dict)
            or manifest.get("schema") != SCHEMA or manifest.get("complete") is not True
            or manifest.get("name") != name or manifest.get("workspace") != str(destination)
            or manifest.get("contract") != "ParallelWorkspaceV1"
            or manifest.get("role") != "local_workspace_bootstrap"
            or not isinstance(manifest.get("source_repository"), str)
            or not Path(manifest["source_repository"]).is_absolute()
            or not isinstance(manifest.get("source_commit"), str)
            or not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", manifest["source_commit"])
            or any(manifest.get(flag) is not False for flag in
                   ("acceptance_eligible", "release_proof", "direct_merge",
                    "host_descendant_containment_claim", "source_working_tree_copied"))):
        raise WorkspaceError("workspace_manifest_invalid")
    if RETIRED_TASK_MARKER in manifest:
        raise WorkspaceError("workspace_retired_task_lane")
    common = validate_isolation(destination, Path(manifest["source_repository"]))
    validate_source_worktrees(Path(manifest["source_repository"]), destination)
    if manifest.get("git_common_directory") != str(common):
        raise WorkspaceError("workspace_git_identity_changed")
    for field, relative in (("cargo_target_directory", "out/cargo"),
                            ("evidence_directory", "out/run/build-broker")):
        if manifest.get(field) != str(destination / relative):
            raise WorkspaceError("workspace_output_identity_changed")
    lease = read_lease(destination, name)
    if lease is not None and manifest.get("owner") not in (None, lease["owner"]):
        raise WorkspaceError("workspace_lease_owner_changed")
    return {**manifest, "current_commit": git(destination, "rev-parse", "HEAD"),
            "lease": lease, "lease_state": lease_state(lease, int(time.time())),
            "current_branch": git(destination, "branch", "--show-current"),
            "dirty": bool(git(destination, "status", "--porcelain")),
            "broker_active_present": (common / "kagiroi/build-broker/active.json").exists(),
            "repository_guard_present": (common / "kagiroi/build-singleflight/repository.lock").exists(),
            "status": "isolated_workspace_ready"}


# #239: execution readiness. A read-only diagnosis of the four preparation
# gaps that otherwise surface only after an outer slot wait. It never repairs;
# each repair points at the existing entry (installer, this helper's rootfs
# copy, the runbook's capture commands). Every runtime check stays in place:
# the broker, host admission and the boundary-policy validator recheck at
# execution, since the lane can change while a run waits.
READINESS_SCHEMA = "kagiroi.parallel_workspace.execution_readiness.v1"
READINESS_ITEMS = ("broker", "host_admission", "compat_rootfs", "boundary_metadata")
# True: the planned execution needs the item. "plan_dependent": only some plans
# need it (boundary-policy is selected by the changed-impact plan, which this
# diagnosis does not compute); it is reported but never blocks unless the
# caller requires it with --require.
READINESS_PROFILES = {
    # Any broker flight: the entry must answer for the current source.
    "broker-command": {"broker": True},
    # `cargo run --package xtask -- dev --changed`: the broker classifies xtask
    # `dev` as a kernel-build consumer of dist/compat/rootfs.cpio, and the cycle,
    # controller and managed gates need the checkout's host admission config.
    "dev-cycle": {"broker": True, "host_admission": True, "compat_rootfs": True,
                  "boundary_metadata": "plan_dependent"},
    # The same cycle when its plan runs live: xtask then also requires the
    # rootfs inputs stamp (a rootfs without it is stale: inputs_stamp_missing).
    "dev-cycle-live": {"broker": True, "host_admission": True, "compat_rootfs": True,
                       "boundary_metadata": "plan_dependent"},
}
LIVE_PROFILES = frozenset({"dev-cycle-live"})
READINESS_NOT_READY_EXIT = 75
BROKER_ENTRY = Path("out/broker/bin/kagiroi-broker")
BROKER_ENTRY_LOCK = Path("out/broker/entry-lock.v1.json")
BROKER_INSTALL = "python3 -I -S scripts/kagiroi_broker_install.py"
SOURCE_GENERATION_SCHEMA = "kagiroi.build_source_generation.v1"
HOST_ADMISSION_CONFIG = Path(".git/kagiroi/host-admission.json")
# The Rust reader's bound (tools/kagiroi_broker/src/host_admission.rs Config::read).
HOST_ADMISSION_WAIT_MAX_MS = 15 * 60 * 1000
COMPAT_ROOTFS_MAX_BYTES = 1536 << 20  # the broker's external compile input limit
# The boundary-policy validator's capture contract (xtask/src/cmd/boundary_policy.rs
# KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2):
# the broker log path, the capture path, the scope and the exact cargo argv.
# The validator accepts nothing else, so these are not choices of the caller.
BOUNDARY_CAPTURE_DIRECTORY = Path("out/review/boundary-policy-v2")
BOUNDARY_CAPTURE_TIMEOUT_SECS = 600
BOUNDARY_CAPTURES = (
    # (id, capture, broker log, scope, cargo argv)
    ("kernel", BOUNDARY_CAPTURE_DIRECTORY / "cargo-metadata.json",
     BOUNDARY_CAPTURE_DIRECTORY / "cargo-metadata-broker.log",
     "boundary-policy-v2-cargo-metadata",
     ("cargo", "metadata", "--locked", "--offline", "--format-version", "1")),
)


def boundary_capture_arguments(capture, scope, argv):
    """The broker arguments after the entry path (a wrapper such as the hostslot
    adapter takes exactly these after its `--`)."""
    return ["--scope", scope, "--execution-class", "authority-free-local-diagnostic",
            "--timeout-secs", str(BOUNDARY_CAPTURE_TIMEOUT_SECS),
            "--capture-stdout", capture.as_posix(), "--", *argv]


def boundary_capture_command(capture, log, scope, argv):
    """The runbook's exact capture command, run from the lane root. The log
    must be written at `log`: the validator reads the terminal reference there."""
    return " ".join([BROKER_ENTRY.as_posix(), *boundary_capture_arguments(capture, scope, argv)]
                    ) + f" > {log.as_posix()} 2>&1"
BROKER_TERMINAL_ROOT = Path("out/run/build-broker/owner-artifacts-v2")


def _readiness_item(status, reason, **fields):
    return {"status": status, "reason": reason, **fields}


def broker_readiness(destination, run=subprocess.run):
    """The entry answers its pure source-generation query only after its
    entry-lock, binary digest, checkout and source inputs match."""
    if not (destination / BROKER_ENTRY).is_file():
        return _readiness_item("not_ready", "broker_entry_missing", repair=BROKER_INSTALL)
    if not (destination / BROKER_ENTRY_LOCK).is_file():
        return _readiness_item("not_ready", "broker_entry_lock_missing", repair=BROKER_INSTALL)
    try:
        # The caller's own environment: an ambient secret the broker refuses
        # is a readiness gap of this caller, not something to hide here.
        answer = run([str(destination / BROKER_ENTRY), "--print-source-generation"],
                     cwd=destination, stdin=subprocess.DEVNULL, capture_output=True,
                     check=False, timeout=60)
    except (OSError, subprocess.SubprocessError) as error:
        return _readiness_item("not_checked", "broker_query_failed_to_run",
                               detail=type(error).__name__)
    try:
        value = json.loads(answer.stdout) if len(answer.stdout) <= 1 << 20 else None
    except (ValueError, UnicodeError):
        value = None
    if (answer.returncode == 0 and isinstance(value, dict)
            and value.get("schema") == SOURCE_GENERATION_SCHEMA
            and value.get("algorithm") == "sha256"
            and isinstance(value.get("digest"), str)
            and re.fullmatch(r"sha256:[0-9a-f]{64}", value["digest"])):
        return _readiness_item("ready", "entry_answered_for_current_source",
                               source_generation=value["digest"])
    reason = value.get("blocking_reason") if isinstance(value, dict) else None
    if not isinstance(reason, str) or not re.fullmatch(r"[a-z0-9_:.-]{1,128}", reason):
        reason = "broker_query_rejected"
    repair = (BROKER_INSTALL if reason.startswith("broker_entry_")
              else "run the broker without the environment it rejected (caller environment)")
    return _readiness_item("not_ready", reason, exit_code=answer.returncode, repair=repair)


_HOSTSLOT_ADAPTER = None


def _load_hostslot_adapter():
    global _HOSTSLOT_ADAPTER
    if _HOSTSLOT_ADAPTER is None:
        spec = importlib.util.spec_from_file_location(
            "kagiroi_hostslot_adapter", Path(__file__).resolve().parent / "kagiroi_hostslot_adapter.py")
        adapter = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(adapter)
        _HOSTSLOT_ADAPTER = adapter
    return _HOSTSLOT_ADAPTER


class ReadinessReadError(Exception):
    """A diagnosis input could not be read as a bounded regular file."""


def _bounded_read(path, limit):
    """The adapter's reviewed reader: O_NOFOLLOW|O_NONBLOCK, a regular file of
    this user with one link, at most `limit` bytes, unchanged while read. A
    FIFO, directory or oversized file is a typed refusal, never a stall."""
    adapter = _load_hostslot_adapter()
    try:
        return adapter.regular_read(Path(path), limit=limit)[0]
    except adapter.Blocked as error:
        raise ReadinessReadError(str(error)) from error
    except OSError as error:
        raise ReadinessReadError(errno_name(error.errno) if error.errno else type(error).__name__) from error


def _regular_file(path):
    try:
        return stat.S_ISREG(os.lstat(path).st_mode)
    except FileNotFoundError:
        return False


HOST_ADMISSION_REFERENCE = ("docs/ops/runbooks/issue195-admission-cutover.md "
                            "(共用 host の切替前調査: the checkout config of a cut-over checkout)")


def prepare_command(destination):
    """The `prepare` invocation for this lane, run from the lane root. The
    owner is the lease's own (prepare is owner-only); a lane whose lease
    cannot be read shows a placeholder rather than a guessed owner."""
    try:
        lease = read_lease(destination, destination.name)
        owner = lease["owner"] if lease is not None else "<lease owner>"
    except WorkspaceError:
        owner = "<lease owner>"
    return " ".join(["python3 -I -S scripts/kagiroi_parallel_workspace.py prepare",
                     shlex.quote(destination.name), "--root", shlex.quote(str(destination.parent)),
                     "--owner", shlex.quote(owner)])


def host_admission_repair(destination):
    return (prepare_command(destination) + " --host-admission-from "
            "<host-admission.json of a checkout already cut over (mode=shared)>")


def host_admission_readiness(destination):
    try:
        os.lstat(destination / HOST_ADMISSION_CONFIG)
    except FileNotFoundError:
        return _readiness_item("not_ready", "host_admission_config_missing",
                               repair=host_admission_repair(destination),
                               repair_reference=HOST_ADMISSION_REFERENCE)
    item = _host_admission_readiness(destination)
    if item["status"] == "not_ready" and "repair" not in item:
        # The file exists but is not a valid checkout config: prepare never
        # overwrites it, so the repair is manual first.
        item["repair"] = ("manual: the lane's .git/kagiroi/host-admission.json exists but is refused ("
                          + item["reason"] + "); prepare does not overwrite it. Inspect it, move it out "
                          "of .git/kagiroi yourself, then run: " + host_admission_repair(destination))
        item["repair_reference"] = HOST_ADMISSION_REFERENCE
    return item


def _host_admission_readiness(destination):
    adapter = _load_hostslot_adapter()
    try:
        # The existing reviewed reader: exact keys, schema, private regular
        # file, ledger scope, policy contract and the ledger's own schema.
        value = adapter.verify_checkout_config(destination, Path.home())
    except adapter.Blocked as error:
        return _readiness_item("not_ready", str(error))
    except OSError as error:
        return _readiness_item("not_ready", "host_admission_config_unreadable",
                               detail=errno_name(error.errno))
    wait, resident = value.get("admission_wait_ms"), value.get("delegating_resident_bytes")
    headroom = value["policy"].get("controller_headroom_bytes")
    if type(wait) is not int or not 0 <= wait <= HOST_ADMISSION_WAIT_MAX_MS:
        return _readiness_item("not_ready", "host_admission_config_invalid")
    if (type(resident) is not int or type(headroom) is not int
            or not 0 < resident <= headroom):
        return _readiness_item("not_ready", "host_admission_delegating_resident_invalid")
    not_checked = ["policy_normalization (HostRamConfig validate and policy equality)"]
    if value.get("storage_parent") is not None:
        not_checked.append("storage_parent_transport")
    return _readiness_item("ready_partial", "checkout_config_checks_passed", mode=value["mode"],
                           not_checked=not_checked)


COMPAT_ROOTFS_REFERENCE = "docs/ops/runbooks/workflow-gates.md (Common Baseline)"
# This helper has no entry that adds or replaces the rootfs of an existing
# lane, so the repair is manual guidance, never a command that does not exist.
COMPAT_ROOTFS_MANUAL_REPAIR = (
    "manual: create a new lane (without --skip-compat-rootfs) from a checkout whose "
    "dist/compat rootfs set is complete{stamp}, or use an existing lane whose readiness "
    "reports this item ready; this helper does not add, replace or download a rootfs")


def compat_rootfs_repair(destination, stamp=False):
    return COMPAT_ROOTFS_MANUAL_REPAIR.format(
        stamp=" and carries a matching inputs stamp" if stamp else "")


def present(path):
    """Whether a name exists (not following it). Only NotFound means absent;
    any other failure to look is raised, never read as absent."""
    try:
        os.lstat(path)
    except FileNotFoundError:
        return False
    return True


def compat_rootfs_readiness(destination, live=False):
    """`live`: the plan runs live, where xtask treats a rootfs without its
    inputs stamp as stale. Otherwise the stamp's absence is reported in the
    item's `live` field and does not block."""
    item = _compat_rootfs_readiness(destination)
    if item["status"] == "not_ready" and "repair" not in item:
        item["repair"] = compat_rootfs_repair(destination)
        item["repair_reference"] = COMPAT_ROOTFS_REFERENCE
    if item["status"] != "ready_partial":
        return item
    if item["inputs_stamp"] == "absent":
        missing = _readiness_item("not_ready", "compat_rootfs_inputs_stamp_missing",
                                  repair=compat_rootfs_repair(destination, stamp=True),
                                  repair_reference=COMPAT_ROOTFS_REFERENCE)
        if live:
            return {**missing, "sha256": item["sha256"]}
        item["live"] = missing
    else:
        item["live"] = _readiness_item("ready_partial", "inputs_stamp_matches",
                                       not_checked=item["not_checked"])
    return item


def _compat_rootfs_readiness(destination):
    path = destination / COMPAT_ROOTFS
    try:
        os.lstat(path)
    except FileNotFoundError:
        return _readiness_item("not_ready", "compat_rootfs_missing")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as incoming:
        before = os.fstat(incoming.fileno())
        if not stat.S_ISREG(before.st_mode):
            return _readiness_item("not_ready", "compat_rootfs_nonregular")
        if before.st_size > COMPAT_ROOTFS_MAX_BYTES:
            return _readiness_item("not_ready", "compat_rootfs_size_limit_exceeded")
        digest = hashlib.sha256()
        while chunk := incoming.read(1024 * 1024):
            digest.update(chunk)
        if file_identity(before) != file_identity(os.fstat(incoming.fileno())):
            return _readiness_item("not_checked", "compat_rootfs_changed_during_check")
    manifest = destination / COMPAT_ROOTFS_MANIFEST
    if not _regular_file(manifest):
        return _readiness_item("not_ready", "compat_rootfs_manifest_mismatch",
                               sha256=digest.hexdigest())
    try:
        manifest_fields = _bounded_read(manifest, 4096).decode("utf-8").split()
    except (ReadinessReadError, UnicodeError) as error:
        return _readiness_item("not_ready", "compat_rootfs_manifest_unreadable", detail=str(error))
    if manifest_fields != [digest.hexdigest(), COMPAT_ROOTFS.name]:
        return _readiness_item("not_ready", "compat_rootfs_manifest_mismatch",
                               sha256=digest.hexdigest())
    if not _regular_file(destination / COMPAT_ROOTFS_PACKAGES):
        # xtask treats a rootfs without its package list as stale and rebuilds
        # it, which the broker then rejects as a changed compile input.
        return _readiness_item("not_ready", "compat_rootfs_packages_missing")
    stamp_path = destination / COMPAT_ROOTFS_INPUTS_STAMP
    stamp_state = "absent"
    if present(stamp_path):
        try:
            stamp = json.loads(_bounded_read(stamp_path, 1 << 20))
            builder = hashlib.sha256(_bounded_read(destination / COMPAT_ROOTFS_BUILDER, 4 << 20)).hexdigest()
        except ReadinessReadError as error:
            return _readiness_item("not_ready", "compat_rootfs_inputs_unreadable", detail=str(error))
        except (ValueError, UnicodeError):
            return _readiness_item("not_ready", "compat_rootfs_inputs_stamp_invalid")
        if (not isinstance(stamp, dict) or stamp.get("schema") != COMPAT_ROOTFS_INPUTS_SCHEMA
                or stamp.get("rootfs_sha256") != digest.hexdigest()
                or stamp.get("builder_sha256") != builder):
            return _readiness_item("not_ready", "compat_rootfs_inputs_stamp_mismatch")
        # The canonical reader (xtask build.rs resolve_compat_rootfs_remote_url)
        # takes the remote from this lane's bootstrap manifest, else from the
        # environment or origin; a stamp made for another remote is stale there.
        try:
            remote = rootfs_remote_input(destination)
        except WorkspaceError as error:
            reason, _, repair = str(error).partition(": ")
            return _readiness_item("not_ready", reason, **({"repair": "manual: " + repair} if repair else {}))
        expected = hashlib.sha256(remote.encode()).hexdigest() if remote is not None else None
        if "agent_workspace_remote_url_sha256" not in stamp or stamp["agent_workspace_remote_url_sha256"] != expected:
            return _readiness_item("not_ready", "compat_rootfs_inputs_remote_mismatch")
        stamp_state = "matches_rootfs_builder_and_remote_input"
    return _readiness_item("ready_partial", "rootfs_digest_matches_manifest",
                           sha256=digest.hexdigest(), byte_len=before.st_size,
                           inputs_stamp=stamp_state,
                           not_checked=["xtask package-set freshness against the current builder inputs"])


def _capture_terminal(destination, log_path):
    """The BuildFlightBrokerTerminalV2 that the capture's broker log names, by
    the validator's own rule (an absolute, normalized `evidence=` reference
    under the owner-artifact root ending in terminal.json)."""
    root = destination / BROKER_TERMINAL_ROOT
    terminals = []
    for record in _bounded_read(log_path, 1 << 20).split(b"\n"):
        record = record.strip()
        if not record.startswith(b"evidence="):
            continue
        raw = Path(record[len(b"evidence="):].decode("utf-8", "strict"))
        if (raw.is_absolute() and raw == Path(os.path.normpath(raw)) and raw.name == "terminal.json"
                and root in raw.parents):
            terminals.append(raw)
    return terminals


def _capture_result_check(terminal, scope, argv):
    """The validator also requires the flight's result.json beside the terminal
    to carry the exact cargo argv and the canonical scope digest. The broker
    adopts a completed flight with the same tree, argv and environment whatever
    its scope (`request_metadata.scope_in_action_identity` is false), so a
    capture taken once under another scope stays non-canonical here."""
    try:
        result = json.loads(_bounded_read(terminal.parent / "result.json", 16 << 20))
    except (ReadinessReadError, ValueError, UnicodeError) as error:
        return _readiness_item("not_ready", "capture_result_unreadable", detail=str(error)[:200])
    metadata = result.get("request_metadata") if isinstance(result, dict) else None
    if not isinstance(result, dict) or result.get("command") != list(argv):
        return _readiness_item("not_ready", "capture_command_not_canonical")
    expected = hashlib.sha256(scope.encode()).hexdigest()
    actual = metadata.get("scope_digest") if isinstance(metadata, dict) else None
    if actual != expected:
        return _readiness_item(
            "not_ready", "capture_scope_not_canonical", expected_scope_digest=expected,
            recorded_scope_digest=actual if isinstance(actual, str) else None,
            note="the broker adopts the completed flight for the same tree, argv and "
                 "environment regardless of scope; the capture binds again only for a "
                 "flight the broker does not adopt (for example after a source change)")
    return None


def boundary_metadata_readiness(destination, source_generation):
    captures = {}
    worst = "ready_partial"
    repairs = []
    for capture_id, capture, log, scope, argv in BOUNDARY_CAPTURES:
        command = boundary_capture_command(capture, log, scope, argv)
        if not _regular_file(destination / capture) or not _regular_file(destination / log):
            captures[capture_id] = _readiness_item("not_ready", "capture_missing", repair=command)
        else:
            try:
                terminals = _capture_terminal(destination, destination / log)
            except ReadinessReadError as error:
                terminals = None
                captures[capture_id] = _readiness_item(
                    "not_ready", "capture_log_unreadable", detail=str(error), repair=command)
            except UnicodeError:
                terminals = []
            if terminals is None:
                pass
            elif len(terminals) != 1:
                captures[capture_id] = _readiness_item(
                    "not_ready", "capture_terminal_reference_invalid", repair=command)
            else:
                try:
                    terminal = json.loads(_bounded_read(terminals[0], 16 << 20))
                    recorded = terminal["source_generation"]
                except (ReadinessReadError, ValueError, UnicodeError, KeyError, TypeError):
                    recorded = None
                if not isinstance(recorded, str) or not re.fullmatch(r"[0-9a-f]{64}", recorded):
                    captures[capture_id] = _readiness_item(
                        "not_ready", "capture_terminal_unreadable", repair=command)
                elif source_generation is None:
                    captures[capture_id] = _readiness_item(
                        "not_checked", "current_source_generation_unavailable",
                        capture_source_generation="sha256:" + recorded,
                        repair="make the broker item ready first, then rerun this diagnosis")
                elif "sha256:" + recorded != source_generation:
                    captures[capture_id] = _readiness_item(
                        "not_ready", "capture_stale_for_source_generation",
                        capture_source_generation="sha256:" + recorded, repair=command)
                else:
                    refused = _capture_result_check(terminals[0], scope, argv)
                    if refused is not None:
                        refused["repair"] = command
                    captures[capture_id] = refused or _readiness_item(
                        "ready_partial", "capture_terminal_matches_source_generation")
        # Where the validator looks, always: a capture written anywhere else
        # (or under another scope) is a missing capture for the validator.
        captures[capture_id].update(
            scope=scope, capture_path=capture.as_posix(), log_path=log.as_posix(),
            timeout_secs=BOUNDARY_CAPTURE_TIMEOUT_SECS,
            broker_arguments=boundary_capture_arguments(capture, scope, argv))
        if captures[capture_id]["status"] == "not_ready":
            repairs.append(command)
        rank = {"ready_partial": 0, "not_checked": 1, "not_ready": 2}
        if rank[captures[capture_id]["status"]] > rank[worst]:
            worst = captures[capture_id]["status"]
    fields = {}
    unchecked = [capture["repair"] for capture in captures.values()
                 if capture["status"] == "not_checked" and capture.get("repair")]
    if repairs:
        # Both captures in one line from the lane root; the redirect needs the directory.
        fields["repair"] = " && ".join(
            ["mkdir -p " + BOUNDARY_CAPTURE_DIRECTORY.as_posix(), *repairs])
        if unchecked:
            fields["repair_note"] = unchecked[0]
    elif unchecked:
        fields["repair"] = unchecked[0]
    notes = [capture_id + ": " + capture["note"] for capture_id, capture in captures.items()
             if capture.get("note")]
    if notes:
        fields["notes"] = notes
    return _readiness_item(worst, "per_capture", captures=captures, **fields, not_checked=[
        "captured stdout transaction, immutable payload digest and terminal custody "
        "(the boundary-policy validator checks them at execution)"])


def execution_readiness(destination, profile, required_items=(), run=subprocess.run):
    if profile not in READINESS_PROFILES:
        raise WorkspaceError("readiness_profile_unknown")
    requirements = {item: READINESS_PROFILES[profile].get(item, False) for item in READINESS_ITEMS}
    for item in required_items:
        if item not in READINESS_ITEMS:
            raise WorkspaceError("readiness_item_unknown")
        requirements[item] = True
    started = time.monotonic_ns()
    items, source_generation = {}, None
    live = profile in LIVE_PROFILES
    checks = {"host_admission": host_admission_readiness,
              "compat_rootfs": lambda lane: compat_rootfs_readiness(lane, live=live)}
    for item in READINESS_ITEMS:
        item_started = time.monotonic_ns()
        try:
            if requirements[item] is False:
                result = _readiness_item("not_required", "not_needed_by_" + profile)
            elif item == "broker":
                result = broker_readiness(destination, run=run)
                source_generation = result.get("source_generation")
            elif item == "boundary_metadata":
                result = boundary_metadata_readiness(destination, source_generation)
            else:
                result = checks[item](destination)
        except (ReadinessReadError, WorkspaceError, OSError, ValueError, UnicodeError,
                KeyError, TypeError, subprocess.SubprocessError) as error:
            # One item's unexpected failure is that item's result: the other
            # items are still diagnosed in the same pass.
            result = _readiness_item("not_checked", "readiness_check_failed",
                                     detail=f"{type(error).__name__}: {str(error)[:200]}")
        result["required"] = requirements[item]
        result["elapsed_ms"] = (time.monotonic_ns() - item_started) // 1_000_000
        items[item] = result
    blocking = [item for item, result in items.items()
                if result["required"] is True and result["status"] in ("not_ready", "not_checked")]
    warnings = [item for item, result in items.items()
                if result["required"] == "plan_dependent" and result["status"] in ("not_ready", "not_checked")]
    return {
        "schema": READINESS_SCHEMA, "profile": profile, "workspace": str(destination),
        "items": items, "blocking_items": blocking, "plan_dependent_warnings": warnings,
        "next_steps": readiness_next_steps(items),
        "ready": not blocking,
        "checked_at_unix_ms": time.time_ns() // 1_000_000,
        "elapsed_ms": (time.monotonic_ns() - started) // 1_000_000,
        "runtime_checks_kept": True,
        "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
    }


def readiness_next_steps(items):
    """Every gap of this pass in one list, in dependency order (the broker
    first: the capture binding needs its source generation), each with its
    repair, so one round of repairs is enough rather than one per rerun."""
    steps = []
    for item in READINESS_ITEMS:
        result = items[item]
        if result["required"] is not False and result["status"] in ("not_ready", "not_checked"):
            steps.append({"item": item, "blocking": result["required"] is True,
                          "reason": result["reason"], "repair": result.get("repair"),
                          **{key: result[key] for key in ("repair_reference", "repair_note", "notes")
                             if key in result}})
        live = result.get("live")
        if (result["required"] is not False and isinstance(live, dict)
                and live.get("status") == "not_ready"):
            steps.append({"item": item + ".live", "blocking": False, "when": "the plan runs live",
                          "reason": live["reason"], "repair": live.get("repair")})
    return steps


def readiness_summary(readiness):
    return {"profile": readiness["profile"], "ready": readiness["ready"],
            "blocking_items": readiness["blocking_items"],
            "plan_dependent_warnings": readiness["plan_dependent_warnings"],
            "items": {item: {"status": result["status"], "reason": result["reason"]}
                      for item, result in readiness["items"].items()},
            "next_steps": readiness["next_steps"],
            "full_diagnosis": "status <name> --readiness " + readiness["profile"],
            "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}


# #239: lane preparation of the host admission checkout config, the
# machine-local input a broker cycle needs beyond committed source and the
# rootfs (which only `create` copies). A lane gets it from its creator's
# checkout or from a file the operator names explicitly; nothing is searched
# for in other lanes. Leases, entry-locks, broker state and out/ are never
# copied. Every runtime check stays where it is (adapter, broker, xtask).
HOST_ADMISSION_SCHEMA = "kagiroi.host_ram.checkout_config.v1"
HOST_ADMISSION_KEYS = frozenset({"schema", "mode", "ledger_dir", "policy", "admission_wait_ms",
                                 "delegating_resident_bytes", "acceptance_eligible", "release_proof"})
# This helper's own temporary name, linked into place and then removed.
HOST_ADMISSION_PLACING = Path(".git/kagiroi/.host-admission.json.placing")
# The lane's mutation lock is an flock on the lane's `.git/kagiroi` directory
# itself (no new file in the lane): `prepare` and the lease updates
# (renew/release) take it, so a lease cannot change while a preparation is
# placed, and a preparation re-reads the lease under it before any effect.
LANE_LOCK = Path(".git/kagiroi")
LANE_LOCK_WAIT_SECS = 30


def host_home():
    """The adapter's own HOME rule: the shared ledger lives under it."""
    home = Path(os.environ.get("HOME", ""))
    if not home.is_absolute():
        raise WorkspaceError("host_admission_home_unavailable")
    return home


def validate_portable_host_admission(value, home):
    """The adapter's checkout-config rules, plus portability: only a config
    with no lane-specific value may be placed in another checkout. `shared`
    fixes the ledger to the host's; `isolated_fixture` names a private ledger
    and `storage_parent` a Task's storage context, so neither is portable."""
    keys = set(value) if isinstance(value, dict) else None
    if keys not in (HOST_ADMISSION_KEYS, HOST_ADMISSION_KEYS | {"storage_parent"}):
        raise WorkspaceError("host_admission_config_invalid:keys")
    policy = value["policy"]
    wait, resident = value["admission_wait_ms"], value["delegating_resident_bytes"]
    headroom = policy.get("controller_headroom_bytes") if isinstance(policy, dict) else None
    if (value["schema"] != HOST_ADMISSION_SCHEMA or value["acceptance_eligible"] is not False
            or value["release_proof"] is not False or not isinstance(policy, dict)
            or policy.get("contract") != _load_hostslot_adapter().POLICY_CONTRACT
            or type(policy.get("max_root_grants")) is not int
            or not 1 <= policy["max_root_grants"] <= 64
            or type(wait) is not int or not 0 <= wait <= HOST_ADMISSION_WAIT_MAX_MS
            or type(resident) is not int or type(headroom) is not int
            or not 0 < resident <= headroom):
        raise WorkspaceError("host_admission_config_invalid:contract")
    if value["mode"] != "shared":
        raise WorkspaceError("host_admission_config_not_portable:mode")
    if value["ledger_dir"] != str(home / ".kagiroi/host-ram"):
        raise WorkspaceError("host_admission_config_not_portable:ledger_dir")
    if value.get("storage_parent") is not None:
        raise WorkspaceError("host_admission_config_not_portable:storage_parent")


def read_portable_host_admission(path, home):
    """Open once (no-follow, non-blocking), check the opened file's identity,
    read at most the adapter's bound and return exactly those bytes: they
    are what gets placed, never a reopened or re-serialized copy."""
    adapter = _load_hostslot_adapter()
    path = local_path(path)
    try:
        raw, _ = adapter.regular_read(path, limit=adapter.MAX_JSON, private=True)
    except FileNotFoundError as error:
        raise WorkspaceError("host_admission_source_missing") from error
    except adapter.Blocked as error:
        raise WorkspaceError("host_admission_source_" + str(error)) from error
    except OSError as error:
        raise WorkspaceError("host_admission_source_unreadable:" + errno_name(error.errno)) from error
    try:
        value = json.loads(raw, object_pairs_hook=adapter.unique)
    except (adapter.Blocked, ValueError, UnicodeError) as error:
        raise WorkspaceError("host_admission_source_json_invalid") from error
    validate_portable_host_admission(value, home)
    return raw


def _require_directory(value, reason):
    if not value:
        raise WorkspaceError("workspace_" + reason)


class _HeldDirectory:
    """Retain and revalidate every ancestor through no-follow directory FDs."""
    def __init__(self, path):
        self.path = Path(path)
        _require_directory(self.path.is_absolute() and ".." not in self.path.parts, "directory_path")
        self.chain = []
        try:
            fd = os.open("/", os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
            self.chain.append((fd, None, os.fstat(fd)))
            for name in self.path.parts[1:]:
                fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC,
                             dir_fd=self.chain[-1][0])
                self.chain.append((fd, name, os.fstat(fd)))
            self.check()
        except BaseException:
            self.close()
            raise

    @property
    def fd(self):
        return self.chain[-1][0]

    def check(self):
        for index, (fd, name, expected) in enumerate(self.chain):
            actual = os.fstat(fd)
            _require_directory(stat.S_ISDIR(actual.st_mode) and
                               (actual.st_dev, actual.st_ino) == (expected.st_dev, expected.st_ino),
                               "directory_identity_changed")
            if index:
                named = os.stat(name, dir_fd=self.chain[index - 1][0], follow_symlinks=False)
                _require_directory(stat.S_ISDIR(named.st_mode) and
                                   (named.st_dev, named.st_ino) == (expected.st_dev, expected.st_ino),
                                   "directory_name_changed")

    def close(self):
        for fd, _, _ in reversed(self.chain):
            os.close(fd)
        self.chain = []


class LaneDirectory:
    """The lane's `.git/kagiroi`, held through no-follow directory FDs from `/`
    (`_HeldDirectory`). Every name below is opened, linked,
    replaced and synced relative to this FD, so a symlink swapped into the
    lane's path cannot redirect a write out of the lane; `check()` confirms
    the chain still names the same directories."""

    def __init__(self, destination, create=False):
        self.directory = None
        try:
            if create:
                git = _HeldDirectory(destination / ".git")
                try:
                    os.mkdir("kagiroi", 0o700, dir_fd=git.fd)
                except FileExistsError:
                    pass
                finally:
                    git.close()
            self.directory = _HeldDirectory(destination / ".git/kagiroi")
        except (OSError, WorkspaceError) as error:
            raise WorkspaceError("lane_kagiroi_directory_invalid") from error

    @property
    def fd(self):
        return self.directory.fd

    def check(self):
        try:
            self.directory.check()
        except (OSError, WorkspaceError) as error:
            raise WorkspaceError("lane_kagiroi_directory_changed") from error

    def close(self):
        if self.directory is not None:
            self.directory.close()
            self.directory = None

    def read(self, name, limit, private, reason):
        """Bytes of a regular file of this user with one link, or None when the
        name does not exist; anything else that cannot be confirmed raises."""
        try:
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=self.fd)
        except FileNotFoundError:
            return None
        except OSError as error:
            raise WorkspaceError(reason + ":" + errno_name(error.errno)) from error
        try:
            before = os.fstat(fd)
            if (not stat.S_ISREG(before.st_mode) or before.st_nlink != 1
                    or before.st_uid != os.geteuid() or before.st_size > limit
                    or stat.S_IMODE(before.st_mode) & (0o077 if private else 0o022)):
                raise WorkspaceError(reason + ":artifact_identity_invalid")
            chunks, count = [], 0
            while chunk := os.read(fd, min(1024 * 1024, limit + 1 - count)):
                chunks.append(chunk)
                count += len(chunk)
                if count > limit:
                    raise WorkspaceError(reason + ":artifact_too_large")
            named = os.stat(name, dir_fd=self.fd, follow_symlinks=False)
            if file_identity(before) != file_identity(os.fstat(fd)) or file_identity(before) != file_identity(named):
                raise WorkspaceError(reason + ":artifact_changed_during_read")
            return b"".join(chunks)
        finally:
            os.close(fd)

    def replace(self, name, payload):
        """Atomically replace `name` with `payload` (0600) and sync the directory."""
        temporary = ".%s.%d.tmp" % (name, os.getpid())
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                     0o600, dir_fd=self.fd)
        try:
            try:
                view = memoryview(payload)
                while view:
                    view = view[os.write(fd, view):]
                os.fsync(fd)
            finally:
                os.close(fd)
            os.replace(temporary, name, src_dir_fd=self.fd, dst_dir_fd=self.fd)
        except BaseException:
            try:
                os.unlink(temporary, dir_fd=self.fd)
            except FileNotFoundError:
                pass
            raise
        os.fsync(self.fd)


def _lane_host_admission(directory):
    adapter = _load_hostslot_adapter()
    return directory.read(HOST_ADMISSION_CONFIG.name, adapter.MAX_JSON, True,
                          "host_admission_destination_unverifiable")


def place_host_admission(destination, directory, raw, home):
    """Place `raw` as the lane's checkout config (mode 0600) in the held lane
    directory, or confirm the same bytes are already there. The destination is
    checked before anything is written; different bytes are a conflict, never
    an overwrite. Either way the file and the directory are synced now, and
    the result is re-read by the adapter's own checkout-config reader while
    the directory chain is confirmed unchanged around it."""
    adapter = _load_hostslot_adapter()
    name, placing = HOST_ADMISSION_CONFIG.name, HOST_ADMISSION_PLACING.name
    directory.check()
    try:
        # A placement that stopped between link and unlink leaves this
        # helper's own temporary name (and the target with two links); only
        # this helper writes the name, so finishing that step comes first.
        os.unlink(placing, dir_fd=directory.fd)
    except FileNotFoundError:
        pass
    existing = _lane_host_admission(directory)
    if existing is not None and existing != raw:
        raise WorkspaceError("host_admission_destination_conflict")
    state = "already_present"
    if existing is None:
        fd = os.open(placing, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                     0o600, dir_fd=directory.fd)
        try:
            os.fchmod(fd, 0o600)
            view = memoryview(raw)
            while view:
                view = view[os.write(fd, view):]
            os.fsync(fd)
        finally:
            os.close(fd)
        try:
            os.link(placing, name, src_dir_fd=directory.fd, dst_dir_fd=directory.fd)
            state = "placed"
        except FileExistsError:
            existing = _lane_host_admission(directory)
        finally:
            os.unlink(placing, dir_fd=directory.fd)
        if state != "placed" and existing != raw:
            raise WorkspaceError("host_admission_destination_conflict")
    fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=directory.fd)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)
    os.fsync(directory.fd)
    directory.check()
    try:
        adapter.verify_checkout_config(destination, home)
    except adapter.Blocked as error:
        raise WorkspaceError("host_admission_placed_unverified:" + str(error)) from error
    directory.check()
    if _lane_host_admission(directory) != raw:
        raise WorkspaceError("host_admission_changed_during_placement")
    return {"placed": True, "state": state, "path": HOST_ADMISSION_CONFIG.as_posix(),
            "sha256": hashlib.sha256(raw).hexdigest(), "mode": "shared",
            "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}


def _place_in_new_lane(destination, raw):
    directory = LaneDirectory(destination, create=True)
    try:
        return place_host_admission(destination, directory, raw, host_home())
    finally:
        directory.close()


def inherit_host_admission(source, destination, owner, explicit):
    """An explicit source wins. Otherwise the creator's checkout config is
    placed only when it is portable; a missing one is placed nowhere (the
    readiness check names the repair), and a rejected one says why."""
    if explicit is not None:
        path, raw = explicit
        return {**_place_in_new_lane(destination, raw), "source": str(path), "placed_by": "create"}
    if owner.startswith(TASK_OWNER_PREFIX):
        return {"placed": False, "state": "task_lane_config_owned_by_task"}
    config = source / HOST_ADMISSION_CONFIG
    try:
        os.lstat(config)
    except FileNotFoundError:
        return {"placed": False, "state": "not_present_in_source"}
    except OSError as error:
        return {"placed": False, "state": "source_config_unverifiable",
                "reason": errno_name(error.errno)}
    try:
        raw = read_portable_host_admission(config, host_home())
    except WorkspaceError as error:
        return {"placed": False, "state": "source_config_not_placed", "reason": str(error)}
    return {**_place_in_new_lane(destination, raw), "source": str(config), "placed_by": "create"}


class lane_lock:
    """Hold LANE_LOCK (the held lane directory's own FD) for a bounded wait;
    yields that LaneDirectory."""

    def __init__(self, destination):
        self.destination = destination

    def __enter__(self):
        self.directory = LaneDirectory(self.destination)
        self.fd = self.directory.fd
        try:
            _lock_directory(self.fd, "lane_lock_busy")
            self.directory.check()
        except BaseException:
            self.__exit__(None, None, None)
            raise
        return self.directory

    def __exit__(self, *exc):
        # Closing the directory's descriptors releases the flock.
        self.directory.close()
        return False


def _locked_lease(directory, name):
    raw = directory.read(LEASE.name, 1 << 20, True, "workspace_lease_invalid")
    if raw is None:
        return None
    try:
        return validate_lease(json.loads(raw), name)
    except (ValueError, UnicodeError) as error:
        raise WorkspaceError("workspace_lease_invalid") from error


def _replace_manifest(directory, manifest):
    directory.replace(MANIFEST.name, (json.dumps(
        manifest, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode())


def prepare_workspace(root, name, owner, *, host_admission_from=None, profile="dev-cycle"):
    """Add the host admission config to an existing lane without recreating it.
    Owner-only, for an active lease; repeatable (the same input is verified in
    place, not placed twice). Order: every input and the lane's state are
    checked first, then the config is placed, then the manifest records it.
    The lease is re-read under the lane lock, which lease updates also take."""
    validate_owner(owner)
    if profile not in READINESS_PROFILES:
        raise WorkspaceError("readiness_profile_unknown")
    if host_admission_from is None:
        raise WorkspaceError("prepare_nothing_requested")
    status = workspace_status(root, name)
    destination = Path(status["workspace"])
    seen = status["lease"]
    if seen is None:
        raise WorkspaceError("workspace_lease_missing_legacy_lane")
    if seen["owner"] != owner:
        raise WorkspaceError("workspace_lease_owner_mismatch")
    if status["lease_state"] != "active":
        raise WorkspaceError("workspace_lease_not_active")
    if owner.startswith(TASK_OWNER_PREFIX):
        raise WorkspaceError("prepare_task_lane_forbidden")
    # The input is read and checked before anything in the lane is touched.
    home = host_home()
    path = local_path(host_admission_from)
    raw = read_portable_host_admission(host_admission_from, home)
    with lane_lock(destination) as directory:
        lease = _locked_lease(directory, name)
        if lease is None or lease != seen:
            raise WorkspaceError("workspace_lease_changed")
        if lease_state(lease, int(time.time())) != "active":
            raise WorkspaceError("workspace_lease_not_active")
        try:
            manifest = json.loads(directory.read(MANIFEST.name, 4 << 20, True,
                                                 "workspace_manifest_missing_or_invalid") or b"null")
        except (ValueError, UnicodeError) as error:
            raise WorkspaceError("workspace_manifest_missing_or_invalid") from error
        if not isinstance(manifest, dict) or RETIRED_TASK_MARKER in manifest or {key: manifest.get(key) for key in (
                "schema", "name", "workspace", "complete")} != {
                "schema": SCHEMA, "name": name, "workspace": str(destination), "complete": True}:
            raise WorkspaceError("workspace_manifest_invalid")
        prepared = {"host_admission": {**place_host_admission(destination, directory, raw, home),
                                       "source": str(path), "placed_by": "prepare"}}
        # The manifest keeps what the lane holds, not this run's event
        # (placed / already present): a repeat changes nothing, and a run whose
        # manifest update failed is completed by the next run.
        recorded = {key: {**value, "state": "placed"} for key, value in prepared.items()}
        changed = {key: value for key, value in recorded.items() if manifest.get(key) != value}
        if changed:
            directory.check()
            _replace_manifest(directory, {**manifest, **changed})
    readiness = execution_readiness(destination, profile)
    return {"schema": "kagiroi.parallel_workspace.prepare.v1", "workspace": str(destination),
            "name": name, "prepared": prepared, "manifest_updated": sorted(changed),
            "execution_readiness_summary": readiness_summary(readiness),
            "effect_class": "local_git_workspace_bootstrap",
            "authorization_mode": "explicit_local_bootstrap_invocation",
            "leases_entry_locks_or_broker_state_copied": False,
            "role": "diagnostic_fallback", "acceptance_eligible": False,
            "release_proof": False, "direct_merge": False}


def update_lease(root, name, owner, operation, ttl_hours=None):
    """Owner-only renew/release; reclaim stays a separate plan-bound effect.
    Taken under the lane lock, from the lease read under it, so it cannot
    interleave with a `prepare` that is placing a preparation input."""
    validate_owner(owner)
    if operation not in ("renew", "release"):
        raise WorkspaceError("workspace_lease_operation_invalid")
    if operation == "renew":
        validate_ttl_hours(ttl_hours)
    status = workspace_status(root, name)
    if status["lease"] is None:
        raise WorkspaceError("workspace_lease_missing_legacy_lane")
    destination = Path(status["workspace"])
    with lane_lock(destination) as directory:
        lease = _locked_lease(directory, name)
        if lease is None:
            raise WorkspaceError("workspace_lease_missing_legacy_lane")
        if lease["owner"] != owner:
            raise WorkspaceError("workspace_lease_owner_mismatch")
        now = int(time.time())
        if operation == "renew":
            if lease["state"] != "active":
                raise WorkspaceError("workspace_lease_released")
            record = lease_record(name, owner, "active", now + ttl_hours * 3600,
                                  lease["generation"] + 1, now)
        else:
            record = lease_record(name, owner, "released", min(lease["lease_expires_at_unix"], now),
                                  lease["generation"] + 1, now)
            record["released_at_unix"] = now
            record["dirty_at_release"] = status["dirty"]
            record["commit_at_release"] = status["current_commit"]
        directory.replace(LEASE.name, (json.dumps(
            record, ensure_ascii=False, sort_keys=True, indent=2) + "\n").encode())
    return {**status, "lease": record, "lease_state": lease_state(record, now)}


def release_workspace(source, root, name, owner, evidence):
    explicit = evidence is not None
    source_helper = source == Path(__file__).resolve().parents[1]
    if owner.startswith(TASK_OWNER_PREFIX) or not source_helper:
        if explicit:
            raise WorkspaceError("released_cargo_requires_normal_lane_and_its_source")
        return update_lease(root, name, owner, "release"), 0

    snapshot = storage_policy_snapshot(source)
    configured = snapshot is not None and snapshot[1].get("reclaim_cargo_on_release") is True
    if not explicit and not configured:
        status = update_lease(root, name, owner, "release")
        # Releasing a lease alone does not recover any disk space. Report
        # the separate, plan-bound option only for eligible source policies.
        cargo = Path(status["workspace"]) / CARGO_OUTPUT
        if status["source_repository"] == str(source) and os.path.lexists(cargo):
            allowed = snapshot is None or ("workspace_cargo_drop" in snapshot[1]["kinds"]
                                            and not snapshot[0].exclusion_conflict(cargo, snapshot[1]["excluded"]))
            status["cargo_reclaim"] = ({"status": "retained", "option": "--reclaim-cargo"}
                                       if allowed else {"status": "excluded"})
        return status, 0
    status = workspace_status(root, name)
    if status["source_repository"] != str(source):
        if explicit:
            raise WorkspaceError("released_cargo_requires_normal_lane_and_its_source")
        return update_lease(root, name, owner, "release"), 0
    if not status["lease"] or status["lease"]["owner"] != owner:
        raise WorkspaceError("workspace_lease_owner_mismatch")
    lane = Path(status["workspace"])
    api = snapshot[0] if snapshot is not None else storage_lifecycle()
    excluded = snapshot is not None and api.exclusion_conflict(lane / "out/cargo", snapshot[1]["excluded"])
    if explicit:
        evidence = evidence.absolute()
        if source / "out" not in evidence.resolve().parents or os.path.lexists(evidence) or excluded:
            raise WorkspaceError("released_cargo_excluded_or_evidence_invalid")
    if status["lease_state"] != "released":
        status = update_lease(root, name, owner, "release")
    if not explicit:
        if excluded or not os.path.lexists(lane / "out/cargo"):
            return {**status, "cargo_reclaim": {"status": "excluded" if excluded else "already_absent"}}, 0
        import secrets
        evidence = source / "out/run/storage-lifecycle/release" / secrets.token_hex(16)

    # A release inside this source's diagnostic flight already has a broker.
    # Never start a broker waiting on its own guard, or borrow another flight.
    command = [sys.executable, "-I", "-S", "-B", "scripts/kagiroi_storage_lifecycle.py",
               "reclaim-released-cargo", "--workspace", str(lane), "--owner", owner,
               "--artifact-dir", str(evidence)]
    if not explicit:
        command.append("--from-policy")
    result = {"evidence_root": str(evidence)}
    if os.environ.get(api.BROKER_ACTION_ENV):
        if not api.own_broker_flight(source / ".git/kagiroi/build-broker/active.json"):
            return {**status, "cargo_reclaim": {**result, "reason": "foreign_broker", "exit_code": 78}}, 78
    else:
        command = [str(source / "out/broker/bin/kagiroi-broker"), "--scope", "released-workspace-cargo",
                   "--execution-class", "authority-free-local-diagnostic", "--timeout-secs", "600",
                   "--", *command]
    try:
        code = subprocess.run(command, cwd=source, stdout=sys.stderr, check=False).returncode
    except OSError as error:
        result["reason"] = str(error)
        code = 78
    return {**status, "cargo_reclaim": {**result, "exit_code": code}}, code


def archive_released_workspace(source, root, name, owner):
    """Return a released, integrated lane's name to the pool without erasing its contents."""
    import tempfile
    lane = local_path(root / name)
    api = storage_lifecycle()
    snapshot = storage_policy_snapshot(source)
    if snapshot and api.exclusion_conflict(lane, snapshot[1]["excluded"]):
        return {"state": "kept", "reason": "excluded_by_operator"}
    with lane_lock(lane) as directory, api.checkout_mutation_guard(lane):
        lease = _locked_lease(directory, name)
        manifest = api.lane_manifest(lane)
        if (not lease or lease["owner"] != owner or lease["state"] != "released" or
                not manifest or manifest[0].get("source_repository") != str(source) or
                manifest[0].get("complete") is not True or RETIRED_TASK_MARKER in manifest[0]):
            raise WorkspaceError("released_workspace_owner_or_source_changed")
        now = int(time.time())
        decision, reasons = api.evaluate_workspace(
            source, lane, {"workspace_idle_days": 0}, now, api.process_cwds())
        if decision != "retire":
            return {"state": "kept", "reasons": reasons}
        archive = local_path(root / ".released")
        archive.mkdir(mode=0o700, exist_ok=True)
        metadata = archive.lstat()
        if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.getuid() or metadata.st_mode & 0o077:
            raise WorkspaceError("released_workspace_archive_not_private")
        # A fresh private parent makes the rename exclusive and keeps the
        # original basename, branch, inode identities and all diagnostic files.
        bucket = Path(tempfile.mkdtemp(prefix=name + "-", dir=archive))
        destination = bucket / name
        directory.check()
        os.rename(lane, destination)
        return {"state": "archived", "path": str(destination), "original": str(lane)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subcommands = parser.add_subparsers(dest="operation", required=True)
    for operation in ("create", "status", "prepare", "renew", "release"):
        command = subcommands.add_parser(operation)
        command.add_argument("name", help="Lowercase task name; each agent owns one repository")
        command.add_argument("--source", type=Path, default=Path.cwd())
        command.add_argument("--root", type=Path, help="Local sibling directory, outside every source worktree")
        if operation == "create":
            command.add_argument("--ref", default="HEAD", help="Committed source ref; dirty files are never copied")
            command.add_argument("--from-worktree", type=Path,
                                 help="この作業ツリーのコミットを独立レーンに取り込む")
            command.add_argument("--skip-compat-rootfs", action="store_true")
            command.add_argument("--cargo-seed", choices=CARGO_SEED_MODES, default="auto",
                                 help="auto omits incremental under pressure, no-incremental always "
                                      "omits it, none skips Cargo output for a non-build lane")
        if operation in ("create", "prepare"):
            command.add_argument(
                "--host-admission-from", type=Path,
                help="Checkout config (host-admission.json, mode=shared, no storage_parent) to place "
                     "in the lane; without it a create places the source checkout's own portable "
                     "config, if any, and otherwise none")
        if operation == "release":
            command.add_argument("--archive-if-integrated", action="store_true",
                                 help="解放済みで統合を確認できたレーンを .released に移す")
            command.add_argument("--reclaim-cargo", type=Path, metavar="FRESH_EVIDENCE_DIR",
                                 help="After release, run a separate source-broker storage plan and apply "
                                      "for this lane's Cargo cache; run from the source checkout")
        if operation == "prepare":
            command.add_argument("--readiness", choices=sorted(READINESS_PROFILES), default="dev-cycle",
                                 help="Profile of the readiness summary printed afterwards")
        if operation in ("create", "prepare", "renew", "release"):
            command.add_argument("--owner", required=True,
                                 help="Session or agent identity that owns the lane lease")
        if operation in ("create", "renew"):
            command.add_argument("--ttl-hours", type=int, required=True,
                                 help="Finite lease length (1-720); expiry permits a reclaim plan")
        if operation == "status":
            command.add_argument("--readiness", choices=sorted(READINESS_PROFILES),
                                 help="Also diagnose the planned execution's preparation (read-only)")
            command.add_argument("--require", action="append", default=[], choices=READINESS_ITEMS,
                                 help="Treat an item as required (for example boundary_metadata "
                                      "when the plan selects boundary-policy)")
    arguments = parser.parse_args()
    try:
        source = repository(arguments.source)
        root = arguments.root or source.parent / ("parallel-" + source.name.lower())
        if arguments.operation == "create":
            result = create_workspace(source, root, arguments.name, arguments.ref,
                                      not arguments.skip_compat_rootfs,
                                      owner=arguments.owner, ttl_hours=arguments.ttl_hours,
                                      host_admission_from=arguments.host_admission_from,
                                      from_worktree=arguments.from_worktree,
                                      cargo_seed_mode=arguments.cargo_seed)
        elif arguments.operation == "prepare":
            result = prepare_workspace(root, arguments.name, arguments.owner,
                                       host_admission_from=arguments.host_admission_from,
                                       profile=arguments.readiness)
        elif arguments.operation == "status":
            if arguments.require and not arguments.readiness:
                raise WorkspaceError("readiness_profile_required")
            result = workspace_status(root, arguments.name)
            if arguments.readiness:
                result["execution_readiness"] = execution_readiness(
                    Path(result["workspace"]), arguments.readiness, arguments.require)
                print(json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2))
                return 0 if result["execution_readiness"]["ready"] else READINESS_NOT_READY_EXIT
        elif arguments.operation == "release":
            result, code = release_workspace(source, root, arguments.name, arguments.owner,
                                             arguments.reclaim_cargo)
            if code == 0 and arguments.archive_if_integrated:
                result["archive"] = archive_released_workspace(source, root, arguments.name, arguments.owner)
            print(json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2))
            return code
        else:
            result = update_lease(root, arguments.name, arguments.owner, arguments.operation,
                                  getattr(arguments, "ttl_hours", None))
        print(json.dumps(result, ensure_ascii=False, sort_keys=True, indent=2))
        return 0
    except (WorkspaceError, OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({"schema": "kagiroi.parallel_workspace.rejection.v1",
                          "blocked": True, "blocking_reason": str(error),
                          "complete": False, "acceptance_eligible": False,
                          "release_proof": False, "direct_merge": False}))
        return 78


if __name__ == "__main__":
    raise SystemExit(main())
