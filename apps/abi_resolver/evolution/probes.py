"""Small Linux AArch64 observations. Run as a child of the offline trial.

No executable under test is used as an oracle. Each family has examples
for inference and separate operations for differential validation.
"""
import ctypes as C
import json
import os
import struct
import sys
import time


libc = C.CDLL(None, use_errno=True)
libc.syscall.restype = C.c_long
NOWAIT = 0o4000


def call(nr, *args):
    C.set_errno(0)
    result = libc.syscall(C.c_long(nr), *[C.c_long(x) if type(x) is int else x for x in args])
    return -C.get_errno() if result == -1 else result


def priorities():
    return [[policy, call(126, policy), call(125, policy)]
            for policy in range(8)]


def priority_edges():
    return [[policy, call(126, policy), call(125, policy)]
            for policy in (-2147483648, -1, 8, 9, 15, 16, 255, 256, 65536, 2147483647)]


def operation(key, entries, timeout=None):
    data = C.create_string_buffer(b"".join(struct.pack("<HhH", *row) for row in entries))
    if timeout is None:
        return call(193, key, data, len(entries))
    ts = (C.c_long * 2)(*timeout)
    return call(192, key, data, len(entries), ts)


def counters():
    key = call(190, 0, 1, 0o1600)
    if key < 0:
        return {"create": key}
    rows = []
    try:
        for before, delta in ((3, -2), (1, -2), (0, 0), (2, 0), (3, 2), (32767, 1)):
            assigned = call(191, key, 0, 16, before)
            applied = operation(key, [(0, delta, NOWAIT)])
            observed = call(191, key, 0, 12, 0)
            rows.append([before, delta, assigned, applied, observed])
    finally:
        removed = call(191, key, 0, 0, 0)
    return {"steps": rows, "remove": removed}


def vectors():
    key = call(190, 0, 4, 0o3600)
    if key < 0:
        return {"create": key}
    values = (C.c_ushort * 4)(2, 0, 63, 32767)
    rows = [call(191, key, 0, 17, values)]
    try:
        for ops in ([(0, -2), (1, -1)], [(0, -1), (3, 1)], [(0, -1), (4, 1)],
                    [(0, -2), (0, 0), (1, 11), (2, -12)], [(3, -32767), (3, 0)]):
            rc = operation(key, [(i, d, NOWAIT) for i, d in ops])
            read = call(191, key, 0, 13, values)
            rows.append([rc, read, list(values)])
        rows.extend([operation(key, [(0, -1, 0)], (0, 10000000)),
                     operation(key, [(0, -1, 0)], (0, 1000000000)),
                     call(191, key, 0, 16, 32768), call(191, key, 0, 16, -1),
                     call(193, key, 0, 1), call(193, key, 0, 0)])
    finally:
        rows.append(call(191, key, 0, 0, 0))
    rows.append(call(191, key, 0, 12, 0))
    return rows


def handoff():
    """The peer observes GETNCNT before making the waiter runnable."""
    rows = []
    for remove in (False, True):
        key = call(190, 0, 2, 0o600)
        if key < 0:
            return {"create": key}
        pid = None
        try:
            pid = os.fork()
            if pid == 0:
                try:
                    deadline = time.monotonic() + 1
                    while time.monotonic() < deadline:
                        count = call(191, key, 1, 14, 0)
                        if count == 1:
                            rc = (call(191, key, 0, 0, 0) if remove
                                  else operation(key, [(1, 7, 0)]))
                            os._exit(int(rc != 0))
                        if count < 0:
                            break
                        time.sleep(0.001)
                finally:
                    os._exit(2)
            rc = operation(key, [(1, -5, 0)], (2, 0))
            status = os.waitpid(pid, 0)[1]
            pid = None
            row = [rc, status]
            if not remove:
                row.extend([call(191, key, 1, 12, 0), call(191, key, 1, 14, 0)])
            rows.append(row)
        finally:
            call(191, key, 0, 0, 0)
            if pid:
                os.waitpid(pid, 0)
    return rows


def aliases():
    key = call(194, 0, 4097, 0o1600)
    if key < 0:
        return {"create": key}
    a = b = -1
    pid = None
    try:
        a = call(196, key, 0, 0)
        if a < 0:
            return {"attach": a}
        v = C.c_ubyte.from_address(a + 4096)
        before = v.value
        v.value = 73
        b = call(196, key, 0, 0o10000)
        if b < 0:
            return {"second": b}
        shared = C.c_ubyte.from_address(b + 4096)
        observed = shared.value
        pid = os.fork()
        if pid == 0:
            try:
                v.value = 19
                os._exit(int(call(197, a) != 0 or shared.value != 19 or call(195, key, 0, 0) != 0))
            finally:
                os._exit(2)
        status = os.waitpid(pid, 0)[1]
        pid = None
        facts = [before, a % 4096, b % 4096, a != b, observed, status, shared.value,
                 v.value, call(197, a), shared.value, call(197, b), call(197, b)]
        a = b = -1
        return facts
    finally:
        if pid:
            os.waitpid(pid, 0)
        call(195, key, 0, 0)
        for address in (a, b):
            if address >= 0:
                call(197, address)


def lifecycle():
    rows = [call(194, 0, 0, 0o600)]
    for n in (1, 16384, 1048576):
        key = call(194, 0, n, 0o600)
        if key < 0:
            return {"create": key}
        addr = -1
        try:
            addr = call(196, key, 0, 0)
            if addr < 0:
                return {"attach": addr}
            C.c_ubyte.from_address(addr + n - 1).value = 137
            row = [call(197, addr)]
            addr = call(196, key, 0, 0)
            if addr < 0:
                return {"reattach": addr}
            row.extend([C.c_ubyte.from_address(addr + n - 1).value, call(195, key, 0, 0),
                        call(197, addr), call(195, key, 0, 0)])
            addr = -1
            rows.append(row)
        finally:
            call(195, key, 0, 0)
            if addr >= 0:
                call(197, addr)
    return rows


