"""Verify bounded guest records and turn a single boot into a navigable view."""

import base64
import json
import re
import struct
import zlib

from journal import BLOCK, MAGIC, frame, recover
from probe import digest, encode
from scope import (DIAGNOSTIC, MAX_FILES, MAX_PER_DIR, MAX_SAMPLES, MAX_TEXT, MEM_FIELDS, PUBLIC,
                   READABLE, RESERVED, SCHEMA, STATES, SUMMARY, exposed, is_command, sample_id, simple)

MAX_PROC_VALUE = 10**15 - 1  # Decimal fields accepted by guest.fields().
MAX_PROC_ENTRY = 10**9 - 1   # Numeric names accepted by guest.numbers().


def require(ok):
    if not ok:
        raise ValueError("invalid guest observation")


def number(n, low=0, high=(1 << 53) - 1):
    return type(n) is int and low <= n <= high


def values(items, limit):
    if items is not None:
        require(type(items) is list and len(items) <= limit
                and all(number(i, high=MAX_PROC_ENTRY) for i in items))
        require(items == sorted(set(items)))
    return items


def screen_of(raw):
    """Losslessly encode an unscaled 1280 x 720 diagnostic RGB frame for MCP."""
    if raw is None:
        return None
    width, height = 1280, 720
    stride = width * 3
    require(type(raw) is bytes and len(raw) == stride * height)

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    rows = b"".join(b"\0" + raw[i:i + stride] for i in range(0, len(raw), stride))
    png = (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
           + chunk(b"IDAT", zlib.compress(rows, level=4)) + chunk(b"IEND", b""))
    return {"mimeType": "image/png", "width": width, "height": height, "sha256": digest(png),
            "data": base64.b64encode(png).decode("ascii")}


def validate_files(files):
    require(type(files) is list and 0 < len(files) <= MAX_FILES)
    known = set()
    children = dict.fromkeys(PUBLIC, 0)
    for item in files:
        require(type(item) is dict)
        path = item["path"]
        require(isinstance(path, str) and exposed(path) and path not in known)
        require(item.keys() in ({"path", "kind", "size"}, {"path", "kind", "size", "text"}))
        parent = path.rpartition("/")[0] or "/"
        if path != "/":
            require(parent in known)
        if parent == "/":
            require(item["kind"] == "directory")
        # Fixed probe paths can be sampled even when their parent's list is truncated.
        if parent in PUBLIC and path not in PUBLIC and path not in READABLE:
            children[parent] += 1
            require(children[parent] <= MAX_PER_DIR)
        if item["kind"] == "directory":
            require(item["size"] is None and "text" not in item)
            known.add(path)
        else:
            require(item["kind"] == "file" and number(item["size"], high=(1 << 63) - 1))
        if "text" in item:
            data = item["text"]
            require(path in READABLE and isinstance(data, str) and "\0" not in data)
            require(len(data.encode("utf-8")) == item["size"] <= MAX_TEXT)
            require(len(encode([item])) <= 3500)  # guest.add_rows drops longer bodies.
    paths = [f["path"] for f in files]
    require("/" in known and paths == sorted(set(paths)))


def groups(raw, session, count, finished):
    """Each sample has an independent hash chain. The root commits their order."""
    require(isinstance(session, str) and re.fullmatch("[0-9a-f]{64}", session))
    require(number(count, 1, MAX_SAMPLES))
    ids = [sample_id(session, i) for i in range(1, count + 1)]
    groups = {s.encode(): bytearray() for s in [session, *ids]}
    for m in re.finditer(re.escape(MAGIC), raw):
        block = raw[m.start():m.start() + BLOCK]
        at = len(MAGIC) + 67
        key = block[at:at + 64]
        if key in groups:
            buf = groups[key]
            require(len(buf) < 1024 * BLOCK)
            buf.extend(block)
    root = groups[session.encode()]
    if finished:
        proofs = recover(bytes(root), session)
        require(len(proofs) == count)
    result = []
    for i, key in enumerate(ids, 1):
        data = groups[key.encode()]
        if not finished and not data:
            break
        if not finished and b'{"end":' not in data:
            break
        events = recover(bytes(data), key)
        require(events and len(data) == (len(events) + 1) * BLOCK)
        if finished:
            chain = ""
            for seq, row in enumerate(events):
                chain = digest(chain.encode() + frame(key, seq, row))
            chain = digest(chain.encode() + frame(key, len(events), {"end": chain}))
            require(encode(proofs[i - 1]) == encode({"sample": i, "chain": chain}))
        result.append(events)
    return result


