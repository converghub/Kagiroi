#!/usr/bin/env python3
"""Module input/custody rejection tests; no Lean or proof acceptance."""

import copy
import importlib.util
import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
REPO = Path(__file__).absolute().parents[2]
spec = importlib.util.spec_from_file_location("module_diagnostic", REPO / "scripts/kagiroi_lean_module_diagnostic.py")
subject = importlib.util.module_from_spec(spec)
spec.loader.exec_module(subject)


class ModuleAdmissionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="lean-module-admission-", dir=REPO / "out/review")
        self.root = Path(self.temporary.name)

    def tearDown(self):
        self.temporary.cleanup()

    def write(self, name, raw):
        path = self.root / name
        subject.make_parents(path.parent, self.root)
        subject.base.create_file(path, raw)
        return path

    def entry(self, name, raw):
        path = self.write(str(subject.module_path(name)), raw)
        return {"name": name, "source": str(path), "sha256": subject.base.digest(raw),
                "bytes": len(raw), **subject.source_header(raw)}

    def manifest(self, entries, names=None):
        return {"schema": subject.SCHEMA, "modules": entries,
                "entry_modules": names or [entries[-1]["name"]], "toolchain_inventory_sha256": "a" * 64,
                "static_data": []}

    def admit(self, manifest, label="manifest.json"):
        raw = json.dumps(manifest).encode()
        path = self.write(label, raw)
        return subject.source_manifest_snapshot(REPO, path, subject.base.digest(raw))

    def test_comments_and_body_strings_do_not_supply_imports(self):
        header = subject.source_header(b'/- import Evil /- nested -/ -/\n-- import Other\nimport Safe\ndef s := "import Fake"\n')
        self.assertEqual(header["imports"], ["Init", "Safe"])
        for raw in ("import «Odd.Name»", "import A/../../B", "import A.λ", "/- import Foo"):
            with self.subTest(raw=raw), self.assertRaises(subject.base.Rejected):
                subject.source_header(raw.encode())

    def test_module_paths_cannot_escape_or_create_extensions(self):
        for value in ("../A", "/A", "A..B", "A/B", "A\nB", "A\\B", "A."):
            with self.subTest(value=value), self.assertRaises(subject.base.Rejected):
                subject.module_path(value)
        self.assertEqual(subject.module_path("A.B", ".olean.private"), Path("A/B.olean.private"))

    def test_digest_and_declared_header_drift_are_rejected(self):
        entry = self.entry("A", b"import Needed\n")
        changed = copy.deepcopy(entry)
        changed["imports"] = ["Init"]
        with self.assertRaisesRegex(subject.base.Rejected, "module_header_mismatch"):
            self.admit(self.manifest([changed]), "header.json")
        changed = copy.deepcopy(entry)
        changed["sha256"] = "0" * 64
        with self.assertRaisesRegex(subject.base.Rejected, "source_digest_mismatch"):
            self.admit(self.manifest([changed]), "digest.json")
        # One source file stands for one name.
        with self.assertRaisesRegex(subject.base.Rejected, "module_duplicate"):
            self.admit(self.manifest([entry, entry]), "duplicate.json")
        with self.assertRaisesRegex(subject.base.Rejected, "module_source_alias"):
            self.admit(self.manifest([entry, {**entry, "name": "Alias"}]), "alias.json")

    def test_missing_cycle_shadow_and_unused_import_inputs_rejected(self):
        entries = [self.entry("A", b"prelude\n"), self.entry("B", b"import A\n")]
        _, modules, snapshot = self.admit(self.manifest(entries))
        self.assertEqual(subject.dependency_order(modules, ["B"], {"Init"}),
                         (["A", "B"], {"A": set(), "B": {"A"}}))
        self.assertEqual(set(snapshot["sources"]), {"A", "B"})
        cases = [
            ({"A": {"imports": ["Missing"]}}, ["A"], set(), "module_import_missing"),
            ({"A": {"imports": ["B"]}, "B": {"imports": ["A"]}}, ["A"], set(), "module_import_cycle"),
            ({"Init": {"imports": []}}, ["Init"], {"Init"}, "stdlib_module_shadowed"),
            ({"A": {"imports": []}, "Extra": {"imports": []}}, ["A"], set(), "module_outside_entry_closure"),
        ]
        for modules, entries, stdlib, reason in cases:
            with self.subTest(reason=reason), self.assertRaisesRegex(subject.base.Rejected, reason):
                subject.dependency_order(modules, entries, stdlib)

    def test_policy_has_exact_module_reads_and_writes(self):
        source = self.root / "input/A.lean"
        dependency = self.root / "objects/B.olean"
        outputs = subject.object_family(self.root / "objects", "A", True)
        policy = subject.module_policy(self.root / "tool", source, self.root / "objects",
                                       (dependency,), outputs, self.root / "child", 123)
        self.assertIn('(deny default)', policy)
        self.assertIn('(literal "' + str(dependency) + '")', policy)
        self.assertIn('(literal "' + str(outputs[-1]) + '.tmp.123")', policy)
        for forbidden in ('process-fork', 'network-outbound', 'bin/lake', 'bin/leanchecker',
                          '(subpath "' + str(self.root / "objects"), '(subpath "' + str(self.root / "input")):
            self.assertNotIn(forbidden, policy)
        paths = [Path("/objects") / str(i % 16) / f"Module{i}.olean" for i in range(1024)]
        filters = subject.dependency_read_filters(paths)
        pairs = re.findall(r'\(require-all \(regex #"([^"]+)"\) \(regex #"([^"]+)"\)\)', filters)
        self.assertTrue(pairs)
        self.assertNotIn("subpath", filters)
        compiled = [(re.compile(parent), re.compile(name)) for parent, name in pairs]
        for path in paths + [paths[0].with_suffix(".ir"), paths[0].parent / paths[1].name,
                             paths[0].parent / "nested" / paths[0].name, Path("/other/0/Module0.olean")]:
            observed = any(parent.match(str(path)) and name.search(str(path)) for parent, name in compiled)
            self.assertEqual(observed, path in paths, path)
        unusual = Path("/objects/[1]/odd.olean")
        self.assertIn('(literal "/objects/[1]/odd.olean")',
                      subject.dependency_read_filters([*paths, unusual]))
        env = subject.module_environment(self.root / "tool", self.root / "objects", self.root / "child")
        self.assertEqual(env["LEAN_PATH"], str(self.root / "objects"))
        self.assertEqual(env["LEAN_SRC_PATH"], "")
        self.assertEqual(env["HOME"], "/var/empty")

    def test_missing_or_changed_object_family_is_rejected(self):
        obj = self.write("objects/A.olean", b"sealed")
        expected = {"A.olean": {"bytes": 6, "sha256": subject.base.digest(b"sealed"),
                                 "identity": subject.base.identity(obj.lstat())}}
        self.assertEqual(subject.object_snapshot(obj.parent, expected, 100), expected)
        with self.assertRaisesRegex(subject.base.Rejected, "object_family_incomplete"):
            subject.object_snapshot(obj.parent, {**expected, "A.olean.private": {}}, 100)
        obj.write_bytes(b"change")
        with self.assertRaisesRegex(subject.base.Rejected, "object_drift"):
            subject.object_snapshot(obj.parent, expected, 100)
        manifest = {"entry_modules": ["CoverageAudit"]}
        modules = {"Core": {"sha256": subject.XTASK_GENERATED_CORE, "imports": ["Init", "Aeneas"]},
                   "Export": {"sha256": "1c60d571dc24bfb99e7cbb218d8d489919bbc871238f6db9c76248521fbea998"}}
        closure = {"CoverageAudit": {"XtaskCoverage", "Projection", "BackendResult"}}
        with self.assertRaisesRegex(subject.base.Rejected, "xtask_backend_archive_digest"):
            subject.xtask_release_input(REPO, obj)
        with self.assertRaisesRegex(subject.base.Rejected, "xtask_backend_source_context"):
            subject.xtask_backend_plan({"entry_modules": ["Other"]}, modules, closure)
        with self.assertRaisesRegex(subject.base.Rejected, "xtask_backend_source_graph"):
            subject.xtask_backend_plan(manifest, modules, closure)

    def test_static_data_requires_exact_destination_consumer_and_bytes(self):
        entry = self.entry("Consumer", b"prelude\n")
        data = self.write("source/widget.js", b"approved data")
        manifest = self.manifest([entry])
        manifest["static_data"] = [{"source": str(data), "sha256": subject.base.digest(b"approved data"),
                                    "bytes": 13, "destination": "widget/js/example.js", "consumers": ["Consumer"]}]
        self.admit(manifest)
        for key, value, reason in [
                ("destination", "../outside.js", "static_data_destination"),
                ("consumers", ["Unrelated"], "static_data_consumers"),
                ("sha256", "0" * 64, "source_digest_mismatch")]:
            changed = copy.deepcopy(manifest)
            changed["static_data"][0][key] = value
            with self.subTest(key=key), self.assertRaisesRegex(subject.base.Rejected, reason):
                self.admit(changed, key + ".json")

    def test_per_child_fence_rejects_input_drift_and_missing_family(self):
        obj = self.write("objects/A.olean", b"sealed")
        expected = {obj: subject.base.identity(obj.lstat())}
        anchors = {}
        subject.remember_input_parents(expected, anchors)
        subject.check_module_inputs(expected, anchors)
        obj.write_bytes(b"changed")
        with self.assertRaisesRegex(subject.base.Rejected, "module_input_drift"):
            subject.check_module_inputs(expected, anchors)
        obj.rename(obj.with_suffix(".preserved"))
        with self.assertRaises(OSError):
            subject.check_module_inputs(expected, anchors)

    def test_stdlib_root_shadow_and_casefold_alias_are_rejected(self):
        for name in ("Lean.Extra", "Init.Extra", "init.Extra", "lEaN.Extra"):
            with self.subTest(name=name), self.assertRaisesRegex(subject.base.Rejected, "stdlib_module_shadowed"):
                subject.dependency_order({name: {"imports": []}}, [name], {"Init", "Lean.Environment"})
        entry = self.entry("Original", b"prelude\n")
        alias = {**entry, "name": "original"}
        with self.assertRaisesRegex(subject.base.Rejected, "module_casefold_collision"):
            self.admit(self.manifest([entry, alias]))
        other = self.entry("Different", b"prelude\n")
        mixed = [{**entry, "name": "Pkg.A"}, {**other, "name": "pkg.B"}]
        with self.assertRaisesRegex(subject.base.Rejected, "module_directory_casefold_collision"):
            self.admit(self.manifest(mixed), "directory-casefold.json")

    def test_original_parent_identity_is_included_and_empty_directory_rejected(self):
        entry = self.entry("Nested.Source", b"prelude\n")
        manifest = self.manifest([entry])
        _, _, before = self.admit(manifest)
        original_parent = Path(entry["source"]).parent
        original_parent.rename(self.root / "preserved-source")
        original_parent.mkdir(mode=0o700)
        (self.root / "preserved-source/Source.lean").rename(Path(entry["source"]))
        raw = (self.root / "manifest.json").read_bytes()
        _, _, after = subject.source_manifest_snapshot(REPO, self.root / "manifest.json", subject.base.digest(raw))
        self.assertNotEqual(before["parents"], after["parents"])
        empty = self.root / "objects"
        empty.mkdir(mode=0o700)
        (empty / "unknown").mkdir(mode=0o700)
        with self.assertRaisesRegex(subject.base.Rejected, "unexpected_object_directory"):
            subject.object_snapshot(empty, {}, 100)

if __name__ == "__main__":
    if len(sys.argv) != 1:
        raise SystemExit("module admission gate takes no arguments or test filters")
    runner_spec = importlib.util.spec_from_file_location(
        "lean_admission_runner", REPO / "scripts/tests/kagiroi_lean_diagnostic_test.py")
    runner = importlib.util.module_from_spec(runner_spec)
    runner_spec.loader.exec_module(runner)
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(ModuleAdmissionTests)
    raise SystemExit(0 if runner.run_admission_suite(suite, 10, sys.stderr) else 1)
