#!/usr/bin/env python3
"""Prove installation and removal on a fresh, offline desktop disk.

Every program of `apps/shelf` is put in, one after the other in the order of
the shelf, and the last one is taken out again. The package manager in the
guest publishes a generation for each choice.
Verification reopens the original and final disks and the boot receipts. No
screen or serial output is used as a verdict. Application behavior and
release acceptance are outside the scope of this development check.
"""
import argparse
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time

if sys.version_info < (3, 11):
    raise SystemExit("kagiroi_shelf_trial.py needs Python 3.11 or later")

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "scripts"), str(ROOT / "apps/abi_resolver")]

import bundle
import kagiroi_dawn_record as dawn
import kagiroi_update as update
from evolution import pack, session
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_json, regular, write_json
from probe import digest, encode

AREA = ROOT / "out/review/shelf-trial"
# In the order of the shelf. `shelf_install.rs` claims the files of these only.
NAMES = ("assemblium", "calendar", "files", "memo", "paint", "sums", "tiles", "timer")
FIRST, LAST = 1, len(NAMES) + 2
SCHEMA = "kagiroi.shelf_install_trial.v2"
REBUILD = [flag for flag in session.INPUTS if flag != "--no-build"]
INPUT = {"version": 1, "steps": [
    {"op": "wait", "ms": 13000}, {"op": "key", "chord": ["ctrl", "p"]},
    {"op": "wait", "ms": 550}, {"op": "text", "text": "shelf"},
    {"op": "wait", "ms": 750}, {"op": "key", "chord": ["ret"]},
    {"op": "wait", "ms": 2500}, {"op": "key", "chord": ["tab"]},
    {"op": "wait", "ms": 800}, {"op": "key", "chord": ["ret"]},
    # The next of the shelf, and in with it.
    *[step for _ in NAMES[1:] for step in (
        {"op": "wait", "ms": 6000}, {"op": "key", "chord": ["right"]},
        {"op": "wait", "ms": 1200}, {"op": "key", "chord": ["ret"]})],
    # The keyboard stays with the chosen program: past "open" lies "take out".
    {"op": "wait", "ms": 6000}, {"op": "key", "chord": ["tab"]},
    {"op": "wait", "ms": 320}, {"op": "key", "chord": ["tab"]},
    {"op": "wait", "ms": 320}, {"op": "key", "chord": ["ret"]},
    {"op": "wait", "ms": 5000},
]}


def recipes():
    """Repack every current recipe, with its pinned runtime and the shared library."""
    names = sorted(path.parent.name for path in (ROOT / update.SHELF).glob(f"*/{update.MANIFEST}"))
    equal(names, list(NAMES), "unexpected programs on the shelf")
    made = []
    with tempfile.TemporaryDirectory(prefix="kagiroi-shelf-") as tmp:
        for name in NAMES:
            scratch = Path(tmp) / name
            scratch.mkdir()
            source = update.shelf_source(ROOT / update.SHELF / name, scratch)
            check(source is not None, "prepare Assemblium with kagiroi_assemblium.py first")
            meta, text = update.described(source)
            check(meta["name"] == name and meta["version"], "unexpected shelf recipe")
            key = update.pack(source, text, scratch / "expected.kpkg")
            check(re.fullmatch("sha256:[0-9a-f]{64}", key), "invalid package identifier")
            made.append({"name": name, "version": meta["version"], "id": key})
    return made


