#!/usr/bin/env python3
"""境界検査の仮想マシンの起動役が、合わない入力を、何かを作る前に断ることを確かめる。"""
import hashlib
from pathlib import Path
import subprocess
import tempfile
import unittest

LAUNCHER = Path(__file__).resolve().with_name("kagiroi_mac_vz_containerization_controller_test.sh")
DIGEST = "sha256:" + "a" * 64


class VmLauncherTest(unittest.TestCase):
    def test_a_launch_that_does_not_match_its_inputs_makes_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            runner = root / "runner"
            runner.write_bytes(b"runner")
            exact = "sha256:" + hashlib.sha256(b"runner").hexdigest()
            evidence = root / "evidence"
            taken = root / "taken"
            taken.mkdir()
            good = ["--boundary-policy-capture", str(runner), exact, "/boot", DIGEST,
                    "/builder", DIGEST, "/workload", DIGEST, str(evidence)]

            def changed(index, value):
                return [*good[:index], value, *good[index + 1:]]

            contained = "descendant-contained"
            for name, argv, execution_class, status in (
                    ("no argument", [], contained, 2),
                    ("one argument short", good[:-1], contained, 2),
                    ("one argument more", [*good, "/more"], contained, 2),
                    ("an unknown mode", changed(0, "--surface-capture"), contained, 2),
                    ("another execution class", good, "authority-free-local-diagnostic", 74),
                    ("no execution class", good, "", 74),
                    ("a missing runner", changed(1, str(root / "missing")), contained, 74),
                    ("a relative runner", changed(1, "runner"), contained, 74),
                    ("another runner than named", changed(2, DIGEST), contained, 74),
                    ("a malformed digest", changed(2, exact.upper()), contained, 74),
                    ("a relative evidence folder", changed(9, "evidence"), contained, 74),
                    ("an evidence folder that exists", changed(9, str(taken)), contained, 74)):
                with self.subTest(name):
                    run = subprocess.run(
                        ["/bin/bash", "-p", str(LAUNCHER), *argv], cwd=root, timeout=10,
                        capture_output=True, text=True,
                        env={"PATH": "/usr/bin:/bin",
                             "KAGIROI_BUILD_BROKER_EXECUTION_CLASS": execution_class})
                    self.assertEqual(run.returncode, status, run.stderr)
                    self.assertFalse(evidence.exists())
                    self.assertEqual(list(taken.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
