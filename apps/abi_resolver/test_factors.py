"""Independent cohorts, paired-order controls and input custody."""
import copy
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import experiment, factors, fixtures, linux, observations, pack, policy, replay
from evolution.image import read_json
from probe import digest, encode, fingerprint
from test_compatibility import FILE, newc
from test_evolution import Trial, output


class Controls(unittest.TestCase):
    def setUp(self):
        self.t = Trial("direct", "closure", "system")
        self.rows = [dict(case, sha256=digest(case["command"].encode())) for case in self.t.config["cases"]]
        self.plan = dict(policy.initial(), mode="closure", cpu_hint=True)
        self.t.config = factors.settings("learn", "a" * 64, self.rows, {}, {
            "boot_image": "b" * 64, "policy": self.plan})

    def test_dependencies_do_not_enable_recipe_or_cpu(self):
        audit = self.t.run()
        labels = ["system", "dependencies", "empty", "cpu", "frozen"]
        self.assertEqual([r["label"] for r in audit.sweeps],
                         [k + "-forward" for k in labels] + [k + "-reverse" for k in reversed(labels)])
        self.assertEqual(audit.steps, [])
        self.assertEqual(audit.proofs, [])
        self.assertEqual(audit.boundaries, {"unchanged": {"event": "unchanged", "plan": self.plan}})
        stage = audit.by_label("dependencies-forward")
        self.assertEqual(stage["provider_mode"], "closure")
        env = observations.launch_env(["/dep"], stage["plan"])
        self.assertEqual(env["LD_LIBRARY_PATH"], "/dep")
        self.assertNotIn("KAGIROI_ABI_RECIPE", env)
        self.assertNotIn("GC_NPROCS", env)
        result = factors.effects(audit, self.rows, self.t.indexes)
        self.assertEqual(result["changes"][0]["gains"], ["sample0", "sample1"])
        self.assertEqual(result["totals"]["system"]["matched"], 1)
        self.assertEqual(result["totals"]["frozen"]["matched"], 3)
        self.assertFalse(any(c["losses"] or c["indeterminate"] for c in result["changes"]))
        self.assertFalse(any("expected" in case for case in self.t.config["cases"]))

    def test_exception_or_changed_failure_is_not_a_gain(self):
        self.plan["recipe"] = "01" + "00" * 10  # distinguish this intervention from the CPU control
        for order in ("reverse", "forward"):
            self.t.changes["system-" + order, 0] = {"error": "TimeoutExpired", "detail": ""}
            self.t.changes["frozen-" + order, 2] = output(b"different\n")
        self.t.changes["system-reverse", 1] = output(b"failure", code=1)
        result = factors.effects(self.t.run(), self.rows, self.t.indexes)
        self.assertEqual(result["totals"]["system"]["indeterminate"], 2)
        self.assertEqual(result["changes"][-2],
                         {"from": "system", "to": "frozen", "losses": ["sample2"], "gains": [],
                          "indeterminate": ["sample0", "sample1"]})

    def test_identical_environments_with_different_results_are_inconclusive(self):
        for order in ("reverse", "forward"):
            self.t.changes["dependencies-" + order, 2] = output(b"changed")
            self.t.changes["cpu-" + order, 0] = output(b"changed")
        result = factors.effects(self.t.run(), self.rows, self.t.indexes)
        apps = result["applications"]
        for i, first, second in ((0, "cpu", "frozen"), (2, "system", "dependencies")):
            self.assertEqual(apps[i]["conditions"][first], apps[i]["conditions"][second])
            self.assertIsNone(apps[i]["states"][first])
            self.assertIsNone(apps[i]["states"][second])
        self.assertFalse(result["changes"][0]["losses"] or result["changes"][3]["gains"])

    def test_ordinary_evaluation_does_not_count_a_timeout_as_a_gain(self):
        self.t.config.update(role="supplement", runtime="a" * 64)
        self.t.changes["system", 0] = {"error": "TimeoutExpired", "detail": "no result"}
        audit = self.t.run()
        rows = [dict(row, source="unit", task="output") for row in self.rows]
        with patch("evolution.semantics.valid", return_value=True):
            result = replay.report(self.t.config, rows, audit, self.plan)
        self.assertEqual(result["indeterminate"], ["sample0"])
        self.assertEqual(result["gained"], ["sample1"])
        self.assertEqual(result["scores"]["frozen"], 3)

    def test_cannot_change_or_inject_control_into_training(self):
        self.t.run()
        self.t.config["cases"][0].update(expected=self.rows[0]["expected"])
        with self.assertRaisesRegex(ValueError, "answers"):
            experiment.run(self.t, self.t.config, self.t.indexes)
        for plan, label in ((self.plan, "dependencies-forward"), (None, "system")):
            with self.assertRaisesRegex(ValueError, "dependencies-only"):
                experiment.sweep(self.t, [], [], plan, label, provider_mode="direct")


