"""Disk and acknowledged input checks for offline desktop recovery."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import time


def require(ok, message):
    if not ok:
        raise ValueError(message)


def drive(out, *, seed_disk=None):
    disk = out / "desktop.qcow2"
    require(not disk.exists() and not disk.is_symlink(), "occupied checkpoint disk")
    if seed_disk is None:
        subprocess.run(["qemu-img", "create", "-f", "qcow2", str(disk), "8M"], check=True, timeout=15)
    else:
        require(len(seed_disk) == _DISK_BYTES, "invalid checkpoint volume")
        with tempfile.NamedTemporaryFile(dir=out) as seed:
            seed.write(seed_disk)
            seed.flush()
            subprocess.run(["qemu-img", "convert", "-f", "raw", "-O", "qcow2", seed.name,
                            str(disk)], check=True, timeout=15)
    return ["-blockdev", "driver=file,node-name=desk-file,filename=" + str(disk),
            "-blockdev", "driver=qcow2,node-name=desktop-disk,file=desk-file"]


_DISK_BYTES = 8 << 20
_DAWN = runpy.run_path(str(Path(__file__).with_name("kagiroi_dawn_record.py")))


def _sha(data):
    return hashlib.sha256(data).hexdigest()


def _line(row):
    return json.dumps(row, sort_keys=True, separators=(",", ":"), allow_nan=False).encode() + b"\n"


def _sync(directory):
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def _indices(value):
    require(type(value) is list and len(value) == 2
            and all(type(n) is int and 0 <= n < 65536 for n in value), "bad virtio indices")
    return value


def _next(used, events):
    require(type(events) is list and 1 <= len(events) < 65535, "invalid input batch")
    device = 0 if events[0]["type"] == "key" else 1
    allowed = ("key",) if device == 0 else ("btn", "rel")
    require(all(e["type"] in allowed and type(e["data"]) is dict for e in events),
            "mixed or unknown input device")
    for e in events:
        data = e["data"]
        require(set(e) == {"type", "data"}, "unexpected input fields")
        if e["type"] == "key":
            key = data["key"]
            require(set(data) == {"key","down"} and type(data["down"]) is bool
                    and set(key) == {"type","data"} and key["type"] == "qcode"
                    and type(key["data"]) is str and key["data"].isascii()
                    and key["data"].replace("_","").isalnum(), "bad keyboard report")
        elif e["type"] == "btn":
            require(set(data) == {"button","down"} and type(data["down"]) is bool
                    and data["button"] in ("left","middle","right","wheel-up","wheel-down"),
                    "bad pointer report")
        else:
            require(set(data) == {"axis","value"} and data["axis"] in ("x","y")
                    and type(data["value"]) is int and -32768 <= data["value"] <= 32767,
                    "bad pointer motion")
    after = _indices(used).copy()
    after[device] = (after[device] + len(events) + 1) & 65535  # includes SYN_REPORT
    return after


def _reports(path, proof, index):
    """Only complete, acknowledged reports from this checkpoint are eligible."""
    raw = path.read_bytes()
    lines = raw.splitlines(keepends=True)
    require(_sha(raw) == proof["log_sha256"] and type(proof["count"]) is int
            and len(lines) == proof["count"] * 2 and type(proof["epoch"]) is int
            and proof["epoch"] == index, "invalid input journal")
    used = _indices(proof["saved"])
    reports = []
    previous = proof["opened_ns"]
    require(type(previous) is int and previous > 0, "missing save time")
    for seq in range(proof["count"]):
        line, ack = lines[2*seq:2*seq+2]
        row = json.loads(line)
        events, issued = row["events"], row["issued_ns"]
        require(type(issued) is int and issued >= previous
                and line == _line(dict(epoch=index, seq=seq, issued_ns=issued,
                                       before=used, events=events)), "out-of-order report")
        used = _next(used, events)
        previous = json.loads(ack)["accepted_ns"]
        require(type(previous) is int and previous >= issued
                and ack == _line(dict(ack=seq, after=used, accepted_ns=previous)),
                "missing input delivery")
        reports.append(dict(**row, after=used, accepted_ns=previous))
    require(_indices(proof["fault"]) == used and type(proof["frozen_ns"]) is int
            and previous <= proof["frozen_ns"], "unrecorded input before restore")
    return reports


def verify_io(entry_io, out, index):
    directory = out / f"io-{index}"
    rows = _reports(directory / "reports.jsonl", entry_io, index)
    for stage, key in (("before", "before_sha256"), ("restored", "before_sha256"),
                       ("fault", "disk_sha256"), ("replayed", "disk_sha256")):
        disk = (directory / f"{stage}.raw").read_bytes()
        require(len(disk) == _DISK_BYTES and _sha(disk) == entry_io[key],
                "disk image differs at " + stage)
    require(_indices(entry_io["restored"]) == entry_io["saved"]
            and _indices(entry_io["replayed"]) == entry_io["fault"]
            and len(entry_io["deliveries"]) == len(rows), "incomplete replay")
    last = entry_io["restored_ns"]
    require(type(last) is int and last > entry_io["frozen_ns"], "restore out of order")
    for seq, (row, delivery) in enumerate(zip(rows, entry_io["deliveries"], strict=True)):
        start, end = delivery["issued_ns"], delivery["accepted_ns"]
        gap = row["issued_ns"] - rows[seq - 1]["accepted_ns"] if seq else 0
        require(type(start) is int and type(end) is int and end >= start >= last + gap
                and _line(delivery) == _line(dict(seq=seq, issued_ns=start, accepted_ns=end,
                    before=row["before"], after=row["after"], sha256=_sha(_line(row["events"])))),
                "changed input replay")
        last = end
    return dict(count=len(rows), disk_sha256=entry_io["disk_sha256"],
                log_sha256=entry_io["log_sha256"], events=[row["events"] for row in rows])


class Journal(_DAWN["Qmp"]):
    """One private, offline guest. Never observe host keystrokes.

    Only QMP reports supplied here can be repeated. Native window input is
    detected by queue progress and blocks a destructive rewind. The frozen
    disk survives independently even if a replay fails or diverges.
    """
    def __init__(self, out, request):
        self.out = out
        self.command = request
        self.phase = "idle"

    def _queues(self):
        return _indices([self.used(_DAWN["KEYBOARD"]), self.used(_DAWN["POINTER"])])

    def _disk(self):
        # QMP stop drains and flushes block I/O. Never use force-share on
        # the active disk while a CPU can still issue writes.
        require(self.command("query-status")["status"] == "paused", "disk not quiescent")
        with tempfile.TemporaryDirectory(dir=self.directory) as tmp:
            path = Path(tmp) / "snapshot.raw"
            subprocess.run(["qemu-img", "convert", "-U", "-f", "qcow2", "-O", "raw",
                            str(self.out / "desktop.qcow2"), str(path)], check=True, timeout=15)
            require(path.stat().st_size == _DISK_BYTES
                    and self.command("query-status")["status"] == "paused", "wrong disk extent")
            return path.read_bytes()

    def _retain(self, stage, data):
        with (self.directory / f"{stage}.raw").open("xb") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        _sync(self.directory)
        return _sha(data)

    def begin(self, index):
        require(self.phase in ("idle", "open"), "incomplete prior recovery")
        self.directory = self.out / f"io-{index}"
        self.directory.mkdir(mode=0o700)
        _sync(self.out)
        self.path = self.directory / "reports.jsonl"
        self.path.touch(mode=0o600, exist_ok=False)
        self.digest = hashlib.sha256()
        self.used_at_ack = self._queues()
        self.untracked = False
        self.proof = dict(epoch=index, count=0, saved=self.used_at_ack,
                          before_sha256=self._retain("before", self._disk()))
        self.phase = "open"

    def opened(self):
        self.proof["opened_ns"] = time.monotonic_ns()

    def _append(self, row):
        data = _line(row)
        with self.path.open("ab") as f:
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        self.digest.update(data)

    def send(self, events):
        if self.phase == "idle":
            return super().send(events)
        require(self.phase == "open", "recovery in progress")
        before, seq = self._queues(), self.proof["count"]
        require(before == self.used_at_ack, "unexpected input before report")
        expected = _next(before, events)
        self.phase = "pending"
        self._append(dict(epoch=self.proof["epoch"], seq=seq, issued_ns=time.monotonic_ns(),
                          before=before, events=events))
        super().send(events)
        after = self._queues()
        require(after == expected, f"unconfirmed report: {before} -> {after}, expected {expected}")
        self._append(dict(ack=seq, accepted_ns=time.monotonic_ns(), after=after))
        self.used_at_ack = after
        self.proof["count"] += 1
        self.phase = "open"

    def observe(self):
        if self.phase == "open" and self._queues() != self.used_at_ack:
            self.untracked = True

    def restored(self, index):
        require(self.phase == "frozen" and self.proof["epoch"] == index, "unexpected restore")
        self.proof["restored"] = self._queues()
        require(self._retain("restored", self._disk()) == self.proof["before_sha256"]
                and self.proof["restored"] == self.proof["saved"], "wrong checkpoint devices")
        self.proof["restored_ns"] = time.monotonic_ns()
        self.phase = "restored"

    def replay(self, index):
        require(self.phase == "restored" and self.proof["epoch"] == index, "duplicate replay")
        self.phase = "replaying"
        deliveries = []
        for n, row in enumerate(self.rows):
            if n:
                time.sleep((row["issued_ns"] - self.rows[n-1]["accepted_ns"]) / 1e9)
            before = self._queues()
            require(before == row["before"], "replay input race")
            start = time.monotonic_ns()
            super().send(row["events"])
            after = self._queues()
            require(after == row["after"], "replay acknowledgement mismatch")
            deliveries.append(dict(seq=n, before=before, after=after, issued_ns=start,
                                   accepted_ns=time.monotonic_ns(), sha256=_sha(_line(row["events"]))))
        # A storage reply can follow the last accepted key. Keep the failed
        # image intact and give the restored desktop time to complete its I/O.
        deadline = time.monotonic() + 10
        while True:
            time.sleep(.15)
            self.command("stop")
            disk = self._disk()
            if _sha(disk) == self.proof["disk_sha256"] or time.monotonic() >= deadline:
                break
            self.command("cont")
        self._retain("replayed", disk)
        self.proof.update(replayed=self._queues(), deliveries=deliveries)
        verify_io(self.proof, self.out, index)
        self.phase = "idle"
        self.command("cont")
        return self.proof


def _job(task, index):
    require(task in ("save", "load"), "invalid snapshot operation")
    return ("snapshot-load" if task == "load" else "snapshot-save",
            {"job-id": f"watch-{task}-{index}", "tag": f"before-{index}",
             "vmstate": "desktop-disk", "devices": ["desktop-disk"]})


def checkpoint(request, task, index, *, prelaunch=False):
    """A stopped VM with its sole writable disk in the snapshot.

    A replacement QEMU launched with -S must stay in prelaunch throughout
    the load. In-place operations still require an explicitly paused VM.
    """
    require(not prelaunch or task == "load", "prelaunch is load-only")
    stopped = "prelaunch" if prelaunch else "paused"
    started = time.monotonic_ns()
    command, args = _job(task, index)
    name = args["job-id"]
    require(request("query-status")["status"] == stopped, "unfrozen VM")
    request(command, **args)
    while True:
        jobs = [job for job in request("query-jobs") if job["id"] == name]
        require(len(jobs) == 1 and jobs[0]["type"] == command and "error" not in jobs[0],
                f"checkpoint failed {jobs}")
        if jobs[0]["status"] == "concluded":
            break
        require(time.monotonic_ns() - started < 20_000_000_000, "checkpoint timeout")
        time.sleep(.02)
    request("job-dismiss", id=name)
    require(request("query-status")["status"] == stopped, "snapshot resumed without validation")
    return dict(command=command, args=args, job=jobs[0], duration_ns=time.monotonic_ns()-started)


def verify_job(job, task, i):
    command, args = _job(task, i)
    observed = job["job"]
    require(job["command"] == command and job["duration_ns"] > 0
            and job["args"] == args
            and observed["id"] == args["job-id"] and observed["type"] == command
            and observed["status"] == "concluded" and "error" not in observed
            and observed["current-progress"] == observed["total-progress"] > 0,
            "missing completed snapshot")
