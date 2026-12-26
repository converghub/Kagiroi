#!/usr/bin/env python3
"""Apply the fixed follow-up patches after verified proposal postimages."""
from pathlib import Path
import hashlib
import json
import os
import subprocess
import argparse

HERE = Path(__file__).resolve().parent
OUT = HERE.parents[3] / "out/toolchains/qemu-virgl-metal-native-v19"

def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()

def main():
    parser = argparse.ArgumentParser()
    choice = parser.add_mutually_exclusive_group()
    choice.add_argument("--feature", action="store_true")
    choice.add_argument("--cocoa", action="store_true")
    choice.add_argument("--ledger", action="store_true")
    choice.add_argument("--initial", action="store_true")
    choice.add_argument("--retire", action="store_true")
    choice.add_argument("--display", action="store_true")
    choice.add_argument("--display-type", action="store_true")
    choice.add_argument("--present", action="store_true")
    choice.add_argument("--scanout", action="store_true")
    choice.add_argument("--observer", action="store_true")
    choice.add_argument("--content", action="store_true")
    choice.add_argument("--metal-scanout", action="store_true")
    choice.add_argument("--startup-window", action="store_true")
    choice.add_argument("--visible-startup", action="store_true")
    choice.add_argument("--front-regardless", action="store_true")
    args = parser.parse_args()
    name = "front-regardless-corrections.json" if args.front_regardless else "visible-startup-corrections.json" if args.visible_startup else "startup-corrections.json" if args.startup_window else "metal-corrections.json" if args.metal_scanout else "content-corrections.json" if args.content else "observer-corrections.json" if args.observer else "scanout-corrections.json" if args.scanout else "present-corrections.json" if args.present else "display-type-corrections.json" if args.display_type else "display-corrections.json" if args.display else "retire-corrections.json" if args.retire else "initial-corrections.json" if args.initial else "ledger-corrections.json" if args.ledger else "cocoa-corrections.json" if args.cocoa else "feature-corrections.json" if args.feature else "corrections.json"
    lock = json.loads((HERE / name).read_text())
    for f in lock["files"]:
        path = OUT / "sources" / f["project"] / f["relative_path"]
        if f.get("new_file", False):
            if path.exists() or path.is_symlink():
                raise SystemExit("native_correction_new_file_exists")
        elif path.is_symlink() or sha(path) != f["preimage_sha256"]:
            raise SystemExit("native_correction_preimage_mismatch")
    source = OUT / "sources/qemu"
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(source.parent))
    for p in lock["patches"]:
        patch = HERE / "patches" / p["path"]
        if sha(patch) != p["sha256"]:
            raise SystemExit("native_correction_patch_mismatch")
        subprocess.run(["git", "apply", "--check", str(patch)], cwd=source, env=env, check=True)
        subprocess.run(["git", "apply", str(patch)], cwd=source, env=env, check=True)
    for f in lock["files"]:
        if sha(OUT / "sources" / f["project"] / f["relative_path"]) != f["postimage_sha256"]:
            raise SystemExit("native_correction_postimage_mismatch")
    print(json.dumps({"corrected": lock, "guest_started": False}))

if __name__ == "__main__":
    main()
