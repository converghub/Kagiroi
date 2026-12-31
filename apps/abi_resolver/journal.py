"""Fixed-size records recoverable from the trial disk even on an interrupted run."""

import json
import re

from probe import digest, encode

BLOCK = 4096
MAGIC = b"KAGIROI-ABI/1 "


def frame(run, seq, event):
    data = encode([run, seq, event])
    result = MAGIC + digest(data).encode() + b" " + data + b"\n"
    if len(result) > BLOCK:
        raise ValueError("record overflow")
    return result.ljust(BLOCK, b"\0")


class Journal:
    def __init__(self, stream, run):
        self.stream = stream
        self.run = run
        self.seq = 0
        self.chain = ""

    def add(self, event):
        record = frame(self.run, self.seq, event)
        if self.stream.write(record) != BLOCK:
            raise OSError("short trial disk write")
        self.chain = digest(self.chain.encode() + record)
        self.seq += 1

    def close(self):
        self.add({"end": self.chain})


def recover(raw, run):
    if not re.fullmatch("[a-f0-9]{64}", run):
        raise ValueError("bad run ID")
    records = {}
    for match in re.finditer(re.escape(MAGIC), raw):
        block = raw[match.start():match.start() + BLOCK]
        if b'["' + run.encode() + b'",' not in block[:180]:
            continue
        data = block[len(MAGIC) + 65:].split(b"\n", 1)[0]
        nonce, seq, event = json.loads(data)
        if (nonce != run or type(seq) is not int or seq < 0 or seq in records
                or block != frame(run, seq, event)):
            raise ValueError("bad or duplicate record")
        records[seq] = (block, event)
    chain = ""
    result = []
    for i in range(len(records)):
        if i not in records:
            raise ValueError("missing record")
        block, event = records[i]
        if event == {"end": chain} and i == len(records) - 1:
            return result
        chain = digest(chain.encode() + block)
        result.append(event)
    raise ValueError("missing or invalid footer")
