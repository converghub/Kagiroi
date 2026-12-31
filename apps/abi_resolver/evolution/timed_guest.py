#!/usr/bin/python3.11 -ISB
"""Collect the starting wall time separately from each output in an offline trial."""

import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from journal import Journal
from probe import ROOT, read
from evolution import experiment, observations, policy, single, wire


def main():
    if (os.uname().sysname, os.uname().nodename, os.uname().machine) != ("Linux", "kagiroi", "aarch64"):
        raise RuntimeError("wrong measurement guest")
    cfg = json.loads(read(ROOT + "/trial.json"))
    if cfg["role"] != "clock-sample" or any("expected" in c for c in cfg["cases"]):
        raise RuntimeError("unexpected trial data")
    steps = observations.clock_plan(cfg)
    depot, indexes = experiment.files(ROOT, cfg)
    plan = cfg["policy"]
    policy.decode(plan)
    with open("/home/abi-report.bin", "xb", buffering=0) as stream:
        log = Journal(stream, cfg["run"])
        log.add({"event": "begin", "uname": list(os.uname()), "trial": experiment.identity(cfg)})
        try:
            for i, (index, label, pipe, fixed) in enumerate(steps):
                case = cfg["cases"][index]
                paths = depot.paths(indexes[index][plan["mode"]])
                start = single.start_window()
                result = observations.run(case, paths, plan, pipe=pipe, fixed_path=fixed)
                finish = time.time_ns()
                observations.inspect(result, None, False)
                item = {"event": "measurement", "index": i, "case": experiment.identity(case),
                        "start": start, "finish": finish, "result": result}
                if "inputs" in cfg:
                    item["input"] = label
                for part in wire.packets(item):
                    log.add(part)
            log.add({"event": "completed", "count": len(steps)})
        except Exception as exc:
            log.add({"event": "aborted", "error": str(exc)[:300]})
            raise
        finally:
            log.close()


if __name__ == "__main__":
    main()
