"""One run inside the disposable Linux/ARM64 reference initramfs."""

import contextlib
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from evolution import experiment, resources, single
from probe import ROOT, digest, encode, read


class Capture:
    def __init__(self):
        self.events = []

    def expect(self, event):
        self.events.append(event)

    def take(self):
        return self.events.pop(0)


def main():
    cfg = json.loads(read(ROOT + "/trial.json"))
    if (os.uname().sysname != "Linux" or os.uname().machine != "aarch64"
            or os.uname().release != "6.1.0-50-cloud-arm64" or os.getppid() != 1
            or os.geteuid() != 0 or __file__ != ROOT + "/guest.py"
            or digest(read("/reference-init")) != cfg["init"]
            or b"rdinit=/reference-init" not in read("/proc/cmdline").split()
            or cfg["role"] != "single-reference"
            or ("fallback" in cfg and cfg["fallback"] is not True)
            or set(cfg) - {"tools", "fallback"} != {"role", "init", "cases", "providers", "second", "data", "nonce"}
            or len(cfg["cases"]) != 1
            or set(cfg["cases"][0]) != {"args", "command", "sha256", "stdin_b64"}):
        raise RuntimeError("expected a single isolated reference case")
    epoch = cfg["second"]
    if type(epoch) is not int or not 0 < epoch < 1 << 33:
        raise ValueError("invalid wall second")
    depot, records = experiment.files(ROOT, cfg)
    paths = depot.paths(records[0]["closure"])
    command, data = single.command(cfg["cases"][0])
    env = single.environment(cfg, paths, None)
    io = Capture()
    table = cfg["data"]
    with resources.temporary_links(table) if table is not None else contextlib.nullcontext():
        # This PID 1 child is the only process which sets the disposable
        # reference VM's wall time. The comparison never adjusts any output.
        time.clock_settime_ns(time.CLOCK_REALTIME, epoch * 1_000_000_000)
        single.invoke(io, command, data, env, timed=True)
        timing = single.timing(io.take())
        result, _ = single.receive(io)
        if io.events:
            raise RuntimeError("unexpected output after process completion")
    print("CASE", encode({"trial": experiment.identity(cfg), "timing": timing,
                          "result": result}).decode("ascii"), flush=True)


if __name__ == "__main__":
    main()
