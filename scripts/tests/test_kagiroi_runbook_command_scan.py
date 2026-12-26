#!/usr/bin/env python3
"""The scanner finds build commands that do not go through the broker."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCANNER = ROOT / "scripts/kagiroi_runbook_command_scan.py"
CASES = json.loads(
    (ROOT / "scripts/tests/fixtures/runbook_command_governance_cases.json").read_text("utf-8")
)
scan = runpy.run_path(str(SCANNER))
Kind = scan["DocumentKind"]

BARE = "```bash\ncargo test\n```\n"


class Lines(unittest.TestCase):
    def test_every_case_reports_exactly_its_lines(self):
        for case in CASES["cases"]:
            with self.subTest(case["name"]):
                found = scan["scan_document_lines"](
                    case["markdown"],
                    Kind(case["document_kind"]),
                    frozenset(case.get("trusted_helper_paths", ())),
                )
                self.assertEqual(found, sorted(set(case["violations"])))

    def test_the_path_decides_how_a_document_is_read(self):
        for case in CASES["path_cases"]:
            with self.subTest(case["name"]):
                if case.get("rejected"):
                    with self.assertRaises(RuntimeError):
                        scan["document_kind_for_path"](case["path"])
                else:
                    self.assertEqual(
                        scan["document_kind_for_path"](case["path"]),
                        Kind(case["document_kind"]),
                    )


class Repository(unittest.TestCase):
    """The program reads the repository it starts in."""

    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.root = Path(held.name).resolve()
        subprocess.run(
            ["/usr/bin/git", "init", "--quiet", str(self.root)],
            check=True,
            env={"PATH": "/usr/bin:/bin", "HOME": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"},
        )
        self.docs = self.root / "docs/arbitrary/deep"
        self.docs.mkdir(parents=True)

    def write(self, name, kind, status):
        text = f"---\ntype: {kind}\nstatus: {status}\n---\n{BARE}"
        (self.docs / name).write_text(text, "utf-8")

    def run_scanner(self):
        return subprocess.run(
            [sys.executable, "-I", "-S", str(SCANNER)],
            cwd=self.root, capture_output=True, text=True, check=False,
        )

    def test_only_active_runbooks_are_read_at_any_depth(self):
        self.write("active.md", '"runbook" # quoted', "'active' # quoted")
        self.write("inactive.md", "runbook", "inactive")
        self.write("guide.md", "guide", "active")
        result = self.run_scanner()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "docs/arbitrary/deep/active.md\t6\tcargo test\n")

    def test_a_linked_document_stops_the_scan(self):
        target = self.root / "target.md"
        target.write_text("# target\n", "utf-8")
        os.symlink(target, self.docs / "linked.md")
        result = self.run_scanner()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("snapshot_symlinked", result.stderr)


if __name__ == "__main__":
    unittest.main()
