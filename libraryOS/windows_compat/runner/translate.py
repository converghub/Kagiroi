# SPDX-License-Identifier: MIT
"""Translate common PE32 direct-call blocks while building the native runner."""
from collections import Counter
from pathlib import Path
import struct

MAX_BLOCKS = 256
MAX_TARGETS = 65536
MAX_INSTRUCTIONS = 20
TABLE_SIZE = 2048


def executable_sections(image):
    if len(image) < 64 or image[:2] != b"MZ":
        return []
    pe = int.from_bytes(image[60:64], "little")
    if pe + 24 > len(image) or image[pe:pe + 4] != b"PE\0\0":
        return []
    machine, count = struct.unpack_from("<HH", image, pe + 4)
    optional = pe + 24
    opt_size = struct.unpack_from("<H", image, pe + 20)[0]
    section_start = optional + opt_size
    if (machine != 0x14c or count > 96 or opt_size < 32
            or section_start + 40 * count > len(image)
            or image[optional:optional + 2] != b"\x0b\x01"):
        return []
    base = struct.unpack_from("<I", image, optional + 28)[0]
    sections = []
    remaining = len(image)
    for i in range(count):
        section = section_start + 40 * i
        virtual_size, rva, size, offset = struct.unpack_from("<4I", image, section + 8)
        flags = struct.unpack_from("<I", image, section + 36)[0]
        size = min(size, virtual_size or size)
        if (flags & 0x20000000 and not flags & 0x80000000 and size
                and size <= remaining and offset + size <= len(image)
                and base + rva + size <= 0xf0000000):
            sections.append((base + rva, image[offset:offset + size]))
            remaining -= size
    return sections


def instruction(data, pos):
    """Return the next offset and whether this ends the straight-line block."""
    op = data[pos]
    pos += 1
    if 0x40 <= op <= 0x5f or op in (0x90, 0x98, 0x99, 0xc9):
        return pos, False
    if op == 0xc3:
        return pos, True
    if op == 0xc2:
        return pos + 2, True
    if op in (0xe8, 0xe9, 0xeb) or 0x70 <= op <= 0x7f:
        return pos + (4 if op in (0xe8, 0xe9) else 1), True
    if 0xb0 <= op <= 0xbf:
        return pos + (1 if op < 0xb8 else 4), False
    if op in (0x68, 0x6a, 0xa8, 0xa9) or (op <= 0x3d and op & 7 in (4, 5)):
        return pos + (1 if op in (0x6a, 0xa8) or (op <= 0x3d and op & 7 == 4) else 4), False
    if op == 0x0f:
        ext = data[pos]
        pos += 1
        if 0x80 <= ext <= 0x8f:
            return pos + 4, True
        if ext not in (0xb6, 0xb7, 0xbe, 0xbf, 0xaf):
            return None
    elif not (op <= 0x3b and op & 7 <= 3 or op in (
            0x69, 0x6b, 0x80, 0x81, 0x83, 0x84, 0x85, 0x88, 0x89, 0x8a, 0x8b,
            0x8d, 0xc6, 0xc7, 0xfe, 0xff)):
        return None
    modrm = data[pos]
    pos += 1
    mod, reg, rm = modrm >> 6, (modrm >> 3) & 7, modrm & 7
    if (op in (0xc6, 0xc7) and reg or op == 0x8d and mod == 3
            or op == 0xfe and reg > 1 or op == 0xff and reg not in (0, 1, 2, 4, 6)):
        return None
    if mod != 3:
        if rm == 4:
            rm = data[pos] & 7
            pos += 1
        if mod == 2 or mod == 0 and rm == 5:
            pos += 4
        elif mod == 1:
            pos += 1
    if op in (0x69, 0x81, 0xc7):
        pos += 4
    elif op in (0x6b, 0x80, 0x83, 0xc6):
        pos += 1
    return pos, op == 0xff and reg in (2, 4)


def blocks(sections):
    found = []
    for base, data in sections:
        targets = Counter()
        p = data.find(b"\xe8")
        while 0 <= p < len(data) - 4:
            target = p + 5 + struct.unpack_from("<i", data, p + 1)[0]
            if 0 <= target < len(data) and (target in targets or len(targets) < MAX_TARGETS):
                targets[target] += 1
            p = data.find(b"\xe8", p + 1)
        # A small wrapper with one static call site may execute once for each
        # invocation of its caller. Include that edge and its return address
        # when deciding which blocks justify native code in this package.
        scores = targets.copy()
        for start, references in targets.most_common(MAX_BLOCKS * 6):
            pos = start
            for _ in range(MAX_INSTRUCTIONS):
                if pos + 15 > len(data):
                    break
                step = instruction(data, pos)
                if not step:
                    break
                end, terminal = step
                if data[pos] == 0xe8:
                    target = end + struct.unpack_from("<i", data, pos + 1)[0]
                    if 0 <= target < len(data):
                        scores[target] += references
                    if end < len(data):
                        scores[end] += references // 2
                pos = end
                if terminal:
                    break
        for start, references in scores.most_common(MAX_BLOCKS * 3):
            offsets = []
            pos = start
            while (len(offsets) < MAX_INSTRUCTIONS and pos + 15 <= len(data)
                   and (base + start) >> 12 == (base + pos + 14) >> 12):
                step = instruction(data, pos)
                if not step:
                    break
                offsets.append(pos - start)
                pos, terminal = step
                if terminal:
                    break
            if len(offsets) >= 3:
                # Check the entire possible fetch window of the last instruction too.
                signature = data[start:start + offsets[-1] + 15]
                found.append((references, base + start, tuple(offsets), signature))
    found.sort(key=lambda entry: (-entry[0], entry[1]))
    return found[:MAX_BLOCKS]


def generate(executable, output):
    selected = blocks(executable_sections(executable)) if executable else []
    lines = ["/* Generated from this bundle's entry PE. Only numeric constants are emitted. */"]
    slots = {}
    for _, address, offsets, signature in selected:
        slot = (address ^ (address >> 11) ^ (address >> 5)) & (TABLE_SIZE - 1)
        if slot in slots:
            continue
        i = len(slots)
        slots[slot] = (address, i, len(offsets))
        values = ",".join(map(str, signature))
        lines.append(f"static const uint8_t aot_bytes_{i}[] = {{{values}}};")
        lines.append(f"static const uint8_t aot_offsets_{i}[] = {{{','.join(map(str, offsets))}}};")
        lines.append(f"static unsigned aot_{i}(Machine *m) {{")
        for k, offset in enumerate(offsets):
            lines.append(f"  if (m->r[IP] != {address + offset}u || !execute(m,aot_bytes_{i}+{offset})) return {k};")
        lines.append(f"  return {len(offsets)};\n}}")
    lines.append(f"static const TranslatedBlock aot_table[{TABLE_SIZE}] = {{")
    if not slots:
        lines.append("[0]={0},")
    for slot, (address, i, count) in sorted(slots.items()):
        lines.append(f"[{slot}]={{{address}u,aot_bytes_{i},sizeof(aot_bytes_{i}),{count},aot_offsets_{i},aot_{i}}},")
    lines.append("};\n")
    Path(output).write_text("\n".join(lines))
    return len(slots)
