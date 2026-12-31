"""Synthetic observations for the projection grammar. No guest or compiler is run."""

from copy import deepcopy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import synthesis


EMPTY = {"bytes": None, "mark": None}
PARTIAL = {"bytes": [1, 0xFFFFFFFF, 0], "mark": None}
FULL = {"bytes": [1, 0xFFFFFFFF, 0], "mark": [False, True]}
ALTERNATE = {"bytes": [11, 13, 0xFFFFFFFD], "mark": [True, False]}
POINTS = [(0, 0), (1, 0), (0, 1), (17, 5), (29, 36)]
LABELS = [("first", POINTS), ("second", POINTS), ("third", [(2**64-1, 2**32+7)])]


def sweep(model, labels=LABELS):
    result = []
    for source, coordinates in labels:
        for x, y in coordinates:
            for start in (0, 1):
                for command in (0x541B, 0x5450, 0x5451):
                    initial = [x, y, start, 1-start]
                    final = initial.copy()
                    words = [17, 0x55CC1234, 51]
                    rc = -25
                    if command == 0x541B and model["bytes"] is not None:
                        a, b, c = model["bytes"]
                        words[1] = (x * a + y * b + c) & 0xFFFFFFFF
                        rc = 0
                    if command != 0x541B and model["mark"] is not None:
                        final[2] = int(model["mark"][command-0x5450])
                        rc = 0
                    result.append([source, command, initial, rc, words, final])
    return result


class Inference(unittest.TestCase):
    def test_incremental_repair_checks_installed_families_first(self):
        for current, next_model, stage, count in (
            (EMPTY, PARTIAL, "bytes", 0),
            (PARTIAL, FULL, "mark", 22),
            (FULL, FULL, "stable", 66),
        ):
            inputs = (sweep(FULL), sweep(current), deepcopy(current))
            saved = deepcopy(inputs)
            result = synthesis.infer(*inputs)
            self.assertEqual(result, {"learned": FULL, "next": next_model, "advanced": stage,
                                      "before": count, "total": 66})
            result["next"]["bytes"][0] += 1
            self.assertEqual(result["learned"], FULL)
            self.assertEqual(inputs, saved)

    def test_alternative_consistent_observations_produce_a_different_model(self):
        for model in (ALTERNATE, {"bytes": [0, 0, 0x55CC1234], "mark": [True, True]}):
            rows = sweep(model)
            guest = sweep(EMPTY)
            result = synthesis.infer(rows[::-1], guest[::-1], EMPTY)
            self.assertEqual(result["learned"], model)
            self.assertEqual(result["next"], {"bytes": model["bytes"], "mark": None})
            self.assertNotEqual(synthesis.render(model), synthesis.render(FULL))

    def test_relabelling_cannot_change_the_projection(self):
        labels = [(str(i) + '"; }', points) for i, (_, points) in enumerate(LABELS)]
        result = synthesis.infer(sweep(FULL, labels), sweep(EMPTY, labels), EMPTY)
        self.assertEqual(result["learned"], FULL)
        self.assertNotIn(labels[0][0], synthesis.render(result["next"]))

    def test_requires_paired_observations_and_a_complete_sweep(self):
        linux, guest = sweep(FULL), sweep(EMPTY)
        for left, right in ((linux, guest[:-1]), (linux[:-1], guest[:-1]), (linux, guest[::-1]),
                            (linux + linux, guest + guest), (None, guest), (linux, tuple(guest))):
            self.assertRaises(ValueError, synthesis.infer, left, right, EMPTY)
        for mutate in ("duplicate", "unbalanced", "same_initial", "unknown", "empty_label"):
            left, right = deepcopy(linux), deepcopy(guest)
            for rows in (left, right):
                if mutate == "duplicate":
                    rows[0] = rows[1]
                if mutate == "unbalanced":
                    rows[0][0] = "fourth"
                if mutate == "same_initial":
                    rows[0][2][3] = rows[0][5][3] = 0
                if mutate == "unknown":
                    rows[0][1] = 0x9999
                if mutate == "empty_label":
                    rows[0][0] = ""
            self.assertRaises(ValueError, synthesis.infer, left, right, EMPTY)

    def test_all_three_calibration_points_are_required(self):
        for missing in POINTS[:3]:
            labels = [(label, [(8, 9) if xy == missing else xy for xy in points])
                      for label, points in LABELS]
            self.assertRaises(ValueError, synthesis.infer, sweep(FULL, labels),
                              sweep(EMPTY, labels), EMPTY)

    def test_inconsistency_at_basis_or_at_an_unseen_coordinate_is_rejected(self):
        for i in (0, 3, 18, 60):
            linux = sweep(FULL)
            linux[i][4][1] ^= 1
            self.assertRaises(ValueError, synthesis.infer, linux, sweep(EMPTY), EMPTY)
        for i in (1, 2, 4, 5):
            linux = sweep(FULL)
            linux[i][5][2] ^= 1
            self.assertRaises(ValueError, synthesis.infer, linux, sweep(EMPTY), EMPTY)

    def test_untouched_output_guards_description_alias_and_marks(self):
        for i, column, slot in ((0, 4, 0), (0, 4, 2), (1, 4, 1), (2, 4, 1),
                                (1, 5, 0), (2, 5, 1), (0, 5, 2), (1, 5, 3)):
            for role in (0, 1):
                pair = (sweep(FULL), sweep(EMPTY))
                pair[role][i][column][slot] ^= 1
                self.assertRaises(ValueError, synthesis.infer, *pair, EMPTY)
        for i, column, slot in ((0, 4, 1), (1, 5, 2)):
            guest = sweep(EMPTY)
            guest[i][column][slot] ^= 1
            self.assertRaises(ValueError, synthesis.infer, sweep(FULL), guest, EMPTY)

    def test_returns_and_prior_must_explain_every_row(self):
        for linux, guest, prior in (
            (EMPTY, EMPTY, EMPTY), (FULL, PARTIAL, EMPTY), (FULL, EMPTY, PARTIAL),
            (FULL, PARTIAL, FULL), (FULL, FULL, PARTIAL), (FULL, FULL, ALTERNATE),
            (FULL, ALTERNATE, FULL), (ALTERNATE, ALTERNATE, FULL),
        ):
            self.assertRaises(ValueError, synthesis.infer, sweep(linux), sweep(guest), prior)
        guest = sweep(EMPTY)
        guest[0][3] = -9
        self.assertRaises(ValueError, synthesis.infer, sweep(FULL), guest, EMPTY)
        marks_first = {"bytes": None, "mark": [False, True]}
        self.assertRaises(ValueError, synthesis.infer, sweep(FULL), sweep(marks_first), marks_first)

    def test_numeric_equality_does_not_relax_type_checks(self):
        for column, slot, value in (
            (2, 0, False), (2, 1, 0.0), (2, 3, True), (5, 2, False), (4, 1, False),
            (4, 1, 2**32), (4, 1, -1), (2, 0, 2**64), (2, 1, -1), (5, 2, 2),
            (0, None, None), (1, None, float(0x541B)), (3, None, False),
            (5, None, [0, 0]), (4, None, (17, 0, 51)), (2, None, {}),
        ):
            for role in (0, 1):
                pair = (sweep(FULL), sweep(FULL))
                if slot is None:
                    pair[role][0][column] = value
                else:
                    pair[role][0][column][slot] = value
                self.assertRaises(ValueError, synthesis.infer, *pair, FULL)


