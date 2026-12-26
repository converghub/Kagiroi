"""Run one bounded offline AArch64 updater trial on prepared S3 inputs.

Each build and the final independent lineage check take a fresh guest slot
and use this checkout's broker. No image is installed, registered or promoted.
The active guest chooses the change. This driver can only proceed or stop.
Use verify --objective speed|new-feature|packer --artifact-dir PATH to recheck a saved trial.
"""
import argparse
from datetime import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import stat
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
LAB = runpy.run_path(str(ROOT / "scripts/kagiroi_guest_evolution.py"))
FEATURES = runpy.run_path(str(ROOT / "xtask/support/self_host/s3_feature_review.py"))
PACKER = runpy.run_path(str(ROOT / "xtask/support/self_host/s3_packer_review.py"))
CASES = {"new-feature": "feature_evolution", "speed": "updater_evolution", "packer": "packer_evolution"}
equal, require, sha = (LAB[k] for k in ("equal", "require", "sha"))
BROKER = "out/broker/bin/kagiroi-broker"
CLASS = "authority-free-local-diagnostic"
S3 = dict(KAGIROI_QEMU_ACCEL="hvf", ORCHESTRATOROS_FEATURES="embed-display-kex",
          KAGIROI_KERNEL_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
          KAGIROI_FEATURES="aarch64-run-orchestrator,aarch64-use-virtual-timer",
          KAGIROI_AARCH64_RUN_ORCHESTRATOR="1", KAGIROI_AARCH64_RUN_DISPLAYOS="1",
          KAGIROI_AARCH64_USE_VIRTUAL_TIMER="1", KAGIROI_FAST_BUILD="1",
          HELLO_WORLD_FEATURES="self-host-s3-probe", STORAGEOS_FEATURES="self-host-image-volume")
DEFAULT_BUILDS = 5
FLAGS = dict(role="diagnostic_fallback", acceptance_eligible=False, release_proof=False,
             direct_merge=False, effect_class="local_runtime_diagnostic",
             authorization_mode="explicit_local_selector", scope="offline_s3_updater",
             rollback_posture="discard_unpromoted_image")


def environment():
    keep = ("PATH", "HOME", "TMPDIR", "USER", "LOGNAME", "LANG", "LC_ALL", "LC_CTYPE",
            "CARGO_HOME", "RUSTUP_HOME", "DEVELOPER_DIR")
    return {**{k: os.environ[k] for k in keep if k in os.environ}, **S3}


def identity():
    def output(*args):
        return subprocess.check_output(args, cwd=ROOT, env=environment(), text=True).strip()
    require(not output("git", "status", "--porcelain"), "commit the reviewed inputs before the trial")
    commit = output("git", "rev-parse", "HEAD")
    generation = json.loads(output(BROKER, "--print-source-generation"))["digest"]
    require(re.fullmatch("[a-f0-9]{40}", commit) and re.fullmatch("sha256:[a-f0-9]{64}", generation),
            "invalid source identity")
    return dict(git_commit=commit, source_generation=generation)


def review_root(relative):
    require(not relative.is_absolute() and relative.parts[:2] == ("out", "review")
            and len(relative.parts) >= 3
            and all(re.fullmatch("[a-zA-Z0-9][a-zA-Z0-9._-]{0,79}", s) for s in relative.parts),
            "use a local directory below out/review")
    path = ROOT / relative
    require(path.parent.resolve(strict=True) == path.parent, "linked trial directory")
    return path


def pin(relative):
    path = review_root(relative)
    return dict(root=str(relative), trial_sha256=sha(read(path/"trial.json")),
                recipe_sha256=sha(read(path/"series-lineage.json")),
                lineage_sha256=sha(read(path/"series-lineage/generations.json")))


def verify_image(directory, binding):
    for name, key in (("uefi-aarch64.bin", "raw_sha256"), ("kagiroi_kernel.elf", "kernel_elf_sha256")):
        path = directory/"boot"/name
        require(path.resolve(strict=True) == path and path.is_file() and path.stat().st_size > 0,
                "missing prior image")
        h = hashlib.sha256()
        with path.open("rb") as data:
            for block in iter(lambda: data.read(1 << 20), b""):
                h.update(block)
        require(h.hexdigest() == binding[key], "changed prior image")


