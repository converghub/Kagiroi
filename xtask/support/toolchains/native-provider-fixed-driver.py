#!/usr/bin/env python3
"""Fixed prepare/corrections batch inside one authority-free broker flight.

No nested broker, guest, resume, fallback, or cleanup. Existing helpers
keep their pinned input and pre/postimage checks; the outer broker checks the
free space and keeps its source-generation and process-custody fences.
Receipts are diagnostic only.
"""
import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import re
import stat
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[3]
NAME = "qemu-virgl-metal-native-v19"
# (stage, argument of apply-corrections.py, manifest), in the order of the patches.
CORRECTIONS = (
    ("corrections", (), "corrections.json"),
    ("feature", ("--feature",), "feature-corrections.json"),
    ("cocoa", ("--cocoa",), "cocoa-corrections.json"),
    ("ledger", ("--ledger",), "ledger-corrections.json"),
    ("initial", ("--initial",), "initial-corrections.json"),
    ("retire", ("--retire",), "retire-corrections.json"),
    ("display", ("--display",), "display-corrections.json"),
    ("display-type", ("--display-type",), "display-type-corrections.json"),
    ("present", ("--present",), "present-corrections.json"),
    ("scanout", ("--scanout",), "scanout-corrections.json"),
    ("observer", ("--observer",), "observer-corrections.json"),
    ("content", ("--content",), "content-corrections.json"),
    ("metal-scanout", ("--metal-scanout",), "metal-corrections.json"),
    ("startup-window", ("--startup-window",), "startup-corrections.json"),
    ("visible-startup", ("--visible-startup",), "visible-startup-corrections.json"),
    ("front-regardless", ("--front-regardless",), "front-regardless-corrections.json"),
)
FALSE_FLAGS = {"acceptance_eligible": False, "release_proof": False,
               "direct_merge": False, "guest_started": False}


class DriverError(Exception):
    pass


def broker_binding(environment):
    binding = {}
    for field, suffix in (("execution_class", "EXECUTION_CLASS"),
                          ("action_id", "ACTION_ID"),
                          ("source_generation", "SOURCE_GENERATION"),
                          ("request_started_monotonic_ms", "REQUEST_STARTED_MONOTONIC_MS")):
        value = environment.get("KAGIROI_BUILD_BROKER_" + suffix, "")
        valid = (value == "authority-free-local-diagnostic" if field == "execution_class"
                 else re.fullmatch(r"[1-9][0-9]{0,29}", value) if field == "request_started_monotonic_ms"
                 else re.fullmatch(r"sha256:[0-9a-f]{64}", value))
        if not valid:
            raise DriverError("native_driver_broker_binding_invalid:" + field)
        binding[field] = value
    return binding


def checked_path(path):
    try:
        parts = path.relative_to(ROOT).parts
    except ValueError:
        raise DriverError("native_driver_path_outside_workspace")
    current = ROOT
    for part in parts:
        current = current / part
        if current.is_symlink():
            raise DriverError("native_driver_symlink_rejected")
    return path


def regular_bytes(path):
    checked_path(path)
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode):
        raise DriverError("native_driver_regular_input_required")
    data = path.read_bytes()
    after = path.lstat()
    if (before.st_dev, before.st_ino, before.st_size, before.st_mtime_ns) != (
            after.st_dev, after.st_ino, after.st_size, after.st_mtime_ns):
        raise DriverError("native_driver_input_changed_during_read")
    return data