def reuse():
    """Exercise more than the supported number of simultaneous objects."""
    completed = []
    for create, remove, amount in ((194, 195, 4096), (190, 191, 1)):
        old = None
        for i in range(80):
            key = call(create, 0, amount, 0o600)
            if key < 0:
                return [create, i, key]
            if old is not None and call(remove, old, 0, 0, 0) != -22:
                call(remove, key, 0, 0, 0)
                return [create, i, "stale"]
            if call(remove, key, 0, 0, 0) != 0:
                return [remove, i, "cleanup"]
            old = key
        completed.append(i + 1)
    return completed


def limits():
    """Both entry points should expose the same soft / hard descriptor pair."""
    rows = []
    for nr in (163, 261):
        pair = (C.c_ulong * 2)()
        rc = call(163, 7, pair) if nr == 163 else call(261, 0, 7, 0, pair)
        rows.append([rc, pair[0], pair[1]])
    return rows


def clocks():
    rows = []
    for clock in (0, 1):
        timer = C.c_int()
        event = C.create_string_buffer(struct.pack("<Qii", 23, 14, 0), 64)
        rc = call(107, clock, event, C.byref(timer))
        row = [clock, rc]
        if rc == 0:
            current = (C.c_long * 4)()
            try:
                row.extend([call(108, timer.value, current), list(current), call(109, timer.value)])
            finally:
                row.append(call(111, timer.value))
            row.append(call(108, timer.value, current))
        rows.append(row)
    return rows


def elapsed():
    timer = C.c_int()
    event = C.create_string_buffer(struct.pack("<Qii", 0, 0, 1), 64)
    rc = call(107, 1, event, C.byref(timer))
    if rc != 0:
        return {"create": rc}
    key = timer.value
    value = C.c_long * 4
    now = value()
    try:
        rows = [call(110, key, 0, value(0, 0, 0, 1000000000), 0),
                call(110, key, 0, value(0, 0, 0, 5000000), 0)]
        time.sleep(0.025)
        rows.extend([call(108, key, now), list(now)])
        tick = 100000000
        rows.extend([call(110, key, 0, value(1, 0, 0, tick), 0), call(108, key, now),
                     now[0] == 1, 0 < now[2]*10**9 + now[3] <= tick])
        # A raw nanosecond count varies even between two reference runs.
        # Check all the fields, the previous value and both sides of expiry.
        old = value()
        rows.extend([call(110, key, 0, value(), old), call(108, key, now),
                     list(old)[:3], list(now)[:3], 0 < now[3] <= old[3] <= tick])
        time.sleep(0.14)
        rows.extend([call(108, key, now), list(now)])
        pid = os.fork()
        if not pid:
            os._exit(int(call(108, key, now) != -22))
        rows.append(os.waitpid(pid, 0)[1])
        return rows
    finally:
        call(111, key)


def _notice(mode):
    """Observe timer delivery in a fresh single-threaded probe process."""
    import signal

    alarm = int(signal.SIGALRM)
    key = C.c_uint64(1 << (alarm - 1))
    mask = C.c_uint64()
    tag = 0xDEADBEEF_ABADCAFE
    # sigval, signo, SIGEV_SIGNAL, pad to 64 bytes.
    event = C.create_string_buffer(struct.pack("<Qii", tag, alarm, 0), 64)
    info = C.create_string_buffer(128)
    timer = C.c_int(-1)
    spec = C.c_long * 4
    deadline = (C.c_long * 2)(0, 450000000)
    seen = []
    if mode == "action":
        signal.signal(alarm, lambda n, frame: seen.append(n))
    else:
        blocked = call(135, 0, C.byref(key), 0, 8)
        if blocked:
            return {"block": blocked}
    made = call(107, 1, event, C.byref(timer))
    if made:
        return {"create": made}
    tid = timer.value
    rows = []
    try:
        period = 20000000 if mode == "periodic" else 0
        armed = call(110, tid, 0, spec(0, period, 0, 15000000), 0)
        rows.append(armed)
        if armed:
            return rows
        if mode == "action":
            stop = time.monotonic() + 0.45
            while not seen and time.monotonic() < stop:
                pass
            rows.append(seen)
        elif mode == "fd":
            fd = call(74, -1, C.byref(key), 8, os.O_NONBLOCK | os.O_CLOEXEC)
            if fd < 0:
                return {"signalfd": fd}
            try:
                time.sleep(0.09)
                rows.append(call(63, fd, info, len(info)))
                signo, err, code = struct.unpack_from("<Iii", info.raw)
                kid, over, payload = struct.unpack_from("<I4xI12xQ", info.raw, 24)
                rows.extend([signo, err, code, kid == tid, over, payload == tag,
                             call(63, fd, info, len(info))])
            finally:
                rows.append(call(57, fd))
        else:
            if period:
                time.sleep(0.13)
                rows.extend([call(136, C.byref(mask), 8), bool(mask.value & key.value)])
            rows.append(call(137, C.byref(key), info, deadline, 8))
            signo, err, code, kid, over, payload = struct.unpack_from("<Iii4xIIQ", info.raw)
            # Avoid a scheduling-dependent count but check both count sources.
            rows.extend([signo, err, code, kid == tid, over >= 3 if period else over == 0,
                         payload == tag, call(109, tid) == over])
    finally:
        rows.append(call(111, tid))
    return rows


