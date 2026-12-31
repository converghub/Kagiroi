#!/usr/bin/python3.11 -I
"""ARM64 registration, clone and alternate stack regression probes."""
import json
import os
import struct
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from journal import Journal
from probe import ROOT, digest, encode, environment, read

CASES = (("threads", 0, 24), ("threads", 1, 24), ("stack", 0, 18), ("thin", 0, 18),
         ("fast", 0, 6), ("deadline", 0, 36), ("restart", 0, 36),
         ("children", 1, 8), ("children", 0, 8), ("siblings", 0, 8), ("siblings", 1, 8),
         ("siblings", 2, 8), ("siblings", 3, 8), ("siblings", 4, 8), ("siblings", 5, 8),
         ("siblings", 6, 8), ("siblings", 7, 8), ("siblings", 8, 8),
         ("sparse", 0, 8), ("sparse", 1, 8), ("sparse", 2, 8), ("sparse", 3, 8),
         *((name, i, 8) for name in ("ofd", "bounds", "fdmore") for i in range(5)),
         *(("pollmore", i, 8) for i in range(10)), ("higher", 3, 8), ("higher", 4, 8),
         *(("replace", i, 8) for i in range(8)), *(("services", i, 8) for i in range(11)),
         *(("wakes", i, 8) for i in range(2)), ("services", 11, 8),
         *(("alone", i, 8) for i in range(6)),
         ("services", 12, 8), ("services", 13, 8),
         *(("alone", i, 8) for i in range(6, 10)),
         *(("reopen_wait", i, 8) for i in range(8)),
         *(("affinity", i, 8) for i in range(4)))

HIGH_CASES = (*(("higher", i, 8) for i in range(43)),
              *(("highchild", i, 8) for i in range(3)),
              *(("pollmore", i, 8) for i in range(10, 13)))


def high_numbers(cfg):
    """The learned hard limit is 4096. High tests require a separate untrained run."""
    high = cfg.get("high_numbers", False)
    if type(high) is not bool or (high and [mode for mode, _ in cfg["modes"]] != ["unmodified", "empty"]):
        raise ValueError("wrong descriptor limit profile")
    return high


def measure(name, value, count, recipe):
    env = environment([], False)
    if recipe is not None:
        flags = bytes.fromhex(recipe)[0]
        version = ("v4:" if flags & 0xc0 else "v3:" if flags & 0x20
                   else "v2:" if flags & 0x10 else "v1:")
        env["KAGIROI_ABI_RECIPE"] = version + recipe
    try:
        p = subprocess.run([ROOT + "/" + name], input=bytes([value]), env=env,
                           stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=4)
        values = list(struct.unpack("<%dq" % count, p.stdout)) if len(p.stdout) == count * 8 else None
        return {"exit": p.returncode, "stdout": digest(p.stdout), "stderr": digest(p.stderr),
                "values": values}
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {"error": type(exc).__name__}


def main():
    cfg = json.loads(read(ROOT + "/trial.json"))
    linux = os.uname().release == "6.1.0-50-cloud-arm64"
    if not linux and tuple(os.uname()[i] for i in (0, 1, 4)) != ("Linux", "kagiroi", "aarch64"):
        raise RuntimeError("unexpected platform")
    high = high_numbers(cfg)
    if high and linux:
        # Only the disposable Linux reference inside the guest. The
        # driver launches these tests with the native Kagiroi bounds.
        import resource
        limits = (1024, 1 << 20)
        resource.setrlimit(resource.RLIMIT_NOFILE, limits)
        if resource.getrlimit(resource.RLIMIT_NOFILE) != limits:
            raise RuntimeError("requested reference limits unavailable")
    if not linux:
        output = open("/home/abi-report.bin", "xb", buffering=0)
        log = Journal(output, cfg["run"])
        log.add({"start": digest(encode(cfg)), "uname": list(os.uname())})
    for mode, recipe in ([["linux", None]] if linux else cfg["modes"]):
        for name, value, count in (HIGH_CASES if high else CASES):
            if digest(read(ROOT + "/" + name)) != cfg["programs"][name]:
                raise ValueError("changed platform probe")
            event = [mode, name, value, measure(name, value, count, recipe)]
            if linux:
                print("PLATFORM", encode(event).decode(), flush=True)
            else:
                log.add(event)
    if not linux:
        log.close()
        output.close()


if __name__ == "__main__":
    main()