class Source(unittest.TestCase):
    def test_round_trip_and_dispatch_shape(self):
        for model in (EMPTY, PARTIAL, FULL, ALTERNATE, {"bytes": None, "mark": [True, False]}):
            source = synthesis.render(model)
            self.assertEqual(synthesis.parse(source), model)
            self.assertEqual(source, synthesis.render(dict(reversed(list(model.items())))))
            self.assertTrue(source.isascii() and source.endswith("}\n") and len(source) <= 3000)
            self.assertEqual("0x541b =>" in source, model["bytes"] is not None)
            for i, command in enumerate(("0x5450", "0x5451")):
                if model["mark"]:
                    bit = str(model["mark"][i]).lower()
                    self.assertIn(f"{command} => Some(Effect::Mark({bit})),", source)
                else:
                    self.assertNotIn(command, source)
        source = synthesis.render(ALTERNATE)
        self.assertIn("(size as u32).wrapping_mul(11)", source)
        self.assertIn("(position as u32).wrapping_mul(13)", source)
        self.assertIn("x.wrapping_add(y).wrapping_add(4294967293)", source)

    def test_model_schema_and_integer_ranges(self):
        for model in (None, [], {}, {"bytes": None}, dict(FULL, extra=True),
                      dict(FULL, bytes=[1, 2, 3, 4]), dict(FULL, bytes=(1, 2, 3)),
                      dict(FULL, bytes=[1, False, 3]), dict(FULL, bytes=[1, -1, 0]),
                      dict(FULL, bytes=[2**32, 0, 0]), dict(FULL, mark=[0, 1]),
                      dict(FULL, mark=[True]), dict(FULL, mark="code"), dict(FULL, mark=[None, 1])):
            self.assertRaises(ValueError, synthesis.render, model)
            self.assertRaises(ValueError, synthesis.infer, sweep(FULL), sweep(FULL), model)

    def test_parser_requires_exact_complete_source(self):
        src = synthesis.render(FULL)
        for invalid in (None, 0, b"", "", src[:-1], src + "\n", src.replace("\n", "\r\n"),
                        src + "fn extra() {}\n", src + " " * 3001, src.replace("Effect", "Éffect"),
                        src.replace("wrapping_add", "wrapping_sub"),
                        src.replace("0x5451", "0x5450"),
                        src.replace('{"bytes"', '{"bytes":null,"bytes"'),
                        src.replace("false", "0", 1),
                        src.replace("4294967295", "4294967296", 1),
                        src.replace('{"bytes"', '{"more":null,"bytes"'),
                        src.replace("[1,", "[1.0,"), src.replace("[1,", "[[[")):
            self.assertRaises(ValueError, synthesis.parse, invalid)


if __name__ == "__main__":
    unittest.main()
