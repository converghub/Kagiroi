#!/usr/bin/env python3
"""Linux ARM64 conditions on a desktop image of the current source, for the development check.

prepare: rebuild the ordinary desktop image through the broker, keep a copy of
the exact image, then run the same probe programs on Linux and on that image.
verify: re-read every record without booting anything.

The result is a local diagnostic. It says which conditions gave Linux's
answer on this image, and never that an arbitrary application works.
"""
import argparse
import contextlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import time

if sys.version_info < (3, 11):
    raise SystemExit("live_witness.py needs Python 3.11 or later")

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import bundle
import check_platform
from diagnostics.guest import CASES, HIGH_CASES
from evolution import pack, session
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_json, witness, write_json
from probe import encode

SCHEMA = "kagiroi.linux_abi_live_witness.v1"
PROFILES = {"standard": ("--every-rule",), "high": ("--high-numbers",)}
BUILD_SCRIPT = {"version": 1, "steps": [{"op": "wait", "ms": 1000}]}
REBUILD = [flag for flag in session.INPUTS if flag != "--no-build"]
# Without a program these calls are refused, as a build without the rules
# refuses them: the probe reports these words and zeros. Any other outcome in
# these rows is a failure, a pass included, so that a changed default has to
# change this table.
ENOENT, EEXIST, ENOSYS = -2, -17, -38
REFUSED = {("deadline", 0): {0: ENOSYS}, ("restart", 0): {30: ENOSYS},
           # A pipe opened by its number's name, and the use of semaphores.
           ("services", 1): {1: ENOENT, 2: ENOENT, 3: ENOENT, 4: EEXIST},
           ("services", 4): {1: ENOSYS}, ("wakes", 1): {0: ENOSYS},
           ("services", 11): {i: ENOENT for i in range(1, 7)},
           # Without the stream rule even a blocking open is refused at
           # once. No signal, no allocated slot, and queued data survives.
           **{("reopen_wait", i): {1: i, 2: int(i >= 3), 3: ENOENT, 6: 1,
                                   7: ord("a") if i == 4 else 0} for i in range(8)}}
# Linux itself does not order an offset query against concurrent reads of the
# same description, so its own run of this condition succeeds or fails by
# timing. When it failed, Linux cannot be the reference: the guest then has to
# give the one ordered answer, written here, and it is counted separately.
ORDERED = {("fdmore", 4): [0, 0, 128, 64, 128, 18528, 192, 0]}
OWNER_FILES = ("terminal.json", "publication.json", "result.json", "flight.json")


def judge(name, report):
    """Every condition must have run in every mode, and only the listed rows may differ."""
    high = name == "high"
    cases = HIGH_CASES if high else CASES
    modes = ["unmodified", "empty"] + ([] if high else ["every-rule"])
    check(report["schema"] == "kagiroi.abi_platform.v5" and report["high_numbers"] is high
          and sorted(report["modes"]) == sorted(modes)
          and len(report["linux"]) == len(cases)
          and report["count"] == len(cases) * len(modes) == len(report["observations"]) - 1,
          "incomplete platform comparison")
    unordered = report["failed_reference"]
    check(unordered == [] or not high and [tuple(row) for row in unordered] == list(ORDERED),
          "Linux itself failed a condition")
    refused = [] if high else [[mode, *case] for mode in ("unmodified", "empty") for case in REFUSED]
    ordered = [[mode, *case] for mode in modes for case in unordered]
    equal(sorted(report["different"]), sorted(refused + ordered), "a condition differs from Linux")
    rows = {tuple(row[:3]): row[3] for row in report["observations"][1:]}
    check(len(rows) == report["count"], "repeated condition")
    for mode, *case in ordered:
        row = rows[mode, *case]
        check(row.get("exit") == 0 and row["values"] == ORDERED[tuple(case)], "an offset query was not ordered")
    for mode, *case in refused:
        row = rows[mode, *case]
        words = REFUSED[tuple(case)]
        check(row.get("exit") == 0
              and row["values"] == [words.get(i, 0) for i in range(len(row["values"]))],
              "a call was not cleanly refused")
    counts = {}
    for mode in modes:
        fixed, declined = (sum(row[0] == mode for row in part) for part in (ordered, refused))
        same = len(cases) - fixed - declined
        equal(report["modes"][mode], {"passed": same, "total": len(cases)}, "wrong totals")
        counts[mode] = {"linux": same, "ordered": fixed, "refused": declined}
    return {"conditions": len(cases), "modes": counts}


def receipts(work):
    return {name: file_sha(work / name) for name in OWNER_FILES}