def service_section(stats, *, projected=False):
    """The guest provides numeric states. Only fixed labels may reach the client."""
    if stats is None:
        return {}
    fields = {"rows", "truncated", "scheduler_ticks"}
    if projected:
        fields.add("source")
    require(type(stats) is dict and stats.keys() == fields)
    require(number(stats["truncated"], high=(1 << 32) - 1) and number(stats["scheduler_ticks"]))
    rows = stats["rows"]
    require(type(rows) is list and len(rows) <= len(RESERVED))
    result = []
    seen = set()
    for row in rows:
        fields = {"pid", "state", "cpu_ms", "last_tick"}
        if projected:
            fields.add("service")
        require(type(row) is dict and row.keys() == fields)
        pid = row["pid"]
        require(number(pid) and pid in RESERVED and pid not in seen)
        state = row["state"]
        if projected:
            require(state in STATES)
        else:
            require(number(state, high=len(STATES) - 1))
            state = STATES[state]
        require(number(row["cpu_ms"]) and number(row["last_tick"]))
        seen.add(pid)
        result.append({**row, "service": RESERVED[pid], "state": state})
    source = "ProcStatsSnapshotV1, reserved PIDs only. Scheduler state, no health verdict."
    return {"services": {**stats, "rows": result, "source": source}}


