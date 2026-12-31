"""Fixed, brokered validators and a fresh diagnostic firmware for an inferred module."""

import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import time

import bundle
from evolution import pack, projection_run, session
from evolution.image import (DIAGNOSTIC, check, equal, file_sha, read_json, witness, write_json)
from evolution.source_update import MODULE
from probe import digest, encode

ROOT = bundle.ROOT
_LOCAL = "authority-free-local-diagnostic"
_COMMANDS = {
    "format": ["rustfmt", "--edition", "2024", "--check", "--config", "skip_children=true", str(MODULE)],
    "unit": ["cargo", "test", "--package", "linux_libos", "--lib", "--profile", "dev-fast"],
}
_DEV = ["python3", "-I", "-S", "scripts/kagiroi_dev_cycle.py", "check"]


def _run(path, argv):
    with path.open("xb") as out:
        subprocess.run(argv, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=out,
                       stderr=subprocess.STDOUT, check=True)


def bind_measurements(plan, timing):
    raw = json.dumps(timing, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    check(plan["timing_report_digest"] == "sha256:" + digest(raw.encode("utf-8")),
          "different timing report")
    planned = [(g["gate_id"], g["command"]) for g in plan["gates"] if g["invalidated"] is True]
    executed = [(m["gate_id"], m["command"]) for m in timing["measurements"]]
    check(len(planned) == len({k for k, _ in planned}) == plan["invalidated_gate_count"]
          and len(plan["gates"]) == plan["gate_count"] and sorted(planned) == sorted(executed),
          "development gate inventory changed")


def _plan(work, generation, command, create):
    """The development cycle prints a locator. Recheck its structured result and source."""
    relative = Path(command[command.index("--artifact-dir") + 1])
    check(re.fullmatch(r"out/review/verification-stages/[0-9a-f]{32}", str(relative)),
          "unexpected gate-plan directory")
    if create:
        for name in ("autogenesis-gate-plan.json", "gate-timing-report.json"):
            path = ROOT / relative / name
            check(path.resolve(strict=True) == path, "moved gate plan")
            with path.open("rb") as source, (work / name).open("xb") as dest:
                shutil.copyfileobj(source, dest)
            check(file_sha(work / name) == file_sha(path), "gate plan changed")
    plan = read_json(work / "autogenesis-gate-plan.json")
    timing = read_json(work / "gate-timing-report.json")
    check(re.fullmatch("[0-9a-f]{40}", plan["base"]), "invalid development base")
    prefix = ["cargo", "run", "--package"]
    planners = [["xtask", "--", "autogenesis"], ["kagiroi_dev_controller", "--"]]
    tail = ["gate-plan", "--base", plan["base"], "--artifact-dir", str(relative),
            "--verification-stage", "development", "--run-invalidated"]
    check(command in [prefix + planner + tail for planner in planners], "unexpected gate command")
    bind_measurements(plan, timing)
    execution = plan["run_invalidated"]
    check(plan["source_generation"] == "sha256:" + generation
          and plan["verification_scope"]["stage"] == "development"
          and plan["completion_acceptance_eligible"] is True
          and execution["executed"] is True and execution["all_passed"] is True
          and execution["completion_status"] == "passed"
          and execution["timing_report_path"] == str(relative / "gate-timing-report.json")
          and timing["executed"] is True and timing["measurements"]
          and timing["acceptance_eligible"] is True and not timing["deferred_gate_ids"]
          and all(r["acceptance_eligible"] is True and r["deadline_exceeded"] is False
                  for r in timing["measurements"]), "unverified development checks")
    return {"plan": file_sha(work / "autogenesis-gate-plan.json"),
            "timing": file_sha(work / "gate-timing-report.json"),
            "gates": [m["gate_id"] for m in timing["measurements"]]}


def validators(work, generation, *, create):
    results = {}
    for tag in (*_COMMANDS, "development"):
        stage = work / tag
        if create:
            stage.mkdir(mode=0o700)
            command = (_DEV if tag == "development" else
                       ["out/broker/bin/kagiroi-broker", "--scope", "derive-" + tag,
                        "--execution-class", _LOCAL, "--timeout-secs", "1800", "--", *_COMMANDS[tag]])
            started = time.time_ns()
            _run(stage / "run.log", command)
            session.copy_command_records(stage, started, stage / "run.log")
        actual, invocation = session.command_receipt(stage)
        equal(actual, generation, "different source at " + tag)
        receipt = {"command": invocation, "terminal": file_sha(stage / "terminal.json")}
        if tag == "development":
            receipt.update(_plan(stage, generation, invocation, create))
        else:
            equal(invocation, _COMMANDS[tag], "unexpected command at " + tag)
        results[tag] = receipt
    return results


def snapshot(work, expected, *, create):
    """Retain the exact private image used by this generation's guest boots."""
    active = session.private_image(work)
    path = work / "firmware.bin"
    if create:
        check(file_sha(active) == expected and not os.path.lexists(path),
              "firmware changed or snapshot exists")
        subprocess.run(["/bin/cp", "-c", str(active), str(path)],
                       check=True, stdin=subprocess.DEVNULL)
        check(file_sha(active) == expected, "firmware changed while archiving")
    return pack.check_system(expected, image=path)


def firmware(work, generation, previous, *, create, baseline=False):
    """Rebuild through the normal desktop path. The boot runs no agent-provided command."""
    disk = work / "disk.img"
    active = session.private_image(work)
    script = {"version": 1, "steps": [{"op": "wait", "ms": 1000}]}
    nonce = secrets.token_hex(32) if create else read_json(work / "payload/trial.json")["run"]
    cfg = projection_run.config("measure", nonce, previous)
    projection_run.payload(work, cfg, create=create)
    if create:
        if baseline:
            check(bundle.boot_digest() == previous, "changed default firmware")
            active.parent.parent.mkdir(mode=0o700)
        else:
            check(file_sha(active) == previous, "changed private firmware")
        bundle.disk(work, work / "payload", None)
        write_json(work / "input.json", script)
        write_json(work / "begin.json", {**DIAGNOSTIC, "started": time.time_ns(),
                                         "generation": generation, "disk": witness(work)})
        sys.path.insert(0, str(ROOT / "scripts"))
        import kagiroi_dawn_record as dawn
        status = dawn.main(["record", "--input-only", "--headless", "--renderer", "cpu",
                            "--shared-guest-slot", "--desktop-disk", str(disk),
                            "--out", str(work / "boot"), "--script", str(work / "input.json"),
                            "--timeout-secs", "1550"], rebuild_logs=True, build_scratch=active.parent.parent)
        check(status == 0, "rebuild failed")
        session.copy_broker_records(work, read_json(work / "begin.json")["started"])
    equal(read_json(work / "input.json"), script, "unexpected inputs at rebuild")
    begin = read_json(work / "begin.json")
    equal(begin, {**DIAGNOSTIC, "started": begin["started"],
                  "generation": generation, "disk": witness(work)}, "changed rebuild inputs")
    check(session.rebuild_broker(work, disk) == generation, "different rebuild generation")
    image = file_sha(active if create else work / "firmware.bin")
    check(baseline or image != previous, "generated module did not change firmware")
    return {"image": image, "machine": session.hardware(work),
            "filesystem": snapshot(work, image, create=create),
            "witness": digest(encode({name: file_sha(work / name)
                                       for name in (*session.EVIDENCE, "begin.json")}))}


def rebuild(work, generation, previous, *, create):
    receipt = validators(work, generation, create=create)
    result = firmware(work / "rebuild", generation, previous, create=create)
    return {"checks": receipt, **result}