def notice():
    return _notice("once")


def delayed():
    return _notice("periodic")


def notice_fd():
    return _notice("fd")


def notice_handler():
    return _notice("action")


def notice_transitions():
    """Blocked edges, disposition transitions and independently addressed deliveries."""
    import signal
    alarm = int(signal.SIGALRM)
    mask = C.c_uint64(1 << (alarm - 1))
    blocked = call(135, 0, C.byref(mask), 0, 8)
    if blocked:
        return {"block": blocked}

    def pending():
        word = C.c_uint64()
        return [call(136, C.byref(word), 8), bool(word.value & mask.value)]

    def take():
        info = C.create_string_buffer(128)
        rc = call(137, C.byref(mask), info, (C.c_long * 2)(), 8)
        if rc < 0:
            return rc
        sig, err, code, kid, over, value = struct.unpack_from("<Iii4xIIQ", info.raw)
        return [rc, sig, err, code, kid in ids and tags[ids.index(kid)] == value, over]

    def arm(key):
        return call(110, key, 0, (C.c_long * 4)(0, 0, 0, 5000000), 0)

    tags = [901, 902]
    ids = []
    rows = []
    try:
        for value in tags:
            event = C.create_string_buffer(struct.pack("<Qii", value, alarm, 0), 64)
            handle = C.c_int(-1)
            rc = call(107, 1, event, C.byref(handle))
            if rc:
                return {"create": rc}
            ids.append(handle.value)
        # Four unconsumed one-shots become a single queued record. A
        # second timer with the same signal still owns a separate record.
        for _ in range(4):
            rc = arm(ids[0])
            if rc:
                return {"arm": rc}
            time.sleep(0.035)
            rows.append(pending())
        rows.append(arm(ids[1]))
        time.sleep(0.045)
        rows.extend([pending(), take(), call(109, ids[0]), pending(), take(), take()])
        rows.append(arm(ids[0]))
        time.sleep(0.05)
        rows.append(pending())
        signal.signal(alarm, signal.SIG_IGN)
        rows.extend([pending(), take()])
        signal.signal(alarm, signal.SIG_DFL)
        rows.append(arm(ids[1]))
        time.sleep(0.05)
        # The regular process-directed notification joins the pending
        # standard signal. The first record must retain its original tag.
        rows.append(call(129, os.getpid(), alarm))
        rows.extend([take(), take()])
        rows.append(arm(ids[0]))
        time.sleep(0.045)
        rows.extend([call(111, ids[0]), call(109, ids[0]), take(), take()])
        return rows
    finally:
        for key in ids:
            call(111, key)


def _sender(method, peer=False):
    """The sender can retire before collection. Check its original group."""
    import signal
    signo = int(signal.SIGUSR1)
    key = C.c_uint64(1 << (signo - 1))
    mask = call(135, 0, C.byref(key), 0, 8)
    if mask:
        return {"mask": mask}
    parent, tid, uid = os.getpid(), call(178), os.getuid()
    fd = call(74, -1, C.byref(key), 8, os.O_NONBLOCK | os.O_CLOEXEC) if method == "fd" else None
    if fd is not None and fd < 0:
        return {"fd": fd}
    values = []
    try:
        for thread in (False, True):
            def post():
                return call(131, parent, tid, signo) if thread else call(129, parent, signo)

            if peer:
                sender = os.fork()
                if not sender:
                    os._exit(int(post() != 0))
                sent = os.waitpid(sender, 0)[1]
            else:
                sender = parent
                sent = post()
            buf = C.create_string_buffer(128)
            if fd is None:
                taken = call(137, C.byref(key), buf, (C.c_long * 2)(0, 200000000), 8)
                number, err, code, pid, origin = struct.unpack_from("<Iii4xII", buf.raw)
            else:
                taken = call(63, fd, buf, len(buf))
                number, err, code, pid, origin = struct.unpack_from("<IiiII", buf.raw)
            values.append([sent, taken, number, err, code, pid == sender, origin == uid])
        return values
    finally:
        if fd is not None:
            call(57, fd)


def sender():
    return _sender("wait")


def sender_fd():
    return _sender("fd")


def sender_after_exit():
    return _sender("wait", peer=True)


def _directed(use_fd):
    """Interleave member, group and deadline events on the same channel."""
    import signal
    rows = []
    pid, tid = os.getpid(), call(178)
    for number in (int(signal.SIGUSR1), 36):
        word = C.c_uint64(1 << (number - 1))
        mask = call(135, 0, C.byref(word), 0, 8)
        if mask:
            return {"mask": mask}
        fd = call(74, -1, C.byref(word), 8, os.O_NONBLOCK | os.O_CLOEXEC) if use_fd else None
        if fd is not None and fd < 0:
            return {"fd": fd}
        try:
            for order in ("pt", "tp", "pp", "tt", "ap", "pa", "at", "ta",
                          "papt", "tpap", "tapt", "pap", "apt", "pat", "apa"):
                sent, taken, timers = [], [], []
                try:
                    for symbol in order:
                        if symbol == "p":
                            sent.append(call(129, pid, number))
                        elif symbol == "t":
                            sent.append(call(131, pid, tid, number))
                        else:
                            event = C.create_string_buffer(struct.pack("<Qii", 901, number, 0), 64)
                            slot = C.c_int(-1)
                            rc = call(107, 1, event, C.byref(slot))
                            if rc:
                                return {"create": rc}
                            timers.append(slot.value)
                            rc = call(110, slot.value, 0, (C.c_long * 4)(0, 0, 0, 5000000), 0)
                            if rc:
                                return {"arm": rc}
                            time.sleep(0.04)
                            pending = C.c_uint64()
                            sent.append(call(136, C.byref(pending), 8))
                            if not pending.value & word.value:
                                return {"not-pending": order}
                    for _ in range(len(order) + 1):
                        buf = C.create_string_buffer(128)
                        if fd is not None:
                            rc = call(63, fd, buf, len(buf))
                        else:
                            rc = call(137, C.byref(word), buf, (C.c_long * 2)(), 8)
                        if rc < 0:
                            taken.append(rc)
                            break
                        signo, err, code = struct.unpack_from("<Iii", buf.raw)
                        if signo != number or err or rc != (128 if use_fd else number):
                            return {"read": [rc, signo, err]}
                        taken.append(code)
                    rows.append([sent, taken])
                finally:
                    for timer in timers:
                        call(111, timer)
        finally:
            if fd is not None:
                call(57, fd)
    return rows