def listing(path, sequence):
    """Use the package verifier for objects, signatures and the index, then read the generations."""
    regular(path)
    checked = update.tool("image", "verify", "--disk", path)
    rows = update.tool("image", "list", "--disk", path)
    check(checked["schema"] == "kagiroi.pkg.store_image_verify.v1" and checked["status"] == "ok"
          and rows["schema"] == "kagiroi.pkg.store_image_list.v1", "unexpected package reports")
    # The two superblocks take turns, the first one first.
    slot = (sequence - 1) % 2
    for key, value in {**DIAGNOSTIC, "disk": True, "base": update.STORELESS_BYTES, "slot": slot,
                       "sequence": sequence, "generations": sequence + 2,
                       "rollback_records": 0, "rollbacks": [], "gate_records": 0}.items():
        equal(rows[key], value, "unexpected disk field " + key)
    for key in ("image", "disk", "sequence", "base", "slot", "current", "index_sha256", "generations"):
        equal(checked[key], rows[key], "verified a different image: " + key)
    check(rows["staged"] is False and rows["trials"] == [], "unrelated trial or staged update")
    if sequence == LAST:
        equal(checked["slots"], [{"slot": at, "valid": True, "sequence": sequence - (at != slot)}
                                 for at in (0, 1)], "missing install slot")
    else:
        check(checked["slots"][1]["valid"] is False, "initial disk already used")
    return rows


def generations(rows, sequence, expected):
    entries = rows["generation_list"]
    equal([(g["profile"], g["number"], g["current"]) for g in entries],
          [("system", 1, True), *[("user", i, i == sequence) for i in range(1, sequence + 1)],
           ("shelf", 1, True)], "unexpected generation history")
    system, *users, shelf = entries
    check([p["name"] for p in system["packages"]] == ["commands", "kagiroi-live-swap"],
          "incomplete initial system")
    ids = [g["id"] for g in entries]
    check(len(set(ids)) == len(ids) and all(re.fullmatch("sha256:[0-9a-f]{64}", key) for key in ids),
          "invalid generation identifiers")
    equal(rows["current"], {g["profile"]: {"number": g["number"], "id": g["id"]}
                            for g in (system, users[-1])}, "wrong active generation")
    offered = shelf["packages"]
    equal([{key: one[key] for key in ("name", "version", "id")} for one in offered], expected,
          "wrong package on shelf")
    check(all(one["kind"] == "elf" and one["layout"] == "prefix" for one in offered), "unexpected package form")
    # Nothing, then one more each time in the order of the shelf, then all but the last.
    history = [*(offered[:held] for held in range(len(offered) + 1)), offered[:-1]]
    equal([g["packages"] for g in users], history[:sequence], "wrong installation history")
    return system, users, shelf


def installation(work, expected):
    before = listing(work / "before.img", FIRST)
    after = listing(work / "disk.img", LAST)
    first, empty, offered = generations(before, FIRST, expected)
    system, users, shelf = generations(after, LAST, expected)
    equal([system, {**users[0], "current": True}, shelf], [first, empty[0], offered],
          "unrelated package changes")
    equal(before["packages"], after["packages"], "unexpected additional packages")

    # image verify has validated both superblocks. Check that the other slot
    # really selected the generation with every program, not just that the
    # final index lists it.
    with (work / "disk.img").open("rb") as disk:
        disk.seek(update.STORELESS_BYTES + 4096 * (LAST % 2))
        slot = disk.read(4096)
        offset, size, sha = struct.unpack_from("<QQ32s", slot, 32)
        check(0 < size <= 1 << 20 and offset + size <= after["image_bytes"], "invalid install index")
        disk.seek(update.STORELESS_BYTES + offset)
        index = disk.read(size)
        check(len(index) == size and digest(index) == sha.hex(), "changed install index")
        for start, group in ((88, system), (128, users[-2])):
            number, key = struct.unpack_from("<Q32s", slot, start)
            equal([number, "sha256:" + key.hex()], [group["number"], group["id"]],
                  "wrong profile in install slot")
    return {"packages": expected, "sequences": [before["sequence"], after["sequence"]],
            "user_generations": [g["number"] for g in users], "user_ids": [g["id"] for g in users],
            "indices": [before["index_sha256"], "sha256:" + sha.hex(), after["index_sha256"]]}


