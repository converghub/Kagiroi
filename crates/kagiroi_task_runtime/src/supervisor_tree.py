# Trusted, embedded host process-tree supervisor (#138 M2). The task never reads this file.
# One child runs in a new session, and therefore in a new process group. Its descendant tree
# is sampled at most every 20 ms as (pid, start time) identities. Parent EOF, SIGTERM/SIGINT/
# SIGHUP, the monotonic deadline and an aggregate resident-memory threshold each stop it:
# SIGTERM to the group and to tracked descendants, a short grace, then SIGKILL to the group
# and to every tracked identity whose start time still matches, then a rescan. Same-uid
# processes started after the run that are still in the child's session, or whose cwd lies
# under the task roots, are killed as escaped descendants. Leftover descendants of a child
# that exited on its own are killed the same way.
#
# Marked roots (#195) are shared by many runs (the shared dependency area, where every
# Task's and lane's build scripts run): a cwd there says nothing about whose process it is.
# When the spec names marked roots, the child's environment gets KAGIROI_TREE_MARKER set to
# a random value of this run's own, which its descendants inherit. A same-uid process
# started during the run, outside the session, whose cwd lies under a marked root, is an
# escaped descendant only if its environment (read through sysctl kern.procargs2) carries
# this run's value: it is never claimed for being there, so another run's process (another
# value) or nobody's (no value) is left alone. A descendant that cleared or rewrote its
# environment, or whose environment cannot be read (the system leaves it out for Apple
# platform programs such as /bin/sh or clang, and for set-uid ones), is not attributed
# (counted in the receipt): the residual risk is the one stated below for a cwd elsewhere.
# Build scripts, rustc and the programs cargo builds are not platform programs.
#
# Residual risk, stated rather than hidden: macOS offers this supervisor no OS-backed
# descendant containment. A descendant that leaves the process group AND is orphaned within
# one sampling interval with a cwd outside the task roots is not guaranteed to be found; the
# session scan still finds it unless it also left the session (setsid). The receipt therefore
# claims only containment=process_group_plus_sampled_descendants and
# host_descendant_containment_claim=false. Identity checks narrow, but cannot remove, the
# window between reading a start time and delivering a signal. Discovery of untracked host
# processes remains best effort: inaccessible identities cannot be attributed to this run.
# Failed observations of unresolved discovered identities always prevent a clean receipt.
# Historical identities confirmed gone or replaced do not attribute a new PID owner to us.
#
# A set-uid program run inside the tree (the broker's own /bin/ps, for one) has credentials
# that differ from this supervisor's: proc_pidinfo and proc_pid_rusage refuse it with EPERM.
# That is not an observation gap. Its identity is read through sysctl kern.proc.pid, which
# answers for every process without privilege and reports the same start time, so a
# descendant found through the tree (process group and child listings) is enrolled,
# signalled and confirmed gone like any other. Two limits remain and are stated here:
# its resident memory stays unobserved (the receipt counts such identities), and the
# escape scan still filters on the effective uid, so a set-uid process that left both the
# process group and its parent is not found by the session or cwd scan (as before).
import ctypes
import errno
import fcntl
import hashlib
import json
import os
import resource
import select
import signal
import stat
import struct
import subprocess
import sys
import time

spec = json.loads(sys.argv[1])
# Optional owner-generated nonce binds managed child admission to this exact
# supervisor command and fresh receipt. It is not passed to the Cargo child.
admission_nonce = spec.get('host_admission_nonce')
if admission_nonce is not None and (not isinstance(admission_nonce, str)
        or len(admission_nonce) != 64
        or any(c not in '0123456789abcdef' for c in admission_nonce)):
    raise ValueError('host_admission_nonce_invalid')
