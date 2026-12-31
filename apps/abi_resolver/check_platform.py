#!/usr/bin/env python3
"""Cross-build ARM64 probes and run the exact same ELFs on both guest systems."""
import argparse
import json
from pathlib import Path
import re
import secrets
import shutil
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import bundle
import evolve
import journal
from diagnostics.guest import CASES, HIGH_CASES, high_numbers
from evolution import elf_layout, experiment, linux, pack, policy, session
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_home, read_json, witness, write_json
from probe import digest, encode

SOURCES = {"stack": "stack.S", "thin": "stack.S", "fast": "fast.S",
           "deadline": "deadline.c", "restart": "restart.c",
           "threads": "threads.c", "children": "children.c", "siblings": "siblings.c",
           "sparse": "sparse.c", "ofd": "ofd.c", "bounds": "bounds.c", "fdmore": "fdmore.c",
           "pollmore": "pollmore.c", "higher": "higher.c", "highchild": "highchild.c",
           "replace": "replace.c", "services": "services.c", "wakes": "wakes.c",
           "alone": "alone.c", "reopen_wait": "reopen_wait.c", "affinity": "affinity.c"}

# Every instruction family at once, with the values Linux itself reports. A
# fixed program for the development check: not learned, not a held-out score.
EVERY_RULE = "f70203016f0601630a0c03"


def check_sparse(elf):
    """The linker must actually force the shifted image and both partial pages."""
    plan = elf_layout.layout(elf)
    check(plan["needed"] == ["libc.so.6"] and not plan["executable_stack"]
          and plan["interpreter"] == "/lib/ld-linux-aarch64.so.1"
          and elf_layout.INTERP < plan["bias"] < elf_layout.BASE
          and plan["extent"][1] <= elf_layout.LIMIT, "wrong sparse probe layout")
    off, = struct.unpack_from("<Q", elf, 32)
    stride, count = struct.unpack_from("<HH", elf, 54)
    headers = (struct.unpack_from("<IIQQQQQQ", elf, off + i * stride) for i in range(count))
    spans = [row for row in headers if row[:2] == (1, 6) and row[6] - row[5] == (639 << 20) + 271]
    check(len(spans) == 1, "missing sparse probe zero span")
    _, _, offset, va, _, size, extent, align = spans[0]
    start = plan["bias"] + va + size
    end = plan["bias"] + va + extent
    check(align == elf_layout.PAGE and size == 8
          and elf[offset:offset+8] == struct.pack("<Q", 0x3571c28b46a91ed3)
          and start % align and end % align and end < elf_layout.LIMIT
          and elf_layout.BASE + va + extent > elf_layout.LIMIT, "changed sparse probe geometry")


def compile_probes(work, dest):
    archive = bundle.ROOT / "dist/compat/rootfs.cpio"
    check(file_sha(archive) == pack.Catalog().rootfs, "unexpected ARM64 sysroot")
    libc = work / "libc.so.6"
    with libc.open("xb") as lib:
        subprocess.run(["bsdtar", "-xOf", str(archive), "lib/aarch64-linux-gnu/libc.so.6"],
                       stdout=lib, check=True)
    for name, filename in SOURCES.items():
        obj = work / (name + ".o")
        flags = ["-DMARGIN=16"] if name == "thin" else []
        if name == "sparse":
            flags.append("-fPIE")
        subprocess.run(["clang", "--target=aarch64-linux-gnu", "-Oz", "-ffreestanding", "-fno-builtin",
                        "-fno-stack-protector", "-mno-outline-atomics", "-Wall", "-Wextra", "-Werror",
                        *flags, "-c", HERE / "diagnostics" / filename, "-o", obj], check=True)
        mode = (["-pie", "--dynamic-linker=/lib/ld-linux-aarch64.so.1", "-z", "now", libc]
                if name in ("fast", "sparse") else ["-static"])
        subprocess.run(["ld.lld", "-m", "aarch64elf", "-e", "_start", "-z", "max-page-size=4096",
                        "-o", dest / name, obj, *mode], check=True)
    check_sparse((dest / "sparse").read_bytes())
    return {key: file_sha(dest / key) for key in SOURCES}


