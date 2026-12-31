"""One execution, no retries. Exchange bounded binary output on a trial disk."""

import base64
import os
import subprocess
import time

from probe import ROOT, INPUT_EPOCH, digest
from evolution import observations, policy

LIMIT = 1 << 20
CHUNK = 24 << 10


def invocation(cfg):
    if (cfg["role"] != "execute" or len(cfg["cases"]) != 1 or "reference" in cfg
            or "expected" in cfg["cases"][0]):
        raise ValueError("one application without an oracle required")
    policy.decode(cfg["policy"])
    return command(cfg["cases"][0])


def command(case):
    data = observations.stdin(case)
    args = case["args"]
    if (len(data) > LIMIT or not isinstance(args, list) or len(args) > 128
            or any(not isinstance(s, str) or "\0" in s for s in args)
            or sum(len(s.encode()) + 1 for s in args) > 4096):
        raise ValueError("invalid input or argument extent")
    return [ROOT + "/bin/" + case["command"], *args], data


def chunks(channel, data):
    for offset in range(0, len(data), CHUNK):
        yield {"event": channel, "offset": offset,
               "bytes": base64.b64encode(data[offset:offset+CHUNK]).decode("ascii")}


def send(io, code, out, err):
    if isinstance(code, str):
        io.expect({"event": "failed", "kind": code})
    else:
        io.expect({"event": "exit", "code": code})
    for channel, stream in (("stdout", out), ("stderr", err)):
        stream.seek(0)
        raw = stream.read(LIMIT + 1)
        data = raw[:LIMIT]
        for event in chunks(channel, data):
            io.expect(event)
        io.expect({"event": "end-" + channel, "length": len(data),
                   "sha256": digest(data), "truncated": len(raw) > LIMIT})


def environment(cfg, paths, plan):
    env = observations.launch_env(paths, plan)
    if cfg.get("fallback"):
        env["PATH"] += ":" + ROOT + "/tools"
    elif cfg.get("tools"):
        env["PATH"] = ROOT + "/tools:" + env["PATH"]
    return env


def execute(io, cfg, depot, indexes):
    argv, data = invocation(cfg)
    plan = cfg["policy"]
    paths = depot.paths(indexes[0][plan["mode"]])
    env = environment(cfg, paths, plan)
    if "discovery" in cfg:
        from evolution import demand
        with demand.begin(cfg, env) as stream:
            invoke(io, argv, data, env, timed=cfg.get("timing", False))
            demand.send(io, cfg, stream)
    else:
        invoke(io, argv, data, env, timed=cfg.get("timing", False), align=True)


def timing(event):
    if (set(event) != {"event", "start", "finish"} or event["event"] != "timing"
            or type(event["start"]) is not int or type(event["finish"]) is not int
            or not 0 < event["start"] <= event["finish"] < (1 << 33) * 1_000_000_000):
        raise ValueError("invalid measurement interval")
    return event


def start_window():
    """Enter a comparison near the start of a real wall second.

    Delay only before the first attempt. Never set Kagiroi's clock, alter
    the measured interval, retry a straddler, or change an output byte.
    Even if scheduling is late the caller must use the actual start.
    """
    phase = time.time_ns() % 1_000_000_000
    if phase >= 50_000_000:
        time.sleep((1_005_000_000 - phase) / 1_000_000_000)
    return time.time_ns()


def invoke(io, argv, data, env, *, timed=False, align=False):
    with open("/tmp/input", "xb") as f:
        if f.write(data) != len(data):
            raise OSError("short input")
    os.utime("/tmp/input", (INPUT_EPOCH, INPUT_EPOCH))
    # Regular files avoid accumulating arbitrary output in the supervisor.
    with (open("/tmp/input", "rb") as src, open("/tmp/stdout", "x+b") as out,
          open("/tmp/stderr", "x+b") as err):
        # The Linux control has already set its own epoch. Only Kagiroi
        # waits. An untimed invocation never waits for this comparison.
        start = (start_window() if align else time.time_ns()) if timed else 0
        try:
            status = subprocess.run(argv, stdin=src, stdout=out, stderr=err,
                                    env=env, cwd="/", timeout=30).returncode
        except (OSError, subprocess.TimeoutExpired) as exc:
            status = type(exc).__name__
        if timed:
            io.expect(timing({"event": "timing", "start": start, "finish": time.time_ns()}))
        send(io, status, out, err)


def receive(io):
    first = io.take()
    if (set(first) == {"event", "kind"} and first["event"] == "failed"
            and first["kind"] in ("OSError", "TimeoutExpired", "FileNotFoundError",
                                 "PermissionError", "BlockingIOError", "NotADirectoryError")):
        result = {"error": first["kind"]}
    elif (set(first) == {"event", "code"} and first["event"] == "exit"
          and type(first["code"]) is int and -127 <= first["code"] <= 255):
        result = {"exit": first["code"]}
    else:
        raise ValueError("missing process result")
    streams = {}
    for channel in ("stdout", "stderr"):
        buf = bytearray()
        event = io.take()
        while event.get("event") == channel:
            piece = base64.b64decode(event["bytes"], validate=True)
            if (not 0 < len(piece) <= CHUNK or len(buf) + len(piece) > LIMIT or len(buf) % CHUNK
                    or set(event) != {"event", "bytes", "offset"}
                    or type(event["offset"]) is not int or event["offset"] != len(buf)
                    or base64.b64encode(piece).decode("ascii") != event["bytes"]):
                raise ValueError("invalid output sequence")
            buf.extend(piece)
            event = io.take()
        if (set(event) != {"event", "length", "sha256", "truncated"}
                or event["event"] != "end-" + channel or event["sha256"] != digest(buf)
                or type(event["length"]) is not int or event["length"] != len(buf)
                or type(event["truncated"]) is not bool or (event["truncated"] and len(buf) != LIMIT)):
            raise ValueError("invalid output receipt")
        streams[channel] = bytes(buf)
        result[channel] = {k: event[k] for k in ("length", "sha256", "truncated")}
    return result, streams
