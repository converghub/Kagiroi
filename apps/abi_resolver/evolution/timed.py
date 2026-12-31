"""Clock-paired diagnostic. Never alters the original locked score or policy."""

import json
from pathlib import Path
import secrets
import shutil

import bundle
import journal
import reference
from probe import digest, encode, fingerprint, valid_expectation
from evolution import experiment, fixtures, linux, observations, pack, session, wire
from evolution.image import (DIAGNOSTIC, check, equal, file_sha, read_home, read_json, witness,
                             write_json)

HERE = Path(__file__).resolve().parent
NSEC = 1_000_000_000


def rows_for(catalog, role):
    if role == "additional":
        by_name = {r["command"]: r for rows in catalog.groups.values() for r in rows}
        tasks = read_json(HERE / "clock_tasks.json")
        return [dict(by_name[name], **changes) for name, changes in tasks.items()]
    if role in catalog.groups:
        return catalog.groups[role]
    return catalog.rows(role)


def settings(nonce, rows, pool, frozen, *, all_inputs=False):
    cfg = {"role": "clock-sample", "run": nonce, "cases": [fixtures.public(r, False) for r in rows],
           "providers": pool, "boot_image": frozen["boot_image"], "policy": frozen["policy"],
           "learned": experiment.identity(frozen)}
    if all_inputs:
        cfg["inputs"] = list(linux.LABELS)
    return cfg


def sample(work, rows, frozen, catalog, cache, objects, *, all_inputs=False):
    work.mkdir(mode=0o700, parents=True)
    folder = work / "payload"
    pool = bundle.stage(folder, rows, catalog.providers, catalog.extract(cache, objects))
    pack.copy_scripts(folder, False)
    shutil.copyfile(HERE / "timed_guest.py", folder / "guest.py")
    cfg = settings(secrets.token_hex(32), rows, pool, frozen, all_inputs=all_inputs)
    write_json(folder / "trial.json", cfg)
    bundle.disk(work, folder, 1000)
    equal(read_json(work / "input.json"), pack.keyboard(), "unexpected desktop command")
    write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    check(journal.MAGIC not in read_home(work), "previously used volume")
    session.run_disk(work, cfg, frozen=frozen)


