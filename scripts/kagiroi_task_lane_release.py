#!/usr/bin/env python3
"""Request the release of a held Task lane retirement (#160 E11a).

A Task's lane retirement held with `retry: operator` or `retry: none`, or
stopped at its cap of stalled attempts, is released here once its records
were saved and its cause was checked (docs/ops/runbooks/workflow-gates.md,
Storage Lifecycle).  A completion the runtime invalidated for
re-verification (`by: invalidation`, §32.5) is such a hold: its original is
kept, and the attempt after the release plans the lane afresh.  An open attempt without its completion (the runtime
could not complete it) may be released too.

Under the Task's run lock this appends one `operator_release` line with
`phase: intent` to the Task's archive chain: the attempt released, the hold
it was under, the reason, who released it, and under which authority
(`authorization_mode: operator_release`).  Nothing else is written, moved or
removed here.  The next maintenance pass carries the release out under the
same lock with the runtime's own validation: it archives the open attempt
(as it is when its completion validates; otherwise with the reason it does
not, its tail and baseline carried on), seals it in the chain, leaves the
work of a child whose end is not confirmed where it is, and closes the
release with a `done` line.  A fresh attempt then starts from the released
one's tail and baseline with its counts at zero.

With `--restart-chain` (a chain that is truncated, removed or does not
verify, or an archive from before #160 E11a that does not validate), the
chain is started anew: the old chain is kept as
`lane-sweep-archive-chain.<sha256>.jsonl`, and the first line of the new one
is this release, with the old chain's digest and length.

Records are diagnostic (`acceptance_eligible: false`); a release is an
operator action, never acceptance or release proof.
"""

import argparse
import errno
import fcntl
import hashlib
import json
import os
from pathlib import Path
import pwd
import stat
import time
import unicodedata

INTENT = "lane-sweep-attempt.json"
SIDECAR = "lane-sweep.json"
CHAIN = "lane-sweep-archive-chain.jsonl"
CHAIN_SCHEMA = "kagiroi.task.lane_maintenance_archive_chain.v1"
FLAGS = {"acceptance_eligible": False, "release_proof": False, "direct_merge": False}
MAX_REASON = 512
MAX_RECORD = 8 << 20


class ReleaseError(RuntimeError):
    pass


def read(path):
    """A record, at most `MAX_RECORD` bytes."""
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    with os.fdopen(descriptor, "rb") as stream:
        data = stream.read(MAX_RECORD + 1)
    if len(data) > MAX_RECORD:
        raise ReleaseError("record_too_large:" + Path(path).name)
    return data


def fsync_directory(directory):
    descriptor = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def referenced(directory, item):
    """The JSON of an archived file, checked against its reference."""
    data = read(directory / item["name"])
    if hashlib.sha256(data).hexdigest() != item.get("sha256") or len(data) != item.get("bytes"):
        raise ReleaseError("archive_reference_mismatch:" + item["name"])
    return json.loads(data)


def chain_lines(directory):
    """The complete lines of the chain, each checked against the one before,
    and the length they take (a last line without its newline is cut)."""
    path = directory / CHAIN
    if not path.exists():
        return [], 0, None
    data = read(path)
    end = data.rfind(b"\n") + 1
    lines, previous = [], None
    for raw in data[:end].split(b"\n")[:-1]:
        line = json.loads(raw)
        prev = None if previous is None else hashlib.sha256(previous).hexdigest()
        if (line.get("schema") != CHAIN_SCHEMA or line.get("seq") != len(lines) + 1
                or line.get("prev") != prev):
            raise ReleaseError("archive_chain_invalid")
        lines.append(line)
        previous = raw
    return lines, end, previous


def write_all(descriptor, data):
    """Writes every byte or raises (#160 E11a §32.4, P2-2): `os.write` may
    write part of what it was given; the rest is written again, and a write
    that makes no progress is a failure, as is an error part way."""
    view = memoryview(data)
    while view:
        written = os.write(descriptor, view)
        if written <= 0:
            raise OSError(errno.EIO, "write made no progress")
        view = view[written:]


