"""An offline, terminal-owned live session for the guest's hello_world.

Build a literal replacement or a fixed compiler trial on an immutable seed.
The executable and its pipes stay open while Cargo builds. Only a probed generation can
take the next request. Nothing is installed on disk or sent to a network.
"""
import hashlib
import os
from pathlib import Path
import re
import runpy
import select
import subprocess
import time

BASE = "Hello from Kagiroi User Space!"
MAIN = Path("apps/hello_world/src/main.rs")
HELP = ("ask | status | stage TEXT | stage-edit [TEXT] | watch [off]\n"
        "tune (opt-level=2) | tune batch (one write) | apply N | discard | undo | quit")
FAILURES = (ValueError, RuntimeError, OSError, subprocess.SubprocessError)


def finish(child):
    if child.stdin is not None:
        child.stdin.close()
    try:
        child.wait(timeout=1)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait(timeout=3)
    if child.stdout is not None:
        child.stdout.close()


class Worker:
    """A private copy outlives replacement of the Cargo target."""
    def __init__(self, path, generation, text, source, image):
        self.path = path
        self.generation = generation
        self.text = text
        self.source = source
        self.image = image
        self.size = path.stat().st_size
        self.child = subprocess.Popen([str(path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                      stderr=subprocess.DEVNULL, bufsize=0)

    def label(self):
        return "v%d pid=%d" % (self.generation, self.child.pid)

    def query(self, number):
        if self.child.poll() is not None:
            raise RuntimeError("worker exited")
        tag = number.to_bytes(8, "big")
        expected = tag + self.text.encode("ascii") + b"\n"
        if self.child.stdin.write(tag) != len(tag):
            raise RuntimeError("short request")
        fd = self.child.stdout.fileno()
        poll = select.poll()
        poll.register(fd, select.POLLIN)
        end = time.monotonic() + 3
        actual = b""
        while len(actual) < len(expected):
            left = end - time.monotonic()
            if left <= 0 or not poll.poll(max(1, int(left * 1000))):
                raise RuntimeError("no reply from " + self.label())
            block = os.read(fd, len(expected) + 1 - len(actual))
            if not block or not expected.startswith(actual + block):
                raise RuntimeError("unexpected reply from " + self.label())
            actual += block
        if self.child.poll() is not None or poll.poll(0):
            raise RuntimeError("worker closed or sent extra data")
        return actual[8:-1].decode("ascii")

    def close(self):
        finish(self.child)
        self.path.unlink()


class Workspace:
    def __init__(self, builder, tester, shared):
        self.build = builder
        self.shared = shared
        self.path = builder["ROOT"]
        self.binary = tester["PROGRAM"]
        self.image_digest = tester["image_digest"]
        self.path.mkdir(mode=0o700)
        inventory = builder["INVENTORY"]
        builder["prepare_seed"](self.path, inventory)
        self.env = builder["build_environment"]()
        self.inputs = builder["input_paths"](inventory)
        if self.inputs.count(MAIN) != 1 or len(self.inputs) != len(set(self.inputs)):
            raise ValueError("invalid hello inventory")
        self.original = self.read(MAIN)
        self.fixed = {p: self.read(p) for p in self.inputs if p != MAIN}

    def read(self, path):
        return self.build["read_input"](self.path, path)

    def shared_digest(self):
        return self.shared(b"?")

    def greeting(self):
        return self.shared(b"G")

    def digest(self, main):
        h = hashlib.sha256()
        for path in self.inputs:
            data = main if path == MAIN else self.fixed[path]
            h.update(path.as_posix().encode() + b"\0" + hashlib.sha256(data).digest())
        return h.hexdigest()

    def start(self, text, edited, tune):
        if not re.fullmatch(r"[A-Za-z][A-Za-z0-9 ,.!?-]{0,63}", text):
            raise ValueError("use a short ASCII greeting")
        main = (self.original if text == BASE
                else self.build["candidate_source"](self.original, text))
        source = self.digest(main)
        if edited and (text == BASE or source != self.shared_digest()):
            raise ValueError("shared workspace does not match this edit")
        if any(self.read(path) != data for path, data in self.fixed.items()):
            raise ValueError("build inputs changed")
        (self.path / MAIN).write_bytes(main)
        if self.read(MAIN) != main:
            raise ValueError("source write failed")
        # No output of a failed build may be mistaken for a new executable.
        self.binary.unlink(missing_ok=True)
        with (self.path / "live.log").open("wb") as log:
            command = self.build["cargo_command"](source, tune=tune)
            child = subprocess.Popen(command, cwd=self.path,
                                     env=self.env, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL, stderr=log)
        return child, source

    def worker(self, generation, text, source):
        if self.digest(self.read(MAIN)) != source:
            raise ValueError("candidate source changed during build")
        image = self.image_digest(self.binary)
        path = self.path / ("hello-%d" % generation)
        with self.binary.open("rb") as src, path.open("xb") as dest:
            while chunk := src.read(65536):
                dest.write(chunk)
        try:
            path.chmod(0o700)
            if self.image_digest(path) != image:
                raise ValueError("executable copy changed")
            return Worker(path, generation, text, source, image)
        except BaseException:
            path.unlink(missing_ok=True)
            raise


# Only the installed image supplies code in Dawn. Host tests load the
# corresponding source from the checkout containing this module.
_here = Path(__file__).resolve()
_live = (Path("/usr/bin/kagiroi-live") if _here.is_relative_to("/opt/kagiroi/s2a-source")
         else _here.parents[4] / "apps/guest_service/live.py")
PairedTrial = runpy.run_path(str(_live))["PairedTrial"]


class Trial(PairedTrial):
    """Only compare two verified builds of the same application input."""

    def __init__(self, active, candidate):
        if active.source != candidate.source or active.text != candidate.text:
            raise ValueError("trial requires identical source and greeting")
        if active.image == candidate.image:
            raise ValueError("compiler produced the same image")
        super().__init__(active, candidate, active.text)

    def report(self, say):
        old, new = self.workers
        times, wins, faster = self.result()
        say("tune v%d -> v%d | %d pairs | %s faster %d/%d" %
            (old.generation, new.generation, self.PAIRS, new.recipe, wins, self.PAIRS))
        for worker, (median, p95) in zip(self.workers, times):
            say("v%d round trip: median %.2f us, p95 %.2f us, ELF %d bytes" %
                (worker.generation, median / 1000, p95 / 1000, worker.size))
        say("suggest %s | still serving v%d" %
            ("apply %d" % new.generation if faster else "keep v%d" % old.generation,
             old.generation))


class Session:
    def __init__(self, workspace, say):
        self.workspace = workspace
        self.say = say
        self.active = self.previous = self.staged = self.building = None
        self.trial = None
        self.watching = None
        self.generation = self.queries = self.requests = 0

    def probe(self, worker):
        self.queries += 1
        return worker.query(self.queries)

    def status(self):
        def version(worker):
            return str(worker.generation) if worker else "-"
        self.say("owner=%d active=%s staged=%s previous=%s building=%s requests=%d watch=%s" % (
            os.getpid(), version(self.active), version(self.staged), version(self.previous),
            self.generation if self.building else "-", self.requests, "on" if self.watching else "off"))
        if self.trial:
            self.say("comparing %d/%d pairs" % (max(0, self.trial.index), self.trial.PAIRS))

    def start(self, text, edited=False, *, tune=None):
        if self.watching:
            raise ValueError("use watch off first")
        if self.building or self.staged:
            raise ValueError("finish or discard the pending version first")
        if tune and (not self.active or self.active.recipe):
            raise ValueError("need an active baseline build")
        if not tune and self.active and self.active.text == text:
            raise ValueError("already active")
        started = time.monotonic()
        child, source = self.workspace.start(text, edited, tune)
        self.generation += 1
        self.building = child, text, source, started, edited, self.active if tune else None, tune
        self.say("building v%d, serving %s" % (self.generation,
                 self.active.label() if self.active else "after first build"))

    def watch_once(self, now):
        if not self.watching:
            return
        original, due, end = self.watching
        if now >= end:
            self.watching = None
            self.say("watch expired")
        elif now >= due:
            # Consume the authorization before any operation that may fail.
            # A completed build still needs an explicit apply with its number.
            self.watching = None
            try:
                current = self.workspace.greeting()
                if current == original:
                    self.watching = original, now + 1, end
                else:
                    self.start(current, edited=True)
            except FAILURES as exc:
                self.say("watch stopped: " + str(exc)[:160])

    def compare_pair(self):
        candidate = self.staged
        try:
            if self.trial.workers != (self.active, candidate):
                raise ValueError("active generation changed")
            if not self.trial.step(self.probe):
                return
            if candidate.edited and self.workspace.shared_digest() != candidate.source:
                raise ValueError("workspace changed during comparison")
            self.trial.report(self.say)
            self.trial = None
            self.say("apply %d to switch, or discard" % candidate.generation)
        except FAILURES as exc:
            self.trial = self.staged = None
            candidate.close()
            self.say("rejected v%d: %s" % (candidate.generation, exc))

    def poll(self):
        if self.active and self.active.child.poll() is not None:
            self.restore("worker exited")
        if self.trial:
            self.compare_pair()
            return
        self.watch_once(time.monotonic())
        if not self.building:
            return
        child, text, source, started, edited, baseline, tune = self.building
        code = child.poll()
        if code is None and time.monotonic() - started < 120:
            return
        self.building = None
        try:
            if code is None:
                finish(child)
                raise RuntimeError("build timed out")
            if code:
                raise RuntimeError("Cargo exited %d" % code)
            if baseline and baseline is not self.active:
                raise ValueError("active generation changed during build")
            new = self.workspace.worker(self.generation, text, source)
            try:
                new.edited = edited
                new.recipe = tune
                actual = self.probe(new)
                if baseline:
                    self.trial = Trial(baseline, new)
            except BaseException:
                new.close()
                raise
        except FAILURES as exc:
            if not self.active:
                raise
            self.say("rejected v%d: %s" % (self.generation, exc))
            return
        if self.active is None:
            self.active = new
            phase = "active"
        else:
            self.staged = new
            phase = "staged"
        self.say("%s %s %.2fs %s: %s" % (phase, new.label(), time.monotonic() - started,
                  "workspace" if edited else "private", actual))
        self.say("source=" + source)
        self.say("elf=" + new.image)
        if self.trial:
            self.say("comparing same source | ask, status or discard")
            return
        self.say("apply %d to switch, or discard" % new.generation if self.staged else HELP)

    def apply(self, number):
        new = self.staged
        if self.trial:
            raise ValueError("comparison still running")
        if not new or number != str(new.generation):
            raise ValueError("no matching staged generation")
        try:
            actual = self.probe(new)
            # An editor in another terminal can change the shared tree
            # during the build or while this version awaits a decision.
            if new.edited and self.workspace.shared_digest() != new.source:
                raise ValueError("workspace changed, stage the edit again")
        except FAILURES:
            self.staged = None
            new.close()
            raise
        older = self.previous
        self.previous, self.active, self.staged = self.active, new, None
        self.say("applied %s: %s" % (new.label(), actual))
        if older:
            older.close()

    def restore(self, reason):
        if not self.previous:
            raise RuntimeError("no healthy previous worker")
        actual = self.probe(self.previous)
        retired, self.active, self.previous = self.active, self.previous, None
        self.watching = None
        self.say("restored %s (%s): %s" % (self.active.label(), reason, actual))
        retired.close()

    def command(self, line):
        verb, _, text = line.partition(" ")
        if line == "status":
            self.status()
        elif line == "help":
            self.say(HELP)
        elif not self.active:
            raise ValueError("first build is still running")
        elif line == "ask":
            try:
                answer = self.probe(self.active)
            except FAILURES:
                self.restore("reply failed")
                raise RuntimeError("request not replayed")
            self.requests += 1
            self.say("#%d %s: %s" % (self.requests, self.active.label(), answer))
        elif line == "watch off":
            self.watching = None
            self.say("watch off")
        elif line == "watch":
            if self.staged or self.building or self.watching:
                raise ValueError("another change is pending")
            original = self.workspace.greeting()
            now = time.monotonic()
            self.watching = original, now + 1, now + 300
            self.say("watching for one greeting edit for 5 minutes | use apply N to switch")
        elif line == "stage-edit":
            self.start(self.workspace.greeting(), edited=True)
        elif line in ("tune", "tune batch"):
            self.start(self.active.text, self.active.edited, tune=text or "opt2")
        elif verb in ("stage", "stage-edit"):
            self.start(text, verb == "stage-edit")
        elif verb == "apply":
            self.apply(text)
        elif line == "discard" and self.staged:
            self.trial = None
            old, self.staged = self.staged, None
            old.close()
            self.say("discarded v%d" % old.generation)
        elif line == "undo":
            if self.staged or self.building:
                raise ValueError("finish the pending version first")
            self.restore("undo")
        else:
            raise ValueError(HELP)

    def close(self):
        # A single failed wait must not leave the other pipes and workers
        # behind. Close the write ends even when a child is already gone.
        error = None
        for child in (self.building, self.staged, self.previous, self.active):
            if child:
                try:
                    if child is self.building:
                        finish(child[0])
                    else:
                        child.close()
                except FAILURES as exc:
                    error = error or exc
        if error:
            raise error


class Commands:
    """Decode the same bounded input frames as the Dawn run wrapper."""
    def __init__(self):
        self.frames = self.line = b""

    def feed(self, chunk):
        self.frames += chunk
        while len(self.frames) >= 3:
            length = int.from_bytes(self.frames[1:3], "big")
            if length > 1024:
                raise ValueError("oversize terminal frame")
            if len(self.frames) < 3 + length:
                break
            kind, data = self.frames[:1], self.frames[3:3+length]
            self.frames = self.frames[3+length:]
            if kind in (b"D", b"S"):
                yield "quit"
                return
            if kind != b"I":
                raise ValueError("unexpected terminal frame")
            self.line += data
            while b"\n" in self.line:
                line, self.line = self.line.split(b"\n", 1)
                yield line.decode("ascii", errors="replace") if len(line) <= 128 else "help"
            if len(self.line) > 1024:
                raise ValueError("oversize command")


def terminal(peer, say, shared):
    build = runpy.run_path("/usr/local/bin/kagiroi-build-hello")
    test = runpy.run_path("/usr/local/bin/kagiroi-test-hello")
    session = Session(Workspace(build, test, shared), say)
    decoder = Commands()
    poll = select.poll()
    poll.register(peer, select.POLLIN)
    try:
        session.start(BASE)
        while True:
            session.poll()
            timeout = 50 if session.building else 500
            if not poll.poll(0 if session.trial else timeout):
                continue
            data = peer.recv(4096)
            if not data:
                return 1
            for line in decoder.feed(data):
                if line == "quit":
                    return 0
                try:
                    session.command(line)
                except FAILURES as exc:
                    say("refused: " + str(exc)[:160])
    finally:
        session.close()
