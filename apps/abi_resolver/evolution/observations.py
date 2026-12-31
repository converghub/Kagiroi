"""Collect and validate bounded Linux ABI observations for offline trials."""

import base64
import json
import os
import re
import struct
import subprocess

from probe import ROOT, INPUT_EPOCH, digest, environment, read
from evolution.policy import decode

TRACE = "/tmp/abi-refusals"
CALLS = frozenset((102, 103, *range(107, 112), 125, 126, 143, 145, *range(190, 198)))
MAX_TRACE = 64 * 256
PREFIX = 4096
ERR_PREFIX = 1024


def refusals(raw):
    """Validate the libOS v1 records before exposing missing operations."""
    if len(raw) % 64 or len(raw) > MAX_TRACE:
        raise ValueError("invalid refusal extent")
    found = set()
    mask = (1 << 64) - 1
    for offset in range(0, len(raw), 64):
        words = struct.unpack_from("<8Q", raw, offset)
        value = 0xcbf29ce484222325
        for word in words[:7]:
            value = ((value ^ word) * 0x100000001b3) & mask
            value = ((value << 29) | (value >> 35)) & mask
        if words[-1] != value or raw[offset:offset+6] != b"KLRF\x01\0":
            raise ValueError("damaged refusal record")
        request, nr, errno = struct.unpack_from("<IIH", raw, offset + 24)
        if not 0 < request < 256 or words[6] >> 32:
            raise ValueError("missing or truncated observations")
        if errno == 38:
            if nr not in CALLS:
                raise ValueError("unknown missing operation")
            found.add(nr)
    return sorted(found)


def stdin(case):
    if "stdin_b64" in case:
        if case.get("stdin"):
            raise ValueError("ambiguous stdin")
        return base64.b64decode(case["stdin_b64"], validate=True)
    return case["stdin"].encode("utf-8")


def launch_env(paths, policy, trace=False):
    if policy is None:
        return environment(paths, False)
    flags = decode(policy)[0]
    version = ("v4:" if flags & 0xc0 else "v3:" if flags & 0x20
               else "v2:" if flags & 0x10 else "v1:")
    env = environment(paths, policy["cpu_hint"])
    env["KAGIROI_ABI_RECIPE"] = version + policy["recipe"]
    if trace:
        env["KAGIROI_REFUSALS"] = TRACE
    return env


def reset_trace():
    try:
        os.unlink(TRACE)
    except FileNotFoundError:
        pass


def clock_plan(cfg):
    """Ordered (case, input, pipe, fixed_path) steps for both clock-paired guests."""
    modes = (("file", False, False), ("pipe", True, False), ("pipe-fixed", True, True))
    if "inputs" not in cfg:
        modes = modes[:1]
    elif cfg["inputs"] != [name for name, _, _ in modes]:
        raise ValueError("unexpected clock input plan")
    return [(i, *mode) for i in range(len(cfg["cases"])) for mode in modes]


def run(case, paths, policy, *, pipe=False, trace=False, primitive=None, fixed_path=False):
    """The only repeated executions are the reviewed trial inputs."""
    if trace:
        reset_trace()
    env = launch_env(paths, policy, trace)
    data = stdin(case) if case else b""
    if primitive:
        cmd = ["/usr/bin/python3.11", "-ISB", ROOT + "/evolution/probes.py", primitive]
    else:
        cmd = [ROOT + "/bin/" + case["command"], *case["args"]]
    with open("/tmp/input", "wb") as f:
        f.write(data)
    if not pipe or fixed_path:
        os.utime("/tmp/input", (INPUT_EPOCH, INPUT_EPOCH))
    try:
        with open("/tmp/input", "rb") as f:
            p = subprocess.run(cmd, input=data if pipe else None, stdin=None if pipe else f,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env, cwd="/",
                               timeout=4)
        result = {"exit": p.returncode, "length": len(p.stdout), "stdout": digest(p.stdout),
                  "stderr": digest(p.stderr), "diagnostic": p.stderr[:320].decode("utf-8", "replace")}
        if primitive:
            result["sample"] = p.stdout.decode("ascii")
        else:
            # For manual inspection of the trial's function (e.g. usage messages).
            result.update(prefix=p.stdout[:PREFIX].hex(), stderr_prefix=p.stderr[:ERR_PREFIX].hex(),
                          stderr_length=len(p.stderr))
    except (OSError, subprocess.TimeoutExpired) as exc:
        result = {"error": type(exc).__name__, "detail": str(exc)[:160]}
    if trace and os.path.exists(TRACE):
        with open(TRACE, "rb") as stream:
            result["refusals"] = stream.read(MAX_TRACE + 1).hex()
        reset_trace()
    return result


def inspect(result, primitive, trace):
    """Validate transport fields, including probe bytes and their digest."""
    if not isinstance(result, dict):
        raise ValueError("missing measurement")
    extra = set()
    calls = []
    if "refusals" in result:
        if not trace or not re.fullmatch(r"(?:[0-9a-f]{128}){1,256}", result["refusals"]):
            raise ValueError("unexpected trace")
        extra.add("refusals")
        calls = refusals(bytes.fromhex(result["refusals"]))
    if "error" in result:
        if (set(result) != {"error", "detail"} | extra or
                result["error"] not in ("OSError", "TimeoutExpired", "PermissionError",
                                        "FileNotFoundError", "NotADirectoryError", "BlockingIOError")
                or not isinstance(result["detail"], str) or len(result["detail"]) > 160):
            raise ValueError("unknown failure")
        return calls, None
    keys = {"exit", "length", "stdout", "stderr", "diagnostic", "sample" if primitive else "prefix"}
    if not primitive:
        keys.update(("stderr_prefix", "stderr_length"))
    if (set(result) != keys | extra or type(result["exit"]) is not int
            or type(result["length"]) is not int or result["length"] < 0
            or not isinstance(result["diagnostic"], str) or len(result["diagnostic"]) > 320
            or not all(re.fullmatch(r"[0-9a-f]{64}", result[k]) for k in ("stdout", "stderr"))):
        raise ValueError("bad measurement")
    if not primitive:
        for key, name, count, limit in [("stdout", "prefix", "length", PREFIX),
                                         ("stderr", "stderr_prefix", "stderr_length", ERR_PREFIX)]:
            prefix = bytes.fromhex(result[name])
            size = result[count]
            if (type(size) is not int or size < 0 or len(prefix) != min(size, limit)
                    or prefix.hex() != result[name] or (size <= limit and digest(prefix) != result[key])):
                raise ValueError("bad " + key + " prefix")
        if result["diagnostic"] != prefix[:320].decode("utf-8", "replace"):
            raise ValueError("diagnostic contradicts stderr")
        return calls, None
    raw = result["sample"].encode("ascii")
    if digest(raw) != result["stdout"] or len(raw) != result["length"]:
        raise ValueError("bad probe bytes")
    if result["exit"] or result["stderr"] != digest(b"") or result["diagnostic"]:
        return calls, None
    value = json.loads(raw)
    if not isinstance(value, (list, dict)) or raw != (json.dumps(value, separators=(",", ":")) + "\n").encode():
        raise ValueError("bad probe sample")
    return calls, value