deadline = time.monotonic() + spec['timeout_ms'] / 1000
memory_threshold = int(spec['limits']['memory_stop_bytes'])
# Only the owner's approved Mac boot cycle uses this. The ordinary command,
# isolated gate and agent paths still inherit their kernel CPU limit.
watch_cpu = spec.get('owner_boot_cpu_watch') is True
peak_cpu_ns = 0
roots = [os.path.join(root, '') for root in spec['scan_roots']]
marked_roots = [os.path.join(root, '') for root in spec['marked_roots']]
MARKER_ENV = 'KAGIROI_TREE_MARKER'
# This run's own value; only its descendants carry it (they inherit it from the child).
marker = os.urandom(16).hex() if marked_roots else None
INTERVAL = 0.02
# The runner waits 3 s for this supervisor after parent EOF; grace and final kill fit inside.
GRACE = 1.0
FINAL_KILL_BUDGET = 1.0
MAX_LISTED = 64
# sys/proc_info.h: PROC_PIDTBSDINFO (struct proc_bsdinfo) and PROC_PIDVNODEPATHINFO
# (struct proc_vnodepathinfo, whose first vnode_info_path is the cwd: 152-byte vnode_info
# followed by a MAXPATHLEN path). sys/wait.h: P_PID, WEXITED, WNOHANG, WNOWAIT, siginfo_t.
# sys/sysctl.h: CTL_KERN, KERN_PROC, KERN_PROC_PID and the 64-bit struct kinfo_proc:
# kp_proc.p_starttime (timeval) at 0, kp_proc.p_pid at 40, kp_eproc.e_ucred.cr_uid at 420.
# main() refuses to launch unless this layout reproduces proc_pidinfo's answer for itself.
PROC_PIDTBSDINFO, BSDINFO_SIZE = 3, 136
PROC_PIDVNODEPATHINFO, VNODEPATHINFO_SIZE, CWD_OFFSET, MAXPATHLEN = 9, 2352, 152, 1024
P_PID, WEXITED, WNOHANG, WNOWAIT, SIGINFO_SIZE = 1, 0x04, 0x01, 0x20, 104
CTL_KERN, KERN_PROC, KERN_PROC_PID, KINFO_PROC_SIZE = 1, 14, 1, 648
# sys/sysctl.h: KERN_ARGMAX, KERN_PROCARGS2 (int argc, the exec path, then argv and the
# environment as NUL-terminated strings).
KERN_ARGMAX, KERN_PROCARGS2 = 8, 49
KINFO_START_OFFSET, KINFO_PID_OFFSET, KINFO_UID_OFFSET = 0, 40, 420

libproc = ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True)
libproc.proc_pidinfo.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_uint64,
                                 ctypes.c_void_p, ctypes.c_int]
libproc.proc_pidinfo.restype = ctypes.c_int
libproc.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
libproc.proc_pid_rusage.restype = ctypes.c_int
for listing in (libproc.proc_listchildpids, libproc.proc_listpgrppids):
    listing.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_int]
    listing.restype = ctypes.c_int
libproc.proc_listallpids.argtypes = [ctypes.c_void_p, ctypes.c_int]
libproc.proc_listallpids.restype = ctypes.c_int
libc = ctypes.CDLL('/usr/lib/libSystem.B.dylib', use_errno=True)
libc.waitid.argtypes = [ctypes.c_int, ctypes.c_uint, ctypes.c_void_p, ctypes.c_int]
libc.waitid.restype = ctypes.c_int
libc.sysctl.argtypes = [ctypes.POINTER(ctypes.c_int), ctypes.c_uint, ctypes.c_void_p,
                        ctypes.POINTER(ctypes.c_size_t), ctypes.c_void_p, ctypes.c_size_t]
libc.sysctl.restype = ctypes.c_int
stopping = False
# Sticky for this attempt: later successful samples cannot erase an observation gap.
observation_errors = set()
# Identities read through sysctl because proc_pidinfo refused them (set-uid descendants),
# and those of them whose resident memory could not be read. Receipt history, not custody.
credential_changed = set()
memory_unobserved = set()
# Processes under a marked root whose environment could not be read (never claimed).
marker_unreadable = set()


def on_stop(_signal, _frame):
    global stopping
    stopping = True


def kinfo_identity(pid):
    """(uid, start_us) from sysctl kern.proc.pid, which answers whatever the process's
    credentials are; None only when the kernel reports no such process."""
    mib = (ctypes.c_int * 4)(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)
    buf = ctypes.create_string_buffer(KINFO_PROC_SIZE)
    size = ctypes.c_size_t(KINFO_PROC_SIZE)
    ctypes.set_errno(0)
    if libc.sysctl(mib, 4, buf, ctypes.byref(size), None, 0) != 0:
        raise OSError(ctypes.get_errno(), "identity_observation_failed:sysctl")
    if size.value == 0:
        return None
    if size.value != KINFO_PROC_SIZE or struct.unpack_from('<i', buf.raw, KINFO_PID_OFFSET)[0] != pid:
        raise OSError("identity_observation_failed:kinfo_size=%d" % size.value)
    seconds, = struct.unpack_from('<q', buf.raw, KINFO_START_OFFSET)
    micros, = struct.unpack_from('<i', buf.raw, KINFO_START_OFFSET + 8)
    uid, = struct.unpack_from('<I', buf.raw, KINFO_UID_OFFSET)
    if seconds <= 0 or not 0 <= micros < 1000000:
        raise OSError('identity_observation_invalid_start_time')
    return uid, seconds * 1000000 + micros


