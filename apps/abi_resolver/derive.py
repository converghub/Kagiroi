"""Regenerate and verify a two-step descriptor projection in the local working tree.

Without --apply, write a proposal and the measurements only. With --apply,
both exchanges are provisional through the last independent comparison and replay.
Every component of a replay is consumed from disk, never regenerated in place.
"""

import argparse
from contextlib import contextmanager, nullcontext
import json
import os
from pathlib import Path
import re
import signal
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bundle
from evolution import formal, projection_run as trials, rebuild, session, source_update as editor, synthesis
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_json, write_json
from probe import digest, encode


def summary(score):
    keys = (("calibration", "train_size"), ("held", "held_size"), ("controls", "control_size"))
    check(all(type(score[x]) is int and type(score[n]) is int and 0 <= score[x] <= score[n]
              and score[n] > 0 for x, n in keys),
          "invalid score")
    return tuple(score[k] for k, _ in keys), tuple(score[n] for _, n in keys)


def advanced(before, after):
    start, size = summary(before)
    end, new_size = summary(after)
    check(size == new_size and all(b > a for a, b in zip(start[:2], end[:2]))
          and end[2] >= start[2], "no strict improvement on both cohorts")


def complete(score):
    values, limits = summary(score)
    check(values == limits and min(limits) > 0, "fixed point is incomplete")


@contextmanager
def catch_signals():
    def stop(*_):
        raise InterruptedError("cancelled development trial")

    original = {signum: signal.signal(signum, stop) for signum in (signal.SIGTERM, signal.SIGHUP)}
    try:
        yield
    finally:
        for signum, handler in original.items():
            signal.signal(signum, handler)


def bound(work, name, value, create):
    if create:
        write_json(work / name, value)
    equal(read_json(work / name), value, "changed " + name)
    return file_sha(work / name)


def new_state(work, apply):
    starting = editor.current()
    snapshot = editor.surrounding()
    generation = session.preflight(None)
    entry = {"schema": "kagiroi.projection.start.v1", "source": starting[1],
             "module": str(editor.MODULE), "generation": generation, "runtime": trials.implementation(),
             "previous": bundle.boot_digest(), "surrounding": snapshot,
             "mode": "apply" if apply else "observe", **DIAGNOSTIC}
    write_json(work / "start.json", entry)
    return starting, entry


def consume(work, *, create, initial=None, cache=None, tools=None, journal=None):
    # Only the running owner can select the mode. The stored record is
    # evidence to compare against that decision, never an instruction.
    entry = initial[1] if create else read_json(work / "start.json")
    bound(work, "start.json", entry, False)
    check(entry["schema"] == "kagiroi.projection.start.v1"
          and entry["module"] == str(editor.MODULE) and entry["mode"] in ("apply", "observe"),
          "invalid trial")
    equal(entry, {**DIAGNOSTIC, **{k: entry[k] for k in ("schema", "source", "module", "generation",
                  "previous", "surrounding", "mode")}, "runtime": trials.implementation()},
          "wrong projection inputs or proof boundary")
    parent, generation, snapshot = entry["source"], entry["generation"], entry["surrounding"]
    synthesis.parse(parent)
    for field in ("generation", "previous", "surrounding"):
        check(re.fullmatch("[0-9a-f]{64}", entry[field]), "invalid start digest")
    apply = entry["mode"] == "apply"
    identity = initial[0] if create else None
    if create:
        check(identity[1] == parent, "source differs from the launch record")
        check(not apply or journal is not None, "missing transaction journal")
    ref = trials.reference(work / "linux-ref", entry["generation"], cache=cache if create else None)
    comparison = file_sha(work / "linux-ref/reference.json")
    boot = rebuild.firmware(work / "baseline", generation, entry["previous"],
                            create=create, baseline=True)
    image, machine = boot["image"], boot["machine"]
    history, seen = [], {read_json(work / "linux-ref/reference.json")["run"]}

    def unchanged():
        bound(work, "start.json", entry, False)
        if create:
            check(editor.current() == identity and editor.surrounding() == snapshot,
                  "stale workspace")
            check(session.preflight({"generation": generation}) == generation
                  and file_sha(session.private_image(work / "baseline")) == image,
                  "stale generation")
            check(bundle.boot_digest() == entry["previous"], "default image changed")

    def test(step, role, perform):
        report = trials.target(step / role, role, generation, image, parent, ref,
                               create=perform)
        check(read_json(step / role / "end.json")["machine"] == machine, "different machine")
        if role == "propose":
            report["certificate"] = trials.certify(step / "certify", generation, image,
                                                    report["proposal"], create=perform, tools=tools)
            check(read_json(step / "certify/end.json")["machine"] == machine,
                  "different proving machine")
        return report

    def repeat(step, role):
        result = test(step, role, create)
        if create:
            equal(result, test(step, role, False), "replay mismatch")
        for record in [result] + ([result["certificate"]] if role == "propose" else []):
            check(record["run"] not in seen, "duplicate guest trial")
            seen.add(record["run"])
        return result

    unchanged()
    step = work / "step-0"
    if create:
        step.mkdir(mode=0o700)
    measured = repeat(step, "measure")
    for index in range(3):
        unchanged()
        proposed = repeat(step, "propose")
        plan = proposed["proposal"]
        advanced_key = plan["inference"]["advanced"]
        row = {"stage": index, "module": digest(parent.encode("ascii")), "generation": generation,
               "image": image, "score": measured["score"], "operation": advanced_key,
               "measure": digest(encode(measured)), "propose": digest(encode(proposed))}
        history.append(row)
        if create:
            print(json.dumps(row, sort_keys=True), flush=True)
        if advanced_key == "stable":
            equal(plan["source"], parent, "changed stable module")
            complete(measured["score"])
            break
        new = editor.validate(parent, plan)
        if not apply:
            break
        check(index < 2, "too many updates")
        old, previous = parent, generation
        next_step = work / f"step-{index + 1}"
        if create:
            next_step.mkdir(mode=0o700)
            unchanged()
            equal(trials.reference(work / "linux-ref", entry["generation"]), ref, "reference changed")
            equal(proposed, test(step, "propose", False), "proposal changed before exchange")
            bound(work, "start.json", entry, False)
            transaction = editor.provisional(step, identity, plan, snapshot, journal=journal)
        else:
            transaction = nullcontext()
        with transaction as staged:
            parent = new
            if create:
                identity = staged
                generation = session.preflight(None)
            else:
                generation = read_json(step / "transition.json")["generation"]
            check(generation != previous and re.fullmatch("[0-9a-f]{64}", generation),
                  "source generation did not advance")
            after = rebuild.rebuild(step, generation, image, create=create)
            check(after["machine"] == machine, "new machine after rebuild")
            if create:
                equal(after, rebuild.rebuild(step, generation, image, create=False), "changed rebuild")
            image = after["image"]
            unchanged()
            current = repeat(next_step, "measure")
            advanced(measured["score"], current["score"])
            equal(trials.reference(work / "linux-ref", entry["generation"]), ref, "reference changed")
            unchanged()
            transition = {"generation": generation, "source": digest(new.encode("ascii")),
                          "from": previous, "proposal": row["propose"],
                          "gain": current["score"], "confirmation": digest(encode(current)),
                          "build": after, **DIAGNOSTIC}
            row["transition"] = bound(step, "transition.json", transition, create)
        intent = {**editor.authorization(step), "surrounding": snapshot,
                  "before": digest(old.encode("ascii")), "after": digest(parent.encode("ascii"))}
        for name in ("intent.json", "accepted.json"):
            bound(step, name, intent, False)
        check(not any(os.path.lexists(step / name) for name in ("restored.json", "conflict.json")),
              "conflicting transaction history")
        with editor.directory(step) as store:
            equal(editor.inspect(store, "exchange.rs")[1], old, "wrong pre-image")
        step, measured = next_step, current
    unchanged()
    check(file_sha(work / "linux-ref/reference.json") == comparison, "reference changed")
    report = {"schema": "kagiroi.projection.v1", "start": file_sha(work / "start.json"),
              "mode": entry["mode"], "baseline": boot, "linux": comparison, "rounds": history,
              "applied": len(history) - 1, "stable": history[-1]["operation"] == "stable",
              "final_source": parent, **DIAGNOSTIC}
    bound(work, "result.json", report, create)
    # Inode identity is local to a live transaction, never replay authority.
    return report, identity


