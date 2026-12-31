"""Recompute control, proposal, proof and evaluation decisions from the disk."""

from probe import fingerprint
import journal
from evolution import experiment, fixtures, linux, observations, pack, session
from evolution.transcript import Replay
from evolution.image import DIAGNOSTIC, check, equal, read_home, read_json


def score(sweep, rows, primary):
    results = sweep["results"]
    check(len(results) in (len(rows), len(rows) + len(experiment.PRIMITIVES)), "measurement count")
    matches = [fingerprint(actual) == fixtures.oracle(case, sweep["pipe"] and not sweep["fixed_path"])
               for actual, case in zip(results, rows)]
    bad = [row["command"] for row, passed in zip(rows, matches) if not passed]
    values = {"label": sweep["label"], "step": sweep["family"], "matches": sum(matches[:primary]),
              "regression_set_matches": sum(matches[primary:]), "different": bad,
              "measurements": sweep["measurements"]}
    if len(results) > len(rows):
        reference = read_json(fixtures.HERE / "observed.json")
        failures = []
        for name, result in zip(experiment.PRIMITIVES, results[len(rows):]):
            _, observed = observations.inspect(result, name, sweep["trace"])
            if observed is None or result["sample"] != reference[name]:
                failures.append(name)
        values["probe_failures"] = failures
    return values, matches


def report(cfg, rows, io, plan):
    primary = fixtures.COHORTS.get(cfg["role"], len(rows))
    if cfg["role"] == "supplement":
        from evolution.semantics import valid
    stages = [score(entry, rows, primary)[0] for entry in io.sweeps]
    actual = {}
    results = []
    for label in ("system", "frozen", "pipe", "pipe-fixed"):
        sweep = io.by_label(label)
        _, actual[label] = score(sweep, rows, primary)
    for i, case in enumerate(rows):
        row = {key: case[key] for key in ("command", "source", "sha256", "task")}
        row["calibration"] = i >= primary
        for label in actual:
            result = io.by_label(label)["results"][i]
            outcome = {"match": actual[label][i], "result": result}
            if cfg["role"] == "supplement":
                outcome["functional"] = (
                    result.get("exit") == 0 and result["length"] <= observations.PREFIX
                    and result["stderr_length"] <= observations.ERR_PREFIX
                    and valid(case["command"], bytes.fromhex(result["prefix"]),
                              bytes.fromhex(result["stderr_prefix"])))
            row[label] = outcome
        results.append(row)
    unknown = {i for i, row in enumerate(results)
               if any(fingerprint(row[label]["result"]) is None for label in ("system", "frozen"))}
    changed = [i for i in experiment.gains(actual["system"], actual["frozen"]) if i not in unknown]
    # Also retain possible regressions, including a newly timed-out application.
    lost = experiment.gains(actual["frozen"], actual["system"])
    if cfg["role"] == "learn":
        verified = io.boundaries["confirmed-applications"]["indices"]
        changed = [i for i in changed if i in verified]
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_evolution.v2", "cohort": cfg["role"],
            "count": primary, "calibration": len(rows)-primary, "trial": io.trial,
            "policy": plan, "learned": cfg.get("learned"), "boot_image": cfg["boot_image"],
            "runtime": cfg["runtime"], "events": io.count, "stages": stages, "accepted": io.steps,
            "rejected": io.rejected, "boundaries": io.boundaries, "applications": results,
            "gained": [rows[i]["command"] for i in changed if i < primary],
            "regressed": [rows[i]["command"] for i in lost],
            "indeterminate": [rows[i]["command"] for i in sorted(unknown)],
            "scores": {k: sum(v[:primary]) for k, v in actual.items()},
            "extra_scores": {k: sum(v[primary:]) for k, v in actual.items()}}


def read(work, boot, frozen, *, native_cache=None):
    cfg, rows, indexes = pack.files(work, boot, frozen)
    end = session.verify(work, cfg)
    if frozen:
        check(frozen["machine"] == end["machine"] and frozen["generation"] == end["generation"],
              "evaluation on a different machine or source generation")
    home = read_home(work)
    events = journal.recover(home, cfg["run"])
    io = Replay(events, cfg, home)
    answer = experiment.run(io, cfg, indexes)
    io.finish(answer)
    result = report(cfg, rows, io, answer)
    result["linux"] = linux.crosscheck(work, cfg, rows, result["applications"], native_cache)
    result.update(machine=end["machine"], generation=end["generation"],
                  events_sha256=experiment.identity(events), run_witness=experiment.identity(end))
    return result, io.proofs


def seal(result, proof_receipts):
    """Learning must finish before an independent disk can be prepared."""
    check("published" in result["boundaries"] and "withheld" not in result["boundaries"]
          and result["gained"] and not result["indeterminate"], "policy was not published")
    check(result["cohort"] == "learn" and result["scores"]["frozen"] == 100
          and result["extra_scores"]["frozen"] == 5 and not result["regressed"],
          "training not complete")
    check(linux.complete(result["linux"], ("file",)), "Linux file control not confirmed")
    final = [step for step in result["stages"] if step["label"] == "frozen"]
    check(len(final) == 1 and final[0]["probe_failures"] == [], "missing ABI behavior")
    check(len(result["accepted"]) == len(proof_receipts) > 0, "missing independent checks")
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_freeze.v2", "trial": result["trial"],
            "report": experiment.identity(result), "proofs": proof_receipts,
            **{k: result[k] for k in ("boot_image", "generation", "machine", "runtime", "policy")}}
