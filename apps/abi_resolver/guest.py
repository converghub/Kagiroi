#!/usr/bin/python3.11 -I
"""Train, replay, or launch in Kagiroi from an immutable offline package."""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from elf import dynamic, soname
from journal import Journal
from probe import ROOT, digest, encode, environment, fingerprint, measure, read
from resolve import Depot, MODES, choose, missing

STORE = "/home/abi-policy.json"


def matches(cases, results):
    return {c["command"] for c in cases
            if fingerprint(results[c["command"]][1]) == c["expected"]}


def train(cases, imports, depot, baseline, report):
    """Try bounded extensions only when a real missing import justifies them."""
    scores = {"system": matches(cases, baseline)}
    evidence = set()
    runs = {"system": baseline}
    previous = baseline
    for mode in MODES[1:]:
        results = {}
        observed = set()
        for case in cases:
            key = case["command"]
            names = depot.plan(imports[key], mode)
            prev_names, prev = previous[key]
            if names == prev_names:
                result = prev
            else:
                result = measure(case, depot.paths(names))
                report.add({"phase": mode, "key": key, "names": names, "result": result})
                fail = missing(prev)
                if (fail in set(names) - set(prev_names)
                        and fingerprint(result) == case["expected"]):
                    observed.add(fail)
            results[key] = (names, result)
        if observed:
            evidence.add(mode)
        scores[mode] = matches(cases, results)
        report.add({"candidate": mode, "passes": len(scores[mode]), "resolved": sorted(observed)})
        runs[mode] = previous = results
    mode = choose(evidence, scores)
    return mode, runs[mode]


def run(config, report, depot):
    role = config["role"]
    cases = config["cases"]
    inputs = {}
    for case in cases:
        key = soname(case["command"])
        data = read(ROOT + "/bin/" + key)
        if key in inputs or digest(data) != case["sha256"]:
            raise ValueError("duplicate or changed executable")
        inputs[key] = dynamic(data)[1]

    def sweep(phase, mode, cpu_hint=False, pipe=False):
        results = {}
        for case in cases:
            key = case["command"]
            names = depot.plan(inputs[key], mode)
            result = measure(case, depot.paths(names), cpu_hint, pipe=pipe)
            report.add({"phase": phase, "key": key, "names": names, "result": result})
            results[key] = (names, result)
        return results

    before = sweep("before", "system")
    if role == "learn":
        mode, best = train(cases, inputs, depot, before, report)
        cpu_hint = False
        if any("/proc/stat" in result.get("diagnostic", "") for _, result in best.values()):
            trial = sweep("cpu", mode, True)
            if matches(cases, trial) > matches(cases, best):
                cpu_hint, best = True, trial
        policy = {"schema": 1, "mode": mode, "cpu_hint": cpu_hint}
    elif role == "holdout":
        policy = config["policy"]
        mode, cpu_hint = policy["mode"], policy["cpu_hint"]
    else:
        raise ValueError("unknown trial role")

    after = sweep("after", mode, cpu_hint)
    sweep("pipe", mode, cpu_hint, pipe=True)
    if role == "learn":
        if not matches(cases, after) >= matches(cases, best):
            raise RuntimeError("regression during independent replay")
        with open(STORE, "wb") as f:
            f.write(encode(policy))
        if read(STORE) != encode(policy):
            raise RuntimeError("policy write failed")
    report.add({"policy": policy})


def launch(path, argv, policy, depot):
    """Apply the policy once, before any effects. Never retry user commands."""
    if (set(policy) != {"schema", "mode", "cpu_hint"} or policy["schema"] != 1
            or type(policy["cpu_hint"]) is not bool):
        raise ValueError("invalid policy")
    names = depot.plan(dynamic(read(path))[1], policy["mode"])
    env = environment(depot.paths(names), policy["cpu_hint"])
    os.execve(path, argv, env)


def main():
    config = json.loads(read(ROOT + "/trial.json"))
    depot = Depot(ROOT + "/pool", config["providers"])
    if len(sys.argv) >= 3 and sys.argv[1] == "launch":
        policy = config["policy"] if "policy" in config else json.loads(read(STORE))
        launch(sys.argv[2], sys.argv[2:], policy, depot)
        raise RuntimeError("exec returned")
    if len(sys.argv) != 1:
        raise ValueError("expected launch PATH [ARG...] or no arguments")
    with open("/home/abi-report.bin", "xb", buffering=0) as f:
        report = Journal(f, config["run"])
        report.add({"uname": list(os.uname()), "trial": digest(encode(config))})
        run(config, report, depot)
        report.close()
    print("ABI trial finished", config["run"])


if __name__ == "__main__":
    main()
