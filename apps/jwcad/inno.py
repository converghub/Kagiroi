# SPDX-License-Identifier: Apache-2.0
# Inno format and x86 filter reference: russellbanks/inno v0.7.6 (MIT).
# Its notice is in licenses/inno-MIT.
"""Read the pinned Jw_cad installer's Inno Setup 6.4.2 file table and solid LZMA stream."""
import hashlib
import lzma
from pathlib import PureWindowsPath
import re
import struct
import unicodedata
import zlib

VERSION = b"Inno Setup Setup Data (6.4.2)".ljust(64, b"\0")
# Inno 6.4.2, Unicode: first/last slice, chunk offset, file offset, size,
# compressed chunk size, SHA-256, FILETIME, file version, flags, signing mode.
LOCATION = struct.Struct("<IIIQQQ32sQIIHB")
CALL_OR_JUMP = re.compile(b"[\xe8\xe9]")


def inflate(raw, limit):
    if len(raw) < 5:
        raise ValueError("missing Inno LZMA properties")
    properties, dictionary = struct.unpack_from("<BI", raw)
    lc = properties % 9
    lp = properties // 9 % 5
    pb = properties // 45
    if lc + lp > 4 or pb > 4 or not 4096 <= dictionary <= 64 << 20:
        raise ValueError("invalid Inno LZMA properties")
    decoder = lzma.LZMADecompressor(lzma.FORMAT_RAW, filters=[{
        "id": lzma.FILTER_LZMA1, "dict_size": dictionary, "lc": lc, "lp": lp, "pb": pb,
    }])
    data = decoder.decompress(raw[5:], max_length=limit + 1)
    if len(data) > limit or not decoder.eof or decoder.unused_data:
        raise ValueError("invalid or oversized Inno LZMA stream")
    return data


def header_stream(installer, pos):
    expected_crc, size, compressed = struct.unpack_from("<IIB", installer, pos)
    if compressed != 1 or zlib.crc32(installer[pos+4:pos+9]) != expected_crc:
        raise ValueError("invalid Inno metadata header")
    pos += 9
    end = pos + size
    if end > len(installer):
        raise ValueError("truncated Inno metadata")
    raw = bytearray()
    while pos < end:
        expected_crc, = struct.unpack_from("<I", installer, pos)
        block = installer[pos+4:min(pos+4100, end)]
        if not block or zlib.crc32(block) != expected_crc:
            raise ValueError("corrupt Inno metadata block")
        raw.extend(block)
        pos += 4 + len(block)
    return inflate(raw, 2 << 20), end


def file_names(header, count, first):
    first = ("{app}\\" + first).encode("utf-16le")
    start = struct.pack("<II", 0, len(first)) + first
    if header.count(start) != 1:
        raise ValueError("Jw_cad application file table not found")
    pos = header.index(start)
    seen = set()
    for _ in range(count):
        # Source, destination, font, assembly and the six installation conditions.
        for field in range(10):
            size, = struct.unpack_from("<I", header, pos)
            pos += 4
            if size % 2 or pos + size > len(header):
                raise ValueError("invalid Inno file entry string")
            if field == 1:
                path = PureWindowsPath(header[pos:pos+size].decode("utf-16le"))
            pos += size
        index, = struct.unpack_from("<I", header, pos + 20)  # after the Windows version range
        pos += 43  # version range, location, attributes, external size, permissions, flags and type
        if path.anchor or len(path.parts) < 2 or path.parts[0] != "{app}":
            raise ValueError("unexpected destination in Jw_cad installer")
        parts = [unicodedata.normalize("NFC", part) for part in path.parts[1:]]
        if any(part in (".", "..") or ":" in part or any(ord(c) < 32 for c in part) for part in parts):
            raise ValueError("invalid Jw_cad file path")
        name = "/".join(parts)
        if name.casefold() in seen or index >= count:
            raise ValueError("duplicate Jw_cad file or invalid location")
        seen.add(name.casefold())
        yield name, index


def restore_instructions(payload):
    """Undo Inno's 5.3.9 x86 CALL/JMP compression filter on each 64 KiB block."""
    data = bytearray(payload)
    for block in range(0, len(data), 65536):
        end = min(block + 65536, len(data))
        pos = block
        while pos + 5 <= end:
            match = CALL_OR_JUMP.search(data, pos, end - 4)
            if match is None:
                break
            pos = match.start() + 5
            if data[pos - 1] not in (0, 255):
                continue
            relative = (int.from_bytes(data[pos-4:pos-1], "little") - pos) & 0xffffff
            data[pos-4:pos-1] = relative.to_bytes(3, "little")
            if relative & 0x800000:
                data[pos - 1] ^= 255
    return data


def extract(data, output, recipe):
    header_at = data.rfind(VERSION)
    if header_at < 0:
        raise ValueError("expected an Inno Setup 6.4.2 installer")
    header, pos = header_stream(data, header_at + len(VERSION))
    table, _ = header_stream(data, pos)
    count = recipe["file_count"]
    if len(table) != count * LOCATION.size:
        raise ValueError("unexpected Inno file location table")
    entries = list(LOCATION.iter_unpack(table))
    compressed_size = entries[0][5]
    start = header_at - compressed_size
    if start < 4 or data[start-4:start] != b"zlb\x1a":
        raise ValueError("Jw_cad solid file chunk not found")
    payload = inflate(data[start:header_at], recipe["app_bytes"])
    if len(payload) != recipe["app_bytes"]:
        raise ValueError("incorrect extracted Jw_cad byte count")
    output.mkdir()
    for name, index in file_names(header, count, recipe["entry"]):
        first, last, chunk, offset, size, packed, digest, _, _, _, flags, _ = entries[index]
        if (first, last, chunk, packed) != (0, 0, 0, compressed_size) or offset + size > len(payload):
            raise ValueError("invalid Jw_cad file extent")
        file = payload[offset:offset+size]
        if flags & 0x10:
            file = restore_instructions(file)
        if hashlib.sha256(file).digest() != digest:
            raise ValueError("Jw_cad file checksum mismatch: " + name)
        target = output / name
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as dest:
            view = memoryview(file)
            for pos in range(0, len(view), 64 * 1024):
                dest.write(view[pos:pos+64*1024])