def directed():
    return _directed(False)


def directed_fd():
    return _directed(True)


def group_claim():
    """A peer can collect the group's event, never the leader's own event."""
    import signal
    import threading

    number = int(signal.SIGUSR1)
    pid, tid = os.getpid(), call(178)
    word = C.c_uint64(1 << (number - 1))
    mask = call(135, 0, C.byref(word), 0, 8)
    if mask:
        return {"mask": mask}

    def take():
        buf = C.create_string_buffer(128)
        rc = call(137, C.byref(word), buf, (C.c_long * 2)(), 8)
        signo, err, code, origin, uid = struct.unpack_from("<Iii4xII", buf.raw)
        return [rc, signo, err, code, origin == pid, uid == os.getuid()] if rc > 0 else rc

    result = [call(129, pid, number), call(131, pid, tid, number)]

    def peer():
        result.extend([call(178) != tid, take(), take()])

    thread = threading.Thread(target=peer)
    thread.start()
    thread.join()
    result.extend([take(), take()])
    return result



def descriptors():
    """For each hole also check CLOEXEC and keep stdout usable for the result."""
    rows = []
    for fd in range(3):
        save = call(25, fd, 0, 16)
        if save < 0:
            return {"save": save}
        row = [fd]
        try:
            for nr, args in ((25, (save, 0, 0)), (23, (save,)),
                             (56, (-100, b"/dev/null", 2, 0)),
                             (56, (-100, b"/dev/null", 2 | os.O_CLOEXEC, 0))):
                if call(57, fd) != 0:
                    raise RuntimeError("close failed")
                got = call(nr, *args)
                row.append([nr, got, call(25, got, 1) if got >= 0 else None])
                if got >= 0:
                    call(57, got)
                if call(24, save, fd, 0) != fd:
                    raise RuntimeError("restore failed")
        finally:
            call(57, save)
        rows.append(row)
    return rows


def file_locks(name=b"/usr/bin/python3.11"):
    """Opening the same file twice must not silently drop an existing lock."""
    def record(kind):
        return struct.pack("<hh4xqqi4x", kind, 0, 0, 10, 0)

    def query():
        pid = os.fork()
        if not pid:
            try:
                data = C.create_string_buffer(record(1))
                rc = call(25, original, 5, data)
                os._exit(-rc if rc else 100 + struct.unpack_from("<h", data)[0])
            finally:
                os._exit(255)
        return os.waitpid(pid, 0)[1]

    original = call(56, -100, name, 0, 0)
    saved = call(25, 0, 0, 16)
    if min(original, saved) < 0:
        raise RuntimeError("lock setup failed")
    try:
        result = [call(25, original, 6, record(0)), query(), call(57, 0)]
        opened = call(56, -100, name, 0, 0)
        result.extend([opened, query(), call(57, opened), query()])
        return result
    finally:
        call(24, saved, 0, 0)
        call(57, saved)
        call(57, original)


def pairs():
    """Allocation and inheritance with two nonconsecutive low slots free."""
    held = [call(25, fd, 0, 16) for fd in (0, 2)]
    if min(held) < 0:
        raise RuntimeError("saving descriptors failed")
    try:
        result = [call(57, 0), call(57, 2)]
        ends = (C.c_int * 2)(-1, -1)
        result.extend([call(59, ends, os.O_CLOEXEC), list(ends)])
        if min(ends) < 0:
            return result
        result.extend(call(25, fd, 1) for fd in ends)
        pid = os.fork()
        if not pid:
            os._exit(int(call(64, ends[1], b"k", 1) != 1))
        result.extend([call(57, ends[1]), os.waitpid(pid, 0)[1]])
        byte = C.c_ubyte()
        result.extend([call(63, ends[0], C.byref(byte), 1), byte.value, call(57, ends[0])])
        return result
    finally:
        for saved, fd in zip(held, (0, 2)):
            call(24, saved, fd, 0)
            call(57, saved)


def shared_locks():
    """Check the mount separately, including a real conflict and release."""
    path = b"/tmp/abi-lock"
    with open(path, "wb") as stream:
        stream.write(b"0123456789")
    observations = file_locks(path)

    def record(kind, start):
        return struct.pack("<hh4xqqi4x", kind, 0, start, 5, 0)

    with open(path, "r+b") as stream:
        fd = stream.fileno()
        observations.append(call(25, fd, 6, record(0, 0)))
        other = call(56, -100, path, 2, 0)
        if other < 0:
            raise RuntimeError("second open failed")
        ready, send = os.pipe()
        pid = os.fork()
        if not pid:
            try:
                os.close(ready)
                overlap = call(25, fd, 6, record(1, 3))
                separate = call(25, fd, 6, record(1, 5))
                os.write(send, struct.pack("<ii", overlap, separate))
                os.close(send)
                # The other process can close before or during this call.
                os._exit(int(call(25, fd, 7, record(1, 0)) != 0))
            finally:
                os._exit(255)
        os.close(send)
        try:
            observations.extend(struct.unpack("<ii", os.read(ready, 8)))
        finally:
            os.close(ready)
            observations.extend([call(57, other), os.waitpid(pid, 0)[1]])
    os.unlink(path)
    return observations


