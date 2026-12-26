#!/usr/bin/env python3
"""Show and release host RAM grants whose owner flight no longer runs.

usage:
  python3 -I -S scripts/kagiroi_host_ram_release.py status
  python3 -I -S scripts/kagiroi_host_ram_release.py release-lost
  python3 -I -S scripts/kagiroi_host_ram_release.py release <root grant id> [--force]

A broker root in `$HOME/.kagiroi/host-ram/ledger.v1.json` is released by its
own flight, or by the next flight of the same checkout. A flight that was
killed in a checkout nobody uses again keeps its bytes until the host
restarts, and every other flight waits behind them. This tool ends such a
root, with its child grants, without a restart. It needs no build and no
admission, so it also works while the ledger is full.

What each root is judged by (fresh OS observations, nothing from a file):
  owner     the broker process that holds the root (number and birth)
  children  the process of every child grant of the root
  members   live processes in a session led by one of those processes
  inside    live processes that were born after the root was admitted and
            whose working directory is in the root's checkout (whatever the
            flight started was born after its admission; this process and its
            ancestors are not counted)

  lost       owner and children are gone, no member, nobody inside
  survivors  owner and children are gone, but members or processes inside remain
  live       the owner or a child still runs
  unknown    an owner or child could not be observed

`release-lost` ends every root that is `lost`. `release <id>` ends one root:
a `lost` one always, a `survivors` or `unknown` one only with `--force`, a
`live` one never (stop its flight first). A later recovery in the root's
checkout finds the grants already absent and continues. A broker applies the
same rule at every admission (`tools/kagiroi_broker/src/host_admission/
lost_family.rs`), so this tool is for a host whose waiting brokers predate it
and for a root that needs `--force`.

The output is one JSON object: a host diagnostic (`role=diagnostic_fallback`,
`acceptance_eligible=false`, `release_proof=false`), never evidence of a gate.
"""
import argparse
import ctypes
import fcntl
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import kagiroi_process_identity as identity  # noqa: E402

SCHEMA = "kagiroi.host_ram.operator_release.v1"
LEDGER_SCHEMA = "kagiroi.host_ram.ledger.v4"
POLICY_CONTRACT = "kagiroi.host_ram.policy.v3"
LEDGER_FILE = "ledger.v1.json"
LOCK_FILE = "ledger.lock"
TEMP_PREFIX = "ledger.v1.json.tmp."
MAX_LEDGER_BYTES = 1 << 20
MAX_HISTORY = 32
LOCK_WAIT_SECS = 10
LOST_REASON = "owner_lost_no_process_remains"
FORCED_REASON = "operator_forced_release"
PROOF = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}
PROC_PIDVNODEPATHINFO = 9
VNODE_PATH_INFO_BYTES = 2352
VNODE_INFO_BYTES = 152
F_FULLFSYNC = 51
# A process born this much before the admission may still be the flight's:
# the two times come from clocks that may be stepped.
BIRTH_SLACK_MS = 60_000


class Blocked(Exception):
    pass


def sysctl(name):
    try:
        return subprocess.run(["/usr/sbin/sysctl", "-n", name], capture_output=True, text=True,
                              stdin=subprocess.DEVNULL, timeout=10, check=True).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        return None


def boot():
    """This boot's session and when it started (ms), or None for either."""
    if sys.platform == "darwin":
        session, started = sysctl("kern.bootsessionuuid"), None
        fields = (sysctl("kern.boottime") or "").replace(",", " ").split()
        if "sec" in fields and fields.index("sec") + 2 < len(fields):
            seconds = fields[fields.index("sec") + 2]
            started = int(seconds) * 1000 if seconds.isdigit() else None
        return session or None, started
    try:
        session = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
        started = None
        for line in Path("/proc/stat").read_text().splitlines():
            if line.startswith("btime "):
                started = int(line.split()[1]) * 1000
        return session or None, started
    except (OSError, ValueError):
        return None, None


