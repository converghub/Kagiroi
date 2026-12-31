#!/usr/bin/env python3
"""Record the Dawn desktop and say what the recording shows.

`record` boots the desktop the way a person does (`xtask run --desktop`,
through the checkout's broker), plays a script of keyboard and pointer input
over QMP, and dumps the screen as fast as the host allows for as long as the
script waits. `analyze` reads such a recording: how fast the dumps came, and
every place where part of the screen changed and was back a moment later (a
window that vanished for a frame looks like that). With ffmpeg it also writes
a video that runs at the guest's own pace.

Development diagnostics only: a recording, a video or a clean report is never
live or release evidence.
"""
import argparse
import contextlib
import hashlib
import itertools
import json
import os
import re
from pathlib import Path
import shutil
import socket
import stat
import subprocess
import sys
import tempfile
import time
import zlib

ROOT = Path(__file__).resolve().parents[1]
BROKER = "out/broker/bin/kagiroi-broker"
# Imported helpers and old recordings without size metadata use the fixed
# diagnostic profile. The record command selects its display before replay.
WIDTH, HEIGHT = 1280, 720
PROFILE_DISPLAY = (WIDTH, HEIGHT)
RECORD_DISPLAY = "3840x2160"
KEYBOARD = "/machine/peripheral/virtio-kbd0/virtio-backend"
POINTER = "/machine/peripheral/virtio-mouse0/virtio-backend"
MAX_STEPS, MAX_WAIT_MS, MAX_FRAMES = 2048, 600_000, 20_000
# Tiles of the blink check, and how soon a change must be undone to count.
TILE, SAMPLE_ROWS, BLINK_WITHIN, BLINK_TILES, BLINK_GAP = 40, 4, 3, 2, 6
# The desktop assembles itself from the boot scene (about 1.6 s): a designed
# motion, not a blink. Blinks starting this soon after the first desktop frame
# are not counted.
BOOT_SETTLE_MS = 2000

SHIFTED = {"!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8",
           "(": "9", ")": "0", "_": "minus", "+": "equal", "{": "bracket_left",
           "}": "bracket_right", "|": "backslash", ":": "semicolon", '"': "apostrophe",
           "<": "comma", ">": "dot", "?": "slash", "~": "grave_accent"}
PLAIN = {" ": "spc", "-": "minus", "=": "equal", "[": "bracket_left", "]": "bracket_right",
         "\\": "backslash", ";": "semicolon", "'": "apostrophe", ",": "comma", ".": "dot",
         "/": "slash", "`": "grave_accent", "\n": "ret", "\t": "tab"}


