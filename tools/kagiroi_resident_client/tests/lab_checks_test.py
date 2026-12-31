"""Host regressions for the pure function checks that run inside the guest."""
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lab_checks import verify


PAGES = '''"""Page arithmetic."""
def pages(items: int, width: int) -> int:
    """Round a partial page up."""
    if items <= 0 or width <= 0:
        return 0
    return (items + width - 1) // width
'''
CURRENT = '''from paging import pages

def current(items, width, page):
    return min(max(page, 1), pages(items, width))
'''


def check(args, expected, name="f", path="calc.py"):
    return dict(file=path, function=name, args=args, expected=expected)


class Checks(unittest.TestCase):
    def run_cases(self, files, cases):
        record = verify(files, cases)
        self.assertEqual(json.loads(json.dumps(record, allow_nan=False)), record)
        self.assertEqual([r["index"] for r in record["results"]], list(range(len(cases))))
        self.assertEqual(record["passed"], all(r["ok"] for r in record["results"]))
        return record

    def test_two_modules_repaired_against_the_same_pinned_cases(self):
        files = {"view.py": CURRENT, "paging.py": PAGES}
        cases = []
        for n in (-1, 0, 1, 5, 6, 11):
            total = len(range(0, n, 5))
            cases.append(check([n, 5], total, "pages", "paging.py"))
            for page in (-1, 2, 17):
                cases.append(check([n, 5, page], min(max(page, 1), total), "current", "view.py"))
        original = json.dumps(cases)
        buggy = dict(files)
        buggy["paging.py"] = PAGES.replace("items + width - 1", "items")
        failures = self.run_cases(buggy, cases)
        self.assertFalse(failures["passed"])
        self.assertEqual(failures["results"][8], dict(index=8, ok=False, actual=0, error="mismatch"))
        self.assertEqual(failures["results"][9]["error"], "mismatch")
        self.assertTrue(self.run_cases(files, cases)["passed"])
        self.assertEqual(json.dumps(cases), original)

    def test_strings_and_time(self):
        files = {"calc.py": '''
def f(name: str) -> str:
    return " ".join(name.strip().replace("_", " ").split()).lower().upper()
def clock(seconds):
    return f"{seconds // 60:02d}:{seconds % 60:02d}"
def pad(i):
    return str(i).zfill(3)
'''}
        cases = [check([n], " ".join(n.strip().replace("_", " ").split()).lower().upper())
                 for n in ("", "  名前__検索 ", "  Straße　x   ")]
        for n in (0, 1, 59, 60, 101, 6211):
            cases.extend([check([n], "%02d:%02d" % divmod(n, 60), "clock"),
                          check([n], str(n).zfill(3), "pad")])
        self.assertTrue(self.run_cases(files, cases)["passed"])

    def test_loop_list_and_slice(self):
        source = '''def f(xs: list[int]):
    result = 0
    for i in range(len(xs)):
        if 0 <= i < 3 and not xs[i] in [2, 4]:
            result += abs(xs[i])
    ys = sorted(xs)
    return [result, ys[:2], xs[::-1], sum(ys), round(sum(xs) / len(xs), 2) if xs else 0]
'''
        cases = []
        for xs in ([], [0], [-2, 2, 4, 8], [3, 14, 8]):
            total = sum(abs(x) for x in xs[:3] if x not in (2, 4))
            cases.append(check([xs], [total, sorted(xs)[:2], xs[::-1], sum(xs),
                                      round(sum(xs) / len(xs), 2) if xs else 0]))
        self.assertTrue(self.run_cases({"calc.py": source}, cases)["passed"])

    def test_distinct_json_types_even_inside_lists(self):
        cases = [check([1], True), check([[0]], [False]), check([1.0], 1), check([None], None)]
        results = self.run_cases({"calc.py": "def f(x): return x"}, cases)["results"]
        self.assertEqual([r["ok"] for r in results], [False, False, False, True])
        self.assertIs(type(results[0]["actual"]), int)
        self.assertIs(type(results[2]["actual"]), float)

    def test_each_failure_has_a_result_and_does_not_cancel_the_next_case(self):
        cases = [check([0], 1), check([2], 2), check([], 3), check([1], 4, "missing"),
                 check([2], 2, path="unknown.py"), {}, check([1], 4)]
        results = self.run_cases({"calc.py": "def f(x): return 4 // x"}, cases)["results"]
        self.assertEqual([r["error"] for r in results],
                         ["calculation", None, "wrong_arity", "unknown_function", "unknown_function",
                          "bad_case", None])

    def test_refuse_unsupported_code_even_in_unreached_branches(self):
        cases = [check([1], 1), check([2], 2)]
        source = "def f(x): return x\n"
        for extra in ("import os", "from other import f", "def test_f(): return 0",
                      "assert True", "def f(y): return y", "class X: pass",
                      "def g(): return open('example')", "def g(): return (1).real",
                      "def g(): return 1 if True else unknown()", "def g(): return [x for x in []]",
                      "def g(a=[]): return a", "def g(x: action()): return x", "@mark\ndef g(): return 1",
                      "def g(): return f'{0:100000000d}'", "def g(): return f'{0:{1}}'",
                      "def g(): return (", "def g(): return 2 ** 100"):
            with self.subTest(extra=extra):
                result = self.run_cases({"calc.py": source + extra}, cases)
                self.assertTrue(all(not r["ok"] and r["error"] for r in result["results"]))

    def test_reject_unknown_imports_cycles_and_non_python_files(self):
        path = "calc.py"
        source = "def f(x): return x"
        for files in ({}, {"../calc.py": source}, {"test_calc.py": source}, {"calc.txt": source},
                      {path: "from x import ff\n" + source, "x.py": source},
                      {path: "from x import z\n" + source, "x.py": "from calc import f\ndef z(): return 1"},
                      {path: source, **{"m%d.py" % i: source for i in range(8)}},
                      {path: source + "\n#" + "x" * 8192}):
            with self.subTest(paths=list(files)):
                self.assertFalse(self.run_cases(files, [check([1], 1)])["passed"])

    def test_resource_limits_and_invalid_values(self):
        for body, reason in (("return f()", "call_limit"),
                             ("return list(range(300))", "value_limit"),
                             ("return 'x' * 1000000", "value_limit"),
                             ("return [0] * 1000000", "value_limit"),
                             ("return 'x'.zfill(1000000)", "value_limit"),
                             ("return ('x' * 500).replace('', 'y' * 500)", "value_limit"),
                             ("return ('x' * 500).join('y' * 500)", "value_limit"),
                             ("return 1e300 * 1e300", "value_limit"),
                             ("return '%100000000s' % 'a'", "unsupported"),
                             ("for i in range(200):\n        for j in range(200):\n            x = j",
                              "step_limit")):
            with self.subTest(body=body):
                files = {"calc.py": "def f():\n    " + body}
                result = self.run_cases(files, [check([], None)])
                self.assertEqual(result["results"][0]["error"], reason)
        files = {"calc.py": "def f(x): return x"}
        for arg in (float("nan"), float("inf"), 2 ** 256, [0] * 257, {}, ("x",)):
            self.assertFalse(self.run_cases(files, [check([arg], arg)])["passed"])

    def test_reject_invalid_batches(self):
        files = {"calc.py": "def f(): return 1"}
        for cases in (None, [], [check([], 1)] * 65):
            self.assertEqual(verify(files, cases), {"passed": False, "results": []})
        self.assertTrue(self.run_cases(files, [check([], 1)] * 64)["passed"])


if __name__ == "__main__":
    unittest.main()
