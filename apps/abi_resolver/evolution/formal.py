"""Rebuild guest certificates via the checkout's pinned, brokered Lean diagnostics."""

import os
import re
import runpy
import secrets
import subprocess
from pathlib import Path

from bundle import ROOT
from probe import digest
from evolution import admission
from evolution.image import check, equal, file_sha, read_json, write_json

INVENTORY = ROOT / "out/cache/formal-tools-v1/lean-4.31.0-files-and-directories.json"
PIN = "00b071a8821e341eccb829f8e7c02078d8489ce2c101d8d386b2bb477b0535ae"
LEAN = "1b370cfcbf44e80d1b004ab1b1ab9a4c73951f9f7c242140bcff9bc577576554"
CHECKER = "1e0b5eaed660a8f2c61d9bd0f03c57e2aeb6d287f36e0c3e384ea9345db3483e"
LOCAL = "authority-free-local-diagnostic"


def preflight():
    """Fail before a guest run that requires host Lean. Never cache this as a proof."""
    driver = runpy.run_path(str(ROOT / "scripts/kagiroi_lean_diagnostic.py"))
    try:
        # Use the brokered diagnostic's exact inventory rules. It still
        # revalidates the tools before and after each actual invocation.
        driver["toolchain_snapshot"](ROOT, INVENTORY, PIN)
    except (driver["Rejected"], OSError) as exc:
        raise ValueError(f"host Lean inventory unavailable ({exc}), check {INVENTORY}") from exc


def invoke(directory, mode, path):
    argv = ["out/broker/bin/kagiroi-broker", "--scope", f"abi-{mode}-{directory.name}",
            "--execution-class", LOCAL, "--timeout-secs", "240", "--",
            "python3", "-I", "-S", "-B", "scripts/kagiroi_lean_diagnostic.py",
            "--execution-class", LOCAL, "--inventory", str(INVENTORY),
            "--inventory-sha256", PIN, "--attempt-dir", str(directory / mode),
            "--mode", mode, "--input", str(path), "--input-sha256", file_sha(path)]
    if mode == "replay":
        producer = path.parent / "diagnostic.json"
        argv.extend(["--producer-receipt", str(producer), "--producer-receipt-sha256", file_sha(producer)])
    with (directory / (mode + ".log")).open("xb") as log:
        done = subprocess.run(argv, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    check(done.returncode == 0, f"Lean {mode} failed, see {directory}/{mode}.log")


def receipt(folder, generation, mode, source_hash, producer=None):
    raw = read_json(folder / "diagnostic.json")
    check(raw["schema"] == "LeanLocalDiagnosticV1" and raw["mode"] == mode
          and raw["diagnostic_success"] is True and raw["termination_reason"] == "exited"
          and type(raw["exit_code"]) is int and raw["exit_code"] == 0 and raw["invalidation"] is None,
          "failed Lean diagnostic")
    check(raw["execution_class"] == LOCAL and all(raw[key] is False for key in (
        "machine_checked_proof", "acceptance_eligible", "direct_merge", "release_proof",
        "production_source_model_correspondence")), "wrong Lean proof boundary")
    check(raw["broker"]["KAGIROI_BUILD_BROKER_SOURCE_GENERATION"].removeprefix("sha256:") == generation,
          "another source generation produced the proof")
    check(raw["toolchain_version"] == "4.31.0" and raw["lean_sha256"] == LEAN
          and raw["inventory_sha256"] == PIN and raw["input_sha256"] == source_hash
          and raw["producer_receipt_sha256"] == producer, "another proof input")
    if mode == "replay":
        check(raw["checker_sha256"] == CHECKER and raw["replay_snapshot_sha256"] == source_hash,
              "unbound fresh-kernel replay")
    for name in (("stdout", "stderr", "result.olean") if mode == "check" else ("stdout", "stderr")):
        path = folder / name
        equal(raw["outputs"][name], {"bytes": path.stat().st_size, "sha256": file_sha(path)},
              "changed Lean output")
    return file_sha(folder / "diagnostic.json")


def attest(directory, generation, source, guest, *, projection=False):
    clean = admission.PROJECTION_CLEAN if projection else admission.CLEAN
    check(admission.accepted(source, guest, projection=projection), "guest Lean failure")
    check(file_sha(directory / "Admission.lean") == digest(source), "different statement")
    checked = directory / "check"
    sha = receipt(checked, generation, "check", digest(source))
    check((checked / "stdout").read_bytes() == clean and not (checked / "stderr").read_bytes(),
          "unexpected proof dependencies")
    check(file_sha(checked / "result.olean") == guest["olean"], "host and guest Lean objects differ")
    replayed = receipt(directory / "replay", generation, "replay", guest["olean"], sha)
    check(not (directory / "replay/stderr").read_bytes(), "unexpected diagnostic on replay")
    return {"source": digest(source), "olean": guest["olean"], "check": sha, "replay": replayed}


def verify(work, generation, proofs, *, run=False, projection=False):
    rows = []
    for transcript, source, guest in proofs:
        check(re.fullmatch("[a-f0-9]{64}", transcript), "invalid transcript ID")
        parent = work / "proofs" / transcript
        selected = parent / "selected.json"
        if run and not selected.exists():
            check(parent.resolve().is_relative_to(ROOT / "out/review"), "expected a local review path")
            directory = parent / secrets.token_hex(10)
            directory.mkdir(mode=0o700, exist_ok=False, parents=True)
            path = directory / "Admission.lean"
            with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as f:
                f.write(source)
            invoke(directory, "check", path)
            check(file_sha(directory / "check/result.olean") == guest["olean"],
                  "different Lean objects")
            invoke(directory, "replay", directory / "check/result.olean")
            data = attest(directory, generation, source, guest, projection=projection)
            write_json(selected, {"directory": directory.name, "proof": data})
        choice = read_json(selected)
        check(re.fullmatch("[0-9a-f]{20}", choice["directory"]), "invalid check selection")
        data = attest(parent / choice["directory"], generation, source, guest, projection=projection)
        equal(choice["proof"], data, "changed proof receipt")
        rows.append({"transcript": transcript, **data})
    return rows
