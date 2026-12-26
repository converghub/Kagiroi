"""The basic commands and the index of the newc archive for Dawn's Linux terminal,
retaining the shell in the seed."""
import base64
import gzip
import hashlib
import mmap
from pathlib import Path
import re
import stat
import tempfile


# The shell starts synchronously. Keep the dynamic linker, its symlink targets,
# and basic command-line tools available without requesting more archive bytes.
_COMMANDS = frozenset(b"bash sh dash busybox coreutils uname echo cat env pwd printf true false ls id whoami".split())
_RUNTIME = re.compile(rb"(?:ld(?:-linux[^/]*|-musl[^/]*|-[0-9.]+)?|lib(?:c|tinfo)(?:-[0-9.]+)?)\.so(?:\.[0-9.]+)?")
_HEADER = re.compile(rb"070701[0-9a-fA-F]{104}")


def _startup(name):
    path = name.lstrip(b"/")
    while path.startswith(b"./"):
        path = path[2:]
    directory, _, leaf = path.rpartition(b"/")
    if directory in (b"bin", b"usr/bin", b"usr/local/bin"):
        return leaf in _COMMANDS
    if path == b"etc/ld.so.cache":
        return True
    return (path.startswith((b"lib/", b"lib64/", b"usr/lib/", b"usr/lib64/"))
            and _RUNTIME.fullmatch(leaf) is not None)


def _sri(data):
    return "sha256-" + base64.b64encode(hashlib.sha256(data).digest()).decode("ascii")


def _record(data):
    return {"size": len(data), "integrity": _sri(data)}


def _member(number, name, body, mode):
    fields = (number, mode, 0, 0, 1, 0, len(body), 0, 0, 0, 0, len(name) + 1, 0)
    head = b"070701" + b"".join(b"%08x" % value for value in fields) + name + b"\0"
    return head + bytes(-len(head) % 4) + body + bytes(-len(body) % 4)


def commands_archive(program, names):
    """`program` and a link to it for each command, as newc records to go before
    the rootfs. It has no trailer, so the two are one archive."""
    members = [(b"usr/bin/commands", program, stat.S_IFREG | 0o755)]
    members += [(b"usr/bin/" + name.encode(), b"commands", stat.S_IFLNK | 0o777) for name in names]
    # The numbers are only told apart from each other.
    return b"".join(_member(0xffff0000 + at, *member) for at, member in enumerate(members))


def _compact(raw, trailer=True):
    seed, entries = bytearray(), []
    pos = 0
    while trailer or pos < len(raw):
        header = raw[pos:pos + 110]
        if not _HEADER.fullmatch(header) or int(header[102:110], 16) != 0:
            raise ValueError(f"invalid newc header at {pos}")
        mode, size, namesize = (int(header[i:i + 8], 16) for i in (14, 54, 94))
        name_end = pos + 110 + namesize
        data = (name_end + 3) & ~3
        end = (data + size + 3) & ~3
        if namesize < 2 or end > len(raw):
            raise ValueError(f"invalid newc extent at {pos}")
        name = raw[pos + 110:name_end - 1]
        if raw[name_end - 1] or b"\0" in name:
            raise ValueError(f"invalid newc name at {pos}")
        if name == b"TRAILER!!!":
            if size or raw[end:].strip(b"\0"):
                raise ValueError("invalid newc trailer or extra archive")
            seed.extend(raw[pos:end])
            seed.extend(bytes(-len(seed) % 512))
            return seed, entries

        if stat.S_ISREG(mode) and size > 4096 and not _startup(name):
            # Only c_filesize changes. The name and its original alignment are
            # preserved, and 64 bytes already ends on a four-byte boundary.
            seed.extend(header[:54] + b"00000040" + header[62:])
            seed.extend(raw[pos + 110:data])
            entries.append([len(seed), data, size, _sri(memoryview(raw)[data:data + size])])
            seed.extend(raw[data:data + 64])
        else:
            seed.extend(raw[pos:end])
        pos = end
    return seed, entries


def build_index(archive: Path, stage: Path, commands=b""):
    """Write only rootfs.seed.gz. Both entry offsets refer to uncompressed CPIO,
    `commands` followed by the archive."""
    archive, stage = Path(archive), Path(stage)
    target = stage / "rootfs.seed.gz"
    if archive.resolve() == target.resolve():
        raise ValueError("archive and output must differ")
    with archive.open("rb") as src:
        if not 0 < src.seek(0, 2) <= 512 * 1024**2:
            raise ValueError("unsupported Linux archive size")
        with mmap.mmap(src.fileno(), 0, access=mmap.ACCESS_READ) as raw:
            seed, entries = _compact(commands, trailer=False)
            head, start = len(seed), len(commands)
            rest, later = _compact(raw)
            seed += rest
            entries += [[key + head, offset + start, *record] for key, offset, *record in later]
    packed = gzip.compress(seed, compresslevel=6, mtime=0)
    result = {"version": 1, "seed": _record(seed), "packed": _record(packed), "entries": entries}
    stage.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=stage, delete=False) as tmp:
        path = Path(tmp.name)
        try:
            tmp.write(packed)
            tmp.close()
            path.replace(target)
        finally:
            path.unlink(missing_ok=True)
    return result
