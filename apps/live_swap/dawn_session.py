#!/usr/bin/env python3
"""Record a Dawn session like scripts/kagiroi_dawn_record.py, plus one extra step.

`{"op": "memdump", "name": "<file>"}` (last steps only) saves the guest's RAM over QMP (pmemsave)
into the recording directory, in 128 MiB pieces. The guest keeps its /tmp in
memory, so the host can find the live-swap records there afterwards
(`bundle.py extract-records <piece>`), without a guest-to-host channel. The
pieces are large: delete them once the records are out.

Everything else is the recorder's own code (loaded with runpy, not changed).
Development diagnostic only.
"""
from pathlib import Path
import runpy
import sys

ROOT = Path(__file__).resolve().parents[2]
REC = runpy.run_path(str(ROOT / "scripts" / "kagiroi_dawn_record.py"), run_name="kagiroi_dawn_record")
MARK_MS = 7  # a wait no real script uses; stands in for a memdump while compiling
RAM_BASE = 0x40000000
RAM_BYTES = 2048 << 20  # `xtask run --desktop` starts the guest with -m 2048
PIECE = 128 << 20

original_compile, original_record = REC["compile_script"], REC["record"]


def compile_script(raw):
    names = []
    steps = []
    for step in raw.get("steps", []):
        if isinstance(step, dict) and step.get("op") == "memdump":
            name = step.get("name")
            REC["require"](isinstance(name, str) and name.isidentifier(), "memdump_name")
            names.append(name)
            steps.append({"op": "wait", "ms": MARK_MS})
        else:
            REC["require"](not (isinstance(step, dict) and step.get("op") == "wait"
                                and step.get("ms") == MARK_MS), "wait_7ms_is_reserved")
            steps.append(step)
    actions = original_compile(dict(raw, steps=steps))
    out = []
    for kind, value in actions:
        if kind == "record" and value == MARK_MS:
            out.append(("memdump", names.pop(0)))
        else:
            out.append((kind, value))
    return out


def record(qmp, actions, out, fps=30, clock=REC["time"].monotonic, sleep=REC["time"].sleep, *, captured=None):
    """The recorder's loop, then the memdump steps (they must come last)."""
    split = next((i for i, (kind, _) in enumerate(actions) if kind == "memdump"), len(actions))
    REC["require"](all(kind == "memdump" for kind, _ in actions[split:]), "memdump_must_be_last")
    rows = original_record(qmp, actions[:split], out, fps, clock, sleep, captured=captured)
    for _, name in actions[split:]:
        for i in range(RAM_BYTES // PIECE):
            target = out / ("%s-%02d.ram" % (name, i))
            qmp.command("pmemsave", val=RAM_BASE + i * PIECE, size=PIECE, filename=str(target))
    return rows


# runpy returns a copy of the recorder's globals; patch the dict its functions use.
LIVE = REC["run_record"].__globals__
LIVE["compile_script"], LIVE["record"] = compile_script, record

if __name__ == "__main__":
    sys.exit(REC["main"](sys.argv[1:]))