def verified_history(link, source, files, boots, challenges, tasks, *, objective="new-feature", segments=None):
    # Walk backwards using pinned paths only. Recheck every capture in forward
    # order, including the transition from each replay to the next campaign.
    require(objective in CASES, "unknown trial objective")
    features = objective == "new-feature"
    case = CASES[objective]
    links = []
    seen = set()
    while link is not None:
        relative = Path(link["root"])
        require(relative not in seen, "cyclic trial")
        seen.add(relative)
        equal(link, pin(relative))
        links.append(link)
        link = json.loads(read(ROOT/relative/"series-lineage.json")).get("previous")
        require(features or link is None, "only feature trials can resume")
    anchor = prior_link = None
    for link in reversed(links):
        root = ROOT/link["root"]
        log = json.loads(read(root/"trial.json"))
        require(log["passed"] is True and log["stop_reason"] == "reproduced"
                and log["objective"] == objective and log["evidence_root"] == link["root"]
                and log.get("previous") == prior_link and log["lineage_sha256"] == link["lineage_sha256"]
                and log["elapsed_ns_including_slots"] > 0, "unfinished trial")
        equal({k:log[k] for k in {**source, **FLAGS}}, {**source, **FLAGS})
        n = log["requested_builds"]
        check_recipe_size((root/"series").relative_to(ROOT), n, prior_link)
        timing = campaign_timing(root, n)
        equal(log["timing"], timing)
        require(type(log["elapsed_ns_including_slots"]) is int
                and log["elapsed_ns_including_slots"] >= timing["occupied_span_ns"],
                "trial shorter than its measurements")
        plan = dict(**FLAGS, **source, objective=objective, case=case, builds=n,
                    evidence_root=link["root"], per_task_ns=LAB["BUDGET"])
        require("budget" in log, "missing trial limits")
        plan["limits"] = log["budget"]["limits"]
        joint = log.get("include_repair_loss", False)
        require(type(joint) is bool and (features or not joint), "invalid feature demand")
        if joint:
            plan["include_repair_loss"] = True
        recipe = dict(case=case, builds=[])
        if prior_link:
            plan["previous"] = recipe["previous"] = prior_link
        equal(json.loads(read(root/"plan.json")), plan)
        rows = log["stages"]
        require(type(rows) is list and len(rows) == n, "interrupted campaign")
        last = anchor
        prior = None
        start_count = len(boots)
        for i, row in enumerate(rows):
            target = root/"series"/f"k{i}"
            replay = i == n-1
            equal(json.loads(read(root/f"k{i}.json")), row)
            if features:
                point, checked = inspect_feature(target, source, last, replay, files, boots, challenges, tasks, joint)
            elif objective == "packer":
                point, checked = inspect_packer(target, source, last, replay, files, boots, challenges, tasks)
            else:
                point, checked, report = inspect_speed(target, source, last, files, boots, challenges, tasks)
                transition(i, prior, report, n)
                prior = report
            equal(row, dict(**checked, elapsed_ns_including_slot=row["elapsed_ns_including_slot"]))
            verify_image(ROOT/point["build_dir"], checked["binding"])
            require(type(row["elapsed_ns_including_slot"]) is int
                    and row["elapsed_ns_including_slot"] >= timing["flights"][i]["elapsed_ns"],
                    "missing build time")
            recipe["builds"].append(point)
            last = row
        equal(json.loads(read(root/"series-lineage.json")), recipe)
        digest = verify_lineage(root, source, rows, n, recipe["case"], boots, start_count, prior_link, anchor)
        equal(digest, link["lineage_sha256"])
        check_budget_history(root, log, timing, n, prior_link is not None)
        equal(pin(Path(link["root"])), link)
        if segments is not None:
            segments.append(dict(verified=link, builds=n, elapsed_ns_including_slots=log["elapsed_ns_including_slots"],
                                 queue_wait_ns=timing["queue_wait_ns"],
                                 control_inputs_via_stdin=timing["control_inputs_via_stdin"],
                                 other_human_interventions_observed=timing["other_human_interventions_observed"]))
        anchor, prior_link = last, link
    return anchor


def feature_source(report):
    if report["replay"]:
        return "replay_features"
    return "extend_recovery" if "joint" in report else "evolve_features"


def next_feature(last, replay, joint):
    if replay:
        return "replay_features"
    if last and last["feature_update"]["coverage"] == len(FEATURES["DOMAIN"]):
        require(joint, "repair losses not requested")
        return "extend_recovery"
    return "evolve_features"


def linked_receipt(target, source, last, mode, previous_mode, boots, challenges, tasks):
    parent = last["binding"] if last else None
    if parent:
        register_restarts(boots, restart_evidence(target/"parent-health", source), parent, previous_mode)
    point, binding, step, challenge, boot = build_receipt(
        target/"child-build" if parent else target, source, parent, mode)
    register_boot(boots, boot)
    require(challenge not in challenges and binding["task"] not in tasks, "repeated challenge or task")
    challenges.add(challenge)
    tasks.add(binding["task"])
    return point, binding, step, challenge, boot


def inspect_feature(target, source, last, replay, files, boots, challenges, tasks, joint):
    mode = next_feature(last, replay, joint)
    parent = last["binding"] if last else None
    prior = last["feature_update"] if last else None
    point, binding, step, challenge, boot = linked_receipt(
        target, source, last, mode, feature_source(prior) if prior else None, boots, challenges, tasks)
    record = step["feature_update"]
    report = FEATURES["verify"](record, challenge, step["source_tree_sha256"], files, record["pid"], replay,
                                extend=mode == "extend_recovery")
    require(feature_source(report) == mode and (joint or "joint" not in report), "different recovery demand")
    feature_transition(prior, report, replay)
    if parent:
        for key in ("raw_sha256", "kernel_elf_sha256"):
            require((parent[key] == binding[key]) == replay, "feature image identity mismatch")
    return point, dict(**point, binding=binding, boot_identity=boot, challenge=challenge, feature_update=report)


def packer_transition(prior, report, replay):
    equal(report["replay"], replay)
    if prior is None:
        require(not replay and report["parent"] == PACKER["SEED"] and len(report["edits"]) == 1
                and report["previous_tree"] == report["original_tree"], "missing packer founder")
        return
    require(prior["replay"] is False and report["parent"] == prior["ticket"]
            and report["previous_tree"] == prior["current_tree"] and report["original_tree"] == prior["original_tree"]
            and (report["current_tree"] == prior["current_tree"]) == replay
            and (report["packer"] == prior["packer"]) == replay and len(report["edits"]) <= len(PACKER["TYPES"])
            and len(report["edits"]) == len(prior["edits"]) + int(not replay),
            "unexpected packer transition")
    equal(report["edits"][:len(prior["edits"])], prior["edits"])
    if replay:
        equal(report["totals"], prior["totals"])


