"""Discover missing offline inputs, one independent Kagiroi boot at a time.

No host parser guesses what the command meant. Only a replayed choice by
the preceding guest can enable another package member. No reference
answer, output filter, command rule or installation script is shipped.
"""
from copy import copy
from pathlib import Path
import shutil

from evolution import comparison, debian, demand, demand_proof, experiment, external, formal, shelf, single
from evolution.image import DIAGNOSTIC, check, equal, file_sha, read_json, write_json
from probe import digest, encode


def save(directory, result, verify):
    if not verify:
        write_json(directory / "report.json", result)
    equal(read_json(directory / "report.json"), result, "changed trial report")
    return experiment.identity(result)


def arguments(source, active, bindings, action):
    opts = copy(source)
    opts.action = action
    opts.fallback = True
    opts.discovery = None
    opts.tool_package = [bindings[n] for n in sorted(active["tools"])]
    opts.data_path = sorted(active["data"])
    return opts


def inventory(opts, boot, active, commands):
    program, tools, sources, origins, screen = external.inputs(opts, boot)
    check(screen["status"] == "candidate", "unsupported executable prerequisites")
    check(set(t["command"] for t in tools) == set(active["tools"]), "changed selected names")
    for tool in tools:
        name = tool["command"]
        entry = screen["tools"][name]["package"]
        package = entry["entry"]["package"]
        equal({"sha256": tool["sha256"], "package": entry["packages"][package]},
              commands[name], "changed tool binding")
    files, data, table = {}, {}, None
    if opts.deb or origins:
        allowed = {x["sha256"] for x in (program, *tools, *sources.values())}
        table, data = debian.collect(*debian.local_index(), opts.deb, opts.package_depot, allowed,
                                     origins=origins, permit_empty=True)
        files = table["files"]
    offered = {"tools": {n: v for n, v in commands.items() if n != program["command"]}, "data": files}
    demand.catalog(offered, active)
    return offered, screen, table, data


def extend_dependencies(previous, screen):
    """Include bindings from the boot archive, not just the extra providers."""
    current = screen["dependencies"]
    for name, prior in previous.items():
        equal(current.get(name), prior, "changed loader binding for " + name)
    return current


def consistent(report, initial, active):
    """Every execution uses the same main ELF, arguments, stdin and boot.

    Input equality also binds the main ELF's resolved imports. Helpers can
    extend that graph but never change previously available providers.
    """
    extend_dependencies(initial["dependencies"], report["prerequisites"])
    equal(report["executable"], initial["program"], "changed application")
    equal(report["learned"], initial["learned"], "changed base policy")
    equal(report["prerequisites"]["layout"], initial["layout"], "changed loader plan")
    equal((report["package_data"] or {}).get("files", {}), active["data"], "wrong data installed")
    for name, info in active["tools"].items():
        entry = report["prerequisites"]["tools"][name]["package"]
        equal([entry["entry"]["sha256"], entry["packages"][entry["entry"]["package"]]],
              [info["sha256"], info["package"]], "changed tool identity")


def check_config(folder, initial, active, previous):
    cfg = read_json(folder / "payload/trial.json")
    equal(cfg["cases"], initial["cases"], "changed command, arguments or input")
    check(cfg.get("fallback") is True, "changed lookup order")
    equal(cfg.get("tools", {}), {k: v["sha256"] for k, v in active["tools"].items()}, "changed tools")
    for name, value in previous.items():
        equal(cfg["providers"].get(name), value, "changed shared library")
    return cfg["providers"]


def expected_output(path):
    if path is None:
        return None
    check(path.stat().st_size <= single.LIMIT, "oversized expected output")
    return file_sha(path)


def extended_control(work, trial, actual, full, data, cache, verify):
    """Compare also to Linux with *all* eligible data for these binaries.

    Two identical omissions could otherwise look like a working program.
    Reference results never feed the decision to add an input.
    """
    cfg = read_json(trial / "payload/trial.json")
    chosen = cfg.get("data", {}).get("files", {})
    all_files = {} if full is None else full["files"]
    if set(chosen) == set(all_files):
        equal(chosen, all_files, "conflicting package data")
        return None
    for name, record in chosen.items():
        equal(record, all_files.get(name), "active data outside reference set")
    cfg["data"] = full
    cfg["run"] = digest(encode(["full-eligible-data", cfg["run"]]))
    payload = work / "payload"
    if not verify:
        work.mkdir(mode=0o700)
        shutil.copytree(trial / "payload", payload)
        debian.stage(payload, {k: v for k, v in data.items() if k not in chosen})
        (payload / "trial.json").write_bytes(encode(cfg))
    manifest = comparison.manifest(trial / "payload")
    for name, info in all_files.items():
        dest = Path("share") / name
        manifest[dest.as_posix()] = info["sha256"]
        for parent in dest.parents:
            if parent != Path("."):
                manifest[parent.as_posix()] = None
    manifest["trial.json"] = digest(encode(cfg))
    equal(comparison.manifest(payload), manifest, "wrong complete reference")
    return comparison.control(work, cfg, actual, cache, verify)


def answered(res):
    return type(res.get("exit")) is int and 0 <= res["exit"] <= 255 and all(
        not res[k]["truncated"] for k in ("stdout", "stderr"))