def build(work, generation):
    """The ordinary desktop build and one boot of it. No command is typed into the guest."""
    work.mkdir(mode=0o700)
    folder = work / "payload"
    folder.mkdir()
    (folder / "guest.py").write_bytes(b"#!/usr/bin/python3\n# The image build boots without running this package.\n")
    (folder / "guest.py").chmod(0o755)
    bundle.disk(work, folder, None)
    write_json(work / "input.json", BUILD_SCRIPT)
    started = time.time_ns()
    write_json(work / "begin.json", {**DIAGNOSTIC, "started": started, "generation": generation,
                                     "disk": witness(work)})
    sys.path.insert(0, str(bundle.ROOT / "scripts"))
    import kagiroi_dawn_record as dawn
    status = dawn.main(["record", "--input-only", "--headless", "--renderer", "cpu",
                        "--shared-guest-slot", "--desktop-disk", str(work / "disk.img"),
                        "--out", str(work / "boot"), "--script", str(work / "input.json"),
                        "--timeout-secs", "1800"], rebuild_logs=True)
    check(status == 0, "desktop image build failed")
    session.copy_broker_records(work, started)
    image = bundle.boot_digest()
    subprocess.run(["/bin/cp", "-c", str(bundle.ROOT / "out/images/uefi-aarch64.bin"),
                    str(work / "firmware.bin")], check=True, stdin=subprocess.DEVNULL)
    equal(file_sha(work / "firmware.bin"), image, "image changed while it was copied")
    return check_build(work, generation)


def check_build(work, generation):
    disk = work / "disk.img"
    begin = read_json(work / "begin.json")
    equal(begin, {**DIAGNOSTIC, "started": begin["started"], "generation": generation,
                  "disk": witness(work)}, "changed build inputs")
    equal(read_json(work / "input.json"), BUILD_SCRIPT, "changed build script")
    equal(session._bound_broker(work, disk, REBUILD, private=False), generation,
          "image built from another source")
    image = file_sha(work / "firmware.bin")
    pack.check_system(image, image=work / "firmware.bin")
    return {"image": image, "machine": session.hardware(work), "receipts": receipts(work)}


def compare(work, name, image, generation, options):
    """The comparison's own command line, so both ways of running it stay one program."""
    text = io.StringIO()
    with contextlib.redirect_stdout(text):
        check_platform.main([str(work / name), *PROFILES[name], *options])
    end = read_json(work / name / "end.json")
    check(end["generation"] == generation and end["image"] == image, "measured another image")
    return {**judge(name, read_json(work / name / "report.json")), "machine": end["machine"],
            "report": file_sha(work / name / "report.json"), "end": file_sha(work / name / "end.json"),
            "linux": {key: file_sha(work / name / "linux" / key) for key in ("inputs.json", "serial.log")},
            "receipts": receipts(work / name)}


def summary(generation, built, results):
    for result in results.values():
        equal(result["machine"], built["machine"], "different guest machine")
    return {**DIAGNOSTIC, "schema": SCHEMA, "generation": "sha256:" + generation,
            "build": built, "profiles": results}


def prepare(work, generation, cache):
    equal(session.preflight(None), generation, "source differs from the requested generation")
    built = build(work / "build", generation)
    results = {}
    for name in PROFILES:
        equal(bundle.boot_digest(), built["image"], "another build replaced the desktop image")
        results[name] = compare(work, name, built["image"], generation, ["--cache", str(cache)])
    equal(session.preflight(None), generation, "source changed during the comparison")
    value = summary(generation, built, results)
    write_json(work / "witness.json", value)
    return value


def verify(work, generation):
    built = check_build(work / "build", generation)
    options = ["--verify-only", "--image", str(work / "build/firmware.bin")]
    value = summary(generation, built,
                    {name: compare(work, name, built["image"], generation, options) for name in PROFILES})
    check((work / "witness.json").read_bytes() == encode(value), "changed witness")
    return value


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("prepare", "verify"))
    parser.add_argument("work", type=Path, help="an existing private directory below out/review")
    parser.add_argument("--generation", required=True)
    parser.add_argument("--cache", type=Path, default=bundle.ROOT / "out/abi-debs")
    args = parser.parse_args(argv)
    work = args.work.resolve(strict=True)
    check(work.is_relative_to(bundle.ROOT / "out/review"), "expected a review directory")
    generation = args.generation.removeprefix("sha256:")
    check(re.fullmatch("[0-9a-f]{64}", generation), "invalid source generation")
    if args.action == "prepare":
        value = prepare(work, generation, args.cache)
    else:
        value = verify(work, generation)
    print(encode(value).decode())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
