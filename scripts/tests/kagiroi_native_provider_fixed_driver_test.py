"""Exercise the production fixed driver with private, non-executing helper fixtures."""
import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "native_provider_fixed_driver", ROOT / "xtask/support/toolchains/native-provider-fixed-driver.py")
DRIVER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(DRIVER)


class NativeProviderFixedDriverTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        root_patch = mock.patch.object(DRIVER, "ROOT", self.root)
        root_patch.start()
        self.addCleanup(root_patch.stop)
        self.support = self.root / "xtask/support/toolchains" / DRIVER.NAME
        self.support.mkdir(parents=True)
        self.output = self.root / "out/toolchains" / DRIVER.NAME
        self.calls = []
        self.failure = None
        self.mutation = None
        self.postimage_failure = False
        self.environment = {
            "KAGIROI_BUILD_BROKER_EXECUTION_CLASS": "authority-free-local-diagnostic",
            "KAGIROI_BUILD_BROKER_ACTION_ID": "sha256:" + "a" * 64,
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION": "sha256:" + "b" * 64,
            "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS": "12345",
        }
        for helper in ("prepare-fixed.py", "prepare-subprojects.py", "apply-corrections.py"):
            (self.support / helper).write_text("# fixed fixture\n")
        (self.support / "build-fixed.py").write_text(
            "from pathlib import Path\n"
            "def validate():\n"
            "    output = Path(__file__).resolve().parents[4] / 'out/toolchains' / '" + DRIVER.NAME + "'\n"
            "    if (output / 'source.txt').read_text() != '" + DRIVER.CORRECTIONS[-1][0] + "':\n"
            "        raise SystemExit('fixture_postimage_mismatch')\n")
        (self.support / "patches").mkdir()
        for index, name in enumerate(["provenance.json"] + [row[2] for row in DRIVER.CORRECTIONS]):
            data = ("patch-%d\n" % index).encode()
            patch = "patch-%d.patch" % index
            (self.support / "patches" / patch).write_bytes(data)
            (self.support / name).write_text(json.dumps({
                "patches": [{"path": patch, "sha256": hashlib.sha256(data).hexdigest()}], "files": []}))
        baseline = self.root / "xtask/support/toolchains/qemu-virgl-metal-readback-v5/patches/qemu-cocoa-scanout-readback.patch"
        baseline.parent.mkdir(parents=True)
        baseline.write_text("fixed baseline\n")

    def helper(self, argv, **keywords):
        script = Path(argv[1]).name
        label = ("prepare" if script == "prepare-fixed.py" else "subprojects"
                 if script == "prepare-subprojects.py" else argv[2][2:] if len(argv) == 3 else "corrections")
        self.calls.append(label)
        self.assertEqual(Path(keywords["cwd"]), self.root)
        self.assertEqual(keywords["env"]["KAGIROI_BUILD_BROKER_ACTION_ID"], self.environment["KAGIROI_BUILD_BROKER_ACTION_ID"])
        self.assertEqual(keywords["env"]["PYTHONDONTWRITEBYTECODE"], "1")
        if label == self.failure:
            return subprocess.CompletedProcess(argv, 7, stdout=b"fixture failure")
        if label == "prepare":
            self.output.mkdir(parents=True)
            (self.output / "prepare-receipt.json").write_text('{"prepared":true}\n')
        elif label == "subprojects":
            (self.output / "subprojects-receipt.json").write_text('{"prepared":true}\n')
        else:
            (self.output / "source.txt").write_text(label)
            if label == DRIVER.CORRECTIONS[-1][0] and self.postimage_failure:
                (self.output / "source.txt").write_text("corrupt final postimage")
        if label == self.mutation:
            (self.support / "feature-corrections.json").write_text("{}\n")
        return subprocess.CompletedProcess(argv, 0, stdout=json.dumps({"stage": label, "guest_started": False}).encode())

    def run_driver(self, environment=None):
        with mock.patch.object(DRIVER.subprocess, "run", side_effect=self.helper), \
                mock.patch("os.getcwd", return_value=str(self.root)), \
                contextlib.redirect_stdout(io.StringIO()):
            return DRIVER.execute(self.environment if environment is None else environment)

    def terminal(self):
        path = next((self.root / "out/run").glob("native-provider-fixed-driver-*/terminal.json"))
        return path, json.loads(path.read_text())

    def test_normal_fixed_order_and_digest_bound_receipts(self):
        self.assertEqual(self.run_driver(), 0)
        expected = ["prepare", "subprojects"] + [row[0] for row in DRIVER.CORRECTIONS]
        self.assertEqual(self.calls, expected)
        path, terminal = self.terminal()
        self.assertEqual(terminal["status"], "complete")
        self.assertGreaterEqual(terminal["elapsed_ns"], terminal["stage_elapsed_ns"])
        self.assertEqual([row["stage"] for row in terminal["stages"]], expected + ["validate"])
        for row in terminal["stages"]:
            data = Path(row["path"]).read_bytes()
            self.assertEqual(row["sha256"], DRIVER.sha(data))
            stage = json.loads(data)
            self.assertEqual(stage["broker"], terminal["broker"])
            self.assertEqual(stage["exit_code"], 0)
            self.assertGreaterEqual(stage["elapsed_ns"], 0)
            for flag in ("acceptance_eligible", "release_proof", "direct_merge", "guest_started"):
                self.assertIs(stage[flag], False)
            for receipt in stage["helper_receipts"]:
                self.assertEqual(receipt["sha256"], DRIVER.sha(Path(receipt["path"]).read_bytes()))
        self.assertEqual(path.parent, Path(terminal["evidence_root"]))

    def test_boundary_rejection_precedes_children_and_receipt_creation(self):
        cases = []
        for key in self.environment:
            environment = dict(self.environment)
            del environment[key]
            cases.append(environment)
        environment = dict(self.environment, KAGIROI_BUILD_BROKER_EXECUTION_CLASS="descendant-contained")
        cases.append(environment)
        for environment in cases:
            with self.subTest(environment=environment), self.assertRaises(DRIVER.DriverError):
                self.run_driver(environment)
        self.assertEqual(self.calls, [])
        self.assertFalse((self.root / "out/run").exists())
        self.output.mkdir(parents=True)
        marker = self.output / "original"
        marker.write_bytes(b"protected source")
        with self.assertRaises(DRIVER.DriverError):
            self.run_driver()
        self.assertEqual(marker.read_bytes(), b"protected source")
        self.assertEqual(self.calls, [])

    def test_a_failure_stops_at_its_stage_and_keeps_the_receipts(self):
        for name, code, calls, stage, reason in (
                ("helper", 7, ["prepare", "subprojects", "corrections", "feature", "cocoa", "ledger"], "ledger", None),
                ("inputs", 1, ["prepare", "subprojects", "corrections"], None, "support_inputs_changed"),
                ("postimage", 1, None, "validate", "fixture_postimage_mismatch")):
            with self.subTest(name=name):
                self.doCleanups()
                self.setUp()
                self.failure = "ledger" if name == "helper" else None
                self.mutation = "corrections" if name == "inputs" else None
                self.postimage_failure = name == "postimage"
                self.assertEqual(self.run_driver(), code)
                if calls is not None:
                    self.assertEqual(self.calls, calls)
                _, terminal = self.terminal()
                self.assertEqual(terminal["status"], "failed")
                if stage is not None:
                    self.assertEqual((terminal["stages"][-1]["stage"], terminal["stages"][-1]["status"]), (stage, "failed"))
                if reason is not None:
                    self.assertIn(reason, terminal["blocking_reason"])
                self.assertTrue(self.output.exists())  # No automatic cleanup of the partial source.

if __name__ == "__main__":
    unittest.main()