def evidence(work, generation):
    for name in (*session.EVIDENCE, "input.json", "begin.json", "firmware.bin", "before.img", "disk.img",
                 "boot/logs/qemu-run-outcome.json"):
        path = work / name
        check(path.resolve(strict=True) == path, "linked trial evidence")
        regular(path)
    start = read_json(work / "begin.json")
    expected = recipes()
    equal(start, {**DIAGNOSTIC, "generation": generation, "started": start["started"],
                  "packages": expected, "disk": file_sha(work / "before.img")}, "changed initial disk or source")
    equal(read_json(work / "input.json"), INPUT, "changed shelf inputs")
    equal(session._bound_broker(work, work / "disk.img", REBUILD, private=False), generation,
          "image built from another source")
    image = file_sha(work / "firmware.bin")
    pack.check_system(image, image=work / "firmware.bin")
    return {**DIAGNOSTIC, "schema": SCHEMA, "generation": "sha256:" + generation,
            **installation(work, expected), "image": image, "machine": session.hardware(work),
            "boot_id": read_json(work / "boot/logs/run-meta.json")["boot_id"],
            "initial_disk": start["disk"], "final_disk": file_sha(work / "disk.img"),
            "receipts": {name: file_sha(work / name) for name in session.EVIDENCE[:4]},
            "inputs": {name: file_sha(work / name) for name in (*session.EVIDENCE[4:], "input.json", "begin.json")}}


def clone(source, target):
    regular(source)
    check(not target.exists() and not target.is_symlink(), "existing trial copy")
    subprocess.run(["/bin/cp", "-c", source, target], check=True, stdin=subprocess.DEVNULL)


def prepare(work, generation):
    # The development cycle can already have opened the command's output log.
    for entry in work.iterdir():
        check(entry.name == "prepare.log" and entry.is_file() and not entry.is_symlink(),
              "expected an empty trial directory")
    equal(session.preflight(None), generation, "wrong source before boot")
    disk = work / "disk.img"
    check(update.prepare(disk) == "created", "expected a fresh desktop disk")
    expected = recipes()
    generations(listing(disk, FIRST), FIRST, expected)
    clone(disk, work / "before.img")
    initial = file_sha(work / "before.img")
    equal(file_sha(disk), initial, "disk changed during copy")
    write_json(work / "input.json", INPUT)
    started = time.time_ns()
    write_json(work / "begin.json", {**DIAGNOSTIC, "started": started, "generation": generation,
                                     "disk": initial, "packages": expected})
    status = dawn.main(["record", "--input-only", "--headless", "--renderer", "cpu", "--shared-guest-slot",
                        "--desktop-disk", str(disk), "--out", str(work / "boot"),
                        "--script", str(work / "input.json"), "--timeout-secs", "1800"], rebuild_logs=True)
    check(status == 0, "desktop shelf trial failed")
    session.copy_broker_records(work, started)
    image = bundle.boot_digest()
    clone(ROOT / "out/images/uefi-aarch64.bin", work / "firmware.bin")
    equal(file_sha(work / "firmware.bin"), image, "image changed during copy")
    value = evidence(work, generation)
    equal(session.preflight(None), generation, "source changed during the trial")
    write_json(work / "witness.json", value)
    return value


def verify(work, generation):
    regular(work / "witness.json")
    value = evidence(work, generation)
    check((work / "witness.json").read_bytes() == encode(value), "changed shelf witness")
    return value


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=("prepare", "verify"))
    parser.add_argument("work", type=Path)
    parser.add_argument("--generation", required=True)
    args = parser.parse_args(argv)
    work = args.work
    check(work.is_absolute() and work.parent == AREA and re.fullmatch(r"attempt-[a-zA-Z0-9_-]+", work.name)
          and work.resolve(strict=True) == work and work.is_dir(), "invalid shelf trial directory")
    generation = args.generation.removeprefix("sha256:")
    check(re.fullmatch("[0-9a-f]{64}", generation), "invalid source generation")
    value = (prepare if args.action == "prepare" else verify)(work, generation)
    print(encode(value).decode("ascii"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
