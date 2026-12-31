#!/usr/bin/env python3
"""Learn inside one offline Kagiroi guest, freeze, then test on a fresh disk."""

import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bundle
from evolution import closure_proof, cold, comparison, external, factors, fixtures, formal, linux, pack, replay, session, timed
from evolution.image import check, equal, read_json, write_json


def persist(path, result, *, verify_only=False):
    if verify_only or path.exists():
        equal(read_json(path), result, "changed report")
    else:
        write_json(path, result)


def learned(work, boot):
    result, proofs = replay.read(work, boot, None)
    equal(read_json(work / "report.json"), result, "changed learning results")
    checks = formal.verify(work, result["generation"], proofs)
    frozen = replay.seal(result, checks)
    equal(read_json(work / "freeze.json"), frozen, "frozen policy does not replay")
    return frozen


def score(work, boot, frozen, freeze, *, verify_only=False, native_cache=None):
    result, proofs = replay.read(work, boot, frozen, native_cache=native_cache)
    persist(work / "report.json", result, verify_only=verify_only)
    print(json.dumps({k: result[k] for k in ("trial", "cohort", "count", "scores", "extra_scores",
                                             "regressed", "indeterminate", "policy")}, sort_keys=True), flush=True)
    print("Linux", json.dumps(result["linux"]["comparisons"], sort_keys=True), flush=True)
    role = result["cohort"]
    if role == "learn" and (freeze or (work / "freeze.json").exists()):
        checks = formal.verify(work, result["generation"], proofs, run=freeze)
        seal = replay.seal(result, checks)
        persist(work / "freeze.json", seal)
        print("frozen", work / "freeze.json", flush=True)
    # Keep complete failure reports. A confirmed failure does not mean
    # an inconclusive boot, and a good boot alone never scores a pass.
    if not linux.complete(result["linux"]):
        return 1
    if result["regressed"] or result["indeterminate"] or any(
        result["scores"][label] != result["count"]
        or result["extra_scores"][label] != result["calibration"]
        for label in ("frozen", "pipe", "pipe-fixed")
    ):
        return 1
    if role == "learn":
        if "published" not in result["boundaries"]:
            return 1
        final = next(s for s in result["stages"] if s["label"] == "frozen")
        if final["probe_failures"]:
            return 1
    if role == "supplement" and any(not r["frozen"]["functional"] for r in result["applications"]):
        return 1
    return 0


def common(command):
    command.add_argument("--objects", default=[], type=Path, action="append",
                         help="existing directory of SHA-256 named ELF files")
    command.add_argument("--cache", type=Path, default=bundle.ROOT / "out/abi-debs")


