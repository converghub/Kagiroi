"""Run a gate's unittest module and report the IDs discovered and actually passed."""
import contextlib
import importlib.util
import json
from pathlib import Path
import sys
import unittest


class CaseResult(unittest.TextTestResult):
    def __init__(self, *args):
        super().__init__(*args)
        self.passed_ids = []

    def addSuccess(self, test):
        super().addSuccess(test)
        self.passed_ids.append(test.id())


def case_ids(suite):
    for test in suite:
        if isinstance(test, unittest.TestSuite):
            yield from case_ids(test)
        else:
            yield test.id()


def run(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    with contextlib.redirect_stdout(sys.stderr):
        spec.loader.exec_module(module)
        suite = unittest.defaultTestLoader.loadTestsFromModule(module)
        expected = list(case_ids(suite))
        result = unittest.TextTestRunner(verbosity=2, resultclass=CaseResult).run(suite)
    print(json.dumps(dict(expected=expected, passed=result.passed_ids, ran=result.testsRun)))
    return (bool(expected) and result.wasSuccessful() and not result.shouldStop
            and len(expected) == result.testsRun and expected == result.passed_ids)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("expected one unittest module path")
    raise SystemExit(0 if run(Path(sys.argv[1])) else 1)
