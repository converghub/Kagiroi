#!/usr/bin/python3.11 -I
"""Sampler packaged into an otherwise empty local diagnostic guest."""

import json
import struct
import os
import re
import stat
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from journal import Journal
from probe import ROOT, encode
from scope import (MAX_PER_DIR, MAX_SAMPLES, MAX_TEXT, MEM_FIELDS, PUBLIC, RESERVED,
                   READABLE, STEP_MS, is_command, sample_id, simple)


def text(path):
    fd = os.open(path, os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as stream:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            return None
        data = stream.read(MAX_TEXT + 1)
        if len(data) <= MAX_TEXT and b"\0" not in data:
            return data.decode("utf-8")
    return None


def regular_directory(path):
    # Do not descend through directory aliases.
    while path and path != "/":
        if not stat.S_ISDIR(os.lstat(path).st_mode):
            return False
        path = os.path.dirname(path)
    return True


def inventory(share):
    entries = {"/": {"path": "/", "kind": "directory", "size": None}}
    skipped = []

    def observe(path, body=False):
        status = os.lstat(path)
        if stat.S_ISDIR(status.st_mode):
            entries[path] = {"path": path, "kind": "directory", "size": None}
        elif stat.S_ISREG(status.st_mode):
            row = {"path": path, "kind": "file", "size": status.st_size}
            if body:
                content = text(path)
                if content is not None:
                    row.update(text=content, size=len(content.encode("utf-8")))
            entries[path] = row

    for path in (*PUBLIC, "/etc", "/proc"):
        try:
            if not regular_directory(path):
                skipped.append(path)
                continue
            observe(path)
            if path in PUBLIC:
                names = sorted(n for n in os.listdir(path) if simple(n))
                if len(names) > MAX_PER_DIR:
                    skipped.append(path)
                for name in names[:MAX_PER_DIR]:
                    try:
                        observe(path + "/" + name)
                    except OSError:
                        if path not in skipped:
                            skipped.append(path)
        except OSError:
            if path not in skipped:
                skipped.append(path)
    for path in READABLE:
        try:
            if regular_directory(os.path.dirname(path)):
                observe(path, body={"files", "text"} <= share)
        except (OSError, UnicodeError):
            continue
    return [entries[key] for key in sorted(entries)], skipped


def fields(path, labels):
    try:
        data = text(path) or ""
    except (OSError, UnicodeError):
        return {}
    values = {}
    for line in data.splitlines():
        key, _, value = line.partition(":")
        parts = value.split()
        if key == "Name" and key in labels and simple(value.strip()) and len(value.strip()) <= 15:
            values[key] = value.strip()
        if key == "State" and key in labels and parts and parts[0] in ("R", "S"):
            values[key] = parts[0]
        if (key in labels and key not in ("Name", "State") and parts and re.fullmatch("[0-9]{1,15}", parts[0])
                and (key not in MEM_FIELDS or parts[1:] == ["kB"])):
            values[key] = int(parts[0])
    return values


def numbers(path, limit):
    try:
        values = sorted(int(n) for n in os.listdir(path) if re.fullmatch("[0-9]{1,9}", n))
        return values[:limit]
    except OSError:
        return None


def service_rows(header, rows, returned):
    # ProcStatsSnapshotV1 and ProcStatEntryV1. No addresses or unrestricted
    # process records are copied out of the guest.
    version, slots, active, count, running, truncated, ticks, padding = struct.unpack("<6I2Q", header)
    if (version != 1 or padding or not 0 <= returned == count <= 64
            or active != count + truncated or active > slots or running > active or len(rows) != 64 * 48):
        return None
    result = []
    seen = set()
    for offset in range(0, count * 48, 48):
        pid, state, reserved, cpu, last = struct.unpack_from("<II2xH4xQQ", rows, offset)
        if not pid or pid in seen or reserved or state > 3:
            return None
        seen.add(pid)
        if pid in RESERVED:
            result.append({"pid": pid, "state": state, "cpu_ms": cpu, "last_tick": last})
    return {"rows": result, "truncated": truncated, "scheduler_ticks": ticks}


def services():
    # SYS_EXO_PROC_STATS, existing standard snapshot mode, current permissions.
    import ctypes as C
    query = C.CDLL(None).syscall
    query.restype = C.c_long
    header, rows = C.create_string_buffer(40), C.create_string_buffer(64 * 48)
    count = query(C.c_long(537), C.byref(header), C.byref(rows), C.c_long(64),
                  C.c_long(0), C.c_long(0), C.c_long(0))
    if count < 0:
        return None
    return service_rows(header.raw, rows.raw, count)


def sample(share):
    me = os.getpid()
    details = "processes" in share
    history = "events" in share
    ids = numbers("/proc", 63) if details or history else None
    labels = ("Pid", "Tgid", "PPid", "Threads", "Name", "State") if details else ("Pid",)
    processes = []
    for pid in sorted({me, *(ids or [])}):
        root = "/proc/self" if pid == me else "/proc/" + str(pid)
        row = fields(root + "/status", labels) if details or history else {"Pid": me}
        if row.get("Pid") != pid:
            if pid != me:
                continue
            row = {}
        processes.append({"pid": pid, "parent": row.get("PPid"), "threads": row.get("Threads"),
                      "group": row.get("Tgid"), "name": row.get("Name"), "state": row.get("State")})
    tids = numbers("/proc/self/task", 128) if details else None
    fds = numbers("/proc/self/fd", 128) if details else None
    memory = MEM_FIELDS if "resources" in share else ("MemFree",) if history else ()
    return {
        "observer_pid": me, "tasks": processes, "observer_tids": tids, "observer_fds": fds,
        "memory_kib": fields("/proc/meminfo", memory) if memory else {},
        "services": services() if "services" in share else None,
    }


def add_rows(out, kind, rows):
    # Split on bytes, including multibyte text encoded as JSON escapes.
    part = []
    for row in rows:
        if len(encode(part + [row])) > 3500:
            if part:
                out.add({kind: part})
                part = []
            if len(encode([row])) > 3500:
                # An overlong public file stays a metadata-only entry.
                row = {k: v for k, v in row.items() if k != "text"}
        part.append(row)
    if part:
        out.add({kind: part})


def main():
    machine = os.uname()
    if (machine.sysname, machine.nodename, machine.machine) != ("Linux", "kagiroi", "aarch64"):
        raise RuntimeError("The sampler runs inside the ARM64 appliance")
    with open(ROOT + "/trial.json", "rb") as stream:
        cfg = json.load(stream)
    if not 1 <= cfg["samples"] <= MAX_SAMPLES:
        raise ValueError("sample count")
    start = time.monotonic_ns()
    share = set(cfg["share"])
    files, skipped = inventory(share)
    print("Kagiroi    |    read-only inspection    |    Linux ARM64", flush=True)
    print("Visible entries", len(files), "  commands", sum(is_command(f["path"]) for f in files),
          flush=True)
    with open("/home/abi-report.bin", "xb", buffering=0) as stream:
        root = Journal(stream, cfg["run"])
        for index in range(1, cfg["samples"] + 1):
            if index > 1:
                time.sleep(STEP_MS / 1000)
            out = Journal(stream, sample_id(cfg["run"], index))
            info = sample(share)
            tasks = info.pop("tasks")
            elapsed = (time.monotonic_ns() - start) // 1_000_000
            out.add({"sample": index, "elapsed_ms": elapsed, **info})
            add_rows(out, "tasks", tasks)
            if index == 1:
                out.add({"kernel": machine.release, "partial": skipped})
                add_rows(out, "files", files)
            print("Sample", index, "of", cfg["samples"], "  PID", info["observer_pid"],
                  "  visible tasks", len(tasks), "  free (KiB)", info["memory_kib"].get("MemFree"),
                  flush=True)
            out.close()
            root.add({"sample": index, "chain": out.chain})
        root.close()


if __name__ == "__main__":
    main()
