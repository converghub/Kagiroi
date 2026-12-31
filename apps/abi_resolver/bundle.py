#!/usr/bin/env python3
"""Build a fresh desktop trial disk for one split, or an offline reference tree."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import runpy
import secrets
import shutil
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

from elf import dynamic, soname
from probe import digest, encode, valid_expectation

RUNTIME = ("guest.py", "resolve.py", "journal.py", "elf.py", "probe.py")
CORPUS = HERE / "corpus.json"
MANIFEST = """format = "kagiroi-package-v1"
name = "trial"
version = "1.0"
kind = "elf"
arch = "aarch64"
runtime = "linux"
apply = "next-launch"
layout = "prefix"
[source]
type = "local-dev"
[[entry]]
command = "trial"
path = "guest.py"
"""


def runtime_hash():
    return digest(encode({p: digest((HERE / p).read_bytes()) for p in RUNTIME}))


def boot_digest(path=None):
    # The desktop boots one image, including the kernel and initramfs.
    with open(path or ROOT / "out/images/uefi-aarch64.bin", "rb") as image:
        return hashlib.file_digest(image, "sha256").hexdigest()


def corpus():
    data = json.loads(CORPUS.read_bytes())
    for split in ("learn", "holdout"):
        if len(data["sets"][split]) != 100:
            raise ValueError("expected two cohorts of 100")
    rows = data["sets"]["learn"] + data["sets"]["holdout"]
    for field in ("source", "command", "package", "sha256"):
        if len({x[field] for x in rows}) != 200:
            raise ValueError("overlap: " + field)
    for row in rows:
        soname(row["command"])
        if (not valid_expectation(row["expected"])
                or not valid_expectation(row.get("file_expected", row["expected"]))):
            raise ValueError("inconclusive oracle")
    return data


def inputs(cache, data):
    tools = runpy.run_path(str(ROOT / "scripts/build_compat_rootfs.py"))
    if tools["sha256_file"](ROOT / "dist/compat/rootfs.cpio") != data["rootfs"]:
        raise ValueError("unexpected base rootfs")
    pkgs = tools["parse_packages"](tools["cpp_packages"](tools["DEFAULT_CACHE"]))

    def extract(entry):
        key = entry["package"]
        meta = pkgs[key]
        if meta["Architecture"] != "arm64" or any(
                meta[k] != v for k, v in data["debs"][key].items()):
            raise ValueError("unpinned Debian package")
        if "source" in entry and entry["source"] != meta.get("Source", key).split()[0]:
            raise ValueError("source identity mismatch")
        path = tools["DEFAULT_CACHE"] / Path(meta["Filename"]).name
        if not tools["matches_package"](path, meta):
            path = tools["download_pkg"](pkgs, key, cache)
        archive = subprocess.check_output(["bsdtar", "-xOf", path, "data.tar.*"])
        with tarfile.open(fileobj=io.BytesIO(archive)) as deb:
            member = deb.getmember("./" + entry["path"])
            if not member.isreg() or member.size > 10_000_000:
                raise ValueError("invalid member")
            raw = deb.extractfile(member).read()
        if digest(raw) != entry["sha256"]:
            raise ValueError("ELF mismatch")
        return raw
    return extract


def stage(folder, cases, providers, extract):
    """Package inputs only. No per-executable search paths or outcomes."""
    folder.mkdir()
    (folder / "bin").mkdir()
    for name in RUNTIME:
        shutil.copyfile(HERE / name, folder / name)
    (folder / "guest.py").chmod(0o755)
    queue = []
    pool = {}
    for case in cases:
        path = folder / "bin" / soname(case["command"])
        raw = extract(case)
        queue.extend(dynamic(raw)[1])
        path.write_bytes(raw)
        path.chmod(0o755)
    while queue:
        name = queue.pop()
        if name in pool or name not in providers:
            continue
        raw = extract(providers[name])
        actual, imports = dynamic(raw)
        if actual != name:
            raise ValueError("incorrect provider")
        queue.extend(imports)
        pool[name] = digest(raw)
        directory = folder / "pool" / pool[name]
        directory.mkdir(parents=True)
        (directory / name).write_bytes(raw)
    return pool


def typed(line):
    """The steps that run a line of the terminal from wherever the desktop is.

    With a disk it starts at its home, a fresh one with a guide in front. The
    search takes a line behind ">" and brings up the terminal that runs it."""
    return [{"op": "key", "chord": ["ctrl", "p"]}, {"op": "wait", "ms": 600},
            {"op": "text", "text": ">" + line}, {"op": "wait", "ms": 600},
            {"op": "key", "chord": ["ret"]}]


def disk(work, folder, wait_ms):
    update = runpy.run_path(str(ROOT / "scripts/kagiroi_update.py"))
    # A fresh checkout, or one whose build output was reclaimed, has none yet.
    if not (ROOT / update["TOOL"]).is_file():
        update["build_tool"]()
    tool = update["tool"]
    manifest = work / "trial.toml"
    manifest.write_text(MANIFEST)
    pkg, store = work / "trial.kpkg", work / "store"
    package = tool("pack", "--manifest", manifest, "--from-dir", folder, "--out", pkg)
    tool("store", "init", "--store", store, "--system", pkg)
    image = tool("disk", "create", "--store", store, "--out", work / "disk.img",
                 "--spare-bytes", 1 << 24)
    (work / "pack.json").write_bytes(encode({"package": package, "image": image}))
    if wait_ms is None:
        return
    command = "run --emit trial01 python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py"
    steps = [{"op": "wait", "ms": 2000}, *typed(command), {"op": "wait", "ms": wait_ms}]
    (work / "input.json").write_bytes(encode({"version": 1, "steps": steps}))


def public_cases(data, role):
    rows = sum(data["sets"].values(), []) if role == "reference" else data["sets"][role]
    for row in rows:
        case = {k: row[k] for k in ("command", "args", "stdin", "sha256")}
        if role == "learn":
            case["expected"] = row.get("file_expected", row["expected"])
        yield case


def prepare(role, work, cache, learned, wait):
    data = corpus()
    policy = None
    if role == "holdout":
        if not learned:
            raise ValueError("holdout requires a verified learning trial")
        from verify import verified
        result = verified(learned)
        if result["role"] != "learn":
            raise ValueError("expected a learning trial")
        policy = result["policy"]
    elif learned:
        raise ValueError("unexpected policy")
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    folder = work / "payload"
    rows = sum(data["sets"].values(), []) if role == "reference" else data["sets"][role]
    pool = stage(folder, rows, data["providers"], inputs(cache, data))
    config = {"role": role, "run": secrets.token_hex(32), "providers": pool,
              "cases": list(public_cases(data, role)), "runtime": runtime_hash(),
              "corpus": digest(CORPUS.read_bytes())}
    if role != "reference":
        config["boot_image"] = boot_digest()
    if policy is not None:
        if result["boot_image"] != config["boot_image"]:
            raise ValueError("boot image changed since learning")
        config["policy"] = policy
        config["learned"] = result["trial"]
    (folder / "trial.json").write_bytes(encode(config))
    if role == "reference":
        shutil.copyfile(HERE / "reference_guest.py", folder / "guest.py")
        import reference
        reference.prepare(folder, work / "linux", cache)
    else:
        disk(work, folder, wait)
    print(role, digest(encode(config)), len(pool), "providers")


def deploy(work, learned, executable, libraries):
    """Build an independent disk for a local ELF and explicitly supplied DSOs."""
    from verify import verified
    record = verified(learned)
    if record["role"] != "learn" or record["regressions"]:
        raise ValueError("expected a verified learning trial")
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    folder = work / "payload"
    key = soname(executable.name)
    providers = {}
    entries = {}
    for path in [executable, *libraries]:
        raw = path.read_bytes()
        name, _ = dynamic(raw)
        entries[path] = {"file": path, "sha256": digest(raw)}
        if path != executable:
            if not name or name in providers:
                raise ValueError("missing or duplicate SONAME")
            providers[name] = entries[path]
    entry = dict(entries[executable], command=key)

    def pinned(item):
        raw = item["file"].read_bytes()
        if digest(raw) != item["sha256"]:
            raise ValueError("input changed")
        return raw

    pool = stage(folder, [entry], providers, pinned)
    config = {"role": "launch", "policy": record["policy"], "providers": pool,
              "runtime": record["runtime"], "learned": record["trial"]}
    (folder / "trial.json").write_bytes(encode(config))
    disk(work, folder, None)
    print("run python3.11 -I -S -B /opt/kagiroi/pkg/trial/guest.py launch "
          "/opt/kagiroi/pkg/trial/bin/" + key)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("role", choices=("learn", "holdout", "reference", "launch"))
    parser.add_argument("work", type=Path)
    parser.add_argument("--cache", type=Path, default=ROOT / "out/abi-debs")
    parser.add_argument("--learned", type=Path)
    parser.add_argument("--wait-ms", type=int, default=135000)
    parser.add_argument("--program", type=Path)
    parser.add_argument("--library", action="append", type=Path, default=[])
    args = parser.parse_args()
    if args.role == "launch":
        if not args.learned or not args.program:
            parser.error("launch needs --learned and --program")
        deploy(args.work, args.learned, args.program, args.library)
    elif args.program or args.library:
        parser.error("program and libraries apply only to launch")
    else:
        prepare(args.role, args.work, args.cache, args.learned, args.wait_ms)