def sha(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def support_snapshot(support):
    paths = [support / name for name in ("prepare-fixed.py", "prepare-subprojects.py",
                                         "apply-corrections.py", "build-fixed.py")]
    for name in ["provenance.json"] + [entry[2] for entry in CORRECTIONS]:
        path = support / name
        paths.append(path)
        manifest = json.loads(regular_bytes(path))
        if not isinstance(manifest, dict) or not isinstance(manifest.get("patches"), list):
            raise DriverError("native_driver_patch_manifest_invalid")
        for patch in manifest["patches"]:
            relative = PurePosixPath(patch["path"])
            if relative.is_absolute() or ".." in relative.parts or not relative.parts:
                raise DriverError("native_driver_patch_path_invalid")
            patch_path = support / "patches" / relative
            if sha(regular_bytes(patch_path)) != "sha256:" + patch["sha256"]:
                raise DriverError("native_driver_patch_digest_mismatch")
            paths.append(patch_path)
    paths.append(ROOT / "xtask/support/toolchains/qemu-virgl-metal-readback-v5/patches/qemu-cocoa-scanout-readback.patch")
    return {str(path.relative_to(ROOT)): sha(regular_bytes(path)) for path in paths}


def unchanged(snapshot):
    for relative, expected in snapshot.items():
        if sha(regular_bytes(ROOT / relative)) != expected:
            raise DriverError("native_driver_support_inputs_changed:" + relative)


def write_receipt(path, value):
    checked_path(path)
    data = (json.dumps(value, sort_keys=True, indent=2) + "\n").encode()
    with path.open("xb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())
    return {"path": str(path), "sha256": sha(data)}


def validate_provider(support):
    specification = importlib.util.spec_from_file_location("native_fixed_batch_validation", support / "build-fixed.py")
    module = importlib.util.module_from_spec(specification)
    previous = sys.dont_write_bytecode
    try:
        sys.dont_write_bytecode = True
        specification.loader.exec_module(module)
        module.validate()  # Existing final source/dependency validation; no build.
    finally:
        sys.dont_write_bytecode = previous


def execute(environment):
    execute_started = time.monotonic_ns()
    binding = broker_binding(environment)
    if Path.cwd().resolve() != ROOT:
        raise DriverError("native_driver_workspace_cwd_mismatch")
    support = checked_path(ROOT / "xtask/support/toolchains" / NAME)
    output = checked_path(ROOT / "out/toolchains" / NAME)
    if output.exists():
        raise DriverError("native_driver_provider_not_fresh")
    snapshot = support_snapshot(support)
    parent = checked_path(ROOT / "out/run")
    parent.mkdir(parents=True, exist_ok=True)
    evidence = checked_path(parent / ("native-provider-fixed-driver-v1-" + binding["action_id"][7:] + "-"
                                     + binding["request_started_monotonic_ms"]))
    evidence.mkdir(mode=0o700)  # Exclusive namespace, never resume a prior attempt.
    common = {"broker": binding, "provider": NAME,
              "role": "diagnostic_fallback", "evidence_root": str(evidence),
              "effect_class": "fixed_native_provider_materialization",
              "authorization_mode": "user_authorized_fixed_local_diagnostic",
              "scope": {"write_root": str(output)}, "rollback_posture": "retain_partial_no_cleanup",
              **FALSE_FLAGS}
    steps = [("prepare", "prepare-fixed.py", (), "prepare-receipt.json"),
             ("subprojects", "prepare-subprojects.py", (), "subprojects-receipt.json")]
    steps += [(label, "apply-corrections.py", args, None) for label, args, _ in CORRECTIONS]
    steps.append(("validate", "build-fixed.py", (), None))
    child_environment = dict(environment, PYTHONDONTWRITEBYTECODE="1")
    rows, exit_code, reason = [], 0, "not_applicable"
    for ordinal, (label, helper, arguments, helper_receipt) in enumerate(steps, 1):
        started = time.monotonic_ns()
        stage = {"schema": "kagiroi.native_provider_fixed_stage.v1", **common,
                 "ordinal": ordinal, "stage": label, "helper": str(support / helper),
                 "arguments": list(arguments), "status": "failed", "exit_code": None,
                 "helper_receipts": []}
        try:
            unchanged(snapshot)
            if label == "validate":
                validate_provider(support)
                stage["exit_code"] = 0
            else:
                completed = subprocess.run([sys.executable, str(support / helper), *arguments],
                                           cwd=ROOT, env=child_environment, stdout=subprocess.PIPE,
                                           check=False, timeout=300)
                stage["exit_code"] = completed.returncode
                stage["helper_output_sha256"] = sha(completed.stdout)
                if completed.returncode:
                    raise DriverError("native_driver_helper_failed:" + label)
                stage["helper_output"] = json.loads(completed.stdout)
                if not isinstance(stage["helper_output"], dict):
                    raise DriverError("native_driver_helper_output_invalid")
                if helper_receipt:
                    path = output / helper_receipt
                    data = regular_bytes(path)
                    if not isinstance(json.loads(data), dict):
                        raise DriverError("native_driver_helper_receipt_invalid")
                    stage["helper_receipts"].append({"path": str(path), "sha256": sha(data)})
            unchanged(snapshot)
            stage["status"] = "complete"
        except (DriverError, OSError, ValueError, KeyError, TypeError, SystemExit, subprocess.TimeoutExpired) as error:
            reason = str(error)
            exit_code = stage["exit_code"] or 1
            if exit_code < 0:
                exit_code = 128 - exit_code
            stage["failure_reason"] = reason
            if stage["exit_code"] is None:
                stage["exit_code"] = 1
        stage["elapsed_ns"] = time.monotonic_ns() - started
        receipt = write_receipt(evidence / ("stage-%02d-%s.json" % (ordinal, label)), stage)
        rows.append({"ordinal": ordinal, "stage": label, "status": stage["status"],
                     "elapsed_ns": stage["elapsed_ns"], **receipt})
        if stage["status"] != "complete":
            break
    terminal = {"schema": "kagiroi.native_provider_fixed_driver.v1", **common,
                "status": "complete" if exit_code == 0 else "failed", "exit_code": exit_code,
                "blocking_reason": reason, "clock": "time.monotonic_ns",
                "stage_elapsed_ns": sum(row["elapsed_ns"] for row in rows),
                "elapsed_ns": time.monotonic_ns() - execute_started,
                "elapsed_scope": "driver_entry_to_terminal_encoding_excludes_terminal_persistence_and_outer_broker",
                "support_input_sha256": snapshot, "stages": rows}
    terminal_receipt = write_receipt(evidence / "terminal.json", terminal)
    print(json.dumps({"status": terminal["status"], "exit_code": exit_code,
                      "terminal_receipt": terminal_receipt, **FALSE_FLAGS}), flush=True)
    return exit_code


def main():
    argparse.ArgumentParser(description=__doc__).parse_args()
    try:
        return execute(dict(os.environ))
    except (DriverError, OSError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({"status": "blocked", "blocking_reason": str(error), **FALSE_FLAGS}), file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
