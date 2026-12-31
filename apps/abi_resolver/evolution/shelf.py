"""Inventory explicitly offered ARM64 command packages without executing them.

Only the sorted command names and two content hashes per command are public.
Bindings stay on the host. After packages.resolve, the caller must compare
both the selected package and executable hashes with the published entry.
"""

import os
from pathlib import Path

from elf import soname
from evolution import debian, packages
from evolution.image import check, file_sha, regular
from probe import digest

MAX_ARCHIVES = 128
MAX_COMMANDS = 2048
MAX_ELF_BYTES = 256 << 20


def _archives(directories):
    paths = {}
    for directory in directories:
        check(not directory.is_symlink() and directory.is_dir(), "expected a local command directory")
        with os.scandir(directory) as entries:
            for entry in entries:
                if not entry.name.endswith(".deb"):
                    continue
                check(len(paths) < MAX_ARCHIVES, "too many command archives")
                path = Path(entry.path)
                regular(path)
                check(path.stat().st_size <= debian.MAX_ARCHIVE, "oversized command archive")
                sha = file_sha(path)
                check(sha not in paths, "duplicate command archive")
                paths[sha] = path
    check(paths, "no command archives")
    _, catalog = debian.local_index()
    pins = {}
    for info in catalog.values():
        if info.get("Architecture") == "arm64" and info["SHA256"] in paths:
            key = info["SHA256"]
            check(key not in pins, "ambiguous command archive pin")
            pins[key] = info
    check(pins.keys() == paths.keys(), "expected pinned ARM64 command archives")
    for sha in sorted(paths):
        yield paths[sha], pins[sha]


def index(directories: list[Path]):
    if not directories:
        return {}, {}
    public, bindings = {}, {}
    seen = set()
    total = 0
    for path, info in _archives(directories):
        # archive rechecks the exact bytes, including members we never select.
        for stream, item, member in debian.archive(path, info):
            directory, _, name = member.rpartition("/")
            if directory not in packages.BIN:
                continue
            try:
                soname(name)
            except ValueError:
                continue
            # Even a link or script can make the choice ambiguous. Keep
            # names distinct on case-insensitive staging filesystems too.
            key = name.lower()
            check(key not in seen, "ambiguous command " + name)
            seen.add(key)
            if not item.isreg() or not item.mode & 0o111:
                continue
            check(0 < item.size <= debian.MAX_ARCHIVE, "bad command member size")
            # The four-byte probe itself must fit, even when the previous
            # member exhausted the budget or this turns out to be a script.
            total += min(item.size, 4)
            check(total <= MAX_ELF_BYTES, "command ELF budget exceeded")
            source = stream.extractfile(item)
            head = source.read(4)
            check(len(head) == min(item.size, 4), "short command header")
            if head != b"\x7fELF":
                continue
            total += item.size - 4
            check(total <= MAX_ELF_BYTES, "command ELF budget exceeded")
            check(len(public) < MAX_COMMANDS, "too many commands")
            raw = head + source.read()
            check(len(raw) == item.size, "short command member")
            packages._command(raw)
            public[name] = {"package": info["SHA256"], "sha256": digest(raw)}
            bindings[name] = (path, member)
    check(public, "no eligible ARM64 commands")
    return dict(sorted(public.items())), dict(sorted(bindings.items()))
