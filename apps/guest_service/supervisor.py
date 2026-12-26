#!/usr/bin/python3.11
"""Supervise one checkpointable job in the guest. The command owns a single worker process."""
import argparse
import errno
import hashlib
import json
import math
import os
import select
import signal
import subprocess
import sys
import time


PROTOCOL = "kagiroi.service.v1"
MAX_FRAME = 16384
MAX_RESTARTS = 8
MAX_STEPS = 100000


class ProtocolError(ValueError):
    pass


class WorkerLost(Exception):
    pass


def encode(value):
    return json.dumps(value, ensure_ascii=True, allow_nan=False, separators=(",", ":")).encode("ascii")


def reject_constant(token):
    raise ProtocolError("non-finite JSON number: " + token)


def decode(raw):
    return json.loads(raw, parse_constant=reject_constant)


def packet(value):
    raw = encode(value)
    if len(raw) + 1 > MAX_FRAME:
        raise ProtocolError("frame exceeds the service limit")
    return raw + b"\n"


def receive(fd, pending, deadline):
    """Bound even a partial frame from a worker which then stops responding."""
    while True:
        if time.monotonic() >= deadline:
            raise WorkerLost("deadline")
        end = pending.find(b"\n")
        if end >= 0:
            raw = bytes(pending[:end])
            del pending[:end + 1]
            try:
                value = decode(raw)
            except (ValueError, RecursionError) as error:
                raise ProtocolError("invalid response JSON") from error
            if not isinstance(value, dict):
                raise ProtocolError("invalid response object")
            return value
        if len(pending) >= MAX_FRAME:
            raise ProtocolError("unterminated or oversized frame")
        wait_for(fd, select.POLLIN, deadline)
        try:
            chunk = os.read(fd, MAX_FRAME - len(pending))
        except BlockingIOError:
            continue
        if not chunk:
            raise WorkerLost("closed")
        pending.extend(chunk)


def wait_for(fd, events, deadline):
    poller = select.poll()
    poller.register(fd, events)
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise WorkerLost("deadline")
    try:
        poller.poll(math.ceil(remaining * 1000))
    except OSError as error:
        if error.errno not in (errno.ENOSYS, errno.EOPNOTSUPP):
            raise
        # The caller uses nonblocking pipes. Bound a guest without poll support too.
        time.sleep(min(remaining, 0.01))
    if time.monotonic() >= deadline:
        raise WorkerLost("deadline")


def send(fd, value, deadline):
    data = memoryview(packet(value))
    while data:
        wait_for(fd, select.POLLOUT, deadline)
        try:
            written = os.write(fd, data)
        except BlockingIOError:
            continue
        except BrokenPipeError as error:
            raise WorkerLost("closed") from error
        if written == 0:
            raise WorkerLost("closed")
        data = data[written:]


class Job:
    def __init__(self, key, work):
        if not isinstance(key, str) or not key or len(key.encode()) > 128:
            raise ProtocolError("invalid job id")
        self.key = key
        self.work = work
        self.step = 0
        self.checkpoint = None
        self.effect_open = False
        self.result = None
        self.finished = False

    def frame(self, generation, op, **fields):
        return dict(protocol=PROTOCOL, job=self.key, generation=generation, step=self.step,
                    op=op, **fields)

    def resume(self, generation):
        return self.frame(generation, "resume", input=self.work, checkpoint=self.checkpoint)

    def accept(self, generation, message):
        """Only this owner publishes a checkpoint, an effect grant, or the final value."""
        op = message.get("op")
        fields = {"checkpoint": {"state"}, "begin_effect": set(), "finish": {"value"}}
        if not isinstance(op, str) or op not in fields:
            raise ProtocolError("unknown response")
        base = self.frame(generation, op)
        if set(message) != set(base) | fields[op] or any(
            type(message[k]) is not type(v) or message[k] != v for k, v in base.items()
        ):
            raise ProtocolError("response identity or shape does not match the current job")
        if op == "checkpoint":
            if self.step >= MAX_STEPS:
                raise ProtocolError("checkpoint limit")
            # A successor must be able to receive the new checkpoint with the original input.
            candidate = self.resume(generation + 1)
            candidate.update(step=self.step + 1, checkpoint=message["state"])
            packet(candidate)
            self.step += 1
            self.checkpoint = message["state"]
            self.effect_open = False
        elif op == "begin_effect":
            if self.effect_open:
                raise ProtocolError("an external operation is already in progress")
            # Set this before the acknowledgement can reach the service.
            self.effect_open = True
        else:
            self.result = message["value"]
            self.finished = True
            self.effect_open = False


