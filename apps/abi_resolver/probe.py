"""An identical bounded CLI probe for the reference and the Kagiroi guest."""

import hashlib
import json
import os
import re
import subprocess

ROOT = os.path.dirname(os.path.abspath(__file__))
INPUT_EPOCH = 1234567890


def digest(data):
    return hashlib.sha256(data).hexdigest()


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode("ascii")


def read(path):
    with open(path, "rb") as f:
        return f.read()


def environment(paths, cpu_hint):
    env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "TZ": "UTC",
           "HOME": "/home", "TERM": "dumb", "OMP_NUM_THREADS": "1"}
    if paths:
        env["LD_LIBRARY_PATH"] = ":".join(paths)
    if cpu_hint:
        # Give garbage collectors the same single-worker budget as OpenMP
        # when processor discovery via procfs is unavailable.
        for key in ("GC_NPROCS", "GOMAXPROCS", "RAYON_NUM_THREADS"):
            env[key] = env["OMP_NUM_THREADS"]
    return env


def measure(case, paths, cpu_hint=False, *, pipe=False):
    """Only for the reviewed, repeatable, local transformations in the corpus."""
    cmd = [ROOT + "/bin/" + case["command"], *case["args"]]
    data = case["stdin"].encode()
    try:
        with open("/tmp/input", "wb") as f:
            f.write(data)
        # A pipe's creation time and stat metadata vary across boots. Archive
        # tools may legitimately include those bytes in their output. Keep
        # the original pipe experiment as a separate measurement.
        if not pipe:
            os.utime("/tmp/input", (INPUT_EPOCH, INPUT_EPOCH))
        with open("/tmp/input", "rb") as source:
            result = subprocess.run(cmd, input=data if pipe else None,
                                    stdin=None if pipe else source, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, env=environment(paths, cpu_hint),
                                    cwd="/", timeout=4)
    except (subprocess.TimeoutExpired, OSError) as exc:
        return {"error": type(exc).__name__, "detail": str(exc)[:160]}
    return {"exit": result.returncode, "length": len(result.stdout),
            "stdout": digest(result.stdout), "stderr": digest(result.stderr),
            "diagnostic": result.stderr[:320].decode("utf-8", "replace")}


def fingerprint(result):
    if "error" in result:
        return None
    return {k: result[k] for k in ("exit", "length", "stdout", "stderr")}


def valid_expectation(value):
    return (isinstance(value, dict) and set(value) == {"exit", "length", "stdout", "stderr"}
            and type(value["exit"]) is int and value["exit"] == 0
            and type(value["length"]) is int and value["length"] > 0
            and all(isinstance(value[k], str) and re.fullmatch("[a-f0-9]{64}", value[k])
                    for k in ("stdout", "stderr")))
