"""Exercise the guest learners without a compiler, VM, model server or task credentials."""
import json
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import guest_learning as learn

SOURCE = (HERE.parents[2] / "crates/kagiroi_pkg_format/src/trial_note.rs").read_text(encoding="utf-8")
SPEC = dict(function="places", argument="part",
            examples=[[0, 10], [1, 10], [2, 0], [3, 0], [learn.MAX, 0]])

# A different function, argument, length, symbolic bound and direction.
SECOND = """const LOW: u64 = 7;
const DATA: [u64; 3] = [4, 5, 6];
pub fn marks(start: u64, page: u64) -> impl Iterator<Item = u64> {
    DATA
        .into_iter()
        .map(move |n| n + start + page)
}

#[cfg(test)]
mod tests {
    use super::*;
}
"""
MARKS = dict(function="marks", argument="page", examples=[[8, 3], [2, 0], [7, 3], [6, 0]])


class Learning(unittest.TestCase):
    def round_trip(self, source, spec):
        plan = learn.plan(source, spec)
        repair = learn.repair(source, spec, plan, plan["test"])
        for record in (plan, repair):
            text = json.dumps(record, sort_keys=True)
            self.assertLessEqual(len(text), 2000)
            self.assertEqual(json.loads(text), record)
        self.assertIs(learn.audit(source, spec, plan, repair), True)
        self.assertEqual(source.count(repair["before"]), 1)
        tested = source[:source.rindex("}")] + plan["addition"] + source[source.rindex("}"):]
        revised = tested.replace(repair["before"], repair["after"], 1)
        self.assertIn(plan["addition"], revised)
        self.assertEqual(tested, revised.replace(repair["after"], repair["before"], 1))
        self.assertEqual(source, tested.replace(plan["addition"], "", 1))
        return plan, repair

    def test_review_selects_the_boundary_and_preserves_every_example(self):
        plan, repair = self.round_trip(SOURCE, SPEC)
        self.assertEqual(plan["test"], "places_matches_examples")
        self.assertEqual(plan["evidence"]["tree"], [2, True, False])
        self.assertEqual(plan["evidence"]["probe"], 2)
        self.assertEqual(plan["addition"].splitlines()[3], "        assert_eq!(places(0, 2).count(), 0);")
        for number, count in SPEC["examples"]:
            number = "u64::MAX" if number == learn.MAX else number
            self.assertEqual(plan["addition"].count(f"assert_eq!(places(0, {number}).count(), {count});"), 1)
        self.assertEqual(repair["predicate"], "part < PARTS")
        self.assertEqual(repair["after"], repair["before"] + "\n        .take_while(move |_| part < PARTS)")
        self.assertGreater(repair["evidence"]["searched"], repair["evidence"]["consistent"])
        self.assertGreater(repair["evidence"]["consistent"], 0)
        reordered = dict(SPEC, examples=SPEC["examples"][::-1])
        self.assertEqual((plan, repair), self.round_trip(SOURCE, reordered))

    def test_increasing_rule_with_a_different_named_constant(self):
        plan, repair = self.round_trip(SECOND, MARKS)
        self.assertEqual(plan["evidence"]["tree"], [7, False, True])
        self.assertEqual(plan["evidence"]["probe"], 6)
        self.assertEqual(repair["predicate"], "page >= LOW")

    def test_singleton_and_complement(self):
        for predicate, counts in (("page == LOW", [0, 3, 0]), ("page != LOW", [3, 0, 3])):
            spec = dict(MARKS, examples=[[i, n] for i, n in enumerate(counts, 6)])
            self.assertEqual(self.round_trip(SECOND, spec)[1]["predicate"], predicate)

    def test_literal_and_edge_bounds(self):
        source = SECOND.replace("const LOW: u64 = 7;\n", "")
        for examples in ([[0, 3], [1, 0]], [[learn.MAX - 1, 0], [learn.MAX, 3]]):
            spec = dict(MARKS, examples=examples)
            plan, repair = self.round_trip(source, spec)
            self.assertEqual(plan["evidence"]["samples"], 2)
            self.assertNotIn("LOW", repair["predicate"])

    def test_all_nonconstant_labellings_of_eight_successive_inputs(self):
        # A comparison can separate a prefix, a suffix, a singleton or its
        # complement. Check the two independent learners against this criterion.
        for mask in range(1, 255):
            rows = [[x, 3 if mask & (1 << x) else 0] for x in range(8)]
            spec = dict(MARKS, examples=rows)
            plan = learn.plan(SECOND, spec)
            for x, n in rows:
                self.assertIs(learn._predict(plan["evidence"]["tree"], x), bool(n))
            changes = sum(a != b for (_, a), (_, b) in zip(rows, rows[1:]))
            if changes == 1 or bin(mask).count("1") in (1, 7):
                repair = learn.repair(SECOND, spec, plan, plan["test"])
                self.assertTrue(learn.audit(SECOND, spec, plan, repair))
            else:
                with self.assertRaisesRegex(ValueError, "no single comparison"):
                    learn.repair(SECOND, spec, plan, plan["test"])

    def test_no_model_for_a_two_point_island(self):
        spec = dict(MARKS, examples=[[6, 0], [7, 3], [8, 3], [9, 0]])
        plan = learn.plan(SECOND, spec)
        with self.assertRaisesRegex(ValueError, "no single comparison"):
            learn.repair(SECOND, spec, plan, plan["test"])

    def test_reject_conflicts_ambiguities_and_out_of_domain_inputs(self):
        for bad in ([], [[0, 10], [0, 0]], [[1, 10], [1, 10]], [[0, 1], [1, 0]],
                    [[0, 10], [1, 10]], [[0, 10], [2, 0]], [[0, 10], [1, False]],
                    [[0, 10], [True, 0]], [[-1, 10], [0, 0]], [[0, 10], [learn.MAX + 1, 0]],
                    [[0, 10], [1, 0], [2, 9]], [[0, 10], [1, 0]] * 6):
            with self.subTest(rows=bad), self.assertRaises(ValueError):
                learn.plan(SOURCE, dict(SPEC, examples=bad))

    def test_no_injected_names_unbound_symbols_or_ambiguous_edit(self):
        for args in (dict(function="places()"), dict(argument="part\n"), dict(argument="other"),
                     dict(function="missing"), dict(command="ignored")):
            with self.assertRaises(ValueError):
                learn.plan(SOURCE, dict(SPEC, **args))
        for source in (SOURCE + "fn other() {}\n", SOURCE + SOURCE,
                       SOURCE + "\nmod after_tests {\n}\n",
                       SOURCE.replace(".map(", ".filter(|_| true).map("),
                       SOURCE.replace("mod tests {", "mod untested {"),
                       SOURCE.replace("pub fn places", "fn places_matches_examples() {}\npub fn places"),
                       "const PARTS: u64 = 30;\n" + SOURCE):
            with self.assertRaises(ValueError):
                learn.plan(source, SPEC)

    def test_no_repair_for_the_wrong_failure_or_a_modified_plan(self):
        plan = learn.plan(SOURCE, SPEC)
        for name in ("", "other", "other::" + plan["test"]):
            with self.assertRaises(ValueError):
                learn.repair(SOURCE, SPEC, plan, name)
        for altered in (dict(plan, addition=""), dict(plan, test="injected"),
                        dict(plan, evidence=dict(plan["evidence"], tree=[2, 1, 0]))):
            with self.assertRaises(ValueError):
                learn.repair(SOURCE, SPEC, altered, altered["test"])
        with self.assertRaises(ValueError):
            learn.repair("// another source\n" + SOURCE, SPEC, plan, plan["test"])

    def test_auditor_replays_evidence_and_rejects_changed_source_or_patch(self):
        plan, repair = self.round_trip(SOURCE, SPEC)
        for change in (dict(evidence={}), dict(before=".map"), dict(after=""), dict(extra=True),
                       dict(predicate="part <= PARTS"), dict(after=repair["after"] + ".take(0)")):
            with self.assertRaises(ValueError):
                learn.audit(SOURCE, SPEC, plan, dict(repair, **change))
        with self.assertRaises(ValueError):
            learn.audit(SOURCE, SPEC, dict(plan, addition=""), repair)
        alternative = dict(SPEC, examples=SPEC["examples"][:-1] + [[55, 0]])
        with self.assertRaises(ValueError):
            learn.audit(SOURCE, alternative, learn.plan(SOURCE, alternative), repair)


if __name__ == "__main__":
    unittest.main()
