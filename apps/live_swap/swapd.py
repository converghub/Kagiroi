#!/usr/bin/python3.11
"""Swap a running kagiroi.service.v1 service to another version inside the running guest.

Lines arrive on stdin (the Dawn terminal under `run`): packages, then commands.
One worker process runs per service. A swap waits for the next committed
checkpoint (never while an external effect is open), reaps the old worker and
hands that checkpoint to the new version. The new version is on trial until it
commits enough checkpoints within its window; otherwise its worker is reaped
and the previous version continues. Every transition is appended to a JSON-lines
record a screen can read later.

Development diagnostic only: records carry role=diagnostic_fallback,
acceptance_eligible=false, release_proof=false.
"""
import base64
import copy
import hashlib
import json
import os
import re
import runpy
import signal
import subprocess
import sys
import time
import zlib

RECORD_SCHEMA = "kagiroi.live_swap.record.v1"
BUNDLE_SCHEMA = "kagiroi.live_swap.package_bundle.v1"
ROOT = os.environ.get("KAGIROI_LIVE_SWAP_ROOT", "/tmp/kagiroi-live-swap")
# Where the versions are kept that services run from. A service that may not
# look into `/tmp` still reads its own files here.
PLACED = os.environ.get("KAGIROI_LIVE_SWAP_PLACED", "/run/kagiroi-live-swap")
# What a service goes on from after a restart of the machine: `/home` is on the
# desktop's disk, the root above in memory.
LASTING = os.environ.get("KAGIROI_LIVE_SWAP_LASTING", "/home/.kagiroi/services")
# Versions the image carries next to the supervisor (bundle.py image-tree):
# installed at start, so a person only types start/swap/undo/status.
PRELOAD_DIR = os.path.join("share", "kagiroi-live-swap", "bundles")
PRELOAD_DEFAULT = os.path.join("/opt/kagiroi/pkg", "kagiroi-live-swap", PRELOAD_DIR)
MAX_BUNDLE_B64 = 1 << 20
MAX_LINE = 4096
# One request line (`deploy` carries a manifest and the digests of its files).
MAX_REQUEST = 64 << 10
# Where the package store's current generation is mounted (LinuxCompat, read only).
PACKAGES = os.environ.get("KAGIROI_PACKAGES", "/opt/kagiroi/pkg")
STOP_SECS = 10.0
LOOP_SLEEP = 0.05
IDLE_SLEEP = 0.25
# How old the progress kept for a later supervisor may be (`save_progress`).
SAVE_SECS = 2.0
NAME = re.compile(r"[a-z0-9][a-z0-9._-]{0,47}")
VERSION = re.compile(r"[0-9A-Za-z][0-9A-Za-z.+-]{0,31}")
# The supervisor itself (stage S4): its own version, package name and the state it hands over.
SUPERVISOR_VERSION = "0.1.0"
SUPERVISOR_NAME = "kagiroi-live-swap"
STATE_SCHEMA = "kagiroi.live_swap.supervisor_state.v1"
PROGRESS_SCHEMA = "kagiroi.live_swap.progress.v1"
SELF = os.path.realpath(__file__)
BACKGROUND = os.environ.get("KAGIROI_LIVE_SWAP_BACKGROUND") == "1"


def load_protocol():
    """The supervisor of apps/guest_service owns the protocol; use its definitions."""
    here = os.path.dirname(os.path.realpath(__file__))
    for path in (os.environ.get("KAGIROI_SERVICE_SUPERVISOR"), "/usr/bin/kagiroi-service",
                 os.path.join(here, os.pardir, "guest_service", "supervisor.py")):
        if path and os.path.isfile(path):
            return runpy.run_path(path, run_name="kagiroi_service")
    raise SystemExit("kagiroi-live-swap: kagiroi-service (kagiroi.service.v1) was not found")


P = load_protocol()
PROTOCOL = P["PROTOCOL"]
ProtocolError = P["ProtocolError"]
WorkerLost = P["WorkerLost"]


REPLY_SCHEMA = "kagiroi.live_swap.reply.v1"
STATUS_SCHEMA = "kagiroi.live_swap.status.v1"


class Refused(Exception):
    """A request this supervisor does not carry out. The running service is unchanged.
    `code` is stable for machines; `hint` says what to do next."""

    def __init__(self, message, code="LIVE_SWAP_REFUSED", hint=None):
        super().__init__(message)
        self.code, self.hint = code, hint


def now():
    return time.monotonic()


def ms(seconds):
    return None if seconds is None else int(round(seconds * 1000))


# What a service may not reach is given up in its process before it starts, as
# DisplayOS's `run_job_wrapper.py` does for the programs a person opens. The
# words come from DisplayOS (`kagiroi_pkg_format::reach::Limits::for_runner`):
# the bits, and the name of the service's own folder.
LIMITS = re.compile(r"([0-9]{1,10})(?:/([a-z0-9][a-z0-9._-]{0,47}))?")
OWN_FOLDERS = os.environ.get("KAGIROI_OWN_FOLDERS", "/home/.apps")


def choose(n, k):
    return choose(n - 1, k - 1) * n // k if k else 1


def own_bits(number):
    """The bits that leave a program the folder with this number on the disk
    and no other (`abi::withheld::own`); all of them when it has none."""
    number -= 1 << 48
    if not 0 <= number < choose(24, 12):
        return 0xffffff << 7
    bits, left = 0, 12
    for place in reversed(range(24)):
        if left and choose(place, left) <= number:
            number -= choose(place, left)
            bits, left = bits | 1 << place + 7, left - 1
    return bits


def give_up(bits):
    """Runs in the new process, between its making and its program."""
    import ctypes
    held = ctypes.CDLL(None).syscall(*(ctypes.c_long(n) for n in (674, 25, bits, 0, 0, 0, 0)))
    if held < 0 or bits & ~held:
        raise OSError("the system did not take the limits of this service")


def limited(limits):
    """What `subprocess.Popen` needs to start a service within `limits`."""
    if limits is None:
        return {}
    import ctypes  # noqa: F401  (loaded here, once, and not in each new process)
    bits, name = LIMITS.fullmatch(limits).groups()
    bits, environment = int(bits), dict(os.environ)
    if name:
        home = os.path.join(OWN_FOLDERS, name)
        os.makedirs(home, exist_ok=True)
        bits |= own_bits(os.stat(home).st_ino)
        environment["HOME"] = home
    return {"preexec_fn": lambda: give_up(bits), "env": environment, "cwd": "/"}


class Package:
    # The limits DisplayOS gave with the version, or None: one a person brought
    # to this supervisor by hand, or of a DisplayOS that gave none.
    limits = None

    def __init__(self, name, version, manifest, manifest_text, entry, digest, directory, store=None,
                 entry_sha256=None):
        self.name, self.version = name, version
        self.manifest, self.manifest_text = manifest, manifest_text
        self.entry, self.digest, self.directory = entry, digest, directory
        self.entry_sha256 = entry_sha256
        # Where DisplayOS's `pkg add` put this version in the package store
        # ({"profile", "generation", "id"}), or None (an image's own version).
        self.store = store

    def command(self):
        return [sys.executable, "-I", "-S", "-B", self.entry]

    def summary(self):
        return {"name": self.name, "version": self.version, "sha256": self.digest}


def manifest_from_text(text):
    """The manifest of a bundle that carries only its text (TOML)."""
    try:
        import tomllib
    except ImportError as error:  # python older than 3.11
        raise Refused("説明書きの文を読めません（tomllib が無い）") from error
    try:
        return tomllib.loads(text)
    except ValueError as error:
        raise Refused("説明書きの文が TOML ではありません") from error


def install_bundle(raw, expected_digest, root):
    """Check a bundle against its announced SHA-256 and the live-swap contract, then place it."""
    if hashlib.sha256(raw).hexdigest() != expected_digest:
        raise Refused("SHA-256 が合いません")
    try:
        bundle = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as error:
        raise Refused("パッケージの中身が JSON ではありません") from error
    if not isinstance(bundle, dict) or bundle.get("schema") != BUNDLE_SCHEMA:
        raise Refused("パッケージの形が違います")
    manifest, files = bundle.get("manifest"), bundle.get("files")
    if manifest is None and isinstance(bundle.get("manifest_text"), str):
        # From the package store (DisplayOS's `pkg add`): the canonical manifest
        # as text, which the store already checked against its signature.
        manifest = manifest_from_text(bundle["manifest_text"])
    if not isinstance(manifest, dict) or not isinstance(files, dict) or not files:
        raise Refused("説明書きかファイルがありません")
    placed = {}
    for path, body in files.items():
        if not isinstance(body, dict):
            raise Refused("ファイルのパスが使えません: %r" % path)
        try:
            if isinstance(body.get("text"), str):
                content = body["text"].encode("utf-8")
            else:
                content = base64.b64decode(body.get("base64", ""), validate=True)
        except (ValueError, TypeError) as error:
            raise Refused("ファイルの中身が読めません: %s" % path) from error
        placed[path] = (content, body.get("sha256"))
    return install_files(manifest, bundle.get("manifest_text", ""), placed, expected_digest,
                         store_place(bundle.get("store")), root)