def bsdinfo(pid):
    """(uid, start_us), None only when the process is confirmed absent; every failure that
    leaves its identity unread is unknown. EPERM means the process exists with credentials
    that differ from this supervisor's: its identity is then read through sysctl."""
    buf = ctypes.create_string_buffer(BSDINFO_SIZE)
    ctypes.set_errno(0)
    size = libproc.proc_pidinfo(pid, PROC_PIDTBSDINFO, 0, buf, BSDINFO_SIZE)
    error = ctypes.get_errno()
    if size != BSDINFO_SIZE:
        if size <= 0 and error == errno.ESRCH:
            return None
        if size <= 0 and error == errno.EPERM:
            info = kinfo_identity(pid)
            if info is not None:
                credential_changed.add((pid, info[1]))
            return info
        raise OSError(error, "identity_observation_failed:size=%d" % size)
    uid, = struct.unpack_from('<I', buf.raw, 20)
    seconds, micros = struct.unpack_from('<QQ', buf.raw, 120)
    if seconds == 0 or micros >= 1000000:
        raise OSError('identity_observation_invalid_start_time')
    return uid, seconds * 1000000 + micros


def cwd_of(pid):
    buf = ctypes.create_string_buffer(VNODEPATHINFO_SIZE)
    if libproc.proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, 0, buf,
                            VNODEPATHINFO_SIZE) != VNODEPATHINFO_SIZE:
        return None
    raw = buf.raw[CWD_OFFSET:CWD_OFFSET + MAXPATHLEN].split(b'\0', 1)[0]
    return os.fsdecode(raw)


def carries_marker(pid):
    """Whether the process's environment, as it was exec'd (sysctl kern.procargs2), sets
    this run's marker. None when it cannot be read: the call fails, or the system leaves
    the environment out (it does for Apple platform programs such as /bin/sh, even of the
    same uid), so absence of the marker proves nothing there."""
    size = ctypes.c_int(0)
    size_len = ctypes.c_size_t(ctypes.sizeof(size))
    mib = (ctypes.c_int * 2)(CTL_KERN, KERN_ARGMAX)
    if libc.sysctl(mib, 2, ctypes.byref(size), ctypes.byref(size_len), None, 0) != 0:
        return None
    capacity = max(size.value, 4096)
    buf = ctypes.create_string_buffer(capacity)
    length = ctypes.c_size_t(capacity)
    mib = (ctypes.c_int * 3)(CTL_KERN, KERN_PROCARGS2, pid)
    if libc.sysctl(mib, 3, buf, ctypes.byref(length), None, 0) != 0 or length.value < 4:
        return None
    raw = buf.raw[:length.value]
    argc, = struct.unpack_from('<i', raw, 0)
    rest = raw[4:]
    end = rest.find(b'\0')
    if argc < 0 or end < 0:
        return None
    position = end
    while position < len(rest) and rest[position] == 0:
        position += 1
    strings = rest[position:].split(b'\0')
    environment = []
    for value in strings[argc:]:
        if not value:
            break
        environment.append(value)
    if not environment:
        return None
    return (MARKER_ENV + '=' + marker).encode() in environment


def pids(listing, *args):
    capacity = 1024
    while True:
        array = (ctypes.c_int * capacity)()
        count = listing(*args, array, ctypes.sizeof(array))
        if count < 0:
            raise OSError(ctypes.get_errno(), 'process listing unavailable')
        if count < capacity:
            return [pid for pid in array[:count] if pid > 0]
        capacity *= 4


def observed_pids(listing, *args):
    """A topology gap is sticky even if the direct child exits during this call."""
    try:
        return pids(listing, *args)
    except OSError:
        observation_errors.add("process_listing_failed")
        raise


def resolve_pid(pid, info):
    """Discharge only identities proven gone/replaced; history is not active custody."""
    for identity in list(live):
        if identity[0] == pid and (info is None or info[1] != identity[1]):
            live.discard(identity)


def enroll(identity):
    # Enroll immediately, before another query can fail. `tracked` is receipt
    # history; `live` is unresolved custody and survives observation failures.
    live.add(identity)
    tracked.add(identity)