def inspect_packer(target, source, last, replay, files, boots, challenges, tasks):
    mode = "replay_packer" if replay else "evolve_packer"
    point, binding, step, challenge, boot = linked_receipt(
        target, source, last, mode, "evolve_packer", boots, challenges, tasks)
    record = step["packer_update"]
    report = PACKER["verify"](record, challenge, step["source_tree_sha256"], files,
                              record["pid"], replay, step["packed"], step["packer"])
    packer_transition(last["packer_update"] if last else None, report, replay)
    if last:
        for key in ("raw_sha256", "kernel_elf_sha256"):
            require((last["binding"][key] == binding[key]) == replay, "packer image identity mismatch")
    return point, dict(**point, binding=binding, boot_identity=boot, challenge=challenge, packer_update=report)


def inspect_speed(target, source, last, files, boots, challenges, tasks):
    parent = last["binding"] if last else None
    point, binding, step, challenge, boot = linked_receipt(
        target, source, last, "evolve_updater", "evolve_updater", boots, challenges, tasks)
    report = LAB["verify"](step["updater"], challenge, step["source_tree_sha256"], files)
    if parent:
        replay = report["history"] == report["successor"]
        for key in ("raw_sha256", "kernel_elf_sha256"):
            require((parent[key] == binding[key]) == replay, "updater image identity mismatch")
    row = dict(**point, binding=binding, boot_identity=boot, challenge=challenge,
               history=report["history"], successor=report["successor"], faster=report["faster"],
               measurements=report["generations"], timings_ns=[g["total_ns"] for g in report["generations"]])
    return point, row, report


def fresh(relative):
    path = review_root(relative)
    path.mkdir(mode=0o700)
    return path


def read(path):
    require(path.resolve(strict=True) == path and path.is_file() and path.stat().st_size <= 4 << 20,
            "invalid trial input")
    return path.read_bytes()


def save(path, value):
    with path.open("x", encoding="utf-8") as f:
        json.dump(value, f, indent=2, sort_keys=True)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())


NS = 1_000_000_000
# Admission estimates for local trial artifacts only. Recount after cleanup.
# The build volume, raw image, ELF, capsule and parent trials used about 6 GiB
# together. A pair of cold boots used about 68 MiB on the same configuration.
BUILD_ALLOWANCE = 8 << 30
PAIR_ALLOWANCE = 256 << 20


def instant(text):
    try:
        stamp = datetime.fromisoformat(text)
        if stamp.tzinfo is None or stamp.microsecond:
            raise ValueError
        return int(stamp.timestamp()) * NS
    except (ValueError, OverflowError, OSError) as error:
        raise argparse.ArgumentTypeError("specify a whole second with a UTC offset") from error


def check_limits(limits):
    require(type(limits) is dict and set(limits) == {"seconds","bytes","opens_ns","closes_ns"},
            "unexpected campaign limits")
    for key in ("seconds","bytes"):
        v = limits[key]
        require(v is None or type(v) is int and 0 < v < 1 << 63, "invalid " + key + " budget")
    begin, end = limits["opens_ns"], limits["closes_ns"]
    require((begin is None and end is None)
            or (type(begin) is type(end) is int and 0 < begin < end and begin % NS == end % NS == 0),
            "invalid trial window")


def campaign_budget(start, *, seconds=None, size=None, opens=None, closes=None):
    limits = dict(seconds=seconds, bytes=size, opens_ns=opens, closes_ns=closes)
    check_limits(limits)
    return dict(limits=limits, start_ns=start, admissions=[])


def trial_bytes(root):
    # Logical sizes include sparse disks. Do not follow links or count an
    # unrelated checkout. The terminal receipt is written after this census.
    total = 0
    for directory, subdirs, files in os.walk(root, onerror=raise_walk_error):
        for name in subdirs:
            require(not (Path(directory)/name).is_symlink(), "linked evidence directory")
        for name in files:
            path = Path(directory)/name
            if path == root/"trial.json":
                continue
            info = path.lstat()
            require(stat.S_ISREG(info.st_mode), "non-file trial artifact")
            total += info.st_size
    return total


def raise_walk_error(error):
    raise error


def remaining(limits, point):
    check_limits(limits)
    times = []
    elapsed = point["elapsed_ns"]
    wall = point["utc_ns"]
    require(type(elapsed) is int and elapsed >= 0 and type(wall) is int and wall > 0
            and type(point["artifact_bytes"]) is int and point["artifact_bytes"] >= 0, "invalid usage")
    if limits["opens_ns"] is not None:
        if not limits["opens_ns"] <= wall < limits["closes_ns"]:
            raise TrialStopped("outside_window")
        times.append(limits["closes_ns"] - wall)
    if limits["seconds"] is not None:
        times.append(limits["seconds"]*NS - elapsed)
    if times and min(times) <= 0:
        raise TrialStopped("time_budget_exhausted")
    if limits["bytes"] is not None and point["artifact_bytes"] > limits["bytes"]:
        raise TrialStopped("artifact_budget_exhausted")
    return min(times) // NS if times else None


