#!/usr/bin/env python3
"""Run a checkout's broker in the shared Mac guest slot, or inspect its owner.

Other hostslot/guest_lock.py users share the same kernel flock. A free slot
conveys no execution authority; the broker still applies its normal admission.
"""
import argparse
from contextlib import contextmanager, nullcontext
import fcntl
import json
import os
import re
import secrets
import socket
from pathlib import Path
import stat
import subprocess
import tempfile
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
ENTRY = "out/broker/bin/kagiroi-broker"


def ram_status(directory):
    """Observe the shared RAM ledger without participating in admission."""
    try:
        fd = os.open(directory / "ledger.v1.json", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as source:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise ValueError("invalid ledger permissions")
            data = source.read(4 * 1024 * 1024 + 1)
        if len(data) > 4 * 1024 * 1024:
            raise ValueError("ledger too large")
        ledger = json.loads(data)
        if ledger["schema"] != "kagiroi.host_ram.ledger.v4":
            raise ValueError("unexpected ledger schema")
        roots = ledger["managed_roots"]
        return {
            "revision": ledger["revision"],
            "root_limit": ledger["policy"]["max_root_grants"],
            "task_roots": len(ledger["entries"]),
            "managed_roots": [
                {"lane": Path(root["owner"]["checkout"]).name, "phase": root["owner"]["phase"],
                 "state": root["state"]["state"], "bytes": root["bytes"],
                 "boot_session": root["owner"]["boot_session"]}
                for root in roots
            ],
        }
    except (OSError, ValueError, TypeError, KeyError) as error:
        return {"unavailable": str(error)}


@contextmanager
def queue_guard(directory, *, create=True):
    # flock on the private queue directory serializes short enqueue/inspect
    # operations only. guest.lock remains the interop lock for the VM itself.
    if create:
        directory.mkdir(mode=0o700, exist_ok=True)
    elif not directory.exists():
        yield
        return
    fd = os.open(directory, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise ValueError("invalid guest queue directory")
        fcntl.flock(fd, fcntl.LOCK_EX)
        yield
    finally:
        os.close(fd)


@contextmanager
def queue_ticket(directory, verification):
    with queue_guard(directory):
        # A verification that already passed its host gates can pass recent
        # ordinary waiters. After 30 s even an ordinary waiter precedes it.
        order = time.monotonic_ns() - (30_000_000_000 if verification else 0)
        fd, path = tempfile.mkstemp(prefix=f"{max(0, order):020d}-", dir=directory)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
        except BaseException:
            os.close(fd)
            os.unlink(path)
            raise
    try:
        yield Path(path)
    finally:
        with queue_guard(directory):
            os.unlink(path)
            os.close(fd)


def queued(directory, own=None, *, reap=True):
    waiting = []
    if not directory.exists():
        return waiting
    for path in sorted(directory.iterdir()):
        if not re.fullmatch(r"[0-9]{20}-[a-z0-9_]{8}", path.name):
            continue
        if path == own:
            waiting.append(path)
            continue
        # A crashed waiter loses its descriptor lock. Only remove its ticket
        # while the directory guard excludes a concurrent registration.
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        try:
            info = os.fstat(fd)
            if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_nlink != 1 or info.st_mode & 0o077:
                raise ValueError("invalid guest queue ticket")
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                waiting.append(path)
            else:
                if reap:
                    path.unlink()
        finally:
            os.close(fd)
    return waiting


def try_slot(slot, directory):
    """An immediate exclusive turn never jumps an existing queued participant."""
    with queue_guard(directory):
        if queued(directory):
            return False
        try:
            fcntl.flock(slot, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return False
        return True


def note_slot(slot, scope, ticket=None):
    note = {"lane": ROOT.name, "pid": os.getpid(), "scope": scope, "started_at": int(time.time())}
    if ticket:
        note["ticket"] = ticket
    slot.seek(0)
    slot.truncate()
    slot.write(json.dumps(note))
    slot.flush()


def deferred_cycle(slot, directory, command):
    """Keep the VM available during host gates. None asks the caller to queue
    outside the RAM flight before retrying a confirmed live contention."""
    ticket = secrets.token_hex(16)
    # Bind relative to the checkout so the ticket stays on the work volume
    # even when its absolute path is longer than a Unix socket address.
    scratch = ROOT / "out"
    scratch.mkdir(mode=0o700, exist_ok=True)
    if scratch.is_symlink():
        raise ValueError("invalid guest ticket root")
    home = scratch / ("slot-" + ticket)
    home.mkdir(mode=0o700)
    address = home / "ready"
    contended = granted = False
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
            # The cycle connects to out/slot-<ticket>/ready from ROOT. Bind the
            # same short name from ROOT, whatever this process's directory is:
            # the absolute name of a lane on another volume, or of a temporary
            # ROOT, is longer than a Unix socket address (104 bytes on macOS).
            previous = os.getcwd()
            os.chdir(ROOT)
            try:
                listener.bind(str(address.relative_to(ROOT)))
            finally:
                os.chdir(previous)
            listener.listen(1)
            listener.settimeout(0.1)
            started = time.monotonic()
            with subprocess.Popen([ENTRY, *command, "--guest-slot-ticket", ticket], cwd=ROOT) as child:
                while child.poll() is None:
                    try:
                        connection, _ = listener.accept()
                    except socket.timeout:
                        continue
                    with connection:
                        connection.settimeout(5)
                        if connection.recv(1) != b"L":
                            continue
                        if try_slot(slot, directory):
                            # flock conversion can race an older EX participant.
                            # A cycle with a RAM grant never waits on this race.
                            try:
                                fcntl.flock(slot, fcntl.LOCK_SH | fcntl.LOCK_NB)
                                granted = True
                            except BlockingIOError:
                                granted = False
                        if not granted:
                            connection.sendall(b"B")
                            contended = True
                        else:
                            note_slot(slot, "dev-cycle", ticket)
                            connection.sendall(b"G")
                            if connection.recv(1) == b"R":
                                connection.sendall(b"Y")
                            print(f"VM取得までのホスト処理 {time.monotonic()-started:.1f} 秒", flush=True)
                    break
                status = child.wait()
            if contended and status != 0:
                report_path = ROOT / "out/reactor/development-cycle-v1/live/development-cycle-live-requirements.json"
                try:
                    report = json.loads(report_path.read_bytes())
                except (OSError, ValueError):
                    return status
                if (report.get("shared_guest_slot_ticket") == ticket
                        and report.get("blocking_reason") == "SHARED_GUEST_SLOT_BUSY"
                        and report.get("completed_requirement_count") == 0):
                    return None
            return status
    finally:
        if granted:
            slot.seek(0)
            slot.truncate()
            slot.flush()
            fcntl.flock(slot, fcntl.LOCK_UN)
        address.unlink(missing_ok=True)
        home.rmdir()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--verification", action="store_true", help="bounded priority for a fixed-VM verification")
    parser.add_argument("--status", action="store_true")
    parser.add_argument("--defer-live", action="store_true", help="reserve the VM at the live phase of a canonical cycle")
    parser.add_argument("--wait-secs",type=int,default=120)
    parser.add_argument("--wait-timing-fd", type=int,
                        help="return the monotonic queue interval through a caller-owned pipe")
    parser.add_argument("command",nargs=argparse.REMAINDER,help="-- <broker options>")
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    # Queue waiting ends before the admitted broker starts its own clock.
    if not 0 <= args.wait_secs <= 7200 or (args.status == bool(command)):
        parser.error("select --status or pass the broker arguments after --")
    sink = args.wait_timing_fd
    if sink is not None:
        try:
            usable = (sink > 2 and stat.S_ISFIFO(os.fstat(sink).st_mode)
                      and fcntl.fcntl(sink, fcntl.F_GETFL) & os.O_ACCMODE == os.O_WRONLY)
        except (OSError, OverflowError):
            usable = False
        if not usable or args.status or args.defer_live or args.verification:
            parser.error("--wait-timing-fd needs an ordinary guest command and a dedicated pipe")
        os.set_inheritable(sink, False)

    def record_wait(admitted):
        if sink is None:
            return
        data = json.dumps(dict(entered_ns=entered, left_ns=time.monotonic_ns(),
                               admitted=admitted, pid=os.getpid())).encode()
        try:
            if os.write(sink, data) != len(data):
                raise OSError("short guest wait timing")
        finally:
            os.close(sink)
    if args.defer_live and (
        args.status or args.verification
        or command[:4] != ["--scope", "dev-cycle", "--execution-class", "authority-free-local-diagnostic"]
        or command[6:13] != ["--", "cargo", "run", "--package", "xtask", "--", "dev"]
        or command[-1:] != ["--ensure-target"] or "--guest-slot-ticket" in command
    ):
        parser.error("--defer-live requires the canonical live development cycle")
    config = ROOT / ".git/kagiroi/host-admission.json"
    settings = json.loads(config.read_bytes())
    if settings.get("mode") != "shared":
        parser.error("the shared host-admission config is required on a shared Mac")
    lock = Path(settings["ledger_dir"]) / "guest.lock"
    fd = os.open(lock,os.O_CREAT|os.O_RDWR|os.O_NOFOLLOW,0o600)
    with os.fdopen(fd,"r+") as slot:
        st=os.fstat(fd)
        if not stat.S_ISREG(st.st_mode) or st.st_uid!=os.getuid() or st.st_nlink!=1 or st.st_mode&0o077:
            parser.error("invalid shared guest lock")
        entered = time.monotonic_ns()
        deadline=time.monotonic()+args.wait_secs
        directory = lock.parent / "guest-queue"
        if args.defer_live:
            status = deferred_cycle(slot, directory, command)
            if status is not None:
                return status
            # Competing VM owners may themselves need a RAM grant. A narrower
            # live attempt never waits for the VM while holding that grant.
            print("VMが使用中のため実行枠を返して順番を待ちます", file=sys.stderr, flush=True)
            deadline = time.monotonic() + args.wait_secs
        ticket = nullcontext(None) if args.status else queue_ticket(directory, args.verification)
        with ticket as mine:
            last_position = None
            while True:
                with queue_guard(directory, create=not args.status):
                    waiters = queued(directory, mine, reap=not args.status)
                    position = waiters.index(mine) + 1 if mine is not None else 0
                    if position <= 1:
                        try:
                            fcntl.flock(slot, fcntl.LOCK_EX | fcntl.LOCK_NB)
                            break
                        except BlockingIOError:
                            pass
                    if args.status or time.monotonic() >= deadline:
                        record_wait(False)
                        slot.seek(0)
                        result = {"state": "busy", "owner_note": slot.read(2048) or None,
                                  "waiting": len(waiters), "position": position}
                        if args.status:
                            result["ram"] = ram_status(lock.parent)
                        print(json.dumps(result))
                        return 0 if args.status else 75
                if last_position != position:
                    print(f"VM 待ち {position} 番目", file=sys.stderr, flush=True)
                    last_position = position
                time.sleep(0.2)
        if args.status:
            print(json.dumps({"state": "available", "waiting": len(waiters), "ram": ram_status(lock.parent)}))
            return 0
        record_wait(True)
        scope=command[command.index("--scope")+1] if "--scope" in command and command[-1]!="--scope" else None
        note_slot(slot, scope)
        try:
            return subprocess.run([ENTRY,*command],cwd=ROOT).returncode
        finally:
            slot.seek(0)
            slot.truncate()


if __name__=="__main__":
    os.chdir(ROOT)
    sys.exit(main())