def timebase():
    # Darwin reports ri_user_time and ri_system_time in Mach ticks.
    ratio = (ctypes.c_uint32 * 2)()
    if libc.mach_timebase_info(ctypes.byref(ratio)) or not all(ratio):
        raise OSError('CPU timebase unavailable')
    return tuple(ratio)


def cpu_ns(raw, scale):
    user, system = struct.unpack_from('QQ', raw, 16)
    return (user + system) * scale[0] // scale[1]


def cpu_exhausted():
    return watch_cpu and peak_cpu_ns >= applied['cpu_seconds'] * 1_000_000_000


def resident_bytes(pid):
    global peak_cpu_ns
    # RUSAGE_INFO_V2: user and system, then ri_resident_size at byte 64.
    # The CPU threshold is per process, never a sum over concurrent compilers.
    usage = ctypes.create_string_buffer(1024)
    if libproc.proc_pid_rusage(pid, 2, ctypes.byref(usage)) != 0:
        raise OSError(ctypes.get_errno(), 'process memory observation unavailable')
    raw = usage.raw
    if watch_cpu:
        peak_cpu_ns = max(peak_cpu_ns, cpu_ns(raw, cpu_scale))
    return struct.unpack_from('Q', raw, 64)[0]


def alive(identity):
    info = bsdinfo(identity[0])
    resolve_pid(identity[0], info)
    return info is not None and info[1] == identity[1]


def identity_state(identity):
    # Stop/final target snapshots may still contain an identity that another
    # affirmative observation retired. Never query its later unrelated PID
    # owner again or turn a proved-gone identity back into unknown.
    if identity in tracked and identity not in live:
        return "gone"
    try:
        return "alive" if alive(identity) else "gone"
    except OSError:
        observation_errors.add("identity_observation_failed")
        return "unknown"


def final_observation(remaining):
    survivors, unknown = [], []
    for identity in remaining:
        state = identity_state(identity)
        if state == "alive":
            survivors.append(identity)
        elif state == "unknown":
            unknown.append(identity)
    return survivors, unknown


def child_exited():
    # WNOWAIT keeps the exited child unreaped, so its PID (and the process group ID) cannot
    # be reused while this supervisor still signals the group.
    info = ctypes.create_string_buffer(SIGINFO_SIZE)
    if libc.waitid(P_PID, child.pid, info, WEXITED | WNOHANG | WNOWAIT) != 0:
        raise OSError(ctypes.get_errno(), 'child state unavailable')
    return struct.unpack_from('<i', info.raw, 12)[0] != 0


def sample(measure):
    """Refresh observations; only resolve_pid may retire an enrolled identity."""
    group = observed_pids(libproc.proc_listpgrppids, pgid)
    frontier = [(child.pid, None)] + [(pid, None) for pid in group] + list(live)
    found = set()
    seen = set()
    while frontier:
        pid, expected = frontier.pop()
        if pid in seen:
            continue
        seen.add(pid)
        try:
            info = bsdinfo(pid)
        except OSError:
            observation_errors.add("identity_observation_failed")
            if expected is not None:
                found.add((pid, expected))
            continue
        resolve_pid(pid, info)
        # Never adopt a process older than this run or a reused PID of a live identity.
        if info is None or info[1] < run_start_us or expected not in (None, info[1]):
            continue
        identity = (pid, info[1])
        found.add(identity)
        enroll(identity)
        frontier += [(grandchild, None) for grandchild in observed_pids(libproc.proc_listchildpids, pid)]
    # `found` is this sample's memory-observation subset, not a replacement
    # for unresolved custody. A duplicate PID may first be visited through a
    # (pid, None) tree edge, fail observation, and suppress its identity-bearing
    # frontier entry via `seen`. That must never retire the existing identity.
    # enroll adds immediately; only affirmative resolve_pid observations remove.
    total = 0
    if measure:
        for identity in list(found):
            try:
                total += resident_bytes(identity[0])
            except OSError as error:
                # Read the identity again first: a descendant enrolled through
                # proc_pidinfo may have exec'd a set-uid program since, and only this
                # query (through sysctl) records that its credentials changed.
                if identity_state(identity) == "gone":
                    continue
                # A set-uid descendant refuses its rusage as it refuses its bsdinfo. It
                # stays in custody; its memory is counted as unobserved, never as zero
                # observed, and the threshold remains an observed one.
                if error.errno == errno.EPERM and identity in credential_changed:
                    memory_unobserved.add(identity)
                    continue
                raise
    return total


