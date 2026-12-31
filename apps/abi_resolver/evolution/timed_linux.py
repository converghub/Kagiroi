"""Linux reference program. Only the disposable diskless Linux VM can enter main."""

import json
import os
import re
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from probe import ROOT, digest, encode, read
from evolution import experiment, observations


def check_vm(cfg):
    steps = observations.clock_plan(cfg)
    keys = {"role", "cases", "providers", "seconds", "init"}
    if "inputs" in cfg:
        keys.update(("inputs", "run"))
        if not isinstance(cfg.get("run"), str) or not re.fullmatch("[0-9a-f]{64}", cfg["run"]):
            raise ValueError("invalid paired trial")
    if (os.uname().sysname != "Linux" or os.uname().machine != "aarch64"
            or os.uname().release != "6.1.0-50-cloud-arm64" or os.getppid() != 1
            or os.geteuid() != 0 or __file__ != ROOT + "/guest.py"
            or digest(read("/reference-init")) != cfg["init"]
            or b"rdinit=/reference-init" not in read("/proc/cmdline").split()
            or set(cfg) != keys
            or cfg["role"] != "clock-reference"
            or len(cfg["seconds"]) != len(steps) or any(
                set(case) - {"args", "command", "sha256", "stdin", "stdin_b64"}
                for case in cfg["cases"])):
        raise RuntimeError("expected the isolated Linux initramfs")
    if any(type(epoch) is not int or not 0 < epoch < 1 << 33 for epoch in cfg["seconds"]):
        raise ValueError("unexpected reference time")
    return steps


def main():
    cfg = json.loads(read(ROOT + "/trial.json"))
    steps = check_vm(cfg)
    depot, indexes = experiment.files(ROOT, cfg)
    trial = experiment.identity(cfg)
    # Only the start second of each measurement is disclosed, never its result.
    # The disposable VM's monotonic clock is untouched.
    for i, (index, label, pipe, fixed) in enumerate(steps):
        case = cfg["cases"][index]
        paths = depot.paths(indexes[index]["closure"])
        epoch = cfg["seconds"][i]
        for repeat in range(2):
            time.clock_settime_ns(time.CLOCK_REALTIME, epoch * 1_000_000_000)
            start = time.time_ns()
            result = observations.run(case, paths, None, pipe=pipe, fixed_path=fixed)
            finish = time.time_ns()
            observations.inspect(result, None, False)
            row = {"start": start, "finish": finish, "case": experiment.identity(case),
                   "result": result}
            if "inputs" in cfg:
                row.update(input=label, trial=trial, repeat=repeat)
            print("PAIRED", i, repeat, encode(row).decode(), flush=True)


if __name__ == "__main__":
    main()
