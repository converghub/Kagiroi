"""Recompute trial scores from the trial disk. Never score QEMU console text."""

import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))

from bundle import CORPUS, RUNTIME, boot_digest, corpus, public_cases, runtime_hash
from elf import dynamic
from journal import recover
from probe import digest, encode, fingerprint
from resolve import Depot, MODES, choose, missing


def check(valid, why):
    if not valid:
        raise ValueError(why)


def verified(work, image=None):
    payload = work / "payload"
    config = json.loads((payload / "trial.json").read_bytes())
    role = config["role"]
    check(role in ("learn", "holdout"), "invalid role")
    data = corpus()
    check(config["corpus"] == digest(CORPUS.read_bytes()), "corpus changed")
    check(config["runtime"] == runtime_hash(), "runtime changed")
    check(config["boot_image"] == boot_digest(image), "boot image changed")
    machine = json.loads((work / "boot/machine.json").read_bytes())
    check(machine["arch"] == "arm64" and machine["accel"] == "hvf", "wrong machine")
    check((work / "boot/index.json").is_file(), "incomplete boot")
    for name in RUNTIME:
        check((payload / name).read_bytes() == (CORPUS.parent / name).read_bytes(), name)
    check(config["cases"] == list(public_cases(data, role)), "changed inputs")
    depot = Depot(str(payload / "pool"), config["providers"])
    for name, sha in config["providers"].items():
        check(sha == data["providers"][name]["sha256"], "changed provider")
    trial = digest(encode(config))
    with open(work / "disk.img", "rb") as image:
        # abi::storage::persistent_pages, desktop trial disk only.
        image.seek(8 << 20)
        home = image.read(64 << 20)
    check(home[:8] == b"KGPV0001", "missing home volume")
    events = recover(home, config["run"])
    meta = events[0]
    check(meta["trial"] == trial and meta["uname"][1] == "kagiroi"
          and meta["uname"][4] == "aarch64", "wrong trial or architecture")
    rows = data["sets"][role]
    inputs = {}
    for row in rows:
        name = row["command"]
        raw = (payload / "bin" / name).read_bytes()
        check(digest(raw) == row["sha256"], "changed executable")
        inputs[name] = dynamic(raw)[1]
    check({n for deps in inputs.values() for n in depot.plan(deps, "closure")}
          == set(config["providers"]), "unused provider")

    return score(config, events, rows, inputs, depot)


def score(config, events, rows, imports, depot):
    pos = 1
    phases = {}

    def sweep(phase, mode, previous=None):
        nonlocal pos
        results = {}
        for row in rows:
            key = row["command"]
            names = list(depot.plan(imports[key], mode))
            if previous and names == previous[key]["names"]:
                results[key] = previous[key]
                continue
            event = events[pos]
            pos += 1
            check(event["key"] == key and event["phase"] == phase
                  and event["names"] == names, "unexpected trial record")
            results[key] = event
        phases[phase] = results
        return results

    def passes(phase):
        return {r["command"] for r in rows
                if fingerprint(phases[phase][r["command"]]["result"])
                == (r["expected"] if phase == "pipe" else r.get("file_expected", r["expected"]))}

    prev = sweep("before", "system")
    if config["role"] == "learn":
        scores = {"system": passes("before")}
        evidence = set()
        for mode in MODES[1:]:
            results = sweep(mode, mode, prev)
            scores[mode] = passes(mode)
            witnesses = set()
            for key in scores[mode]:
                fail = missing(prev[key]["result"])
                if fail in set(results[key]["names"]) - set(prev[key]["names"]):
                    witnesses.add(fail)
            check(events[pos] == {"candidate": mode, "passes": len(scores[mode]),
                                  "resolved": sorted(witnesses)}, "unjustified candidate")
            pos += 1
            if witnesses:
                evidence.add(mode)
            prev = results
        mode = choose(evidence, scores)
        selected = "before" if mode == "system" else mode
        hint = False
        if any("/proc/stat" in x["result"].get("diagnostic", "")
               for x in phases[selected].values()):
            sweep("cpu", mode)
            hint = passes("cpu") > passes(selected)
        policy = {"schema": 1, "mode": mode, "cpu_hint": hint}
    else:
        policy = config["policy"]
    sweep("after", policy["mode"])
    sweep("pipe", policy["mode"])
    check(len(events) == pos + 1 and events[pos] == {"policy": policy},
          "policy mismatch or extra records")
    if config["role"] == "learn":
        check(passes("after") >= passes("cpu" if hint else selected), "unconfirmed policy")
    before, after = passes("before"), passes("after")
    return dict(schema="kagiroi.abi_trial.v1", role=config["role"],
                acceptance_eligible=False, release_proof=False,
                trial=events[0]["trial"], runtime=config["runtime"], corpus=config["corpus"],
                boot_image=config["boot_image"],
                policy=policy, source=config.get("learned"), totals={
                    phase: {"match": len(passes(phase)),
                            "exit_zero": sum(x["result"].get("exit") == 0 for x in values.values()),
                            "different": sorted(set(imports) - passes(phase))}
                    for phase, values in phases.items()},
                recovered=sorted(after - before), regressions=sorted(before - after),
                events=events)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("--learned", type=Path)
    parser.add_argument("--image", type=Path, help="saved copy of the matching desktop boot image")
    args = parser.parse_args()
    summary = verified(args.work, args.image)
    if summary["role"] == "holdout":
        if not args.learned:
            parser.error("supply the learning trial for the frozen policy")
        source = verified(args.learned, args.image)
        check(source["role"] == "learn" and summary["source"] == source["trial"]
              and source["boot_image"] == summary["boot_image"]
              and source["policy"] == summary["policy"], "different policy")
    (args.work / "report.json").write_bytes(encode(summary))
    print(summary["role"], summary["policy"], "regressions", summary["regressions"])
    for phase, totals in summary["totals"].items():
        print(phase, totals["match"], "matches,", totals["exit_zero"], "exit 0")
    print("original pipe differences", summary["totals"]["pipe"]["different"])
    if (summary["regressions"] or summary["totals"]["after"]["different"]
            or summary["totals"]["pipe"]["different"]):
        raise SystemExit(1)
