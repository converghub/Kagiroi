#!/usr/bin/python3.11
"""Sample live-swap service, version 3.0.0, broken on purpose.

It starts and reads the handed-over state, then waits for a condition that
never holds, so it never commits a checkpoint. The supervisor must go back to
the previous version when the trial window ends.
"""
import json
import sys
import time

VERSION = "3.0.0"
KEYS = ("protocol", "job", "generation", "step")


def serve(source, sink, show):
    line = source.readline(16384)
    if not line:
        return  # the supervisor closed our input: stop quietly
    request = json.loads(line)
    if request.get("protocol") != "kagiroi.service.v1" or request.get("op") != "resume":
        raise ValueError("expected a service resume")
    state = request.get("checkpoint") or {}
    print("counter %s: 引き継いだ数 %d（この版はわざと壊してある）" % (VERSION, int(state.get("count", 0))),
          file=show, flush=True)
    ready = False
    while not ready:
        # The bug: nothing ever sets `ready`.
        time.sleep(0.2)


if __name__ == "__main__":
    serve(sys.stdin, sys.stdout, sys.stderr)
