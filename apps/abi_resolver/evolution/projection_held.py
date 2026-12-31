"""Stimuli for the comparison and reference boots only."""

from evolution.projection_cases import CLEAR, COMMANDS, PROGRAM, READ, SET

# New byte alignments and offsets on either side of the 32-bit boundaries.
POINTS = ((2, 1), (127, 127), (96, 492), (512, 37), (4097, 4096),
          (3, 0x80000005), (41, 0x100000004))
PROGRAM_OFFSETS = (0, 131, 0x100000101)


def controls():
    """Independent observable consequences of the effects across an exec."""
    import ctypes as c
    import os
    import sys

    query = c.CDLL(None, use_errno=True).ioctl

    def request(fd, cmd):
        c.set_errno(0)
        rc = query(c.c_int(fd), c.c_ulong(cmd), c.c_void_p())
        return -c.get_errno() if rc == -1 else rc

    fd = os.open(PROGRAM, os.O_RDONLY)
    try:
        keep, close = 93, 94
        os.dup2(fd, keep, inheritable=False)
        os.dup2(fd, close, inheritable=True)
        try:
            result = {"missing": [request(-1, cmd) for cmd in COMMANDS],
                      "unknown": request(fd, 0x54fe), "bad_address": request(fd, READ),
                      "clear": request(keep, CLEAR), "set": request(close, SET)}
            child = os.posix_spawn(PROGRAM, [PROGRAM, "-ISB", sys.argv[0], "inspect"],
                                   {"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
            pid, status = os.waitpid(child, 0)
            if pid != child or not os.WIFEXITED(status):
                raise ValueError("could not check inherited descriptors")
            result["inherited"] = os.WEXITSTATUS(status)
        finally:
            os.close(keep)
            os.close(close)
    finally:
        os.close(fd)
    return result


def inherited():
    import os
    mask = 0
    for flag, fd in enumerate((93, 94)):
        try:
            info = os.fstat(fd)
        except OSError as error:
            if error.errno != 9:
                raise
        else:
            if info.st_size != os.stat(PROGRAM).st_size:
                raise ValueError("unexpected inherited file")
            mask |= 1 << flag
    return 16 + mask