class LinuxControls(unittest.TestCase):
    def setUp(self):
        self.cases = [{"command": "test", "sha256": digest(b"app"), "expected": fingerprint(output())}]
        self.app = [{**self.cases[0], **{key: {"result": output()} for key in ("frozen", "pipe", "pipe-fixed")}}]

    def compare(self, changes):
        lines = [f"REF 0 {label} {i} " + encode(changes.get((label, i), output())).decode()
                 for label in linux.LABELS for i in range(2)]
        return dict(linux.compare(lines, self.cases, False, self.app), count=1)

    def test_fixed_pipe_has_its_own_control_even_if_the_file_output_matches(self):
        self.assertTrue(linux.complete(self.compare({})))
        changes = {("pipe-fixed", i): output(b"pipe semantics") for i in (0, 1)}
        first = self.compare(changes)
        self.assertTrue(linux.complete(first, ("file",)))
        self.assertFalse(linux.complete(first))
        self.assertEqual(first["comparisons"]["pipe-fixed"]["different"], ["test"])
        self.app[0]["pipe-fixed"]["result"] = output(b"pipe semantics")
        second = self.compare(changes)
        self.assertEqual(second["comparisons"]["pipe-fixed"]["matched"], 1)
        self.assertEqual(second["different"]["pipe-fixed"], ["test"])
        self.assertFalse(linux.complete(second))

    def test_repeats_must_be_stable_real_and_successful(self):
        for error in ({"error": "TimeoutExpired", "detail": ""}, output(b"other"), output(code=1)):
            summary = self.compare({("file", 1): error})
            self.assertEqual(summary["comparisons"]["file"]["inconclusive"], ["test"])
            self.assertFalse(linux.complete(summary, ("file",)))
        self.app[0]["frozen"]["result"] = output(code=1)
        failure = self.compare({("file", i): output(code=1) for i in (0, 1)})
        self.assertEqual(failure["comparisons"]["file"]["inconclusive"], ["test"])
        self.app[0]["sha256"] = digest(b"other")
        with self.assertRaisesRegex(ValueError, "unrelated"):
            self.compare({})

    def test_no_answers_proofs_or_changed_program_in_linux_payload(self):
        provider = digest(b"library")
        cfg = {"role": "learn", "providers": {"lib.so": provider}}
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "payload"
            lib = source / "pool" / provider / "lib.so"
            lib.parent.mkdir(parents=True)
            lib.write_bytes(b"library")
            (source / "bin").mkdir()
            (source / "bin/test").write_bytes(b"app")
            (source / "answer").write_bytes(b"not an input")
            payload = linux.control_inputs(root, cfg, self.cases, create=True) / "payload"
            self.assertFalse((payload / "answer").exists() or (payload / "proof").exists())
            self.assertNotIn("expected", read_json(payload / "trial.json")["cases"][0])
            linux.control_inputs(root, cfg, self.cases, create=False)
            (payload / "bin/test").write_bytes(b"other")
            with self.assertRaisesRegex(ValueError, "wrong Linux control inputs"):
                linux.control_inputs(root, cfg, self.cases, create=False)