_IPC_SETS = 64  # Simultaneous set capacity of the private family.


def _ipc_peer(child, parent=None, release=None):
    """Wait no longer than 1.2 s for a peer, including the readiness check."""
    read_end, write_end = os.pipe()
    pid = None
    try:
        pid = os.fork()
        if pid == 0:
            try:
                os.close(read_end)
                payload = struct.pack("<ii", *child())
                os._exit(0 if os.write(write_end, payload) == len(payload) else 123)
            finally:
                os._exit(124)
        os.close(write_end)
        write_end = None
        until = time.monotonic() + 1.2
        action = parent(pid, until) if parent else None
        while time.monotonic() < until:
            found, status = os.waitpid(pid, os.WNOHANG)
            if found == pid:
                pid = None
                raw = os.read(read_end, 8) if status == 0 else b""
                return [action, status, list(struct.unpack("<ii", raw)) if raw else []]
            time.sleep(0.001)
        return [action, "timeout", []]
    finally:
        os.close(read_end)
        if write_end is not None:
            os.close(write_end)
        if pid:
            # A failed interrupt must not leave an unbounded semop behind.
            if release:
                release()
            try:
                os.kill(pid, 9)
            except ProcessLookupError:
                pass
            os.waitpid(pid, 0)


def _sem_waiter(action, *, zero=False, timed=False, restart=False):
    """Observe one blocked operation. Return actual errno, handler count and state."""
    import signal
    key = call(190, 0, 1, 0o600)
    if key < 0:
        return {"create": key}
    replacement = None

    def remove():
        return call(191, key, 0, 0, 0)

    def counts():
        return [call(191, key, 0, cmd, 0) for cmd in (14, 15)]

    def child():
        seen = []
        signal.signal(signal.SIGUSR1, lambda n, frame: seen.append(n))
        signal.siginterrupt(signal.SIGUSR1, not restart)
        rc = operation(key, [(0, 0 if zero else -1, 0)], (2, 0) if timed else None)
        return rc, seen.count(signal.SIGUSR1)

    def parent(pid, until):
        nonlocal replacement
        while time.monotonic() < until:
            ready = counts()
            if ready == ([0, 1] if zero else [1, 0]):
                if action == "remove":
                    rc = remove()
                    replacement = call(190, 0, 1, 0o600)
                    if replacement < 0:
                        return [ready, rc, replacement]
                    # The old waiter must never subtract from a new generation.
                    return [ready, rc, replacement != key, call(191, replacement, 0, 16, 7)]
                os.kill(pid, signal.SIGKILL if action == "kill" else signal.SIGUSR1)
                return ready
            if min(ready) < 0:
                return ready
            time.sleep(0.001)
        return "not-enrolled"

    try:
        rc = call(191, key, 0, 16, int(zero))
        if rc:
            return {"set": rc}
        row = _ipc_peer(child, parent, remove)
        if replacement is None:
            row.extend([counts(), call(191, key, 0, 12, 0), remove()])
        elif replacement >= 0:
            row.extend([call(191, key, 0, 12, 0), call(191, replacement, 0, 12, 0)])
        return row
    finally:
        remove()
        if replacement is not None and replacement >= 0:
            call(191, replacement, 0, 0, 0)


def sem_interrupt():
    return [_sem_waiter("signal", restart=flag) for flag in (False, True)]


def sem_timed_interrupt():
    return [_sem_waiter("signal", zero=True, timed=True, restart=flag) for flag in (False, True)]


def sem_killed():
    row = _sem_waiter("kill")
    if isinstance(row, dict):
        return row
    # Serial creation alone could hide a permanently pinned slot.
    live = []
    try:
        for _ in range(_IPC_SETS):
            key = call(190, 0, 1, 0o600)
            if key < 0:
                return [row, len(live), key]
            live.append(key)
        return [row, len(set(live))]
    finally:
        for key in live:
            call(191, key, 0, 0, 0)


def sem_removed():
    return _sem_waiter("remove")


def orphan_segment():
    """The remover never had the creating child's private mapping."""
    _, status, data = _ipc_peer(lambda: (call(194, 0, 4096, 0o600), 0))
    if status != 0 or not data:
        return {"child": status}
    key = data[0]
    if key < 0:
        return {"create": key}
    return [call(195, handle, 0, 0) for handle in (-1, key, key)]


def limit_identity():
    rows = limits()
    pair = (C.c_ulong * 2)()
    rc = call(261, os.getpid(), 7, 0, pair)
    return rows + [[rc, pair[0], pair[1]]]