def escaped():
    """Same-uid processes started during the run that are still in the child's session
    (its ID is the unreaped child's PID) or whose cwd is under a task root."""
    uid = os.getuid()
    found = {}
    for pid in observed_pids(libproc.proc_listallpids):
        if pid == os.getpid():
            continue
        try:
            info = bsdinfo(pid)
        except OSError:
            # This discovery scan also encounters unrelated/privileged host
            # processes. They were never in our observation scope. A failed
            # query for an unresolved identity must still block clean exit.
            # Confirmed gone/reused historical PIDs are not custody of their
            # later unrelated owners.
            if any(identity[0] == pid for identity in live):
                observation_errors.add("identity_observation_failed")
            continue
        resolve_pid(pid, info)
        if info is None or info[0] != uid or info[1] < run_start_us:
            continue
        try:
            in_session = os.getsid(pid) == pgid
        except OSError:
            in_session = False
        if in_session:
            identity = (pid, info[1])
            enroll(identity)
            found[identity] = 'session_scan'
            continue
        cwd = cwd_of(pid)
        if cwd is None:
            continue
        here = os.path.join(cwd, '')
        if any(here.startswith(r) for r in roots):
            identity = (pid, info[1])
            enroll(identity)
            found[identity] = 'cwd_scan'
        elif marker is not None and any(here.startswith(r) for r in marked_roots):
            carries = carries_marker(pid)
            if carries is None:
                marker_unreadable.add((pid, info[1]))
            elif carries:
                identity = (pid, info[1])
                enroll(identity)
                found[identity] = 'marker_scan'
    return found


def signal_identity(identity, number):
    if identity_state(identity) != "alive":
        return False
    try:
        os.kill(identity[0], number)
        return True
    except OSError:
        return False


def signal_group(number):
    try:
        os.killpg(pgid, number)
    except OSError:
        pass


def stop_sample():
    try:
        sample(False)
    except OSError:
        observation_errors.add("tree_observation_failed")


def stop_escaped():
    try:
        return escaped()
    except OSError:
        observation_errors.add("escape_observation_failed")
        return {}


def stop(graceful):
    stopped = {}
    if graceful:
        stop_sample()
        signal_group(signal.SIGTERM)
        for identity in list(live):
            if signal_identity(identity, signal.SIGTERM):
                stopped[identity] = ('tree', 'SIGTERM')
        grace_end = time.monotonic() + GRACE
        while live and time.monotonic() < grace_end:
            time.sleep(INTERVAL)
            stop_sample()
    end = time.monotonic() + FINAL_KILL_BUDGET
    while True:
        stop_sample()
        targets = {identity: 'tree' for identity in live}
        for identity, found_by in stop_escaped().items():
            targets.setdefault(identity, found_by)
        if not targets or time.monotonic() >= end:
            return stopped, sorted(targets)
        signal_group(signal.SIGKILL)
        for identity, found_by in targets.items():
            if signal_identity(identity, signal.SIGKILL):
                stopped[identity] = (stopped.get(identity, (found_by,))[0], 'SIGKILL')
        time.sleep(0.01)


