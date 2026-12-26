#!/usr/bin/env python3
"""Canonical in-place Rust formatting entry.

In-place formatting is a source edit, not a broker flight: the broker rejects
formatter mutation before any child (`formatter_mutation_changes_source_generation`)
because such a flight could only end in `source_generation_changed_before_publish`.
This helper formats explicit repository `.rs` files, or the changed ones, with
`rustfmt --edition 2024` (one file at a time, never its `mod` children) and
prints the broker `cargo fmt --check` flight that verifies them. It grants no
authority and its own output is never format evidence.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
EXCLUDED_ROOTS = ("out/", "target/", "dist/", ".git/")


class FormatError(ValueError):
    pass


def changed_rust_paths(root):
    raw = subprocess.run(
        ["git", "-C", str(root), "status", "--porcelain=v1", "-z", "--untracked-files=all"],
        check=True, capture_output=True).stdout.decode("utf-8")
    entries = raw.split("\0")
    paths = []
    index = 0
    while index < len(entries) and entries[index]:
        status, path = entries[index][:2], entries[index][3:]
        index += 1
        if "R" in status or "C" in status:
            index += 1  # -z puts the rename/copy source after the destination.
        if "D" not in status and path.endswith(".rs"):
            paths.append(path)
    return sorted(set(paths))


def checked_paths(root, raw_paths):
    paths = []
    for raw in raw_paths:
        candidate = Path(raw)
        if candidate.is_absolute():
            candidate = Path(os.path.relpath(candidate, root))
        relative = candidate.as_posix()
        full = root / candidate
        if (relative.startswith("../") or relative == ".." or not relative.endswith(".rs")
                or relative.startswith(EXCLUDED_ROOTS)):
            raise FormatError(f"repository_rust_source_required:{raw}")
        if full.is_symlink() or not full.is_file():
            raise FormatError(f"regular_rust_source_required:{raw}")
        if not full.resolve().is_relative_to(root):
            raise FormatError(f"repository_rust_source_required:{raw}")
        paths.append(relative)
    if not paths:
        raise FormatError("no_rust_sources_selected")
    return sorted(set(paths))


def check_command():
    # The canonical format gate; per-file `rustfmt --check` would also follow
    # `mod` children that this helper deliberately leaves alone.
    return ("out/broker/bin/kagiroi-broker --scope fmt "
            "--execution-class authority-free-local-diagnostic --timeout-secs 600 -- "
            "cargo fmt --check")


def rustfmt_text(run, root, source):
    """Format one file's text alone; stdin mode never follows `mod` children."""
    done = run(["rustfmt", "--edition", "2024", "--emit", "stdout"], cwd=root,
               input=source, capture_output=True)
    if done.returncode != 0:
        raise FormatError("rustfmt_failed:" + done.stderr.decode("utf-8", "replace").strip())
    return done.stdout


def clean_at_head(run, root, path):
    """`--changed` keeps never-formatted files (e.g. include! fragments) as they are."""
    head = subprocess.run(["git", "-C", str(root), "show", f"HEAD:{path}"], capture_output=True)
    if head.returncode != 0:
        return True  # new file
    return rustfmt_text(run, root, head.stdout) == head.stdout


def main(argv=None, root=ROOT, run=subprocess.run):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--changed", action="store_true",
                        help="format changed or untracked .rs files that were rustfmt-clean at HEAD")
    parser.add_argument("paths", nargs="*", help="repository .rs files")
    arguments = parser.parse_args(argv)
    if arguments.changed == bool(arguments.paths):
        parser.error("pass either --changed or explicit .rs paths")
    try:
        raw_paths = changed_rust_paths(root) if arguments.changed else arguments.paths
        paths = checked_paths(root, raw_paths)
        skipped = []
        if arguments.changed:
            skipped = [path for path in paths if not clean_at_head(run, root, path)]
            paths = [path for path in paths if path not in skipped]
        for path in paths:
            source = (root / path).read_bytes()
            formatted = rustfmt_text(run, root, source)
            if formatted != source:
                (root / path).write_bytes(formatted)
    except FormatError as error:
        print(f"kagiroi_rustfmt_in_place: {error}", file=sys.stderr)
        return 2
    if skipped:
        print("skipped (not rustfmt-clean at HEAD):", *skipped, sep="\n  ")
    if not paths:
        return 0
    print("formatted (source edit, not evidence):", *paths, sep="\n  ")
    print("verify with a fresh broker flight:\n  " + check_command())
    return 0

if __name__ == "__main__":
    sys.exit(main())
