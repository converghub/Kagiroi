#!/usr/bin/env python3
"""Host-only rejection corpus; no Lean execution or proof acceptance."""

import importlib.util
import fcntl
import json
import os
from pathlib import Path
import sys
import subprocess
import signal
import tempfile
import unittest
from unittest.mock import Mock, call, patch

sys.dont_write_bytecode = True
REPO = Path(__file__).absolute().parents[2]
spec = importlib.util.spec_from_file_location("lean_diagnostic", REPO / "scripts/kagiroi_lean_diagnostic.py")
launcher = importlib.util.module_from_spec(spec)
spec.loader.exec_module(launcher)


class AdmissionTests(unittest.TestCase):
    def setUp(self):
        parent = REPO / "out/review"
        parent.mkdir(parents=True, exist_ok=True)
        self.temporary = tempfile.TemporaryDirectory(prefix="lean-admission-test-", dir=parent)
        self.root = Path(self.temporary.name)

    def tearDown(self):
        # Only the exact temporary tree created by this test, never user inputs.
        self.temporary.cleanup()

    def write(self, name, data=b"owned input"):
        path = self.root / name
        launcher.create_file(path, data)
        return path

    def test_regular_roundtrip_and_exact_size(self):
        path = self.write("input.lean")
        raw, before = launcher.read_regular(path, 11)
        self.assertEqual(raw, b"owned input")
        self.assertEqual(before, launcher.identity(path.lstat()))
        self.assertEqual(launcher.read_regular(path, 11, hash_only=True), (launcher.digest(raw), before))
        with self.assertRaisesRegex(launcher.Rejected, "file_size"):
            launcher.read_regular(path, 10)

    def replay_producer(self):
        return {
            "schema": "LeanLocalDiagnosticV1", "mode": "check",
            "execution_class": launcher.CLASS, "diagnostic_success": True,
            "exit_code": 0, "termination_reason": "exited", "invalidation": None,
            "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
            "machine_checked_proof": False, "production_source_model_correspondence": False,
            "inventory_sha256": "1" * 64, "lean_sha256": launcher.LEAN_SHA,
            "broker": {launcher.BROKER_FIELDS[1]: "2" * 64},
            "outputs": {"result.olean": {"bytes": 4, "sha256": launcher.digest(b"test")}},
        }

    def test_replay_producer_requires_same_source_and_exact_object(self):
        receipt = self.replay_producer()
        launcher.validate_replay_producer(receipt, b"test", "1" * 64, "sha256:" + "2" * 64)
        with self.assertRaisesRegex(launcher.Rejected, "replay_source_mismatch"):
            launcher.validate_replay_producer(receipt, b"test", "1" * 64, "3" * 64)
        with self.assertRaisesRegex(launcher.Rejected, "replay_object_mismatch"):
            launcher.validate_replay_producer(receipt, b"fake", "1" * 64, "2" * 64)
        # A failed run, a claim of authority, another tool chain or another object is no producer.
        changes = [{key: value} for key, value in (
            ("mode", "replay"), ("diagnostic_success", False), ("exit_code", 1),
            ("termination_reason", "wall_timeout"), ("invalidation", "input_drift"),
            ("acceptance_eligible", True), ("machine_checked_proof", True), ("release_proof", True),
            ("production_source_model_correspondence", True), ("inventory_sha256", "3" * 64),
            ("lean_sha256", "3" * 64), ("outputs", {}),
            ("outputs", {"result.olean": {"bytes": 3, "sha256": launcher.digest(b"test")}}))]
        for change in changes:
            with self.subTest(change=change), self.assertRaises(launcher.Rejected):
                launcher.validate_replay_producer({**receipt, **change}, b"test", "1" * 64, "2" * 64)

    def test_replay_policy_grants_checker_only_and_no_object_writes(self):
        source = self.root / "input/ReplayTarget.olean"
        policy = launcher.sandbox_profile(self.root / "tool", source, self.root, 123, replay=True)
        self.assertIn('bin/leanchecker', policy)
        self.assertNotIn('bin/lean"', policy)
        self.assertNotIn('file-write', policy)
        self.assertNotIn('process-fork', policy)
        self.assertNotIn('network-outbound', policy)
        self.assertEqual(launcher.output_names(123, replay=True), ())
        environment = launcher.child_environment(self.root, replay_source=source,
                                                 replay_root=self.root / "tool")
        self.assertEqual(environment["LEAN_PATH"], str(source.parent))
        self.assertEqual(environment["LEAN_SYSROOT"], str(self.root / "tool"))
        with self.assertRaisesRegex(launcher.Rejected, "replay_sysroot_missing"):
            launcher.child_environment(self.root, replay_source=source)

    def test_input_custody_rejects_links_shared_modes_and_fifos(self):
        def alias(path):
            path.symlink_to(self.write("target"))

        def hardlink(path):
            os.link(self.write("original"), path)

        def shared(path):
            self.write(path.name).chmod(0o660)

        for name, make, error, reason in (
                ("symlink", alias, OSError, ""),
                ("hardlink", hardlink, launcher.Rejected, "file_custody"),
                ("group-writable", shared, launcher.Rejected, "file_custody"),
                ("fifo", lambda path: os.mkfifo(path, 0o600), launcher.Rejected, "file_custody")):
            path = self.root / name
            make(path)
            with self.subTest(name=name), self.assertRaisesRegex(error, reason):
                launcher.read_regular(path, 100)
        real = self.root / "real"
        real.mkdir(mode=0o700)
        self.write("real/input.lean")
        (self.root / "alias").symlink_to(real, target_is_directory=True)
        with self.assertRaisesRegex(launcher.Rejected, "directory_not_real"):
            launcher.read_regular(self.root / "alias/input.lean", 100)
        real.chmod(0o770)
        with self.assertRaisesRegex(launcher.Rejected, "directory_owner_or_mode"):
            launcher.directories(real)

    def test_tampered_inventory_rejected_before_toolchain_read(self):
        path = self.write("inventory.json", b"{}")
        with self.assertRaisesRegex(launcher.Rejected, "inventory_digest_mismatch"):
            launcher.toolchain_snapshot(REPO, path, "0" * 64)
        # The right digest cannot change the pinned version.
        raw = json.dumps({"version": "4.28.0", "root": "elsewhere", "files": []}).encode()
        path = self.write("pinned.json", raw)
        with self.assertRaisesRegex(launcher.Rejected, "toolchain_pin_mismatch"):
            launcher.toolchain_snapshot(REPO, path, launcher.digest(raw))

    def test_directory_rebind_changes_identity(self):
        path = self.root / "attempt"
        path.mkdir(mode=0o700)
        before = launcher.private_directory(path)
        path.rename(self.root / "old-attempt")
        path.mkdir(mode=0o700)
        self.assertNotEqual(before, launcher.private_directory(path))

    def test_environment_is_closed(self):
        os.environ["LEAN_DIAGNOSTIC_SYNTHETIC_SECRET"] = "canary"
        try:
            env = launcher.child_environment(self.root)
            self.assertEqual(set(env), {"PATH", "HOME", "LC_ALL", "TMPDIR", "LEAN_PATH", "LEAN_SRC_PATH"})
            self.assertNotIn("canary", env.values())
            self.assertEqual(env["HOME"], "/var/empty")
        finally:
            del os.environ["LEAN_DIAGNOSTIC_SYNTHETIC_SECRET"]

    def test_sbpl_scope_has_no_fork_network_or_data_volume_read(self):
        profile = launcher.sandbox_profile(self.root / "toolchain", self.root / "Main.lean", self.root / "attempt", 1234)
        self.assertIn("(deny default)", profile)
        self.assertNotIn("(allow process-fork", profile)
        self.assertNotIn("(allow network", profile)
        self.assertNotIn('(subpath "/System")', profile)
        self.assertNotIn('/System/Volumes/Data', profile)
        self.assertNotIn('(subpath "' + str(self.root / "attempt") + '")', profile)
        self.assertIn('(literal "' + str(self.root / "attempt/result.olean") + '")', profile)
        self.assertIn('result.olean.tmp.1234', profile)
        self.assertNotIn('(regex', profile)
        # A quote in a path cannot add policy.
        self.assertEqual(launcher.sb_literal('a"b\\c'), '"a\\"b\\\\c"')
        with self.assertRaisesRegex(launcher.Rejected, "sandbox_path_control_character"):
            launcher.sb_literal("bad\npath")

    def test_repeated_timeouts_kill_and_reap_at_original_deadline(self):
        child = Mock()
        child.wait.side_effect = [subprocess.TimeoutExpired(["lean"], t) for t in (10, 2)] + [-signal.SIGKILL]
        with patch.object(launcher.time, "monotonic", side_effect=[2, 10, 12]):
            self.assertEqual(launcher.wait_before_deadline(child, 12), (-signal.SIGKILL, "wall_timeout"))
        self.assertEqual(child.method_calls, [call.wait(timeout=10), call.wait(timeout=2),
                                              call.kill(), call.wait()])
        # A normal exit does not excuse a late observation.
        for observed in (10, 11):
            child = Mock()
            child.wait.return_value = 0
            with patch.object(launcher.time, "monotonic", side_effect=[4, observed]):
                self.assertEqual(launcher.wait_before_deadline(child, 10), (0, "wall_timeout"))
            child.wait.assert_called_once_with(timeout=6)
            child.kill.assert_not_called()

    def test_actual_preexec_pid_and_high_fd_closure(self):
        attempt = self.root / "attempt"
        attempt.mkdir(mode=0o700)
        source_fd = os.open(self.write("fd-canary"), os.O_RDONLY)
        high_fd = fcntl.fcntl(source_fd, fcntl.F_DUPFD, 128)
        os.set_inheritable(high_fd, True)
        program = ("import os,json\n"
                   "try:\n os.fstat(" + str(high_fd) + "); inherited=True\n"
                   "except OSError:\n inherited=False\n"
                   "print(json.dumps({'pid':os.getpid(),'inherited':inherited}))\n")
        try:
            # Exercise the real Popen/limits callback with a trusted Python probe.
            # This checks FD closure, not Lean's OS sandbox or proof acceptance.
            code, reason, _, pid, cpu = launcher.execute_child(
                [sys.executable, "-I", "-S", "-c", program], self.root, None, attempt, 2, 5, 4096)
        finally:
            os.close(high_fd)
            os.close(source_fd)
        self.assertEqual((code, reason), (0, "exited"))
        self.assertGreaterEqual(cpu, 0)
        self.assertEqual(json.loads((attempt / "stdout").read_text()), {"pid": pid, "inherited": False})
        self.assertEqual((attempt / "sandbox.sb").read_text(),
                         launcher.sandbox_profile(self.root, None, attempt, pid))

    def test_preexec_policy_failure_does_not_execute_payload(self):
        attempt = self.root / "attempt"
        attempt.mkdir(mode=0o700)
        self.write("attempt/sandbox.sb", b"prior policy")
        with self.assertRaises(subprocess.SubprocessError):
            launcher.execute_child(
                [sys.executable, "-I", "-S", "-c", "open('payload-ran', 'w').write('bad')"],
                self.root, None, attempt, 2, 5, 4096)
        self.assertFalse((attempt / "payload-ran").exists())
        self.assertEqual((attempt / "sandbox.sb").read_bytes(), b"prior policy")
        with self.assertRaises(ChildProcessError):
            os.waitpid(-1, os.WNOHANG)

