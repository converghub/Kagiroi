"""Render a path-free, recorded score after a successful guest-image-lineage.

Read the retained copies of the journals, captures and cold trials. The
command's own verifiers own the Task, KEX and boot checks. This projection
is deliberately ineligible as a live or release receipt.
"""
import argparse
import json
from pathlib import Path
import re
import runpy

ROOT = Path(__file__).resolve().parents[3]
LAB = runpy.run_path(str(ROOT / "scripts/kagiroi_guest_evolution.py"))
require, equal, sha = (LAB[k] for k in ("require", "equal", "sha"))


def read(path, expected=None):
    require(path.resolve() == path and path.is_file() and path.stat().st_size <= 4 << 20,
            "invalid record")
    raw = path.read_bytes()
    require(expected is None or sha(raw) == expected, "record no longer matches")
    def object_of(items):
        obj = dict(items)
        require(len(items) == len(obj), "duplicate field")
        return obj
    return json.loads(raw, object_pairs_hook=object_of)


def unique(rows, field):
    keys = [v[field] for v in rows]
    require(all(type(k) is str and k for k in keys) and len(set(keys)) == len(keys),
            "repeated " + field)


def native_scores(reports):
    # A secondary controlled run, distinct from the adoption trial. Never
    # turn the fastest diagnostic into the label of the installed program.
    if not any("native" in r for r in reports):
        return None
    measurements = []
    for report in reports:
        audit = report.get("native")
        require(audit and audit["preflight"] == LAB["NATIVE_CHECK"], "missing native comparison")
        controls = audit["controls"]
        equal([c["profile"] for c in controls], [3, 4, 5, 6, 7])
        equal([c["bounded"] for c in controls], [0] + [controls[1]["bounded"]] * 4)
        for c in controls:
            require(c["solved"] == 12 and 0 <= c["bounded"] <= 12 and c["bounded"] % 2 == 0
                    and c["wire_bytes"] == report["generations"][0]["wire_bytes"]
                    and 0 < c["scan_ns"] <= c["total_ns"] - c["recovery_ns"]
                    and c["total_ns"] == sum(c["by_order_ns"]) == sum(c["by_round_ns"])
                    == sum(c["by_task_ns"]), "invalid scanner comparison")
        measurements.append(dict(totalNs=[c["total_ns"] for c in controls],
                                 scanNs=[c["scan_ns"] for c in controls],
                                 bounded=controls[1]["bounded"]))
    return dict(runs=measurements, selected=reports[-1]["history"][2], compileMs=[])


