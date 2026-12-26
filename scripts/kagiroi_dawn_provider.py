#!/usr/bin/env python3
"""Install the five source-locked Dawn/VirGL runtime files in this checkout.

The first installation uses --from-checkout PATH to seed a per-user cache.
Later lanes can run this command without arguments. Build and evidence roots
are never shared. This installs an existing qualified macOS provider.
"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import tempfile

ROOT = Path(__file__).resolve().parents[1]
NAME = "qemu-virgl-metal-native-v19"
PREFIX = Path("out/toolchains") / NAME / "prefix"


def verify(path, expected, copy_to=None, executable=False):
    flags = os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK
    with os.fdopen(os.open(path, flags), "rb") as source:
        st = os.fstat(source.fileno())
        if not stat.S_ISREG(st.st_mode) or st.st_size > 64 * 1024 * 1024:
            raise ValueError(f"invalid provider file: {path}")
        if copy_to is not None:
            copy_to.parent.mkdir(parents=True, exist_ok=True)
        digest = hashlib.sha256()
        target = copy_to.open("xb") if copy_to is not None else None
        try:
            for block in iter(lambda: source.read(1 << 20), b""):
                digest.update(block)
                if target is not None:
                    target.write(block)
            if digest.hexdigest() != expected:
                raise ValueError(f"provider SHA-256 mismatch: {path}")
            if target is not None:
                os.fchmod(target.fileno(), 0o500 if executable else 0o400)
                target.flush()
                os.fsync(target.fileno())
            elif executable and not st.st_mode & stat.S_IXUSR:
                raise ValueError(f"provider is not executable: {path}")
        finally:
            if target is not None:
                target.close()


def materialize(source, destination, files, executable):
    destination.parent.mkdir(parents=True, exist_ok=True)
    lock = destination.parent / (".install-" + destination.name + ".lock")
    with os.fdopen(os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600), "r+") as guard:
        fcntl.flock(guard, fcntl.LOCK_EX)
        if destination.is_symlink():
            raise ValueError(f"refusing a linked provider: {destination}")
        if destination.exists():
            for path, digest in files.items():
                verify(destination / path, digest, executable=path == executable)
            return
        with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
            staged = Path(temp) / "prefix"
            for path, digest in files.items():
                verify(source / path, digest, staged / path, path == executable)
            staged.rename(destination)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-checkout", type=Path)
    parser.add_argument("--cache-dir", type=Path, help="directory for verified providers")
    args = parser.parse_args()
    lock = json.loads((ROOT / "xtask/support/toolchains" / NAME / "source-lock.json").read_bytes())
    executable = Path(lock["executable"]["path"]).relative_to(PREFIX)
    files = {Path(p).relative_to(PREFIX): d for p, d in lock["libraries"].items()}
    files[executable] = lock["executable"]["sha256"]
    cache = (args.cache_dir or Path.home() / ".kagiroi/toolchains") / NAME / lock["executable"]["sha256"]
    try:
        if (ROOT / PREFIX).is_dir():
            materialize(ROOT / PREFIX, ROOT / PREFIX, files, executable)
            print(ROOT / PREFIX / executable)
            return
        if args.from_checkout:
            materialize(args.from_checkout.resolve() / PREFIX, cache, files, executable)
        if not cache.is_dir():
            parser.error("no qualified provider cached: seed once with --from-checkout PATH")
        materialize(cache, ROOT / PREFIX, files, executable)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(ROOT / PREFIX / executable)


if __name__ == "__main__":
    main()
