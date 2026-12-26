"""Host tests of the live-swap supervisor with real worker processes.

Run: python3 -I -S -B apps/live_swap/test_swapd.py
"""
import base64
import importlib.util
import io
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from unittest.mock import patch
import zlib

HERE = Path(__file__).resolve().parent
os.environ["KAGIROI_SERVICE_SUPERVISOR"] = str(HERE.parent / "guest_service" / "supervisor.py")


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


swapd = load("live_swap_swapd", HERE / "swapd.py")
bundle = load("live_swap_bundle", HERE / "bundle.py")
NAME = "live-swap-counter"
# Untimed counters can report each checkpoint within one drive() poll.
# The worker still waits for its real ack before it can commit again.
COUNTER_PERIOD = 0.005

# Extra versions for the edge cases, speaking the same public protocol.
CRASHING = """
import json, sys
json.loads(sys.stdin.readline())
sys.exit(3)
"""
COMMITS_THEN_DIES = """
import json, sys
r = json.loads(sys.stdin.readline())
frame = {k: r[k] for k in ('protocol', 'job', 'generation', 'step')}
print(json.dumps(dict(frame, op='checkpoint', state={'count': 888})), flush=True)
sys.stdin.readline()
sys.exit(3)
"""
WRONG_GENERATION = """
import json, sys
r = json.loads(sys.stdin.readline())
frame = {k: r[k] for k in ('protocol', 'job', 'generation', 'step')}
frame['generation'] += 7
print(json.dumps(dict(frame, op='checkpoint', state={'count': 999})), flush=True)
sys.stdin.readline()
"""
LATE_WRITER = """
import json, sys, time
r = json.loads(sys.stdin.readline())
frame = {k: r[k] for k in ('protocol', 'job', 'generation', 'step')}
time.sleep(0.6)  # after the trial window, while the supervisor is stopping us
print(json.dumps(dict(frame, op='checkpoint', state={'count': 777})), flush=True)
time.sleep(30)
"""
EFFECT_THEN_CHECKPOINT = """
import json, sys, time
r = json.loads(sys.stdin.readline())
frame = {k: r[k] for k in ('protocol', 'job', 'generation', 'step')}
count = (r['checkpoint'] or {}).get('count', 0)
while True:
    print(json.dumps(dict(frame, op='begin_effect')), flush=True)
    assert json.loads(sys.stdin.readline())['op'] == 'ack'
    time.sleep(0.3)  # the effect takes a while; no swap may happen meanwhile
    count += 1
    print(json.dumps(dict(frame, op='checkpoint', state={'count': count, 'by': 'effect'})), flush=True)
    frame['step'] += 1
    assert json.loads(sys.stdin.readline()) == dict(frame, op='ack')
"""


def recorded(folder, event, seconds=20):
    """Wait for the running supervisor's own record of an event."""
    path, deadline = Path(folder, "swap-record.jsonl"), time.monotonic() + seconds
    while time.monotonic() < deadline:
        rows = path.read_text().split("\n")[:-1] if path.exists() else []
        if any(json.loads(row)["event"] == event for row in rows):
            return
        time.sleep(0.02)
    raise AssertionError("the supervisor never recorded " + event)


class DaemonCase(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp())
        self.out = io.StringIO()
        self.daemon = swapd.Swapd(root=str(self.folder / "root"), out=self.out)

    def tearDown(self):
        for service in self.daemon.services.values():
            if service.worker is not None:
                service.reap(service.worker)
        shutil.rmtree(self.folder)

    def package(self, version, source=None, trial=1.0, healthy=2):
        """A package folder: one of the samples, or the given worker source."""
        target = self.folder / ("pkg-" + version)
        sample = HERE / "packages" / ("counter-" + version)
        if source is None and sample.is_dir():
            shutil.copytree(sample, target)
            manifest = (target / "kagiroi-package.toml").read_text()
        else:
            (target / "bin").mkdir(parents=True)
            (target / "bin" / "counter.py").write_text(source)
            manifest = (HERE / "packages" / "counter-1.0.0" / "kagiroi-package.toml").read_text()
            manifest = manifest.replace('version = "1.0.0"', 'version = "%s"' % version)
        manifest = manifest.replace("trial_secs = 20", "trial_secs = %s" % trial)
        manifest = manifest.replace("healthy_checkpoints = 2", "healthy_checkpoints = %d" % healthy)
        (target / "kagiroi-package.toml").write_text(manifest)
        return target

    def deliver(self, folder):
        for line in bundle.package_lines(folder):
            self.daemon.line(line)

    def drive(self, until, seconds=8.0):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            self.daemon.tick()
            if until():
                return
            time.sleep(0.01)
        self.fail("condition not reached; output:\n" + self.out.getvalue())

    def events(self, kind):
        return [r for r in self.daemon.records if r["event"] == kind]

    def start(self, period=COUNTER_PERIOD):
        self.deliver(self.package("1.0.0"))
        self.daemon.line('start %s 1.0.0 {"period":%s,"show_every":1000}' % (NAME, period))
        service = self.daemon.services[NAME]
        self.drive(lambda: service.job.step >= 3)
        return service



