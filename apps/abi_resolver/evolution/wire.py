"""Lossless event transport over the fixed-size trial journal."""
import base64
import json
from probe import encode


def packets(event):
    raw = encode(event)
    if len(raw) <= 3600:
        return [event]
    if len(raw) > 65536:
        raise ValueError("event too large")
    return [{"part": offset, "size": len(raw),
             "chunk": base64.b64encode(raw[offset:offset + 2400]).decode("ascii")}
            for offset in range(0, len(raw), 2400)]


def recover(events):
    it = iter(events)
    for first in it:
        if not isinstance(first, dict):
            raise ValueError("invalid event")
        if "part" not in first:
            if len(encode(first)) > 3600:
                raise ValueError("oversized direct event")
            yield first
            continue
        size = first["size"]
        if type(size) is not int or not 3600 < size <= 65536:
            raise ValueError("bad split event extent")
        parts = [first]
        for _ in range(2400, size, 2400):
            record = next(it, None)
            if not isinstance(record, dict):
                raise ValueError("truncated event")
            parts.append(record)
        if any(not isinstance(p.get("chunk"), str) or len(p["chunk"]) > 3200 for p in parts):
            raise ValueError("bad chunk extent")
        data = b"".join(base64.b64decode(p["chunk"], validate=True) for p in parts)
        event = json.loads(data)
        if not isinstance(event, dict) or encode(parts) != encode(packets(event)):
            raise ValueError("damaged split event")
        yield event
