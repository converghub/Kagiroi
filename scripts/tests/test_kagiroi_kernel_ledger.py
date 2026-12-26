#!/usr/bin/env python3
"""The kernel ledger command writes rows that repeat the sources, and only those."""
import contextlib
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
TOOL = runpy.run_path(str(ROOT / "scripts/kagiroi_kernel_ledger.py"))
LEDGER = """\
# Why the first edge is there.
source_edge|kernel/src/main.rs|mod|kernel/src/a.rs
source_edge|kernel/src/main.rs|mod|kernel/src/b.rs
schema|kernel_linux_boundary_inventory_v2
# The set last changed with b.rs.
expanded_source_set|exact_raw_v2|old
# The compiler comes from the toolchain file.
rustc_identity|unchanged
actual_edge|builtin_attribute|10|old
actual_edge|glob_import|2|same
backflow|kernel/src/irq.rs|kernel/src/compat|policy|raw|normal|caller_zero|0
local_definition|main.rs|say|body|1
local_invocation|main.rs|say|main.rs|args|exact_normalized_args|3
local_forwarding|main.rs|say|body|expansion|reviewed_exact_expansion
"""


def compared(value):
    return {"expected": copy.deepcopy(value), "actual": copy.deepcopy(value)}


def report():
    """What the check reads from the sources the ledger above describes."""
    return {
        "raw_inventory": compared("old"),
        "source_edge_inventory": compared([["kernel/src/main.rs", "mod", "kernel/src/a.rs"],
                                           ["kernel/src/main.rs", "mod", "kernel/src/b.rs"]]),
        "macro": {
            "complete": True,
            "sections": {
                "local_definition_semantics": compared([[["main.rs", "say", "body"], 1]]),
                "local_invocation_semantics": compared([[["main.rs", "say", "main.rs", "args"], 3]]),
                "local_forwarding": compared([["main.rs", "say", "body", "expansion"]]),
                "external_imports": compared([]),
                "external_invocations": compared([]),
                "external_qualified_invocations": compared([]),
            },
            "edges": [
                {"category": "builtin_attribute", "comparison": compared({"count": 10, "digest": "old"})},
                {"category": "glob_import", "comparison": compared({"count": 2, "digest": "same"})},
            ],
        },
        "backflow": {
            "complete": True,
            "expected": [{"owner": "kernel/src/irq.rs", "count": 0, "raw_digest": "raw",
                          "normalized_digest": "normal", "origin": "kernel/src/compat",
                          "item": "policy", "enforcement": "caller_zero"}],
            "actual": [{"owner": "kernel/src/irq.rs", "count": 0, "raw_digest": "raw",
                        "normalized_digest": "normal"}],
        },
    }


