#!/usr/bin/python3.11
"""Sample live-swap service, version 2.0.0: shows the count with its square.

Reads the checkpoint of 1.0.0 unchanged ({"count", "by"}) and writes the same
fields, so either version can continue from the other's state.
"""
import json
import sys
import time

VERSION = "2.0.0"
KEYS = ("protocol", "job", "generation", "step")


def serve(source, sink, show):
    line = source.readline(16384)
    if not line:
        return  # the supervisor closed our input: stop quietly
    request = json.loads(line)
    if request.get("protocol") != "kagiroi.service.v1" or request.get("op") != "resume":
        raise ValueError("expected a service resume")
    identity = {k: request[k] for k in KEYS}
    work = request.get("input") or {}
    state = request.get("checkpoint") or {}
    count = int(state.get("count", 0))
    period = float(work.get("period", 0.5))
    every = int(work.get("show_every", 4))
    print("counter %s: 引き継いだ数 %d（前は %s、世代 %d）" % (
        VERSION, count, state.get("by", "なし"), identity["generation"]), file=show, flush=True)
    while True:
        time.sleep(period)
        count += 1
        state = {"count": count, "by": VERSION}
        print(json.dumps(dict(identity, op="checkpoint", state=state)), file=sink, flush=True)
        identity["step"] += 1
        line = source.readline(16384)
        if not line:
            return  # stopped at a committed checkpoint: the next version continues from it
        if json.loads(line) != dict(identity, op="ack"):
            raise ValueError("checkpoint was not acknowledged")
        if count % every == 0:
            print("counter %s: 数 %d ・ 2 乗 %d" % (VERSION, count, count * count), file=show, flush=True)


if __name__ == "__main__":
    serve(sys.stdin, sys.stdout, sys.stderr)
