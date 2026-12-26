#!/usr/bin/env python3
"""The word tables made from the Mozc dictionary, and the model they are
measured with. Reads only files of this repository; the source files are not
needed."""
import contextlib
import importlib.util
import io
import lzma
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True


def module(name):
    spec = importlib.util.spec_from_file_location(name, ROOT / f"scripts/{name}.py")
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


MOZC = module("kagiroi_ime_mozc")
QUALITY = module("kagiroi_ime_quality")


class Files(unittest.TestCase):
    def test_the_files_are_those_of_the_manifest(self):
        with contextlib.redirect_stdout(io.StringIO()):
            MOZC.check(None)

    def test_everyday_sentences_convert(self):
        words = QUALITY.read_words(lzma.decompress(MOZC.WORDS.read_bytes()).decode("utf-8").splitlines())
        engine = QUALITY.Engine(QUALITY.by_reading(words), QUALITY.read_connections(MOZC.CONNECTIONS))
        result = QUALITY.score(engine, QUALITY.read_sentences(QUALITY.SENTENCES))
        self.assertGreaterEqual(result["phrase_accuracy"], 0.95, result)
        self.assertGreaterEqual(result["sentence_accuracy"], 0.85, result)


if __name__ == "__main__":
    unittest.main()