def parser():
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest="action", required=True)
    source = sub.add_parser("reference", help="repeat reference fingerprints in a separate Linux VM")
    source.add_argument("role", choices=("learn", *fixtures.EVALUATIONS))
    source.add_argument("work", type=Path)
    source.add_argument("--learned", type=Path)
    common(source)
    for stage in ("trial", "prepare"):
        make = sub.add_parser(stage, help="stage and run" if stage == "trial" else "only stage")
        make.add_argument("role", choices=("learn", *fixtures.EVALUATIONS))
        make.add_argument("work", type=Path)
        make.add_argument("--learned", type=Path)
        make.add_argument("--lean-tools", type=Path, help="pinned Linux ARM64 tar.zst or tree")
        common(make)
    for action in ("boot", "verify", "freeze"):
        run = sub.add_parser(action)
        run.add_argument("work", type=Path)
        if action == "boot":
            run.add_argument("--cache", type=Path, default=bundle.ROOT / "out/abi-debs")
        if action != "freeze":
            run.add_argument("--learned", type=Path)
        if action == "verify":
            run.add_argument("--image", type=Path, help="archived copy of the measured boot image")
    controls = sub.add_parser("factors", help="compare imports, empty policy, CPU and learned operations twice")
    controls.add_argument("role", choices=tuple(fixtures.COHORTS))
    controls.add_argument("work", type=Path)
    controls.add_argument("--learned", type=Path, required=True)
    controls.add_argument("--verify-only", action="store_true")
    controls.add_argument("--image", type=Path, help="archived boot image for verification")
    common(controls)
    paired = sub.add_parser("paired", help="compare to two fresh Linux runs at the observed start second")
    paired.add_argument("role", choices=("learn", *fixtures.EVALUATIONS, "additional"))
    paired.add_argument("work", type=Path)
    paired.add_argument("--learned", type=Path, required=True)
    paired.add_argument("--all-inputs", action="store_true",
                        help="compare file, pipe and pipe-fixed separately (default: file only)")
    paired.add_argument("--verify-only", action="store_true")
    paired.add_argument("--image", type=Path, help="archived boot image for verification")
    common(paired)
    again = sub.add_parser("cold", help="reboot a copy of the learned disk and measure its persisted plan")
    again.add_argument("work", type=Path)
    again.add_argument("--learned", type=Path, required=True)
    again.add_argument("--verify-only", action="store_true")
    again.add_argument("--image", type=Path, help="archived boot image for verification")
    install = sub.add_parser("launch", help="produce a disk for a manual launch")
    install.add_argument("--learned", type=Path, required=True)
    inspect = sub.add_parser("inspect", help="check ELF and dependency prerequisites without booting")
    execute = sub.add_parser("execute", help="run once on a new offline Kagiroi guest")
    compare = sub.add_parser("compare", help="two fresh Kagiroi and Linux executions with the same input")
    adapt = sub.add_parser("adapt", help="repeat a trusted offline input and discover missing helpers and data")
    adapt.add_argument("--supply-dir", action="append", type=Path, default=[],
                       help="dedicated directory of approved pinned command packages, nonrecursive")
    adapt.add_argument("--expect-stdout", type=Path, help="optional exact output, never sent to the guest")
    for entry in (install, inspect, execute, compare, adapt):
        entry.add_argument("work", type=Path)
        target = entry.add_mutually_exclusive_group(required=True)
        target.add_argument("--program", type=Path)
        target.add_argument("--package", type=Path, help="a pinned ARM64 Debian package")
        entry.add_argument("--member", help="one bin or usr/bin member within --package")
        entry.add_argument("--package-depot", action="append", type=Path, default=[])
        if entry != adapt:
            entry.add_argument("--tool", type=Path, action="append", default=[],
                               help="a companion ARM64 executable for this process tree")
            entry.add_argument("--tool-package", nargs=2, metavar=("ARCHIVE", "MEMBER"),
                               action="append", default=[], help="a pinned .deb and exact command member")
        if entry != install:
            entry.add_argument("--image", type=Path, help="archive for inspection or verification")
            entry.add_argument("--rootfs", type=Path, help="newc archive embedded in the boot image")
            entry.add_argument("--verify-only", action="store_true")
        entry.add_argument("--library", action="append", type=Path, default=[])
        entry.add_argument("--depot", action="append", type=Path, default=[],
                           help="flat directory of regular shared objects named by SONAME")
    install.set_defaults(deb=[], include_data=False, image=None, rootfs=None)
    inspect.set_defaults(deb=[], include_data=False)
    inspect.add_argument("--prove", action="store_true", help="check dependency closure with Lean and fresh replay")
    adapt.set_defaults(tool=[], tool_package=[], data_path=[], include_data=False)
    for entry in (execute, compare, adapt):
        entry.add_argument("--learned", type=Path, required=True)
        entry.add_argument("--deb", type=Path, action="append", default=[],
                           help="data origin for --program, bound to the supplied ELF closure")
        if entry != adapt:
            entry.add_argument("--include-data", action="store_true",
                               help="load eligible data from --package and --tool-package")
            entry.add_argument("--data-path", type=str, action="append", default=[],
                               help="exact selection under /usr/share")
        entry.add_argument("--arg", action="append", default=[], help="repeat --arg=VALUE")
        entry.add_argument("--input-file", type=Path, help="read up to 1 MiB as stdin")
    for entry in (compare, adapt):
        entry.add_argument("--cache", type=Path, default=bundle.ROOT / "out/abi-debs")
    return cli