def all_pids():
    if sys.platform != "darwin":
        return [int(name) for name in os.listdir("/proc") if name.isdigit()]
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    capacity = 4096
    while capacity <= 1 << 22:
        buffer = (ctypes.c_int * capacity)()
        count = libproc.proc_listallpids(buffer, ctypes.sizeof(buffer))
        if count < 0:
            raise Blocked("process_enumeration_failed")
        if count < capacity:
            return [pid for pid in buffer[:count] if pid > 0]
        capacity *= 2
    raise Blocked("process_enumeration_capacity_exceeded")


def process_cwd(pid):
    """The working directory of `pid`, or None when it cannot be read."""
    if sys.platform != "darwin":
        try:
            return os.readlink(f"/proc/{pid}/cwd")
        except OSError:
            return None
    libproc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True)
    buffer = ctypes.create_string_buffer(VNODE_PATH_INFO_BYTES)
    if libproc.proc_pidinfo(pid, PROC_PIDVNODEPATHINFO, ctypes.c_uint64(0), buffer,
                            VNODE_PATH_INFO_BYTES) != VNODE_PATH_INFO_BYTES:
        return None
    path = buffer.raw[VNODE_INFO_BYTES:VNODE_INFO_BYTES + 1024].split(b"\0", 1)[0]
    return os.fsdecode(path) if path else None


def started_unix_ms(pid):
    """When `pid` started, or None (which says nothing about the process)."""
    if sys.platform != "darwin":
        return None
    kinfo = identity.darwin_read_kinfo(pid)
    if (kinfo["rc"] != 0 or kinfo["size"] != identity.DARWIN_KINFO_PROC_SIZE or kinfo["pid"] != pid
            or kinfo["sec"] <= 0 or not 0 <= kinfo["usec"] < 1_000_000):
        return None
    return kinfo["sec"] * 1000 + kinfo["usec"] // 1000


def own_lineage():
    """This process and its ancestors: an operator's shell may sit in a checkout."""
    lineage, pid = set(), os.getpid()
    while pid > 1 and pid not in lineage:
        lineage.add(pid)
        observed = identity.process_observation(pid)
        if observed is None:
            break
        pid = observed["parent_pid"]
    return lineage


class Host:
    """One snapshot of the host's processes for a whole judgement."""

    def __init__(self):
        self.boot_session, self.boot_started_ms = boot()
        lineage = own_lineage()
        self.processes = []
        for pid in all_pids():
            if pid in lineage:
                continue
            try:
                session = os.getsid(pid)
            except ProcessLookupError:
                continue
            except OSError:
                session = None
            self.processes.append((pid, session, process_cwd(pid), started_unix_ms(pid)))

    def state(self, owner, admitted_ms):
        """`live`, `gone`, `reused` (the number is another process now) or `unknown`."""
        if self.boot_session is None:
            return "unknown"
        if owner["boot_session"].lower() != self.boot_session.lower():
            # No process outlives a restart, when the grant is older than this boot.
            older = self.boot_started_ms is not None and 0 < admitted_ms < self.boot_started_ms
            return "gone" if older else "unknown"
        response, _ = identity.process_match_response(owner["pid"], "sha256:" + owner["process_birth"])
        if response["status"] == "matched":
            return "live"
        if response["status"] != "stale":
            return "unknown"
        return "reused" if response["blocking_reason"] == "process_identity_reused" else "gone"

    def members(self, sessions):
        """A session that cannot be read may be one of them."""
        return sorted(pid for pid, session, _, _ in self.processes
                      if session is None or session in sessions)

    def inside(self, checkout, admitted_ms):
        prefix = checkout.rstrip("/") + "/"
        earliest = admitted_ms - BIRTH_SLACK_MS
        return sorted(pid for pid, _, cwd, started in self.processes
                      if cwd is not None and (cwd == checkout or cwd.startswith(prefix))
                      and (started is None or started >= earliest))


