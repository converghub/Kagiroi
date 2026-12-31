#!/usr/bin/python3.11 -I
"""One boot, two fresh sweeps. The comparison boot receives no expected rows."""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from journal import Journal
from probe import ROOT, digest, encode, read
from evolution import projection_cases as cases, wire


def experiment(cfg, emit):
    role = cfg["role"]
    if role == "certify":
        # This machine sees only the fixed candidate, never the held stimuli.
        from evolution import admission, projection_proof
        admission.check_tools(ROOT + "/proof")
        plan = cfg["proposal"]
        proof = projection_proof.statement(plan)
        receipt = admission.check(proof, projection=True)
        if not admission.accepted(proof, receipt, projection=True):
            emit({"rejected": receipt})
            return
        emit({"proof": receipt, "binding": plan["binding"], "finished": cfg["run"]})
        return
    rows = []
    for index in range(2):
        current = {"calibration": cases.measure(True)}
        if role != "propose":
            from evolution.projection_held import controls
            current.update(held=cases.measure(False), controls=controls())
        if role == "reference":
            for key in ("calibration", "held"):
                for row in current[key]:
                    emit({"sweep": index, key: row})
            emit({"sweep": index, "controls": current["controls"]})
        else:
            emit({"sweep": index, **current})
        rows.append(current)
    if encode(rows[0]) != encode(rows[1]):
        raise ValueError("non-repeatable observation")
    if role == "propose":
        from evolution import projection_proof
        plan = projection_proof.proposal(cfg["reference"], rows[0]["calibration"], cfg["parent"])
        emit({"proposal": plan})
    emit({"finished": cfg["run"], "measurements": digest(encode(rows))})


def main():
    if sys.argv[1:] == ["inspect"]:
        from evolution.projection_held import inherited
        return inherited()
    cfg = json.loads(read(ROOT + "/trial.json"))
    machine = os.uname()
    if (machine.sysname, machine.machine) != ("Linux", "aarch64"):
        raise ValueError("wrong architecture")
    if cfg["role"] == "reference":
        if machine.release != "6.1.0-50-cloud-arm64" or machine.nodename == "kagiroi":
            raise ValueError("wrong reference kernel")
        experiment(cfg, lambda row: print("KPR1", encode(row).decode("ascii"), flush=True))
        return 0
    if cfg["role"] not in ("propose", "measure", "certify") or machine.nodename != "kagiroi":
        raise ValueError("unexpected target")
    with open("/home/abi-report.bin", "xb", buffering=0) as report:
        log = Journal(report, cfg["run"])

        def emit(row):
            for item in wire.packets(row):
                log.add(item)

        try:
            experiment(cfg, emit)
        except Exception as error:
            emit({"error": type(error).__name__, "message": str(error)[:240]})
            raise
        finally:
            log.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