def check_kernel(kernel, partial):
    require(type(kernel) is str and len(kernel) <= 64
            and re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+-kagiroi", kernel))
    require(type(partial) is list
            and partial == [path for path in (*PUBLIC, "/etc", "/proc") if path in partial])


def check_sample(item):
    require(number(item["sample"], 1, MAX_SAMPLES) and number(item["elapsed_ms"]))
    pid = item["observer_pid"]
    require(number(pid, 1, (1 << 31) - 1))
    values(item["observer_fds"], 128)
    values(item["observer_tids"], 128)
    memory = item["memory_kib"]
    require(type(memory) is dict and memory.keys() <= set(MEM_FIELDS))
    require(all(number(v, high=MAX_PROC_VALUE) for v in memory.values()))
    tasks = item["tasks"]
    require(type(tasks) is list and 1 <= len(tasks) <= 64)
    for task in tasks:
        require(type(task) is dict
                and task.keys() == {"pid", "parent", "threads", "name", "group", "state"})
        limit = pid if task["pid"] == pid else MAX_PROC_ENTRY
        require(number(task["pid"], 1, limit) and task["state"] in (None, "S", "R"))
        require(task["name"] is None or simple(task["name"]) and len(task["name"]) <= 15)
        require(task["group"] is None or number(task["group"], 1, MAX_PROC_VALUE))
        require(task["parent"] is None or number(task["parent"], 0, MAX_PROC_VALUE))
        require(task["threads"] is None or number(task["threads"], 1, (1 << 32) - 1))
    ids = [x["pid"] for x in tasks]
    require(ids == sorted(set(ids)) and pid in ids)


def unpack(batches):
    samples, files = [], []
    kernel = None
    require(1 <= len(batches) <= MAX_SAMPLES)
    for i, batch in enumerate(batches, 1):
        item, *items = batch
        require(item.keys() == {"sample", "elapsed_ms", "observer_pid", "memory_kib",
                                 "observer_tids", "observer_fds", "services"})
        service_section(item["services"])
        tasks = []
        for row in items:
            if row.keys() == {"tasks"}:
                require(type(row["tasks"]) is list and (i > 1 or kernel is None))
                tasks.extend(row["tasks"])
            elif row.keys() == {"kernel", "partial"}:
                require(i == 1 and kernel is None)
                kernel = row["kernel"]
                partial = row["partial"]
                check_kernel(kernel, partial)
            else:
                require(i == 1 and kernel and row.keys() == {"files"} and type(row["files"]) is list)
                files.extend(row["files"])
        current = {**item, "tasks": tasks}
        check_sample(current)
        require(current["sample"] == i)
        if samples:
            require(current["elapsed_ms"] >= samples[-1]["elapsed_ms"])
            require(current["observer_pid"] == samples[0]["observer_pid"])
        samples.append(current)
    require(samples and kernel)
    validate_files(files)
    return kernel, partial, files, samples


def applications(files):
    return sorted(set(f["path"].rsplit("/", 1)[-1] for f in files
                      if f["kind"] == "file" and is_command(f["path"])))


def present(session, batches, screen, *, finished):
    kernel, partial, files, samples = unpack(batches)
    current = samples[-1]
    return project(session, kernel, partial, files, current, [event(s) for s in samples],
                   service_section(current["services"]), screen, finished)


def event(sample):
    return {"sample": sample["sample"], "elapsed_ms": sample["elapsed_ms"],
            "processes_visible": len(sample["tasks"]), "free_kib": sample["memory_kib"].get("MemFree")}


def project(session, kernel, partial, files, current, events, services, screen, finished):
    """Single public shape for both the recorder and the attachment verifier."""
    number_seen = current["sample"]
    commands = applications(files)
    # Treat syscalls, file listings and the display as samples at different instants.
    # Only the final frame is frozen. A saved revision follows all live revisions.
    overview = {"system": "Kagiroi", "architecture": "aarch64", "kernel": kernel,
                "scope": "Disposable, network-disabled guest. Observer-visible subset only.",
                "samples": number_seen, "observer_pid": current["observer_pid"],
                "entries": len(files), "commands": len(commands),
                "partial_or_unavailable": partial, "has_screen": screen is not None}
    return {
        "schema": SCHEMA, "session": session, "elapsed_ms": current["elapsed_ms"],
        "sequence": number_seen + int(finished), "mode": "saved" if finished else "sampling",
        "sections": {
            "overview": overview,
            **services,
            "processes": {
                "scope": "PID entries visible to this guest process. Up to 64 tasks, 128 TIDs and FDs.",
                "tasks": current["tasks"], "observer_fds": current["observer_fds"],
                "observer_tids": current["observer_tids"],
            },
            "applications": {"source": "Regular file names in /bin and /usr/bin, launch untested.",
                             "commands": commands},
            "resources": {"memory_kib": current["memory_kib"]}, "events": events,
        },
        "screen": screen, "files": files, **DIAGNOSTIC,
    }


def parse_view(raw, policy, *, saved):
    """Rebuild all labels, counts and derived sections before releasing a revision."""
    view = json.loads(raw)
    require(type(view) is dict and type(view["sections"]) is dict)
    sections = view["sections"]
    overview = sections["overview"]
    require(type(overview) is dict)
    screen, files = view["screen"], view["files"]
    require((screen is not None) is policy["screen"] and overview["has_screen"] is policy["screen"])
    validate_files(files)
    kernel, partial = overview["kernel"], overview["partial_or_unavailable"]
    check_kernel(kernel, partial)
    proc = sections["processes"]
    require(type(proc) is dict and type(sections["resources"]) is dict)
    current = {
        "sample": overview["samples"], "elapsed_ms": view["elapsed_ms"],
        "observer_pid": overview["observer_pid"], "tasks": proc["tasks"],
        "observer_fds": proc["observer_fds"], "observer_tids": proc["observer_tids"],
        "memory_kib": sections["resources"]["memory_kib"],
    }
    check_sample(current)
    require(current["sample"] <= policy["samples"])
    require(current["sample"] == policy["samples"] if saved else policy["follow"] is True)
    events = sections["events"]
    require(type(events) is list and len(events) == current["sample"])
    last = 0
    for i, row in enumerate(events, 1):
        require(type(row) is dict
                and row.keys() == {"sample", "elapsed_ms", "processes_visible", "free_kib"})
        require(number(row["sample"], i, i) and number(row["elapsed_ms"], last))
        require(number(row["processes_visible"], 1, 64))
        require(row["free_kib"] is None or number(row["free_kib"], high=MAX_PROC_VALUE))
        last = row["elapsed_ms"]
    require(events[-1] == event(current))
    services = service_section(sections.get("services"), projected=True)
    expected = project(policy["session"], kernel, partial, files, current, events, services, screen, saved)
    # Match the exact JSON representation so integer, float and boolean labels cannot alias.
    require(raw == encode(expected))
    return expected


def summary(view):
    """Build the small typed projection allowed at the invited resident API."""
    require(view["mode"] == "saved")
    sections = view["sections"]
    overview = sections["overview"]
    proc = sections["processes"]
    observer = next(t for t in proc["tasks"] if t["pid"] == overview["observer_pid"])
    memory = sections["resources"]["memory_kib"]
    fds = proc["observer_fds"]
    return {
        **{k: view[k] for k in ("session", "sequence", "elapsed_ms", "mode")},
        **{k: overview[k] for k in ("architecture", "observer_pid", "samples")},
        "schema": SUMMARY, "threads": observer["threads"],
        "open_fds": len(fds) if fds is not None and len(fds) < 128 else None,
        "mem_total_kib": memory.get("MemTotal"), "mem_available_kib": memory.get("MemAvailable"),
        "files": sum(f["kind"] == "file" for f in view["files"]),
        "directories": sum(f["kind"] == "directory" for f in view["files"]),
        "commands": applications(view["files"])[:128], "view_sha256": digest(encode(view)),
        **DIAGNOSTIC,
    }