def stop_worker(child, seconds, finished, record):
    """Reap our exact child before another incarnation can receive the job."""
    try:
        if finished:
            child.stdin.close()
            try:
                child.wait(timeout=min(seconds, 0.2))
            except subprocess.TimeoutExpired:
                pass
        if child.poll() is None:
            # This PID is still our unreaped child. Record the actual signal call
            # separately from the platform's wait-status encoding.
            try:
                os.kill(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            else:
                record["signal_sent"] = int(signal.SIGKILL)
        record["wait_status"] = child.wait(timeout=seconds)
        # Another writer holding this generation's pipe prevents a confirmed handoff.
        # Consume at most one frame of trailing bytes; missing EOF stays ambiguous.
        os.set_blocking(child.stdout.fileno(), False)
        try:
            if os.read(child.stdout.fileno(), MAX_FRAME):
                raise ProtocolError("trailing service output")
        except BlockingIOError as error:
            raise WorkerLost("writer still open after reap") from error
    finally:
        child.stdin.close()
        child.stdout.close()


def supervise(command, key, work, timeout, restarts=1, *, journal=None, stop_after=None):
    """Only acknowledge durable state after StorageOS has confirmed the write."""
    if not math.isfinite(timeout) or not 0.01 <= timeout <= 3600:
        raise ProtocolError("timeout must be between 0.01 and 3600 seconds")
    if type(restarts) is not int or not 0 <= restarts <= MAX_RESTARTS:
        raise ProtocolError("invalid restart budget")
    job = Job(key, work)
    generation_base = 0
    if journal is not None:
        generation_base = journal.restore(job)
        if job.finished or job.effect_open:
            status = "done" if job.finished else "outcome_unknown"
            return job_report(job, status, [])
    packet(job.resume(generation_base + restarts + 1))
    attempts = []
    status = "exhausted"
    for generation in range(generation_base + 1, generation_base + restarts + 2):
        if journal is not None:
            journal.save(job, generation)
        try:
            child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL if journal is not None else None,
                                     close_fds=True, bufsize=0)
        except OSError as error:
            attempts.append(dict(generation=generation, start_step=job.step, end="start_failed",
                                 errno=error.errno))
            status = "unavailable"
            break
        record = dict(generation=generation, pid=child.pid, start_step=job.step)
        attempts.append(record)
        try:
            incoming, outgoing = child.stdout.fileno(), child.stdin.fileno()
            os.set_blocking(incoming, False)
            os.set_blocking(outgoing, False)
            deadline = time.monotonic() + timeout
            send(outgoing, job.resume(generation), deadline)
            pending = bytearray()
            while not job.finished:
                message = receive(incoming, pending, deadline)
                job.accept(generation, message)
                if journal is not None and not job.finished:
                    journal.save(job, generation)
                if stop_after is not None and message["op"] == "checkpoint" and job.step >= stop_after:
                    break
                if not job.finished:
                    # Only a committed checkpoint constitutes progress.
                    if message["op"] == "checkpoint":
                        deadline = time.monotonic() + timeout
                    send(outgoing, job.frame(generation, "ack"), deadline)
            if pending:
                raise ProtocolError("trailing service output")
            status = "done" if job.finished else "paused"
            record["end"] = "finished" if job.finished else "paused"
        except WorkerLost as error:
            record["end"] = str(error)
        except OSError as error:
            record["end"] = "transport_error"
            record["errno"] = error.errno
            status = "unavailable"
        except (ProtocolError, RecursionError, ValueError) as error:
            record["end"] = "protocol_error"
            record["reason"] = str(error)
            status = "refused"
        finally:
            record["end_step"] = job.step
            try:
                stop_worker(child, min(5.0, max(1.0, timeout)), job.finished, record)
            except ProtocolError as error:
                record["end"] = "protocol_error"
                record["reason"] = str(error)
                status = "refused"
            except (OSError, WorkerLost, subprocess.TimeoutExpired):
                record["end"] = "termination_unconfirmed"
                status = "outcome_unknown"
        if journal is not None and status == "done":
            journal.save(job, generation)
        if journal is not None and status == "outcome_unknown":
            job.finished, job.effect_open, job.result = False, True, None
            journal.save(job, generation)
        if job.effect_open:
            status = "outcome_unknown"
        if status != "exhausted":
            break
    return job_report(job, status, attempts)


def job_report(job, status, attempts):
    report = dict(schema="kagiroi.service.handoff.v1", job=job.key, status=status, step=job.step,
                  input_sha256=hashlib.sha256(encode(job.work)).hexdigest(), attempts=attempts)
    if status == "done":
        report["result"] = job.result
    return report


def main():
    if sys.argv[1:2] == ["--storage-session"]:
        # -I excludes the script directory; only this image's companion is loaded.
        import runpy
        companion = os.path.join(os.path.dirname(os.path.realpath(__file__)), "kagiroi-tools")
        api = runpy.run_path(companion)
        return api["storage_session"](sys.argv[2:], sys.modules[__name__])
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--job", required=True)
    cli.add_argument("--input", required=True, help="JSON input file, or - for stdin")
    cli.add_argument("--timeout", type=float, default=5.0, help="seconds per checkpoint")
    cli.add_argument("--restarts", type=int, default=1)
    cli.add_argument("command", nargs=argparse.REMAINDER, help="-- service executable [args...]")
    args = cli.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command

    def cancel(signum, _frame):
        raise SystemExit(128 + signum)

    for sig in (signal.SIGHUP, signal.SIGTERM):
        signal.signal(sig, cancel)
    if not command:
        cli.error("a service executable is required")
    try:
        if args.input == "-":
            raw = sys.stdin.buffer.readline(MAX_FRAME + 1)
        else:
            with open(args.input, "rb") as source:
                raw = source.read(MAX_FRAME + 1)
        if len(raw) > MAX_FRAME:
            raise ProtocolError("input exceeds the service limit")
        result = supervise(command, args.job, decode(raw), args.timeout, args.restarts)
        print(encode(result).decode("ascii"), flush=True)
        return 0 if result["status"] == "done" else 1
    except (ValueError, OSError, RecursionError) as error:
        cli.exit(2, "kagiroi-service: " + str(error) + "\n")


if __name__ == "__main__":
    sys.exit(main())