class KernelLedgerTests(unittest.TestCase):
    def updated(self, change):
        found = report()
        change(found)
        return TOOL["updated"](LEDGER, found)

    def test_unchanged_sources_change_nothing(self):
        self.assertEqual(self.updated(lambda found: None), (LEDGER, []))

    def test_a_changed_source_moves_its_rows_and_keeps_the_notes(self):
        def change(found):
            found["raw_inventory"]["actual"] = "new"
            found["macro"]["edges"][0]["comparison"]["actual"] = {"count": 12, "digest": "new"}
            found["backflow"]["actual"][0]["raw_digest"] = "raw2"
            found["macro"]["sections"]["local_invocation_semantics"]["actual"][0][1] = 4

        text, decide = self.updated(change)
        self.assertEqual(decide, [])
        self.assertEqual(text, LEDGER
                         .replace("exact_raw_v2|old", "exact_raw_v2|new")
                         .replace("builtin_attribute|10|old", "builtin_attribute|12|new")
                         .replace("policy|raw|normal", "policy|raw2|normal")
                         .replace("exact_normalized_args|3", "exact_normalized_args|4"))

    def test_a_new_and_a_removed_file_move_the_edges(self):
        def change(found):
            found["source_edge_inventory"]["actual"] = [
                ["kernel/src/main.rs", "mod", "kernel/src/b.rs"],
                ["kernel/src/b.rs", "path", "kernel/src/c.rs"]]

        text, decide = self.updated(change)
        self.assertEqual(decide, [])
        self.assertEqual(text, LEDGER.replace(
            "source_edge|kernel/src/main.rs|mod|kernel/src/a.rs\n", "").replace(
            "kernel/src/b.rs\nschema",
            "kernel/src/b.rs\nsource_edge|kernel/src/b.rs|path|kernel/src/c.rs\nschema"))

    def test_what_the_ledger_allows_is_left_to_a_person(self):
        def caller(found):
            found["backflow"]["actual"][0]["count"] = 1

        def caller_elsewhere(found):
            found["backflow"]["actual"].append({"owner": "kernel/src/new.rs", "count": 1,
                                                "raw_digest": "x", "normalized_digest": "y"})

        def foreign_macro(found):
            found["macro"]["sections"]["external_invocations"]["actual"].append(
                [["main.rs", "vec", "other::vec"], 1])

        def expansion(found):
            found["macro"]["sections"]["local_forwarding"]["actual"][0][3] = "other"

        def unread(found):
            found["macro"] = {"complete": False, "error": "unknown macro"}

        for change in (caller, caller_elsewhere, foreign_macro, expansion, unread):
            with self.subTest(change.__name__):
                text, decide = self.updated(change)
                self.assertTrue(decide)
                self.assertEqual(text, LEDGER)

    def test_file_digests_follow_the_files(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory)
            (repo / "Cargo.toml").write_bytes(b"[workspace]\n")
            (repo / "build.rs").write_bytes(b"fn main() {}\n")
            digest = [hashlib.sha256((repo / name).read_bytes()).hexdigest() for name in ("Cargo.toml", "build.rs")]
            text = TOOL["with_file_digests"](
                "# note\ncargo_authority|Cargo.toml|old\ngenerated_transform|build.rs|make|old|body|out\n", repo)
            self.assertEqual(text, f"# note\ncargo_authority|Cargo.toml|{digest[0]}\n"
                                   f"generated_transform|build.rs|make|{digest[1]}|body|out\n")

    def test_the_report_is_found_among_the_test_output(self):
        record = {"schema": TOOL["SCHEMA"], "raw_inventory": {}}
        output = "running 1 test\n\n{broken\n" + json.dumps(record) + "\ntest ... ok\n"
        self.assertEqual(TOOL["found_report"](output), record)
        self.assertIsNone(TOOL["found_report"]("evidence=out/run/one.json\n"))

    def test_a_refusal_shows_its_reason_and_leaves_the_ledger(self):
        with tempfile.TemporaryDirectory() as directory:
            repo = Path(directory)
            for path, text in ((TOOL["LEDGER"], LEDGER), (TOOL["BROKER"], "#!/bin/sh\necho why; exit 78\n"),
                               ("xtask/support/broker-policy.v1.json", json.dumps({
                                   "environment": {"ambient_secret_name_patterns": ["TOKEN"]}, "secret_posture": {}}))):
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                (repo / path).write_text(text)
            (repo / TOOL["BROKER"]).chmod(0o755)
            for environment, shown, reason in (({}, "why\n", "above"), ({"GH_TOKEN": "value"}, "", "env -u GH_TOKEN python3")):
                errors = io.StringIO()
                with self.subTest(environment), patch.dict(os.environ, environment, clear=True), \
                        contextlib.redirect_stderr(errors), self.assertRaisesRegex(TOOL["LedgerError"], reason):
                    TOOL["update"](repo)
                self.assertEqual(errors.getvalue(), shown)
                self.assertEqual((repo / TOOL["LEDGER"]).read_text(), LEDGER)

    def test_the_real_ledger_survives_unchanged(self):
        text = (ROOT / TOOL["LEDGER"]).read_text()
        for kind in ("source_edge", "actual_edge", "local_definition", "local_invocation", "backflow"):
            rows = [line for line in text.splitlines() if line.split("|", 1)[0] == kind]
            self.assertTrue(rows, kind)
            self.assertEqual("".join(TOOL["replaced"](text.splitlines(keepends=True), kind, 1, rows)), text)


if __name__ == "__main__":
    unittest.main()