def real_clock():
    """A wall-clock alarm must use its own slot. Neither call creates a POSIX id."""
    spec = C.c_long * 4
    previous = spec(-1, -1, -1, -1)
    initial = call(102, 0, previous)
    if initial:
        return [initial, call(103, 0, 0, 0)]
    rows = [initial, list(previous)]
    for bad in ((-1, 0, 0, 0), (0, 1000000, 0, 0), (0, 0, 0, -1),
                (0, 0, -1, 0), (0, 0, 1, 1000000)):
        rows.append(call(103, 0, spec(*bad), 0))
    rows += [call(102, 3, previous), call(103, -1, spec(), 0),
             call(102, 0, 0), call(103, 0, 1, 0)]
    result = call(103, 0, spec(2, 345, 60, 0), 1)
    rows.extend([result, call(103, 0, 0, previous), list(previous[:2]),
                 0 < previous[2] <= 60, 0 <= previous[3] < 1000000])
    rows.extend([call(103, 0, spec(4, 5, 0, 0), 0), call(102, 0, previous), list(previous)])
    return rows


def real_period():
    """Sample a periodic timer while an expiration is pending, then dequeue it."""
    mask = C.c_uint64(1 << 13)
    pending = C.c_uint64()
    ts = C.c_long * 2
    spec = C.c_long * 4
    info = C.create_string_buffer(128)
    query = spec()
    rows = [call(135, 0, C.byref(mask), 0, 8),
            call(103, 0, spec(20, 321, 0, 13000), query), list(query)]
    if rows[1]:
        return rows
    time.sleep(0.075)
    rows.extend([call(136, C.byref(pending), 8), bool(pending.value & mask.value),
                 call(102, 0, query), list(query)])
    rows += [call(137, C.byref(mask), info, ts(0, 400000000), 8),
             list(struct.unpack_from("<Iii4xII", info.raw))]
    rows.extend([call(102, 0, query), list(query[:2]), 0 < query[2] <= 20,
                 call(103, 0, 0, query), 0 < query[2] <= 20,
                 call(137, C.byref(mask), info, ts(), 8)])
    return rows


def real_pending():
    """One expired standard signal survives replacement and disarm."""
    mask = C.c_uint64(1 << 13)
    spec = C.c_long * 4
    info = C.create_string_buffer(128)
    rows = [call(135, 0, C.byref(mask), 0, 8)]
    fd = call(74, -1, C.byref(mask), 8, os.O_NONBLOCK | os.O_CLOEXEC)
    if fd < 0:
        return [fd]
    try:
        for _ in range(2):
            rc = call(103, 0, spec(0, 0, 0, 15000), 0)
            rows.append(rc)
            if rc:
                return rows
            time.sleep(0.06)
        rows.extend([call(103, 0, 0, 0), call(63, fd, info, len(info)),
                     list(struct.unpack_from("<IiiII", info.raw)),
                     call(63, fd, info, len(info))])
    finally:
        os.close(fd)
    return rows


def real_handler():
    """No system calls by the app are needed to enter a signal handler."""
    import signal
    seen = []
    signal.signal(signal.SIGALRM, lambda n, frame: seen.append(n))
    rows = [call(103, 0, (C.c_long * 4)(0, 0, 0, 14000), 0)]
    if rows[0]:
        return rows
    stop = time.monotonic() + 0.5
    while not seen and time.monotonic() < stop:
        pass
    result = (C.c_long * 4)()
    rows.extend([list(seen), call(102, 0, result), list(result)])
    return rows


def real_lifetime():
    """A child starts empty and keeps its own countdown through exec."""
    spec = C.c_long * 4
    query = spec()
    arm = call(103, 0, spec(5, 7, 30, 0), 0)
    if arm:
        return [arm]
    try:
        child = os.fork()
        if child == 0:
            try:
                if call(102, 0, query) or any(query):
                    os._exit(41)
                if call(103, 0, spec(8, 111, 40, 0), 0):
                    os._exit(42)
                env = dict(os.environ)
                env.pop("KAGIROI_REFUSALS", None)
                inspect = ("import os,signal; left,step=signal.getitimer(0); "
                           "os._exit(0 if 0 < left <= 40 and abs(step-8.000111)<1e-7 else 43)")
                os.execve("/usr/bin/python3.11", ["python3.11", "-ISB", "-c", inspect], env)
            finally:
                os._exit(44)
        status = os.waitpid(child, 0)[1]
        return [status, call(102, 0, query), list(query[:2]), 0 < query[2] <= 30]
    finally:
        call(103, 0, 0, 0)


def pipe_locks():
    """Check identity across both ends, access, neighbors, owner and close."""
    reader, writer = os.pipe()
    other, separate = os.pipe()
    alias = os.dup(reader)
    parent = os.getpid()

    def record(kind, at=33, size=2):
        return C.create_string_buffer(struct.pack("<hh4xqqi4x", kind, 0, at, size, 0))

    def check(held):
        pid = os.fork()
        if pid == 0:
            try:
                query = record(0, 34, 1)
                if call(25, reader, 5, query):
                    os._exit(11)
                kind, whence, at, length, owner = struct.unpack_from("<hh4xqqi", query.raw)
                if (kind != (1 if held else 2) or
                        (held and (whence, at, length, owner) != (0, 33, 2, parent))):
                    os._exit(12)
                if call(25, writer, 6, record(1, 34, 1)) != (-11 if held else 0):
                    os._exit(13)
                if call(25, writer, 6, record(1, 35, 1)) or call(25, separate, 6, record(1)):
                    os._exit(14)
                os._exit(0)
            finally:
                os._exit(255)
        return os.waitpid(pid, 0)[1]

    try:
        rows = [call(25, reader, 6, record(1)), call(25, writer, 6, record(0)),
                call(25, writer, 7, record(1)), check(True)]
        rows.extend([call(57, alias), check(False), call(25, writer, 7, record(1, 0, 1)),
                     call(25, writer, 6, record(2, 0, 1))])
        return rows
    finally:
        for fd in (reader, writer, other, separate):
            os.close(fd)