def timing(row, epoch=None):
    start, finish = row["start"], row["finish"]
    check(type(start) is int and type(finish) is int and 0 < start <= finish < (1 << 33)*NSEC,
          "invalid wall times")
    if epoch is not None:
        check(start // NSEC == epoch, "clock mismatch")
    observations.inspect(row["result"], None, False)
    return start // NSEC == finish // NSEC


def schedule(cfg):
    """Derive the required record identities independently of both guests."""
    if "inputs" in cfg:
        equal(cfg["inputs"], linux.LABELS, "unexpected clock input plan")
    return [(case["command"], {"case": experiment.identity(case),
                               **({"input": label} if label is not None else {})})
            for case in cfg["cases"] for label in cfg.get("inputs", [None])]


def measurements(events, cfg):
    expected = schedule(cfg)
    equal(len(events), len(expected) + 2, "incomplete measurements")
    equal(events[0], {"event": "begin", "trial": experiment.identity(cfg),
                      "uname": events[0]["uname"]}, "unknown trial")
    uname = events[0]["uname"]
    check(uname[:2] == ["Linux", "kagiroi"] and uname[-1] == "aarch64", "not Kagiroi")
    equal(events[-1], {"event": "completed", "count": len(expected)}, "no completion")
    for i, (item, (_, identity)) in enumerate(zip(events[1:-1], expected)):
        equal(item, {"event": "measurement", "index": i, **identity,
                     **{k: item.get(k) for k in ("start", "finish", "result")}}, "case mismatch")
        timing(item)
        if i and "inputs" in cfg:
            check(events[i]["finish"] <= item["start"], "out-of-order wall times")
    return events[1:-1]


def recover(work, catalog, rows, frozen, *, all_inputs=False):
    payload = work / "payload"
    cfg = read_json(payload / "trial.json")
    pool = {name: catalog.providers[name]["sha256"] for name in cfg["providers"]}
    equal(cfg, settings(cfg["run"], rows, pool, frozen, all_inputs=all_inputs), "changed trial plan")
    # The standard verifier accepts only the exact file set and script hashes.
    pack.validate(work, cfg, rows, catalog.providers)
    end = session.verify(work, cfg)
    equal([end[k] for k in ("generation", "machine")], [frozen["generation"], frozen["machine"]],
          "system changed after learning")
    events = list(wire.recover(journal.recover(read_home(work), cfg["run"])))
    return cfg, end, measurements(events, cfg)


def control_settings(cfg, samples):
    data = {"role": "clock-reference", "cases": cfg["cases"], "providers": cfg["providers"],
            "seconds": [r["start"] // NSEC for r in samples], "init": digest(reference.INIT)}
    if "inputs" in cfg:
        data.update(inputs=cfg["inputs"], run=cfg["run"])
    keys = {"args", "command", "stdin", "stdin_b64", "sha256"}
    check(all(set(c) <= keys for c in data["cases"]), "unexpected control field")
    return data


def compare(lines, cfg, samples):
    expected = schedule(cfg)
    check(len(expected) == len(samples) > 0, "unmatched controls")
    check(len(lines) == 2 * len(samples), "extra or missing control output")
    trial = experiment.identity(control_settings(cfg, samples)) if "inputs" in cfg else None
    result = []
    for i, (item, (command, identity)) in enumerate(zip(samples, expected)):
        equal({key: item[key] for key in ("case", "input") if key in item}, identity, "sample mismatch")
        matched = timing(item)
        epoch = item["start"] // NSEC
        refs = []
        for repeat in range(2):
            line = lines[2*i + repeat]
            prefix = "PAIRED %d %d " % (i, repeat)
            check(line.startswith(prefix), "out-of-order controls")
            ref = json.loads(line[len(prefix):])
            equal(ref, {**identity, **({"trial": trial, "repeat": repeat} if trial else {}),
                        **{k: ref.get(k) for k in ("start", "finish", "result")}}, "case mismatch")
            check(line == prefix + encode(ref).decode("ascii"), "noncanonical reference")
            matched &= timing(ref, epoch)
            refs.append(ref)
        a, b = (r["result"] for r in refs)
        stable = a == b and valid_expectation(fingerprint(a))
        result.append({"command": command, "sample": item, "linux": refs,
                       "same_second": matched, "linux_stable_success": stable,
                       "equal_success": stable and item["result"] == a})
        if trial:
            result[-1]["input"] = identity["input"]
    return result


def control(work, cfg, samples, cache, verify):
    folder = work / "control"
    path = folder / "payload"
    data = control_settings(cfg, samples)
    if not verify:
        folder.mkdir(mode=0o700)
        shutil.copytree(work / "payload", path)
        shutil.copyfile(HERE / "timed_linux.py", path / "guest.py")
        (path / "trial.json").write_bytes(encode(data))

    def manifest(root):
        result = {}
        for item in root.rglob("*"):
            check(not item.is_symlink(), "linked control input")
            result[item.relative_to(root).as_posix()] = None if item.is_dir() else file_sha(item)
        return result

    expected = manifest(work / "payload")
    expected.update({"trial.json": digest(encode(data)), "guest.py": file_sha(HERE / "timed_linux.py")})
    equal(manifest(path), expected, "modified control inputs")
    if verify:
        linux.verify_inputs(folder)
        return linux.lines_from(folder)
    return linux.boot(folder, cache)


def totals(tests):
    return {"count": len(tests), "matched": sum(r["equal_success"] for r in tests),
            "same_second": sum(r["same_second"] for r in tests),
            "strict": sum(r["same_second"] and r["equal_success"] for r in tests)}


def run(work, boot, frozen, role, cache, objects, *, verify=False, all_inputs=False):
    check(boot == frozen["boot_image"] and pack.implementation() == frozen["runtime"],
          "changed runtime")
    catalog = fixtures.Catalog(role)
    rows = rows_for(catalog, role)
    if not verify:
        sample(work, rows, frozen, catalog, cache, objects, all_inputs=all_inputs)
    cfg, end, samples = recover(work, catalog, rows, frozen, all_inputs=all_inputs)
    lines = control(work, cfg, samples, cache, verify)
    tests = compare(lines, cfg, samples)
    report = {**DIAGNOSTIC, "cohort": role, "tests": tests,
              "trial": experiment.identity(cfg), "learned": cfg["learned"],
              "run_witness": experiment.identity(end), "measurements": experiment.identity(samples),
              "reference": read_json(work / "control/linux/inputs.json"),
              "serial_sha256": file_sha(work / "control/linux/serial.log")}
    if not all_inputs:
        return {**report, "schema": "kagiroi.abi_clock_pair.v1", **totals(tests)}
    by_input = {label: totals([r for r in tests if r["input"] == label]) for label in linux.LABELS}
    return {**report, "schema": "kagiroi.abi_clock_pair.v2", "count": len(rows), "by_input": by_input}