class Inputs(unittest.TestCase):
    def test_omit_swap_and_changed_reference_rejected(self):
        for role in ("novel", "fifth", "sixth"):
            with self.subTest(cohort=role):
                file = fixtures.INDEPENDENT[role][2]
                order = read_json(fixtures.HERE / file)
                rows = fixtures.Catalog(role).rows(role)
                invalid = copy.deepcopy(order)
                next(e for e in invalid["eligibility"] if e["omit"])["omit"] = None
                with self.assertRaisesRegex(ValueError, "eligibility|duplicate eligible"):
                    fixtures.validate_independent(role, invalid, rows)
                invalid = copy.deepcopy(order)
                # Dropping an otherwise eligible row cannot be rescued by
                # taking a later entry after seeing a guest score.
                next(e for e in invalid["eligibility"] if e["omit"] is None)["omit"] = "changed"
                with self.assertRaisesRegex(ValueError, "eligibility"):
                    fixtures.validate_independent(role, invalid, rows)
                included = [e for e in invalid["eligibility"] if not e["omit"]]
                included[-1]["stdout"] = included[0]["stdout"]
                with self.assertRaisesRegex(ValueError, "duplicate eligible"):
                    fixtures.validate_independent(role, invalid, rows)
                with self.assertRaisesRegex(ValueError, "selection"):
                    fixtures.validate_independent(role, order, rows[::-1])
                fixtures.oracle(rows[0])["stdout"] = "f" * 64
                with self.assertRaisesRegex(ValueError, "Linux comparison"):
                    fixtures.validate_independent(role, order, rows)

    def test_unique_sources_and_separate_provider_inventory(self):
        base = fixtures.Catalog("learn")
        previous = [r for name, group in base.groups.items() if name != "sixth" for r in group]
        self.assertEqual(len(previous), 738)
        self.assertEqual(sum(map(len, base.groups.values())), 838)
        old = {fixtures.oracle(r)["stdout"] for r in previous}
        extra = {fixtures.oracle(r)["stdout"] for r in base.groups["sixth"]}
        self.assertEqual(len(extra), 100)
        self.assertTrue(old.isdisjoint(extra))
        for role in fixtures.INDEPENDENT:
            self.assertLess(set(base.providers), set(fixtures.Catalog(role).providers))
            self.assertNotEqual(fixtures.trial_locks("learn"), fixtures.trial_locks(role))
        for key in ("source", "sha256", "command", "package"):
            wrong = copy.deepcopy(base.groups)
            wrong["novel"][0][key] = wrong["learn"][0][key]
            with self.assertRaisesRegex(ValueError, "overlap by " + key):
                fixtures.validate(wrong)

    def test_embedded_filesystem_must_match_archive_and_lock(self):
        raw = newc([("data", FILE, b"contents")])
        with tempfile.TemporaryDirectory() as tmp, patch.object(pack, "Catalog") as catalog:
            args = dict(image=Path(tmp, "boot"), archive=Path(tmp, "root"))
            args["archive"].write_bytes(raw)
            code = b"prefix" + raw
            args["image"].write_bytes(code)
            catalog.return_value.rootfs = digest(raw)
            self.assertEqual(pack.check_system(digest(code), **args)["offset"], 6)
            catalog.return_value.rootfs = "f" * 64
            with self.assertRaisesRegex(ValueError, "unexpected embedded"):
                pack.check_system(digest(code), **args)
            args["archive"].write_bytes(raw.replace(b"contents", b"mismatch"))
            with self.assertRaisesRegex(ValueError, "not in the measured"):
                pack.check_system(digest(code), **args)


if __name__ == "__main__":
    unittest.main()
