"""Two bounded, independently verifiable restore points on the host recovery volume."""
import base64
import binascii
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import struct

SLOT_BYTES = 256 * 1024
HEADER_BYTES = 512
HEADER = struct.Struct(">8sQI32s")
MAGIC = b"KGTASK01"
TASK = re.compile(r"task-[a-f0-9]{64}")
HEX = re.compile(r"[a-f0-9]{64}")
ID = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._:-]{0,127}")
FIELDS = {"task_id", "source_commit", "input_sha256", "purpose", "boot_id", "attempt_id",
          "grant_epoch", "last_result", "next_action", "pending_operation", "artifact"}


def valid_text(value, limit):
    return (isinstance(value, str) and value.strip() and len(value.encode()) <= limit
            and not any(ord(char) < 32 and char not in "\n\t" for char in value))


def valid_consultation(consult):
    fields = {"operation_id", "request_id", "input_sha256", "provider", "local_fixture",
              "advice", "request_boot_id", "request_attempt_id"}
    if not isinstance(consult, dict) or set(consult) not in (fields, fields | {"question"}):
        return False
    def matches(pattern, value):
        return isinstance(value, str) and re.fullmatch(pattern, value) is not None
    def text(value, limit, allowed_controls):
        return (isinstance(value, str) and bool(value.strip()) and len(value.encode()) <= limit
                and all(c in allowed_controls or not (ord(c) < 32 or 127 <= ord(c) <= 159) for c in value))
    if "question" in consult:
        question = consult["question"]
        if not isinstance(question, dict) or set(question) != {"expected_build_sha256", "observed_build_sha256"}:
            return False
        expected, observed = question["expected_build_sha256"], question["observed_build_sha256"]
        if not matches(HEX, expected) or observed is not None and (not matches(HEX, observed) or observed == expected):
            return False
    advice = consult["advice"]
    bound = (matches(r"rop-[a-f0-9]{64}", consult["operation_id"])
            and all(matches(r"(?:[a-f0-9]{32}){1,2}", consult[k]) for k in ("request_boot_id", "request_attempt_id"))
            and matches(HEX, consult["input_sha256"]) and text(consult["request_id"], 128, "")
            and consult["provider"] in ("consult", "consult_codex"))
    if not bound:
        return False
    if advice is None:
        return "question" in consult and consult["local_fixture"] is None
    return (type(consult["local_fixture"]) is bool and isinstance(advice, dict) and set(advice) == {"session_id", "hypothesis", "measurement",
                                                           "expected_result", "uncertainty"}
            and matches(r"[a-fA-F0-9]{8}(?:-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}", advice["session_id"])
            and advice["measurement"] in ("read_boot_image_id", "read_installed_build_id")
            and all(text(advice[k], 512, "\r\n\t") for k in ("hypothesis", "expected_result", "uncertainty")))


def checked(record, task):
    if not isinstance(record, dict) or set(record) not in (FIELDS, FIELDS | {"ledger_sequence"}, FIELDS | {"ledger_sequence", "consultation"}) or record["task_id"] != task:
        raise ValueError("checkpoint_task_or_fields_invalid")
    sequence = record.get("ledger_sequence", 0)
    if type(sequence) is not int or not 0 <= sequence < 1 << 64:
        raise ValueError("checkpoint_ledger_sequence_invalid")
    for name in ("boot_id", "attempt_id"):
        if not isinstance(record[name], str) or not ID.fullmatch(record[name]):
            raise ValueError("checkpoint_identity_invalid")
    if not (re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", record["source_commit"])
            and HEX.fullmatch(record["input_sha256"])
            and type(record["grant_epoch"]) is int and 0 < record["grant_epoch"] < 1 << 64
            and all(valid_text(record[key], 2048) for key in ("purpose", "last_result", "next_action"))
            and (record["pending_operation"] is None or ID.fullmatch(record["pending_operation"]))):
        raise ValueError("checkpoint_binding_invalid")
    if "consultation" in record and not valid_consultation(record["consultation"]):
        raise ValueError("checkpoint_consultation_invalid")
    ref = record["artifact"]
    if (not isinstance(ref, dict) or set(ref) != {"content_b64", "sha256", "bytes"}
            or type(ref["bytes"]) is not int or not 0 <= ref["bytes"] <= SLOT_BYTES
            or not isinstance(ref["content_b64"], str) or len(ref["content_b64"]) >= SLOT_BYTES):
        raise ValueError("checkpoint_artifact_invalid")
    content = base64.b64decode(ref["content_b64"], validate=True)
    if len(content) != ref["bytes"] or hashlib.sha256(content).hexdigest() != ref["sha256"]:
        raise ValueError("checkpoint_artifact_mismatch")
    return record


def digest(generation, data):
    return hashlib.sha256(MAGIC + struct.pack(">QI", generation, len(data)) + data).digest()


