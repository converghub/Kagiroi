"""Deterministic trial decisions over an append-only stream of measurements.

A runner executes explicit requests. A reader must replay the same requests
in order, including every failed candidate and every independent repetition.
Neither supplies a verdict to this module.
"""
import json
import os

from elf import dynamic, soname
from probe import digest, encode, fingerprint, read, valid_expectation
from resolve import Depot, MODES, missing
from evolution import admission, observations, policy

CONTRACTS = {
    "aliases": ("aliases", "lifecycle", "orphan_segment"),
    "counters": ("counters", "vectors", "handoff", "sem_interrupt",
                 "sem_timed_interrupt", "sem_killed", "sem_removed"),
    "priorities": ("priorities", "priority_edges"),
    "limits": ("limits", "limit_identity"),
    "clocks": ("clocks", "elapsed"),
    "notifications": ("notice", "delayed", "notice_fd", "notice_handler",
                      "notice_transitions"),
    "origins": ("sender", "sender_fd", "sender_after_exit", "directed", "directed_fd", "group_claim"),
    "interval": ("real_clock", "real_period", "real_pending", "real_handler", "real_lifetime",
                 "real_join", "real_ignored", "real_edges", "real_order", "real_resume", "real_across"),
    "streams": ("reopen_stream", "reopen_io", "reopen_relative", "reopen_exec"),
    "identity": ("same_ids", "same_id_pairs"),
    "descriptors": ("descriptors", "file_locks", "pairs", "shared_locks", "pipe_locks"),
}
PRIMITIVES = tuple(p for group in CONTRACTS.values() for p in group) + ("reuse",)
STEPS = ("direct", "closure", "cpu", *CONTRACTS)
EVALUATIONS = ("sixth", "fifth", "novel", "fresh", "unseen", "legacy-learn", "legacy-holdout", "reserve", "supplement")


def identity(obj):
    return digest(encode(obj))


MAX_TOOLS = 32


def tool_imports(folder, config, command):
    if "tools" not in config:
        return []
    tools = config["tools"]
    if (config.get("role") not in ("execute", "single-reference", "launch")
            or not isinstance(tools, dict) or not 0 < len(tools) <= MAX_TOOLS
            or command in tools):
        raise ValueError("invalid companion commands")
    directory = folder + "/tools"
    if sorted(os.listdir(directory)) != sorted(tools):
        raise ValueError("unexpected file in companion directory")
    imports = []
    for name, expected in sorted(tools.items()):
        raw = read(directory + "/" + soname(name))
        if digest(raw) != expected:
            raise ValueError("changed companion command")
        imports.extend(dynamic(raw)[1])
    return imports


def files(folder, config, catalog=None):
    """Re-read both workload bytes and provider metadata under this root."""
    depot = Depot(folder + "/pool", config["providers"])
    indexes = []
    required = set()
    seen = set()
    if "tools" in config and len(config["cases"]) != 1:
        raise ValueError("unexpected companion commands in cohort")
    for case in config["cases"]:
        command = soname(case["command"])
        raw = read(folder + "/bin/" + command)
        if command in seen or digest(raw) != case["sha256"]:
            raise ValueError("duplicate or changed executable")
        seen.add(command)
        observations.stdin(case)
        imports = [*dynamic(raw)[1], *tool_imports(folder, config, command)]
        index = {mode: list(depot.plan(imports, mode)) for mode in MODES}
        indexes.append(index)
        required.update(index["closure"])
        if catalog is not None:
            # An omission would otherwise look like an OS-provided import.
            for name in (*imports, *(dep for provider in index["closure"]
                                     for dep in depot.imports(provider))):
                if name in catalog and name not in depot.providers:
                    raise ValueError("omitted provider")
    if required != set(depot.providers):
        raise ValueError("unexpected provider")
    return depot, indexes


def result_table(rows, cases, reference):
    apps = [fingerprint(row["result"]) == case["expected"] for row, case in zip(rows, cases)]
    ok, samples = list(apps), {}
    for name, row in zip(PRIMITIVES, rows[len(cases):]):
        samples[name] = row["value"]
        ok.append(row["result"].get("sample") == reference[name] and row["value"] is not None)
    if len(ok) != len(cases) + len(PRIMITIVES) or len(ok) != len(rows):
        raise ValueError("incomplete trial")
    return {"rows": rows, "ok": ok, "samples": samples,
            "apps": apps, "measurements": identity(rows)}


def evidence(parent, table, indexes, primary):
    """Only primary cases and ABI probes can propose a change.

    The separate regressions can veto a change. They never supply missing
    operations, library errors, CPU hints or a reason to prefer an offer.
    """
    count = len(table["apps"])
    if type(primary) is not int or not 0 < primary <= count:
        raise ValueError("bad primary group")
    calls = {call for i, row in enumerate(table["rows"])
             if (i < primary or i >= count) and not table["ok"][i] for call in row["calls"]}
    relevant = {k: [] for k in (*MODES, "cpu")}
    for i, passed in enumerate(table["apps"][:primary]):
        if passed:
            continue
        outcome = table["rows"][i]["result"]
        requested = missing(outcome)
        index = indexes[i]
        for mode in MODES:
            if requested and requested in set(index[mode]) - set(index[parent["mode"]]):
                relevant[mode].append(i)
        if "/proc/stat" in outcome.get("diagnostic", ""):
            relevant["cpu"].append(i)
    misses = {"imports": [k for k in MODES if relevant[k]], "cpu": bool(relevant["cpu"]),
              "calls": sorted(calls)}
    return misses, relevant


