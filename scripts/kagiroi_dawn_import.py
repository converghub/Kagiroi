#!/usr/bin/env python3
"""Print a Dawn input script that transfers a local binary into the guest VFS."""
import argparse
import hashlib
import json
import re
from pathlib import Path


def import_steps(name, data):
    if not re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9_.-]{0,47}", name):
        raise ValueError("guest filename must contain 1–48 ASCII filename characters")
    # Each command fits the guest's 256-character line editor. Keep the full
    # transaction within the 8192-action budget of one capture.
    if len(data) > 3072:
        raise ValueError("one capture can transfer at most 3072 bytes")
    commands = [f"fs import begin {name} {len(data)} {hashlib.sha256(data).hexdigest()}"]
    for start in range(0, len(data), 96):
        commands.append(f"fs import chunk {start} {data[start:start+96].hex()}")
    commands.append("fs import finish")
    steps = []
    for command in commands:
        steps.extend([{"op":"text", "text":command}, {"op":"key","chord":["ret"]},
                      {"op":"wait","ms":120}])
    return {"version":1, "steps":[*steps, {"op":"capture","count":1,"interval_ms":0}]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--name", help="guest VFS name (defaults to the local basename)")
    args = parser.parse_args()
    try:
        with args.file.open("rb") as source:
            script = import_steps(args.name or args.file.name, source.read(3073))
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(script, indent=2))


if __name__ == "__main__":
    main()