def summarize(bundle):
    require(bundle["schema"] == "kagiroi.self_host.generations.v1"
            and bundle["changed_source"] is True and bundle["approval_or_release_proof"] is False
            and bundle["raw_equal"] is False and bundle["elf_equal"] is False,
            "fresh builds required")
    check = bundle["updater_evolution"]
    require(check["final_raw_reproduced"] is True and check["final_elf_reproduced"] is True
            and check["all_orders_and_rounds_faster"] is True
            and check["acceptance_eligible"] is False and check["release_proof"] is False,
            "performance or final reproduction failed")
    rows = bundle["builders"]
    count = len(rows)
    require(count in (3, 4, 5) and len(bundle["cold_trials"]) == count-1, "missing build")
    for key in ("boot_identity", "task", "capture_sha256"):
        unique(rows, key)
    reports = [b["updater"] for b in rows]
    scans = native_scores(reports)
    require(count == 3 or scans is not None, "missing fourth generation library")
    histories = LAB["NATIVE_HISTORIES"] if scans else LAB["HISTORIES"]
    unique(reports, "challenge")
    require(len({r["original_tree"] for r in reports}) == 1, "source drift")
    for i, (b, u) in enumerate(zip(rows, reports)):
        require(b["source"] == "evolve_updater" and b["fresh_compile"]["stdout"]
                == "guest-build:" + u["challenge"][::-1] + "\n", "unrelated probe")
        require(u["history"] in histories and len(u["history"]) == i + 1
                and u["successor"] in histories and len(u["successor"]) == min(i+2, count)
                and u["successor"][:i+1] == u["history"], "missing generation")
        require(u["release_proof"] is False and u["acceptance_eligible"] is False, "elevated status")
        if i:
            old = reports[i-1]
            equal([b["running_kernel_sha256"], u["history"], u["active"], u["previous"]],
                  [rows[i-1]["produced_elf_sha256"], old["successor"], old["candidate"], old["launcher"]])
        stats = u["generations"]
        equal([r["profile"] for r in stats], u["successor"])
        equal(u["faster"], [True] * (len(stats)-1))
        for r in stats:
            require(r["solved"] == 12 and len(r["by_task_ns"]) == 6 and
                    len(r["by_round_ns"]) == len(r["by_order_ns"]) == 2 and
                    r["total_ns"] == sum(r["by_task_ns"]) == sum(r["by_round_ns"]) == sum(r["by_order_ns"])
                    and 0 < r["wire_bytes"] == stats[0]["wire_bytes"]
                    and 0 <= r["recovery_ns"] < r["total_ns"], "invalid measurements")
        if len(stats) >= 4:
            proof = u["native"]["standalone"]
            trials = proof["trials"]
            if len(stats) == 5:
                equal(stats[4]["boot_code_parts"], 2)
                require(len(trials) == 24, "missing codec trials")
                parent, child = [], []
                for n in range(12):
                    pair = trials[2*n:2*n+2]
                    if LAB["order_of"](n, 5)[0] == 4:
                        pair.reverse()
                    parent.append(pair[0])
                    child.append(pair[1])
                require(all(type(c) is int and (p == c or (p, c) == (2, 1))
                            for p, c in zip(parent, child)) and child[:6] == child[6:],
                        "invalid child shortcut")
                equal(stats[4]["dictionary_skipped"], child.count(1) - parent.count(1))
                equal(stats[3]["standalone_skipped"], stats[4]["standalone_skipped"])
                equal(stats[3]["bounded"], stats[4]["bounded"])
                trials = parent
            require(all(type(n) is int and 0 < n <= 2*LAB["BUDGET"]
                        for stat in stats for n in stat["by_task_ns"])
                    and proof["preflight"] == LAB["FLOOR_CHECK"]
                    and len(trials) == 12 and trials[:6] == trials[6:]
                    and all(type(v) is int and v in (1, 2, 4) for v in trials)
                    and trials.count(1) == stats[-1]["bounded"]
                    and 0 < stats[-1]["standalone_skipped"] == 2 * trials.count(2),
                    "missing standalone comparison")
        require(all(x > y for a,b2 in zip(stats, stats[1:]) for metric in ("by_round_ns","by_order_ns")
                    for x,y in zip(a[metric],b2[metric])), "not faster in both orders")
    for key in ("source_tree_sha256", "produced_raw_sha256", "produced_elf_sha256"):
        unique(rows[:-1], key)
        require(rows[-2][key] == rows[-1][key], "unexpected image equivalence")
    boots = set()
    for trial, builder in zip(bundle["cold_trials"], rows):
        require(trial["source"] == "evolve_updater" and trial["release_proof"] is False
                and len(trial["boot_identities"]) == 2, "unexpected trial")
        equal([trial[k] for k in ("kernel_elf_sha256","raw_sha256","producer_task","capture_sha256")],
              [builder[k] for k in ("produced_elf_sha256","produced_raw_sha256","task","capture_sha256")])
        boots.update(trial["boot_identities"])
    require(len(boots) == 2*(count-1) and boots.isdisjoint(b["boot_identity"] for b in rows),
            "missing independent restart")
    last = reports[-1]["generations"]
    return dict(schema="kagiroi.city.os-evolution.v2" if count >= 4 else "kagiroi.city.os-evolution.v1",
                builds=count, coldBoots=len(boots), solved=[r["solved"] for r in last],
                generations=list(range(count)), profiles=[r["profile"] for r in last],
                totalMs=[r["total_ns"]/1e6 for r in last], recoveryMs=[r["recovery_ns"]/1e6 for r in last],
                forwardMs=[r["by_order_ns"][0]/1e6 for r in last],
                reverseMs=[r["by_order_ns"][1]/1e6 for r in last],
                regressions=[sum(x < y for x,y in zip(a["by_task_ns"],b["by_task_ns"]))
                             for a,b in zip(last,last[1:])],
                rawHashes=[r["produced_raw_sha256"] for r in rows],
                searchHashes=[r["active"] for r in reports], wireBytes=[r["wire_bytes"] for r in last],
                evidenceSha256=sha(LAB["encode"](bundle)),
                role="diagnostic_fallback", acceptance_eligible=False, release_proof=False,
                **({"native":scans} if scans else {}))