def append(directory, line):
    path = directory / CHAIN
    lines, end, previous = chain_lines(directory)
    line = {"schema": CHAIN_SCHEMA, "seq": len(lines) + 1, **line,
            "prev": None if previous is None else hashlib.sha256(previous).hexdigest()}
    data = json.dumps(line, separators=(",", ":")).encode() + b"\n"
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        os.ftruncate(descriptor, end)
        os.lseek(descriptor, end, os.SEEK_SET)
        try:
            write_all(descriptor, data)
        except BaseException:
            # The line is not requested: what of it was written is taken
            # back (best effort; a torn last line is cut by every reader).
            try:
                os.ftruncate(descriptor, end)
            except OSError:
                pass
            raise
        os.fsync(descriptor)
    finally:
        os.close(descriptor)
    fsync_directory(directory)
    return line


def held(done, intent):
    """The hold an attempt's completion is under; anything else is refused."""
    retry = done.get("retry")
    cap = (intent.get("policy") or {}).get("stalled_attempt_cap")
    stalled = done.get("stalled_attempts")
    exhausted = isinstance(cap, int) and isinstance(stalled, int) and stalled >= cap
    if done.get("status") != "kept" or not (retry in ("operator", "none") or exhausted):
        raise ReleaseError("attempt_not_held")
    hold = {"retry": retry, "reason": done.get("reason"), "stalled_attempts": stalled}
    # #160 E11a §32.5 (P2-B): a completion the runtime invalidated for
    # re-verification (a retirement of another contract, or one whose lane
    # is at its path again) is such a hold; the line names its original.
    if done.get("by") == "invalidation":
        hold["invalidated_completion"] = done.get("invalidated_completion")
        hold["invalidated_status"] = done.get("invalidated_status")
    return hold


def checked_reason(reason):
    """Printable text only: no control, format (bidi) or separator other
    than a space, no line break, no DEL."""
    reason = reason.strip()
    if not reason or len(reason) > MAX_REASON or any(
            (unicodedata.category(c) in ("Cc", "Cf", "Cs", "Co", "Cn", "Zl", "Zp"))
            or (unicodedata.category(c) == "Zs" and c != " ") for c in reason):
        raise ReleaseError("reason_invalid")
    return reason


def run_lock(directory):
    """The Task's run lock, as the runtime requires it: a regular file of
    this user, one link, no group or other access."""
    lock = os.open(directory / "run.lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC,
                   0o600)
    metadata = os.fstat(lock)
    if (not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1
            or metadata.st_uid != os.geteuid() or metadata.st_mode & 0o077):
        os.close(lock)
        raise ReleaseError("run_lock_identity_invalid")
    return lock


def chain_verifies(directory, intent):
    """Whether the chain verifies: its lines link up, and it holds the
    head the open attempt recorded (`archive_chain`) at the place recorded."""
    try:
        lines, end, _ = chain_lines(directory)
    except (ReleaseError, ValueError, OSError):
        return False
    state = intent.get("archive_chain") or {}
    recorded = state.get("lines") or 0
    if recorded == 0:
        return True
    if not (directory / CHAIN).exists() or len(lines) < recorded \
            or (state.get("bytes") or 0) > end:
        return False
    data = read(directory / CHAIN)
    offset = state.get("head_offset") or 0
    line_end = data.find(b"\n", offset)
    return line_end > offset and \
        hashlib.sha256(data[offset:line_end]).hexdigest() == state.get("head_sha256")


def kept_chains(directory):
    return sorted((path for path in directory.iterdir()
                   if path.name.startswith("lane-sweep-archive-chain.")
                   and path.name.endswith(".jsonl") and path.name != CHAIN),
                  key=lambda path: path.stat().st_mtime_ns)


def restart_chain(directory):
    """Keep the old chain under its digest and start an empty one; run
    again after a stop, it finds the chain it kept."""
    path = directory / CHAIN
    if not path.exists():
        kept = kept_chains(directory)
        if not kept:
            return {"previous_sha256": None, "previous_bytes": 0, "previous_name": None}
        data = read(kept[-1])
        return {"previous_sha256": hashlib.sha256(data).hexdigest(),
                "previous_bytes": len(data), "previous_name": kept[-1].name}
    data = read(path)
    digest = hashlib.sha256(data).hexdigest()
    kept = directory / ("lane-sweep-archive-chain.%s.jsonl" % digest)
    if kept.exists():
        if read(kept) != data:
            raise ReleaseError("kept_chain_conflict")
    else:
        os.link(path, kept)
    os.unlink(path)
    fsync_directory(directory)
    return {"previous_sha256": digest, "previous_bytes": len(data), "previous_name": kept.name}


