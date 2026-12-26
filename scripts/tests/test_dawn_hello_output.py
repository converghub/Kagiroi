"""Child stdout, argument and exit checks for the Dawn guest build test command."""
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import patch

MODULE = Path(__file__).resolve().parents[2] / "xtask/support/self_host/dawn_hello_test.py"
functions = runpy.run_path(str(MODULE))
check = functions["check"]


class ChildOutputTest(unittest.TestCase):
    def run_child(self, code, arguments, expected, digests=("first", "first")):
        with patch.dict(check.__globals__, image_digest=unittest.mock.Mock(side_effect=digests)):
            return check(Path(sys.executable), ["-c", code, *arguments], expected)

    def test_matches_real_utf8_arguments_and_newline(self):
        result = self.run_child("import sys; print(sys.argv[1] + 'さん、こんにちは')",
                                ["みのり"], "みのりさん、こんにちは\n".encode())
        self.assertTrue(result["passed"])
        self.assertGreater(result["child_pid"], 0)
        for code, digests in [("print('a'); print('b')", ("first",)),
                              ("print('a'); raise SystemExit(2)", ("first",)),
                              ("print('a')", ("first", "second"))]:
            with self.subTest(code=code):
                self.assertFalse(self.run_child(code, [], b"a\n", digests)["passed"])

if __name__ == "__main__":
    unittest.main()