def install_from_store(request, root, packages=None):
    """Copy a version `pkg add` made current out of the mounted package store.
    The copy outlives the generation, so a rollback still has the old version."""
    text, files, place = request.get("manifest_text"), request.get("files"), store_place(request.get("store"))
    if not isinstance(text, str) or not isinstance(files, dict) or not files or place is None:
        raise Refused("deploy には manifest_text、files、store が要ります", "LIVE_SWAP_BAD_REQUEST")
    limits = request.get("limits")
    if limits is None and request.get("op") == "deploy-limited":
        raise Refused("deploy-limited には limits が要ります", "LIVE_SWAP_BAD_REQUEST")
    if limits is not None:
        words = LIMITS.fullmatch(limits) if isinstance(limits, str) else None
        if words is None or words[2] not in (None, request.get("service")):
            raise Refused("deploy の limits が読めません", "LIVE_SWAP_BAD_REQUEST")
    manifest = manifest_from_text(text)
    name = manifest.get("name")
    if name != request.get("service") or manifest.get("version") != request.get("version"):
        raise Refused("説明書きの名前か版が頼みと違います", "LIVE_SWAP_BAD_REQUEST")
    if not isinstance(name, str) or not NAME.fullmatch(name):
        raise Refused("名前が使えません")
    placed = {}
    for path, digest in files.items():
        if not path_ok(path):
            raise Refused("ファイルのパスが使えません: %r" % path)
        try:
            with open(os.path.join(packages or PACKAGES, name, path), "rb") as source:
                placed[path] = (source.read(), digest)
        except OSError as error:
            raise Refused("置き場から読めません: %s（%s）" % (path, error), "LIVE_SWAP_STORE_UNREADABLE",
                          "pkg verify で置き場を確かめる") from error
    package = install_files(manifest, text, placed, place["id"].split(":", 1)[1], place, root)
    package.limits = limits
    return package


def path_ok(path):
    return (isinstance(path, str) and bool(path) and not path.startswith("/")
            and not any(part in ("", ".", "..") for part in path.split("/")))


def install_files(manifest, manifest_text, files, digest, place, root):
    """Check a version's contract and its files, then put it under `root`.
    `files` maps a path to (bytes, expected SHA-256)."""
    name, version = manifest.get("name"), manifest.get("version")
    if not isinstance(name, str) or not NAME.fullmatch(name):
        raise Refused("名前が使えません")
    if not isinstance(version, str) or not VERSION.fullmatch(version):
        raise Refused("版が使えません")
    wanted = {"kind": "server", "apply": "live-swap", "runtime": "linux"}
    for key, value in wanted.items():
        if manifest.get(key) != value:
            raise Refused("%s = %r のパッケージだけを動かしたまま入れ替えます" % (key, value))
    if name == SUPERVISOR_NAME:
        supervisor = manifest.get("supervisor")
        if not isinstance(supervisor, dict) or supervisor.get("state") != STATE_SCHEMA:
            raise Refused("[supervisor] state = %r が要ります" % STATE_SCHEMA)
    else:
        service = manifest.get("service")
        if not isinstance(service, dict) or service.get("protocol") != PROTOCOL:
            raise Refused("[service] protocol = %r が要ります" % PROTOCOL)
    entries = manifest.get("entry")
    if not isinstance(entries, list) or len(entries) != 1 or not isinstance(entries[0], dict):
        raise Refused("[[entry]] を 1 つ書きます")
    entry = entries[0].get("path")
    if not isinstance(entry, str) or entry not in files:
        raise Refused("入口のファイルがパッケージにありません")
    directory = os.path.join(root, "store", name, version)
    for path, (content, expected) in files.items():
        if not path_ok(path):
            raise Refused("ファイルのパスが使えません: %r" % path)
        if hashlib.sha256(content).hexdigest() != expected:
            raise Refused("ファイルの SHA-256 が合いません: %s" % path)
    # The Linux compatibility layer has no rename yet (ENOSYS), so a version is
    # complete only once its marker, written last, names this bundle.
    marker = os.path.join(directory, ".kagiroi-live-swap-bundle")
    try:
        with open(marker) as existing:
            installed = existing.read().strip()
    except OSError:
        installed = None
    if installed is not None and installed != digest:
        # Packages are immutable: the same name and version must be the same bytes.
        raise Refused("同じ版の違う中身は入れません")
    if installed is None:
        for path, (content, _) in files.items():
            target = os.path.join(directory, path)
            os.makedirs(os.path.dirname(target), exist_ok=True)
            with open(target, "wb") as out:
                out.write(content)
        with open(marker, "w") as out:
            out.write(digest + "\n")
    return Package(name, version, manifest, manifest_text, os.path.join(directory, entry), digest,
                   directory, place, files[entry][1])


def supervisor_source(entry, expected):
    """Bind the program to the verified bundle, even across a previous handoff."""
    try:
        with open(entry, "rb") as source:
            body = source.read(MAX_BUNDLE_B64 + 1)
    except OSError:
        body = None
    if not body or len(body) > MAX_BUNDLE_B64 or hashlib.sha256(body).hexdigest() != expected:
        raise Refused("監督の実行ファイルを照合できません", "LIVE_SWAP_ENTRY_CHANGED",
                      "元の監督を維持し、検証済みのパッケージを確認する")
    return body


# The line that asks DisplayOS to follow a rollback in the package store
# (libraryOS/displayos/src/shell/pkg_rollback.rs, STORE_REQUEST). DisplayOS
# takes it out of the terminal and answers with {"op": "store_result", ...}.
STORE_REQUEST = "\x01kagiroi-store "
# With `--background` (DisplayOS started it, no terminal): one line per change
# of a running version, for the desktop to say (shell/pkg_live.rs):
# <event> <service> <from|-> <to|-> <stopped ms|-> <reason>
LIVE_EVENT = "\x01kagiroi-live "
LIVE_EVENTS = ("started", "applied", "rolled_back", "stopped", "outcome_unknown", "refused",
               "supervisor_applied", "supervisor_rolled_back", "retired")
PENDING_STORE_SCHEMA = "kagiroi.live_swap.pending_store.v1"
STORE_RESULT_EVENTS = {"rolled_back": "store_rolled_back", "marked": "store_marked",
                       "unchanged": "store_unchanged", "failed": "store_failed"}


