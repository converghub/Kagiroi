"""Independent UTF-8 oracle for the C++ code linked into DisplayOS and Dawn."""
import ctypes
import contextlib
import io
import itertools
from pathlib import Path
import random
import re
import runpy
from unittest.mock import patch
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def oracle(text):
    items = re.findall(r"^[ \t]*- \[([ xX])\]", text, re.MULTILINE)
    return (text.count("\n") + int(bool(text) and text[-1] != "\n"), len(text),
            items.count(" "), len(items) - items.count(" "))


def records():
    for n in range(32):
        prefix = "Z" * n + "\n" if n else ""
        for word, tail in itertools.product(
                ["", "\n", "\t- [ ]", " - [X]", "\n- [x]", "\r\n- [x]", "　- [ ]", "\0- [ ]"],
                ["", "\n", "日本語の確認🍊", "e\u0301", "\r\n\n", "- [x]\n"]):
            yield prefix + word + tail
    for n in (2048, 4084, 65344):
        for s in ("\n", "\n\n\x0b", "🍊", "\0", "あ", " \t", "\t- [x] abc\n", "- [ ]", "Ώ\n"):
            yield s * (n // len(s.encode()))
    source = random.Random(71)
    atoms = ["", "\n", "\n\n", "\n ", "\t", "\r", "-", "- [ ]", "- [", "- [x]", "- [X]",
             " ", "\0", "[a]", "]", "\r\n", "あ", "抹茶", "🍊", "👩‍💻", "Δ", "\u00a0", "e\u0301"]
    for _ in range(4096):
        yield "".join(source.choices(atoms, k=source.randrange(256)))


class Counts(ctypes.Structure):
    _fields_ = [(name, ctypes.c_uint32) for name in ("lines", "characters", "pending", "done")]


class CppCountsTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        work = Path(temp.name)
        source = ROOT / "libraryOS/displayos/cpp"
        # The scalar version, the installed width and the widths next to try.
        _, installed, _, *proposed = (source / "selection.txt").read_text().split()
        groups = sorted({0, int(installed), *map(int, proposed)})
        objects = []
        for group in groups:
            obj = work / f"{group}.o"
            subprocess.run(["clang++", "-std=c++20", "-O3", "-ffreestanding", "-fPIC",
                            "-fno-exceptions", "-fno-rtti", "-Wall", "-Wextra", "-Werror",
                            f"-DGROUP={group}", f"-Dsummarize=cpp_notes_{group}",
                            "-c", source / ("wide.cpp" if group else "summary.cpp"), "-o", obj],
                           check=True, timeout=60)
            objects.append(obj)
        image = work / "notes.so"
        subprocess.run(["clang++", "-dynamiclib" if sys.platform == "darwin" else "-shared",
                        *objects, "-o", image], check=True, timeout=60)
        cls.library = ctypes.CDLL(str(image))
        cls.versions = {}
        for group in groups:
            fn = getattr(cls.library, f"cpp_notes_{group}")
            fn.restype = Counts
            fn.argtypes = (ctypes.c_char_p, ctypes.c_uint32)
            cls.versions[group] = fn

    def test_generated_and_boundary_cases(self):
        for index, text in enumerate(records()):
            want = oracle(text)
            raw = text.encode()
            offset = index % 8
            data = ctypes.create_string_buffer(b" " * offset + raw + b"\n- [x]")
            p = ctypes.cast(ctypes.byref(data, offset), ctypes.c_char_p)
            for group, fn in self.versions.items():
                result = fn(p, len(raw))
                self.assertEqual((result.lines, result.characters, result.pending, result.done),
                                 want, f"group {group} case {index}")
        self.assertEqual(index + 1, 5659)


class CppDesktopTests(unittest.TestCase):
    def test_foreign_inputs_never_get_a_script_or_filename_argument(self):
        helper = runpy.run_path(str(ROOT / "xtask/support/self_host/dawn_cpp.py"))
        raw = b"int main(){return 37;}\n"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp) / "cpp"
            def execute(argv, *, cwd, env):
                self.assertEqual(argv, [helper["COMPILER"], "-std=c++20", "-O2",
                                        "main.cpp", "-o", "main"])
                self.assertEqual(cwd,work)
                self.assertEqual(env,helper["ENV"])
                self.assertEqual((work/"main.cpp").read_bytes(),raw)
                (work/"main").write_bytes(b"wrong indicator".ljust(64,b"\0"))
                return 0
            work.mkdir()
            with patch.object(subprocess, "call", side_effect=execute) as call:
                for data in (b"",b"\0",b"\xff",b"x"*65537):
                    with self.assertRaises(ValueError):
                        helper["build"](data, work, helper["ENV"])
                call.assert_not_called()
                with self.assertRaisesRegex(ValueError,"ELF"):
                    helper["build"](raw, work, helper["ENV"])
                with self.assertRaises(FileExistsError):
                    helper["build"](raw, work, helper["ENV"])
                call.assert_called_once()
                self.assertEqual(helper["source"](["--text",raw.decode()]),raw)
                with self.assertRaises(ValueError):
                    helper["source"](["--text","one","two"])

    def test_memo_program_and_standard_input_keep_separate_bounds_and_digests(self):
        helper = runpy.run_path(str(ROOT / "xtask/support/self_host/dawn_cpp.py"))
        source = "// 朝 🍊\nint main(){}\n".encode()
        text = "別のメモ\n--memo $HOME\n".encode()
        for raw in (source, source[:-1], source + b" ", b"", b"?" * 70000):
            with patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(raw))):
                if raw == source:
                    self.assertEqual(helper["source"](["--memo", helper["digest"](source)]), source)
                else:
                    with self.assertRaisesRegex(ValueError, "incomplete Memo"):
                        helper["source"](["--memo", helper["digest"](source)])
        def args(code, data):
            return ["--memo", helper["digest"](code), str(len(code)), helper["digest"](data)]
        def read(code, data, argv=None):
            with patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(code + data))):
                return helper["memo_input"](argv if argv is not None else args(code, data))
        self.assertEqual(read(source, text), (source, text))
        large = b"a" * 65536
        self.assertEqual(read(large, large), (large, large))
        # A C++ character escape is ordinary source text, not a NUL byte.
        self.assertEqual(read(br"'\0'", text)[0], br"'\0'")
        for bad in (b"", b"\xff", b"\0", large + b"a"):
            with self.assertRaises(ValueError):
                read(bad, text)
            with self.assertRaises(ValueError):
                read(source, bad)
        valid = args(source, text)
        for code, data in ((source[:-1], text), (source, text[:-1]), (source, text+b"x"),
                           (source, text[::-1]), (source[::-1], text)):
            with self.assertRaises(ValueError):
                read(code, data, valid)
        for size in (" 1", "+1", str(len(source)-1), str(len(source)+1), "１", "00"):
            with self.assertRaises(ValueError):
                read(source, text, [*valid[:2], size, valid[3]])
        def build(data, base, env):
            self.assertEqual(data, source)
            self.assertEqual(list(base.iterdir()), [])
            return base / "main"
        def execute(argv, *, stdin, cwd, env):
            self.assertEqual(argv, [str(cwd / "main")])
            self.assertFalse(stdin.writable())
            self.assertEqual(stdin.read(), text)
            self.assertEqual(stdin.read(1), b"")
            return 27
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()), \
             patch.object(sys, "stdin", io.TextIOWrapper(io.BytesIO(source + text))), \
             patch.dict(helper["main"].__globals__, SPOOL=tmp, build=build), \
             patch.object(subprocess, "call", side_effect=execute) as called:
            self.assertEqual(helper["main"](valid), 27)
            called.assert_called_once()
            self.assertEqual(list(Path(tmp).iterdir()), [])


if __name__ == "__main__":
    unittest.main()
