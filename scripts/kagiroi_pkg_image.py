# SPDX-License-Identifier: Apache-2.0
"""Install the common P2 user CLI and its licence notices in a guest image."""
import hashlib
import os
from pathlib import Path

SOURCE = Path(__file__).resolve().parents[1] / "apps/pkg"
TOOL = "usr/bin/kagiroi-pkg"
FILES = {
    "usr/bin/pkg": (SOURCE / "pkg.py", 0o755),
    "usr/share/kagiroi/pkg/catalog.tsv": (SOURCE / "catalog.tsv", 0o644),
    "usr/share/doc/kagiroi-pkg/copyright": (SOURCE / "licenses/kagiroi-pkg", 0o644),
}


def require_aarch64_elf(data, name):
    if (len(data) < 64 or data[:7] != b"\x7fELF\x02\x01\x01" or
            int.from_bytes(data[16:18], "little") not in (2, 3) or
            int.from_bytes(data[18:20], "little") != 183):
        raise ValueError(f"{name} is not an AArch64 Linux executable")


def install(stage, manager):
    files = {**FILES, TOOL: (manager, 0o755)}
    # A Windows runtime bundle may already provide exactly these files.
    # Preflight every input and destination before creating any new entry.
    digests = {}
    pending = []
    for name, (source, mode) in files.items():
        data = source.read_bytes()
        if name == TOOL:
            require_aarch64_elf(data, name)
        target = stage / name
        if target.is_symlink() or target.resolve() != stage.resolve() / name:
            raise ValueError(f"unexpected package CLI destination: {name}")
        if target.exists():
            if target.read_bytes() != data or target.stat().st_mode & 0o777 != mode:
                raise ValueError(f"different package CLI input already in image: {name}")
        else:
            pending.append((target, data, mode))
        digests[name] = hashlib.sha256(data).hexdigest()
    for target, data, mode in pending:
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as out:
            out.write(data)
            os.fchmod(out.fileno(), mode)
    return digests
