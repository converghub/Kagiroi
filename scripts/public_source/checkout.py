#!/usr/bin/env python3
"""Verify an untouched source distribution and optionally create its local Git history."""

import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = "SOURCE_DISTRIBUTION.json"
# A person who only wants to build gets the same commit on every machine, and
# nothing in it says who made it, where, or when.
AUTHOR = "Kagiroi source snapshot <snapshot@kagiroi.invalid>"
DATE = "2000-01-01T00:00:00+00:00"


def read_tree(root):
    """Only the actual, regular files under root are eligible for the initial commit."""
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root).as_posix()
        info = path.lstat()
        mode = info.st_mode
        if (path.name.casefold() == ".git" or "\\" in name
                or any(ord(char) < 32 for char in name)):
            raise ValueError(f"unexpected entry {name!r}, use a fresh extraction")
        if stat.S_ISDIR(mode):
            continue
        if not stat.S_ISREG(mode) or info.st_nlink != 1:
            raise ValueError(f"expected a regular file without links at {name!r}")
        data = path.read_bytes()
        record = {"mode": "100755" if mode & stat.S_IXUSR else "100644",
                  "sha256": hashlib.sha256(data).hexdigest()}
        yield name, record, data


def verify(root):
    files = {}
    metadata = None
    for name, record, data in read_tree(root):
        files[name] = record
        if name == MANIFEST:
            metadata = json.loads(data)
    if files.get(MANIFEST, {}).get("mode") != "100644":
        raise ValueError(f"expected {MANIFEST} in an extracted source distribution")
    if (not isinstance(metadata, dict)
            or metadata.get("profile") != "kagiroi.source.v1"
            or metadata.get("license") != "Apache-2.0"
            or not isinstance(metadata.get("source_commit"), str)
            or not re.fullmatch("[0-9a-f]{40}", metadata["source_commit"])):
        raise ValueError("invalid distribution metadata")
    inventory = metadata.get("files")
    if not isinstance(inventory, dict) or "LICENSE" not in inventory or MANIFEST in inventory:
        raise ValueError("invalid distribution inventory")
    unexpected = set(inventory) ^ (set(files) - {MANIFEST})
    if unexpected:
        raise ValueError(f"missing or unexpected file {min(unexpected)!r}")
    for name, record in inventory.items():
        if record != files[name]:
            raise ValueError(f"content or executable bit changed for {name!r}")
    return metadata["source_commit"], files


def signature(author=AUTHOR, date=DATE):
    """The author line of the first commit.

    The commit cannot be taken back once it is published, so an ordinary mail
    address and a date without its time zone are refused.
    """
    if not re.fullmatch(r"[^<>\x00-\x1f\x7f]*[^<>\x00-\x20\x7f] "
                        r"<[0-9A-Za-z+_.-]+@(?:users\.noreply\.github\.com|kagiroi\.invalid)>", author):
        raise ValueError("--author takes 'NAME <ID+USER@users.noreply.github.com>'")
    try:
        moment = datetime.fromisoformat(date)
    except ValueError:
        moment = None
    if moment is None or moment.tzinfo is None or moment.timestamp() < 0:
        raise ValueError("--date takes a date with its time zone, such as 2027-01-31T12:00:00+00:00")
    return f"{author} {int(moment.timestamp())} {moment:%z}"


def write_snapshot(stream, root, source, files, by):
    """Feed Git one verified file at a time, including ignored files.

    The inventory describes the archive, so it stays out of the commit.
    """
    stream.write(f"commit refs/heads/main\ncommitter {by}\n".encode())
    message = f"chore(source): 配布版 {source} を初期化する\n".encode()
    stream.write(b"data %d\n" % len(message) + message + b"\n")
    remaining = files.copy()
    for name, record, data in read_tree(root):
        if remaining.pop(name, None) != record:
            raise ValueError(f"extraction changed during import at {name!r}")
        if name == MANIFEST:
            continue
        mode = record["mode"]
        quoted = json.dumps(name, ensure_ascii=False)
        stream.write(f"M {mode} inline {quoted}\ndata {len(data)}\n".encode())
        stream.write(data)
        stream.write(b"\n")
    if remaining:
        raise ValueError(f"extraction changed during import at {min(remaining)!r}")
    stream.write(b"done\n")


def initialize(root, source, files, by=signature()):
    """Import exactly the verified bytes, without filters, hooks or user identity."""
    with tempfile.TemporaryDirectory(dir=root.parent) as directory:
        env = {"PATH": os.environ["PATH"], "HOME": directory, "GIT_CONFIG_NOSYSTEM": "1",
               "GIT_CONFIG_GLOBAL": os.devnull, "LC_ALL": "C"}

        subprocess.run(["git", "init", "--quiet", "--template=", "--initial-branch=main"],
                       cwd=directory, env=env, check=True)
        command = ["git", "fast-import", "--quiet", "--done"]
        with subprocess.Popen(command, cwd=directory, env=env, stdin=subprocess.PIPE) as process:
            try:
                write_snapshot(process.stdin, root, source, files, by)
            except (ValueError, OSError):
                process.kill()
                process.communicate()  # Drain buffered input without masking the verification error.
                raise
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, command)
        subprocess.run(["git", "read-tree", "HEAD"], cwd=directory, env=env, check=True)
        if verify(root)[1] != files:
            raise ValueError("extraction changed during import")
        exclude = Path(directory) / ".git/info/exclude"
        exclude.parent.mkdir(exist_ok=True)
        exclude.write_text(f"/{MANIFEST}\n", encoding="utf-8")
        (Path(directory) / ".git").rename(root / ".git")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--init-git", action="store_true",
                        help="initialize a new main branch with one local snapshot commit")
    parser.add_argument("--author", metavar="'NAME <MAIL>'",
                        help="with --init-git, the author of that commit, with a GitHub noreply address "
                             f"(default: {AUTHOR})")
    parser.add_argument("--date", metavar="DATE",
                        help=f"with --init-git, the date of that commit with its time zone (default: {DATE})")
    args = parser.parse_args()
    if not args.init_git and (args.author is not None or args.date is not None):
        parser.error("--author and --date need --init-git")
    try:
        by = signature(AUTHOR if args.author is None else args.author, DATE if args.date is None else args.date)
        source, files = verify(ROOT)
        if args.init_git:
            initialize(ROOT, source, files, by)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print(f"verified {len(files) - 1} files from {source}")
    if args.init_git:
        print("created a local Git repository on main")


if __name__ == "__main__":
    main()