def judge(ledger, host, now_ms):
    families = []
    for root in ledger["managed_roots"]:
        admitted = root["admitted_unix_ms"]
        children = [child for child in ledger["child_grants"] if child["root_id"] == root["grant_id"]]
        owner_state = host.state(root["owner"], admitted)
        child_states = [host.state(child["owner"], admitted) for child in children]
        states = [owner_state, *child_states]
        # A number in use again cannot still name a session of the old process.
        sessions = {grant["owner"]["pid"] for grant, state in zip([root, *children], states)
                    if state == "gone"}
        members = host.members(sessions)
        inside = host.inside(root["owner"]["checkout"], admitted)
        if "live" in states:
            verdict = "live"
        elif "unknown" in states:
            verdict = "unknown"
        elif members or inside:
            verdict = "survivors"
        else:
            verdict = "lost"
        families.append({
            "grant_id": root["grant_id"], "verdict": verdict, "bytes": root["bytes"],
            "age_secs": max(0, (now_ms - admitted) // 1000) if admitted else None,
            "checkout": root["owner"]["checkout"], "scope": root["owner"]["scope"],
            "phase": root["owner"]["phase"], "state": root["state"],
            "owner": {"pid": root["owner"]["pid"], "process": owner_state},
            "children": [{"grant_id": child["grant_id"], "pid": child["owner"]["pid"], "process": state}
                         for child, state in zip(children, child_states)],
            "session_members": members, "checkout_processes": inside,
        })
    return families


def private(path, kind):
    metadata = os.lstat(path)
    if (not kind(metadata.st_mode) or metadata.st_uid != os.geteuid()
            or stat.S_IMODE(metadata.st_mode) & 0o077):
        raise Blocked("host_ram_ledger_path_not_private")
    return metadata


class Ledger:
    """The ledger under its own exclusive lock, replaced in one rename."""

    def __init__(self, directory):
        self.directory = Path(directory)
        private(self.directory, stat.S_ISDIR)
        self.lock = os.open(self.directory / LOCK_FILE, os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC)
        deadline = time.monotonic() + LOCK_WAIT_SECS
        while True:
            try:
                fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    os.close(self.lock)
                    raise Blocked("host_ram_ledger_busy") from None
                time.sleep(0.005)
        named, opened = private(self.directory / LOCK_FILE, stat.S_ISREG), os.fstat(self.lock)
        if (named.st_dev, named.st_ino) != (opened.st_dev, opened.st_ino):
            self.close()
            raise Blocked("host_ram_ledger_lock_replaced")

    def close(self):
        os.close(self.lock)

    def read(self):
        return read_ledger(self.directory)

    def write(self, ledger):
        ledger["revision"] += 1
        del ledger["managed_history"][:-MAX_HISTORY]
        data = json.dumps(ledger, indent=2).encode()
        if len(data) > MAX_LEDGER_BYTES:
            raise Blocked("host_ram_ledger_size")
        for name in os.listdir(self.directory):
            if name.startswith(TEMP_PREFIX):
                os.unlink(self.directory / name)
        temporary = self.directory / f"{TEMP_PREFIX}{os.getpid()}.operator"
        fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
        try:
            with os.fdopen(fd, "wb", closefd=False) as file:
                file.write(data)
            durable(fd)
            os.replace(temporary, self.directory / LEDGER_FILE)
        except BaseException:
            try:
                os.unlink(temporary)
            except FileNotFoundError:
                pass
            raise
        finally:
            os.close(fd)
        directory = os.open(self.directory, os.O_RDONLY)
        try:
            durable(directory)
        finally:
            os.close(directory)


def durable(fd):
    if sys.platform == "darwin":
        try:
            fcntl.fcntl(fd, F_FULLFSYNC)
            return
        except OSError:
            pass
    os.fsync(fd)


def read_ledger(directory):
    path = Path(directory) / LEDGER_FILE
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        raise Blocked("host_ram_ledger_absent") from None
    try:
        data = os.read(fd, MAX_LEDGER_BYTES + 1)
    finally:
        os.close(fd)
    if len(data) > MAX_LEDGER_BYTES:
        raise Blocked("host_ram_ledger_size")
    try:
        ledger = json.loads(data)
    except ValueError:
        raise Blocked("host_ram_ledger_corrupt") from None
    if (not isinstance(ledger, dict) or ledger.get("schema") != LEDGER_SCHEMA
            or ledger.get("policy", {}).get("contract") != POLICY_CONTRACT):
        raise Blocked("host_ram_contract_mismatch")
    return ledger


def end_family(ledger, grant_id, reason, now_ms):
    """Removes the root and every child grant of it, each with a history line."""
    def remember(grant, ticket):
        ledger["managed_history"].append({
            "owner": grant["owner"], "grant_id": grant["grant_id"], "ticket": ticket,
            "reason": reason, "at_unix_ms": now_ms, "terminal": None})
    for child in [c for c in ledger["child_grants"] if c["root_id"] == grant_id]:
        remember(child, None)
    for root in [r for r in ledger["managed_roots"] if r["grant_id"] == grant_id]:
        remember(root, root["ticket"])
    ledger["child_grants"] = [c for c in ledger["child_grants"] if c["root_id"] != grant_id]
    ledger["managed_roots"] = [r for r in ledger["managed_roots"] if r["grant_id"] != grant_id]


def held(ledger):
    return sum(root["bytes"] for root in ledger["managed_roots"])


def release(directory, grant_id, force):
    """Judges under the ledger's lock and ends what the request allows."""
    locked = Ledger(directory)
    try:
        ledger = locked.read()
        now_ms = int(time.time() * 1000)
        families = judge(ledger, Host(), now_ms)
        if grant_id is not None and not any(f["grant_id"] == grant_id for f in families):
            raise Blocked("host_ram_root_grant_absent")
        before, released, kept = held(ledger), [], []
        for family in families:
            if grant_id is not None and family["grant_id"] != grant_id:
                continue
            forced = force and family["verdict"] in ("survivors", "unknown")
            if family["verdict"] == "lost" or forced:
                reason = FORCED_REASON if forced else LOST_REASON
                end_family(ledger, family["grant_id"], reason, now_ms)
                released.append({**family, "reason": reason})
            else:
                kept.append(family)
        if released:
            locked.write(ledger)
        return {"schema": SCHEMA, **PROOF, "released": released, "kept": kept,
                "held_bytes_before": before, "held_bytes_after": held(ledger),
                "ledger_revision": ledger["revision"]}
    finally:
        locked.close()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--dir", help="ledger directory (default: $HOME/.kagiroi/host-ram)")
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("status", help="judge every broker root; change nothing")
    actions.add_parser("release-lost", help="end every root judged lost")
    one = actions.add_parser("release", help="end one root")
    one.add_argument("grant_id")
    one.add_argument("--force", action="store_true",
                     help="also end a root judged survivors or unknown (never a live one)")
    args = parser.parse_args(argv)
    home = os.environ.get("HOME", "")
    if args.dir is None and not os.path.isabs(home):
        parser.error("HOME is not an absolute path; pass --dir")
    directory = args.dir or os.path.join(home, ".kagiroi/host-ram")
    try:
        if args.action == "status":
            ledger = read_ledger(directory)
            result = {"schema": SCHEMA, **PROOF, "held_bytes": held(ledger),
                      "ledger_revision": ledger["revision"], "waiters": len(ledger["managed_waiters"]),
                      "roots": judge(ledger, Host(), int(time.time() * 1000))}
            code = 0
        else:
            result = release(directory, getattr(args, "grant_id", None), getattr(args, "force", False))
            code = 0 if args.action == "release-lost" or result["released"] else 75
    except Blocked as blocked:
        result, code = {"schema": SCHEMA, **PROOF, "blocked": str(blocked)}, 78
    print(json.dumps(result, indent=2))
    return code


if __name__ == "__main__":
    sys.exit(main())
