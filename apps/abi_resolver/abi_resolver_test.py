"""Every unit test of the ARM64 compatibility tools as one gate suite.

scripts/kagiroi_host_gate_unittest.py loads this module and requires each
discovered case to run and pass. A new test_*.py file joins by itself.
"""
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent


def load_tests(loader, _tests, _pattern):
    return loader.discover(str(HERE), pattern="test_*.py", top_level_dir=str(HERE))


if __name__ == "__main__":
    unittest.main()
