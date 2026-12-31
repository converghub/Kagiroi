"""The verdict over saved comparisons. No guest or broker is started."""

from copy import deepcopy
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import bundle
import check_platform
import live_witness as live


def report(name, *, unordered=False):
    high = name == "high"
    cases = live.HIGH_CASES if high else live.CASES
    modes = ["unmodified", "empty"] + ([] if high else ["every-rule"])
    rows, different = [{"start": "x"}], []
    for mode in modes:
        for case, value, count in cases:
            values = [1] * count
            if mode != "every-rule" and (case, value) in live.REFUSED:
                values = [0] * count
                for at, word in live.REFUSED[case, value].items():
                    values[at] = word
                different.append([mode, case, value])
            if (case, value) in live.ORDERED:
                values = list(live.ORDERED[case, value])
                if unordered:
                    different.append([mode, case, value])
            rows.append([mode, case, value, {"exit": 0, "values": values}])
    totals = {mode: {"passed": len(cases) - sum(row[0] == mode for row in different),
                     "total": len(cases)} for mode in modes}
    return {"schema": "kagiroi.abi_platform.v5", "high_numbers": high,
            "failed_reference": [list(case) for case in live.ORDERED] if unordered else [],
            "different": different, "modes": totals, "linux": [{}] * len(cases),
            "count": len(rows) - 1, "observations": rows}


class Verdict(unittest.TestCase):
    def test_both_profiles_count_every_condition(self):
        standard = live.judge("standard", report("standard"))
        self.assertEqual(standard["conditions"], 95)
        self.assertEqual(standard["modes"]["every-rule"], {"linux": 95, "ordered": 0, "refused": 0})
        self.assertEqual(standard["modes"]["unmodified"], {"linux": 81, "ordered": 0, "refused": 14})
        high = live.judge("high", report("high"))
        self.assertEqual(high["conditions"], 49)
        self.assertEqual(high["modes"]["empty"], {"linux": 49, "ordered": 0, "refused": 0})

    def test_an_unordered_linux_run_needs_the_fixed_answer_and_is_not_a_match(self):
        result = live.judge("standard", report("standard", unordered=True))
        self.assertEqual(result["modes"]["every-rule"], {"linux": 94, "ordered": 1, "refused": 0})
        self.assertEqual(result["modes"]["empty"], {"linux": 80, "ordered": 1, "refused": 14})
        for mode in ("unmodified", "every-rule"):
            changed = report("standard", unordered=True)
            row = next(r[3] for r in changed["observations"][1:] if r[:3] == [mode, "fdmore", 4])
            row["values"][5] -= 1
            with self.assertRaisesRegex(ValueError, "not ordered"):
                live.judge("standard", changed)
        # A guest that differs while Linux gave the answer is still a failure.
        changed = report("standard", unordered=True)
        changed["failed_reference"] = []
        with self.assertRaisesRegex(ValueError, "differs from Linux"):
            live.judge("standard", changed)

    def test_an_additional_difference_or_an_unlisted_pass_is_rejected(self):
        for name, row in (("high", ["empty", "higher", 1]), ("standard", ["every-rule", "deadline", 0]),
                          ("standard", ["unmodified", "replace", 2])):
            changed = report(name)
            changed["different"].append(row)
            with self.assertRaisesRegex(ValueError, "differs from Linux"):
                live.judge(name, changed)
        passed = report("standard")
        passed["different"].pop()
        with self.assertRaisesRegex(ValueError, "differs from Linux"):
            live.judge("standard", passed)

    def test_reopen_requires_each_exact_refusal_and_the_positive_linux_result(self):
        for value in range(8):
            key = ["empty", "reopen_wait", value]
            for position in range(8):
                changed = report("standard")
                row = next(r[3] for r in changed["observations"][1:] if r[:3] == key)
                row["values"][position] ^= 1
                with self.assertRaisesRegex(ValueError, "not cleanly refused"):
                    live.judge("standard", changed)
            changed = report("standard")
            changed["different"].append(["every-rule", "reopen_wait", value])
            with self.assertRaisesRegex(ValueError, "differs from Linux"):
                live.judge("standard", changed)

    def test_a_refusal_must_be_enosys_and_nothing_else(self):
        for change in ({"values": None}, {"exit": 1}, {"at": -22}, {"extra": 3}, {"error": "TimeoutExpired"}):
            changed = report("standard")
            row = next(r[3] for r in changed["observations"][1:] if r[:3] == ["empty", "restart", 0])
            if "at" in change:
                row["values"][30] = change["at"]
            elif "extra" in change:
                row["values"][4] = change["extra"]
            elif "error" in change:
                row.clear()
                row.update(change, values=[0] * 36)
            else:
                row.update(change)
            with self.subTest(change=change), self.assertRaises((ValueError, TypeError)):
                live.judge("standard", changed)

    def test_missing_modes_conditions_and_failed_references_are_incomplete(self):
        for edit in (lambda r: r["modes"].pop("every-rule"), lambda r: r["observations"].pop(),
                     lambda r: r["linux"].pop(), lambda r: r["failed_reference"].append(["higher", 3]),
                     lambda r: r.update(high_numbers=True), lambda r: r.update(schema="other")):
            changed = deepcopy(report("standard"))
            edit(changed)
            with self.assertRaises(ValueError):
                live.judge("standard", changed)

    def test_the_fixed_program_enables_every_instruction_family(self):
        plan = {**check_platform.policy.initial(), "recipe": check_platform.EVERY_RULE}
        code = check_platform.policy.decode(plan)
        self.assertEqual(code[0], 0xf7)
        self.assertTrue(all(code[1:]))

    def test_the_development_cycle_expects_the_same_number_of_conditions(self):
        reader = (bundle.ROOT / "xtask/src/cmd/autogenesis/dev_loop/linux_abi.rs").read_text(encoding="utf-8")
        for expected in (f'("standard", {len(live.CASES)}, ', f'("high", {len(live.HIGH_CASES)}, ',
                         f"REFUSED_WITHOUT_RULES: u64 = {len(live.REFUSED)};"):
            self.assertIn(expected, reader)

    def test_a_checkout_without_the_package_tool_builds_it_once_first(self):
        for there in (False, True):
            with tempfile.TemporaryDirectory() as name:
                root, steps = Path(name), []
                if there:
                    (root / "kagiroi-pkg").touch()
                driver = {"TOOL": Path("kagiroi-pkg"), "build_tool": lambda: steps.append("build"),
                          "tool": lambda *words: steps.append(words[0])}
                with patch.object(bundle, "ROOT", root), \
                        patch.object(bundle.runpy, "run_path", return_value=driver):
                    bundle.disk(root, root, None)
                self.assertEqual(steps, ([] if there else ["build"]) + ["pack", "store", "disk"])


if __name__ == "__main__":
    unittest.main()
