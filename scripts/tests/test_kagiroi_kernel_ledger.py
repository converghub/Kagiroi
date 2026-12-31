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
import subprocess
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


class OwnerProposalTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.repo = Path(directory.name).resolve()
        environment = patch.dict(os.environ, {"PATH": os.environ["PATH"], "HOME": str(self.repo),
                                               "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}, clear=True)
        environment.start()
        self.addCleanup(environment.stop)
        self.git("init", "-q", "--template=")
        self.output = "out/review/test-kernel"
        self.directory = self.repo / self.output
        self.directory.parent.mkdir(parents=True)
        (self.repo / ".gitignore").write_text("/out/\n")
        self.source = self.repo / "kernel/src/a.rs"
        self.before = LEDGER.replace("exact_raw_v2|old", "exact_raw_v2|" + "1" * 64)
        self.ledger = self.repo / TOOL["LEDGER"]
        for path, text in [(self.ledger, self.before), (self.source, "fn old() {}\n"),
                           (self.source.with_name("b.rs"), "fn b() {}\n"),
                           (self.repo / TOOL["BUDGETS"], '      - path: "kernel/src/b.rs"\n'),
                           (self.repo / TOOL["COLLECTOR"], "fn observe() {}\n")]:
            path.parent.mkdir(exist_ok=True, parents=True)
            path.write_text(text)
        self.git("add", "--all")
        self.git("-c", "user.name=fixture", "-c", "user.email=test@example.invalid", "commit", "-q", "-m", "base")
        self.base = self.git("rev-parse", "HEAD").decode().strip()
        self.source.write_text("fn old() {}\n// review\n")
        self.diff = self.git(*TOOL["DIFF"])
        self.digest = TOOL["sha"](self.diff)
        self.found = report()
        self.found["macro"]["inventory_error"] = self.found["backflow"]["inventory_error"] = None
        self.found["source_edge_inventory"]["matches"] = True
        collector = TOOL["sha"]((self.repo / TOOL["COLLECTOR"]).read_bytes())
        self.found.update(schema=TOOL["SCHEMA"], role="diagnostic_candidate", acceptance_eligible=False,
                          release_proof=False, direct_merge=False, baseline_written=False, collection_complete=True,
                          inventory={"path": str(TOOL["LEDGER"]), "digest": TOOL["sha"](self.ledger.read_bytes())},
                          collector={"path": str(TOOL["COLLECTOR"]), "digest": collector, "compiled_digest": collector},
                          broker_context={"source_generation": "sha256:" + "2" * 64, "action_id": "sha256:" + "3" * 64},
                          raw_inventory={"expected": "1" * 64, "actual": "4" * 64, "matches": False},
                          source_records=[{"owner": "kernel/src/a.rs", "digest": TOOL["sha"](self.source.read_bytes())}])

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.repo)

    def propose(self, change=None, **kwargs):
        def observe(repo, *, proposal):
            self.assertTrue(proposal)
            if change:
                change(self.found)
            return self.found

        with patch.dict(TOOL["owner_proposal"].__globals__, {"observe": observe}):
            TOOL["owner_proposal"](self.repo, kwargs.get("output", self.output),
                                   kwargs.get("base", self.base), kwargs.get("digest", self.digest))

    def refuse(self, *args, **kwargs):
        with self.assertRaises(TOOL["LedgerError"]):
            self.propose(*args, **kwargs)
        self.assertFalse((self.directory / "proposal.diff").exists())

    def test_new_diff_applies_to_the_exact_base_without_editing_the_checkout(self):
        before = self.ledger.stat()
        self.propose()
        self.assertEqual(self.ledger.stat().st_mtime_ns, before.st_mtime_ns)
        self.assertEqual(self.git(*TOOL["DIFF"]), self.diff)
        combined = (self.directory / "proposal.diff").read_bytes()
        self.assertTrue(combined.startswith(self.diff))
        record = json.loads((self.directory / "record.json").read_text())
        self.assertEqual((record["base"], record["source_diff_sha256"], record["proposal_sha256"]),
                         (self.base, self.digest, TOOL["sha"](combined)))
        self.assertFalse(any(record[k] for k in ("direct_merge", "acceptance_eligible", "release_proof", "baseline_written")))
        with self.assertRaises(TOOL["LedgerError"]):
            self.propose()
        self.source.write_bytes(self.git("show", "HEAD:kernel/src/a.rs"))
        self.git("apply", "--whitespace=error", str(self.directory / "proposal.diff"))
        self.assertEqual(self.source.read_text(), "fn old() {}\n// review\n")
        self.assertEqual(self.ledger.read_text(), self.before.replace("1" * 64, "4" * 64))

    def test_user_context_preference_cannot_move_a_source_insertion(self):
        self.git("config", "diff.context", "0")
        original = b"fn a() {}\nfn b() {}\nfn c() {}\n"
        self.source.write_bytes(original)
        self.git("add", "kernel/src/a.rs")
        self.git("-c", "user.name=fixture", "-c", "user.email=test@example.invalid", "commit", "-q", "-m", "lines")
        self.base = self.git("rev-parse", "HEAD").decode().strip()
        reviewed = original.replace(b"fn c", b"// before c\nfn c")
        self.source.write_bytes(reviewed)
        self.found["source_records"][0]["digest"] = TOOL["sha"](reviewed)
        self.propose(digest=TOOL["sha"](self.git(*TOOL["DIFF"])))
        self.source.write_bytes(original)
        self.git("apply", "--whitespace=error", str(self.directory / "proposal.diff"))
        self.assertEqual(self.source.read_bytes(), reviewed)

    def test_environment_cannot_override_explicit_diff_context(self):
        with patch.dict(os.environ, {"GIT_DIFF_OPTS": "--unified=0"}):
            self.refuse(digest=TOOL["sha"](self.git(*TOOL["DIFF"])))

    def test_reviewed_base_and_bytes_must_hold_through_the_observation(self):
        self.refuse(base="HEAD")
        self.refuse(digest="0" * 64)
        self.refuse(lambda _: self.source.write_text("fn changed() {}\n"))

    def test_other_rows_incomplete_or_mismatched_observation_are_not_proposals(self):
        original = self.found
        for change in (
            lambda r: r["macro"]["sections"]["external_imports"]["actual"].append(["new"]),
            lambda r: r["macro"]["edges"][0]["comparison"]["actual"].update(count=12),
            lambda r: r["backflow"]["actual"][0].update(count=1),
            lambda r: r["inventory"].update(digest="a" * 64),
            lambda r: r["collector"].update(compiled_digest="b" * 64),
            lambda r: r.update(source_records=[]),
            lambda r: r.update(collection_complete=False),
            lambda r: r.update(acceptance_eligible=True),
            lambda r: r["raw_inventory"].update(expected="2" * 64),
            lambda r: r["raw_inventory"].update(actual="1" * 64),
        ):
            with self.subTest(line=change.__code__.co_firstlineno):
                self.found = copy.deepcopy(original)
                self.refuse(change)
        self.assertEqual(self.ledger.read_text(), self.before)

    def test_untracked_staged_and_out_of_scope_changes_are_refused(self):
        extra = self.source.with_name("new.rs")
        extra.write_text("fn added() {}\n")
        self.refuse()
        extra.unlink()
        for path in [self.ledger, self.repo / TOOL["COLLECTOR"], self.source.with_name("b.rs")]:
            saved = path.read_bytes()
            path.write_bytes(saved + b"\n")
            self.refuse(digest=TOOL["sha"](self.git(*TOOL["DIFF"])))
            path.write_bytes(saved)
        self.git("add", "kernel/src/a.rs")
        self.refuse()

    def test_no_aliases_or_overwrites(self):
        self.refuse(output="out/../kernel/elsewhere")
        self.directory.symlink_to(self.repo)
        self.refuse()
        self.directory.unlink()
        self.source.unlink()
        self.source.symlink_to("b.rs")
        self.refuse(digest=TOOL["sha"](self.git(*TOOL["DIFF"])))

    def test_cached_and_stale_source_reports_do_not_supply_owner_proposals(self):
        generation = self.found["broker_context"]["source_generation"]
        cache = self.repo / TOOL["REPORT"]
        cache.parent.mkdir()
        cache.write_text(json.dumps(self.found))
        for printed, current in (("", generation), (json.dumps(self.found), "sha256:" + "9" * 64)):
            with patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout=printed)), \
                    patch.object(subprocess, "check_output", side_effect=[json.dumps({"digest": generation}),
                                                                         json.dumps({"digest": current})]), \
                    self.assertRaisesRegex(TOOL["LedgerError"], "fresh observation"):
                TOOL["observe"](self.repo, proposal=True)
        self.assertEqual(cache.read_text(), json.dumps(self.found))

    def test_fresh_owner_observation_cannot_write_the_normal_cache_or_change_cargo_inputs(self):
        outcome = subprocess.CompletedProcess([], 0, stdout=json.dumps(self.found))
        generation = json.dumps({"digest": self.found["broker_context"]["source_generation"]})
        with patch.object(subprocess, "run", return_value=outcome) as broker, \
                patch.object(subprocess, "check_output", return_value=generation):
            self.assertEqual(TOOL["observe"](self.repo, proposal=True), self.found)
        argv = broker.call_args[0][0]
        self.assertEqual(argv[0], TOOL["BROKER"])
        self.assertEqual(argv[argv.index("--") + 1:],
                         ["cargo", "test", "--locked", "--offline", *TOOL["OBSERVE"][2:]])
        self.assertFalse((self.repo / TOOL["REPORT"]).exists())



    def test_hidden_changes_cannot_supply_the_collector(self):
        name = str(TOOL["COLLECTOR"])
        self.git("update-index", "--assume-unchanged", name)
        (self.repo / name).write_bytes(b"// hidden\n")
        self.assertEqual(self.git(*TOOL["DIFF"]), self.diff)
        self.refuse()

    def test_no_publication_through_a_replaced_output_parent_or_an_interrupted_write(self):
        def replace(_):
            root = self.directory.parent
            root.rename(root.with_name("moved"))
            root.symlink_to(root.with_name("moved"), target_is_directory=True)

        with self.assertRaises(OSError):
            self.propose(replace)
        self.assertFalse(self.directory.exists())
        self.directory.parent.unlink()
        self.directory.parent.mkdir()
        with patch.object(os, "rename", side_effect=OSError("interrupted")), self.assertRaises(OSError):
            self.propose()
        self.assertFalse((self.directory / "proposal.diff").exists())


if __name__ == "__main__":
    unittest.main()