def finish(work, report, *, create, identity=None):
    """A step receipt alone is insufficient, especially after an interruption."""
    row = report["rounds"][-1]
    if report["mode"] == "apply":
        check(report["stable"] is True, "update has not converged")
    if create:
        start = read_json(work / "start.json")
        check(file_sha(work / "start.json") == report["start"] and trials.implementation() == start["runtime"],
              "experiment changed during final replay")
        check(session.preflight({"generation": row["generation"]}) == row["generation"]
              and file_sha(session.private_image(work / "baseline")) == row["image"]
              and bundle.boot_digest() == start["previous"], "image or source changed during final replay")
        check(editor.surrounding() == start["surrounding"] and identity is not None
              and identity[1] == report["final_source"] and editor.current() == identity,
              "checkout changed during final replay")
    equal(read_json(work / "result.json"), report, "changed final report")
    marker = {**DIAGNOSTIC, "schema": "kagiroi.projection.complete.v1",
              "result": file_sha(work / "result.json"), "source": row["module"],
              "generation": row["generation"], "steps": report["applied"]}
    bound(work, "complete.json", marker, create)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path, help="new private directory under out/review")
    parser.add_argument("--cache", type=Path, help="Linux reference packages")
    parser.add_argument("--lean-tools", type=Path, help="pinned AArch64 Lean archive")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--apply", action="store_true",
                        help="provisionally update only the local generated module")
    action.add_argument("--verify-only", action="store_true", help="read a completed experiment")
    args = parser.parse_args(argv)
    if args.verify_only and (args.cache or args.lean_tools):
        parser.error("replay takes no external inputs")
    if not args.verify_only and not (args.cache and args.lean_tools):
        parser.error("need both reference cache and Lean tools")
    work = args.work.absolute()
    root = bundle.ROOT / "out/review"
    check(work != root and work.is_relative_to(root) and work.resolve() == work,
          "select a directory under out/review without links")
    if args.verify_only:
        result, _ = consume(work, create=False)
        finish(work, result, create=False)
    else:
        formal.preflight()
        with editor.writer(), catch_signals(), editor.series() as journal:
            work.mkdir(mode=0o700)
            start = new_state(work, args.apply)
            result, identity = consume(work, create=True, initial=start,
                                       cache=args.cache.resolve(strict=True),
                                       tools=args.lean_tools.resolve(strict=True), journal=journal)
            replay, _ = consume(work, create=False)
            equal(result, replay, "incomplete replay")
            finish(work, result, create=True, identity=identity)
    print(json.dumps({"applied": result["applied"], "stable": result["stable"],
                      "report": str(work / "result.json"), "rounds": result["rounds"],
                      **DIAGNOSTIC}, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