def real_join():
    """A group alarm already pending may absorb an interval tick, never a member offer."""
    mask = C.c_uint64(1 << 13)
    spec = C.c_long * 4
    info = C.create_string_buffer(128)
    ts = (C.c_long * 2)()
    def take():
        rc = call(137, C.byref(mask), info, ts, 8)
        return struct.unpack_from("<i", info.raw, 8)[0] if rc == 14 else rc
    def posix():
        timer = C.c_int(-1)
        if call(107, 1, 0, C.byref(timer)) or call(110, timer.value, 0, spec(0, 0, 0, 6000000), 0):
            return -1
        time.sleep(0.035)
        return timer.value
    rows = [call(135, 0, C.byref(mask), 0, 8)]
    for first, second in (("group", "real"), ("posix", "real"), ("member", "real"),
                          ("real", "group"), ("real", "posix"), ("real", "member")):
        tid = -1
        for mode in (first, second):
            if mode == "real":
                rc = call(103, 0, spec(30, 271, 0, 16000), 0)
                if rc:
                    return [rc]
                time.sleep(0.06)
            elif mode == "posix":
                tid = posix()
                if tid < 0:
                    return ["missing"]
            elif mode == "group":
                os.kill(os.getpid(), 14)
            else:
                if call(131, os.getpid(), call(178), 14):
                    return ["member"]
        query = spec()
        got = [take(), take(), take()]
        got += [call(102, 0, query), list(query[:2]), 0 < query[2] <= 30]
        rows.append(got)
        call(103, 0, 0, 0)
        if tid >= 0:
            call(111, tid)
    return rows


def real_ignored():
    """Dropping a tick does not itself dequeue a group notification."""
    import signal
    mask = C.c_uint64(1 << 13)
    spec = C.c_long * 4
    query = spec()
    signal.signal(signal.SIGALRM, signal.SIG_IGN)
    rc = call(103, 0, spec(0, 25000, 0, 12000), 0)
    if rc:
        return [rc]
    time.sleep(0.08)
    rows = [call(135, 0, C.byref(mask), 0, 8), call(102, 0, query), list(query)]
    signal.signal(signal.SIGALRM, signal.SIG_DFL)
    time.sleep(0.09)
    rows += [call(137, C.byref(mask), 0, (C.c_long * 2)(), 8), call(103, 0, 0, 0)]
    return rows


def real_edges():
    """A failed exec must leave a running countdown untouched. Ktime saturation is signed."""
    spec = C.c_long * 4
    query = spec()
    rc = call(103, 0, spec(9223372036, 0, 30, 0), 0)
    if rc:
        return [rc]
    try:
        failed = call(221, b"/tmp/no-such-interval-executable", 0, 0)
        return [failed, call(102, 0, query), list(query[:2]), 0 < query[2] <= 30]
    finally:
        call(103, 0, 0, 0)




def real_order():
    """Re-arming must not move an existing alarm behind a different timer."""
    mask = C.c_uint64(1 << 13)
    spec = C.c_long * 4
    info = C.create_string_buffer(128)
    timer = C.c_int(-1)
    rows = [call(135, 0, C.byref(mask), 0, 8), call(107, 1, 0, C.byref(timer))]
    if rows != [0, 0]:
        return rows
    try:
        for mode in ("real", "posix", "real"):
            if mode == "real":
                rc = call(103, 0, spec(0, 0, 0, 8000), 0)
            else:
                rc = call(110, timer.value, 0, spec(0, 0, 0, 8000000), 0)
            if rc:
                return [rc]
            time.sleep(0.055)
        rows.append(call(103, 0, 0, 0))
        for _ in range(3):
            rc = call(137, C.byref(mask), info, (C.c_long * 2)(), 8)
            rows.append(struct.unpack_from("<i", info.raw, 8)[0] if rc == 14 else rc)
        return rows
    finally:
        call(111, timer.value)


def real_resume():
    """A dropped periodic alarm can restart on a shared delivery."""
    import signal
    mask = C.c_uint64(1 << 13)
    info = C.create_string_buffer(128)
    spec = C.c_long * 4
    query = spec()
    signal.signal(signal.SIGALRM, signal.SIG_IGN)
    rc = call(103, 0, spec(30, 200, 0, 10000), 0)
    if rc:
        return [rc]
    try:
        time.sleep(0.07)
        rows = [call(135, 0, C.byref(mask), 0, 8), call(102, 0, query), list(query)]
        signal.signal(signal.SIGALRM, signal.SIG_DFL)
        for member in (True, False):
            pid = os.getpid()
            rows.append(call(131, pid, call(178), 14) if member else call(129, pid, 14))
            rc = call(137, C.byref(mask), info, (C.c_long * 2)(), 8)
            rows.append(struct.unpack_from("<i", info.raw, 8)[0] if rc == 14 else rc)
            rows += [call(102, 0, query), list(query[:2]), 0 < query[2] <= 30]
        return rows
    finally:
        call(103, 0, 0, 0)


def real_across():
    """A shared notification retains its identity and position through exec."""
    mask = C.c_uint64(1 << 13)
    spec = C.c_long * 4
    if len(sys.argv) == 2:
        rc = call(135, 0, C.byref(mask), 0, 8)
        if rc:
            return [rc]
        os.kill(os.getpid(), 14)
        rc = call(103, 0, spec(30, 311, 0, 10000), 0)
        if rc:
            return [rc]
        time.sleep(0.07)
        env = dict(os.environ)
        env.pop("KAGIROI_REFUSALS", None)
        os.execve("/usr/bin/python3.11", ["python3.11", "-ISB", __file__, "real_across", "read"], env)
    rows = []
    info = C.create_string_buffer(128)
    for _ in range(2):
        rc = call(137, C.byref(mask), info, (C.c_long * 2)(), 8)
        if rc == 14:
            code, pid = struct.unpack_from("<i4xi", info.raw, 8)
            rows.append([code, pid == os.getpid()])
        else:
            rows.append(rc)
    query = spec()
    rows += [call(102, 0, query), list(query[:2]), 0 < query[2] <= 30, call(103, 0, 0, 0)]
    return rows


