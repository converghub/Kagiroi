#!/usr/bin/env python3
"""Admission tests for the exact production-core translation diagnostic."""

import copy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
REPO = Path(__file__).absolute().parents[2]
sys.path.insert(0, str(REPO / "scripts"))
import kagiroi_rust_lean_diagnostic as spike


class TranslationAdmissionTests(unittest.TestCase):
    def setUp(self):
        self.root = REPO / spike.ROOT
        self.attempt = REPO / "out/review/test-translation-attempt"

    def test_ambient_secrets_and_loader_paths_are_not_inherited(self):
        with patch.dict(os.environ, {"SECRET": "test-only-canary", "DYLD_LIBRARY_PATH": "/wrong",
                                     "RUSTC_WRAPPER": "/wrong", "CHARON_ARGS": "wrong"}):
            argv, environment = spike.command("extract", self.root, self.attempt)
        self.assertEqual(set(environment), {"PATH", "HOME", "LC_ALL", "TMPDIR", "CHARON_ARGS", "CHARON_EMIT_ARTIFACTS"})
        self.assertEqual(environment["HOME"], "/var/empty")
        self.assertEqual(argv[1], "DYLD_LIBRARY_PATH=" + str(self.root / "sysroot/lib") + ":/usr/lib")
        self.assertNotIn("test-only-canary", json.dumps(environment))

    def test_policy_denies_fork_network_and_canonical_source_access(self):
        policy = spike.policy("extract", self.root, self.attempt)
        self.assertIn("(deny default)", policy)
        self.assertNotIn("process-fork", policy)
        self.assertNotIn("network", policy)
        self.assertNotIn(str(REPO / spike.CORE), policy)
        self.assertNotIn("/bin/sh", policy)
        self.assertIn('(sysctl-name "hw.pagesize_compat")', policy)
        self.assertNotIn('(allow sysctl-read)', policy)
        writes = [line for line in policy.splitlines() if "file-write" in line]
        self.assertEqual(writes[0], "(allow file-read* file-write* (literal "
                                 + spike.sb_literal(self.attempt / "core.llbc") + ") (literal "
                                 + spike.sb_literal(self.attempt / "core.mir") + "))")
        self.assertEqual(len(writes), 3)
        self.assertIn("(vnode-type DIRECTORY)", writes[1])
        self.assertIn("(vnode-type REGULAR-FILE)", writes[2])
        self.assertNotIn('(subpath "' + str(self.attempt) + '")', policy)

    def test_scratch_permits_only_one_compiler_metadata_directory(self):
        with tempfile.TemporaryDirectory(dir=REPO / "out/review") as name:
            root = Path(name)
            (root / "rmeta123abc").mkdir()
            spike.create_file(root / "rmeta123abc/full.rmeta", b"metadata")
            self.assertEqual(spike.scratch_bytes(root), 8)
            (root / "rmeta456def").mkdir()
            with self.assertRaisesRegex(spike.Rejected, "scratch_directory_limit"):
                spike.scratch_bytes(root)
        for name, make, reason in (
                ("extra file", lambda path: (path.mkdir(), spike.create_file(path / "wrong", b"wrong")), "scratch_file_name"),
                ("symlink", lambda path: path.symlink_to(path.parent, target_is_directory=True), "scratch_directory_type")):
            with self.subTest(name=name), tempfile.TemporaryDirectory(dir=REPO / "out/review") as folder:
                make(Path(folder) / "rmeta123abc")
                with self.assertRaisesRegex(spike.Rejected, reason):
                    spike.scratch_bytes(Path(folder))

    def test_generation_writes_only_generated_lean_and_keeps_llbc_readonly(self):
        argv, environment = spike.command("generate", self.root, self.attempt)
        self.assertIn("-sequential", argv)
        self.assertIn("-warnings-as-errors", argv)
        self.assertEqual(argv[-1], str(self.attempt / "core.llbc"))
        self.assertNotIn("CHARON_ARGS", environment)
        writes = [line for line in spike.policy("generate", self.root, self.attempt).splitlines()
                  if "file-write" in line]
        self.assertEqual(writes, ['(allow file-read* file-write* (literal "'
                                 + str(self.attempt / "Core.lean") + '"))'])

    def extraction_fixture(self):
        # Explicit synthetic parser fixture, never a primary runtime artifact.
        source = b"synthetic-test-source"
        body = {"item_meta": {"name": [{"Ident": ["active_resource_observation_core", 0]},
                                      {"Ident": ["authorized", 0]}]}, "body": {"Structured": {}}}
        data = {"charon_version": "0.1.232", "has_errors": False, "translated": {
            "crate_name": "active_resource_observation_core",
            "files": [{"name": {"Local": "input.rs"}, "contents": source.decode()}],
            "options": {"start_from": ["crate::authorized"], "preset": "Aeneas",
                        "include": ["core::option"], "skip_borrowck": False,
                        "no_typecheck": False, "error_on_warnings": True},
            "fun_decls": [body]}}
        receipt = {"schema": "RustLeanTranslationDiagnosticV1", "mode": "extract",
                   "diagnostic_success": True, "exit_code": 0, "termination_reason": "exited",
                   "invalidation": None, "broker": {spike.BROKER_FIELDS[1]: "1" * 64},
                   "source": spike.CORE, "source_sha256": spike.digest(source),
                   "sysroot_inventory_sha256": spike.SYSROOT_INVENTORY_SHA,
                   "tool_pins": spike.TOOL_PINS, "charon_revision": spike.CHARON_REV}
        receipt.update({k: False for k in ("acceptance_eligible", "release_proof", "direct_merge",
                                          "machine_checked_proof", "compiler_correspondence_proved")})
        return data, receipt, source

    def bind_fixture(self, data, receipt):
        raw = json.dumps(data).encode()
        receipt["outputs"] = {"core.llbc": {"bytes": len(raw), "sha256": spike.digest(raw)}}
        return raw

    def test_extraction_binding_accepts_valid_shape_and_rejects_cross_source(self):
        data, receipt, source = self.extraction_fixture()
        raw = self.bind_fixture(data, receipt)
        spike.validate_extraction(raw, receipt, source, "1" * 64)
        for actual_source, generation in ((b"changed", "1" * 64), (source, "2" * 64)):
            with self.assertRaisesRegex(spike.Rejected, "extraction_source_context"):
                spike.validate_extraction(raw, receipt, actual_source, generation)

        def opaque(found):
            dependency = copy.deepcopy(found["translated"]["fun_decls"][0])
            dependency["item_meta"]["name"] = [{"Ident": ["external", 0]}]
            dependency["body"] = "Opaque"
            found["translated"]["fun_decls"].append(dependency)

        # Hashed again after the change, so only the content refuses.
        for change, reason in (
                (opaque, "llbc_opaque_function"),
                (lambda d: d["translated"].update(fun_decls=[]), "llbc_production_body_missing"),
                (lambda d: d["translated"]["files"][0].update(contents="wrong"), "llbc_source_bytes"),
                (lambda d: d["translated"]["options"].update(skip_borrowck=True), "llbc_check_options"),
                (lambda d: d.update(has_errors=True), "llbc_errors_or_version")):
            data, receipt, source = self.extraction_fixture()
            change(data)
            raw = self.bind_fixture(data, receipt)
            with self.subTest(reason=reason), self.assertRaisesRegex(spike.Rejected, reason):
                spike.validate_extraction(raw, receipt, source, "1" * 64)
        for field, value, reason in (("exit_code", 1, "extraction_failed"),
                                     ("release_proof", True, "extraction_authority_claim"),
                                     ("outputs", {}, "extraction_output_binding"),
                                     ("charon_revision", "wrong", "extraction_tool_context")):
            data, receipt, source = self.extraction_fixture()
            raw = self.bind_fixture(data, receipt)
            receipt[field] = value
            with self.subTest(field=field), self.assertRaisesRegex(spike.Rejected, reason):
                spike.validate_extraction(raw, receipt, source, "1" * 64)

    def test_sysroot_inventory_tamper_rejected_before_library_reads(self):
        with tempfile.TemporaryDirectory(dir=REPO / "out/review") as name:
            root = Path(name)
            spike.create_file(root / "sysroot-inventory.json", b'{"files": []}')
            with self.assertRaisesRegex(spike.Rejected, "sysroot_inventory_pin"):
                spike.tool_snapshot(root)

    def test_attempt_must_be_fresh(self):
        # Admission happens before opening either tools or production source.
        with tempfile.TemporaryDirectory(dir=REPO / "out/review") as name:
            attempt = Path(name) / "existing"
            attempt.mkdir(mode=0o700)
            args = type("Args", (), {"execution_class": spike.CLASS,
                                    "attempt_dir": str(attempt), "mode": "extract"})()
            with patch.dict(os.environ, {key: "1" * 64 for key in spike.BROKER_FIELDS}):
                with patch.object(spike, "tool_snapshot") as read_tools, \
                     patch.object(spike.platform, "system", return_value="Darwin"), \
                     patch.object(spike.platform, "machine", return_value="arm64"):
                    with self.assertRaisesRegex(spike.Rejected, "attempt_not_fresh"):
                        spike.run(args)
                    read_tools.assert_not_called()


class TranslationSandboxRuntimeTests(unittest.TestCase):
    def test_os_sandbox_accepts_exact_scratch_shape_and_rejects_sibling(self):
        with tempfile.TemporaryDirectory(dir=REPO / "out/review") as name:
            root = Path(name)
            profile = spike.policy("extract", REPO / spike.ROOT, root)
            # Test-only exec grant exercises the unchanged production path
            # filters using the OS. No such mkdir grant is in the launcher.
            profile += '\n(allow process-exec file-read* (literal "/bin/mkdir"))\n'
            spike.create_file(root / "test.sb", profile.encode())
            for child, expected in (("rmeta123Abc", 0), ("rmeta123Abcd", 1), ("sibling", 1)):
                result = subprocess.run(["/usr/bin/sandbox-exec", "-f", str(root / "test.sb"),
                                         "/bin/mkdir", str(root / child)], cwd=root,
                                        env={"PATH": "/usr/bin:/bin", "HOME": "/var/empty"},
                                        capture_output=True, timeout=5)
                self.assertEqual(result.returncode, expected, result.stderr.decode())


if __name__ == "__main__":
    unittest.main()