def improved(family, proposal, before, after, relevant):
    """Require the changed contract's passes even for a prerequisite step."""
    bytecode = policy.decode(proposal)
    if bytecode[0] & 1 and bytecode[1] and not after["ok"][len(after["apps"]) + PRIMITIVES.index("reuse")]:
        return False
    if not admission.extends(before["ok"], after["ok"]) or before["ok"] == after["ok"]:
        return False
    if family in CONTRACTS:
        positions = [len(before["apps"]) + PRIMITIVES.index(k) for k in CONTRACTS[family]]
        return all(after["ok"][i] for i in positions) and any(not before["ok"][i] for i in positions)
    return any(after["apps"][i] for i in relevant[family])


def gains(first, second):
    return [i for i, (old, new) in enumerate(zip(first, second)) if not old and new]


def measure(io, i, cases, indexes, plan, mode, pipe, trace, fixed_path=False):
    test = None if i < len(cases) else PRIMITIVES[i - len(cases)]
    case = None if test else cases[i]
    names = [] if test else indexes[i][mode]
    request = {"index": i, "key": test or case["command"], "providers": identity(names)}
    result = io.measure(request, case, names, plan, pipe, trace, test, fixed_path)
    calls, value = observations.inspect(result, test, trace)
    return {"result": result, "calls": calls, "value": value}


def check_parent(io, indices, cases, indexes, parent, base):
    """Run the previous policy again on each newly passing executable.

    An ABI-only gain may unblock a later change. Count no application
    gains until both old-policy runs failed and both new ones passed.
    """
    io.expect({"event": "control-repeat", "plan": parent, "indices": indices})
    rows = [measure(io, i, cases, indexes, parent, parent["mode"], False, True)
            for i in indices]
    io.expect({"event": "end-control", "measurements": identity(rows)})
    # A timeout or a launch exception does not reproduce a failed
    # computation. Require a real exit and identical output on both runs.
    for i, row in zip(indices, rows, strict=True):
        previous = fingerprint(base["rows"][i]["result"])
        repeated = fingerprint(row["result"])
        if repeated == cases[i]["expected"]:
            return rows, "parent-also-passes"
        if not previous or repeated != previous:
            return rows, "parent-failure-not-reproduced"
    return rows, None


def factor_controls(plan):
    """Hold imports constant while adding the runtime, CPU hints and learned operations."""
    policy.decode(plan)
    empty = dict(policy.initial(), mode=plan["mode"])
    return (("system", None, None), ("dependencies", None, plan["mode"]),
            ("empty", empty, None), ("cpu", dict(empty, cpu_hint=plan["cpu_hint"]), None),
            ("frozen", plan, None))


def sweep(io, cases, indexes, plan, label, *, reference=None, pipe=False, trace=False,
          fixed_path=False, provider_mode=None):
    """No reuse across processes. Each row is one independent execution."""
    if plan is not None:
        policy.decode(plan)
    mode = plan["mode"] if plan else "system"
    stream = {"event": "sweep", "label": label, "plan": plan, "pipe": pipe, "trace": trace,
              "fixed_path": fixed_path}
    if provider_mode is not None:
        if (provider_mode not in MODES or plan is not None or reference is not None
                or pipe or trace or fixed_path or label not in ("dependencies-forward", "dependencies-reverse")):
            raise ValueError("invalid dependencies-only control")
        mode = stream["provider_mode"] = provider_mode
    io.expect(stream)
    rows = [measure(io, i, cases, indexes, plan, mode, pipe, trace, fixed_path)
            for i in range(len(cases) + (len(PRIMITIVES) if reference else 0))]
    io.expect({"event": "end-sweep", "measurements": identity(rows)})
    if reference is None:
        return rows
    return result_table(rows, cases, reference)


def publication_errors(control, final, confirmed, primary):
    if type(primary) is not int or not 0 < primary <= len(control["apps"]):
        raise ValueError("bad primary group")
    reasons = []
    if any(fingerprint(row["result"]) is None for row in control["rows"][:len(control["apps"])]):
        reasons.append("unmeasured-control")
    if not all(final["ok"]):
        reasons.append("incomplete")
    if gains(control["apps"], final["apps"]) != sorted(confirmed):
        reasons.append("unconfirmed-gain")
    if not any(0 <= i < primary for i in confirmed):
        reasons.append("no-primary-improvement")
    return reasons