def release(directory, reason, restart=False):
    directory = Path(os.path.abspath(directory))
    reason = checked_reason(reason)
    lock = run_lock(directory)
    try:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ReleaseError("task_run_lock_busy") from error
        restarted = None
        if restart:
            # Every check first; the chain is moved last (review 6, §16.3).
            if not (directory / INTENT).exists():
                raise ReleaseError("restart_needs_an_open_attempt")
            intent = json.loads(read(directory / INTENT))
            if not (directory / SIDECAR).exists():
                raise ReleaseError("attempt_not_held")
            done = json.loads(read(directory / SIDECAR))
            if done.get("attempt") != intent.get("attempt"):
                raise ReleaseError("open_attempt_inconsistent")
            held(done, intent)
            if chain_verifies(directory, intent):
                raise ReleaseError("chain_verifies")
            restarted = restart_chain(directory)
        lines, _, _ = chain_lines(directory)
        if lines and lines[-1].get("kind") == "operator_release" \
                and lines[-1].get("phase") == "intent":
            raise ReleaseError("release_pending")
        intent_path, sidecar_path = directory / INTENT, directory / SIDECAR
        if intent_path.exists():
            intent = json.loads(read(intent_path))
            attempt = intent["attempt"]
            if sidecar_path.exists():
                done = json.loads(read(sidecar_path))
                if done.get("attempt") != attempt:
                    raise ReleaseError("open_attempt_inconsistent")
                hold = held(done, intent)
            else:
                # The runtime could not complete this attempt: the line says
                # so (`completion_missing`).
                hold = {"retry": None, "reason": "completion_missing", "stalled_attempts": None}
            if restarted is not None:
                hold = {**hold, "chain": "restarted"}
            open_attempt = True
        else:
            seals = [line for line in lines if line.get("kind") != "operator_release"]
            # A payload chain the Task's whole-lane retirement closed
            # (#160 E11a §22.3) holds nothing; the next pass starts anew.
            if not seals or seals[-1].get("kind") == "superseded_by_whole_lane":
                raise ReleaseError("nothing_held")
            head = seals[-1]
            attempt = head["attempt"]
            if lines[-1] is not head:
                raise ReleaseError("already_released")
            hold = held(referenced(directory, head["result"]),
                        referenced(directory, head["intent"]))
            open_attempt = False
        account = pwd.getpwuid(os.getuid()).pw_name
        extra = {} if restarted is None else {"restart_chain": restarted}
        line = append(directory, {**extra,
            "kind": "operator_release", "phase": "intent", "released_attempt": attempt,
            "open_attempt": open_attempt, "released_hold": hold, "reason": reason,
            "authorization_mode": "operator_release",
            "effect_class": "task_lane_retirement_hold_release",
            "evidence_root": str(directory), "operator": {"uid": os.getuid(), "user": account},
            "at_unix": int(time.time()), **FLAGS})
        return {"schema": "kagiroi.task.lane_release.v1", "task_dir": str(directory),
                "released_attempt": attempt, "chain_seq": line["seq"],
                "status": "requested", "carried_out_by": "next_maintenance_pass", **FLAGS}
    finally:
        os.close(lock)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    command = commands.add_parser("release")
    command.add_argument("--task-dir", type=Path, required=True)
    command.add_argument("--reason", required=True)
    command.add_argument("--restart-chain", action="store_true")
    arguments = parser.parse_args(argv)
    try:
        print(json.dumps(release(arguments.task_dir, arguments.reason,
                                 arguments.restart_chain), sort_keys=True))
        return 0
    except (ReleaseError, OSError, ValueError, KeyError, TypeError) as error:
        print(json.dumps({"schema": "kagiroi.task.lane_release.v1", "blocked": True,
                          "blocking_reason": str(error), **FLAGS}, sort_keys=True))
        return 78


if __name__ == "__main__":
    raise SystemExit(main())
