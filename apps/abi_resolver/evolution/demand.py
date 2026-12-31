"""Choose the next strictly larger supply from bounded libOS observations.

The selector accepts provider identities and requests only. Executable names
of the original workload, arguments, expected answers and process output
are deliberately absent. A guest record is untrusted evidence, never a
request to fetch something or a grant to install it.
"""
import base64
import os
import re
import struct

from elf import soname
from probe import ROOT, digest, encode
from evolution import resources

LOG = "/tmp/abi-demand"
WIDTH = 264
MAX_ROWS = 256
PART = 96 * WIDTH
MAGIC = b"KDM\x01"
KINDS = ("start", "data", "tools", "enosys", "unsupported")
READ = (48, 56, 79, 291, 439)
LOOKUP = (48, 79, 221, 281, 291, 439)
MAX_ROUNDS = 8


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value) is not None


def catalog(available, active):
    """Bind each slot to exactly one content digest and package origin."""
    for group in (available, active):
        require(type(group) is dict and set(group) == {"tools", "data"}
                and all(type(v) is dict for v in group.values()), "wrong resource kinds")
    names = set()
    require(len(available["tools"]) <= 2048 and len(active["tools"]) <= 32, "tool budget exceeded")
    for name, value in available["tools"].items():
        require(isinstance(name, str) and soname(name) == name and name.lower() not in names
                and type(value) is dict and set(value) == {"sha256", "package"}
                and all(sha(v) for v in value.values()), "bad tool supply")
        names.add(name.lower())
    if available["data"]:
        resources.validate(available["data"])
    for family, items in active.items():
        for name, item in items.items():
            require(name in available[family] and encode(available[family][name]) == encode(item),
                    "changed or withdrawn active provider")


def decode(raw):
    require(isinstance(raw, bytes) and 0 < len(raw) <= WIDTH * MAX_ROWS
            and len(raw) % WIDTH == 0, "invalid demand log extent")
    require(raw[:WIDTH] == MAGIC + bytes(WIDTH-4), "missing demand recorder")
    for pos in range(0, len(raw), WIDTH):
        magic, nr, kind, size = struct.unpack_from("<4sHBB", raw, pos)
        require(not (magic == MAGIC and kind == 5 and nr == 0 and size == 0),
                "vfork observation capacity exceeded")
        require(magic == MAGIC and kind < len(KINDS)
                and not any(raw[pos+8+size:pos+WIDTH]), "bad demand record")
        name = raw[pos+8:pos+8+size].decode("ascii")
        if kind == 0:
            require(not nr and not size, "bad image start")
        elif kind == 1:
            require(nr in READ and 0 < size <= 224 and all(
                re.fullmatch(r"[A-Za-z0-9_+\-][A-Za-z0-9_+.\-]*", s) for s in name.split("/")),
                "bad data observation")
        elif kind == 2:
            require(nr in LOOKUP and soname(name) == name, "bad command observation")
        else:
            require(not size, "unsupported operation carried a path")
        yield KINDS[kind], nr, name


def choose(available, active, raw):
    catalog(available, active)
    add = {"tools": {}, "data": {}}
    gaps = {"enosys": set(), "unsupported": set()}
    requested, images = set(), 0
    exec_misses = set()
    for kind, nr, name in decode(raw):
        if kind == "start":
            images += 1
        elif kind in gaps:
            gaps[kind].add(nr)
        else:
            if kind == "tools" and nr in (221, 281):
                exec_misses.add(name)
            requested.add((kind, name))
            if name in available[kind] and name not in active[kind]:
                add[kind][name] = available[kind][name]
    proposal = {k: {**active[k], **add[k]} for k in active}
    catalog(available, proposal)
    return {"step": digest(encode({"available": available, "active": active, "trace": digest(raw)})),
            "observed_images": images, "add": add, "selected": proposal,
            "requested": [list(a) for a in sorted(requested)],
            "failed_exec": sorted(exec_misses),
            "unavailable": [[k, n] for k, n in sorted(requested) if n not in available[k]],
            "operations": {k: sorted(v) for k, v in gaps.items()}}


def binding(cfg):
    hints = cfg["discovery"]
    require(cfg.get("role") == "execute" and cfg.get("fallback") is True
            and type(hints) is dict and set(hints) == {"round", "parent", "available", "active"}
            and type(hints["round"]) is int and 0 <= hints["round"] < MAX_ROUNDS
            and sha(hints["parent"]), "invalid discovery launch")
    offered, selected = hints["available"], hints["active"]
    catalog(offered, selected)
    require(cfg.get("tools", {}) == {n: v["sha256"] for n, v in selected["tools"].items()}
            and encode(cfg.get("data", {}).get("files", {})) == encode(selected["data"]),
            "active set does not describe the execution")
    return offered, selected


def begin(cfg, env):
    require(__file__ == ROOT + "/evolution/demand.py" and
            tuple(os.uname()[i] for i in (0, 1, 2, 4)) == ("Linux", "kagiroi", "6.1.0-kagiroi", "aarch64"),
            "expected a disposable Kagiroi guest")
    binding(cfg)
    # Hold the pre-created inode. A path replacement by a child cannot
    # direct the reader to another file.
    env["KAGIROI_ABI_DEMAND"] = "v1"
    return open(LOG, "x+b", buffering=0)


def decision(cfg, raw):
    available, active = binding(cfg)
    choice = choose(available, active, raw)
    event = {"event": "demand-choice", "answer": digest(encode(choice)),
             "parent": cfg["discovery"]["parent"], "step": choice["step"],
             "effect_class": "propose_offline_inputs",
             "authorization_mode": "explicit_pinned_archives",
             "scope": "next_disposable_trial", "evidence_root": "/home/abi-report.bin",
             "rollback": "discard_trial_preserve_parent"}
    return choice, event


def send(io, cfg, stream):
    stream.seek(0)
    raw = stream.read(WIDTH*MAX_ROWS+1)
    _, answer = decision(cfg, raw)
    for at in range(0, len(raw), PART):
        io.expect({"event": "demand-log", "offset": at, "size": len(raw),
                   "bytes": base64.b64encode(raw[at:at+PART]).decode()})
    io.expect(answer)


def receive(io, cfg):
    raw = bytearray()
    size = None
    while size is None or len(raw) < size:
        event = io.take()
        if size is None:
            size = event.get("size")
            require(type(size) is int and 0 < size <= WIDTH*MAX_ROWS, "wrong demand log size")
        piece = base64.b64decode(event.get("bytes", ""), validate=True)
        require(len(piece) == min(PART, size-len(raw)) and encode(event) == encode({
            "event": "demand-log", "offset": len(raw), "size": size,
            "bytes": base64.b64encode(piece).decode()}), "changed demand log")
        raw.extend(piece)
    choice, event = decision(cfg, bytes(raw))
    io.expect(event)
    return choice