def cost_of_build(steps, stats):
    # The launcher is an actual OS input. The six temporary damage samples
    # are a separate benchmark. Never add one to the other, or include the
    # library twice: its compilation already appears in the 32 steps.
    require([s["stage"] for s in steps] == list(range(1, 33))
            and all(type(s["invoke_elapsed_ms"]) is int and s["invoke_elapsed_ms"] >= 0 for s in steps),
            "missing tool timings")
    journal = steps[4]["updater"]
    deployment = journal["delivery"]
    elapsed = journal["native"]["timeline_ns"]
    return dict(invokeMs=sum(s["invoke_elapsed_ms"] for s in steps),
                prepareNs=elapsed["prepare"], chooseNs=elapsed["choose"],
                holdoutNs=elapsed["holdout"], controlsNs=elapsed["controls"],
                applyNs=elapsed["apply"], totalNs=elapsed["total"],
                framedBytes=deployment[1], changes=journal["previous"] != journal["launcher"],
                standaloneSkipped=stats[-1].get("standalone_skipped", 0),
                dictionarySkipped=stats[-1].get("dictionary_skipped", 0))


def diagnostic(row):
    require(row["role"] == "diagnostic_fallback" and row["release_proof"] is False
            and row["direct_merge"] is False and row["acceptance_eligible"] is False,
            "not an offline diagnostic")


def check_restarts(path, trial, builder, source, seen):
    require(trial["source"] == "evolve_updater" and trial["release_proof"] is False
            and len(trial["boot_identities"]) == 2, "invalid restart")
    equal([trial[k] for k in ("producer_task", "capture_sha256", "raw_sha256", "kernel_elf_sha256")],
          [builder[k] for k in ("task", "capture_sha256", "produced_raw_sha256", "produced_elf_sha256")])
    LAB["verify_restarts"](path, trial, source, read)
    for boot in trial["boot_identities"]:
        require(boot not in seen, "repeated restart")
        seen.add(boot)


def trial_times(root, series, bundle, source):
    # The controller keeps pass/fail and host elapsed time outside the guest
    # journal. Never treat this clock as a sum of the guest phase counters.
    trial = read(root/"trial.json")
    diagnostic(trial)
    require(trial["passed"] is True and len(trial["stages"]) == len(bundle["builders"])
            and trial["scope"] == "offline_s3_updater"
            and trial["rollback_posture"] == "discard_unpromoted_image"
            and trial["authorization_mode"] == "explicit_local_selector", "incomplete campaign")
    equal([trial["git_commit"], trial["source_generation"]], list(source))
    equal(read(root/(series+"-lineage")/"generations.json", trial["lineage_sha256"]), bundle)
    elapsed = []
    for i, (stage, builder) in enumerate(zip(trial["stages"], bundle["builders"], strict=True)):
        equal(read(root/("k"+str(i)+".json")), stage)
        equal(stage["binding"], dict(task=builder["task"], capture_sha256=builder["capture_sha256"],
              raw_sha256=builder["produced_raw_sha256"], kernel_elf_sha256=builder["produced_elf_sha256"]))
        updater = builder["updater"]
        for key in ["challenge", "history", "successor", "faster"]:
            equal(stage[key], updater[key])
        equal(stage["timings_ns"], [g["total_ns"] for g in updater["generations"]])
        elapsed.append(stage["elapsed_ns_including_slot"])
    total = trial["elapsed_ns_including_slots"]
    require(all(type(n) is int and 0 < n < 2**53 for n in [*elapsed, total]) and total > sum(elapsed),
            "invalid controller time")
    return dict(elapsedNs=total, buildCommandsNs=elapsed)


