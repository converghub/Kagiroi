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

    def test_normal_scan_cannot_select_a_different_inventory_from_the_environment(self):
        (self.root / "AGENTS.md").write_text(BARE, "utf-8")
        subprocess.run(["/usr/bin/git", "add", "AGENTS.md"], cwd=self.root, check=True)
        result = subprocess.run(
            [sys.executable, "-I", "-S", str(SCANNER)], cwd=self.root,
            env={"GIT_DIR": "/missing", "GIT_WORK_TREE": "/missing",
                 "DEVELOPER_DIR": "/missing", "KAGIROI_REQUIRED_TEST_SOURCE_VIEW": "1"},
            capture_output=True, text=True, check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "AGENTS.md\t2\tcargo test\n")

    def test_document_mode_cannot_produce_the_checkout_manifest(self):
        result = subprocess.run(
            [sys.executable, "-I", "-S", str(SCANNER),
             "--isolated-document", "--manifest-out", "out/instructions.json"],
            cwd=self.root, capture_output=True, text=True, check=False,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("runbook_scanner_invalid_arguments", result.stderr)

    def test_isolated_document_checks_the_disposable_index_and_fails_closed(self):
        # The private index names only the nested AGENTS.md. The real repo
        # and the workspace itself each contain a different top-level file.
        tools_env = {"PATH": "/usr/bin:/bin", "HOME": "/dev/null", "GIT_CONFIG_NOSYSTEM": "1"}
        developer = subprocess.check_output(
            ["/usr/bin/xcode-select", "-p"], env=tools_env, text=True
        ).strip() if sys.platform == "darwin" else "/"
        python = Path(developer) / "usr/bin/python3"
        workspace = self.root / "workspace"
        (workspace / "nested").mkdir(parents=True)
        (workspace / "nested/AGENTS.md").write_text(BARE, "utf-8")
        (workspace / "AGENTS.md").write_text(BARE, "utf-8")
        git_dir = self.root / "tmp/document.git"
        git_dir.parent.mkdir()
        git = str(Path(developer) / "usr/bin/git")
        subprocess.run(
            [git, "init", "--quiet", "--bare", "--template=", str(git_dir)],
            env=tools_env, check=True,
        )
        env = dict(tools_env, GIT_DIR=str(git_dir), GIT_WORK_TREE=str(workspace),
                   DEVELOPER_DIR=developer, KAGIROI_REQUIRED_TEST_SOURCE_VIEW="1")
        subprocess.run(
            [git, "add", "nested/AGENTS.md"], cwd=workspace, env=env, check=True,
        )

        def run(**changes):
            return subprocess.run(
                [str(python), "-I", "-S", str(SCANNER), "--isolated-document"],
                cwd=workspace, env={**env, **changes},
                capture_output=True, text=True, check=False,
            )

        result = run(GIT_INDEX_FILE="/missing")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "nested/AGENTS.md\t2\tcargo test\n")
        for change in ({"GIT_DIR": str(self.root / ".git")}, {"GIT_WORK_TREE": str(self.root)},
                       {"KAGIROI_REQUIRED_TEST_SOURCE_VIEW": "0"}, {"DEVELOPER_DIR": "/missing"}):
            with self.subTest(change):
                self.assertNotEqual(run(**change).returncode, 0)
        index = git_dir / "index"
        index.rename(git_dir / "held")
        index.symlink_to("held")
        self.assertIn("snapshot_document_index_invalid", run().stderr)


if __name__ == "__main__":
    unittest.main()