def limits():
    cpu_seconds = max(1, (spec['timeout_ms'] + 999) // 1000)
    nofile = int(spec['limits']['nofile'])
    fsize = int(spec['limits']['fsize_bytes'])
    # The spec deadline is fixed when the command is built; the runner sets this
    # supervisor's hard CPU limit later from a smaller remainder. An unprivileged process
    # cannot raise a hard limit, so every child limit fits under the inherited one (#127).
    applied = {}
    for name, kind, value in [('cpu_seconds', resource.RLIMIT_CPU, cpu_seconds),
                              ('fsize_bytes', resource.RLIMIT_FSIZE, fsize),
                              ('core_bytes', resource.RLIMIT_CORE, 0),
                              ('nofile', resource.RLIMIT_NOFILE, nofile)]:
        _, inherited = resource.getrlimit(kind)
        applied[name] = value if inherited == resource.RLIM_INFINITY else min(value, inherited)
    return applied


def apply_limits():
    for name, kind in [('cpu_seconds', resource.RLIMIT_CPU),
                       ('fsize_bytes', resource.RLIMIT_FSIZE),
                       ('core_bytes', resource.RLIMIT_CORE),
                       ('nofile', resource.RLIMIT_NOFILE)]:
        if watch_cpu and kind == resource.RLIMIT_CPU:
            # A finite inherited CPU timer prevents HVF from retiring even
            # the guest's first instruction. Never raise an existing limit.
            if resource.getrlimit(kind) != (resource.RLIM_INFINITY, resource.RLIM_INFINITY):
                raise OSError('owner_boot_inherited_cpu_limit')
            continue
        resource.setrlimit(kind, (applied[name], applied[name]))


def listed(entries):
    return [{'pid': pid, 'start_us': start, 'found_by': found_by, 'last_signal': last_signal}
            for (pid, start), (found_by, last_signal) in sorted(entries)[:MAX_LISTED]]


def outlived_after_exit():
    """Descendants still running once the child exited on its own, observed before any
    stop signal. The stop that follows may end them with the group kill before they can be
    signalled one by one (and so recorded as stopped); either way they outlived the child.
    None when the observation itself failed."""
    try:
        sample(False)
        found = {identity: 'tree' for identity in live}
        for identity, found_by in escaped().items():
            found.setdefault(identity, found_by)
    except OSError:
        observation_errors.add("exit_observation_failed")
        return None
    if observation_errors:
        return None
    return {identity: how for identity, how in found.items() if identity[0] != child.pid}


def stop_tree(outcome):
    """Stop the tree once the child's run ended. For a child that exited on its own, what
    outlived it is observed first, before any stop signal."""
    outlived = outlived_after_exit() if outcome == 'exited' else {}
    stopped, remaining = stop(outcome != 'exited')
    return outlived, stopped, remaining


def write_child_record(path, pid):
    """#160 E11a review 7 (§17 M1), review 8 (§18 L1): the child's pid,
    process group and start time, durable before it runs: the child writes
    it itself, after its fork and before its exec (`preexec_fn`), so it never
    runs without it. Written only when the specification asks for it."""
    identity = kinfo_identity(pid)
    if identity is None:
        raise OSError('child_identity_absent')
    record = json.dumps({'pid': pid, 'pgid': pid, 'uid': identity[0],
                         'start_us': identity[1]}).encode()
    # Whole or absent: written beside it, then linked to its name (a link
    # never replaces a record already there).
    temp = '%s.pending-%d' % (path, os.getpid())
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        written = 0
        while written < len(record):
            written += os.write(fd, record[written:])
        os.fsync(fd)
    finally:
        os.close(fd)
    try:
        os.link(temp, path)
    finally:
        os.unlink(temp)
    directory = os.open(os.path.dirname(path), os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def publish_receipt(path, receipt):
    """Durably write all bytes before the one, exclusive publication.

    The maintenance reader requires a single link. An exclusive rename
    preserves that invariant even if the supervisor dies at publication.
    """
    directory = os.open(os.path.dirname(path), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    name = os.path.basename(path)
    stage = '.%s.pending-%d-%s' % (name, os.getpid(), os.urandom(8).hex())
    try:
        fd = os.open(stage, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                     0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, 'w') as output:
                json.dump(receipt, output)
                output.flush()
                os.fsync(output.fileno())
            # The supervisor uses Darwin libproc. RENAME_EXCL is the
            # same Darwin no-replace operation used by the storage lifecycle.
            if libc.renameatx_np(directory, os.fsencode(stage), directory,
                                 os.fsencode(name), ctypes.c_uint(0x4)) != 0:
                error = ctypes.get_errno()
                raise OSError(error, os.strerror(error), path)
        except BaseException:
            try:
                os.unlink(stage, dir_fd=directory)
            except FileNotFoundError:
                pass
            raise
        os.fsync(directory)
    finally:
        os.close(directory)


def input_grant_fds(env):
    """Carry just the issuer's sealed input-gate grant over the supervisor spawn.
    The broker target runner validates the full grant and binds the test executable."""
    key = 'KAGIROI_SOURCE_CONTEXT_GRANT'
    handoff = os.environ.get(key)
    required = env.get('KAGIROI_REQUIRED_TEST_SOURCE_VIEW')
    if handoff is None and required is None and key not in env:
        return ()
    argv, workspace = spec['argv'], spec['cwd']
    lane = os.path.dirname(workspace)
    inventory = ['test', '--package', 'autogenesis_core', 'cross_package_inputs', '--offline', '--locked']
    doc_cargo = ['test', '--package', 'xtask', '--bin', 'xtask', '--offline', '--locked']
    doc_test = ['--', '--ignored', '--exact', 'cmd::doc_governance::tests::candidate_document_governance']
    if (handoff is None and key not in env and required == '1'
            and argv[4:] == inventory + ['--no-run', '--message-format=json']):
        return ()
    cargo = argv[4:]
    before = cargo.index('--config') if '--config' in cargo else -1
    after = cargo[before + 2:]
    exact_gate = ((cargo[:before] == inventory and not after)
                  or (cargo[:before] == doc_cargo and after == doc_test))
    if (not handoff or required != '1' or key in env or not exact_gate
            or argv[:2] != ['/usr/bin/sandbox-exec', '-f']
            or before < 0 or before + 1 >= len(cargo) or os.path.basename(argv[3]) != 'cargo'
            or os.path.basename(workspace) != 'workspace'
            or env.get('CARGO_TARGET_DIR') != os.path.join(lane, 'target')
            or env.get('TMPDIR') != os.path.join(lane, 'tmp')):
        raise ValueError('isolated_input_test_handoff_mismatch')
    target, _, override = cargo[before + 1].partition('=')
    words = json.loads(override)
    if (target not in ('target.aarch64-apple-darwin.runner', 'target.x86_64-apple-darwin.runner')
            or not isinstance(words, list) or len(words) != 3
            or not isinstance(words[0], str) or not words[0].endswith('/out/broker/bin/kagiroi-broker')
            or words[1:] != ['--isolated-input-test-runner', handoff]):
        raise ValueError('isolated_input_test_runner_mismatch')
    fd = 196
    os.set_inheritable(fd, False)
    info = os.fstat(fd)
    if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 0
            or info.st_mode & 0o222 or not 0 < info.st_size <= 65536
            or fcntl.fcntl(fd, fcntl.F_GETFL) & os.O_ACCMODE != os.O_RDONLY):
        raise ValueError('isolated_input_test_grant_unsealed')
    data = os.pread(fd, info.st_size, 0)
    if len(data) != info.st_size or handoff != 'fd:196,sha256:' + hashlib.sha256(data).hexdigest():
        raise ValueError('isolated_input_test_grant_mismatch')
    return (fd,)


def main():
    global applied, live, tracked, run_start_us, child, pgid, cpu_scale, peak_cpu_ns
    if watch_cpu:
        cpu_scale = timebase()
    # Fail before launching if any observation this supervisor relies on is unavailable.
    resident_bytes(os.getpid())
    peak_cpu_ns = 0  # The observation probe is not part of the supervised tree.
    if bsdinfo(os.getpid()) is None or cwd_of(os.getpid()) is None:
        raise OSError('process identity observation unavailable')
    # The sysctl path is used only when proc_pidinfo refuses a descendant. It must give
    # this process the identity proc_pidinfo gives it, or a descendant enrolled through
    # one path could not be matched through the other.
    if kinfo_identity(os.getpid()) != bsdinfo(os.getpid()):
        raise OSError('process identity observation inconsistent')
    pids(libproc.proc_listallpids)
    applied = limits()
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, on_stop)
    live = set()
    tracked = set()
    run_start_us = time.time_ns() // 1000
    env = dict(spec['env'])
    if marker is not None:
        env[MARKER_ENV] = marker
    record = spec.get('child_record')

    def prepare_child():
        # In the child, in its own session, before its exec: a record that
        # cannot be made fails the spawn, and the program never runs.
        if record:
            write_child_record(record, os.getpid())
        apply_limits()

    if spec.get('wait_for_spawn_record'):
        # The same private pipe remains the parent-liveness channel after
        # release. EOF, a missed deadline or an unexpected byte never starts
        # the lifecycle child.
        readable, _, _ = select.select([0], [], [], max(0, deadline - time.monotonic()))
        if not readable or os.read(0, 1) != b'1' or stopping or time.monotonic() >= deadline:
            raise RuntimeError('payload_spawn_record_not_confirmed')

    pass_fds = input_grant_fds(env)
    try:
        child = subprocess.Popen(spec['argv'], cwd=spec['cwd'], env=env,
                                 stdin=subprocess.DEVNULL, close_fds=True, pass_fds=pass_fds,
                                 start_new_session=True, preexec_fn=prepare_child)
    finally:
        for fd in pass_fds:
            os.close(fd)
    pgid = child.pid
    outcome = 'exited'
    peak_observed_tree_resident_bytes = 0
    while not child_exited():
        began = time.monotonic()
        try:
            resident = sample(True)
        except OSError:
            # observed_pids has already made a topology gap sticky. A later
            # child exit may excuse a memory-only race, never erase that gap.
            if child_exited():
                break
            outcome = 'memory_observation_failed'
            break
        peak_observed_tree_resident_bytes = max(peak_observed_tree_resident_bytes, resident)
        if stopping:
            outcome = 'cancelled'
        elif time.monotonic() >= deadline:
            outcome = 'timed_out'
        elif cpu_exhausted():
            outcome = 'cpu_budget_exceeded'
        elif resident > memory_threshold:
            outcome = 'memory_budget_exceeded'
        else:
            ready, _, _ = select.select([0], [], [], max(0.0, INTERVAL - (time.monotonic() - began)))
            if ready and not os.read(0, 1):
                outcome = 'parent_disconnected'
                break
            continue
        break
    outlived, stopped, remaining = stop_tree(outcome)
    code = None
    reap_end = time.monotonic() + 0.5
    while code is None:
        code = child.poll()
        if code is None:
            if time.monotonic() >= reap_end:
                break
            time.sleep(0.01)
    survivors, unknown = final_observation(remaining)
    child_identity = {identity for identity in tracked if identity[0] == child.pid}
    descendants = [(identity, how) for identity, how in stopped.items()
                   if identity not in child_identity]
    receipt = {'schema': 'kagiroi.task.supervisor_tree.v1', 'argv': spec['argv'],
               'pid': child.pid, 'pgid': pgid, 'outcome': outcome,
               'exit_code': code if code is not None and code >= 0 else None,
               'signal': -code if code is not None and code < 0 else None,
               'descendants_observed': len(tracked - child_identity),
               'stopped_descendants': listed(descendants),
               'stopped_descendants_count': len(descendants),
               # Observed before any stop signal; independent of what the stop recorded.
               'descendants_alive_after_exit': None if outlived is None else listed(
                   (identity, (how, None)) for identity, how in outlived.items()),
               'descendants_alive_after_exit_count': None if outlived is None else len(outlived),
               'escaped_descendants_killed': sum(1 for _, how in descendants if how[0] != 'tree'),
               'survivors_after_stop': listed((identity, ('survivor', None)) for identity in survivors),
               'survivors_after_stop_count': len(survivors),
               # Identity and topology only: every enrolled identity was read and
               # resolved. It says nothing about memory; see the unobserved count below.
               'observation_complete': not observation_errors and not unknown,
               'observation_errors': sorted(observation_errors),
               'unknown_after_stop': listed((identity, ('unknown', None)) for identity in unknown),
               'unknown_after_stop_count': len(unknown),
               'child_reaped': code is not None and not survivors and not unknown and not observation_errors,
               'containment': 'process_group_plus_sampled_descendants',
               'host_descendant_containment_claim': False,
               'sampling_interval_ms': int(INTERVAL * 1000),
               'limits': applied,
               'resident_memory_stop_threshold_bytes': memory_threshold,
               'peak_observed_tree_resident_bytes': peak_observed_tree_resident_bytes,
               # Set-uid descendants: identified through sysctl, memory not readable.
               # (the sysctl path also answers for unrelated host processes during the
               # escape scan; only identities this run tracked are counted)
               'credential_changed_descendants_observed': len(credential_changed & tracked),
               'resident_memory_unobserved_descendants': len(memory_unobserved & tracked),
               'hard_memory_limit_claim': False,
               # Marked roots: escaped processes there are claimed by this run's marker only.
               'marked_roots': [root.rstrip('/') for root in marked_roots],
               'marker_attribution': marker is not None,
               'marker_unreadable_count': len(marker_unreadable),
               'acceptance_eligible': False, 'release_proof': False}
    if watch_cpu:
        receipt['cpu_watch'] = {
            'mode': 'sampled_per_process', 'hard_cpu_limit_claim': False,
            'threshold_seconds': applied['cpu_seconds'], 'peak_observed_ns': peak_cpu_ns,
            'unobserved_descendants': len(memory_unobserved & tracked)}
    if admission_nonce is not None:
        receipt['host_admission_nonce'] = admission_nonce
    if pass_fds:
        receipt['input_test_grant_forwarded'] = os.environ['KAGIROI_SOURCE_CONTEXT_GRANT']
    publish_receipt(spec['receipt'], receipt)
    sys.exit(0)


if __name__ == '__main__':
    main()