def verdict(pairs, extended, controls, expected, final):
    """Timings, byte equality, supplied oracle and measured gains are distinct."""
    result = pairs["pairs"][0]["kagiroi"]["result"]
    matched = pairs["matched"] and all(r["matched"] for r in extended)
    strict = matched and pairs["strict"] and all(r["same_second"] for r in extended)
    clean = comparison.successful(result) and result["stderr"]["length"] == 0
    correct = None if expected is None else result.get("stdout", {}).get("sha256") == expected
    confirmed = clean and matched and correct is not False and encode(result) == encode(final)
    changed = (len(controls) == 2 and all(answered(r) for r in controls)
               and encode(controls[0]) == encode(controls[1]) != encode(result))
    failed = changed and all(r["exit"] != 0 or (
        expected is not None and r["stdout"]["sha256"] != expected) for r in controls)
    return {"matched": matched, "strict": strict, "clean": clean, "expected_stdout": correct,
            "confirmed": confirmed, "changed": changed, "prior_failed": failed,
            "recovered": confirmed and strict and failed}


def run(args, work, boot, frozen):
    check(not args.tool and not args.tool_package and not args.data_path and not args.include_data,
          "adapt discovers its own supply, use a dedicated --supply-dir")
    check(not (args.package and args.deb), "use the main package and its dependencies")
    verify = args.verify_only
    commands, bindings = shelf.index(args.supply_dir)
    empty = {"tools": {}, "data": {}}
    first = arguments(args, empty, bindings, "execute")
    base, _, _, _, _, screen = external.config(first, boot, frozen, "0" * 64)
    check(screen["status"] == "candidate", "unresolved initial requirements")
    expected = expected_output(args.expect_stdout)
    initial = {"program": screen["program"], "layout": screen["layout"], "cases": base["cases"],
               "learned": base["learned"], "catalog": digest(encode(commands)),
               "providers": base["providers"], "dependencies": screen["dependencies"]}
    # Bind the independent oracle before any execution. Neither the input
    # to the selection chain nor the parent receipt contains that oracle.
    evaluation = {"expect_stdout": expected}
    if not verify:
        formal.preflight()
        work.mkdir(mode=0o700, parents=True)
        write_json(work / "initial.json", initial)
        write_json(work / "evaluation.json", evaluation)
    equal(read_json(work / "evaluation.json"), evaluation, "changed evaluation")
    equal(read_json(work / "initial.json"), initial, "changed start of discovery")
    previous = base["providers"]
    dependencies = initial["dependencies"]
    parent = experiment.identity(initial)
    chain = []
    active = empty
    seen = set()
    fixed = False
    for index in range(demand.MAX_ROUNDS):
        folder = work / f"round-{index}"
        opts = arguments(args, active, bindings, "execute")
        available, prerequisites, full, data = inventory(opts, boot, active, commands)
        dependencies = extend_dependencies(dependencies, prerequisites)
        opts.discovery = {"parent": parent, "round": index, "available": available, "active": active}
        actual = external.run(opts, folder, boot, frozen)
        equal(actual["prerequisites"], prerequisites, "changed program or packages")
        consistent(actual, initial, active)
        previous = check_config(folder, initial, active, previous)
        check(actual["trial"] not in seen, "reused discovery execution")
        seen.add(actual["trial"])
        answer = actual["discovery"]
        proof = demand_proof.certify(folder, frozen["generation"], opts.discovery, answer, verify)
        parent = save(folder, {"execution": actual, "proof": proof}, verify)
        chain.append({"round": index, "receipt": parent, "result": actual["result"],
                      "offers": {k: len(v) for k, v in available.items()},
                      "proposal": answer, "proof": proof,
                      "dependencies": experiment.identity(dependencies)})
        if not answered(actual["result"]):
            break
        if answer["selected"] == active:
            fixed = True
            break
        if index + 1 < demand.MAX_ROUNDS:
            active = answer["selected"]

    report = {**DIAGNOSTIC, "schema": "kagiroi.abi_adapt.v1", "scope": "one offline invocation",
              "boot_image": boot, "initial": experiment.identity(initial), "program": initial["program"],
              "evaluation": experiment.identity(evaluation), "evidence": "selected tools and all eligible data",
              "learned": base["learned"], "rounds": chain, "fixed": fixed, "selected": active,
              "confirmed": False, "recovered": False, "strict": False, "matched": False}
    if not fixed:
        report["stop"] = "budget" if answered(actual["result"]) else "incomplete execution"
        return report

    # Only after the guest reaches a fixed point: fresh counterfactuals
    # and independent controls with the demand recorder completely off.
    controls = []
    previous_runs = []
    if active != empty:
        for i in range(2):
            directory = work / f"without-{i}"
            before = external.run(first, directory, boot, frozen)
            consistent(before, initial, empty)
            equal(check_config(directory, initial, empty, base["providers"]), base["providers"],
                  "different unassisted launch")
            check(before["trial"] not in seen, "reused unassisted run")
            seen.add(before["trial"])
            previous_runs.append(save(directory, before, verify))
            controls.append(before["result"])

    stable = arguments(args, active, bindings, "compare")
    confirmation = work / "confirmation"
    pairs = comparison.run(stable, confirmation, boot, frozen)
    saved = save(confirmation, pairs, verify)
    extra = []
    for i, pair in enumerate(pairs["pairs"]):
        obs = pair["kagiroi"]
        directory = confirmation / f"run-{i}"
        consistent(obs, initial, active)
        equal(obs["prerequisites"], prerequisites, "changed inputs at confirmation")
        equal(check_config(directory, initial, active, previous), previous, "changed provider set")
        check(obs["trial"] not in seen, "reused verification execution")
        seen.add(obs["trial"])
        more = extended_control(work / f"full-{i}", directory, obs, full, data, args.cache, verify)
        if more is not None:
            extra.append(more)

    summary = verdict(pairs, extra, controls, expected, actual["result"])
    return {**report, **summary, "stop": "fixed point", "controls": controls, "without": previous_runs,
            "comparison": saved, "extended": extra, "result": pairs["pairs"][0]["kagiroi"]["result"]}