def successful(row, count):
    """Do not drop any measurement when the reference itself is inconclusive."""
    check(type(row) is dict, "invalid platform observation")
    if set(row) == {"error"}:
        check(isinstance(row["error"], str) and row["error"], "empty platform error")
        return False
    check(set(row) == {"exit", "stderr", "stdout", "values"} and type(row["exit"]) is int,
          "invalid platform outcome")
    for k in ("stdout", "stderr"):
        h = row[k]
        check(isinstance(h, str) and len(h) == 64
              and all(b in "0123456789abcdef" for b in h), "bad output digest")
    values = row["values"]
    if values is None:
        return False
    check(type(values) is list and len(values) == count
          and all(type(v) is int and -(1 << 63) <= v < 1 << 63 for v in values),
          "invalid platform output")
    equal(row["stdout"], digest(struct.pack("<%dq" % count, *values)), "incorrect platform digest")
    return row["exit"] == 0 and row["stderr"] == digest(b"")


def compare(work, cfg, lines):
    reference = []
    failed_reference = []
    valid = []
    high = high_numbers(cfg)
    cases = HIGH_CASES if high else CASES
    check(len(lines) == len(cases), "missing Linux cases")
    for line, (name, value, count) in zip(lines, cases):
        check(line.startswith("PLATFORM "), "unexpected Linux diagnostic")
        raw = line.removeprefix("PLATFORM ")
        entry = json.loads(raw)
        check(encode(entry) == raw.encode("ascii") and type(entry) is list and len(entry) == 4,
              "malformed reference row")
        equal(entry[:3], ["linux", name, value], "reference probe identity")
        row = entry[3]
        valid.append(successful(row, count))
        if not valid[-1]:
            failed_reference.append([name, value])
        reference.append(row)
    guest = journal.recover(read_home(work), cfg["run"])
    check(len(guest) == 1 + len(cases) * len(cfg["modes"]), "unexpected guest record count")
    equal(guest[0], {"start": experiment.identity(cfg),
                     "uname": ["Linux", "kagiroi", "6.1.0-kagiroi", "#1", "aarch64"]}, "wrong boot")
    remaining = iter(guest[1:])
    errors = []
    for label, _ in cfg["modes"]:
        for (name, value, count), expected, usable in zip(cases, reference, valid):
            item = next(remaining)
            check(type(item) is list and len(item) == 4, "malformed platform row")
            equal(item[:3], [label, name, value], "missing guest case")
            ok = successful(item[3], count)
            if not (usable and ok and encode(item[3]) == encode(expected)):
                errors.append(item[:3])
    modes = {label: {"passed": len(cases) - sum(row[0] == label for row in errors),
                     "total": len(cases)} for label, _ in cfg["modes"]}
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_platform.v5", "high_numbers": high,
            "different": errors, "modes": modes,
            "failed_reference": failed_reference,
            "count": len(guest)-1, "observations": guest, "linux": reference,
            "linux_inputs": file_sha(work / "linux/inputs.json"), "run": file_sha(work / "end.json")}


