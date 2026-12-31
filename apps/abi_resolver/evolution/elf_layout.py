"""Static constraints of the AArch64 exec path, not a prediction of program behavior."""

import struct

from elf import dynamic
from evolution.image import check
from probe import digest

# libraryOS/linux_libos/src/{loader.rs,lib.rs,image/exec.rs},
# abi/src/image_replacement.rs and kernel's AArch64 image mapping windows.
PAGE = 4096
BASE, LIMIT, INTERP = 0x310000000, 0x330000000, 0x300000000
STACK_TOP, STACK_PAGES = 0x37FFFEFF0, 768
END = (STACK_TOP & -PAGE) + 2 * PAGE
STACK = END - STACK_PAGES * PAGE, END
RESIDENT = 0x331F00000, 0x332000000
WINDOWS = ((0, 1 << 30), (12 << 30, 14 << 30))
U64 = 1 << 64


def overlaps(a, b):
    return max(a[0], b[0]) < min(a[1], b[1])


def absolute(name):
    return (name.startswith("/") and name.strip() == name and "\0" not in name
            and all(part not in ("", ".", "..") for part in name[1:].split("/")))


def shifted_bias(loads, high):
    """Fallback of loader::main_bias. Keep brk and the interpreter below it clear."""
    align = PAGE
    for start, end, offset, flags, size, boundary in loads:
        if boundary > 1:
            check(boundary & (boundary - 1) == 0 and (start - offset) % boundary == 0,
                  "invalid position-independent segment alignment")
            align = max(align, boundary)
        # A large non-RW tail cannot be reserved by the own-image builder.
        check(flags & 7 == 6 or (end & -PAGE) - start - size < 1 << 20,
              "non-reservable zero span in shifted load window")
    return (LIMIT - 1 - high) & -align


def layout(raw, *, interpreter=False):
    """Check a program or its interpreter. A DSO need not have an entry point."""
    # This import reader supports the 56-byte ELF64 program header ABI.
    _, imports = dynamic(raw)
    kind, = struct.unpack_from("<H", raw, 16)
    entry, phoff = struct.unpack_from("<QQ", raw, 24)
    stride, count = struct.unpack_from("<HH", raw, 54)
    check(count * 56 <= PAGE, "excess program headers")
    loads, linker, stack_x = [], None, False
    for i in range(count):
        typ, flags, offset, va, _, size, extent, boundary = struct.unpack_from(
            "<IIQQQQQQ", raw, phoff + i * stride)
        if typ == 3:  # PT_INTERP
            check(linker is None and 2 <= size <= PAGE, "invalid interpreter length or duplicate")
            name = raw[offset:offset + size]
            check(name[-1] == 0, "unterminated interpreter")
            linker = name[:-1].decode("utf-8")
            check(absolute(linker), "invalid interpreter path")
        elif typ == 1:  # PT_LOAD
            check(size <= extent and va + extent < U64, "invalid load range")
            loads.append((va, va + extent, offset, flags, size, boundary))
        elif typ == 0x6474E551 and flags & 1:  # PT_GNU_STACK
            stack_x = True
    check(loads, "missing load segments")
    low, high = min(v[0] for v in loads), max(v[1] for v in loads)
    bias = 0
    if interpreter:
        bias = INTERP - low
        check(kind == 3 and bias > 0 and high + bias < BASE, "interpreter outside load window")
    elif kind == 3 and low <= BASE:
        bias = BASE - low
        if high + bias >= LIMIT:
            bias = shifted_bias(loads, high)
            check(bias >= 0 and low + bias >= INTERP, "position-independent image exceeds load window")
    check(high + bias + PAGE - 1 < U64, "image end overflow")
    span = [(low + bias) & -PAGE, (high + bias + PAGE - 1) & -PAGE]
    check(not overlaps(span, RESIDENT) and not overlaps(span, STACK), "overlaps libOS or stack")
    entry += bias
    phdr = low + bias + phoff
    table_end = phdr + stride * count
    check(0 < entry < U64 and 0 < phdr and table_end < U64, "invalid entry or header address")
    entry_ok = headers_ok = False
    pages = []
    for a, b, offset, flags, _, _ in loads:
        a, b = a + bias, b + bias
        check((a - offset) % PAGE == 0, "load address and offset disagree")
        if a == b:
            continue
        region = a & -PAGE, (b + PAGE - 1) & -PAGE
        check(any(lo <= region[0] and region[1] <= hi for lo, hi in WINDOWS),
              "load outside user image windows")
        rights = flags & 7
        if rights & 1:
            rights |= 4  # segment_perm makes executable pages readable
        check(rights, "empty mapping permissions")
        check(all(perm == rights or not overlaps(old, region) for old, perm in pages),
              "overlapping load pages with incompatible permissions")
        pages.append((region, rights))
        entry_ok |= a <= entry < b and bool(flags & 1)
        headers_ok |= a <= phdr and table_end <= b
    check(entry_ok and headers_ok, "unmapped headers or non-executable entry")
    return {"sha256": digest(raw), "extent": span, "entry": entry, "bias": bias,
            "headers": count, "interpreter": linker, "executable_stack": stack_x,
            "needed": list(imports), "osabi": raw[7]}
