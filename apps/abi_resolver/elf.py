"""Read the dynamic imports of an AArch64 Linux ELF without executing it."""

import re
import struct


def soname(name):
    if not re.fullmatch(r"[A-Za-z0-9_+][A-Za-z0-9_.+-]{0,254}", name):
        raise ValueError("unsafe dynamic library name")
    return name


def dynamic(data):
    """Return (SONAME or None, NEEDED in ELF order). No section table needed."""
    if (len(data) < 64 or data[:7] != b"\x7fELF\x02\x01\x01"
            or struct.unpack_from("<H", data, 16)[0] not in (2, 3)
            or struct.unpack_from("<H", data, 18)[0] != 183):
        raise ValueError("expected little-endian AArch64 ELF executable or DSO")
    offset = struct.unpack_from("<Q", data, 32)[0]
    size, count = struct.unpack_from("<HH", data, 54)
    if size != 56 or not 0 < count <= 1024 or offset + size * count > len(data):
        raise ValueError("bad program headers")
    loads = []
    table = None
    for i in range(count):
        kind, _, pos, va, _, length, _, _ = struct.unpack_from(
            "<IIQQQQQQ", data, offset + i * size
        )
        if pos + length > len(data):
            raise ValueError("segment exceeds file")
        if kind == 1:
            loads.append((va, pos, length))
        elif kind == 2:
            if table is not None or length % 16 or length > 65536:
                raise ValueError("bad dynamic segment")
            table = memoryview(data)[pos:pos + length]
    if table is None:
        return None, ()
    fields = {}
    needed = []
    for tag, value in struct.iter_unpack("<QQ", table):
        if tag == 0:
            break
        if tag == 1:
            needed.append(value)
        elif tag in (5, 10, 14):
            if tag in fields:
                raise ValueError("duplicate dynamic field")
            fields[tag] = value
    else:
        raise ValueError("unterminated dynamic segment")
    if not needed and 14 not in fields:
        return None, ()
    if 5 not in fields or 10 not in fields:
        raise ValueError("missing string table")
    for va, pos, length in loads:
        start = fields[5] - va
        if 0 <= start and start + fields[10] <= length:
            base = pos + start

            def string(index):
                begin = base + index
                end = data.find(b"\0", begin, min(base + fields[10], begin + 256))
                if end <= begin:
                    raise ValueError("bad dynamic string")
                return soname(data[begin:end].decode("ascii"))

            return (string(fields[14]) if 14 in fields else None,
                    tuple(map(string, needed)))
    raise ValueError("dynamic string table outside load segments")