def export(root, series):
    require(re.fullmatch("[a-z0-9-]{1,40}",series), "invalid series name")
    lineage = root / (series + "-lineage")
    bundle = read(lineage / "generations.json")
    public = summarize(bundle)
    files = LAB["source_manifest"]()
    versions, media = set(), set()
    for i, b in enumerate(bundle["builders"]):
        path = root / series / ("k"+str(i))
        if i:
            path /= "child-build"
        capture = read(path/"initial-export-capture.json",b["capture_sha256"])
        diagnostic(capture)
        context = capture["expected_context"]
        commit = capture["workspace_disk_readback"]["boot"]
        versions.add((context["git_commit"],context["source_generation"]))
        media.add(capture["workspace_disk_readback"]["input_sha256"])
        require(capture["capture"]["binding"]["qemu_process_start_identity_digest"] == b["boot_identity"]
                and capture["cleanup"]["embedded_receipt"]["complete"] is True
                and capture["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] is True
                and not capture.get("qemu_error") and not capture.get("capture_error")
                and not capture.get("cleanup_error"),"incomplete capture")
        equal([context["kernel_sha256"],commit["sha256"],commit["elf_sha256"]],
              [b["running_kernel_sha256"],b["produced_raw_sha256"],b["produced_elf_sha256"]])
        if i:
            previous = bundle["builders"][i-1]
            equal(context["parent_guest_build"], dict(task=previous["task"],
                  capture_sha256=previous["capture_sha256"], raw_sha256=previous["produced_raw_sha256"],
                  kernel_elf_sha256=previous["produced_elf_sha256"],
                  verified_parent_boot_snapshot=context["artifact_snapshot_digest"]))
        else:
            require("parent_guest_build" not in context, "unexpected initial parent")
        steps = read(path/"boot/build-steps.json",commit["journal_sha256"])
        equal(steps[4]["source_tree_sha256"],b["source_tree_sha256"])
        challenge = sha(context["owner_episode_digest"].encode())[:32]
        result = LAB["verify"](steps[4]["updater"],challenge,b["source_tree_sha256"],files)
        if "native" in result:
            loaded=steps[5]
            require(len(steps)==32 and loaded["stage"]==6 and loaded["program"]=="rustc"
                    and loaded["target"]=="aarch64-unknown-linux-gnu"
                    and loaded["output"]=="libkagiroi_spans.so"
                    and loaded["source_sha256"]==sha((ROOT/"xtask/support/self_host/s3_delta.rs").read_bytes())
                    and loaded["sha256"]==result["native"]["sha256"]
                    and type(loaded["invoke_elapsed_ms"]) is int and loaded["invoke_elapsed_ms"]>0,
                    "unbound native compilation")
            public["native"]["compileMs"].append(loaded["invoke_elapsed_ms"])
            if public["builds"] >= 4:
                public.setdefault("generationCosts", []).append(cost_of_build(steps, result["generations"]))
        tag = result.pop("ticket").encode()+b"\0"
        equal(result,b["updater"])
        hello, = (s for s in steps if s.get("output")=="hello_world.kex")
        for field in ("kex_hex","probe_elf_hex"):
            require(bytes.fromhex(hello[field]).count(tag)==1,"missing embedded updater")
    require(len(versions)==len(media)==1,"different reference inputs")
    seen = {b["boot_identity"] for b in bundle["builders"]}
    source = next(iter(versions))
    for i, trial in enumerate(bundle["cold_trials"]):
        path = lineage/("k"+str(i+1)+"-trial")
        equal(trial,read(path/"guest-image-trial.json"))
        builder = bundle["builders"][i]
        check_restarts(path, trial, builder, source, seen)
        if public["builds"] >= 4:
            parent = root/series/("k"+str(i+1))/"parent-health"
            check_restarts(parent, read(parent/"guest-image-trial.json"), builder, source, seen)
    if public["builds"] >= 4:
        require(len(seen) == public["builds"] + 2 * public["coldBoots"], "missing campaign boot")
        public["campaign"] = trial_times(root, series, bundle, source)
        public["repairNs"] = [g["by_task_ns"] for g in bundle["builders"][-1]["updater"]["generations"]]
    return public


def module(report):
    return ("// Recorded AArch64 experiment. Generated by native/export-self-build.py.\n"
            "export const selfBuild = Object.freeze(" + json.dumps(report,indent=2) + ");\n")


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("series")
    args=parser.parse_args()
    print(module(export(args.directory.resolve(),args.series)),end="")