class LiveSwapTests(DaemonCase):
    def test_swap_hands_the_committed_count_over_and_undo_goes_back(self):
        service = self.start()
        self.deliver(self.package("2.0.0"))
        old_pid = service.worker.child.pid
        self.daemon.line("swap %s 2.0.0" % NAME)
        self.drive(lambda: self.events("applied"))
        swapping = self.events("swapping")[0]
        self.assertEqual(service.current, "2.0.0")
        self.assertEqual(service.stable, "2.0.0")
        self.assertEqual(service.previous, "1.0.0")
        self.assertNotEqual(service.worker.child.pid, old_pid)
        # The first state of 2.0.0 continues from what 1.0.0 committed at the boundary.
        self.drive(lambda: service.job.checkpoint.get("by") == "2.0.0")
        handed = swapping["step"]
        self.assertGreaterEqual(service.job.checkpoint["count"], handed + 1)
        applied = self.events("applied")[0]
        for key in ("boundary_to_first_checkpoint", "boundary_to_healthy", "boundary_to_new_started"):
            self.assertIsInstance(applied["timings_ms"][key], int)
        self.assertFalse(applied["acceptance_eligible"])
        self.assertEqual(applied["role"], "diagnostic_fallback")
        self.daemon.line("undo %s" % NAME)
        self.drive(lambda: len(self.events("applied")) == 2)
        self.assertEqual((service.stable, service.previous), ("1.0.0", "2.0.0"))

    def test_a_version_that_fails_its_trial_gives_the_state_back(self):
        """Silent, dead after one checkpoint of its own, another generation's frame, or a frame sent too late."""
        service = self.start(period=0.05)
        for version, source, trial, reason in (
                ("3.0.0", None, 0.5, "no_health_within_0.5s"), ("4.0.0", COMMITS_THEN_DIES, 5.0, "closed"),
                ("5.0.0", WRONG_GENERATION, 5.0, "protocol_error"), ("7.0.0", LATE_WRITER, 0.5, "no_health_within_0.5s")):
            with self.subTest(version):
                self.deliver(self.package(version, source, trial=trial))
                began = time.monotonic()
                self.daemon.line("swap %s %s" % (NAME, version))
                self.drive(lambda: self.events("rolled_back") and self.events("rolled_back")[-1]["from"] == version)
                self.assertLess(time.monotonic() - began, 4.0)
                rolled, before = self.events("rolled_back")[-1], self.events("swapping")[-1]["step"]
                self.assertEqual((rolled["to"], rolled["state"]), ("1.0.0", "pre_swap_checkpoint"))
                self.assertTrue(rolled["reason"].startswith(reason), rolled["reason"])
                if version == "7.0.0":
                    self.assertGreater(rolled["stopped_worker"]["dropped_bytes"], 0)
                    self.assertEqual(rolled["stopped_worker"]["signal_sent"], 9)
                self.drive(lambda: service.job.step > before + 2)
                self.assertEqual((service.current, service.stable, service.job.checkpoint["by"]), ("1.0.0",) * 3)
                self.assertLess(service.job.checkpoint["count"], 700)
        self.assertFalse(self.events("applied") + self.events("outcome_unknown"))

    def test_one_way_version_stops_instead_of_going_back(self):
        service = self.start()
        folder = self.package("3.0.0", trial=0.3)
        manifest = folder / "kagiroi-package.toml"
        manifest.write_text(manifest.read_text().replace("progress_secs", "one_way = true\nprogress_secs"))
        self.deliver(folder)
        self.daemon.line("swap %s 3.0.0" % NAME)
        self.drive(lambda: service.stopped == "one_way_failed", seconds=6)
        self.assertFalse(self.events("rolled_back"))
        self.assertEqual(self.events("stopped")[0]["reason"], "one_way:no_health_within_0.3s")

    def test_unconfirmed_end_without_a_grant_is_set_aside(self):
        service = self.start()
        self.deliver(self.package("3.0.0", trial=0.3))
        real_stop = swapd.Worker.stop

        def slow_stop(worker):
            if worker.package.version == "3.0.0":
                raise subprocess.TimeoutExpired(worker.package.command(), swapd.STOP_SECS)
            return real_stop(worker)

        swapd.Worker.stop = slow_stop
        try:
            self.daemon.line("swap %s 3.0.0" % NAME)
            self.drive(lambda: self.events("rolled_back"), seconds=6)
        finally:
            swapd.Worker.stop = real_stop
        self.assertEqual(len(self.events("stop_unconfirmed")), 1)
        self.assertNotIn("outcome_unknown", [r["event"] for r in self.daemon.records])
        self.drive(lambda: service.current == "1.0.0" and service.job.checkpoint["by"] == "1.0.0")
        aside = self.daemon.set_aside[0][1].child
        aside.kill()
        self.drive(lambda: self.events("reaped_late"))
        self.assertFalse(self.daemon.set_aside)

    def test_unconfirmed_end_with_an_open_effect_stops_the_service(self):
        self.deliver(self.package("6.0.0", EFFECT_THEN_CHECKPOINT))
        self.daemon.line('start %s 6.0.0 {"period":0.05}' % NAME)
        service = self.daemon.services[NAME]
        self.drive(lambda: service.job.effect_open)

        def slow_stop(worker):
            raise subprocess.TimeoutExpired(worker.package.command(), swapd.STOP_SECS)

        worker = service.worker
        real_stop, swapd.Worker.stop = swapd.Worker.stop, slow_stop
        try:
            service.fail("deadline")
        finally:
            swapd.Worker.stop = real_stop
            worker.child.kill()
            worker.child.wait()
        self.assertEqual(service.stopped, "outcome_unknown")
        self.assertFalse(self.events("stop_unconfirmed"))

    def test_swap_waits_while_an_effect_is_open(self):
        self.deliver(self.package("1.0.0"))
        self.deliver(self.package("6.0.0", EFFECT_THEN_CHECKPOINT))
        self.daemon.line('start %s 6.0.0 {"period":0.05}' % NAME)
        service = self.daemon.services[NAME]
        self.drive(lambda: service.job.effect_open)
        self.daemon.line("swap %s 1.0.0" % NAME)
        self.daemon.tick()
        self.assertEqual(service.current, "6.0.0")  # still inside the effect
        self.drive(lambda: self.events("applied"))
        swapping = self.events("swapping")[0]
        self.assertGreaterEqual(swapping["step"], 1)
        self.assertFalse(service.job.effect_open)

    def test_delayed_swap_waits_for_its_time(self):
        service = self.start(period=0.05)
        self.deliver(self.package("2.0.0"))
        self.daemon.line("swap %s 2.0.0 after 0.4" % NAME)
        self.drive(lambda: service.job.step >= 5)
        self.assertFalse(self.events("swapping"))
        self.drive(lambda: self.events("applied"))

    def test_refusals_leave_the_running_version_alone(self):
        service = self.start()
        self.daemon.line("swap %s 9.9.9" % NAME)
        self.daemon.line("swap nothing 1.0.0")
        self.daemon.line("swap %s 1.0.0" % NAME)
        self.assertEqual(len(self.events("refused")), 3)
        # A bundle whose bytes do not match the announced digest is not installed.
        lines = bundle.package_lines(self.package("2.0.0"))
        lines[0] = "pkg begin %s %s" % ("0" * 64, lines[0].split()[3])
        for line in lines:
            self.daemon.line(line)
        self.assertNotIn((NAME, "2.0.0"), self.daemon.packages)
        self.assertIn("SHA-256", self.out.getvalue())
        # Nor is one of another kind, or other bytes under an installed version.
        for version, old, new in (("2.0.0x", 'apply = "live-swap"', 'apply = "next-launch"'),
                                  ("1.0.0x", 'version = "1.0.0x"', 'version = "1.0.0"')):
            folder = self.package(version, "# other bytes\n")
            manifest = folder / "kagiroi-package.toml"
            manifest.write_text(manifest.read_text().replace(old, new))
            with self.assertRaises(swapd.Refused):
                swapd.install_bundle(*bundle.bundle(folder), str(self.folder / "root"))
        self.assertEqual(service.current, "1.0.0")

    @unittest.skipIf(sys.version_info < (3, 11), "tomllib (the guest has python3.11)")
    def test_a_bundle_from_the_package_store_is_installed_and_swapped_in(self):
        # What DisplayOS's `pkg add` writes into this terminal (shell/pkg.rs,
        # `handoff`): the store's canonical manifest as text, files in base64,
        # a stored zlib stream in 76-character lines, then a JSON swap request.
        service = self.start()
        source = (HERE / "packages" / "counter-2.0.0" / "bin" / "counter.py").read_bytes()
        text = (HERE / "packages" / "counter-1.0.0" / "kagiroi-package.toml").read_text()
        text = text.replace('version = "1.0.0"', 'version = "2.5.0"').replace("trial_secs = 20", "trial_secs = 1")
        text = "\n".join(l for l in text.splitlines() if not l.startswith("#"))
        raw = json.dumps({"files": {"bin/counter.py": {"base64": base64.b64encode(source).decode(),
                                                        "sha256": hashlib.sha256(source).hexdigest()}},
                          "manifest_text": text, "schema": swapd.BUNDLE_SCHEMA},
                         separators=(",", ":")).encode()
        encoded = base64.b64encode(zlib.compress(raw, 0)).decode()
        self.daemon.line("pkg begin %s %d" % (hashlib.sha256(raw).hexdigest(), len(encoded)))
        for i in range(0, len(encoded), 76):
            self.daemon.line(encoded[i:i + 76])
        self.daemon.line("pkg end")
        self.assertIn((NAME, "2.5.0"), self.daemon.packages)
        self.daemon.line('{"op":"swap","id":"pkg-add-2.5.0","service":"%s","version":"2.5.0"}' % NAME)
        self.drive(lambda: service.current == "2.5.0" and self.events("applied"))
        reply = [json.loads(l) for l in self.out.getvalue().splitlines() if l.startswith('{"schema":"kagiroi.live_swap.reply')]
        self.assertTrue(any(r["id"] == "pkg-add-2.5.0" and r["ok"] for r in reply))

    def deploy(self, version, body=None, generation=4, **more):
        """What DisplayOS sends after `pkg add`: the version is in the mounted store."""
        folder = HERE / "packages" / ("counter-" + version)
        text = (folder / "kagiroi-package.toml").read_text()
        source = body or (folder / "bin/counter.py").read_text()
        code = source.replace('"period", 0.5', f'"period", {COUNTER_PERIOD}').encode()
        target = Path(self.mount.name) / NAME / "bin/counter.py"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(code)
        ident = "sha256:" + hashlib.sha256(text.encode() + code).hexdigest()
        return self.daemon.deploy_when_free({
            "op": "deploy", "service": NAME, "version": version, "manifest_text": text,
            "files": {"bin/counter.py": hashlib.sha256(code).hexdigest()},
            "store": {"profile": "user", "generation": generation, "id": ident}, **more})

    def test_deploy_starts_swaps_and_is_idempotent_from_the_mounted_store(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        # The guest's Python has tomllib; a host's may not.
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml):
            self.assertEqual(self.deploy("1.0.0"), "started")
            service = self.daemon.services[NAME]
            self.drive(lambda: service.job.step >= 1)
            self.assertEqual(self.deploy("1.0.0"), "current")
            self.assertEqual(self.deploy("2.0.0", generation=5), "swapping")
            # Another update while that swap is on trial waits for its end.
            self.assertEqual(self.deploy("1.0.0", generation=6), "waiting")
            self.drive(lambda: service.current == "1.0.0" and service.trial is None and not self.daemon.later)
            events = [r["event"] for r in self.daemon.records]
            self.assertEqual(events.count("applied"), 2)
            self.assertEqual(service.packages["2.0.0"].store["generation"], 5)
            # What is read must be what the update named.
            with self.assertRaisesRegex(swapd.Refused, "SHA-256"):
                (Path(self.mount.name) / NAME / "bin/counter.py").write_text("changed")
                self.daemon.deploy({"service": NAME, "version": "2.0.0",
                                   "manifest_text": service.packages["2.0.0"].manifest_text,
                                   "files": {"bin/counter.py": "0" * 64},
                                   "store": service.packages["2.0.0"].store})
            self.assertEqual(service.current, "1.0.0")
            # The generation still has it, then it does not.
            self.assertEqual(self.daemon.keep([NAME, "other"]), [])
            self.assertEqual(self.daemon.keep(["other"]), [NAME])
            self.assertEqual(self.daemon.services, {})
            self.assertEqual(self.deploy("1.0.0", generation=7), "started")

    def test_a_service_starts_within_the_limits_the_desktop_gives(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        own, took = self.folder / "own", self.folder / "took"

        def give_up(bits):
            # In the new process: what it gave up, by the process it is.
            Path(str(took) + str(os.getpid())).write_text(str(bits))
        body = (HERE / "packages/counter-1.0.0/bin/counter.py").read_text()
        body = body.replace("def serve(", "import os\nopen(os.environ['HOME'] + '/here', 'w').write(os.getcwd())\ndef serve(", 1)
        with patch.object(swapd, "PACKAGES", self.mount.name), patch.object(swapd, "OWN_FOLDERS", str(own)), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml), patch.object(swapd, "give_up", give_up):
            self.assertEqual(self.deploy("1.0.0", body, limits="115/" + NAME), "started")
            service = self.daemon.services[NAME]
            self.drive(lambda: service.job.step >= 1)
            given = int(Path(str(took) + str(service.worker.child.pid)).read_text())
            self.assertEqual(given, 115 | swapd.own_bits(os.stat(own / NAME).st_ino))
            self.assertEqual((own / NAME / "here").read_text(), "/")
            # Another supervisor starts it no freer.
            kept = json.loads(json.dumps(self.daemon.snapshot()["packages"]))
            self.assertEqual([p["limits"] for p in kept], ["115/" + NAME])

            for limits in ("115/other", "all", "", 115, "115/../x", None):
                with self.assertRaisesRegex(swapd.Refused, "limits"):
                    self.deploy("2.0.0", op="deploy-limited", limits=limits)

            # The same version within other limits: again from its checkpoint.
            step, before = service.job.step, service.worker.child.pid
            self.assertEqual(self.deploy("1.0.0", body, limits="127/" + NAME), "started")
            service = self.daemon.services[NAME]
            self.assertNotEqual(service.worker.child.pid, before)
            self.assertGreaterEqual(service.job.step, step)
            self.drive(lambda: service.job.step > step)
            given = int(Path(str(took) + str(service.worker.child.pid)).read_text())
            self.assertEqual(given & 127, 127)
            self.assertEqual(self.deploy("1.0.0", body, limits="127/" + NAME), "current")

            def refuse(bits):
                raise OSError("not here")
            with patch.object(swapd, "give_up", refuse):
                self.assertEqual(self.deploy("2.0.0", limits="127/" + NAME, generation=5), "swapping")
                self.drive(lambda: service.stopped is not None)
            self.assertFalse(service.current)
            self.assertIn("limits_not_taken", str(self.events("stopped")[-1]))

    def test_a_service_of_a_supervisor_without_limits_gets_them_from_the_next(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "OWN_FOLDERS", str(self.folder / "own")), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml), \
                patch.object(swapd, "give_up", lambda bits: None):
            self.assertEqual(self.deploy("1.0.0"), "started")
            service = self.daemon.services[NAME]
            self.drive(lambda: service.job.step >= 1)
            # Not between a grant and the end of its effect.
            with patch.object(service.job, "effect_open", True):
                self.assertEqual(self.deploy("1.0.0", op="deploy-limited", limits="127/" + NAME), "waiting")
                self.daemon.deploy_waiting()
                self.assertIn(NAME, self.daemon.later)
            self.daemon.deploy_waiting()
            self.assertEqual(self.daemon.later, {})
            now = self.daemon.services[NAME]
            self.assertIsNot(now, service)
            self.assertEqual(now.worker.package.limits, "127/" + NAME)
            self.assertGreaterEqual(now.job.step, service.job.step)

    def test_the_own_folder_is_told_as_the_programs_runner_tells_it(self):
        runner = (HERE.parents[1] / "libraryOS/displayos/src/runtime/run_job_wrapper.py").read_text()
        lines = runner.split("own, left, number =", 1)[1].split('os.environ["HOME"]', 1)[0]
        lines = textwrap.dedent(" " * 8 + "own, left, number =" + lines)
        import types
        for number in (0, 1, 2, 4095, 65537, 2704155, 2704156, 1 << 40):
            for ino in (number, number + (1 << 48)):
                held = {"os": types.SimpleNamespace(stat=lambda _: types.SimpleNamespace(st_ino=ino)), "home": ""}
                exec(lines, held)
                self.assertEqual(swapd.own_bits(ino), held["own"], ino)

    def lose_the_supervisor(self):
        """It ends without a word (SIGKILL): its workers lose their input, the files stay."""
        for service in self.daemon.services.values():
            service.reap(service.worker)
        self.daemon = swapd.Swapd(root=self.daemon.root, out=self.out)

    def test_a_service_goes_on_where_a_lost_supervisor_left_it(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        count = lambda: (self.daemon.services[NAME].job.checkpoint or {}).get("count", 0)
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml), \
                patch.object(swapd, "SAVE_SECS", 0.0):
            self.assertEqual(self.deploy("1.0.0"), "started")
            self.drive(lambda: count() >= 3)
            before, generation = count(), self.daemon.services[NAME].generation
            self.lose_the_supervisor()
            # A newer version may be in use by then: it reads the same checkpoint.
            self.assertEqual(self.deploy("2.0.0", generation=5), "started")
            self.assertEqual(self.events("started")[0]["reason"], "resumed")
            self.assertEqual(count(), before)
            self.assertGreater(self.daemon.services[NAME].generation, generation)
            self.drive(lambda: count() > before)
            # The file that was being written then does not count.
            halves = [Path(self.daemon.progress_path(NAME, half)) for half in (0, 1)]
            newest = self.daemon.progress(NAME)["number"]
            halves[newest % 2].write_text('{"schema":"kagiroi.live_swap.prog')
            self.assertEqual(self.daemon.progress(NAME)["number"], newest - 1)
            # A service that leaves the generation leaves nothing behind.
            self.assertEqual(self.daemon.keep([]), [NAME])
            self.assertFalse(any(half.exists() for half in halves))
            self.assertEqual(self.deploy("1.0.0", generation=6), "started")
            self.assertEqual(count(), 0)

    def test_a_service_goes_on_after_the_machine_was_restarted(self):
        self.mount, disk = tempfile.TemporaryDirectory(), tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        self.addCleanup(disk.cleanup)
        count = lambda: (self.daemon.services[NAME].job.checkpoint or {}).get("count", 0)
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml), \
                patch.object(swapd, "SAVE_SECS", 0.0):
            lasting = Path(disk.name) / "home/services"
            self.daemon = swapd.Swapd(root=self.daemon.root, out=self.out, lasting=str(lasting))
            self.deploy("1.0.0")
            self.drive(lambda: count() >= 3)
            before = count()
            for service in self.daemon.services.values():
                service.reap(service.worker)
            # What was in memory is gone; the disk is there.
            with tempfile.TemporaryDirectory() as fresh:
                self.daemon = swapd.Swapd(root=fresh, out=self.out, lasting=str(lasting))
                self.assertEqual(self.deploy("1.0.0"), "started")
                self.assertEqual(self.events("started")[0]["reason"], "resumed")
                self.assertEqual(count(), before)
                self.daemon.keep([])
            self.assertEqual(list(lasting.iterdir()), [])
            # Without a place on a disk it keeps to its own root.
            blocked = Path(disk.name) / "file"
            blocked.write_text("")
            daemon = swapd.Swapd(root=disk.name, out=self.out, lasting=str(blocked / "x"))
            self.assertEqual(daemon.lasting, disk.name)
            # A disk that is not ready yet is waited for.
            answers = [BlockingIOError(), BlockingIOError(), None]
            with patch.object(swapd.time, "sleep"), patch.object(swapd.os, "makedirs") as made:
                made.side_effect = [None] + answers
                daemon = swapd.Swapd(root=disk.name, out=self.out, lasting="/later")
            self.assertEqual((daemon.lasting, made.call_count), ("/later", 4))

    def test_an_effect_that_was_open_when_the_supervisor_ended_is_not_repeated(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml):
            self.deploy("1.0.0", EFFECT_THEN_CHECKPOINT)
            self.drive(lambda: self.daemon.services[NAME].job.effect_open)
            self.assertTrue(self.daemon.progress(NAME)["effect_open"])
            self.lose_the_supervisor()
            with self.assertRaisesRegex(swapd.Refused, "結果が分かりません"):
                self.deploy("1.0.0", EFFECT_THEN_CHECKPOINT)
            self.assertEqual(self.daemon.services, {})

    def test_a_trial_keeps_what_the_version_before_it_committed(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml), \
                patch.object(swapd, "SAVE_SECS", 0.0):
            self.deploy("1.0.0")
            service = self.daemon.services[NAME]
            self.drive(lambda: service.job.step >= 2)
            with patch.object(service, "settings", lambda version: (1000, 30.0, 5.0)):
                self.deploy("2.0.0", generation=5)
                self.drive(lambda: service.trial is not None and service.trial["seen"] >= 3)
            kept = self.daemon.progress(NAME)
            self.assertEqual((kept["version"], kept["step"]), ("1.0.0", service.trial["base"][0]))

    def test_deploy_of_a_fixed_version_goes_on_after_the_restarts_ran_out(self):
        self.mount = tempfile.TemporaryDirectory()
        self.addCleanup(self.mount.cleanup)
        # The guest's Python has tomllib; a host's may not.
        with patch.object(swapd, "PACKAGES", self.mount.name), \
                patch.object(swapd, "manifest_from_text", bundle.parse_toml):
            self.deploy("1.0.0", CRASHING)
            self.drive(lambda: self.daemon.services[NAME].stopped == "exhausted")
            self.assertEqual(self.deploy("2.0.0"), "started")
            self.drive(lambda: self.daemon.services[NAME].job.step >= 1)

    def test_a_supervisor_in_the_background_tells_the_desktop_of_each_change(self):
        out = io.StringIO()
        self.daemon.out = out
        with patch.object(swapd, "BACKGROUND", True):
            self.daemon.record(None, "applied", name=NAME, frm="1", to="2",
                              timings_ms={"boundary_to_first_checkpoint": 41, "boundary_to_healthy": 90})
            self.daemon.record(None, "installed", name=NAME, to="2", package={"sha256": "0" * 64}, quiet=True)
        told = [line[len(swapd.LIVE_EVENT):] for line in out.getvalue().splitlines()
                if line.startswith(swapd.LIVE_EVENT)]
        self.assertEqual(told, ["applied %s 1 2 41 unknown" % NAME])

    def test_a_store_version_that_fails_its_trial_asks_the_store_to_follow(self):
        # A version `pkg add` handed over (with its place in the store) is
        # rolled back: the supervisor writes the line DisplayOS takes out of
        # the terminal (shell/pkg_rollback.rs) and records DisplayOS's answer.
        service = self.start()
        place = {"profile": "system", "generation": 5, "id": "sha256:" + "ab" * 32}
        # The manifest as a table (no tomllib on an older host python); the
        # store's place rides in the bundle the way `handoff` writes it.
        value = json.loads(bundle.bundle(self.package("5.0.0", CRASHING, trial=5.0))[0])
        value["store"] = place
        raw = json.dumps(value, separators=(",", ":")).encode()
        encoded = base64.b64encode(zlib.compress(raw, 0)).decode()
        self.daemon.line("pkg begin %s %d" % (hashlib.sha256(raw).hexdigest(), len(encoded)))
        for i in range(0, len(encoded), 76):
            self.daemon.line(encoded[i:i + 76])
        self.daemon.line("pkg end")
        self.assertEqual(self.daemon.packages[(NAME, "5.0.0")].store, place)
        self.daemon.line("swap %s 5.0.0" % NAME)
        self.drive(lambda: self.events("rolled_back"))
        rolled = self.events("rolled_back")[0]
        asks = [l for l in self.out.getvalue().splitlines() if l.startswith(swapd.STORE_REQUEST)]
        self.assertEqual(len(asks), 1, self.out.getvalue())
        words = asks[0][len(swapd.STORE_REQUEST):].split(" ")
        self.assertEqual(words[:8], ["rollback", NAME, "5.0.0", "1.0.0", "system", "5",
                                     self.daemon.session, str(rolled["seq"])])
        self.assertTrue(words[8].isdigit())
        self.assertEqual(words[9], "closed")
        # The image's own versions (no place in the store) ask nothing.
        self.deliver(self.package("4.0.0", CRASHING, trial=5.0))
        self.daemon.line("swap %s 4.0.0" % NAME)
        self.drive(lambda: len(self.events("rolled_back")) == 2)
        self.assertEqual(len([l for l in self.out.getvalue().splitlines()
                              if l.startswith(swapd.STORE_REQUEST)]), 1)
        # DisplayOS's answer is recorded, not replied to.
        before = self.out.getvalue()
        answer = {"op": "store_result", "schema": "kagiroi.pkg.rollback.v1", "state": "rolled_back",
                  "code": None, "why": None, "service": NAME, "version": "5.0.0", "back_to": "1.0.0",
                  "profile": "system", "from": 5, "to": 4, "record": "sha256:" + "cd" * 32,
                  "sequence": 9, "slot": 0, "supervisor": {"session": self.daemon.session,
                                                           "seq": rolled["seq"], "at_unix_ms": int(words[8])},
                  "reason": "closed"}
        self.daemon.line(json.dumps(answer))
        stored = self.events("store_rolled_back")
        self.assertEqual(len(stored), 1)
        self.assertEqual(stored[0]["store"]["from_generation"], 5)
        self.assertEqual(stored[0]["store"]["to_generation"], 4)
        self.assertEqual(stored[0]["store"]["asked_seq"], rolled["seq"])
        said = self.out.getvalue()[len(before):]
        self.assertIn("置き場の世代も戻した: system 世代 5 → 4", said)
        self.assertNotIn("kagiroi.live_swap.reply", said)
        self.assertEqual(swapd.store_reason("no health within 20s!"), "no_health_within_20s_")
        self.assertIsNone(swapd.store_place({"profile": "root", "generation": 1, "id": "x"}))
        self.drive(lambda: service.current == "1.0.0")

