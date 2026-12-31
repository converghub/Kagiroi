"""Post-freeze controls. Compare two full sweeps in opposite orders."""
import secrets

import bundle
import journal
from probe import fingerprint
from evolution import experiment, fixtures, pack, session
from evolution.image import (DIAGNOSTIC, check, equal, read_home, read_json, witness, write_json)
from evolution.transcript import Replay


def settings(role, nonce, rows, providers, frozen):
    corpus, order = fixtures.trial_locks(role)
    return {"role": "factors", "cohort": role, "run": nonce, "providers": providers,
            "corpus": corpus, "selection": order, "cases": [fixtures.public(r, False) for r in rows],
            "boot_image": frozen["boot_image"], "policy": frozen["policy"],
            "learned": experiment.identity(frozen)}


def prepare(work, role, catalog, rows, frozen, cache, objects):
    work.mkdir(parents=True, mode=0o700)
    payload = work / "payload"
    providers = bundle.stage(payload, rows, catalog.providers, catalog.extract(cache, objects))
    pack.copy_scripts(payload, False)
    cfg = settings(role, secrets.token_hex(32), rows, providers, frozen)
    write_json(payload / "trial.json", cfg)
    bundle.disk(work, payload, 1000)
    equal(read_json(work / "input.json"), pack.keyboard(), "changed trial command")
    write_json(work / "sealed.json", {"trial": experiment.identity(cfg), "disk": witness(work)})
    session.run_disk(work, cfg, frozen=frozen)


def effects(io, rows, indexes):
    """Group repetitions by the actual command environment, including identical controls."""
    controls = experiment.factor_controls(io.boundaries["unchanged"]["plan"])
    stages = [key for key, _, _ in controls]
    pairs = {key: [io.by_label(key + "-" + order)["results"] for order in ("forward", "reverse")]
             for key in stages}
    check(all(len(batch) == len(rows) for runs in pairs.values() for batch in runs),
          "incomplete factor sweep")
    apps = []
    for i, (case, index) in enumerate(zip(rows, indexes, strict=True)):
        signatures, observations = {}, {}
        for key, plan, mode in controls:
            providers = index[mode or (plan["mode"] if plan else "system")]
            # A label change alone is never an intervention. Compare the same
            # ordered library identities and only the exported environment.
            signature = experiment.identity([providers, plan and plan["recipe"], bool(plan and plan["cpu_hint"])])
            signatures[key] = signature
            values = observations.setdefault(signature, [])
            values.extend(fingerprint(batch[i]) for batch in pairs[key])
        states = {}
        for key, signature in signatures.items():
            values = observations[signature]
            stable = values[0] is not None and all(v == values[0] for v in values[1:])
            states[key] = values[0] == fixtures.oracle(case) if stable else None
        apps.append({"command": case["command"], "sha256": case["sha256"], "states": states,
                     "conditions": signatures})
    totals = {}
    for key in stages:
        states = [app["states"][key] for app in apps]
        totals[key] = {"matched": states.count(True), "different": states.count(False),
                       "indeterminate": states.count(None)}
    changes = []
    for before, after in [*zip(stages, stages[1:]), ("system", "frozen"), ("dependencies", "frozen")]:
        def pair(app):
            return app["states"][before], app["states"][after]

        changes.append({"from": before, "to": after,
                        "gains": [a["command"] for a in apps if pair(a) == (False, True)],
                        "losses": [a["command"] for a in apps if pair(a) == (True, False)],
                        "indeterminate": [a["command"] for a in apps if None in pair(a)]})
    return {"count": len(rows), "totals": totals, "changes": changes, "applications": apps}


def run(work, boot, frozen, role, cache, objects, *, verify):
    check(boot == frozen["boot_image"] and pack.implementation() == frozen["runtime"],
          "changed runtime")
    catalog = fixtures.Catalog(role)
    rows = catalog.groups[role]  # exclude the five separate calibration cases
    if not verify:
        prepare(work, role, catalog, rows, frozen, cache, objects)
    cfg = read_json(work / "payload/trial.json")
    providers = {name: catalog.providers[name]["sha256"] for name in cfg["providers"]}
    equal(cfg, settings(role, cfg["run"], rows, providers, frozen), "different control inputs")
    indexes = pack.validate(work, cfg, rows, catalog.providers)
    end = session.verify(work, cfg)
    for key in ("generation", "machine"):
        equal(frozen[key], end[key], "changed " + key)
    home = read_home(work)
    events = journal.recover(home, cfg["run"])
    io = Replay(events, cfg, home)
    plan = experiment.run(io, cfg, indexes)
    io.finish(plan)
    equal(plan, frozen["policy"], "modified policy")
    return {**DIAGNOSTIC, "schema": "kagiroi.abi_factors.v1", "cohort": role,
            "trial": io.trial, "learned": cfg["learned"], "policy": plan,
            "measurements": experiment.identity(events), "run_witness": experiment.identity(end),
            **effects(io, rows, indexes)}
