"""Stateless stimuli. Neither program identity nor pointer values enter the model."""

READ, CLEAR, SET = 0x541b, 0x5450, 0x5451
SENTINEL = 0x55cc1234
COMMANDS = (READ, CLEAR, SET)
PROGRAM = "/usr/bin/python3.11"


def inputs(calibration):
    if calibration:
        points = ((0, 0), (1, 0), (0, 1), (17, 5), (29, 36))
        program_offsets = (7,)
    else:
        from evolution.projection_held import POINTS, PROGRAM_OFFSETS

        points, program_offsets = POINTS, PROGRAM_OFFSETS
    for source in ("temporary", "memory", "program"):
        positions = ((None, y) for y in program_offsets) if source == "program" else points
        for size, pos in positions:
            for mark in (0, 1):
                for command in COMMANDS:
                    yield source, size, pos, mark, command


def schedule(rows, calibration):
    executable_size = None
    for row, (source, size, position, mark, cmd) in zip(rows, inputs(calibration), strict=True):
        if size is None:
            if executable_size is None:
                executable_size = row[2][0]
                if type(executable_size) is not int or executable_size <= 0:
                    raise ValueError("missing program extent")
            size = executable_size
        if row[:3] != [source, cmd, [size, position, mark, 1 - mark]]:
            raise ValueError("observation outside its schedule")


def measure(calibration):
    # Executed only in the two offline guests.
    import ctypes as c
    import os
    import struct

    fn = c.CDLL(None, use_errno=True).syscall
    fn.restype = c.c_long

    def call(nr, *args):
        c.set_errno(0)
        value = fn(c.c_long(nr), *[c.c_long(x) if type(x) is int else x for x in args])
        return -c.get_errno() if value == -1 else value

    def observe(source, fd, size, pos, initial, command):
        alias = os.dup(fd)
        try:
            if size is not None:
                if size and os.write(fd, b"A" * size) != size:
                    raise OSError("short input")
            os.lseek(fd, pos, 0)
            if call(25, fd, 2, initial) or call(25, alias, 2, 1 - initial):
                raise OSError("F_SETFD")

            def state():
                return [os.fstat(fd).st_size, os.lseek(alias, 0, 1),
                        call(25, fd, 1, 0), call(25, alias, 1, 0)]

            before = state()
            gap = 0 if calibration else 1 + ((pos + initial) % 3)
            packet = b"R" * gap + struct.pack("<3I", 17, SENTINEL, 51) + b"T"
            buffer = c.create_string_buffer(packet, len(packet))
            rc = call(29, fd, command, c.byref(buffer, 4 + gap))
            raw = buffer.raw
            if raw[:gap + 4] != packet[:gap + 4] or raw[gap + 8:] != packet[gap + 8:]:
                raise ValueError("overran the output word")
            return [source, command, before, rc, list(struct.unpack_from("<3I", raw, gap)), state()]
        finally:
            os.close(alias)

    rows = []
    for source, size, pos, initial, command in inputs(calibration):
        if source == "program":
            fd = os.open(PROGRAM, os.O_RDONLY)
        elif source == "memory":
            fd = call(279, c.c_char_p(b"projection"), 1)
            if fd < 0:
                raise OSError("memfd_create")
        else:
            fd = os.open("/tmp/projection.tmp", os.O_RDWR | os.O_CREAT | os.O_TRUNC, 0o600)
        try:
            rows.append(observe(source, fd, size, pos, initial, command))
        finally:
            os.close(fd)
    schedule(rows, calibration)
    return rows