class RecordError(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise RecordError(reason)


def key(code, down):
    return {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": code}}}


def text_events(text):
    """One batch per character: press and release, with shift where US ASCII needs it."""
    batches = []
    for ch in text:
        if ch.isascii() and (ch.islower() or ch.isdigit()):
            code, shift = ch, False
        elif ch.isascii() and ch.isupper():
            code, shift = ch.lower(), True
        elif ch in PLAIN:
            code, shift = PLAIN[ch], False
        elif ch in SHIFTED:
            code, shift = SHIFTED[ch], True
        else:
            raise RecordError("script_text_requires_us_ascii:%r" % ch)
        batch = [key("shift", True)] if shift else []
        batch += [key(code, True), key(code, False)]
        batches.append(batch + ([key("shift", False)] if shift else []))
    return batches


def type_line(qmp, line, gap=0.04, sleep=time.sleep):
    """Run a line of the terminal from wherever the desktop is.

    With a disk it starts at its home, a fresh one with a guide in front, and
    no letter typed there is for the terminal. The search takes a line behind
    ">" and brings up the terminal that runs it."""
    opens = [[key("ctrl", True), key("p", True), key("p", False), key("ctrl", False)]]
    for batches in (opens, text_events(">" + line), text_events("\n")):
        for batch in batches:
            qmp.send(batch)
            sleep(gap)
        sleep(0.6)


def compile_script(raw):
    """Turn a Dawn script (`{"version":1,"steps":[...]}`) into actions:
    A wait records continuously. A frame waits first and captures once."""
    require(isinstance(raw, dict) and raw.get("version") == 1
            and isinstance(raw.get("steps"), list) and 1 <= len(raw["steps"]) <= MAX_STEPS,
            "script_shape")
    actions, position, held, waited = [], None, set(), 0
    for step in raw["steps"]:
        require(isinstance(step, dict) and isinstance(step.get("op"), str), "script_step")
        op = step["op"]
        if op == "text":
            require(isinstance(step.get("text"), str) and len(step["text"]) <= 4096, "script_text")
            actions += [("input", batch) for batch in text_events(step["text"])]
        elif op == "raw-chunk":
            part,nonce=step.get("part"),step.get("nonce")
            require(type(part) is int and 0<=part<11 and isinstance(nonce,str) and re.fullmatch("[0-9a-f]{12}",nonce),
                    "invalid frame chunk")
            actions.append(("raw-chunk",(part,nonce)))
        elif op == "sync":
            phase, name = step.get("phase"), step.get("name")
            require(phase in ("bound","probe","started","finished","saved","pixels","added") and
                    isinstance(name,str) and re.fullmatch("[0-9a-z]{1,64}",name),"invalid benchmark acknowledgement")
            actions.append(("sync",(phase,name)))
        elif op == "key":
            chord = step.get("chord")
            require(isinstance(chord, list) and 1 <= len(chord) <= 4
                    and all(isinstance(c, str) and c.replace("_", "").isalnum() for c in chord),
                    "script_chord")
            actions.append(("input", [key(c, True) for c in chord]
                            + [key(c, False) for c in reversed(chord)]))
        elif op == "hold":
            # A key that stays down over other steps, until it is let go.
            name, down = step.get("key"), step.get("down")
            require(isinstance(name, str) and name.replace("_", "").isalnum()
                    and type(down) is bool and (("key", name) in held) != down, "script_hold")
            (held.add if down else held.discard)(("key", name))
            actions.append(("input", [key(name, down)]))
        elif op == "move":
            x, y = step.get("x"), step.get("y")
            require(type(x) is int and type(y) is int and 0 <= x < WIDTH and 0 <= y < HEIGHT,
                    "script_position")
            if position is None:
                # The pointer is relative: park it in the corner once, then count from there.
                require(not any(isinstance(one, str) for one in held), "script_position_before_drag")
                actions.append(("input", rel(-16000, -16000)))
                position = (0, 0)
            actions.append(("input", rel(x - position[0], y - position[1])))
            position = (x, y)
        elif op == "button":
            name, down = step.get("button"), step.get("down")
            require(name in ("left", "middle", "right") and type(down) is bool
                    and (name in held) != down, "script_button")
            (held.add if down else held.discard)(name)
            actions.append(("input", [{"type": "btn", "data": {"down": down, "button": name}}]))
        elif op == "wheel":
            # As in the Dawn input scripts: one press of wheel-up (ticks > 0) or
            # wheel-down per tick, at most 32.
            ticks = step.get("ticks")
            require(type(ticks) is int and ticks != 0 and abs(ticks) <= 32, "script_wheel")
            button = "wheel-up" if ticks > 0 else "wheel-down"
            for _ in range(abs(ticks)):
                actions.append(("input", [{"type": "btn", "data": {"down": True, "button": button}}]))
        elif op == "windows-wait":
            duration, expected = step.get("ms"), step.get("match")
            require(type(duration) is int and 0 < duration <= MAX_WAIT_MS and isinstance(expected,dict)
                    and re.fullmatch("[a-f0-9]{64}",str(expected.get("image_sha256","")))
                    and expected.get("status") in ("dialog_wait","window_message_wait","document_saved","exited")
                    and set(expected) <= {"image_sha256","status","title","guest_path","pointer_presses","exit_code"},
                    "script_windows_wait")
            actions.append(("windows-wait",(duration,expected)))
            waited+=duration
        elif op == "frame":
            require(type(step.get("ms")) is int and 0 < step["ms"] <= MAX_WAIT_MS, "script_frame")
            waited += step["ms"]
            actions.append(("frame", step["ms"]))
        elif op == "wait":
            require(type(step.get("ms")) is int and 0 < step["ms"] <= MAX_WAIT_MS, "script_wait")
            waited += step["ms"]
            actions.append(("record", step["ms"]))
        elif op == "capture":
            # Scripts written for the still capture keep working: a capture is a short record.
            count, gap = step.get("count"), step.get("interval_ms", 0)
            require(type(count) is int and 1 <= count <= 64 and type(gap) is int and gap >= 0,
                    "script_capture")
            waited += max(count * max(gap, 330), 330)
            actions.append(("record", max(count * max(gap, 330), 330)))
        else:
            raise RecordError("script_op:" + op)
    require(not held and 0 < waited <= MAX_WAIT_MS, "script_incomplete_or_too_long")
    return actions


def rel(dx, dy):
    return [{"type": "rel", "data": {"axis": "x", "value": dx}},
            {"type": "rel", "data": {"axis": "y", "value": dy}}]


class Qmp:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.settimeout(10)
        self.socket.connect(str(path))
        self.stream = self.socket.makefile("rw")
        self.stream.readline()
        self.command("qmp_capabilities")

    def command(self, name, **arguments):
        request = {"execute": name}
        if arguments:
            request["arguments"] = arguments
        self.stream.write(json.dumps(request) + "\n")
        self.stream.flush()
        while True:
            line = self.stream.readline()
            require(line, "qmp_closed")
            reply = json.loads(line)
            if "return" in reply:
                return reply["return"]
            require("error" not in reply, "qmp_error:%s:%s" % (name, reply.get("error")))

    def used(self, path):
        queue = self.command("x-query-virtio-queue-status", path=path, queue=0)
        return queue["used-idx"]

    def send(self, events):
        """The device drops a whole report when the guest has no buffers ready and
        QMP still answers {}. Replay only after seeing that nothing was delivered."""
        path = KEYBOARD if events[0]["type"] == "key" else POINTER
        before, deadline = self.used(path), time.monotonic() + 5
        while True:
            self.command("input-send-event", events=events)
            delivered = (self.used(path) - before) & 0xFFFF
            if delivered == len(events) + 1:
                return
            require(delivered == 0, "input_partly_delivered")
            require(time.monotonic() < deadline, "input_not_accepted_by_guest")
            time.sleep(0.002)


def use_size(size):
    """Work with a display of `size` ("WIDTHxHEIGHT" or a pair) from here on."""
    global WIDTH, HEIGHT
    pair = size.split("x") if isinstance(size, str) else list(size)
    require(len(pair) == 2 and all(str(v).isdigit() for v in pair), "display_size")
    width, height = int(pair[0]), int(pair[1])
    require(320 <= width <= 16384 and 200 <= height <= 16384, "display_size")
    WIDTH, HEIGHT = width, height


def ppm_pixels(data):
    """The RGB bytes of a binary PPM of the desktop's size, or None for any other picture."""
    parts = data.split(b"\n", 3)
    if len(parts) < 4 or parts[0] != b"P6" or parts[2] != b"255":
        return None
    if parts[1].split() != [str(WIDTH).encode(), str(HEIGHT).encode()]:
        return None
    return parts[3] if len(parts[3]) == WIDTH * HEIGHT * 3 else None


def dialog_visible(pixels, reference):
    """Match the rendered dialog interior anywhere on the unscaled QEMU desktop."""
    require(isinstance(reference, dict), "missing_windows_dialog_frame_reference")
    width, height, x, y = (reference.get(k) for k in ("width", "height", "anchor_x", "anchor_y"))
    require(all(type(n) is int for n in (width, height, x, y)) and
            16 <= width <= WIDTH and 0 < height <= HEIGHT and 0 <= x <= width-16 and 0 <= y < height and
            re.fullmatch("[0-9a-f]{96}", str(reference.get("anchor"))) and
            re.fullmatch("[0-9a-f]{64}", str(reference.get("sha256"))), "invalid_windows_dialog_reference")
    if pixels is None:
        return False
    anchor = bytes.fromhex(reference["anchor"])
    require(len(set(anchor[i:i+3] for i in range(0, len(anchor), 3))) > 1, "flat_windows_dialog_anchor")
    at = pixels.find(anchor)
    while at >= 0:
        left = at // 3 % WIDTH - x
        top = at // (3 * WIDTH) - y
        if at % 3 == 0 and 0 <= left <= WIDTH-width and 0 <= top <= HEIGHT-height:
            digest = hashlib.sha256()
            for row in range(top, top + height):
                start = (row * WIDTH + left) * 3
                digest.update(pixels[start:start + width * 3])
            if digest.hexdigest() == reference["sha256"]:
                return True
        at = pixels.find(anchor, at + 1)
    return False


class WindowsRunEvents:
    """Use records emitted after this recording starts solely to schedule its UI input."""
    def __init__(self, path):
        self.path=path
        self.offset=path.stat().st_size if path.exists() else 0
        self.partial=b""
        self.events=[]

    def take(self, expected):
        if not self.path.exists():return None
        with self.path.open("rb") as src:
            src.seek(self.offset)
            chunk=src.read(1024*1024)
            self.offset=src.tell()
        lines=(self.partial+chunk).split(b"\n")
        self.partial=lines.pop()[-8192:]
        for line in lines:
            prefix, marker, fields = line.partition(b'{"schema":"kagiroi.windows.execution.v1"')
            if not marker or b'text=' in prefix: continue
            try: row=json.loads(marker + fields)
            except (ValueError,UnicodeError):continue
            if (row.get("role")=="diagnostic_fallback" and row.get("acceptance_eligible") is False
                    and row.get("release_proof") is False
                    and row.get("status") in ("dialog_wait","window_message_wait","document_saved","exited","fault")):
                self.events.append(row)
        for index,row in enumerate(self.events):
            if row.get("image_sha256")==expected["image_sha256"] and row["status"]=="fault":
                raise RecordError("Windows application stopped: "+str(row.get("message",row.get("code"))))
            if all(row.get(k)==v for k,v in expected.items()):
                del self.events[:index+1]
                return row
        return None


def _apfs_calls(directory):
    """Only a local APFS recording can share blocks. Never fall back to hard links."""
    if sys.platform != "darwin":
        return None
    import ctypes
    libc = ctypes.CDLL(None)
    # Darwin's statfs64 has f_fstypename[16] at offset 72 (sys/mount.h).
    info = ctypes.create_string_buffer(4096)
    statfs = getattr(libc, "fstatfs$INODE64", libc.fstatfs)
    statfs.argtypes = [ctypes.c_int, ctypes.c_void_p]
    if statfs(directory, info) or info.raw[72:77] != b"apfs\0":
        return None
    clone, exchange = libc.fclonefileat, libc.renameatx_np
    clone.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
    exchange.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
    return clone, exchange


def _copy_changes(copy, original, size):
    """Bound memory even for a large display. A short read/write abandons the clone."""
    for start in range(0, size, 1024 * 1024):
        length = min(1024 * 1024, size - start)
        want = os.pread(original, length, start)
        have = os.pread(copy, length, start)
        if len(want) != length or len(have) != length:
            raise OSError("short frame read")
        if want != have:
            for offset in range(0, length, 4096):
                block = want[offset:offset + 4096]
                if block != have[offset:offset + 4096]:
                    if os.pwrite(copy, block, start + offset) != len(block):
                        raise OSError("short frame write")
    # Verify the finished inode. This also catches a write that corrupted a
    # different block or an already visited part of a multi-megabyte dump.
    for start in range(0, size, 1024 * 1024):
        length = min(1024 * 1024, size - start)
        want = os.pread(original, length, start)
        if len(want) != length or os.pread(copy, length, start) != want:
            raise OSError("changed frame bytes")


def _frame_metadata(s):
    return (s.st_mode, s.st_uid, s.st_gid, s.st_nlink, s.st_size)


def _unchanged(actual, expected, *, exchanged=False):
    # Exchange changes ctime. Reading a dump for analysis can change atime.
    return (os.path.samestat(actual, expected) and _frame_metadata(actual) == _frame_metadata(expected)
            and actual.st_mtime_ns == expected.st_mtime_ns
            and (exchanged or actual.st_ctime_ns == expected.st_ctime_ns))


def _frame_pair(directory, calls, previous, current, first, second):
    clone, exchange = calls
    temporary = b".frame-" + os.urandom(16).hex().encode()

    def inspect(name):
        return os.stat(name, dir_fd=directory, follow_symlinks=False)

    @contextlib.contextmanager
    def checked(name, expected, *, write=False):
        flags = os.O_NONBLOCK | os.O_NOFOLLOW | (os.O_RDWR if write else os.O_RDONLY)
        fd = os.open(name, flags, dir_fd=directory)
        try:
            if not _unchanged(os.fstat(fd), expected):
                raise OSError("frame changed")
            yield fd
        finally:
            os.close(fd)

    def swap():
        # RENAME_SWAP keeps the displaced inode until we know it was our dump.
        if exchange(directory, temporary, directory, current, 0x2 | 0x10):  # SWAP | NOFOLLOW_ANY
            raise OSError("frame exchange failed")

    with checked(previous, first) as source, checked(current, second) as original:
        if clone(source, directory, temporary, 0x1 | 0x2):  # CLONE_NOFOLLOW | CLONE_NOOWNERCOPY
            raise OSError("frame clone unavailable")
        fresh = inspect(temporary)
        if (fresh.st_ino in (first.st_ino, second.st_ino)
                or not stat.S_ISREG(fresh.st_mode) or fresh.st_nlink != 1):
            raise OSError("unexpected clone identity")
        try:
            if _frame_metadata(fresh) != _frame_metadata(second):
                raise OSError("unexpected clone metadata")
            with checked(temporary, fresh, write=True) as fd:
                _copy_changes(fd, original, second.st_size)
                os.utime(fd, ns=(second.st_atime_ns, second.st_mtime_ns))
                os.fsync(fd)
                ready = os.fstat(fd)
                if (_frame_metadata(ready) != _frame_metadata(second)
                        or ready.st_mtime_ns != second.st_mtime_ns
                        or not _unchanged(inspect(temporary), ready)
                        or not _unchanged(inspect(previous), first)
                        or not _unchanged(inspect(current), second)):
                    raise OSError("recording changed")
                swap()
                try:
                    installed = inspect(current)
                    if (not _unchanged(installed, ready, exchanged=True)
                            or not _unchanged(inspect(temporary), second, exchanged=True)):
                        raise OSError("frame replaced during exchange")
                    os.unlink(temporary, dir_fd=directory)
                    return installed
                except OSError:
                    if os.path.samestat(inspect(current), ready):
                        swap()
                    raise
        finally:
            # A name we did not create (including a displaced original) is never removed.
            with contextlib.suppress(FileNotFoundError):
                remaining = inspect(temporary)
                if os.path.samestat(remaining, fresh) and remaining.st_nlink == 1:
                    os.unlink(temporary, dir_fd=directory)


def _share_retained_frames(frames, captured):
    """Use only in-memory identities from this record call, never an index or a directory scan."""
    if len(captured) < 3 or any(entry is None for entry in captured):
        return
    try:
        directory = os.open(frames, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            if not os.path.samestat(os.fstat(directory), captured[0]):
                return
            calls = _apfs_calls(directory)
            if not calls:
                return
            previous = None
            for ordinal, current in enumerate(captured[1:], 1):
                if not stat.S_ISREG(current.st_mode) or current.st_nlink != 1 or current.st_uid != os.geteuid():
                    return
                name = b"%06d.ppm" % ordinal
                if previous and previous.st_size == current.st_size and current.st_size > 0:
                    current = _frame_pair(directory, calls, prior_name, name, previous, current)
                prior_name, previous = name, current
        finally:
            os.close(directory)
    except (AttributeError, NotImplementedError, OSError):
        # Storage sharing is optional. The untouched dumps are already the measured result.
        return


def _finish_dumps(frames, captured, keep, video):
    if video and not keep:
        shutil.rmtree(frames)
    elif captured:
        _share_retained_frames(frames, captured)


def _remember_dump(captured, path):
    # The first identity belongs to the fresh directory. Entry n is dump n.
    if captured is not None:
        try:
            captured.append(path.lstat())
        except OSError:
            captured.append(None)


def _feedback(messages):
    """Only bounded status records, never commands or a QMP handle."""
    replies = 0
    for step, text in enumerate(messages):
        require(step < 1800, "offline_feedback_timeout")
        if text is None:
            yield "wait", 1000
            continue
        replies += 1
        require(replies <= 2 and type(text) is str
                and re.fullmatch(r"(?:[pn][0-9a-f]{64}|f[0-9a-f]{64}[a-z][a-z_0-9]{0,63})", text),
                "invalid_offline_feedback")
        for batch in text_events(text):
            yield "input", batch
        yield "wait", 250
        yield "input", [key("ret", True), key("ret", False)]


def record(qmp, actions, out, fps=30, clock=time.monotonic, sleep=time.sleep, *, captured=None,
           offline_feedback=None):
    """Play the actions and dump the screen while they wait. Returns the frame rows."""
    require(not any(k=="sync" for k,_ in actions),"sync_requires_input_only")
    frames = out / "frames"
    frames.mkdir(mode=0o700)
    _remember_dump(captured, frames)
    rows, start, slot = [], clock(), 1 / fps
    frame_number = 0
    windows=WindowsRunEvents(ROOT/"serial.log") if any(k=="windows-wait" for k,_ in actions) else None
    stream = actions if offline_feedback is None else itertools.chain(actions, _feedback(offline_feedback))
    for kind, value in stream:
        if kind == "input":
            qmp.send(value)
            continue
        single = kind == "frame"
        if single:
            require(value / 1000 >= slot, "script_frame_faster_than_recording_limit")
            sleep(value / 1000)
        timed=kind=="windows-wait"
        end = clock() + (value[0] if timed else value) / 1000
        observed = None
        while single or clock() < end:
            if timed and observed is None:
                observed = windows.take(value[1])
            require(len(rows) < MAX_FRAMES, "recording_too_long")
            began = clock()
            name = "%06d.ppm" % (len(rows) + 1)
            path = frames / name
            if captured is not None:
                require(not os.path.lexists(path), "recording_frame_name_occupied")
            qmp.command("screendump", filename=str(path), device="video0", head=0)
            dumped = clock()
            rows.append({"ordinal": len(rows) + 1, "elapsed_ms": round((dumped - start) * 1000),
                         "dump_us": round((dumped - began) * 1_000_000),
                         "file": "frames/" + name})
            _remember_dump(captured, path)
            if single:
                # Keep the measured wall clock in the recording. A film
                # editor can take the numbered frames on a separate clock.
                frame_number += 1
                rows[-1]["script_frame"] = frame_number
                break
            if observed is not None:
                if observed["status"] != "dialog_wait" or dialog_visible(ppm_pixels(path.read_bytes()), observed.get("dialog_frame")):
                    with (out/"windows-events.jsonl").open("a") as stream:
                        stream.write(json.dumps({**observed, "recorded_frame": rows[-1]["file"]}, ensure_ascii=False)+"\n")
                    break
            # A synchronous 4K readback can hold the display loop longer
            # than a whole slot. Leave the guest a matching slice to draw
            # before asking for another image. Bound the delay on a stall.
            next_dump = max(began + slot, dumped + min(dumped - began, 0.100))
            rest = next_dump - clock()
            if rest > 0:
                sleep(rest)
        else:
            if timed:raise RecordError("Windows application did not reach "+str(value[1]))
    return rows


def signature(pixels):
    """One number per tile, from every fourth row of it."""
    across, stride, marks = WIDTH // TILE, WIDTH * 3, []
    for top in range(0, HEIGHT, TILE):
        rows = [pixels[(top + r) * stride:(top + r + 1) * stride] for r in range(0, TILE, SAMPLE_ROWS)]
        for column in range(across):
            left = column * TILE * 3
            marks.append(zlib.crc32(b"".join(row[left:left + TILE * 3] for row in rows)))
    return marks


def blinks(signatures, times):
    """Episodes where tiles changed and were back within BLINK_WITHIN dumps.
    A caret or a slow toggle is not one: it stays changed for longer."""
    hits = []
    for i in range(1, len(signatures)):
        before, now = signatures[i - 1], signatures[i]
        changed = [t for t in range(len(now)) if now[t] != before[t]]
        if len(changed) < BLINK_TILES:
            continue
        for later in signatures[i + 1:i + 1 + BLINK_WITHIN]:
            back = [t for t in changed if later[t] == before[t]]
            if len(back) >= max(BLINK_TILES, len(changed) * 4 // 5):
                hits.append((i, back))
                break
    episodes = []
    for i, tiles in hits:
        if episodes and i - episodes[-1]["last"] <= BLINK_GAP:
            episodes[-1]["last"] = i
            episodes[-1]["tiles"] |= set(tiles)
        else:
            episodes.append({"first": i, "last": i, "tiles": set(tiles)})
    across = WIDTH // TILE
    report = []
    for episode in episodes:
        xs = [t % across for t in episode["tiles"]]
        ys = [t // across for t in episode["tiles"]]
        report.append({"at_ms": times[episode["first"]], "first_frame": episode["first"] + 1,
                       "last_frame": episode["last"] + 1, "tiles": len(episode["tiles"]),
                       "area": [min(xs) * TILE, min(ys) * TILE,
                                (max(xs) + 1) * TILE, (max(ys) + 1) * TILE]})
    return report


def after_boot(found, first_ms):
    """The blinks that start once the desktop has assembled itself."""
    return [b for b in found if b["at_ms"] >= first_ms + BOOT_SETTLE_MS]


def analyze(out, video=True):
    index = json.loads((out / "index.json").read_text())
    use_size(index.get("size", PROFILE_DISPLAY))
    rows = index["frames"]
    require(isinstance(rows, list) and len(rows) >= 2, "recording_has_no_frames")
    signatures, times, usable, skipped = [], [], [], 0
    for row in rows:
        pixels = ppm_pixels((out / row["file"]).read_bytes())
        if pixels is None:
            skipped += 1
            continue
        usable.append(row)
        signatures.append(signature(pixels))
        times.append(row["elapsed_ms"])
    require(len(signatures) >= 2, "recording_has_no_desktop_frames")
    gaps = sorted(b - a for a, b in zip(times, times[1:]))
    still = sum(1 for a, b in zip(signatures, signatures[1:]) if a == b)
    report = {"schema": "kagiroi.dawn_recording_report.v1", "role": "development_diagnostic",
              "acceptance_eligible": False, "release_proof": False,
              "frames": len(signatures), "frames_not_the_desktop": skipped,
              "span_ms": times[-1] - times[0], "gap_ms_median": gaps[len(gaps) // 2],
              "gap_ms_p95": gaps[len(gaps) * 95 // 100], "gap_ms_max": gaps[-1],
              "unchanged_dumps": still, "boot_settle_ms": BOOT_SETTLE_MS,
              "blinks": after_boot(blinks(signatures, times), times[0])}
    if "fps_limit" in index:
        report["fps_limit"] = index["fps_limit"]
        if report["span_ms"] > 0:
            report["dumps_per_second"] = round(1000 * len(gaps) / report["span_ms"], 2)
    if video and shutil.which("ffmpeg"):
        listing = out / "video.txt"
        # The image demuxer otherwise rounds timestamps to 40 ms. Keep the
        # acquisition clock until the final 60 Hz conversion. The sentinel
        # closes the final 1.5 s hold; it must not extend it a second time.
        lines = []
        tail_ms = 1500
        timeline_ms = 0
        for row, following in zip(usable, usable[1:] + [None]):
            hold_ms = tail_ms if following is None else min(max(following["elapsed_ms"] - row["elapsed_ms"], 1), 2000)
            timeline_ms += hold_ms
            lines += ["file '%s'" % (out / row["file"]), "option framerate 1000", "duration %.3f" % (hold_ms / 1000)]
        lines += ["file '%s'" % (out / usable[-1]["file"]), "option framerate 1000"]
        listing.write_text("\n".join(lines) + "\n")
        frames = (timeline_ms * 60 + 500) // 1000
        done = subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0",
                               "-i", str(listing), "-vf", "fps=60,format=yuv420p", "-frames:v", str(frames),
                               "-c:v", "libx264",
                               "-crf", "17", "-movflags", "+faststart", str(out / "video.mp4")])
        listing.unlink()
        report["video"] = "video.mp4" if done.returncode == 0 else None
        if report["video"]:
            report["video_timeline"] = {"fps": 60, "frames": frames, "tail_ms": tail_ms, "timeline_ms": timeline_ms}
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    return report


def summary(report):
    lines = ["%d dumps over %.1f s (every %d ms, p95 %d ms); %d unchanged" % (
        report["frames"], report["span_ms"] / 1000, report["gap_ms_median"],
        report["gap_ms_p95"], report["unchanged_dumps"])]
    lines.append("blinks: %d (not counted: the first %.1f s, while the desktop assembles)" % (
        len(report["blinks"]), report.get("boot_settle_ms", 0) / 1000))
    lines += ["  at %.2f s, frames %d-%d, %d tiles in %s" % (
        b["at_ms"] / 1000, b["first_frame"], b["last_frame"], b["tiles"], b["area"])
        for b in report["blinks"]]
    return "\n".join(lines)


def fresh_out(raw):
    out = Path(os.path.abspath(raw))
    require(ROOT / "out/review" in out.parents and not out.exists(), "out_must_be_new_under_out_review")
    out.mkdir(parents=True)
    return out


def _guest_serial(out, *, started_us=None, logs=None):
    """Locate the one reader and its PID/time-bound FIFO dump, never serial.log."""
    text = (out / "run.log").read_text(errors="replace")
    launches = re.findall(r"serial-fifo: reader start \(([^\r\n]*?/serial-run-(\d+)-(\d+)\.out)\)", text)
    require(len(launches) == 1, "ambiguous serial diagnostic stream")
    pipe, pid, stamp = launches[0]
    stamp = int(stamp)
    if started_us is not None:
        # Only the launcher's own complete line in this fresh run can stop a probe.
        marker = "serial-fifo: reader start (" + pipe + ")"
        require(re.search(r"^(?:ℹ️ )?" + re.escape(marker) + r"\n", text, re.MULTILINE)
                and Path(pipe).parent == ROOT / "out/run"
                and int(pid) > 0 and stamp >= started_us, "unknown serial reader")
    candidates = []
    for path in (logs or ROOT / "out/logs").glob("serial.fifo-" + pid + "-*.log"):
        match = re.fullmatch(r"serial\.fifo-" + pid + r"-([0-9]+)\.log", path.name)
        if match and abs(int(match[1]) - stamp) < 10_000_000:
            candidates.append((path, int(match[1])))
    require(len(candidates) == 1, "current diagnostic stream not found")
    path, created_us = candidates[0]
    if started_us is not None:
        require(stamp <= created_us <= time.time_ns() // 1000, "stale serial stream")
    return path


class BootstrapStop:
    """An exact negative diagnostic can end a wait. It can never make one pass."""
    STOP = (b"[ORCH][BOOT] native bootstrap stopped reason=StorageEndpointUnavailable "
            b"role=diagnostic_fallback acceptance_eligible=0 release_proof=0")

    def __init__(self, out, logs=None):
        self.out = out
        self.logs = logs or ROOT / "out/logs"
        self.bound = None
        self.offset = 0
        self.pending = b""
        # xtask opens its dump in append mode. Never consume a previous
        # recording, even if a clock adjustment and PID reuse collide.
        try:
            self.previous = {p.name for p in self.logs.glob("serial.fifo-*.log")}
        except OSError:
            self.previous = None
        self.started_us = time.time_ns() // 1000

    def _stopped(self):
        path = _guest_serial(self.out, started_us=self.started_us, logs=self.logs)
        if self.previous is None or path.name in self.previous:
            return False
        if path.resolve() != path or not stat.S_ISREG(path.lstat().st_mode):
            return False
        flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
        with os.fdopen(os.open(path, flags), "rb") as stream:
            info = os.fstat(stream.fileno())
            identity = path, info.st_dev, info.st_ino
            if (not stat.S_ISREG(info.st_mode) or info.st_nlink != 1
                    or info.st_size < self.offset or not os.path.samestat(info, path.lstat())):
                return False
            if self.bound is None:
                self.bound = identity
            if self.bound != identity:
                return False
            stream.seek(self.offset)
            data = stream.read(256 * 1024)
            self.offset = stream.tell()
        lines = (self.pending + data).split(b"\n")
        tail = lines.pop()
        # Never treat the suffix of a long unterminated line as a fresh line.
        self.pending = tail if len(tail) <= len(self.STOP) + 1 else b"\0"
        return any(line == self.STOP or line == self.STOP + b"\r" for line in lines)

    def check(self):
        try:
            stopped = self._stopped()
        except (OSError, ValueError, RecordError, RuntimeError):
            # Missing, ambiguous or racing diagnostics leave the normal deadline intact.
            return
        if stopped:
            raise RecordError(self.STOP.decode("ascii") + " in " + str(self.bound[0]))


class GuestSync:
    """Diagnostic flow control; final verdicts come from signed bytes and StorageOS."""
    def __init__(self, out, logs=None):
        self.path = _guest_serial(out, logs=logs)
        self.offset=0
        self.buffer=b""
        self.finished=None

    def wait(self, qmp, phase, name):
        target=f"[DAWN_TRIAL_SYNC] {phase} {name}".encode()
        deadline=time.monotonic() + (100 if phase=="finished" else 75)
        retry=time.monotonic()+12
        while time.monotonic()<deadline:
            with self.path.open("rb") as f:
                f.seek(self.offset)
                part=f.read(256*1024)
                self.offset=f.tell()
            self.buffer=(self.buffer+part)[-512*1024:]
            if phase=="added" and f"[DAWN_TRIAL_SYNC] add-failed {name}".encode() in self.buffer:
                raise RecordError("selected add process was refused or failed")
            pos=self.buffer.find(target)
            if pos>=0:
                if phase=="finished":
                    suffix=self.buffer[pos+len(target):]
                    match=re.match(rb" chunks=(\d{1,2})[\r\n]",suffix)
                    if match:
                        count=int(match[1])
                        require(count<=11,"invalid guest frame count")
                        self.finished=(name[-12:],count)
                    else:
                        time.sleep(0.05)
                        continue
                self.buffer=self.buffer[pos+len(target):]
                return
            if phase in ("bound","probe") and time.monotonic()>=retry:
                # These two operations are idempotent. Never resend a save on
                # an unknown outcome, or send extra input during a timed window.
                verb="self-improve" if phase=="bound" else "probe"
                for batch in text_events("\nshell tune "+verb+" "+name+"\n"):
                    qmp.send(batch)
                    time.sleep(0.04)
                retry=time.monotonic()+15
            time.sleep(0.1)
        raise RecordError("guest acknowledgement missing: "+phase+" "+name)


def reject_renderer_failures(log):
    """Reject explicit host rejections even when QMP quit and guest flushes succeeded.

    This is only a negative diagnostic. An empty log proves nothing about
    presentation. Never look for success in the guest's serial transcript.
    """
    for number, line in enumerate(log, 1):
        if line.rstrip().endswith(b"Error assigning TGSI") or re.search(
                rb'vrend_[a-z_]+: context error reported [0-9]+ "kagiroi-compose" ', line):
            raise RecordError(f"dawn_renderer_rejected: see run.log:{number}")


def measurement_pixels(qmp, out):
    """One frame of this disposable guest. Only RGB bytes leave the recorder."""
    name = out / "observation.ppm"
    require(not name.exists() and not name.is_symlink(), "observation_frame_exists")
    try:
        qmp.command("screendump", filename=str(name), device="video0", head=0)
        require(not name.is_symlink() and name.is_file()
                and name.stat().st_size <= WIDTH * HEIGHT * 3 + 64, "invalid_observation_frame")
        data = ppm_pixels(name.read_bytes())
        require(data is not None, "invalid_observation_frame")
        return data
    finally:
        name.unlink(missing_ok=True)


def wait_for_measurement(flight, ready, deadline, *, sample=None):
    """Wait for a read-only diagnostic observer after the last input.

    The caller gets no QMP handle or channel for additional input. The
    original broker deadline still bounds all work including shutdown.
    """
    last = None
    while True:
        require(flight.poll() is None, "guest_ended_during_measurement")
        require(time.monotonic() < deadline, "guest_measurement_timed_out")
        done = ready()
        if sample is not None and (done or last is None or time.monotonic() - last >= 1):
            require(time.monotonic() < deadline, "guest_measurement_timed_out")
            sample(done)
            last = time.monotonic()
        if done:
            require(time.monotonic() < deadline, "guest_measurement_timed_out")
            return
        time.sleep(0.5)


def trial_build_environment(env, out, scratch):
    """Keep a candidate's firmware separate, using this checkout's broker and Cargo target."""
    work = out.parent
    root = work.parent if work.name == "baseline" else work.parent.parent
    allowed = (work.name == "baseline" or
               (work.parent.name in ("step-0", "step-1", "step-2") and
                work.name in ("measure", "propose", "certify", "rebuild")))
    require(allowed and out.name == "boot" and ROOT / "out/review" in root.parents
            and out.resolve() == out and scratch == root / "scratch"
            and scratch.resolve() == scratch and scratch.is_dir()
            and (scratch / "images").resolve() == scratch / "images",
            "invalid_private_build_path")
    for item in (root, scratch):
        info = item.stat()
        require(info.st_uid == os.getuid() and stat.S_IMODE(info.st_mode) == 0o700,
                "private_build_must_be_owner_only")
    require(not {"KAGIROI_OUT_DIR", "CARGO_TARGET_DIR"}.intersection(env)
            and (ROOT / "out/cargo").resolve() == ROOT / "out/cargo",
            "unexpected_build_environment")
    env["KAGIROI_OUT_DIR"] = str(scratch)
    env["CARGO_TARGET_DIR"] = str(ROOT / "out/cargo")


def run_record(arguments, *, measurement_ready=None, measurement_frame=None, rebuild_logs=False,
               build_scratch=None, offline_feedback=None):
    if offline_feedback is not None:
        require(arguments.headless and arguments.renderer == "cpu" and arguments.desktop_disk
                and not (arguments.with_net or arguments.workbench or arguments.input_only
                         or arguments.windows_guest or arguments.codex_workspace_package
                         or arguments.no_build or arguments.release or arguments.release_display_carrier
                         or arguments.x64_guest or arguments.cpp_guest or arguments.qualified_cpu_provider),
                "feedback_requires_offline_desktop")
    # Input-only trials reuse prebuilt benchmark images at the fixed profile
    # size. Screen recordings use the interactive desktop's UHD default.
    default = PROFILE_DISPLAY if arguments.input_only else RECORD_DISPLAY
    use_size(arguments.res if arguments.res is not None else default)
    actions = compile_script(json.loads(Path(arguments.script).read_text()))
    for kind, value in actions:
        if kind == "frame":
            require(not arguments.input_only, "script_frame_requires_recording")
            require(value * arguments.fps >= 1000, "script_frame_faster_than_recording_limit")
    require(not any(k=="windows-wait" for k,_ in actions) or arguments.windows_guest and not arguments.input_only,
            "windows_wait_requires_windows_guest_recording")
    require(arguments.renderer != "gpu" or not arguments.headless, "gpu_needs_a_window")
    package = getattr(arguments, "codex_workspace_package", None)
    cpp = getattr(arguments, "cpp_guest", False)
    x64 = getattr(arguments, "x64_guest", None)
    if x64 is not None:
        require(re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", x64), "invalid_x64_guest_label")
    if rebuild_logs:
        require(rebuild_logs is True and arguments.input_only and arguments.headless
                and arguments.renderer == "cpu" and arguments.desktop_disk and not arguments.no_build
                and measurement_ready is None and measurement_frame is None
                and not (package or arguments.windows_guest or arguments.with_net or arguments.workbench
                         or arguments.release or arguments.release_display_carrier or cpp or x64),
                "rebuild_logs_require_offline_build")
    if measurement_frame is not None:
        require(callable(measurement_frame) and measurement_ready is not None,
                "frame_requires_offline_measurement")
    if measurement_ready is not None:
        require(callable(measurement_ready) and arguments.input_only and arguments.headless
                and arguments.renderer == "cpu" and arguments.desktop_disk and arguments.no_build
                and not (package or arguments.windows_guest or arguments.with_net or arguments.workbench
                         or arguments.release or arguments.release_display_carrier or cpp or x64),
                "measurement_requires_prebuilt_offline_guest_disk")
    if cpp or x64 is not None:
        require(not (package or arguments.windows_guest or arguments.with_net or arguments.no_build
                     or arguments.release or arguments.release_display_carrier or arguments.workbench),
                "cpp_requires_offline_dev_desktop" if cpp else "x64_requires_offline_dev_desktop")
    if package is not None:
        require(arguments.input_only and arguments.headless and not arguments.with_net
                and not arguments.windows_guest and not arguments.workbench
                and not arguments.release and not arguments.release_display_carrier,
                "codex_workspace_requires_offline_dev_measurement")
        require(package.is_file(), "missing_codex_workspace_package")
    environment = dict(os.environ)
    if build_scratch is not None:
        require((rebuild_logs or measurement_ready is not None) and measurement_frame is None,
                "private_build_requires_offline_measurement")
        trial_build_environment(environment, Path(os.path.abspath(arguments.out)), build_scratch)
    out = fresh_out(arguments.out)
    # QMP can type into the guest and stop it: only this user reaches the directory. The path stays
    # short, as a Unix socket's has to.
    private = Path(tempfile.mkdtemp(prefix="dawn-", dir=os.environ.get("TMPDIR") or "/tmp"))
    endpoint = private / "qmp.sock"
    logs = None
    if measurement_ready is not None or rebuild_logs:
        # A diagnostic must retain its own QEMU outcome even after the
        # broker releases the guest slot and another run starts.
        logs = out / "logs"
        logs.mkdir(mode=0o700)
        environment["KAGIROI_LOG_DIR"] = str(logs)
    if arguments.release_display_carrier:
        require(not arguments.release, "select release service or full release runtime")
        features=environment.get("ORCHESTRATOROS_FEATURES","").split(",")
        features.extend(["embed-display-kex","measure-release-display"])
        environment["ORCHESTRATOROS_FEATURES"]=",".join(dict.fromkeys(f for f in features if f))
    if sys.platform == "darwin":
        environment.setdefault("KAGIROI_QEMU_ACCEL", "hvf")
    if arguments.renderer != "cpu" or arguments.qualified_cpu_provider:
        subprocess.run([sys.executable, "scripts/kagiroi_dawn_provider.py"], cwd=ROOT,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    command = [BROKER, "--scope", "dawn-record", "--execution-class", "authority-free-local-diagnostic",
               "--timeout-secs", str(arguments.timeout_secs), "--", "cargo", "run", "--package", "xtask",
               "--", "--arch", "aarch64", "run", *(["--windows-guest"] if arguments.windows_guest else []),
               *(["--cpp-guest"] if cpp else []), *(["--x64-guest", x64] if x64 is not None else []),
               "--desktop", "--desktop-renderer", arguments.renderer,
               "--qemu-extra=-qmp", "--qemu-extra=unix:%s,server=on,wait=off" % endpoint]
    command.extend(["--res", "%dx%d" % (WIDTH, HEIGHT)])
    if arguments.scale is not None:
        command.extend(["--scale", arguments.scale])
    if package is not None:
        # Match the already provisioned workspace image. Do not start the CLI,
        # attach a network device or request an authentication handoff.
        command.extend(["--dawn-codex-workspace", "--codex-native-package", str(package.resolve())])
    wait_for_bootstrap = not arguments.workbench and (arguments.input_only or any(k == "windows-wait" for k, _ in actions))
    if wait_for_bootstrap:
        command.extend(["--autoscript","route 0\nstorage bootstrap","--autoscript-delay","12"])
    if arguments.qualified_cpu_provider:
        provider = ROOT / "out/toolchains/qemu-virgl-metal-native-v19/prefix/bin/qemu-system-aarch64"
        require(arguments.renderer=="cpu" and provider.is_file(),"qualified CPU provider unavailable")
        run_index = command.index("run",command.index("aarch64"))
        command[run_index:run_index] = ["--qemu-binary",str(provider)]
        command.extend(["--qemu-extra=-nic","--qemu-extra=none"])
    if arguments.no_build:
        command.append("--no-build")
    if arguments.release:
        command.append("--release")
    if arguments.headless:
        command.append("--headless")
    if arguments.with_net:
        command.append("--with-net")
    if arguments.desktop_disk:
        command += ["--desktop-disk", str(arguments.desktop_disk)]
    if arguments.workbench:
        command += ["--workbench", arguments.workbench]
        if arguments.session_ends_unix_ms:
            command += ["--session-ends-unix-ms", str(arguments.session_ends_unix_ms)]
    slot_wait=0
    if arguments.shared_guest_slot:
        config=ROOT/".git/kagiroi/host-admission.json"
        if config.is_file() and json.loads(config.read_bytes()).get("mode")=="shared":
            slot_wait=900
            command=[sys.executable,"-I","-S",ROOT/"scripts/kagiroi_guest_slot.py","--wait-secs",str(slot_wait),"--",*command[1:]]
    with (out / "run.log").open("w+b") as log:
        bootstrap = BootstrapStop(out, logs)
        flight = subprocess.Popen(command, cwd=ROOT, env=environment, stdout=log, stderr=subprocess.STDOUT)
        qmp = None
        try:
            deadline = time.monotonic() + arguments.timeout_secs + slot_wait
            while not endpoint.exists():
                require(flight.poll() is None, "run_ended_before_the_guest_started: see run.log")
                require(time.monotonic() < deadline, "guest_did_not_start_in_time")
                time.sleep(0.5)
            qmp = Qmp(endpoint)
            probe = out / "probe.ppm"
            while True:
                # Until DisplayOS owns the screen the console shows a text notice of another size.
                qmp.command("screendump", filename=str(probe), device="video0", head=0)
                bootstrap.check()
                if ppm_pixels(probe.read_bytes()) is not None:
                    break
                require(flight.poll() is None and time.monotonic() < deadline, "desktop_did_not_appear")
                time.sleep(0.5)
            probe.unlink()
            if wait_for_bootstrap:
                # The default desktop boots using the same shell. Do not type
                # while route/storage commands still own its input stream.
                boot_log=out/"run.log"
                while True:
                    bootstrap.check()
                    log_text=boot_log.read_text(errors="replace")
                    if any("cmd-ack: ack pattern検出" in line and ("storage" in line or "[FS]" in line)
                           for line in log_text.splitlines()):
                        break
                    require(flight.poll() is None and time.monotonic()<deadline,"desktop_bootstrap_failed")
                    time.sleep(0.2)
            if arguments.input_only:
                import platform
                import shlex
                # A live QMP response plus a single explicit accelerator in the actual
                # launch argv excludes silently measuring the software emulator.
                live = qmp.command("query-status")
                cpus = qmp.command("query-cpus-fast")
                version = qmp.command("query-version")
                launches = [line.removeprefix("QEMU command: ") for line in (out/"run.log").read_text(errors="replace").splitlines()
                            if line.startswith("QEMU command: ")]
                require(len(launches)==1 and live["running"], "live_machine_unconfirmed")
                argv = shlex.split(launches[0])
                requested_accel=environment.get("KAGIROI_QEMU_ACCEL","hvf")
                require(requested_accel in ("hvf","tcg") and argv.count("-accel")==1 and argv[argv.index("-accel")+1]==requested_accel
                        and len(cpus)==int(argv[argv.index("-smp")+1]), "machine_conditions_changed")
                features = None
                if any(c["name"]=="query-cpu-model-expansion" for c in qmp.command("query-commands")):
                    try:
                        features=qmp.command("query-cpu-model-expansion",type="full",model={"name":argv[argv.index("-cpu")+1]})["model"]
                    except RecordError:
                        pass
                machine = dict(guest_cpu_model=features,arch=platform.machine(),macos=platform.mac_ver()[0],qemu=version,accel=requested_accel,
                               vcpus=len(cpus), memory=argv[argv.index("-m")+1],cpu=argv[argv.index("-cpu")+1],
                               host_cpu=subprocess.check_output(["/usr/sbin/sysctl","-n","machdep.cpu.brand_string"],text=True).strip())
                executable=Path(shutil.which(argv[0]) or argv[0])
                machine["qemu_sha256"]=hashlib.sha256(executable.read_bytes()).hexdigest()
                machine["host_model"]=subprocess.check_output(["/usr/sbin/sysctl","-n","hw.model"],text=True).strip()
                (out/"machine.json").write_text(json.dumps(machine,indent=2)+"\n")
                sync=GuestSync(out, logs) if any(k=="sync" for k,_ in actions) else None
                (out/"input-started").touch(exist_ok=False)
                for kind,value in actions:
                    if kind=="input":
                        qmp.send(value)
                        if value and value[0]["type"]=="key":
                            time.sleep(0.025)
                    elif kind=="raw-chunk":
                        part,nonce=value
                        require(sync.finished and sync.finished[0]==nonce,"frame export outside current session")
                        if part<sync.finished[1]:
                            for batch in text_events(f"shell tune raw {part:02d}{nonce}\n"):
                                qmp.send(batch)
                                time.sleep(0.035)
                            sync.wait(qmp,"saved",f"raw{part:02d}{nonce}")
                    elif kind=="sync":
                        sync.wait(qmp,*value)
                    else:
                        time.sleep(value/1000)
                if measurement_ready is not None:
                    sample = None
                    if measurement_frame is not None:
                        def sample(done):
                            measurement_frame(done, measurement_pixels(qmp, out))
                    wait_for_measurement(flight, measurement_ready, deadline - 60, sample=sample)
                rows=[]
            else:
                captured = [] if sys.platform == "darwin" else None
                rows = record(qmp, actions, out, arguments.fps, captured=captured, offline_feedback=offline_feedback)
            (out / "index.json").write_text(json.dumps(
                {"schema": "kagiroi.dawn_recording.v1", "role": "development_diagnostic",
                 "acceptance_eligible": False, "release_proof": False,
                 "renderer_requested": arguments.renderer, "size": [WIDTH, HEIGHT],
                 "fps_limit": arguments.fps, "frames": rows}) + "\n")
        finally:
            if qmp is not None and flight.poll() is None:
                try:
                    qmp.command("quit")
                except (RecordError, OSError, ValueError):
                    pass
            try:
                flight.wait(timeout=60)
            except subprocess.TimeoutExpired:
                if measurement_ready is None and not rebuild_logs:
                    flight.terminate()
                    flight.wait()
                else:
                    # A shared-slot wrapper may still be waiting for the
                    # broker. Keep custody through its own finite timeout.
                    flight.wait(timeout=max(1, deadline + 60 - time.monotonic()))
            shutil.rmtree(private, ignore_errors=True)
        if measurement_ready is not None or rebuild_logs:
            require(flight.returncode == 0, "guest_measurement_flight_failed")
        # Keep the raw frames and the input index for investigation. Do
        # this before either the input-only exit or video conversion.
        log.seek(0)
        reject_renderer_failures(log)
    if arguments.input_only:
        return 0
    report = analyze(out, video=not arguments.no_video)
    _finish_dumps(out / "frames", captured, arguments.keep_frames, report.get("video"))
    print(summary(report))
    print("recording: %s" % out)
    return 0


def main(argv=None, *, measurement_ready=None, measurement_frame=None, rebuild_logs=False,
         build_scratch=None, offline_feedback=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="operation", required=True)
    make = commands.add_parser("record", help="boot the desktop, play a script, record the screen")
    make.add_argument("--script", required=True, help="Dawn script (JSON); every wait is recorded")
    make.add_argument("--out", required=True, help="new directory under out/review")
    make.add_argument("--renderer", choices=["auto", "gpu", "cpu"], default="auto")
    make.add_argument("--res", metavar="WIDTHxHEIGHT",
                      help=f"size of the display (default {RECORD_DISPLAY}, input-only trials 1280x720)")
    make.add_argument("--scale", help="UI scale of 1, 1.25, 1.5, 1.75, 2, 3 or 4 (default 2 at 4K, 1 otherwise). Coordinates stay in device pixels.")
    make.add_argument("--windows-guest", action="store_true", help="record the local Windows application development profile")
    make.add_argument("--with-net", action="store_true", help="attach the guest network for publisher downloads")
    make.add_argument("--x64-guest", metavar="LABEL", help="use the offline desktop with this x86-64 collection")
    make.add_argument("--cpp-guest", action="store_true", help="use the offline development desktop with GCC C++20")
    make.add_argument("--desktop-disk", type=Path, help="use this disk for the guest session")
    make.add_argument("--codex-workspace-package", type=Path,
                      help="use the existing offline Codex workspace rootfs for headless dev input measurements")
    make.add_argument("--no-build", action="store_true", help="boot the already built image")
    make.add_argument("--release-display-carrier",action="store_true",help="load the release DisplayOS KEX on the normal dev-fast runtime")
    make.add_argument("--qualified-cpu-provider",action="store_true",help="render using CPU on the source-locked Mac QEMU")
    make.add_argument("--shared-guest-slot",action="store_true",help="queue the broker in the ordinary shared Mac guest slot when configured")
    make.add_argument("--input-only", action="store_true", help="observe guest measurements without screen dumps during replay")
    make.add_argument("--release",action="store_true")
    make.add_argument("--headless", action="store_true", help="no window; the CPU draws")
    make.add_argument("--workbench", metavar="127.0.0.1:PORT",
                      help="show what this Mac's work server (or a fixture) says in the recorded desktop")
    make.add_argument("--session-ends-unix-ms", type=int, default=0, help="with --workbench: when the desktop ends")
    make.add_argument("--timeout-secs", type=int, default=2400)
    make.add_argument("--fps", type=int, default=30, choices=range(1, 61), metavar="1-60",
                      help="maximum capture rate (default 30). Slow dumps leave time for guest display updates")
    make.add_argument("--keep-frames", action="store_true", help="keep the raw dumps after the video is made")
    make.add_argument("--no-video", action="store_true")
    look = commands.add_parser("analyze", help="report on a recording that still has its frames")
    look.add_argument("out")
    look.add_argument("--no-video", action="store_true")
    arguments = parser.parse_args(argv)
    if arguments.operation == "record" and arguments.scale is not None:
        if arguments.no_build:
            make.error("--scale needs a fresh guest build and cannot be combined with --no-build")
        if not re.fullmatch(r"1(\.(0|00|25|5|50|75))?|[234](\.(0|00))?", arguments.scale):
            make.error("--scale takes 1, 1.25, 1.5, 1.75, 2, 3 or 4")
    previous = WIDTH, HEIGHT
    try:
        if arguments.operation == "record":
            return run_record(arguments, measurement_ready=measurement_ready, measurement_frame=measurement_frame,
                              rebuild_logs=rebuild_logs, build_scratch=build_scratch,
                              offline_feedback=offline_feedback)
        print(summary(analyze(Path(os.path.abspath(arguments.out)), video=not arguments.no_video)))
        return 0
    except (RecordError, OSError, ValueError, KeyError) as error:
        print("blocked: %s" % error, file=sys.stderr)
        return 1
    finally:
        use_size(previous)


if __name__ == "__main__":
    sys.exit(main())
