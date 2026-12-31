"""Read the exact newc filesystem embedded in the measured boot image."""

import mmap
import stat
from contextlib import contextmanager

import bundle
from evolution.elf_layout import absolute
from evolution.image import check, regular
from probe import digest


class Archive:
    """Index bytes only. Symbolic links resolve entirely in the guest namespace."""

    def __init__(self, view):
        self.view = view
        self.files = {}
        at = 0
        while True:
            header = view[at:at + 110]
            check(len(header) == 110 and header[:6] == b"070701", "bad newc archive")
            mode = int(header[14:22], 16)
            size, length = int(header[54:62], 16), int(header[94:102], 16)
            first = at + 110
            start = (first + length + 3) & ~3
            end = start + size
            check(length > 1 and size >= 0 and end <= len(view)
                  and view[first + length - 1] == 0, "truncated newc member")
            name = view[first:first + length - 1].decode("utf-8").removeprefix("./")
            at = (end + 3) & ~3
            if name == "TRAILER!!!":
                check(not size and not any(view[end:]), "unexpected trailing archive")
                break
            if name == "." and stat.S_ISDIR(mode):
                continue
            name = "/" + name
            check(absolute(name) and name not in self.files, "invalid or repeated newc name")
            self.files[name] = mode, start, end

    def lookup(self, path):
        check(absolute(path), "invalid guest path")
        parts = path[1:].split("/")[::-1]
        current = []
        links = 0
        while parts:
            item = parts.pop()
            if item in ("", "."):
                continue
            if item == "..":
                if current:
                    current.pop()
                continue
            guest = "/" + "/".join([*current, item])
            record = self.files.get(guest)
            if record is None:
                return None
            mode, start, end = record
            if stat.S_ISLNK(mode):
                links += 1
                check(links <= 40 and 0 < end - start <= 4096, "bad guest symlink chain")
                name = self.view[start:end].decode("utf-8")
                check("\0" not in name, "invalid symlink target")
                if name.startswith("/"):
                    current.clear()
                parts.extend(reversed(name.split("/")))
            elif parts:
                if not stat.S_ISDIR(mode):
                    return None
                current.append(item)
            elif stat.S_ISREG(mode):
                return guest, mode, self.view[start:end]
        return None


def embedded(image, archive):
    """Require the full archive, without assuming a fixed offset in the firmware."""
    key = archive[:4096]
    start = image.find(key)
    while start >= 0:
        if start + len(archive) <= len(image) and all(
                image[start+i:start+min(len(archive), i+(1 << 20))] == archive[i:i+(1 << 20)]
                for i in range(0, len(archive), 1 << 20)):
            return start
        start = image.find(key, start + 1)
    raise ValueError("this root filesystem is not in the measured image")


@contextmanager
def mounted(boot, *, image=None, archive=None):
    image = image or bundle.ROOT / "out/images/uefi-aarch64.bin"
    archive = archive or bundle.ROOT / "dist/compat/rootfs.cpio"
    regular(image)
    regular(archive)
    with (image.open("rb") as firmware, archive.open("rb") as system,
          mmap.mmap(firmware.fileno(), 0, access=mmap.ACCESS_READ) as code,
          mmap.mmap(system.fileno(), 0, access=mmap.ACCESS_READ) as fs):
        check(digest(code) == boot, "boot image changed")
        sha = digest(fs)
        placement = embedded(code, fs)
        data = Archive(fs)
        yield data, {"sha256": sha, "offset": placement, "size": len(fs)}
        check(digest(fs) == sha and digest(code) == boot, "images changed while inspecting")