def store_place(value):
    """The hand-off's `store` (profile, generation, id), checked; else None."""
    if not isinstance(value, dict):
        return None
    profile, generation, ident = value.get("profile"), value.get("generation"), value.get("id")
    if (profile not in ("system", "user") or type(generation) is not int or not 1 <= generation < 10**19
            or not isinstance(ident, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", ident)):
        return None
    return {"profile": profile, "generation": generation, "id": ident}


def store_reason(reason):
    """A rollback reason in the characters a store record takes (A-Za-z0-9._:=+-, 120)."""
    text = re.sub(r"[^A-Za-z0-9._:=+-]", "_", str(reason or "unknown"))[:120]
    return text or "unknown"


def matches_store_result(answer, asked):
    """Check DisplayOS's pkg_rollback::outcome_json before consuming a request."""
    sup = answer.get("supervisor")
    state = answer.get("state")
    if (not asked or answer.get("schema") != "kagiroi.pkg.rollback.v1"
            or not isinstance(state, str) or state not in STORE_RESULT_EVENTS
            or not isinstance(sup, dict) or type(sup.get("seq")) is not int
            or type(sup.get("at_unix_ms")) is not int
            or sup != asked["supervisor"]
            or answer.get("profile") != asked["store"]["profile"]
            or any(answer.get(field) != asked[field] for field in ("service", "version", "back_to", "reason"))
            or answer.get("role", "diagnostic_fallback") != "diagnostic_fallback"
            or answer.get("acceptance_eligible", False) is not False
            or answer.get("release_proof", False) is not False):
        return False

    def positive(value):
        return type(value) is int and 0 < value < 2**64

    fields = ("from", "to", "sequence", "record", "slot", "code", "why")
    if any(key not in answer for key in fields):
        return False
    frm, to, sequence, record, slot, code, why = (answer[key] for key in fields)
    if state != "rolled_back" and not isinstance(why, str):
        return False
    if state in ("failed", "unchanged"):
        return (all(value is None for value in (frm, to, sequence, record, slot))
                and (isinstance(code, str) and bool(code) if state == "failed" else code is None))
    if (not positive(frm) or not positive(sequence) or code is not None
            or type(slot) is not int or slot not in (0, 1)
            or not isinstance(record, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", record)):
        return False
    if state == "marked":
        # Another package may have advanced the store since this request.
        # DisplayOS recorded the rollback but did not switch generations.
        return to is None
    return frm == asked["store"]["generation"] and positive(to) and to < frm and why is None


class ChildHandle:
    """A worker adopted across exec: the same PID is still our child, but the
    Popen object stayed in the previous program. Only what Worker uses."""

    def __init__(self, pid, stdin_fd, stdout_fd):
        self.pid = pid
        self.returncode = None
        self.stdin = os.fdopen(stdin_fd, "wb", buffering=0) if stdin_fd is not None else None
        self.stdout = os.fdopen(stdout_fd, "rb", buffering=0) if stdout_fd is not None else None

    def poll(self):
        if self.returncode is None:
            try:
                pid, status = os.waitpid(self.pid, os.WNOHANG)
            except ChildProcessError:
                self.returncode = -255  # reaped elsewhere; its end is known, its status is not
                return self.returncode
            if pid:
                self.returncode = os.waitstatus_to_exitcode(status)
        return self.returncode

    def wait(self, timeout=None):
        deadline = None if timeout is None else now() + timeout
        while self.poll() is None:
            if deadline is not None and now() >= deadline:
                raise subprocess.TimeoutExpired(str(self.pid), timeout)
            time.sleep(0.02)
        return self.returncode

    def kill(self):
        os.kill(self.pid, signal.SIGKILL)


class Worker:
    """One incarnation of a service: its own process, generation and pipes."""

    @classmethod
    def adopt(cls, package, data):
        worker = cls.__new__(cls)
        worker.package, worker.generation = package, data["generation"]
        worker.timeout, worker.started = data["timeout"], data["started"]
        worker.deadline = data["deadline"]
        worker.pending = bytearray(base64.b64decode(data["pending_b64"]))
        worker.child = ChildHandle(data["pid"], data["stdin_fd"], data["stdout_fd"])
        os.set_blocking(worker.child.stdout.fileno(), False)
        os.set_blocking(worker.child.stdin.fileno(), False)
        return worker

    def snapshot(self):
        """What the next program needs to keep talking to this process. Its pipe
        ends must survive exec, so they are made inheritable here."""
        stdin_fd, stdout_fd = self.child.stdin.fileno(), self.child.stdout.fileno()
        os.set_inheritable(stdin_fd, True)
        os.set_inheritable(stdout_fd, True)
        return {"pid": self.child.pid, "stdin_fd": stdin_fd, "stdout_fd": stdout_fd,
                "generation": self.generation, "version": self.package.version,
                "timeout": self.timeout, "started": self.started, "deadline": self.deadline,
                "pending_b64": base64.b64encode(bytes(self.pending)).decode("ascii")}

    def __init__(self, package, generation, timeout):
        self.package, self.generation, self.timeout = package, generation, timeout
        self.started = now()
        self.deadline = self.started + timeout
        self.pending = bytearray()
        self.child = subprocess.Popen(package.command(), stdin=subprocess.PIPE,
                                      stdout=subprocess.PIPE, close_fds=True, bufsize=0,
                                      **limited(package.limits))
        os.set_blocking(self.child.stdout.fileno(), False)
        os.set_blocking(self.child.stdin.fileno(), False)

    def send(self, frame):
        P["send"](self.child.stdin.fileno(), frame, now() + min(self.timeout, 5.0))

    def frames(self):
        """Complete frames available now, and whether the worker closed its end.
        An oversized or malformed frame ends the incarnation."""
        out, closed = [], False
        while not closed:
            try:
                chunk = os.read(self.child.stdout.fileno(), P["MAX_FRAME"])
            except BlockingIOError:
                break
            if not chunk:
                closed = True
            self.pending.extend(chunk)
        while True:
            end = self.pending.find(b"\n")
            if end < 0:
                break
            raw = bytes(self.pending[:end])
            del self.pending[:end + 1]
            try:
                value = P["decode"](raw)
            except (ValueError, RecursionError) as error:
                raise ProtocolError("invalid response JSON") from error
            if not isinstance(value, dict):
                raise ProtocolError("invalid response object")
            out.append(value)
        if len(self.pending) >= P["MAX_FRAME"]:
            raise ProtocolError("unterminated or oversized frame")
        return out, closed

    def stop(self):
        """Reap this exact child. Raises when its end cannot be confirmed.

        Its stdin is closed first so a worker waiting for an ack ends on EOF; one
        that does not is sent SIGKILL. In the guest a signal to a process blocked
        in read() took more than 2 seconds to end it (2026-12-08), so the reap
        waits up to STOP_SECS.

        Unlike kagiroi-service's stop_worker, frames this closed generation wrote
        after the decision are dropped rather than refused: none of them was
        acknowledged, so no effect was granted and no state was committed by
        them. EOF must still follow, or another writer may hold the pipe."""
        record = {"dropped_bytes": 0}
        child = self.child
        try:
            child.stdin.close()
        except OSError:
            pass
        try:
            child.wait(timeout=0.2)
        except subprocess.TimeoutExpired:
            pass
        if child.poll() is None:
            try:
                os.kill(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            else:
                record["signal_sent"] = int(signal.SIGKILL)
        record["wait_status"] = child.wait(timeout=STOP_SECS)
        fd = child.stdout.fileno()
        try:
            while True:
                try:
                    chunk = os.read(fd, P["MAX_FRAME"])
                except BlockingIOError as error:
                    raise WorkerLost("writer still open after reap") from error
                if not chunk:
                    break
                record["dropped_bytes"] += len(chunk)
        finally:
            child.stdout.close()
        return record


class Service:
    def __init__(self, name, package, work, owner):
        self.name, self.owner = name, owner
        self.job = P["Job"](name, work)
        self.packages = {package.version: package}
        self.stable = package.version
        self.previous = None
        self.worker = None
        self.generation = 0
        self.trial = None
        self.pending = None
        self.restarts = 0
        self.last_checkpoint = None
        self.stopped = None
        self.handoff = None
        self.last_stop = None
        self.resumed_checkpoints = 0
        self.saved = None  # when progress was last kept, whether an effect was open, its number
        self.aux = None  # the part's stable core (`[service] host`), started once, never swapped

    FIELDS = ("stable", "previous", "generation", "trial", "pending", "restarts",
              "last_checkpoint", "stopped", "handoff", "last_stop")

    def start_aux(self, package):
        """Start the part's core once: `[service] host` names its arguments."""
        args = package.manifest.get("service", {}).get("host")
        if not args:
            return
        if not isinstance(args, list) or not all(isinstance(a, str) for a in args):
            raise Refused("[service] host は文字列の配列で書きます")
        err = open(os.path.join(self.owner.root, self.name + "-host.err"), "ab")
        try:
            child = subprocess.Popen(package.command() + args + [self.owner.root],
                                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=err, close_fds=True, **limited(package.limits))
        except (OSError, subprocess.SubprocessError) as error:
            raise WorkerLost("host_not_started") from error
        finally:
            err.close()
        self.aux = {"child": child, "version": package.version}
        self.owner.record(self, "host_started", to=package.version, pid=child.pid)

    def snapshot(self):
        job = self.job
        value = {k: getattr(self, k) for k in self.FIELDS}
        value.update(name=self.name, versions=sorted(self.packages),
                     job={"work": job.work, "step": job.step, "checkpoint": job.checkpoint,
                          "effect_open": job.effect_open, "result": job.result,
                          "finished": job.finished},
                     worker=None if self.worker is None else self.worker.snapshot(),
                     aux=None if self.aux is None else {"pid": self.aux["child"].pid,
                                                         "version": self.aux["version"]})
        return value

    @classmethod
    def restore(cls, data, owner, packages):
        versions = {v: packages[(data["name"], v)] for v in data["versions"]}
        service = cls(data["name"], versions[data["stable"]], data["job"]["work"], owner)
        service.packages = versions
        for key in cls.FIELDS:
            setattr(service, key, data[key])
        if service.trial is not None:
            service.trial["base"] = tuple(service.trial["base"])
        job = data["job"]
        service.job.step, service.job.checkpoint = job["step"], job["checkpoint"]
        service.job.effect_open, service.job.result = job["effect_open"], job["result"]
        service.job.finished = job["finished"]
        if data["worker"] is not None:
            w = data["worker"]
            service.worker = Worker.adopt(versions[w["version"]], w)
        if data.get("aux"):
            service.aux = {"child": ChildHandle(data["aux"]["pid"], None, None),
                           "version": data["aux"]["version"]}
        return service

    def settings(self, version):
        service = self.packages[version].manifest.get("service", {})
        healthy = service.get("healthy_checkpoints", 2)
        window = service.get("trial_secs", 5.0)
        progress = service.get("progress_secs", 5.0)
        return (int(healthy), float(window), float(progress))

    def start(self, version, reason):
        _, _, progress = self.settings(version)
        self.generation += 1
        try:
            self.worker = Worker(self.packages[version], self.generation, progress)
        except OSError as error:
            self.worker = None
            raise WorkerLost("start_failed:%s" % error.errno)
        except subprocess.SubprocessError:
            # Without its limits it does not start.
            self.worker = None
            raise WorkerLost("limits_not_taken")
        self.worker.send(self.job.resume(self.generation))
        if self.handoff is not None:
            self.handoff["new_started"] = now()
        self.owner.record(self, "started", to=version, reason=reason)

    @property
    def current(self):
        return self.worker.package.version if self.worker else None

    # Transitions -------------------------------------------------------------

    def save_progress(self, t):
        """Keep the committed checkpoint for the next supervisor.

        This process may end at any time without a word (SIGKILL), and so may the
        machine. DisplayOS then starts it again and names the services once more;
        `deploy` goes on from here. An external effect is noted before it is allowed: a supervisor that
        finds one open does not know whether it happened. While a version is on
        trial its checkpoints are kept only when an effect depends on them."""
        package = self.packages.get(self.current)
        if package is None or package.store is None:
            return
        effect = self.job.effect_open
        if self.saved is None:
            self.saved = (None, False, (self.owner.progress(self.name) or {}).get("number", 0))
        when, before, number = self.saved
        if effect == before and (self.trial is not None or (when is not None and t - when < SAVE_SECS)):
            return
        try:
            Swapd.write_state_to(self.owner.progress_path(self.name, (number + 1) % 2), {
                "schema": PROGRESS_SCHEMA, "number": number + 1, "service": self.name,
                "version": package.version, "generation": self.generation,
                "one_way": bool(package.manifest.get("service", {}).get("one_way")),
                "step": self.job.step, "checkpoint": self.job.checkpoint, "effect_open": effect})
        except OSError as error:
            if when is not None or not number:
                self.owner.record(self, "progress_not_kept", reason="errno_%s" % error.errno, quiet=True)
            self.saved = (t, effect, number)
            return
        self.saved = (t, effect, number + 1)

    def request_swap(self, version, at=None):
        if self.stopped:
            raise Refused("%s は止まっています（%s）" % (self.name, self.stopped), "LIVE_SWAP_STOPPED", "人が判断する。status の stopped を見る")
        if version not in self.packages:
            raise Refused("%s %s は入っていません（pkg で届けます）" % (self.name, version), "LIVE_SWAP_NOT_INSTALLED", "pkg begin で届ける")
        if self.trial or self.pending:
            raise Refused("ほかの入れ替えが進んでいます", "LIVE_SWAP_BUSY", "status で trial と pending が null になるのを待つ")
        if version == self.current:
            raise Refused("%s はもう %s で動いています" % (self.name, version), "LIVE_SWAP_SAME_VERSION", None)
        self.pending = {"to": version, "requested": now(), "at": at}
        self.owner.record(self, "swap_requested", to=version,
                          reason=None if at is None else "after_%.1fs" % (at - now()))

    def due(self):
        return self.pending is not None and (self.pending["at"] is None or now() >= self.pending["at"])

    def on_frame(self, frame):
        worker = self.worker
        op = frame.get("op")
        self.job.accept(worker.generation, frame)
        if op == "checkpoint":
            t = now()
            worker.deadline = t + worker.timeout
            self.last_checkpoint = t
            self.resumed_checkpoints += 1
            if self.trial is not None:
                self.trial["seen"] += 1
                if self.trial["first"] is None:
                    self.trial["first"] = t
                if self.trial["seen"] >= self.trial["healthy"]:
                    self.promote(t)
            self.save_progress(t)
            if self.due() and not self.job.effect_open:
                self.begin_handoff(t)
                return
            worker.send(self.job.frame(worker.generation, "ack"))
        elif op == "begin_effect":
            if self.trial is not None:
                self.trial["effects"] += 1
            self.save_progress(now())
            worker.send(self.job.frame(worker.generation, "ack"))
        else:
            self.reap(worker)
            self.worker = None
            self.stopped = "finished"
            self.owner.forget_progress(self.name)
            self.owner.record(self, "finished", reason=None, result=self.job.result)

    def begin_handoff(self, t):
        """At a committed checkpoint: reap the old worker, start the requested version."""
        old = self.worker.package.version
        target = self.pending["to"]
        self.handoff = {"requested": self.pending["requested"], "boundary": t}
        self.pending = None
        healthy, window, _ = self.settings(target)
        self.owner.record(self, "swapping", frm=old, to=target)
        if not self.reap(self.worker):
            return
        self.worker = None
        self.handoff["old_reaped"] = now()
        self.handoff["old_stop"] = self.last_stop
        self.trial = {"from": old, "to": target, "healthy": healthy, "window": window,
                      "deadline": None, "seen": 0, "effects": 0, "first": None,
                      "base": (self.job.step, copy.deepcopy(self.job.checkpoint))}
        try:
            self.start(target, "live_swap")
        except WorkerLost as error:
            self.fail(str(error))
            return
        self.trial["deadline"] = self.worker.started + window

    def promote(self, t):
        trial, handoff = self.trial, self.handoff or {}
        self.trial = None
        self.previous, self.stable = trial["from"], trial["to"]
        boundary = handoff.get("boundary")
        timings = {
            "request_to_boundary": ms(boundary - handoff["requested"]) if boundary else None,
            "boundary_to_old_reaped": ms(handoff["old_reaped"] - boundary) if boundary else None,
            "boundary_to_new_started": ms(handoff["new_started"] - boundary) if boundary else None,
            "boundary_to_first_checkpoint": ms(trial["first"] - boundary) if boundary else None,
            "boundary_to_healthy": ms(t - boundary) if boundary else None,
        }
        self.handoff = None
        self.owner.record(self, "applied", frm=trial["from"], to=trial["to"], timings_ms=timings,
                          stopped_worker=handoff.get("old_stop"))

    def fail(self, reason):
        """The running incarnation is gone or must go. Roll back a trial, else restart."""
        if self.worker is not None:
            worker, self.worker = self.worker, None
            if not self.reap(worker):
                return
        if self.job.effect_open:
            self.stopped = "outcome_unknown"
            self.owner.record(self, "outcome_unknown", reason=reason)
            return
        if self.trial is not None and self.packages[self.trial["to"]].manifest.get(
                "service", {}).get("one_way"):
            # A one-way version changed the checkpoint's shape: the previous
            # version could not read it, so stop instead of going back.
            trial, self.trial = self.trial, None
            self.stopped = "one_way_failed"
            self.owner.record(self, "stopped", frm=trial["to"], reason="one_way:%s" % reason)
            return
        if self.trial is not None:
            trial, self.trial = self.trial, None
            kept = "candidate_checkpoints"
            if trial["effects"] == 0:
                # Nothing left the service: the candidate's own progress is not trusted.
                self.job.step, self.job.checkpoint = trial["base"][0], copy.deepcopy(trial["base"][1])
                kept = "pre_swap_checkpoint"
            boundary = (self.handoff or {}).get("boundary")
            self.handoff = None
            rolled = self.owner.record(self, "rolled_back", frm=trial["to"], to=trial["from"], reason=reason,
                                       state=kept, stopped_worker=self.last_stop, timings_ms={
                                           "boundary_to_rollback": ms(now() - boundary) if boundary else None})
            self.owner.ask_store(self, rolled, self.packages.get(trial["to"]))
            target = trial["from"]
        else:
            if self.restarts >= 3:
                self.stopped = "exhausted"
                self.owner.record(self, "stopped", reason=reason)
                return
            self.restarts += 1
            target = self.stable
        try:
            self.start(target, "after_" + reason)
        except WorkerLost as error:
            self.stopped = "unavailable"
            self.owner.record(self, "stopped", reason=str(error))

    def reap(self, worker):
        """Stop and reap a worker. When its end cannot be confirmed in time and no
        external effect is open, it is set aside (its pipes closed, never acked
        again) and reaped later; otherwise the service stops as outcome_unknown.

        This differs from kagiroi-service, which stops on any unconfirmed end. A
        worker without an open grant can neither commit state nor be allowed an
        effect any more. In the guest on 2026-12-08 a SIGKILL to a sleeping worker
        once took more than 10 seconds to end it."""
        try:
            self.last_stop = worker.stop()
            return True
        except subprocess.TimeoutExpired as error:
            if self.job.effect_open:
                return self.unconfirmed(error)
            for stream in (worker.child.stdin, worker.child.stdout):
                try:
                    stream.close()
                except OSError:
                    pass
            self.owner.set_aside.append((self, worker))
            self.last_stop = {"set_aside_pid": worker.child.pid, "signal_sent": int(signal.SIGKILL)}
            self.owner.record(self, "stop_unconfirmed", reason="reap_timeout_%.0fs" % STOP_SECS,
                              pid=worker.child.pid, version=worker.package.version)
            return True
        except (ProtocolError, WorkerLost, OSError) as error:
            return self.unconfirmed(error)

    def put_down(self):
        """End what runs of it, between two checkpoints. False when the end of
        the worker could not be confirmed (recorded)."""
        if self.worker is not None and not self.reap(self.worker):
            return False
        if self.aux is not None:
            self.aux["child"].kill()
            self.aux["child"].wait(timeout=STOP_SECS)
            self.aux = None
        self.worker = None
        return True

    def unconfirmed(self, error):
        self.worker = None
        self.stopped = "outcome_unknown"
        self.owner.record(self, "outcome_unknown", reason="termination_unconfirmed:%s" % error)
        return False

    def tick(self, t):
        """Returns whether anything arrived from the worker."""
        if self.aux is not None and self.aux["child"].poll() is not None:
            self.owner.record(self, "host_exited", pid=self.aux["child"].pid,
                              wait_status=self.aux["child"].poll())
            self.aux = None
        if self.stopped or self.worker is None:
            return False
        try:
            frames, closed = self.worker.frames()
            for frame in frames:
                worker = self.worker
                self.on_frame(frame)
                if self.worker is not worker:
                    return True
        except WorkerLost as error:
            self.fail(str(error))
            return True
        except (ProtocolError, RecursionError, ValueError) as error:
            self.fail("protocol_error:%s" % error)
            return True
        if closed:
            self.fail("closed")
            return True
        if self.trial is not None and self.trial["deadline"] is not None and t >= self.trial["deadline"]:
            self.fail("no_health_within_%.1fs" % self.trial["window"])
        elif t >= self.worker.deadline:
            self.fail("deadline")
        return bool(frames)


class Swapd:
    def __init__(self, root=ROOT, out=sys.stdout, lasting=None):
        self.root, self.out = root, out
        os.makedirs(root, exist_ok=True)
        # Another root than the usual one keeps everything to itself.
        usual = root == "/tmp/kagiroi-live-swap"
        self.lasting = lasting or (LASTING if usual else root)
        self.placed = PLACED if usual else root
        for wait in (0.1,) * 30 + (None,):
            try:
                os.makedirs(self.lasting, exist_ok=True)
                break
            except BlockingIOError:
                # The disk is still being made ready: the machine just started.
                if wait is None:
                    self.lasting = root
                else:
                    time.sleep(wait)
            except OSError:
                self.lasting = root
                break
        self.session = os.urandom(4).hex()
        self.born = now()
        self.services = {}
        self.packages = {}
        self.seq = 0
        self.upload = None
        self.records = []
        self.set_aside = []
        self.pump = None  # the child that copies the terminal's lines to us (see run)
        self.partial = bytearray()
        self.pending_lines = []
        self.health = None  # while a new supervisor proves itself after exec
        self.store_asked = {}  # rollbacks DisplayOS has not answered yet
        self.later = {}  # deploys that wait for a swap in progress, by service

    def say(self, text):
        print(text, file=self.out, flush=True)

    def ask_store(self, service, record, package):
        """A version that came from the package store was rolled back: ask
        DisplayOS to follow it in the store (the previous generation and a
        rollback record). The answer comes back as `store_result`."""
        place = getattr(package, "store", None)
        if not place:
            return
        at = int(time.time() * 1000)
        reason = store_reason(record["reason"])
        words = ["rollback", service.name, record["from"], record["to"], place["profile"],
                 str(place["generation"]), self.session, str(record["seq"]), str(at), reason]
        self.store_asked[(self.session, record["seq"])] = {
            "service": service.name, "version": record["from"], "back_to": record["to"],
            "store": dict(place), "reason": reason,
            "supervisor": {"session": self.session, "seq": record["seq"], "at_unix_ms": at}}
        print(STORE_REQUEST + " ".join(words), file=self.out, flush=True)

    def store_result(self, request):
        """DisplayOS's answer to `ask_store`: kept in this supervisor's record."""
        sup = request.get("supervisor")
        seq = sup.get("seq") if isinstance(sup, dict) else None
        key = (self.session, seq)
        if type(seq) is not int or not matches_store_result(request, self.store_asked.get(key)):
            self.record(None, "refused", request="store_result", quiet=True,
                        reason="unmatched_store_result", code="LIVE_SWAP_UNMATCHED_STORE_RESULT")
            return
        event = STORE_RESULT_EVENTS[request["state"]]
        del self.store_asked[key]
        self.record(None, event, name=request.get("service"), frm=request.get("version"),
                    to=request.get("back_to"), reason=request.get("why") or request.get("reason"),
                    store={"profile": request.get("profile"), "from_generation": request.get("from"),
                           "to_generation": request.get("to"), "record": request.get("record"),
                           "sequence": request.get("sequence"), "code": request.get("code"),
                           "asked_seq": sup.get("seq")})

    def preload(self, folders=None):
        """Install the bundles the image carries (`*.json`, one package each).
        They are part of this supervisor's own package, so their SHA-256 is
        taken from the file; each is still checked like an upload."""
        if folders is None:
            own = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
            folders = [os.environ.get("KAGIROI_LIVE_SWAP_PRELOAD", ""),
                       os.path.join(own, PRELOAD_DIR), PRELOAD_DEFAULT]
        folder = next((f for f in folders if f and os.path.isdir(f)), None)
        if folder is None:
            return []
        loaded = []
        for name in sorted(os.listdir(folder)):
            if not name.endswith(".json"):
                continue
            try:
                with open(os.path.join(folder, name), "rb") as source:
                    raw = source.read()
                package = install_bundle(raw, hashlib.sha256(raw).hexdigest(), self.placed)
            except (OSError, Refused) as why:
                self.say("[入れ替え] 像の版 %s を入れませんでした: %s" % (name, why))
                continue
            self.packages[(package.name, package.version)] = package
            self.record(None, "installed", name=package.name, to=package.version, reason="preloaded",
                        package=package.summary(), quiet=True)
            loaded.append("%s %s" % (package.name, package.version))
        if loaded:
            self.say("[入れ替え] 像に入っていた版: %s" % "、".join(loaded))
        return loaded

    def record(self, service, event, frm=None, to=None, reason=None, name=None, quiet=False, **extra):
        self.seq += 1
        value = {
            "schema": RECORD_SCHEMA, "seq": self.seq, "session": self.session,
            "service": service.name if service else name, "event": event,
            "from": frm, "to": to, "reason": reason,
            "generation": service.generation if service else None,
            "step": service.job.step if service else None,
            "monotonic_ms": ms(now()), "supervisor_age_ms": ms(now() - self.born),
            "supervisor": SUPERVISOR_VERSION,
            "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
        }
        value.update(extra)
        self.records.append(value)
        try:
            with open(os.path.join(self.root, "swap-record.jsonl"), "a") as log:
                log.write(json.dumps(value, ensure_ascii=False, separators=(",", ":")) + "\n")
        except OSError as error:
            # The record stays in memory; the terminal line below still says what happened.
            value["record_file_error"] = error.errno
        if BACKGROUND and event in LIVE_EVENTS:
            paused = (value.get("timings_ms") or {}).get("boundary_to_first_checkpoint")
            words = [event, value["service"] or SUPERVISOR_NAME, frm or "-", to or "-",
                     "-" if paused is None else str(paused), store_reason(value.get("code") or reason)]
            print(LIVE_EVENT + " ".join(words), file=self.out, flush=True)
        if not quiet:
            self.say(self.describe(value))
        return value

    @staticmethod
    def describe(r):
        name = r["service"] or "-"
        event = r["event"]
        if event == "installed":
            return "[入れ替え] %s %s を受け取りました（sha256 %s…）" % (name, r["to"], r["package"]["sha256"][:12])
        if event == "started":
            return "[入れ替え] %s %s を起動しました（世代 %d、手順 %d から、%s）" % (
                name, r["to"], r["generation"], r["step"], r["reason"])
        if event == "swap_requested":
            return "[入れ替え] %s を %s に替えます。次の途中結果の確定で入れ替えます%s" % (
                name, r["to"], "" if not r["reason"] else "（" + r["reason"] + "）")
        if event == "swapping":
            return "[入れ替え] 入れ替え中: %s %s → %s（手順 %d の途中結果を渡す）" % (
                name, r["from"], r["to"], r["step"])
        if event == "applied":
            t = r["timings_ms"]
            return ("[入れ替え] 入れた: %s %s → %s。止まっていた間 %s ms（確定から新しい版の最初の途中結果まで）、"
                    "正常の確認まで %s ms" % (name, r["from"], r["to"], t["boundary_to_first_checkpoint"],
                                         t["boundary_to_healthy"]))
        if event == "rolled_back":
            return "[入れ替え] 戻した: %s %s → %s。理由 %s（%s から続ける）" % (
                name, r["from"], r["to"], r["reason"], "入れ替え前の途中結果" if r["state"] ==
                "pre_swap_checkpoint" else "新しい版の途中結果")
        if event == "host_started":
            return "[入れ替え] %s の中心（替えない部分）を起動しました（pid %d）" % (name, r["pid"])
        if event == "supervisor_swapping":
            return "[入れ替え] 監督を入れ替え中: %s → %s（子は止めずに渡す）" % (r["from"], r["to"])
        if event == "supervisor_applied":
            return "[入れ替え] 監督を入れた: %s → %s。exec から正常の確認まで %s ms、子 %s はそのまま" % (
                r["from"], r["to"], r["timings_ms"]["exec_to_healthy"], r["workers"])
        if event == "supervisor_rolled_back":
            return "[入れ替え] 監督を戻した: %s → %s。理由 %s、子 %s はそのまま" % (
                r["from"], r["to"], r["reason"], r["workers"])
        if event in ("store_rolled_back", "store_marked", "store_unchanged", "store_failed"):
            store = r.get("store") or {}
            if event == "store_rolled_back":
                return ("[入れ替え] 置き場の世代も戻した: %s 世代 %s → %s。%s %s に「戻した」の印"
                        "（同じ版は次から確認を求める）" % (store.get("profile"), store.get("from_generation"),
                                                 store.get("to_generation"), name, r["from"]))
            if event == "store_marked":
                return ("[入れ替え] 置き場の %s %s に「戻した」の印を付けた。世代は替えていない: %s" % (
                    name, r["from"], r["reason"]))
            if event == "store_unchanged":
                return "[入れ替え] 置き場は変えていない（%s %s）: %s" % (name, r["from"], r["reason"])
            return ("[入れ替え] 置き場の世代を戻せなかった（%s %s）: %s。pkg undo で前の世代に戻す" % (
                name, r["from"], r["reason"]))
        if event == "stop_unconfirmed":
            return "[入れ替え] %s %s の子（pid %d）の終わりを %s のうちに確かめられません。作用は許していないので、脇に置いて続けます" % (
                name, r["version"], r["pid"], r["reason"])
        if event == "reaped_late":
            return "[入れ替え] 脇に置いた %s %s の子（pid %d）を回収しました" % (name, r["version"], r["pid"])
        return "[入れ替え] %s: %s %s" % (name, event, r["reason"] or "")

    # Input -------------------------------------------------------------------

    def line(self, text):
        text = text.strip()
        if self.upload is not None:
            self.upload_line(text)
            return
        if text.startswith("{"):
            self.json_request(text)
            return
        words = text.split()
        if not words:
            return
        if words == ["status", "--json"]:
            self.reply(None, "status", True, result=self.status_value())
            return
        try:
            self.command(words, text)
        except OSError as error:
            self.say("[入れ替え] 断りました: %s" % error)
            return
        except (Refused, ValueError) as why:
            self.say("[入れ替え] 断りました: %s" % why)
            self.record(None, "refused", name=words[1] if len(words) > 1 else None,
                        reason=str(why), request=words[0], quiet=True,
                        code=getattr(why, "code", "LIVE_SWAP_BAD_REQUEST"))

    # Machine-readable requests ------------------------------------------------

    def reply(self, rid, op, ok, result=None, error=None):
        """One JSON line per request: `kagiroi.live_swap.reply.v1`."""
        write_reply(self.out, rid, op, ok, result, error)

    def json_request(self, text):
        """{"op": ..., "id": ...}. Swaps only start here: ask `status` (or
        `records` with `since`) to learn how they end."""
        rid, op = None, None
        try:
            try:
                request = json.loads(text)
            except ValueError as error:
                raise Refused("JSON ではありません: %s" % error, "LIVE_SWAP_BAD_JSON",
                              "1 行に 1 つの JSON の物を送る")
            if not isinstance(request, dict):
                raise Refused("JSON の物を送ります", "LIVE_SWAP_BAD_REQUEST", None)
            rid, op = request.get("id"), request.get("op")
            name, version = request.get("service"), request.get("version")
            if op == "store_result":
                # From DisplayOS, not a person: recorded, not answered.
                self.store_result(request)
                return
            if op == "status":
                result = self.status_value()
            elif op == "records":
                result = self.records_value(int(request.get("since", 0)), int(request.get("limit", 100)))
            elif op == "start":
                work = json.dumps(request.get("input") or {}, ensure_ascii=False)
                self.command(["start", str(name), str(version), work],
                             "start %s %s %s" % (name, version, work))
                result = {"accepted": True, "service": name, "version": version}
            elif op == "swap":
                words = ["swap", str(name), str(version)]
                if request.get("after_secs") is not None:
                    words += ["after", str(float(request["after_secs"]))]
                self.command(words, " ".join(words))
                result = {"accepted": True, "service": name, "to": version,
                          "watch": {"op": "status"}}
            elif op in ("deploy", "deploy-limited"):
                # A service with limits comes under a name of its own: a
                # supervisor from before them does not know it and starts nothing.
                result = {"accepted": True, "service": name, "to": version,
                          "state": self.deploy_when_free(request), "watch": {"op": "status"}}
            elif op == "keep":
                result = {"accepted": True, "retired": self.keep(request.get("services"))}
            elif op == "undo":
                self.command(["undo", str(name)], "undo %s" % name)
                result = {"accepted": True, "service": name, "to": self.services[name].pending["to"],
                          "watch": {"op": "status"}}
            elif op == "swap-supervisor":
                # The trampoline acknowledges the request only after exec succeeds.
                self.swap_supervisor(str(version), request=request)
                return
            elif op == "quit":
                self.reply(rid, op, True, result={"accepted": True})
                raise SystemExit(0)
            else:
                raise Refused("知らない op: %r" % op, "LIVE_SWAP_BAD_REQUEST",
                              "status、records、keep、deploy、deploy-limited、start、swap、undo、swap-supervisor、quit")
            self.reply(rid, op, True, result=result)
        except (Refused, ValueError, TypeError, KeyError) as error:
            if not isinstance(error, Refused):
                error = Refused(str(error), "LIVE_SWAP_BAD_REQUEST", None)
            self.reply(rid, op, False, error=error)
            self.record(None, "refused", reason=str(error), request=op, code=error.code, quiet=True)

    def status_value(self):
        t = now()
        services = []
        for name, svc in sorted(self.services.items()):
            trial = svc.trial
            services.append({
                "service": name, "current": svc.current,
                "pid": svc.worker.child.pid if svc.worker else None,
                "stable": svc.stable, "previous": svc.previous, "generation": svc.generation,
                "step": svc.job.step, "checkpoint": svc.job.checkpoint,
                "effect_open": svc.job.effect_open, "stopped": svc.stopped,
                "trial": None if trial is None else {
                    "from": trial["from"], "to": trial["to"], "seen": trial["seen"],
                    "healthy": trial["healthy"],
                    "ends_in_ms": ms(trial["deadline"] - t) if trial["deadline"] else None},
                "pending": None if svc.pending is None else {
                    "to": svc.pending["to"],
                    "after_ms": ms(svc.pending["at"] - t) if svc.pending["at"] else 0},
                "host_pid": svc.aux["child"].pid if svc.aux else None,
                "versions": sorted(svc.packages)})
        return {"schema": STATUS_SCHEMA, "supervisor": SUPERVISOR_VERSION, "session": self.session,
                "pid": os.getpid(), "supervisor_age_ms": ms(t - self.born), "monotonic_ms": ms(t),
                "last_seq": self.seq, "services": services,
                "installed": sorted("%s %s" % key for key in self.packages),
                "set_aside": [w.child.pid for _, w in self.set_aside]}

    def records_value(self, since, limit):
        """Records with seq > since, at most `limit` (1..500); `next` continues."""
        limit = max(1, min(500, limit))
        rows = []
        try:
            with open(os.path.join(self.root, "swap-record.jsonl"), encoding="utf-8") as log:
                for row in log:
                    try:
                        value = json.loads(row)
                    except ValueError:
                        continue
                    if value.get("seq", 0) > since:
                        rows.append(value)
        except OSError:
            rows = [r for r in self.records if r["seq"] > since]
        page = rows[:limit]
        more = len(rows) > limit
        return {"records": page, "next": page[-1]["seq"] if more else None,
                "last_seq": self.seq}

    def command(self, words, text):
        verb = words[0]
        if verb == "pkg" and len(words) == 4 and words[1] == "begin":
            digest, size = words[2], words[3]
            if not re.fullmatch(r"[0-9a-f]{64}", digest) or not size.isdigit():
                raise Refused("pkg begin <sha256> <base64 の長さ>")
            if int(size) > MAX_BUNDLE_B64:
                raise Refused("パッケージが大きすぎます")
            self.upload = {"digest": digest, "size": int(size), "parts": []}
            return
        if verb == "start" and len(words) >= 3:
            name, version = words[1], words[2]
            if name in self.services and not self.services[name].stopped:
                raise Refused("%s はもう動いています" % name, "LIVE_SWAP_ALREADY_RUNNING", "swap か undo で替える")
            package = self.packages.get((name, version))
            if package is None:
                raise Refused("%s %s は入っていません" % (name, version), "LIVE_SWAP_NOT_INSTALLED", "pkg begin で届ける")
            work = json.loads(text.split(None, 3)[3]) if len(words) > 3 else {}
            service = Service(name, package, work, self)
            for (n, v), p in self.packages.items():
                if n == name:
                    service.packages[v] = p
            self.services[name] = service
            try:
                service.start_aux(package)
                service.start(version, "first_start")
            except WorkerLost as error:
                service.stopped = "unavailable"
                raise Refused("起動できません: %s" % error)
            return
        if verb == "swap" and len(words) in (3, 5):
            service = self.service(words[1])
            at = None
            if len(words) == 5:
                if words[3] != "after":
                    raise Refused("swap <名前> <版> [after <秒>]")
                at = now() + float(words[4])
            service.request_swap(words[2], at)
            return
        if verb == "undo" and len(words) == 2:
            service = self.service(words[1])
            if service.previous is None:
                raise Refused("戻す前の版がありません", "LIVE_SWAP_NO_PREVIOUS", "status で previous を見る")
            service.request_swap(service.previous)
            return
        if verb == "swap-supervisor" and len(words) == 2:
            self.swap_supervisor(words[1])
            return
        if verb == "status":
            self.status()
            return
        if verb == "note":
            self.say("[入れ替え] メモを受け取りました: %s" % text[4:].strip())
            return
        if verb == "quit":
            raise SystemExit(0)
        raise Refused("使い方: pkg begin|start|swap|undo|swap-supervisor|status|records|note|quit", "LIVE_SWAP_BAD_REQUEST", "JSON なら {\"op\": \"status\"}")

    def service(self, name):
        service = self.services.get(name)
        if service is None:
            raise Refused("%s は動いていません" % name, "LIVE_SWAP_NOT_RUNNING", "start で起動する")
        return service

    def upload_line(self, text):
        upload = self.upload
        if text == "pkg end":
            self.upload = None
            encoded = "".join(upload["parts"])
            if len(encoded) != upload["size"]:
                self.say("[入れ替え] 断りました: 届いた長さ %d が %d と違います" % (len(encoded), upload["size"]))
                return
            try:
                raw = zlib.decompress(base64.b64decode(encoded, validate=True))
                package = install_bundle(raw, upload["digest"], self.placed)
            except (ValueError, zlib.error) as error:
                self.say("[入れ替え] 断りました: パッケージを読めません（%s）" % error)
                return
            except OSError as error:
                self.say("[入れ替え] 断りました: パッケージを置けません（%s）" % error)
                return
            except Refused as why:
                self.say("[入れ替え] 断りました: %s" % why)
                return
            self.installed(package)
            return
        if not re.fullmatch(r"[A-Za-z0-9+/=]{1,%d}" % MAX_LINE, text):
            self.upload = None
            self.say("[入れ替え] 断りました: パッケージの行が base64 ではありません")
            return
        upload["parts"].append(text)
        if sum(len(p) for p in upload["parts"]) > upload["size"]:
            self.upload = None
            self.say("[入れ替え] 断りました: 届いた長さが多すぎます")

    def installed(self, package):
        self.packages[(package.name, package.version)] = package
        if package.name in self.services:
            self.services[package.name].packages[package.version] = package
        self.record(None, "installed", name=package.name, to=package.version,
                    package=package.summary())

    def deploy_when_free(self, request):
        """`deploy`, or keep it until the swap or trial in progress has ended.
        A newer request for the same service replaces one that waits."""
        name = request.get("service")
        self.later.pop(name, None)
        try:
            return self.deploy(request)
        except Refused as why:
            if why.code != "LIVE_SWAP_BUSY":
                raise
            self.later[name] = request
            return "waiting"

    def keep(self, names):
        """Stop the services that came from the package store and are not among
        `names`, the servers of its current generation."""
        if not isinstance(names, list) or not all(isinstance(n, str) for n in names):
            raise Refused("keep には services（名前の配列）が要ります", "LIVE_SWAP_BAD_REQUEST")
        gone = []
        for name, service in list(self.services.items()):
            package = service.packages.get(service.current or service.stable)
            if name in names or package is None or package.store is None:
                continue
            if service.job.effect_open:
                raise Refused("%s は外への作用の途中です" % name, "LIVE_SWAP_BUSY", "少し待つ")
            if not service.put_down():
                continue  # recorded as outcome_unknown: a person decides
            self.later.pop(name, None)
            del self.services[name]
            self.forget_progress(name)
            self.record(None, "retired", name=name, frm=package.version, reason="not_in_generation")
            gone.append(name)
        return gone

    def deploy_waiting(self):
        for name, request in list(self.later.items()):
            service = self.services.get(name)
            if service is not None and not service.stopped and (
                    service.trial or service.pending or service.job.effect_open):
                continue
            try:
                self.deploy_when_free(request)
            except Refused as why:
                self.record(None, "refused", name=name, to=request.get("version"), reason=str(why),
                            request="deploy", code=why.code)

    def deploy(self, request):
        """Bring the running services to a version of the package store: start
        one that does not run, swap one that does, exchange this supervisor.
        DisplayOS sends it after an update and once after each start of this
        supervisor, so asking again for the version in use changes nothing."""
        package = install_from_store(request, self.placed)
        name, version = package.name, package.version
        if name == SUPERVISOR_NAME:
            if version == SUPERVISOR_VERSION:
                return "current"
            self.installed(package)
            self.swap_supervisor(version, request=request)
            return "swapping"  # not reached: exec replaced this program
        known = self.packages.get((name, version))
        if known is None or known.digest != package.digest or known.limits != package.limits:
            self.installed(package)
        service = self.services.get(name)
        if service is not None and not service.stopped:
            going = (service.trial or service.pending or {}).get("to")
            if version != (going or service.current):
                service.request_swap(version)
                return "swapping"
            if version != service.current or service.worker.package.limits == package.limits:
                return "swapping" if going else "current"
            # This very version runs, but within other limits: a supervisor that
            # knew of none started it. It starts again from its last checkpoint.
            if going or service.job.effect_open:
                raise Refused("%s は入れ替えか外への作用の途中です" % name, "LIVE_SWAP_BUSY", "少し待つ")
            if service.put_down():
                service.stopped = "limits_changed"
        if service is not None and service.stopped == "outcome_unknown":
            raise Refused("%s は外への作用の結果が分からないまま止まっています" % name, "LIVE_SWAP_STOPPED",
                          "人が結果を確かめてから、start で起動する")
        left = self.progress(name) if service is None else None
        if left is not None and left["effect_open"]:
            raise Refused("%s は外への作用の途中で監督が止まり、結果が分かりません" % name, "LIVE_SWAP_STOPPED",
                          "人が結果を確かめてから、%s を消す" % self.progress_path(name, "*"))
        if left is not None and left["one_way"] and left["version"] != version:
            left = None  # only the version that wrote it can read it
        fresh = Service(name, package, {}, self)
        for (other, v), p in self.packages.items():
            if other == name:
                fresh.packages[v] = p
        if service is not None and service.stopped != "finished":
            # It ran out of restarts: the new version goes on from its last checkpoint.
            fresh.job.step, fresh.job.checkpoint = service.job.step, service.job.checkpoint
            fresh.generation = service.generation
        if left is not None:
            # An earlier supervisor ended without a word: go on where it was.
            fresh.job.step, fresh.job.checkpoint = left["step"], left["checkpoint"]
            fresh.generation = left["generation"]
        self.services[name] = fresh
        try:
            fresh.start_aux(package)
            fresh.start(version, "deployed" if left is None else "resumed")
        except WorkerLost as error:
            fresh.stopped = "unavailable"
            raise Refused("起動できません: %s" % error, "LIVE_SWAP_START_FAILED") from error
        return "started"

    def status(self):
        self.say("[入れ替え] 監督 %s session=%s pid=%d 動いている時間 %.1f 秒、ゲストの単調時計 %.1f 秒%s" % (
            SUPERVISOR_VERSION, self.session, os.getpid(), now() - self.born, now(),
            "" if not self.set_aside else "、回収待ち %s" % [w.child.pid for _, w in self.set_aside]))
        for name, s in sorted(self.services.items()):
            self.say("  %s: 動いている版 %s（子 %s）、信頼している版 %s、前の版 %s、世代 %d、手順 %d、途中結果 %s%s" % (
                name, s.current, s.worker.child.pid if s.worker else None, s.stable, s.previous,
                s.generation, s.job.step,
                json.dumps(s.job.checkpoint, ensure_ascii=False),
                "" if not s.stopped else "、止まっている（%s）" % s.stopped))

    # Supervisor swap (stage S4) ------------------------------------------------

    def snapshot(self, successor=None):
        """Everything the next program needs. Worker pipe ends become inheritable."""
        pump = None
        if self.pump is not None:
            fd = self.pump.stdout.fileno()
            os.set_inheritable(fd, True)
            pump = {"pid": self.pump.pid, "fd": fd}
        return {
            "schema": STATE_SCHEMA, "written_by": SUPERVISOR_VERSION, "written_at": now(),
            "written_wall": time.time(),
            "root": self.root, "session": self.session, "born": self.born, "seq": self.seq,
            "packages": [{"name": p.name, "version": p.version, "manifest": p.manifest,
                          "manifest_text": p.manifest_text, "entry": p.entry, "digest": p.digest,
                          "store": p.store, "entry_sha256": p.entry_sha256, "limits": p.limits,
                          "directory": p.directory} for p in self.packages.values()],
            "services": [svc.snapshot() for svc in self.services.values()],
            "set_aside": [{"service": svc.name, "pid": w.child.pid, "version": w.package.version}
                          for svc, w in self.set_aside],
            "pending_lines": list(self.pending_lines), "pump": pump,
            "store_asked": list(self.store_asked.values()),
            "partial_b64": base64.b64encode(bytes(self.partial)).decode("ascii"),
            "previous_supervisor": {"version": SUPERVISOR_VERSION, "entry": SELF},
            "successor": successor,
        }

    def state_path(self):
        return os.path.join(self.root, "supervisor-state.json")

    def write_state(self, state):
        Swapd.write_state_to(self.state_path(), state)

    def progress_path(self, name, half):
        return os.path.join(self.lasting, "progress-%s.%s.json" % (name, half))

    def progress(self, name):
        """What `Service.save_progress` kept last. It writes two files in turn:
        the one it was writing when the supervisor ended does not count."""
        found = None
        for half in (0, 1):
            try:
                value = load_state(self.progress_path(name, half), PROGRESS_SCHEMA)
            except (OSError, ValueError):
                continue
            if value["service"] == name and (found is None or value["number"] > found["number"]):
                found = value
        return found

    def forget_progress(self, name):
        for half in (0, 1):
            try:
                os.unlink(self.progress_path(name, half))
            except OSError:
                pass

    @staticmethod
    def write_state_to(path, state):
        # No rename in the guest (L1): write in place; the digest line makes a torn write visible.
        body = json.dumps(state, ensure_ascii=False, separators=(",", ":"))
        with open(path, "w", encoding="utf-8") as out:
            out.write(body + "\n" + hashlib.sha256(body.encode("utf-8")).hexdigest() + "\n")

    def swap_supervisor(self, version, request=None):
        package = self.packages.get((SUPERVISOR_NAME, version))
        if package is None:
            raise Refused("監督 %s は入っていません（pkg で届けます）" % version, "LIVE_SWAP_NOT_INSTALLED", "pkg begin で届ける")
        if version == SUPERVISOR_VERSION:
            raise Refused("監督はもう %s です" % version, "LIVE_SWAP_SAME_VERSION", None)
        for svc in self.services.values():
            if svc.trial or svc.pending or svc.job.effect_open:
                raise Refused("%s が入れ替えか作用の途中です" % svc.name, "LIVE_SWAP_BUSY", "status で trial、pending、effect_open が消えるのを待つ")
        if self.upload is not None or self.health is not None:
            raise Refused("ほかの受け取りか監督の入れ替えが進んでいます", "LIVE_SWAP_BUSY", "少し待って status を見る")
        # Refusal must precede making any worker pipe inheritable or changing
        # the last good handoff. Never learn the checksum from the live file.
        supervisor_source(package.entry, package.entry_sha256)
        healthy = float(package.manifest.get("supervisor", {}).get("healthy_secs", 10))
        self.record(None, "supervisor_swapping", frm=SUPERVISOR_VERSION, to=version,
                    workers=self.worker_pids())
        state = self.snapshot({"version": version, "entry": package.entry, "healthy_secs": healthy,
                               "entry_sha256": package.entry_sha256})
        if request is not None:
            state["accept_id"] = request.get("id")
        argv = [sys.executable, "-I", "-S", "-B", SELF, "--trampoline", self.state_path()]
        try:
            self.write_state(state)
            sys.stdout.flush()
            os.execv(sys.executable, argv)
        except OSError as error:
            raise Refused("exec できません: %s" % error, "LIVE_SWAP_EXEC_FAILED", "監督は前の版のまま動いている")

    def worker_pids(self):
        return {name: svc.worker.child.pid for name, svc in sorted(self.services.items()) if svc.worker}

    @classmethod
    def from_state(cls, state, out=sys.stdout):
        # time.monotonic() may restart with exec (it does on macOS). Times in the
        # state are moved onto this program's clock through the wall clock.
        shift = (now() - (time.time() - state["written_wall"])) - state["written_at"]
        state = shift_times(state, shift)
        swapd = cls(root=state["root"], out=out)
        swapd.session, swapd.born, swapd.seq = state["session"], state["born"], state["seq"]
        for pending in state.get("store_asked", []):
            sup = pending["supervisor"]
            key = (sup["session"], sup["seq"])
            if (sup["session"] != swapd.session or type(sup["seq"]) is not int
                    or type(sup["at_unix_ms"]) is not int or sup["at_unix_ms"] < 0
                    or store_place(pending["store"]) is None
                    or not NAME.fullmatch(pending["service"])
                    or not VERSION.fullmatch(pending["version"]) or not VERSION.fullmatch(pending["back_to"])
                    or store_reason(pending["reason"]) != pending["reason"]
                    or not 0 < sup["seq"] <= swapd.seq or key in swapd.store_asked):
                raise ValueError("invalid pending store request")
            swapd.store_asked[key] = pending
        for p in state["packages"]:
            package = swapd.packages[(p["name"], p["version"])] = Package(
                p["name"], p["version"], p["manifest"], p["manifest_text"], p["entry"],
                p["digest"], p["directory"], store_place(p.get("store")), p.get("entry_sha256"))
            package.limits = p.get("limits")
        for data in state["services"]:
            svc = Service.restore(data, swapd, swapd.packages)
            swapd.services[svc.name] = svc
        for entry in state["set_aside"]:
            svc = swapd.services[entry["service"]]
            worker = Worker.__new__(Worker)
            worker.package = svc.packages[entry["version"]]
            worker.child = ChildHandle(entry["pid"], None, None)
            swapd.set_aside.append((svc, worker))
        swapd.pending_lines = list(state["pending_lines"])
        swapd.partial.extend(base64.b64decode(state["partial_b64"]))
        if state.get("pump"):
            swapd.pump = ChildHandle(state["pump"]["pid"], None, state["pump"]["fd"])
            os.set_blocking(swapd.pump.stdout.fileno(), False)
        return swapd

    def check_health(self, t):
        """A new supervisor is healthy once every running service committed a
        checkpoint through it; past its deadline it gives up (the trampoline
        then brings back the previous supervisor)."""
        health = self.health
        running = [svc for svc in self.services.values() if svc.worker is not None]
        if t >= health["deadline"] and not all(svc.resumed_checkpoints > 0 for svc in running):
            raise SuccessorUnhealthy("no_health_within_%.0fs" % health["secs"])
        if all(svc.resumed_checkpoints > 0 for svc in running):
            self.health = None
            health["healthy"]()
            self.record(None, "supervisor_applied", frm=health["from"], to=SUPERVISOR_VERSION,
                        workers=self.worker_pids(),
                        timings_ms={"exec_to_healthy": ms(t - health["exec_at"])})

    # Loop --------------------------------------------------------------------

    def tick(self):
        t = now()
        busy = False
        for service in list(self.services.values()):
            busy = service.tick(t) or busy
        if self.later and self.health is None:
            self.deploy_waiting()
        if self.health is not None:
            self.check_health(t)
        for entry in list(self.set_aside):
            service, worker = entry
            status = worker.child.poll()
            if status is not None:
                self.set_aside.remove(entry)
                self.record(service, "reaped_late", pid=worker.child.pid,
                            version=worker.package.version, wait_status=status)
        return busy

    def run(self, source_fd=0):
        """Copy terminal lines through a pump child, then tick the services.

        In the guest on 2026-12-08, stdin of a `run` program stayed blocking
        after os.set_blocking(0, False) (L3), and execve refused a process with a
        second thread (EBUSY, L4). So the blocking reads happen in a small child
        that writes into a pipe of ours, which does honour O_NONBLOCK; this
        process stays single-threaded and can exec its successor."""
        if self.pump is None:
            self.pump = subprocess.Popen([sys.executable, "-I", "-S", "-c", PUMP], stdin=source_fd,
                                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                         close_fds=True, bufsize=0)
            os.set_blocking(self.pump.stdout.fileno(), False)
        closed = False
        while True:
            arrived = False
            while self.pending_lines:
                arrived = True
                self.line(self.pending_lines.pop(0))
            if not closed:
                try:
                    chunk = os.read(self.pump.stdout.fileno(), MAX_LINE)
                except BlockingIOError:
                    chunk = None
                if chunk == b"":
                    closed = True
                elif chunk:
                    arrived = True
                    self.partial.extend(chunk)
                    while b"\n" in self.partial:
                        end = self.partial.index(b"\n")
                        text = bytes(self.partial[:end]).decode("utf-8", "replace")
                        del self.partial[:end + 1]
                        self.pending_lines.append(text)
                    if len(self.partial) > MAX_REQUEST:
                        self.partial.clear()
                    while self.pending_lines:
                        self.line(self.pending_lines.pop(0))
            if not self.tick() and not arrived:
                # Without a service there is only the next request to wait for.
                time.sleep(LOOP_SLEEP if self.services else IDLE_SLEEP)
            if closed and not any(s.worker for s in self.services.values()):
                return 0


# The pump: blocking reads of the terminal, written as they come.
PUMP = ("import os\n"
        "while True:\n"
        "    data = os.read(0, 4096)\n"
        "    if not data:\n"
        "        break\n"
        "    os.write(1, data)\n")


class SuccessorUnhealthy(Exception):
    """A new supervisor did not show health in time."""


def write_reply(out, rid, op, ok, result=None, error=None):
    value = {"schema": REPLY_SCHEMA, "id": rid, "op": op, "ok": ok}
    if ok:
        value["result"] = result
    else:
        value.update(code=getattr(error, "code", "LIVE_SWAP_BAD_REQUEST"),
                     message=str(error), hint=getattr(error, "hint", None))
    print(json.dumps(value, ensure_ascii=False, separators=(",", ":")), file=out, flush=True)


def shift_times(value, shift):
    """Rebase only supervisor clocks. Job and package data are opaque."""
    def move(owner, *keys):
        if owner is not None:
            for key in keys:
                if type(owner.get(key)) in (int, float):
                    owner[key] += shift

    state = copy.deepcopy(value)
    move(state, "born", "written_at")
    for service in state["services"]:
        move(service, "last_checkpoint")
        move(service["worker"], "started", "deadline")
        move(service["pending"], "requested", "at")
        move(service["trial"], "deadline", "first")
        move(service["handoff"], "requested", "boundary", "old_reaped", "new_started")
    return state


def load_state(path, schema=STATE_SCHEMA):
    with open(path, encoding="utf-8") as source:
        body, digest = source.read().split("\n")[:2]
    if hashlib.sha256(body.encode("utf-8")).hexdigest() != digest:
        raise ValueError("supervisor state digest mismatch")
    state = json.loads(body)
    if state.get("schema") != schema:
        raise ValueError("unknown supervisor state")
    return state


def resume_main(state_path, healthy=None, register_snapshot=None, after=None):
    """Entry of a supervisor that takes over a running one after exec.

    healthy: called once every running service committed through this program
    (the trampoline then stops watching). after: set when an older supervisor
    resumes because its successor failed."""
    state = load_state(state_path)
    swapd = Swapd.from_state(state)
    exec_at = now() - (time.time() - state["written_wall"])
    if register_snapshot is not None:
        register_snapshot(swapd.snapshot)
    if after is not None:
        swapd.record(None, "supervisor_rolled_back", frm=state["successor"]["version"],
                     to=SUPERVISOR_VERSION, reason=after, workers=swapd.worker_pids())
    elif healthy is not None:
        secs = float(state["successor"]["healthy_secs"])
        swapd.health = {"healthy": healthy, "from": state["written_by"], "exec_at": exec_at,
                        "secs": secs, "deadline": exec_at + secs}
    return run_until_quit(swapd)


def trampoline(state_path):
    """Run by the outgoing supervisor's own file after exec: load the successor
    in this process, and if it fails or stays unhealthy, exec the outgoing
    supervisor again with the most recent state. The workers never notice.

    No thread watches the successor (execve refuses a second thread in the
    guest, L4): the successor raises SuccessorUnhealthy past its deadline, and
    SIGALRM is a backstop for one that stops looping."""
    state = load_state(state_path)
    successor, previous = state["successor"], state["previous_supervisor"]
    if "accept_id" in state:
        write_reply(sys.stdout, state["accept_id"], "swap-supervisor", True,
                    result={"accepted": True, "to": successor["version"], "watch": {"op": "status"}})
    flags = {"healthy": False}
    snapshot = {}

    def fall_back(reason):
        try:
            if "take" in snapshot:
                fresh = snapshot["take"]()
                fresh.update(successor=successor, previous_supervisor=previous)
                Swapd.write_state_to(state_path, fresh)
        except Exception:  # the snapshot is a best effort; the original state is still there
            pass
        sys.stdout.flush()
        os.execv(sys.executable, [sys.executable, "-I", "-S", "-B", previous["entry"],
                                  "--resume", state_path, "--after", reason])

    def alarm(_signum, _frame):
        if not flags["healthy"]:
            raise SuccessorUnhealthy("no_health_within_%.0fs" % successor["healthy_secs"])

    def mark_healthy():
        flags["healthy"] = True
        signal.alarm(0)

    try:
        signal.signal(signal.SIGALRM, alarm)
        signal.alarm(int(successor["healthy_secs"]) + 2)
    except (OSError, ValueError):
        pass
    try:
        # Recheck after exec and use exactly those bytes. Opening the path
        # a third time here would lose the association with the handoff.
        entry = successor["entry"]
        program = supervisor_source(entry, successor.get("entry_sha256"))
        module = {"__file__": entry, "__name__": "kagiroi_live_swap_successor", "__package__": ""}
        exec(compile(program, entry, "exec"), module)
        if state.get("store_asked") and module.get("PENDING_STORE_SCHEMA") != PENDING_STORE_SCHEMA:
            raise SuccessorUnhealthy("pending_store_unsupported")
        return module["resume_main"](state_path, healthy=mark_healthy,
                                     register_snapshot=lambda take: snapshot.__setitem__("take", take))
    except BaseException as error:
        signal.alarm(0)
        if flags["healthy"]:
            raise
        if type(error).__name__ == "SuccessorUnhealthy":
            fall_back(str(error))
        fall_back("successor_failed:%s" % type(error).__name__)


def run_until_quit(swapd):
    try:
        return swapd.run()
    except (KeyboardInterrupt, SystemExit):
        for service in swapd.services.values():
            if service.worker is not None:
                service.reap(service.worker)
            if service.aux is not None:
                try:
                    service.aux["child"].kill()
                    service.aux["child"].wait(timeout=STOP_SECS)
                except (OSError, subprocess.TimeoutExpired):
                    pass
        if swapd.pump is not None:
            try:
                swapd.pump.kill()
                swapd.pump.wait(timeout=STOP_SECS)
            except (OSError, subprocess.TimeoutExpired):
                pass
        swapd.status()
        return 0


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if argv[:1] == ["--trampoline"] and len(argv) == 2:
        return trampoline(argv[1])
    if argv[:1] == ["--resume"] and len(argv) in (2, 4):
        return resume_main(argv[1], after=argv[3] if len(argv) == 4 else None)
    if argv == ["--background"]:
        # In the environment, so that it outlives an exchange of this program.
        global BACKGROUND
        BACKGROUND = True
        os.environ["KAGIROI_LIVE_SWAP_BACKGROUND"] = "1"
    swapd = Swapd()
    swapd.say("[入れ替え] 監督 %s を始めました session=%s pid=%d ゲストの単調時計 %.1f 秒 記録 %s" % (
        SUPERVISOR_VERSION, swapd.session, os.getpid(), now(),
        os.path.join(swapd.root, "swap-record.jsonl")))
    swapd.preload()
    return run_until_quit(swapd)


if __name__ == "__main__":
    sys.exit(main())
