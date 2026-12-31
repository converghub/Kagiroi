"""Exercise queue continuity with controlled replies."""
from copy import deepcopy
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))
import lab_session as lab
from lab_checks import verify


def plan():
    return dict(files={"shape.py": "def twice(n):\n    return n\n\ndef tag(s):\n    return s\n"},
                queue=[dict(id="double", edits=[dict(file="shape.py", function="twice", request="double")],
                            cases=[dict(file="shape.py", function="twice", args=[4], expected=8)]),
                       dict(id="title", edits=[dict(file="shape.py", function="tag", request="title")],
                            cases=[dict(file="shape.py", function="tag", args=["hi"], expected="HI")])])


class Session(unittest.TestCase):
    def scenario(self, replies, spec=None):
        self.events, self.saves, self.requests = [], [], []
        answers = iter(replies)

        def ask(model, system, prompt, limit, prefix):
            self.requests.append((model, prompt))
            return next(answers)

        def emit(kind, **data):
            self.events.append((kind, data))

        return lab.drive(spec or plan(), ask, lambda j, a, f, t: verify(f, t), emit,
                         lambda i, f: self.saves.append((i, f.copy())))

    def test_two_jobs_retry_keeps_counterexample_and_all_cases(self):
        before = plan()
        result = self.scenario(["def twice(n):\n    return n + 1", "    return n * 2\n" + chr(96) * 3,
                                "def tag(s):\n    return s.upper()"], before)
        self.assertEqual(before, plan())
        self.assertTrue(result["passed"])
        self.assertEqual(result["completed"], 2)
        self.assertEqual([r[0] for r in self.requests], ["smol", "qwen", "smol"])
        self.assertIn("twice(4) expected 8, got 5", self.requests[1][1])
        self.assertIn("n + 1", self.requests[1][1])
        rows = [d for k, d in self.events if k == "check"]
        self.assertEqual([len(r["results"]) for r in rows], [1, 1, 1, 2, 2])
        self.assertEqual(len({r["suite"] for r in rows[:3]}), 1)
        self.assertEqual(len(self.saves), 2)
        self.assertIn("return n * 2", self.saves[-1][1]["shape.py"])

    def test_failed_second_job_does_not_replace_success(self):
        result = self.scenario(["def twice(n):\n    return n*2"] + ["???"] * lab.MAX_ATTEMPTS)
        self.assertFalse(result["passed"])
        self.assertEqual(result["completed"], 1)
        self.assertEqual(self.saves, [(0, result["files"])])

    def test_no_generation_when_already_satisfied(self):
        spec = plan()
        spec["queue"][0]["cases"][0]["expected"] = 4
        spec["queue"][1]["cases"][0]["expected"] = "hi"
        self.assertTrue(self.scenario([], spec)["passed"])
        self.assertFalse(self.requests)

    def test_edits_across_files_commit_together(self):
        spec = plan()
        spec["files"]["labels.py"] = "def tag(s):\n    return s\n"
        a, b = spec["queue"]
        b["edits"][0]["file"] = b["cases"][0]["file"] = "labels.py"
        a["edits"] += b["edits"]
        a["cases"] += b["cases"]
        spec["queue"] = [a]
        result = self.scenario(["def twice(n):\n    return 2*n", "def tag(s):\n    return s.upper()"], spec)
        self.assertTrue(result["passed"])
        self.assertEqual(self.saves, [(0, result["files"])])

    def test_only_requested_function(self):
        source = plan()["files"]["shape.py"]
        for answer in ("def twice(x):\n    return 8", "def tag(s):\n    return s",
                       "@foo\ndef twice(n):\n    return 8", source, source + "\nraise Exception()",
                       "def twice(n):\n    return 8\nprint(twice(other()))",
                       "def twice(n):\n    return 8\nimport time"):
            with self.assertRaises(ValueError):
                lab.proposal(source, "twice", answer)
        self.assertEqual(lab.proposal(source, "twice", "def twice(n):\n    return n\nprint(twice(2))"),
                         source)

    def test_result_requires_order_identity_type_and_all_rows(self):
        cases = plan()["queue"][0]["cases"]
        correct = verify({"shape.py": "def twice(n):\n    return n*2"}, cases)
        for bad in (dict(index=False), dict(ok=1), dict(actual=8.0), dict(error="mismatch")):
            tamper = deepcopy(correct)
            tamper["results"][0].update(bad)
            with self.assertRaises(ValueError):
                lab.result_ok(tamper, cases)
        with self.assertRaises(ValueError):
            lab.result_ok(dict(passed=True, results=[]), cases)

    def test_invalid_and_duplicate_jobs(self):
        for action in (lambda p: p["queue"].append(p["queue"][0]),
                       lambda p: p["queue"][0]["cases"].clear(),
                       lambda p: p["files"].update({"../test.py": "x"}),
                       lambda p: p["queue"][0]["edits"][0].update({"function": "tag"})):
            spec = plan()
            action(spec)
            with self.assertRaises(ValueError):
                lab.validate(spec)
        with self.assertRaises(ValueError):
            lab.strict_loads('{"id":1,"id":2}')

    def test_numeric_semantics_and_large_results(self):
        cases = [dict(file="x.py", function="value", args=[], expected=0.0)]
        for expr in ("-0.0", "sum([1e16, 1.0, -1e16])"):
            record = verify({"x.py": "def value():\n    return " + expr}, cases)
            self.assertTrue(lab.result_ok(record, cases))
        record = verify({"x.py": "def value():\n    return [1234567890123456789012345] * 256"},
                        cases * 64)
        self.assertFalse(record["passed"])
        self.assertTrue(all(r["error"] == "result_limit" for r in record["results"]))

    @staticmethod
    def multi():
        spec = plan()
        a, b = spec["queue"]
        a["edits"] += b["edits"]
        a["cases"] += b["cases"]
        spec["queue"] = [a]
        return spec

    def test_fallback_combines_only_whole_functions_and_rechecks_every_case(self):
        spec = self.multi()
        # Each revision fails. A valid combination exists across v2 and v3.
        fence = "\n" + chr(96) * 3
        replies = ["def twice(n):\n    return 0", "def tag(s):\n    return s.lower()",
                   "    return n * 2" + fence, "    return s" + fence,
                   "    return n + 1" + fence, "    return s.upper()" + fence,
                   "?!", "?!"]
        result = self.scenario(replies, spec)
        self.assertTrue(result["passed"])
        self.assertIn("n * 2", result["files"]["shape.py"])
        self.assertIn("s.upper()", result["files"]["shape.py"])
        self.assertEqual(len(self.requests), 8)
        checks = [e for k, e in self.events if k == "check"]
        merges = [e for k, e in self.events if k == "combine"]
        self.assertEqual(merges[-1]["versions"], [2, 3])
        self.assertEqual(checks[-1]["attempt"], merges[-1]["attempt"])
        self.assertTrue(all(len(c["results"]) == 2 for c in checks))
        self.assertEqual(len({c["suite"] for c in checks}), 1)
        self.assertEqual(self.saves, [(0, result["files"])])

    def test_no_promotion_if_combined_candidates_fail(self):
        spec = self.multi()
        spec["queue"][0]["cases"].append(
            dict(file="shape.py", function="twice", args=[3], expected=6))
        replies = ["def twice(n):\n    return 8", "def tag(s):\n    return s"]
        for i in range(3):
            replies.extend(["    return n + " + str(i) + "\n" + chr(96) * 3,
                            "    return s.upper()\n" + chr(96) * 3])
        result = self.scenario(replies, spec)
        self.assertFalse(result["passed"])
        self.assertEqual(result["files"], spec["files"])
        self.assertEqual(self.saves, [])
        attempts = [e for k, e in self.events if k == "combine"]
        self.assertTrue(0 < len(attempts) <= lab.MAX_COMBINATIONS)

    def test_combination_budget_and_duplicate_source_guard(self):
        spec = dict(files={}, queue=[dict(id="t", edits=[], cases=[])])
        job = spec["queue"][0]
        replies = []
        for n in "abcd":
            file = n + ".py"
            spec["files"][file] = "def f(n):\n    return n\n"
            job["edits"].append(dict(file=file, function="f", request="seven"))
            job["cases"].append(dict(file=file, function="f", args=[-1], expected=7))
            replies.append("def f(n):\n    return 0")
        for i in (1, 2, 3):
            replies.extend(["    return " + str(i) + "\n" + chr(96) * 3] * 4)
        self.assertFalse(self.scenario(replies, spec)["passed"])
        combined = [e for k, e in self.events if k == "combine"]
        sources = [e["source"] for k, e in self.events if k == "check"]
        self.assertEqual(len(combined), lab.MAX_COMBINATIONS)
        self.assertEqual(len(set(sources)), len(sources))


    def test_no_cases_ran_on_an_unsupported_module(self):
        cases = plan()["queue"][0]["cases"]
        blocked = verify({"shape.py": "def twice(n):\n    raise ValueError()"}, cases)
        self.assertFalse(lab.result_ok(blocked, cases))
        self.assertEqual(blocked["refusal"], "unsupported")
        blocked["results"][0]["actual"] = 8
        with self.assertRaises(ValueError):
            lab.result_ok(blocked, cases)

    def test_example_needs_repairs(self):
        spec = lab.strict_loads((HERE / "lab_example.json").read_bytes())
        lab.validate(spec)
        self.assertGreater(len(spec["queue"]), 1)
        for job in spec["queue"]:
            self.assertFalse(verify(spec["files"], job["cases"])["passed"])


if __name__ == "__main__":
    unittest.main()