class MachineInterfaceTests(DaemonCase):
    """Requests and replies as JSON lines (kagiroi.live_swap.reply.v1)."""

    def replies(self):
        return [json.loads(l) for l in self.out.getvalue().splitlines()
                if l.startswith('{"schema":"kagiroi.live_swap.reply.v1"')]

    def ask(self, **request):
        before = len(self.replies())
        self.daemon.line(json.dumps(request))
        replies = self.replies()[before:]
        self.assertEqual(len(replies), 1, self.out.getvalue())
        return replies[0]

    def test_swap_starts_and_status_tells_how_it_ends(self):
        self.start()
        self.deliver(self.package("2.0.0"))
        answer = self.ask(op="swap", id="r1", service=NAME, version="2.0.0")
        self.assertEqual((answer["id"], answer["ok"]), ("r1", True))
        self.assertEqual(answer["result"]["watch"], {"op": "status"})
        status = self.ask(op="status")["result"]
        self.assertEqual(status["schema"], "kagiroi.live_swap.status.v1")
        row = status["services"][0]
        self.assertTrue(row["pending"] or row["trial"])
        self.drive(lambda: self.ask(op="status")["result"]["services"][0]["stable"] == "2.0.0")
        records = self.ask(op="records", since=0, limit=3)["result"]
        self.assertEqual(len(records["records"]), 3)
        self.assertEqual(records["next"], records["records"][-1]["seq"])
        rest = self.ask(op="records", since=records["next"], limit=500)["result"]
        self.assertIsNone(rest["next"])
        self.assertIn("applied", [r["event"] for r in rest["records"]])
        self.daemon.line("status --json")
        self.assertEqual(self.replies()[-1]["result"]["services"][0]["service"], NAME)

    def test_refusals_carry_a_code_and_a_hint(self):
        self.start()
        answer = self.ask(op="swap", id=7, service=NAME, version="9.9.9")
        self.assertEqual((answer["ok"], answer["code"]), (False, "LIVE_SWAP_NOT_INSTALLED"))
        self.assertTrue(answer["hint"])
        self.assertEqual(self.ask(op="dance")["code"], "LIVE_SWAP_BAD_REQUEST")
        self.daemon.line("{not json")
        self.assertEqual(self.replies()[-1]["code"], "LIVE_SWAP_BAD_JSON")
        self.assertEqual(self.ask(op="undo", service=NAME)["code"], "LIVE_SWAP_NO_PREVIOUS")

    def test_exec_failure_returns_one_refusal_without_an_acceptance(self):
        self.deliver(bundle.supervisor_package(self.folder, "0.2.0"))
        with patch.object(swapd.os, "execv", side_effect=OSError("exec failed")):
            response = self.ask(op="swap-supervisor", id="one", version="0.2.0")
        self.assertEqual((response["id"], response["ok"], response["code"]),
                         ("one", False, "LIVE_SWAP_EXEC_FAILED"))
        self.assertEqual(len(self.events("refused")), 1)
        self.assertEqual(self.ask(op="status")["result"]["supervisor"], "0.1.0")

    def test_changed_successor_is_refused_before_opening_the_handoff(self):
        self.deliver(bundle.supervisor_package(self.folder, "0.2.0"))
        package = self.daemon.packages[(swapd.SUPERVISOR_NAME, "0.2.0")]
        entry = Path(package.entry)
        original = entry.read_bytes()
        self.assertEqual(package.entry_sha256, hashlib.sha256(original).hexdigest())
        state = self.daemon.snapshot()
        self.daemon = swapd.Swapd.from_state(state, out=self.out)
        with patch.object(swapd.os, "execv") as execute, patch.object(self.daemon, "snapshot") as snapshot:
            for i, data in enumerate([original+b"\n", b"", b"x" * (swapd.MAX_BUNDLE_B64+1), None]):
                if data is None:
                    entry.unlink()
                else:
                    entry.write_bytes(data)
                response = self.ask(op="swap-supervisor", id=i, version="0.2.0")
                self.assertEqual((response["ok"], response["code"]), (False, "LIVE_SWAP_ENTRY_CHANGED"))
            execute.assert_not_called()
            snapshot.assert_not_called()
        self.assertFalse(self.events("supervisor_swapping"))
        self.assertEqual(self.ask(op="status")["result"]["supervisor"], "0.1.0")