def durable(fd):
    os.fsync(fd)
    if hasattr(fcntl, "F_FULLFSYNC"):
        fcntl.fcntl(fd, fcntl.F_FULLFSYNC)


def write_all(fd, data, at):
    view = memoryview(data)
    while view:
        size = os.pwrite(fd, view, at)
        if size <= 0:
            raise OSError("checkpoint_short_write")
        at += size
        view = view[size:]


def read_slot(fd, index, task):
    at = index * SLOT_BYTES
    header = os.pread(fd, HEADER.size, at)
    if len(header) != HEADER.size:
        return None
    magic, generation, size, checksum = HEADER.unpack(header)
    if (magic != MAGIC or not generation or (generation - 1) % 2 != index
            or not 0 < size <= SLOT_BYTES - HEADER_BYTES):
        return None
    data = os.pread(fd, size, at + HEADER_BYTES)
    if len(data) != size or digest(generation, data) != checksum:
        return None
    try:
        record = checked(json.loads(data), task)
    except (TypeError, ValueError, binascii.Error):
        return None
    return {"generation": generation, "checkpoint_sha256": checksum.hex(), "record": record}


def access(directory, task, *, record=None, expected=None, resolved=None):
    if not TASK.fullmatch(task):
        raise ValueError("invalid_task_id")
    path = Path(directory) / task
    writing = record is not None
    if writing:
        checked(record, task)
        data = json.dumps(record, separators=(",", ":"), sort_keys=True,
                          ensure_ascii=False).encode()
        if len(data) > SLOT_BYTES - HEADER_BYTES:
            raise ValueError("checkpoint_capacity_wait")
    flags = os.O_NOFOLLOW | os.O_NONBLOCK | (os.O_RDWR if writing else os.O_RDONLY)
    new = False
    try:
        fd = os.open(path, flags)
    except FileNotFoundError:
        if not writing or expected != 0:
            raise
        # The caller holds the volume owner lock for creation and publication.
        fd = os.open(path, flags | os.O_CREAT | os.O_EXCL, 0o600)
        new = True
    try:
        fcntl.flock(fd, fcntl.LOCK_EX if writing else fcntl.LOCK_SH)
        st = os.fstat(fd)
        if (not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_uid != os.geteuid()
                or st.st_mode & 0o077):
            raise ValueError("checkpoint_file_invalid")
        if new:
            try:
                write_all(fd, bytes(2 * SLOT_BYTES), 0)
                durable(fd)
                parent = os.open(directory, os.O_DIRECTORY | os.O_RDONLY)
                try:
                    os.fsync(parent)
                finally:
                    os.close(parent)
            except OSError:
                os.unlink(path)
                raise
        if os.fstat(fd).st_size != 2 * SLOT_BYTES:
            raise ValueError("checkpoint_allocation_incomplete")
        both = [read_slot(fd, index, task) for index in range(2)]
        current = max((item for item in both if item), key=lambda item: item["generation"], default=None)
        if not writing:
            if current is None:
                raise ValueError("no_valid_checkpoint")
            return current
        generation = current["generation"] if current else 0
        if expected != generation or generation == (1 << 64) - 1:
            raise ValueError("checkpoint_generation_conflict")
        if not current and any(os.pread(fd, HEADER.size, i * SLOT_BYTES) != bytes(HEADER.size)
                               for i in range(2)):
            raise ValueError("no_valid_checkpoint")
        if (current and "ledger_sequence" in current["record"]
                and record.get("ledger_sequence", 0) <= current["record"]["ledger_sequence"]):
            raise ValueError("checkpoint_stale_ledger_sequence")
        if any(item is None and os.pread(fd, HEADER.size, i * SLOT_BYTES) != bytes(HEADER.size)
               for i, item in enumerate(both)):
            raise ValueError("checkpoint_corrupt_slot_requires_reconciliation")
        if current and any(current["record"][key] != record[key]
                           for key in ("source_commit", "input_sha256", "purpose")):
            raise ValueError("checkpoint_input_changed")
        if (current and current["record"]["pending_operation"] is not None
                and current["record"]["pending_operation"] != resolved):
            # An external effect of unknown outcome pins both generations. Its
            # resolution belongs to the Task ledger, never to this copy.
            raise ValueError("checkpoint_pending_operation_held")
        index = generation % 2
        generation += 1
        at = index * SLOT_BYTES
        write_all(fd, bytes(HEADER_BYTES), at)
        durable(fd)
        write_all(fd, data, at + HEADER_BYTES)
        durable(fd)
        if os.pread(fd, len(data), at + HEADER_BYTES) != data:
            raise ValueError("checkpoint_body_readback_failed")
        write_all(fd, HEADER.pack(MAGIC, generation, len(data), digest(generation, data)), at)
        durable(fd)
        result = read_slot(fd, index, task)
        if result is None:
            raise ValueError("checkpoint_commit_readback_failed")
        return result
    finally:
        os.close(fd)
