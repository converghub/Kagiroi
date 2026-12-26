#!/usr/bin/python3.11
"""Checkpointable service. Hash a list of files in order to identify a collection."""
import hashlib
import json
import sys


def index(source, sink):
    request = json.loads(source.readline(16384))
    if request["protocol"] != "kagiroi.service.v1" or request["op"] != "resume":
        raise ValueError("expected a service resume")
    paths = request["input"]
    if not isinstance(paths, list) or not all(isinstance(path, str) for path in paths):
        raise ValueError("input must be a JSON list of file paths")
    keys = ("protocol", "job", "generation", "step")
    identity = {k: request[k] for k in keys}
    start = identity["step"]
    chain = bytes.fromhex(request["checkpoint"]) if start else bytes(32)
    if not 0 <= start <= len(paths) or len(chain) != 32:
        raise ValueError("invalid checkpoint")
    for path in paths[start:]:
        with open(path, "rb") as data:
            digest = hashlib.sha256()
            for block in iter(lambda: data.read(65536), b""):
                digest.update(block)
        chain = hashlib.sha256(chain + digest.digest()).digest()
        print(json.dumps(dict(identity, op="checkpoint", state=chain.hex())), file=sink, flush=True)
        identity["step"] += 1
        if json.loads(source.readline(16384)) != dict(identity, op="ack"):
            raise ValueError("checkpoint was not acknowledged")
    print(json.dumps(dict(identity, op="finish", value={"files": len(paths), "sha256": chain.hex()})),
          file=sink, flush=True)


if __name__ == "__main__":
    index(sys.stdin, sys.stdout)
