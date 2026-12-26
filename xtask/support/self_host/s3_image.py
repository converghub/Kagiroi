"""Lossless guest assembly of the raw boot image and its symbol-bearing AArch64 ELF."""
import errno
import hashlib
import os
import struct

PAGE = 65536
ROOTFS_MAP_BYTES = 8 * 1024 * 1024
BASE = 0x40080000
LIMIT = 1024 ** 3
PH = struct.Struct("<II6Q")
SH = struct.Struct("<IIQQQQIIQQ")
FOOTER = struct.Struct("<8s4Q32s32s32s")


def align(value, boundary):
    if boundary == 0 or boundary & (boundary - 1):
        raise ValueError("invalid ELF alignment")
    return (value + boundary - 1) & -boundary


def region(stream, file_bytes, offset, size, limit):
    if not 0 <= size <= limit or offset < 0 or offset + size > file_bytes:
        raise ValueError("ELF range exceeds input")
    if size == 0:
        return b""
    try:
        data = os.pread(stream.fileno(), size, offset)
        if len(data) == size:
            return data
        data = bytearray(data)
        while len(data) < size:
            part = os.pread(stream.fileno(), size - len(data), offset + len(data))
            if not part:
                raise ValueError("truncated ELF")
            data.extend(part)
        return data
    except OSError as error:
        if error.errno not in (errno.ENOSYS, errno.EOPNOTSUPP):
            raise
        stream.seek(offset)
        data = stream.read(size)
        if len(data) != size:
            raise ValueError("truncated ELF")
        return data