def main(argv=None):
    cli = parser()
    args = cli.parse_args(argv)
    work = args.work.resolve()
    if not work.is_relative_to((bundle.ROOT / "out/review").resolve()):
        cli.error("use a fresh working directory below out/review")
    boot = bundle.boot_digest(getattr(args, "image", None))
    if args.action not in ("inspect", "launch", "execute", "compare", "adapt"):
        pack.check_system(boot, image=getattr(args, "image", None))
    origin = getattr(args, "learned", None)
    frozen = learned(origin.resolve(strict=True), boot) if origin else None
    if args.action == "reference":
        if args.role != "learn" and frozen is None:
            cli.error("evaluation references require a frozen learning run")
        report = linux.reference_run(work, args.role, args.objects, args.cache)
        print(json.dumps(report, sort_keys=True))
        return int(bool(report["probe_mismatches"] or any(report["different"].values())))
    if args.action == "factors":
        if args.image and not args.verify_only:
            cli.error("factors --image requires --verify-only")
        report = factors.run(work, boot, frozen, args.role, args.cache, args.objects,
                             verify=args.verify_only)
        persist(work / "report.json", report, verify_only=args.verify_only)
        print(json.dumps(report["totals"], sort_keys=True))
        return int(report["totals"]["frozen"]["matched"] != report["count"] or
                   any(r["losses"] or r["indeterminate"] for r in report["changes"]))
    if args.action == "paired":
        if args.image and not args.verify_only:
            cli.error("paired --image requires --verify-only")
        report = timed.run(work, boot, frozen, args.role, args.cache, args.objects,
                           verify=args.verify_only, all_inputs=args.all_inputs)
        persist(work / "report.json", report, verify_only=args.verify_only)
        if args.all_inputs:
            print(json.dumps(report["by_input"], sort_keys=True))
            return int(any(report["by_input"][label]["strict"] != report["count"] for label in linux.LABELS))
        print(json.dumps({k: report[k] for k in ("count", "matched", "same_second", "strict")},
                         sort_keys=True))
        return int(report["strict"] != report["count"])
    if args.action == "cold":
        if args.image and not args.verify_only:
            cli.error("cold --image requires --verify-only")
        result = cold.run(work, origin.resolve(strict=True), boot, frozen, args.verify_only)
        persist(work / "report.json", result, verify_only=args.verify_only)
        print(json.dumps(result["score"], sort_keys=True))
        return int(bool(result["score"]["different"] or result["score"]["probe_failures"]))
    if args.action == "launch":
        program, tools, sources, _, report = external.inputs(args, boot)
        if args.package or tools:
            check(report["status"] == "candidate", "prerequisites failed: " + ", ".join(
                report["issues"] + report["missing"]))
        print(pack.deploy(work, frozen, program, sources, tools))
        return 0
    if args.action == "inspect":
        *_, report = external.inputs(args, boot)
        if not args.verify_only:
            work.mkdir(mode=0o700, parents=True)
        if args.prove and report["status"] == "candidate":
            report["closure"] = closure_proof.check_graph(work, report, verify=args.verify_only)
        persist(work / "report.json", report, verify_only=args.verify_only)
        print(json.dumps({k: report[k] for k in ("status", "issues", "missing")}, sort_keys=True))
        return int(report["status"] != "candidate")
    if args.action == "adapt":
        from evolution import adapt
        if args.image and not args.verify_only:
            cli.error("adapt --image requires --verify-only")
        result = adapt.run(args, work, boot, frozen)
        persist(work / "report.json", result, verify_only=args.verify_only)
        print(json.dumps({k: result[k] for k in ("fixed", "stop", "matched", "strict", "confirmed",
                                                  "recovered", "selected")}, sort_keys=True))
        return int(not result["confirmed"] or not result["strict"])
    if args.action == "compare":
        if args.image and not args.verify_only:
            cli.error("compare --image requires --verify-only")
        report = comparison.run(args, work, boot, frozen)
        persist(work / "report.json", report, verify_only=args.verify_only)
        print(json.dumps({k: report[k] for k in ("matched", "same_second", "strict")}, sort_keys=True))
        return int(not report["strict"])
    if args.action == "execute":
        if args.image and not args.verify_only:
            cli.error("execute --image requires --verify-only")
        report = external.run(args, work, boot, frozen)
        persist(work / "report.json", report, verify_only=args.verify_only)
        result = report["result"]
        print(json.dumps(result, sort_keys=True))
        if "error" in result or any(result[k]["truncated"] for k in ("stdout", "stderr")):
            return 1
        return result["exit"] if result["exit"] >= 0 else 128 - result["exit"]
    if args.action in ("trial", "prepare"):
        if args.role == "learn":
            if not args.lean_tools or frozen is not None:
                cli.error("learning requires --lean-tools only")
        elif frozen is None or args.lean_tools:
            cli.error("evaluation requires --learned only")
        receipt = pack.prepare(work, args.role, args.objects, args.cache, args.lean_tools, frozen, boot)
        print("ready", receipt, flush=True)
        if args.action == "prepare":
            return 0
    if args.action in ("trial", "boot"):
        session.launch(work, frozen)
    return score(work, boot, frozen, args.action == "freeze", verify_only=args.action == "verify",
                 native_cache=getattr(args, "cache", None))


if __name__ == "__main__":
    raise SystemExit(main())