def validate_payload(work, image, modes, high):
    """Bind both guests to the same complete probe collection and driver."""
    dest = work / "payload"
    drivers = {"guest.py": HERE / "diagnostics/guest.py",
               "journal.py": HERE / "journal.py", "probe.py": HERE / "probe.py"}
    names = set(SOURCES) | set(drivers) | {"trial.json"}
    check(not dest.is_symlink() and {p.name for p in dest.iterdir()} == names
          and all(p.is_file() and not p.is_symlink() for p in dest.iterdir()),
          "changed platform input set")
    cfg = read_json(dest / "trial.json")
    run = cfg.get("run")
    check(isinstance(run, str) and re.fullmatch("[0-9a-f]{64}", run), "invalid platform run")
    programs = {key: file_sha(dest / key) for key in SOURCES}
    equal(cfg, {"boot_image": image, "run": run, "modes": modes,
                "high_numbers": high, "programs": programs}, "changed platform profile")
    check((dest / "trial.json").read_bytes() == encode(cfg), "noncanonical platform profile")
    check_sparse((dest / "sparse").read_bytes())
    for key, source in drivers.items():
        equal(file_sha(dest / key), file_sha(source), "changed platform driver")
    inputs = read_json(work / "linux/inputs.json")
    for f in dest.iterdir():
        check(file_sha(f) == inputs["files"]["opt/kagiroi/pkg/trial/" + f.name]["sha256"],
              "different guest inputs")
    return cfg


def run(work, args, image, modes, frozen):
    work.mkdir(mode=0o700, parents=True)
    dest = work / "payload"
    dest.mkdir()
    shutil.copyfile(HERE / "diagnostics/guest.py", dest / "guest.py")
    (dest / "guest.py").chmod(0o755)
    for lib in ("journal.py", "probe.py"):
        shutil.copyfile(HERE / lib, dest / lib)
    cfg = {"boot_image": image, "run": secrets.token_hex(32), "modes": modes,
           "high_numbers": args.high_numbers, "programs": compile_probes(work, dest)}
    write_json(dest / "trial.json", cfg)
    lines = linux.boot(work, args.cache)
    equal(validate_payload(work, image, modes, args.high_numbers), cfg, "changed probe inputs")
    bundle.disk(work, dest, 1000)
    equal(read_json(work / "input.json"), pack.keyboard(), "different guest arguments")
    write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    session.run_disk(work, cfg, frozen=frozen)
    return cfg, lines


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--learned", type=Path)
    profile.add_argument("--every-rule", action="store_true",
                         help="also run with a fixed program that enables every rule")
    profile.add_argument("--high-numbers", action="store_true",
                         help="use the untrained large descriptor profile in isolated guests")
    parser.add_argument("--verify-only", action="store_true",
                        help="check the saved inputs, guest records and all comparisons without booting")
    parser.add_argument("--image", type=Path, help="archived boot image for --verify-only")
    evolve.common(parser)
    args = parser.parse_args(argv)
    if args.image and not args.verify_only:
        parser.error("--image requires --verify-only")
    work = args.work.resolve()
    check(work.is_relative_to(bundle.ROOT / "out/review"), "expected a fresh review directory")
    image = bundle.boot_digest(args.image)
    pack.check_system(image, image=args.image)
    modes = [["unmodified", None], ["empty", policy.initial()["recipe"]]]
    frozen = None
    if args.learned:
        frozen = evolve.learned(args.learned.resolve(strict=True), image)
        modes.append(["learned", frozen["policy"]["recipe"]])
    if args.every_rule:
        policy.decode({**policy.initial(), "recipe": EVERY_RULE})
        modes.append(["every-rule", EVERY_RULE])
    if args.verify_only:
        cfg = validate_payload(work, image, modes, args.high_numbers)
        linux.verify_inputs(work)
        lines = linux.lines_from(work)
    else:
        cfg, lines = run(work, args, image, modes, frozen)
    equal(read_json(work / "input.json"), pack.keyboard(), "different guest arguments")
    end = session.verify(work, cfg)
    if frozen:
        equal(end["generation"], frozen["generation"], "different learned generation")
        equal(end["machine"], frozen["machine"], "different learned machine")
    report = compare(work, cfg, lines)
    if args.verify_only:
        equal(read_json(work / "report.json"), report, "changed platform report")
    else:
        write_json(work / "report.json", report)
    print(json.dumps({k: report[k] for k in ("high_numbers", "count", "different", "modes", "failed_reference")}))
    return int(bool(report["different"]))


if __name__ == "__main__":
    raise SystemExit(main())