def elf_parts(kernel, payload_bytes, rootfs_bytes):
    """Construct the exact ELF bytes before and after the already-built raw bytes."""
    if not 0 < rootfs_bytes < LIMIT or not 0 < payload_bytes < LIMIT:
        raise ValueError("invalid raw/rootfs lengths")
    with kernel.open("rb") as src:
        file_bytes = os.fstat(src.fileno()).st_size
        h = bytearray(region(src, file_bytes, 0, 64, 64))
        if h[:7] != b"\x7fELF\x02\x01\x01" or struct.unpack_from("<HHI", h, 16) != (2, 183, 1):
            raise ValueError("invalid AArch64 executable")
        entry, phoff, shoff = struct.unpack_from("<3Q", h, 24)
        pwidth, pn, swidth, sn, si = struct.unpack_from("<5H", h, 54)
        if entry != BASE or (pwidth, swidth) != (PH.size, SH.size) or not 0 < pn <= 128 or not 0 < si < sn <= 1024:
            raise ValueError("invalid linked kernel tables")
        ph = [list(row) for row in PH.iter_unpack(region(src, file_bytes, phoff, pn*pwidth, 128*PH.size))]
        sh = [list(row) for row in SH.iter_unpack(region(src, file_bytes, shoff, sn*swidth, 1024*SH.size))]
        names = region(src, file_bytes, sh[si][4], sh[si][5], 1024*1024)
        root = [row for row in sh if names[row[0]:].split(b"\0", 1)[0] == b".kagiroi_guest_rootfs"]
        if (len(root) != 1 or root[0][1] != 8 or root[0][5] != rootfs_bytes
                or not root[0][2] & 2 or root[0][3] < BASE + payload_bytes):
            raise ValueError("rootfs is not the exact last allocated payload")
        start = root[0][3]
        raw_bytes = start - BASE + rootfs_bytes
        if raw_bytes > LIMIT or start - BASE - payload_bytes >= PAGE:
            raise ValueError("invalid gap before linked rootfs")
        owners = [p for p in ph if p[0] == 1 and p[3] <= start and start + rootfs_bytes <= p[3] + p[6]]
        if len(owners) != 1 or owners[0][3] + owners[0][5] > start:
            raise ValueError("rootfs lacks an exclusive loadable extent")
        owners[0][5] = start + rootfs_bytes - owners[0][3]
        root[0][1] = 1  # SHT_PROGBITS contains the stream supplied below.
        raw_end = BASE + raw_bytes
        tail_bss = None
        for p in ph:
            if p[0] == 1:
                if (p[3] != p[4] or p[3] < BASE or p[5] > p[6]
                        or p[3] + p[6] >= 1 << 64 or (p[5] and p[3] + p[5] > raw_end)):
                    raise ValueError("unsupported load layout")
                if p is not owners[0] and p[3] < raw_end and p[3] + p[6] > start:
                    raise ValueError("load segment overlaps the rootfs")
                if p[3] >= raw_end:
                    # The linker can put .bss in a separate RW PT_LOAD after
                    # the read-only rootfs. Only its memory range exists.
                    bss = [row for row in sh if names[row[0]:].split(b"\0", 1)[0] == b".bss"]
                    if (tail_bss is not None or p[1] != 6 or not p[6]
                            or p[3] != align(raw_end, 4096) or len(bss) != 1
                            or bss[0][1] != 8 or bss[0][2] & 7 != 3
                            or bss[0][3] != p[3] or bss[0][5] != p[6]
                            or any(other is not p and other[0] == 1 and other[3] + other[6] > p[3]
                                   for other in ph)):
                        raise ValueError("invalid trailing BSS segment")
                    tail_bss = bss[0]
                p[2] = PAGE + p[3] - BASE
                if p[7] and p[2] % p[7] != p[3] % p[7]:
                    raise ValueError("unsupported PT_LOAD alignment")
            elif p[0] != 0x6474e551 or p[5] or p[6]:  # PT_GNU_STACK
                raise ValueError("unexpected non-loadable program header")
        # Preserve file/virtual congruence without extending the raw image
        # or materializing BSS. Only the ELF suffix pads to the next 4 KiB.
        suffix = bytearray(tail_bss[3] - raw_end if tail_bss else 0)
        suffix_at = PAGE + raw_bytes
        for row in sh[1:]:
            typ, flags, addr, offset, size, _, _, alignment, _ = row[1:]
            if flags & 2:
                if addr < BASE or (typ != 8 and addr + size > BASE + raw_bytes):
                    raise ValueError("allocated section exceeds the raw image")
                row[4] = PAGE + addr - BASE if row is tail_bss else min(PAGE + addr - BASE, suffix_at)
            else:
                at = align(suffix_at + len(suffix), max(1, alignment))
                if at - suffix_at + size > 16 * 1024 * 1024:
                    raise ValueError("excessive non-allocated kernel metadata")
                suffix.extend(bytes(at - suffix_at - len(suffix)))
                row[4] = at
                suffix.extend(region(src, file_bytes, offset, size, 16 * 1024 * 1024))
        sh_at = align(suffix_at + len(suffix), 8)
        suffix.extend(bytes(sh_at - suffix_at - len(suffix)))
        suffix.extend(b"".join(SH.pack(*row) for row in sh))
        struct.pack_into("<QQ", h, 32, 64, sh_at)
        prefix = bytes(h) + b"".join(PH.pack(*row) for row in ph)
        if os.fstat(src.fileno()).st_size != file_bytes:
            raise ValueError("linked ELF size changed during projection")
        return prefix.ljust(PAGE, b"\0"), bytes(suffix), raw_bytes


def stream_file(source, size, consume, *, start=0):
    """Lend each read-only mapping to the consumer until it returns."""
    import mmap
    width = 64 * 1024
    offset = start
    # The linked rootfs starts on a 4 KiB section boundary. Read its short
    # prefix before the first full mapping accepted on either host page size.
    if offset % width:
        source.seek(offset)
        until = min(size, align(offset, width))
        while offset < until:
            part = source.read(until - offset)
            if not part:
                raise ValueError("file truncated during verification")
            consume(part)
            offset += len(part)
    aligned = size - size % width
    while offset < aligned:
        length = min(ROOTFS_MAP_BYTES, aligned - offset)
        try:
            window = mmap.mmap(source.fileno(), length, flags=mmap.MAP_PRIVATE,
                               prot=mmap.PROT_READ, offset=offset)
        except OSError as error:
            if error.errno not in (errno.ENOSYS, errno.EOPNOTSUPP):
                raise
            break
        with window:
            with memoryview(window) as data:
                consume(data)
        offset += length
    source.seek(offset)
    while offset < size:
        part = source.read(min(width, size - offset))
        if not part:
            raise ValueError("file truncated during verification")
        consume(part)
        offset += len(part)