class SupervisorStateTests(DaemonCase):
    def test_clock_rebase_never_changes_a_job_or_manifest(self):
        data = {"at": 1, "started": 2, "deadline": 3, "more": [{"born": 4, "first": 5}],
                "written_at": 6, "new_started": 7, "requested": 8, "last_checkpoint": 9,
                "old_reaped": 10, "boundary": 11, "text": "未確定の日本語"}
        package = swapd.Package(NAME, "1", {"meta": data}, "", "", "", "")
        self.daemon.packages[(NAME, "1")] = package
        service = swapd.Service(NAME, package, data, self.daemon)
        self.daemon.services[NAME] = service
        service.job.result = service.job.checkpoint = data
        service.last_checkpoint = 99
        service.pending = {"at": 30, "requested": 20}
        service.trial = {"base": [0, data], "first": None, "deadline": 40}
        service.handoff = {"boundary": 10, "requested": 9, "old_reaped": 12, "new_started": 14}
        self.daemon.born = 50
        state = self.daemon.snapshot()
        state.update(written_at=100, written_wall=1000)
        # Exercise the serialized form, including JSON integer/float distinctions.
        self.daemon.write_state(state)
        state = swapd.load_state(self.daemon.state_path())
        with patch.object(swapd, "now", return_value=205), patch.object(swapd.time, "time", return_value=1005):
            restored = swapd.Swapd.from_state(state, self.out)
        svc = restored.services[NAME]
        self.assertEqual((restored.born, svc.last_checkpoint), (150, 199))
        self.assertEqual(svc.pending, {"at": 130, "requested": 120})
        self.assertEqual((svc.trial["first"], svc.trial["deadline"]), (None, 140))
        self.assertEqual(svc.handoff, {"boundary": 110, "requested": 109, "old_reaped": 112, "new_started": 114})
        for item in (svc.job.work, svc.job.result, svc.job.checkpoint, svc.trial["base"][1],
                     svc.packages["1"].manifest["meta"]):
            self.assertEqual(json.dumps(item), json.dumps(data))
        state["services"][0]["worker"] = {"started": 41, "deadline": 44, "timeout": 3}
        shifted = swapd.shift_times(state, 100)
        self.assertEqual(shifted["services"][0]["worker"], {"started": 141, "deadline": 144, "timeout": 3})
        self.assertEqual(state["services"][0]["worker"]["started"], 41)

    def request_store(self):
        store = {"profile": "user", "generation": 5, "id": "sha256:" + "ab"*32}
        package = swapd.Package(NAME, "2", {}, "", "", "", "", store)
        service = swapd.Service(NAME, package, {}, self.daemon)
        record = self.daemon.record(service, "rolled_back", frm="2", to="1", reason="closed", quiet=True)
        self.daemon.ask_store(service, record, package)
        line = self.out.getvalue().splitlines()[-1].split()
        return {"op": "store_result", "schema": "kagiroi.pkg.rollback.v1", "state": "rolled_back",
                "code": None, "why": None, "service": NAME, "version": "2", "back_to": "1",
                "profile": "user", "from": 5, "to": 4, "record": "sha256:" + "cc"*32,
                "sequence": 17, "slot": 1, "supervisor": {"session": self.daemon.session,
                "seq": record["seq"], "at_unix_ms": int(line[-2])}, "reason": "closed",
                "role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False}

    def test_invalid_or_duplicate_answers_cannot_consume_another_request(self):
        answer, other = self.request_store(), self.request_store()
        snapshot = self.daemon.snapshot()
        pending = self.daemon.store_asked
        self.daemon = swapd.Swapd.from_state(snapshot, self.out)
        self.assertEqual(self.daemon.store_asked, pending)
        self.assertTrue(all(request["store"]["id"] == "sha256:" + "ab"*32 for request in pending.values()))
        before = self.out.getvalue()
        for field, bad in (("schema", "unknown"), ("service", "x"), ("version", "3"),
                           ("back_to", "0"), ("profile", "system"), ("from", 6), ("from", 5.0),
                           ("to", 0), ("to", 5), ("to", True), ("state", "ok"), ("state", []),
                           ("record", "bad"), ("slot", False), ("sequence", 0), ("reason", "other"),
                           ("code", "failure"), ("acceptance_eligible", True), ("release_proof", True)):
            with self.subTest(field=field, bad=bad):
                self.daemon.line(json.dumps({**answer, field: bad}))
                self.assertEqual(len(self.daemon.store_asked), 2)
        for change in ({"seq": True}, {"seq": []}, {"seq": 100}, {"session": "different"},
                       {"at_unix_ms": 0}):
            self.daemon.line(json.dumps(dict(answer, supervisor={**answer["supervisor"], **change})))
            self.assertEqual(len(self.daemon.store_asked), 2)
        self.assertEqual(self.out.getvalue(), before)
        for reply in (other, other, answer, answer):
            self.daemon.line(json.dumps(reply))
        self.assertEqual([r["store"]["asked_seq"] for r in self.events("store_rolled_back")], [2, 1])
        self.assertFalse(self.daemon.store_asked)
        self.assertNotIn(swapd.REPLY_SCHEMA, self.out.getvalue())
        self.assertEqual(self.events("refused")[-1]["code"], "LIVE_SWAP_UNMATCHED_STORE_RESULT")
        snapshot["store_asked"][0]["store"]["generation"] = True
        with self.assertRaises(ValueError):
            swapd.Swapd.from_state(snapshot, self.out)
        snapshot["store_asked"][0]["store"]["generation"] = 5
        snapshot["store_asked"].append(snapshot["store_asked"][0])
        with self.assertRaises(ValueError):
            swapd.Swapd.from_state(snapshot, self.out)

    def test_other_store_outcomes_follow_the_displayos_contract(self):
        for state in ("marked", "unchanged", "failed"):
            answer = self.request_store()
            answer.update(state=state, why="別の変更", to=None)
            if state == "marked":
                # The current store generation can have advanced since pkg add.
                answer["from"] = 8
            else:
                for key in ("from", "record", "sequence", "slot"):
                    answer[key] = None
                if state == "failed":
                    answer["code"] = "PKG_GUEST_FAILED"
            self.daemon.line(json.dumps(answer))
            self.assertFalse(self.daemon.store_asked)
            self.assertEqual(len(self.events("store_" + state)), 1)

    def test_pending_store_request_survives_real_exec_and_failed_successors(self):
        self.deliver(bundle.supervisor_package(self.folder, "0.2.0"))
        self.deliver(bundle.supervisor_package(self.folder, "0.3.0", broken=True))
        legacy = bundle.supervisor_package(self.folder, "0.4.0")
        entry = legacy / "bin/kagiroi-live-swap"
        entry.write_text(entry.read_text().replace('PENDING_STORE_SCHEMA = "', 'PENDING_STORE_SCHEMA = "old.'))
        self.deliver(legacy)
        answer = self.request_store()
        self.daemon.write_state(self.daemon.snapshot())
        log = self.folder / "root/swap-record.jsonl"

        def records():
            return [json.loads(row) for row in log.read_bytes().split(b"\n")[:-1]]

        child = subprocess.Popen([sys.executable, "-I", "-S", "-B", str(HERE / "swapd.py"),
                                  "--resume", self.daemon.state_path()], stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            for version, event in (("0.2.0", "supervisor_applied"), ("0.3.0", "supervisor_rolled_back"),
                                   ("0.4.0", "supervisor_rolled_back")):
                child.stdin.write(json.dumps(dict(op="swap-supervisor", id=version, version=version)) + "\n")
                child.stdin.flush()
                end = time.monotonic() + 10
                while not any(r["event"] == event and version in (r["from"], r["to"]) for r in records()):
                    if child.poll() is not None or time.monotonic() >= end:
                        self.fail("supervisor did not settle: %s" % records())
                    time.sleep(0.02)
            child.stdin.write((json.dumps(answer) + "\n") * 2)
        finally:
            out, _ = child.communicate("quit\n" if child.poll() is None else None, timeout=10)
        self.assertEqual(child.returncode, 0, out)
        replies = [json.loads(row) for row in out.splitlines() if row.startswith('{"schema":"kagiroi.live_swap.reply')]
        self.assertEqual([r["id"] for r in replies], ["0.2.0", "0.3.0", "0.4.0"])
        self.assertTrue(all(r["ok"] and r["result"]["accepted"] for r in replies))
        self.assertIn("pending_store_unsupported", out)
        self.assertNotIn(swapd.STORE_REQUEST, out)
        applied = [r for r in records() if r["event"] == "store_rolled_back"]
        self.assertEqual(len(applied), 1, out)
        self.assertEqual(applied[0]["supervisor"], "0.2.0")
        self.assertEqual(applied[0]["store"]["asked_seq"], answer["supervisor"]["seq"])
        self.assertEqual(records()[-1]["code"], "LIVE_SWAP_UNMATCHED_STORE_RESULT")


class BootstrapTests(unittest.TestCase):
    def test_receiver_writes_the_supervisor_and_checks_its_digest(self):
        lines, digest = bundle.bootstrap_lines()
        receiver = lines[0]
        self.assertTrue(receiver.startswith('run python3.11 -I -S -c "') and receiver.endswith('"'))
        code = receiver[len('run python3.11 -I -S -c "'):-1]
        with tempfile.TemporaryDirectory() as folder:
            code = code.replace(bundle.GUEST_ROOT, folder)
            run = subprocess.run([sys.executable, "-I", "-S", "-c", code], input="\n".join(lines[1:]) + "\n",
                                 capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr)
            written = Path(folder, "swapd.py").read_bytes()
            self.assertEqual(written, (HERE / "swapd.py").read_bytes())
            self.assertIn(digest[:16], run.stdout)
            # A changed payload is refused before anything is written.
            broken = [lines[1][:-4] + "AAAA"] + lines[2:]
            os.unlink(Path(folder, "swapd.py"))
            run = subprocess.run([sys.executable, "-I", "-S", "-c", code], input="\n".join(broken) + "\n",
                                 capture_output=True, text=True)
            self.assertNotEqual(run.returncode, 0)
            self.assertFalse(Path(folder, "swapd.py").exists())
        with self.assertRaises(ValueError):
            bundle.bootstrap_lines(HERE / "swapd.py", "../x.py")

class PreloadTests(DaemonCase):
    """The image carries the versions to try (bundle.py image-tree); a person
    then types only start, swap, undo and status."""

    def test_versions_in_the_image_are_installed_at_start(self):
        tree = self.folder / "tree"
        listed = bundle.image_tree(tree)
        loaded = self.daemon.preload([str(self.folder / "nothing"),
                                      str(tree / "share" / "kagiroi-live-swap" / "bundles")])
        self.assertEqual(len(loaded), len(listed))
        for name, version in (("live-swap-counter", "3.0.0"), ("live-swap-panel", "2.0.0"),
                              ("kagiroi-live-swap", "0.3.0")):
            self.assertIn((name, version), self.daemon.packages)
        self.assertIn("像に入っていた版", self.out.getvalue())
        # A second start of the supervisor finds the same bytes already placed.
        again = swapd.Swapd(root=str(self.folder / "root"), out=io.StringIO())
        self.assertEqual(len(again.preload([str(tree / "share" / "kagiroi-live-swap" / "bundles")])),
                         len(listed))


class PanelTests(DaemonCase):
    """Stage S7 on the host: the panel's renderer is a client of DisplayOS
    alone (no core). Headless, each renderer writes its picture to a PPM file;
    holding the picture between renderers is DisplayOS's (panel_dock_tests.rs
    and the guest run), not something the host can show."""

    def setUp(self):
        super().setUp()
        os.environ["KAGIROI_LIVE_SWAP_PANEL_HEADLESS"] = "1"
        self.made = self.folder / "made"

    def tearDown(self):
        os.environ.pop("KAGIROI_LIVE_SWAP_PANEL_HEADLESS", None)
        super().tearDown()

    def panel(self, version, trial=None):
        folder = bundle.panel_package(self.made, version)
        if trial is not None:
            manifest = folder / "kagiroi-package.toml"
            manifest.write_text(manifest.read_text().replace("trial_secs = 20", "trial_secs = %s" % trial))
        return folder

    def picture(self):
        path = self.folder / "root" / "panel-last.ppm"
        if not path.exists():
            return None
        data = path.read_bytes()
        head, body = data.split(b"\n", 3)[:3], data.split(b"\n", 3)[3]
        width = int(head[1].split()[0])
        x, y = 5, 5  # a background pixel
        i = (y * width + x) * 3
        return tuple(body[i:i + 3]) if len(body) >= i + 3 else None

    def panel_events(self):
        path = self.folder / "root" / "panel.jsonl"
        if not path.exists():
            return []
        with open(path) as log:
            return [json.loads(row) for row in log]

    def test_the_renderer_is_swapped_without_a_core(self):
        module = load("live_swap_panel", HERE / "panel.py")
        self.assertTrue(module.APP_ID.startswith("kagiroi.panel.") and len(module.APP_ID) <= 48)
        self.assertNotIn("host", bundle.PANEL_MANIFEST.split("[service]")[1])
        root = str(self.folder / "root")
        for version in ("1.0.0", "2.0.0"):
            self.deliver(self.panel(version))
        self.deliver(self.panel("3.0.0", trial=0.6))
        self.daemon.line('start live-swap-panel 1.0.0 {"period":0.05,"root":"%s"}' % root)
        service = self.daemon.services["live-swap-panel"]
        self.assertIsNone(service.aux, "no process of the part outlives a swap")
        self.drive(lambda: self.picture() == panel_bg("blue"), seconds=15)
        self.daemon.line("swap live-swap-panel 2.0.0")
        self.drive(lambda: self.events("applied") and self.picture() == panel_bg("green"), seconds=15)
        self.daemon.line("swap live-swap-panel 3.0.0")
        self.drive(lambda: self.events("swapping") and len(self.events("swapping")) == 2)
        # The broken renderer opens its window but never draws over version 2.
        self.assertEqual(self.picture(), panel_bg("green"))
        self.drive(lambda: self.events("rolled_back"), seconds=10)
        self.drive(lambda: service.current == "2.0.0" and service.job.checkpoint["by"] == "2.0.0")
        self.assertEqual(self.picture(), panel_bg("green"))
        events = self.panel_events()
        opened = [(e["version"], e["generation"]) for e in events if e["event"] == "window_opened"]
        self.assertEqual([v for v, _ in opened][:3], ["1.0.0", "2.0.0", "3.0.0"])
        firsts = [e["version"] for e in events if e["event"] == "first_frame"]
        self.assertNotIn("3.0.0", firsts, "the broken version never draws")
        lasts = [e for e in events if e["event"] == "last_frame"]
        self.assertTrue(lasts and all(isinstance(e["wall_ms"], int) for e in lasts))
        self.assertTrue(all(e["schema"] == "kagiroi.live_swap.panel.v1" and e["release_proof"] is False
                            for e in events))


def panel_bg(style):
    r, g, b = load("live_swap_panel", HERE / "panel.py").STYLES[style]["bg"]
    return (r, g, b)


class SupervisorSwapTests(unittest.TestCase):
    """Stage S4: the supervisor replaces itself with exec; its children keep running."""

    def statuses(self, out):
        return [line for line in out.splitlines() if line.strip().startswith(NAME + ":")]

    def test_supervisor_swaps_itself_and_falls_back_from_a_broken_version(self):
        with tempfile.TemporaryDirectory() as folder:
            env = dict(os.environ, KAGIROI_LIVE_SWAP_ROOT=folder)
            child = subprocess.Popen([sys.executable, "-I", "-S", "-B", str(HERE / "swapd.py")],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, text=True, env=env)
            packages = Path(folder) / "made"
            good = bundle.supervisor_package(packages, "0.2.0")
            broken = bundle.supervisor_package(packages, "0.3.0", broken=True)

            def send(*lines):
                child.stdin.write("\n".join(lines) + "\n")
                child.stdin.flush()

            send(*bundle.package_lines(HERE / "packages" / "counter-1.0.0"))
            send('start %s 1.0.0 {"period":0.05,"show_every":1000}' % NAME)
            send(*bundle.package_lines(good), *bundle.package_lines(broken))
            recorded(folder, "started")
            send("status", "swap-supervisor 0.2.0")
            recorded(folder, "supervisor_applied")
            send("status", "swap-supervisor 0.3.0")
            recorded(folder, "supervisor_rolled_back")
            send("status", "quit")
            out, _ = child.communicate(timeout=20)
            self.assertIn("監督を入れた: 0.1.0 → 0.2.0", out)
            self.assertIn("監督を戻した: 0.3.0 → 0.2.0", out)
            self.assertIn("successor_failed:RuntimeError", out)
            # The same child process counted through all three supervisor programs.
            rows = self.statuses(out)
            self.assertEqual(len(rows), 4, out)  # three status lines and the one at quit
            pids = {row.split("（子 ")[1].split("）")[0] for row in rows}
            self.assertEqual(len(pids), 1, rows)
            steps = [int(row.split("手順 ")[1].split("、")[0]) for row in rows]
            self.assertEqual(steps, sorted(steps))
            self.assertGreater(steps[-1], steps[0])
            with open(Path(folder, "swap-record.jsonl")) as log:
                records = [json.loads(row) for row in log]
            events = [r["event"] for r in records]
            self.assertIn("supervisor_applied", events)
            self.assertIn("supervisor_rolled_back", events)
            self.assertEqual([r["seq"] for r in records], list(range(1, len(records) + 1)))
            self.assertEqual({r["session"] for r in records}, {records[0]["session"]})
            self.assertEqual({r["supervisor"] for r in records}, {"0.1.0", "0.2.0"})

    def test_successor_that_never_reports_health_is_replaced_by_the_previous_one(self):
        with tempfile.TemporaryDirectory() as folder:
            env = dict(os.environ, KAGIROI_LIVE_SWAP_ROOT=folder)
            child = subprocess.Popen([sys.executable, "-I", "-S", "-B", str(HERE / "swapd.py")],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.STDOUT, text=True, env=env)
            slow = bundle.supervisor_package(Path(folder) / "made", "0.4.0")
            manifest = slow / "kagiroi-package.toml"
            manifest.write_text(manifest.read_text().replace("healthy_secs = 10", "healthy_secs = 0.1"))
            program = slow / "bin" / "kagiroi-live-swap"
            source = program.read_text()
            anchor = "    swapd = Swapd.from_state(state)\n"
            program.write_text(source.replace(anchor, anchor + "    time.sleep(30)\n", 1))
            lines = bundle.package_lines(HERE / "packages" / "counter-1.0.0")
            lines += ['start %s 1.0.0 {"period":0.05,"show_every":1000}' % NAME]
            lines += bundle.package_lines(slow)
            child.stdin.write("\n".join(lines) + "\n")
            child.stdin.flush()
            recorded(folder, "started")
            child.stdin.write("swap-supervisor 0.4.0\n")
            child.stdin.flush()
            # 0.1 s of health window, then the SIGALRM backstop at 0 + 2 s.
            recorded(folder, "supervisor_rolled_back")
            child.stdin.write("status\nquit\n")
            child.stdin.flush()
            out, _ = child.communicate(timeout=20)
            self.assertIn("監督を戻した: 0.4.0 → 0.1.0。理由 no_health_within_0s", out)
            self.assertEqual(len({r.split("（子 ")[1].split("）")[0] for r in self.statuses(out)}), 1, out)


if __name__ == "__main__":
    unittest.main(verbosity=2)