def train(io, config, indexes):
    cases, reference = config["cases"], config["reference"]
    if (set(reference) != set(PRIMITIVES) or not cases
            or any(not valid_expectation(c.get("expected")) for c in cases)):
        raise ValueError("invalid calibration")
    values = {k: json.loads(raw) for k, raw in reference.items()}
    parent = policy.initial()

    def trial(plan, label):
        return sweep(io, cases, indexes, plan, label, trace=True, reference=reference)

    # Keep a truly unmodified control separate from the observer.
    control = sweep(io, cases, indexes, None, "system", reference=reference)
    base = trial(parent, "start")
    if not admission.extends(control["ok"], base["ok"]):
        raise RuntimeError("observer regression")
    accepted, confirmed = [], []
    tried = set()
    # Each accepted step permanently enables a new family. A rejected
    # proposal can be reconsidered only after its parent really changed.
    for attempt in range((len(STEPS) + 1) ** 2):
        misses, relevant = evidence(parent, base, indexes, config["primary"])
        offers = policy.candidates(parent, misses, base["samples"], values)
        choice = next(((name, p) for name, p in offers if identity(p) not in tried), None)
        if not choice:
            break
        family, proposal = choice
        tried.add(identity(proposal))
        io.expect({"event": "offer", "attempt": attempt, "parent": identity(parent),
                   "family": family, "misses": misses, "plan": proposal})
        candidate = trial(proposal, "candidate")
        if not improved(family, proposal, base, candidate, relevant):
            io.expect({"event": "reject", "reason": "no-causal-gain-or-regression"})
            continue
        replay = trial(proposal, "replay")
        if not admission.extends(candidate["ok"], replay["ok"]):
            io.expect({"event": "reject", "reason": "replay-regression"})
            continue
        gained = gains(base["apps"], candidate["apps"])
        if gained != gains(base["apps"], replay["apps"]):
            io.expect({"event": "reject", "reason": "unstable-gain"})
            continue
        repeats, reason = check_parent(io, gained, cases, indexes, parent, base)
        if reason:
            io.expect({"event": "reject", "reason": reason})
            continue
        transcript = identity([identity(config), parent, proposal, family, attempt, repeats,
                               base["measurements"], candidate["measurements"], replay["measurements"]])
        source = admission.render(parent, proposal, base["ok"], candidate["ok"],
                                  replay["ok"], transcript)
        proof = io.prove(source, transcript)
        if not admission.accepted(source, proof):
            io.expect({"event": "reject", "reason": "proof"})
            continue
        if family in accepted:
            raise ValueError("cyclic inference")
        accepted.append(family)
        confirmed.extend(gained)
        probes = [PRIMITIVES[i - len(cases)] for i in gains(base["ok"], candidate["ok"])
                  if i >= len(cases)]
        io.expect({"event": "accept", "family": family, "plan": proposal,
                   "kind": "application" if gained else "abi-only",
                   "gains": gained, "probes": probes, "source": digest(source), "artifact": proof["olean"]})
        parent, base = proposal, replay
        tried.clear()
    else:
        raise ValueError("search exhausted")
    io.expect({"event": "fixed-point", "accepted": accepted, "plan": parent})
    # A final measurement removes observer overhead. A write is forbidden
    # until it has retained every pass witnessed during search.
    final = sweep(io, cases, indexes, parent, "frozen", reference=reference)
    reasons = publication_errors(control, final, confirmed, config["primary"])
    io.expect({"event": "confirmed-applications", "indices": sorted(confirmed)})
    sweep(io, cases, indexes, parent, "pipe", pipe=True)
    sweep(io, cases, indexes, parent, "pipe-fixed", pipe=True, fixed_path=True)
    if reasons:
        io.expect({"event": "withheld", "reasons": reasons})
    else:
        io.publish(parent)
    return parent


def cold_trial(config):
    # Separately framed journal for a second boot of the learned disk.
    previous = identity(config)
    return {"role": "restore", "run": identity(["cold-boot", previous]),
            "boot_image": config["boot_image"], "prior": previous}


def restored(io, cfg, indexes, plan):
    policy.decode(plan)
    io.expect({"event": "restored", "prior": identity(cfg), "plan": plan})
    return sweep(io, cfg["cases"], indexes, plan, "restored", reference=cfg["reference"])


def run(io, config, indexes):
    cases = config["cases"]
    if config["role"] == "learn":
        return train(io, config, indexes)
    if config["role"] not in (*EVALUATIONS, "factors"):
        raise ValueError("invalid role")
    fields = {"args", "command", "sha256", "stdin", "stdin_b64"}
    if "reference" in config or any(set(row) - fields for row in cases):
        raise ValueError("answers in evaluation package")
    plan = config["policy"]
    if config["role"] == "factors":
        controls = factor_controls(plan)
        for suffix, ordered in (("forward", controls), ("reverse", reversed(controls))):
            for key, current, mode in ordered:
                sweep(io, cases, indexes, current, key + "-" + suffix, provider_mode=mode)
        io.expect({"event": "unchanged", "plan": plan})
        return plan
    # Run the sealed plan first on a new guest. Do not learn from its results.
    sweep(io, cases, indexes, plan, "frozen")
    sweep(io, cases, indexes, None, "system")
    sweep(io, cases, indexes, plan, "pipe", pipe=True)
    sweep(io, cases, indexes, plan, "pipe-fixed", pipe=True, fixed_path=True)
    io.expect({"event": "unchanged", "plan": plan})
    return plan