def digest_artifact(path, *, require_elf=False):
    """Hash the held output and optionally check its ELF magic in the same bytes."""
    with path.open("rb", buffering=0) as source:
        size = os.fstat(source.fileno()).st_size
        result = hashlib.sha256()
        prefix = bytearray()

        def consume(data):
            if require_elf and len(prefix) < 4:
                prefix.extend(data[:4 - len(prefix)])
                if not b"\x7fELF".startswith(prefix):
                    raise ValueError(f"unexpected ELF for {path.name}")
            result.update(data)

        update = consume if require_elf else result.update
        if size < PAGE:
            remaining = size
            while remaining:
                part = source.read(remaining)
                if not part:
                    raise ValueError("file truncated during verification")
                update(part)
                remaining -= len(part)
        else:
            stream_file(source, size, update)
        if require_elf and len(prefix) != 4:
            raise ValueError(f"unexpected ELF for {path.name}")
        if os.fstat(source.fileno()).st_size != size:
            raise ValueError("artifact size changed during verification")
        return result.digest()


def append_rootfs(stream, source, size, append_raw, hash_payload):
    """Hash the actual cloned destination and stream the unhandled suffix."""
    copy_range = getattr(os, "copy_file_range", None)
    copied = 0
    if copy_range is not None:
        start = stream.tell()
        while copied < size:
            try:
                n = copy_range(source.fileno(), stream.fileno(), min(size - copied, 4 << 20))
            except OSError as error:
                if error.errno not in (errno.ENOSYS, errno.EXDEV, errno.EOPNOTSUPP):
                    raise
                break
            if not 0 < n <= size - copied:
                raise ValueError("short input clone")
            copied += n
        if copied:
            stream_file(stream, start + copied, hash_payload, start=start)
    if copied == 0:
        stream_file(source, size, append_raw)
    elif copied < size:
        stream_file(source, size, append_raw, start=copied)


def write_all(stream, data):
    """Advance by the count actually committed by the raw file descriptor."""
    with memoryview(data) as view:
        offset = 0
        while offset < len(view):
            with view[offset:offset + 256 * 1024] as span:
                count = stream.write(span)
                if count is None or not 0 < count <= len(span):
                    raise OSError("boot image write made invalid progress")
            offset += count


def finish(kernel, raw, rootfs, journal):
    """Append the imported rootfs once, hashing the raw, ELF and disk envelope in order."""
    payload_size = raw.stat().st_size
    input_bytes = rootfs.stat().st_size
    prefix, suffix, raw_size = elf_parts(kernel, payload_size, input_bytes)
    raw_hash, elf_hash = hashlib.sha256(), hashlib.sha256(prefix)
    journal_hash = hashlib.sha256(journal).digest()
    total = raw_size + len(prefix) + len(suffix) + len(journal) + FOOTER.size
    if not journal or len(journal) > 1024*1024 or total > LIMIT:
        raise ValueError("boot record exceeds its disk reservation")
    with raw.open("r+b", buffering=0) as stream, rootfs.open("rb", buffering=0) as source:
        def hash_payload(chunk):
            raw_hash.update(chunk)
            elf_hash.update(chunk)
        stream_file(stream, payload_size, hash_payload)
        if stream.tell() != payload_size or os.fstat(stream.fileno()).st_size != payload_size:
            raise ValueError("raw input changed while assembling")
        gap = bytes(raw_size - input_bytes - payload_size)
        def append_raw(part):
            write_all(stream, part)
            hash_payload(part)
        append_raw(gap)
        append_rootfs(stream, source, input_bytes, append_raw, hash_payload)
        if stream.tell() != raw_size or os.fstat(source.fileno()).st_size != input_bytes:
            raise ValueError("incomplete rootfs append")
        elf_hash.update(suffix)
        envelope = raw_hash.copy()
        footer = FOOTER.pack(b"K237BOOT", raw_size, len(prefix), len(suffix), len(journal),
                             raw_hash.digest(), elf_hash.digest(), journal_hash)
        for part in (prefix, suffix, journal, footer):
            write_all(stream, part)
            envelope.update(part)
        stream.flush()
        os.fsync(stream.fileno())
    return raw_size, raw_hash.digest(), elf_hash.digest(), journal_hash, envelope.digest()