def _fd_name(fd):
    return b"/proc/self/fd/%d" % fd


def reopen_stream():
    """Which directions can be opened, and which flags are shared?"""
    r, w = os.pipe()
    rows = []
    try:
        for fd, mode in ((r, os.O_RDONLY), (w, os.O_WRONLY)):
            other = call(56, -100, _fd_name(fd), mode | os.O_NONBLOCK | os.O_CLOEXEC, 0)
            if other < 0:
                rows.append(other)
                continue
            try:
                rows.append([call(25, other, 1, 0), call(25, other, 3, 0), call(25, fd, 3, 0),
                             call(25, other, 4, os.O_APPEND), call(25, other, 3, 0),
                             call(25, fd, 3, 0)])
            finally:
                os.close(other)
        return rows
    finally:
        os.close(w)
        os.close(r)


def reopen_io():
    """A new writer keeps the queue alive but does not truncate it."""
    r, w = os.pipe2(os.O_NONBLOCK)
    os.write(w, b"old")
    rows = []
    for flags in (os.O_CREAT | os.O_TRUNC, os.O_APPEND | os.O_NONBLOCK, 0):
        x = call(56, -100, _fd_name(w), os.O_WRONLY | flags, 0o600)
        if x < 0:
            return [x]
        rows.append([call(25, x, 1, 0), call(25, x, 3, 0), os.write(x, b"/")])
        os.close(w)
        w = x
    os.close(w)
    rows += [os.read(r, 9).decode(), os.read(r, 1).decode()]
    os.close(r)
    return rows


def reopen_relative():
    """Resolve from an own directory. Ordinary dup shares the new word."""
    r, w = os.pipe()
    folder = os.open("/proc/self/fd", os.O_RDONLY | os.O_DIRECTORY)
    x = call(56, folder, b"./%d" % r, os.O_NONBLOCK, 0)
    if x < 0:
        return [x]
    y = os.dup(x)
    rows = [call(25, x, 3, 0), call(25, y, 4, 0), call(25, x, 3, 0),
            call(25, r, 4, os.O_NONBLOCK), call(25, y, 3, 0)]
    os.write(w, b"queue")
    os.close(w)
    rows.extend(os.read(fd, 2).decode() for fd in (y, r, x, r))
    for fd in (r, x, y, folder):
        os.close(fd)
    return rows


def reopen_exec():
    """Only the independently marked number disappears at exec."""
    if len(sys.argv) == 2:
        r, w = os.pipe()
        x = call(56, -100, _fd_name(w), os.O_WRONLY | os.O_CLOEXEC, 0)
        if x < 0:
            return [x]
        repeat = call(56, -100, _fd_name(x), os.O_WRONLY | os.O_NONBLOCK, 0)
        if repeat < 0:
            return [repeat]
        os.set_inheritable(r, True)
        os.close(w)
        env = dict(os.environ)
        env.pop("KAGIROI_REFUSALS", None)
        os.execve("/usr/bin/python3.11", ["python3.11", "-ISB", __file__, "reopen_exec",
                                         str(r), str(x), str(repeat)], env)
    r, x, w = map(int, sys.argv[2:])
    rows = [call(25, x, 1, 0), call(25, w, 1, 0), call(25, w, 3, 0), os.write(w, b"i")]
    os.close(w)
    rows += [os.read(r, 2).decode(), os.read(r, 1).decode()]
    os.close(r)
    return rows


def same_ids():
    """Reset effective IDs to the real IDs in an unchanged identity domain."""
    return [[os.getgid() == os.getegid(), call(143, -1, os.getgid())],
            [os.getuid() == os.geteuid(), call(145, -1, os.getuid())]]


def same_id_pairs():
    rows = []
    for nr, getter in ((143, os.getresgid), (145, os.getresuid)):
        before = getter()
        if len(set(before)) != 1:
            return [False]
        own = before[0]
        for real, effective in ((-1, -1), (own, -1), (own, own), (-1, own)):
            rows.append([call(nr, real, effective), getter() == before])
    return rows


PROBES = {f.__name__: f for f in (priorities, priority_edges, counters, vectors,
                                  handoff, aliases, lifecycle, reuse, limits, clocks,
                                  elapsed, notice, delayed, notice_fd, notice_handler,
                                  notice_transitions, sender, sender_fd, sender_after_exit,
                                  directed, directed_fd, group_claim,
                                  descriptors, file_locks, pairs, shared_locks,
                                  sem_interrupt, sem_timed_interrupt, sem_killed, sem_removed,
                                  orphan_segment, limit_identity, pipe_locks,
                                  real_clock, real_period, real_pending, real_handler,
                                  real_lifetime, real_join, real_ignored, real_edges,
                                  real_order, real_resume, real_across,
                                  reopen_stream, reopen_io, reopen_relative, reopen_exec,
                                  same_ids, same_id_pairs)}


if __name__ == "__main__":
    if os.uname().machine != "aarch64" or os.uname().sysname != "Linux":
        raise SystemExit("requires Linux AArch64")
    print(json.dumps(PROBES[sys.argv[1]](), separators=(",", ":")))
