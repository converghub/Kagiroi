#!/usr/bin/env python3
"""List active checkout leases and their local changes under an independent lane root."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import time


def git(lane, *args):
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(lane), "-c", "core.fsmonitor=false",
         "--literal-pathspecs", *args], timeout=10
    )


def paths(output):
    return {os.fsdecode(name) for name in output.split(b"\0") if name}


def active_lanes(root, focus):
    for folder in sorted(root.iterdir()):
        if folder.is_symlink() or not folder.is_dir():
            continue
        config = folder / ".git" / "kagiroi"
        manifest = config / "parallel-workspace.json"
        lease = config / "parallel-workspace-lease.json"
        if not manifest.is_file() or not lease.is_file():
            continue
        try:
            info = json.loads(manifest.read_bytes())
            record = json.loads(lease.read_bytes())
            if (record["state"] != "active" or record["lease_expires_at_unix"] <= time.time()
                    or Path(info["workspace"]).resolve() != folder):
                continue
            head = git(folder, "rev-parse", "HEAD").decode().strip()
            branch = git(folder, "branch", "--show-current").decode().strip()
            # Include staged, unstaged and new paths, even when the branch moved
            # since its original baseline. No Git index refresh is needed.
            dirty = paths(git(folder, "diff", "--no-ext-diff", "--name-only", "-z", "HEAD", "--", *focus))
            dirty |= paths(git(folder, "ls-files", "--others", "--exclude-standard", "-z", "--", *focus))
            base = info["source_commit"]
            if not isinstance(base, str) or len(base) != 40 or any(c not in "0123456789abcdef" for c in base):
                raise ValueError("invalid lane baseline")
            committed = paths(git(folder, "diff", "--no-ext-diff", "--name-only", "-z", base, head, "--", *focus))
            if not focus or dirty or committed:
                yield {"lane": folder.name, "owner": record["owner"], "branch": branch, "head": head,
                       "uncommitted": sorted(dirty), "committed_since_creation": sorted(committed)}
        except (OSError, KeyError, ValueError, TypeError, subprocess.SubprocessError) as error:
            yield {"lane": folder.name, "unavailable": str(error)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, type=Path, help="parent of independent lane directories")
    parser.add_argument("--path", action="append", default=[], help="focus on a repo-relative path or directory")
    args = parser.parse_args()
    root = args.root.resolve(strict=True)
    if not root.is_dir() or any(Path(p).is_absolute() or ".." in Path(p).parts for p in args.path):
        parser.error("expected a lane root and repository-relative paths")
    for item in active_lanes(root, args.path):
        print(json.dumps(item, ensure_ascii=False))


if __name__ == "__main__":
    main()
