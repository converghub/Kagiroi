#!/usr/bin/env python3
"""Render/check the typed, data-only snapshot of LinuxCompat's boot defaults."""
import argparse
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CATALOGUE = ROOT / "libraryOS/linux_compat/rootfs_defaults.tsv"
ENTRIES = ROOT / "abi/src/linux_rootfs_defaults/entries.rs"


def literal(text):
    # This static catalogue uses ASCII; the allowed JSON escapes below also
    # denote exactly the same text in Rust string literals.
    if not text.isascii() or any(
        ord(c) == 127 or (ord(c) < 32 and c not in "\n\t") for c in text
    ):
        raise ValueError("unsupported catalogue text")
    return json.dumps(text, ensure_ascii=True)


def render(catalogue):
    rows = [
        "// Generated from libraryOS/linux_compat/rootfs_defaults.tsv.",
        "// Run scripts/kagiroi_linux_boot_defaults.py --check to check for drift.",
        "",
        "use super::RootfsDefault;",
        "",
        "pub const DEFAULTS: &[RootfsDefault] = &[",
    ]
    names = set()
    for line in catalogue.splitlines():
        if not line or line.startswith("#"):
            continue
        kind, raw_mode, path, encoded = line.split("\t")
        mode = int(raw_mode, 8)
        text = json.loads(encoded)
        if not isinstance(text, str) or not (0 <= mode <= 0o777):
            raise ValueError("invalid catalogue record")
        if raw_mode != f"{mode:04o}" or not path.startswith("/") or path in names:
            raise ValueError("invalid or duplicate catalogue path")
        names.add(path)
        args = [literal(path)]
        if kind == "directory" and text == "":
            name = "Directory"
            args.append(f"0o{mode:o}")
        elif kind == "symlink" and mode == 0o777:
            name = "Symlink"
            args.append(literal(text))
        elif kind == "file":
            name = "File"
            args.extend([f"0o{mode:o}", literal(text)])
        else:
            raise ValueError("invalid catalogue kind or payload")
        prefix = f"    RootfsDefault::{name}("
        row = prefix + ", ".join(args) + "),"
        if len(row) <= 88:
            rows.append(row)
        else:
            rows.extend([prefix, *[f"        {arg}," for arg in args], "    ),"])
    rows.extend(["];", ""])
    return "\n".join(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    expected = render(CATALOGUE.read_text())
    if args.check:
        if ENTRIES.read_text() != expected:
            parser.error("LinuxCompat boot defaults snapshot differs from the catalogue")
    else:
        ENTRIES.write_text(expected)


if __name__ == "__main__":
    main()