def allowance(limits, point, name, count, duration):
    seconds = remaining(limits, point)
    reserve = PAIR_ALLOWANCE*count if name == "lineage" else BUILD_ALLOWANCE
    if limits["bytes"] is not None and point["artifact_bytes"] + reserve > limits["bytes"]:
        raise TrialStopped("artifact_budget_exhausted")
    if seconds is None:
        return 1800, duration
    if seconds < 2:
        raise TrialStopped("time_budget_exhausted")
    # The wait occurs outside the broker's timeout. Reserve both inside
    # the remaining window, leaving a second for the launch itself.
    wait = min(1800, (seconds-1)//5)
    return wait, min(duration, seconds-1-wait)


def usage(root, budget):
    size = trial_bytes(root)
    return dict(artifact_bytes=size, utc_ns=time.time_ns(), elapsed_ns=time.monotonic_ns()-budget["start_ns"])


def check_budget_history(root, log, timing, count, resumed):
    budget = log["budget"]
    limits, start, observations = budget["limits"], budget["start_ns"], budget["admissions"]
    require(type(start) is int and start >= 0 and len(observations) == count + 1, "missing admissions")
    previous = previous_wall = 0
    for i, (point, flight_row) in enumerate(zip(observations, timing["flights"], strict=True)):
        name = flight_row["name"]
        duration = 2100 if i == count else (11400 if i or resumed else 10800)
        wait, run = allowance(limits, point, name, count, duration)
        equal([point["name"],point["wait_seconds"],point["timeout_seconds"]], [name,wait,run])
        require(previous <= point["elapsed_ns"] <= flight_row["started_ns"]-start, "admission order")
        require(point["utc_ns"] >= previous_wall, "trial clock moved backwards")
        previous, previous_wall = flight_row["ended_ns"] - start, point["utc_ns"]
    end = budget["final"]
    remaining(limits, end)
    require(previous <= end["elapsed_ns"] <= log["elapsed_ns_including_slots"] and end["utc_ns"] >= previous_wall,
            "unfinished accounting")
    equal(end["artifact_bytes"], trial_bytes(root))


def flight(name, args, duration, *, wait_seconds=1800):
    print("S3", name, flush=True)
    reader, writer = os.pipe()
    command = [sys.executable, "-I", "-S", "scripts/kagiroi_guest_slot.py",
               "--wait-timing-fd", str(writer), "--wait-secs", str(wait_seconds), "--", "--scope", "guest-updater-"+name,
               "--execution-class", CLASS, "--timeout-secs", str(duration), "--",
               "out/cargo/debug/xtask", "--arch", "aarch64", *args]
    started = time.monotonic_ns()
    with os.fdopen(reader, "rb") as stream:
        # Do not infer slot waiting from log lines or from the guest clock.
        with os.fdopen(writer, "wb"):
            child = subprocess.Popen(command, cwd=ROOT, env=environment(), stdin=subprocess.DEVNULL,
                                     pass_fds=(writer,))
        with child:
            code = child.wait()
            ended = time.monotonic_ns()
            data = stream.read(513)
    if not data and code:
        raise subprocess.CalledProcessError(code, command)
    require(0 < len(data) <= 512, "missing queue interval")
    receipt = json.loads(data)
    require(type(receipt) is dict and set(receipt) == {"entered_ns", "left_ns", "admitted", "pid"},
            "invalid guest queue receipt")
    wait = queue_interval(receipt, child.pid, started, ended, code)
    return dict(**receipt, name=name, started_ns=started, ended_ns=ended, queue_wait_ns=wait,
                exit_code=code, stdin="closed", **FLAGS)


def queue_interval(receipt, pid, start, end, code):
    entered, left = receipt["entered_ns"], receipt["left_ns"]
    require(all(type(v) is int for v in (pid, start, end, code)) and 0 <= start < end
            and type(receipt["pid"]) is int and receipt["pid"] == pid > 0
            and type(entered) is int and type(left) is int and start <= entered <= left <= end
            and type(receipt["admitted"]) is bool and (receipt["admitted"] or code == 75),
            "unbound guest queue timing")
    return left-entered


def measured_flight(root, name, args, duration, budget, count):
    point = usage(root, budget)
    point["name"] = name
    budget["admissions"].append(point)
    wait, run = allowance(budget["limits"], point, name, count, duration)
    point.update(wait_seconds=wait, timeout_seconds=run)
    result = flight(name, args, run, wait_seconds=wait)
    save(root/f"slot-{name}.json", result)
    remaining(budget["limits"], usage(root, budget))
    if result["exit_code"]:
        raise subprocess.CalledProcessError(result["exit_code"], args)


def campaign_timing(root, count):
    rows = []
    for name in [*(f"k{i}" for i in range(count)), "lineage"]:
        raw = read(root/f"slot-{name}.json")
        r = json.loads(raw)
        require(type(r) is dict and set(r) == set(FLAGS) | {
                "name", "exit_code", "stdin", "pid", "admitted", "entered_ns", "left_ns",
                "started_ns", "ended_ns", "queue_wait_ns"}, "unexpected flight receipt")
        equal({k:r[k] for k in FLAGS}, FLAGS)
        equal([r["name"], r["exit_code"], r["stdin"]], [name, 0, "closed"])
        interval = queue_interval(r, r["pid"], r["started_ns"], r["ended_ns"], 0)
        equal(interval, r["queue_wait_ns"])
        require(not rows or rows[-1]["ended_ns"] <= r["started_ns"], "overlapping flights")
        rows.append(dict(name=name, started_ns=r["started_ns"], ended_ns=r["ended_ns"],
                         elapsed_ns=r["ended_ns"]-r["started_ns"],
                         queue_wait_ns=interval, receipt_sha256=sha(raw)))
    return dict(flights=rows, occupied_span_ns=rows[-1]["ended_ns"]-rows[0]["started_ns"],
                queue_wait_ns=sum(r["queue_wait_ns"] for r in rows),
                control_inputs_via_stdin=0, other_human_interventions_observed=None)


def build_receipt(directory, source, parent, selector):
    # Resolve only the single Task created in this new directory. Never
    # derive a command, artifact path or verdict from a console message.
    tasks = list((directory.parent / "self-host-s3-image-tasks").glob("task-*"))
    require(len(tasks) == 1 and re.fullmatch("task-[a-f0-9]{64}", tasks[0].name),
            "missing or ambiguous guest image task")
    task = tasks[0]
    head = json.loads(read(task / "head.json"))
    log = read(task / "events.log")
    event = json.loads(log.splitlines()[-1])
    require(head["schema"] == "kagiroi.task.head.v1" and head["task_id"] == event["task_id"] == task.name
            and head["log_bytes"] == len(log) and head["log_sha256"] == sha(log)
            and head["sequence"] == event["sequence"] and head["state_digest"] == event["next_state_digest"]
            and event["payload"]["type"] == "guest_build_finished", "incomplete build task")
    receipt = event["payload"]["receipt"]
    data = read(directory / "initial-export-capture.json")
    equal(receipt["capture"], dict(name="guest-build-capture.json", bytes=len(data), sha256=sha(data)))
    require(read(task/"guest-build-capture.json") == data, "build capture mismatch")
    capture = json.loads(data)
    context = capture["expected_context"]
    equal({k:context[k] for k in source}, source)
    equal({k:capture[k] for k in ("role", "acceptance_eligible", "release_proof", "direct_merge")},
          {k:FLAGS[k] for k in ("role", "acceptance_eligible", "release_proof", "direct_merge")})
    if parent is None:
        require("parent_guest_build" not in context, "unexpected parent of initial build")
    else:
        snapshot = context["artifact_snapshot_digest"]
        require(re.fullmatch("sha256:[a-f0-9]{64}", snapshot)
                and context["kernel_sha256"] == parent["kernel_elf_sha256"], "wrong parent kernel")
        equal(context["parent_guest_build"], dict(**parent, verified_parent_boot_snapshot=snapshot))
    require(capture["execution_class"] == CLASS and context["guest_build_source"] == selector
            and receipt["input"]["workload"] == "kernel_image"
            and all(receipt["input"][k] == context[k] for k in ("source_generation", "owner_episode_digest", "kernel_sha256"))
            and not capture.get("qemu_error") and not capture.get("capture_error")
            and not capture.get("cleanup_error") and capture["cleanup"]["status"] == "done"
            and capture["cleanup"]["embedded_receipt"]["complete"] is True
            and capture["cleanup"]["embedded_receipt"]["qemu_child_terminal_observed"] is True,
            "invalid guest image or incomplete teardown")
    boot = capture["workspace_disk_readback"]["boot"]
    equal(receipt["outcome"], dict(status="verified_image", image_sha256=boot["sha256"]))
    journal = read(directory / "boot/build-steps.json")
    require(sha(journal) == boot["journal_sha256"], "changed updater journal")
    steps = json.loads(journal)
    packing = selector in ("evolve_packer", "replay_packer")
    require(packing or not any("packer_update" in s or "packer_measure" in s for s in steps),
            "packer operation on another objective")
    if selector == "evolve_updater":
        require(len(steps) == boot["build_steps"] == 32 and steps[5]["source_sha256"] ==
                sha(read(ROOT/"xtask/support/self_host/s3_delta.rs")), "unexpected guest build")
        require(steps[4]["updater"]["schema"] == LAB["NATIVE_SCHEMA"], "stale candidate inventory")
    else:
        run = capture["capture"]["milestones"]["self_host_s3_result"]
        operation = "packer_update" if packing else "feature_update"
        require((packing or selector in ("evolve_features", "replay_features", "extend_recovery"))
                and len(steps) == boot["build_steps"] == 31
                and run["exit_status"] == 0 and not any("updater" in step for step in steps)
                and sum(operation in step for step in steps) == 1
                and steps[4][operation]["pid"] == run["decoded"]["driver"] != run["spawned_pid"]
                and run["spawned_pid"] == capture["workspace_disk_readback"]["root_pid"] > 0,
                "unbound guest operation")
    binding = dict(task=task.name, capture_sha256=sha(data), raw_sha256=boot["sha256"],
                   kernel_elf_sha256=boot["elf_sha256"])
    point = dict(task=str(task.relative_to(ROOT)), build_dir=str(directory.relative_to(ROOT)))
    boot_id = capture["capture"]["binding"]["qemu_process_start_identity_digest"]
    operation = steps[4]
    if packing:
        require(steps[5]["program"] == "kagiroi_guest_image_pack" and steps[5]["fresh"] is False,
                "missing fresh packer build")
        operation = dict(**operation, packed=PACKER["packing_steps"](steps), packer=steps[5]["sha256"])
    return point, binding, operation, sha(context["owner_episode_digest"].encode())[:32], boot_id


class TrialStopped(ValueError):
    """A verified measurement that does not permit the next step."""


def transition(index, prior, report, builds):
    current = prior["successor"] if prior else [0]
    equal(report["history"], current)
    if prior:
        equal([report[k] for k in ("original_tree", "previous", "active")],
              [prior[k] for k in ("original_tree", "launcher", "candidate")])
    successor = report["successor"]
    require(0 <= index < builds and len(current) == index+1
            and len(current) <= len(successor) <= len(current)+1
            and successor[:len(current)] == current and len(set(successor)) == len(successor),
            "invalid successor")
    if any(won is False for won in report["faster"]):
        raise TrialStopped("performance_regression")
    equal(report["faster"], [True]*(len(successor)-1))
    if len(successor) == len(current):
        if index != builds - 1:
            raise TrialStopped("no_successor")
        equal([report["active"], report["previous"]], [report["candidate"], report["launcher"]])
    elif index == builds - 1:
        # Even a winning new candidate still needs its own independent rebuild.
        raise TrialStopped("build_budget_exhausted")
    stats = report["generations"]
    require(len(stats) == len(successor), "missing measurements")
    for generation, stat in enumerate(stats[3:], 3):
        require(stat["standalone_skipped"] > 0, "new shortcut was never used")
        equal(stat["boot_code_parts"], min(3, generation - 2))
        if generation >= 5:
            require(stat["source_reuses"] > 0, "trial sources were never reused")


def register_boot(seen, boot):
    require(type(boot) is str and re.fullmatch("[a-f0-9]{64}", boot) and boot not in seen,
            "missing or repeated boot")
    seen.add(boot)


def register_restarts(seen, trial, binding, selector="evolve_updater"):
    require(trial["schema"] == "kagiroi.guest_image_trial.v1" and trial["source"] == selector
            and trial["release_proof"] is False and type(trial["boot_identities"]) is list
            and len(trial["boot_identities"]) == 2, "incomplete restart trial")
    equal([trial[k] for k in ("producer_task", "capture_sha256", "raw_sha256", "kernel_elf_sha256")],
          [binding[k] for k in ("task", "capture_sha256", "raw_sha256", "kernel_elf_sha256")])
    for boot in trial["boot_identities"]:
        register_boot(seen, boot)


def restart_evidence(path, source, expected=None):
    def document(file, digest=None):
        data = read(file)
        require(digest is None or sha(data) == digest, "restart report changed")
        return json.loads(data)
    trial = document(path/"guest-image-trial.json")
    if expected is not None:
        equal(trial, expected)
    LAB["verify_restarts"](path, trial, (source["git_commit"], source["source_generation"]), document)
    return trial


def check_build_graph(files):
    # The ordinary guest permits single-package builds after manifest drift.
    # The updater image requires a single batch. Check the same decision
    # before reserving a VM rather than after compiling the whole OS.
    project = LAB["KERNEL"]["KernelProject"]()
    plan = json.loads((LAB["ROOT"] / project.cargo_groups).read_bytes())
    driver = runpy.run_path(str(LAB["ROOT"] / "xtask/support/self_host/s3_guest.py"))
    profile = {"base_programs": project.base, "cargo_groups": plan}
    batches = driver["base_builds"](profile, files, sha(project.manifest()))
    require(batches == [project.base] and len(project.base) == 15,
            "unsupported native updater graph: verify the seed and installed S3 Cargo manifests")


def check_recipe_size(folder, builds, previous=None):
    # With a verified replay anchor the first transition already has an
    # independent parent. Both that parent and the new image are cold-booted.
    require(type(builds) is int and builds >= (2 if previous else 3), "missing parent, change or rebuild")
    # The lineage reader accepts a 64 KiB recipe. Account for the actual
    # paths before taking a guest slot, including the fixed-size Task names.
    def entry(i):
        directory = folder/f"k{i}"
        return dict(task=str(directory/"self-host-s3-image-tasks"/("task-"+"0"*64)),
                    build_dir=str(directory/"child-build" if i or previous else directory))

    require(builds <= 65536 // 64, "lineage recipe exceeds 64 KiB")
    spec = dict(case="updater_evolution", builds=[entry(i) for i in range(builds)])
    if previous:
        spec.update(case="feature_evolution", previous=previous)
    require(len((json.dumps(spec, indent=2)+"\n").encode()) <= 65536,
            "lineage recipe exceeds 64 KiB")


def feature_transition(prior, report, replay):
    equal(report["replay"], replay)
    if prior is None:
        require(not replay and report["parent"] == "", "feature founder missing")
    else:
        equal([report[k] for k in ("parent", "previous", "original_tree", "before")],
              [prior[k] for k in ("program", "launcher", "original_tree", "after")])
    if replay:
        equal([report["program"], report["launcher"], report["after"]],
              [prior["program"], prior["launcher"], prior["after"]])
        equal(report.get("joint"), prior.get("joint"))
    elif "joint" in report:
        demand = report["joint"]
        require(report["coverage"] == report["previous_coverage"] == len(FEATURES["DOMAIN"])
                and int(demand["lost"], 16) > 0 and int(demand["before"], 16) == 0
                and int(demand["after"], 16) & (1 << report["missing"]), "no repair-loss gain")
    else:
        require(report["coverage"] > report["previous_coverage"], "no new capability")


def trial(root, source, rows, builds=DEFAULT_BUILDS, objective="speed", link=None, joint=False, budget=None):
    require(objective in CASES, "unknown trial objective")
    features = objective == "new-feature"
    packing = objective == "packer"
    require(type(joint) is bool and (not joint or features), "wrong recovery objective")
    case = CASES[objective]
    if budget is None:
        budget = campaign_budget(time.monotonic_ns())
    files = LAB["source_manifest"]()
    check_build_graph(files)
    folder = root/"series"
    require(link is None or features, "resume requires a completed feature trial")
    check_recipe_size(folder.relative_to(ROOT), builds, link)
    boots, challenges, tasks = set(), set(), set()
    anchor = verified_history(link, source, files, boots, challenges, tasks)
    start_count = len(boots)
    acquired = len(bytes.fromhex(anchor["feature_update"]["program"])) if anchor else 0
    if features and not joint and acquired + builds-1 > FEATURES["DATA_FRAGMENTS"]:
        raise TrialStopped("fragment_domain_exhausted")
    if packing and builds > len(PACKER["TYPES"]) + 1:
        raise TrialStopped("packer_sites_exhausted")
    if objective == "speed" and not any(len(path) == builds for path in LAB["NATIVE_HISTORIES"]):
        raise TrialStopped("no_candidate_path")
    plan = dict(**FLAGS, **source, objective=objective, case=case, builds=builds,
                evidence_root=str(root.relative_to(ROOT)), per_task_ns=LAB["BUDGET"])
    if link:
        plan["previous"] = link
    if joint:
        plan["include_repair_loss"] = True
    check_limits(budget["limits"])
    plan["limits"] = budget["limits"]
    save(root/"plan.json", plan)
    folder.mkdir(mode=0o700)
    spec = {"case":case, "builds":[]}
    if link:
        spec["previous"] = link
    prior = None
    previous = anchor
    for i in range(builds):
        target = folder/f"k{i}"
        replay = (features or packing) and i == builds-1
        last = rows[-1] if rows else anchor
        if packing:
            mode = "replay_packer" if replay else "evolve_packer"
        else:
            mode = next_feature(last, replay, joint) if features else "evolve_updater"
        args = ["guest-image-rebuild" if previous else "guest-build-volume", "--source", mode.replace("_", "-")]
        if previous is not None:
            args.extend(["--task", previous["task"], "--build-dir", previous["build_dir"]])
        args.extend(["--artifact-dir", str(target.relative_to(ROOT))])
        equal(identity(), source)
        equal(json.loads(read(root/"plan.json")), plan)
        tick = time.monotonic_ns()
        # Only the rebuilds also include an independent parent health trial.
        measured_flight(root, f"k{i}", args, 11400 if previous else 10800, budget, builds)
        elapsed = time.monotonic_ns() - tick
        equal(identity(), source)
        if features:
            previous, row = inspect_feature(target, source, last, replay, files, boots, challenges, tasks, joint)
            report = row["feature_update"]
        elif packing:
            previous, row = inspect_packer(target, source, last, replay, files, boots, challenges, tasks)
            report = row["packer_update"]
        else:
            previous, row, report = inspect_speed(target, source, last, files, boots, challenges, tasks)
        row["elapsed_ns_including_slot"] = elapsed
        rows.append(row)
        save(root/f"k{i}.json", row)
        if features:
            print("S3", f"k{i}", mode, report["program"], report["coverage"], flush=True)
        elif packing:
            print("S3", f"k{i}", mode, report["edits"][-1]["name"], report["totals"], flush=True)
        else:
            transition(i, prior, report, builds)
            print("S3", f"k{i}", row["successor"], row["timings_ns"], flush=True)
        prior = report
        spec["builds"].append(previous)
    recipe = root/"series-lineage.json"
    save(recipe, spec)
    destination = root/"series-lineage"
    equal(identity(), source)
    measured_flight(root, "lineage", ["guest-image-lineage", "--experiment", str(recipe.relative_to(ROOT)),
                       "--artifact-dir", str(destination.relative_to(ROOT))], 2100, budget, builds)
    equal(identity(), source)
    equal(json.loads(read(root/"plan.json")), plan)
    equal(json.loads(read(recipe)), spec)
    if link:
        equal(pin(Path(link["root"])), link)
    return verify_lineage(root, source, rows, builds, case, boots, start_count, link, anchor)


def verify_lineage(root, source, rows, builds, case, boots, start_count, link, anchor):
    destination = root/"series-lineage"
    features = case == "feature_evolution"
    packing = case == "packer_evolution"
    selector = "evolve_packer" if packing else "evolve_updater"
    raw = read(destination/"generations.json")
    outcome = json.loads(raw)
    require(outcome["schema"] == "kagiroi.self_host.generations.v1"
            and len(outcome["builders"]) == len(rows) == builds and len(outcome["cold_trials"]) == builds - 1
            and outcome["approval_or_release_proof"] is False, "missing independent verification")
    equal(outcome.get("previous"), link)
    if link:
        resumed = restart_evidence(destination/"k0-trial", source, outcome["resume_trial"])
        register_restarts(boots, resumed, anchor["binding"], "replay_features")
    else:
        require("resume_trial" not in outcome, "unexpected resume witness")
    for row, builder in zip(rows, outcome["builders"]):
        equal(builder["boot_identity"], row["boot_identity"])
        if features:
            equal(builder["feature_update"], row["feature_update"])
        if packing:
            equal(builder["packer_update"], row["packer_update"])
            equal(builder["source_tree_sha256"], row["packer_update"]["current_tree"])
            equal(builder["source"], "replay_packer" if row["packer_update"]["replay"] else selector)
        equal([builder[k] for k in ("task","capture_sha256","produced_raw_sha256","produced_elf_sha256")],
              [row["binding"][k] for k in ("task","capture_sha256","raw_sha256","kernel_elf_sha256")])
    for i, (row, cold) in enumerate(zip(rows[:-1], outcome["cold_trials"]), 1):
        trial_record = restart_evidence(destination/f"k{i}-trial", source, cold)
        register_restarts(boots, trial_record, row["binding"],
                          feature_source(row["feature_update"]) if features else selector)
    require(len(boots)-start_count == builds + 4*(builds if link else builds-1), "incomplete boot campaign")
    criterion = {"feature_evolution": "new_capabilities_verified", "packer_evolution": "descriptor_storage_reduced",
                 "updater_evolution": "all_orders_and_rounds_faster"}[case]
    equal([outcome[case][k] for k in (criterion, "final_raw_reproduced", "final_elf_reproduced")], [True]*3)
    return sha(raw)


def verify_saved(relative, objective):
    """Reopen the original files without admitting a build or trusting the summary."""
    source = identity()
    link = pin(relative)
    boots, challenges, tasks = set(), set(), set()
    segments = []
    last = verified_history(link, source, LAB["source_manifest"](), boots, challenges, tasks,
                            objective=objective, segments=segments)
    log = json.loads(read(ROOT/relative/"trial.json"))
    result = dict(**FLAGS, **source, objective=objective, verified=link, distinct_boots=len(boots),
                  distinct_tasks=len(tasks), distinct_challenges=len(challenges), final_image=last["binding"],
                  segments=segments, elapsed_ns_including_slots=sum(s["elapsed_ns_including_slots"] for s in segments),
                  queue_wait_ns=sum(s["queue_wait_ns"] for s in segments),
                  control_inputs_via_stdin=sum(s["control_inputs_via_stdin"] for s in segments),
                  other_human_interventions_observed=None)
    if objective == "speed":
        result["generations"] = last["measurements"]
        result["task_regressions"] = [
            dict(build=i, task=task, parent=old["profile"], successor=new["profile"], extra_ns=b-a)
            for i, row in enumerate(log["stages"])
            for old, new in zip(row["measurements"], row["measurements"][1:])
            for task, (a, b) in enumerate(zip(old["by_task_ns"], new["by_task_ns"], strict=True))
            if b > a]
    elif objective == "packer":
        final = last["packer_update"]
        diffs = PACKER["encoder_diffs"]([row["packer_update"] for row in log["stages"]])
        result["packers"] = []
        for row, diff in zip(log["stages"], diffs, strict=True):
            step = row["packer_update"]
            result["packers"].append(dict(
                ticket=step["ticket"], packs=step["packs"], totals=step["totals"], replay=step["replay"],
                task=row["task"], journal=row["build_dir"]+"/boot/build-steps.json", encoder_diff=diff,
                executable_sha256=step["packer"], source_tree_sha256=step["current_tree"]))
        result["edits"] = final["edits"]
        result["descriptor_storage"] = dict(
            columns=["temporary_vec_count", "temporary_vec_capacity_bytes", "descriptor_bytes"],
            original=final["totals"][0], prior_revision=final["totals"][1], current=final["totals"][2])
    else:
        result["coverage"] = last["feature_update"]["coverage"]
    equal(pin(relative), link)
    equal(identity(), source)
    return result


def main():
    if sys.argv[1:2] == ["verify"]:
        review = argparse.ArgumentParser(description=verify_saved.__doc__)
        review.add_argument("--artifact-dir", required=True, type=Path)
        review.add_argument("--objective", required=True, choices=tuple(CASES))
        args = review.parse_args(sys.argv[2:])
        print(json.dumps(verify_saved(args.artifact_dir, args.objective), indent=2, sort_keys=True))
        return
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifact-dir", type=Path, required=True)
    parser.add_argument("--objective", choices=tuple(CASES), default="speed",
                        help="choose updater speed, fragment recovery, or temporary KEX descriptor storage before boot")
    parser.add_argument("--builds", type=int,
                        help="exact full builds including final reproduction (default 5, packer 4). "
                             "Use 6 for K5. A new candidate on the final build cannot pass. "
                             "Unsupported lengths stop before reserving a VM.")
    parser.add_argument("--resume-from", type=Path,
                        help="recheck and continue a completed local new-feature campaign on the same source")
    parser.add_argument("--include-repair-loss", action="store_true",
                        help="after full data recovery, require new solutions when repair fragments also disappear")
    parser.add_argument("--time-limit-secs", type=int, help="trial wall budget, including verification and slot waits")
    parser.add_argument("--artifact-limit-bytes", type=int, help="local artifact budget checked at each admission")
    parser.add_argument("--window-start", type=instant, help="earliest start, ISO 8601 with UTC offset")
    parser.add_argument("--window-end", type=instant, help="exclusive deadline, ISO 8601 with UTC offset")
    args = parser.parse_args()
    if args.builds is None:
        args.builds = len(PACKER["TYPES"]) + 1 if args.objective == "packer" else DEFAULT_BUILDS
    try:
        budget = campaign_budget(time.monotonic_ns(), seconds=args.time_limit_secs, size=args.artifact_limit_bytes,
                                 opens=args.window_start, closes=args.window_end)
    except ValueError as error:
        parser.error(str(error))
    if (args.resume_from or args.include_repair_loss) and args.objective != "new-feature":
        parser.error("--resume-from and --include-repair-loss require --objective new-feature")
    if args.builds < (2 if args.resume_from else 3):
        parser.error("need a parent, at least one further change, and a final rebuild")
    source = identity()
    root = fresh(args.artifact_dir)
    start = budget["start_ns"]
    log = dict(**FLAGS, **source, evidence_root=str(args.artifact_dir), stages=[], passed=False,
               requested_builds=args.builds, objective=args.objective)
    log["budget"] = budget
    try:
        remaining(budget["limits"], usage(root, budget))
        if args.resume_from:
            log["previous"] = pin(args.resume_from)
        if args.include_repair_loss:
            log["include_repair_loss"] = True
        log["lineage_sha256"] = trial(root, source, log["stages"], args.builds, args.objective,
                                      log.get("previous"), args.include_repair_loss, budget)
        log["timing"] = campaign_timing(root, args.builds)
        budget["final"] = usage(root, budget)
        log["elapsed_ns_including_slots"] = time.monotonic_ns() - start
        check_budget_history(root, log, log["timing"], args.builds, args.resume_from is not None)
        remaining(budget["limits"], usage(root, budget))
        log["passed"] = True
        log["stop_reason"] = "reproduced"
    except TrialStopped as failure:
        log.update(error=type(failure).__name__, stop_reason=str(failure))
        raise
    except subprocess.CalledProcessError as failure:
        log.update(error="child_exit", exit_code=failure.returncode, stop_reason="child_failed")
        raise
    except Exception as failure:
        log.update(error=type(failure).__name__, stop_reason="verification_failed")
        raise
    finally:
        if not log["passed"]:
            try:
                budget["final"] = usage(root, budget)
            except (OSError, ValueError):
                budget["final"] = None
        log["elapsed_ns_including_slots"] = time.monotonic_ns() - start
        save(root/"trial.json", log)


if __name__ == "__main__":
    try:
        main()
    except TrialStopped as stopped:
        print("S3 stopped", stopped, file=sys.stderr)
        sys.exit(75)
