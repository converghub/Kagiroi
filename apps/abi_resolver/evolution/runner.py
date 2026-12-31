#!/usr/bin/python3.11 -I
"""Single guest entry. Repeated execution is limited to the offline corpus."""
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from elf import dynamic
from journal import Journal, recover
from probe import ROOT, digest, encode, read
from resolve import Depot
from evolution import admission, experiment, observations, policy, wire

STORE = "/home/abi-policy-v2.json"


class Runtime:
    def __init__(self, journal, depot, trial):
        self.journal = journal
        self.depot = depot
        self.trial = trial

    def expect(self, event):
        for part in wire.packets(event):
            self.journal.add(part)

    def measure(self, request, case, providers, plan, pipe, trace, test, fixed_path):
        result = observations.run(case, self.depot.paths(providers), plan, pipe=pipe,
                                  trace=trace, primitive=test, fixed_path=fixed_path)
        self.expect({"event": "measurement", **request, "result": result})
        return result

    def prove(self, source, transcript):
        receipt = admission.check(source)
        self.expect({"event": "proof", "transcript": transcript, "receipt": receipt})
        return receipt

    def publish(self, plan):
        # Exclusive create on a fresh trial volume. Never replace a user's
        # preferences, a previous deployment or the running process image.
        raw = encode({"trial": self.trial, "policy": plan})
        with open(STORE, "xb") as f:
            if f.write(raw) != len(raw):
                raise OSError("short policy write")
        if read(STORE) != raw:
            raise OSError("policy readback mismatch")
        self.expect({"event": "published", "value": digest(raw)})


def restore(cfg):
    """Reconstruct all decisions from persisted records. No code is loaded
    from the writable volume. This is a consistency check, not authority.
    """
    from evolution.transcript import Replay

    if cfg["role"] != "learn":
        raise ValueError("not a learning disk")
    depot, indexes = experiment.files(ROOT, cfg)
    raw = read(STORE)
    events = recover(read("/home/abi-report.bin"), cfg["run"])
    io = Replay(events, cfg, raw)
    plan = experiment.run(io, cfg, indexes)
    io.finish(plan)
    if "published" not in io.boundaries or raw != encode({"trial": experiment.identity(cfg), "policy": plan}):
        raise ValueError("wrong persisted policy")
    return plan, depot, indexes


def launch(cfg, argv):
    """Exactly one execve, no learning or automatic retries on an external ELF."""
    if not argv or not os.path.isabs(argv[0]):
        raise ValueError("supply an absolute path to an ELF")
    path = argv[0]
    if cfg["role"] == "launch":
        if path != ROOT + "/bin/" + cfg["program"]:
            raise ValueError("unbound program")
        plan = cfg["policy"]
        policy.decode(plan)
        depot = Depot(ROOT + "/pool", cfg["providers"])
    elif cfg["role"] == "learn":
        plan, depot, _ = restore(cfg)
    else:
        raise ValueError("not a launch or trained disk")
    raw = read(path)
    if cfg["role"] == "launch" and digest(raw) != cfg["sha256"]:
        raise ValueError("changed program")
    imports = [*dynamic(raw)[1], *experiment.tool_imports(ROOT, cfg, os.path.basename(path))]
    names = depot.plan(imports, plan["mode"])
    from evolution import single
    os.execve(path, argv, single.environment(cfg, depot.paths(names), plan))


def cold(cfg):
    trial = experiment.cold_trial(cfg)
    with open("/home/abi-cold.bin", "xb", buffering=0) as stream:
        journal = Journal(stream, trial["run"])
        journal.add({"event": "begin", "uname": list(os.uname()), "trial": experiment.identity(trial)})
        try:
            plan, depot, indexes = restore(cfg)
            io = Runtime(journal, depot, experiment.identity(trial))
            experiment.restored(io, cfg, indexes, plan)
            journal.add({"event": "completed", "plan": plan})
        except Exception as exc:
            abort(journal, exc)
            raise
        journal.close()


def abort(journal, exc):
    import traceback
    journal.add({"event": "aborted", "type": type(exc).__name__,
                 "detail": traceback.format_exc()[-1100:]})
    journal.close()


def main():
    cfg = json.loads(read(ROOT + "/trial.json"))
    if tuple(os.uname()[i] for i in (0, 1, 4)) != ("Linux", "kagiroi", "aarch64"):
        raise RuntimeError("expected a Kagiroi AArch64 guest")
    if sys.argv[1:] == ["cold"] and cfg["role"] == "learn":
        return cold(cfg)
    if len(sys.argv) > 1:
        if sys.argv[1] != "launch":
            raise ValueError("invalid invocation")
        return launch(cfg, sys.argv[2:])
    if cfg["role"] == "launch":
        raise ValueError("expected launch command followed by program")
    trial = experiment.identity(cfg)
    with open("/home/abi-report.bin", "xb", buffering=0) as stream:
        journal = Journal(stream, cfg["run"])
        journal.add({"event": "begin", "uname": list(os.uname()), "trial": trial})
        try:
            depot, indexes = experiment.files(ROOT, cfg)
            if cfg["role"] == "learn":
                admission.check_tools(ROOT + "/proof")
                journal.add({"event": "tools", "inventory": admission.FILES})
            io = Runtime(journal, depot, trial)
            if cfg["role"] == "execute":
                from evolution import resources, single
                with resources.mounted(io, cfg):
                    single.execute(io, cfg, depot, indexes)
                result = cfg["policy"]
            else:
                result = experiment.run(io, cfg, indexes)
            journal.add({"event": "completed", "plan": result})
        except Exception as exc:
            abort(journal, exc)
            raise
        journal.close()


if __name__ == "__main__":
    main()