def run_admission_suite(suite, expected_count, stream):
    # A successful but empty, skipped, or prematurely stopped unittest run is
    # not a successful admission gate. Keep count changes explicit in review.
    if expected_count <= 0 or suite.countTestCases() != expected_count:
        return False
    result = unittest.TextTestRunner(stream=stream, verbosity=2).run(suite)
    return (result.testsRun == expected_count and not result.shouldStop and result.wasSuccessful()
            and not result.skipped and not result.expectedFailures)


if __name__ == "__main__":
    if len(sys.argv) != 1:
        raise SystemExit("admission gate takes no arguments or test filters")
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(AdmissionTests)
    translation_spec = importlib.util.spec_from_file_location(
        "rust_lean_admission_tests", REPO / "scripts/tests/kagiroi_rust_lean_diagnostic_test.py")
    translation_tests = importlib.util.module_from_spec(translation_spec)
    translation_spec.loader.exec_module(translation_tests)
    suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(translation_tests.TranslationAdmissionTests))
    module_spec = importlib.util.spec_from_file_location(
        "lean_module_admission_tests", REPO / "scripts/tests/kagiroi_lean_module_diagnostic_test.py")
    module_tests = importlib.util.module_from_spec(module_spec)
    module_spec.loader.exec_module(module_tests)
    suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(module_tests.ModuleAdmissionTests))
    # This host gate needs no downloaded tools, guest, network or macOS runtime.
    raise SystemExit(0 if run_admission_suite(suite, 28, sys.stderr) else 1)
