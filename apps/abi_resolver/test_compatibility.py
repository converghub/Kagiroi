"""Static prerequisites and invocation-specific agreement, including negative controls."""
from pathlib import Path
import stat
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import reference
from evolution import closure_proof, comparison, compatibility, elf_layout, rootfs
from probe import digest, encode
from test_packages import elf

FILE = stat.S_IFREG | 0o755
DIR = stat.S_IFDIR | 0o755
LINK = stat.S_IFLNK | 0o777


def newc(entries):
    return b"".join(reference.MEMBER(i, path.encode(), raw, mode)
                    for i, (path, mode, raw) in enumerate([*entries, ("TRAILER!!!", 0, b"")]))


def program(*libs, path=b"/lib/ld.so\0", stack=6):
    buf = bytearray(elf(None, *libs))
    struct.pack_into("<H", buf, 56, 4)
    struct.pack_into("<IIQQQQQQ", buf, 176, 3, 4, 460, 0, 0, len(path), len(path), 1)
    struct.pack_into("<IIQQQQQQ", buf, 232, 0x6474e551, stack, 0, 0, 0, 0, 0, 16)
    # Move the dynamic table clear of the fourth phdr.
    size = struct.unpack_from("<Q", buf, 152)[0]
    buf[304:304 + size] = bytearray(elf(None, *libs))[256:256 + size]
    struct.pack_into("<Q", buf, 128, 304)
    buf[460:460+len(path)] = path
    return bytes(buf)


class Layout(unittest.TestCase):
    def test_pie_positioned_interpreter_and_fixed_program(self):
        main = elf_layout.layout(program())
        self.assertEqual(main["extent"], [0x310000000, 0x310001000])
        self.assertEqual(main["entry"], 0x310000080)
        self.assertEqual(elf_layout.layout(elf(None), interpreter=True)["entry"], 0x300000080)
        fixed = bytearray(elf(None))
        fixed[16] = 2
        self.assertEqual(elf_layout.layout(fixed)["bias"], 0)
        with self.assertRaisesRegex(ValueError, "window"):
            elf_layout.layout(fixed, interpreter=True)

    def test_bad_header_placement_and_rights(self):
        for off, fmt, value, error in [
                (68, "I", 4, "entry"), (24, "Q", 0x20000, "entry"),
                (72, "Q", 1, "offset"), (104, "Q", 100, "range"),
                (104, "Q", 0x20000000, "window"), (104, "Q", 2**64-1, "range")]:
            buf = bytearray(elf(None)) + bytes(1)
            struct.pack_into("<" + fmt, buf, off, value)
            with self.subTest(off=off), self.assertRaisesRegex(ValueError, error):
                elf_layout.layout(buf)

    def test_large_writable_tail_respects_alignment_and_windows(self):
        raw = bytearray(elf(None))
        struct.pack_into("<H", raw, 56, 3)
        def with_tail(size, align):
            struct.pack_into("<IIQQQQQQ", raw, 176, 1, 6, 0, 0x20000, 0, 0, size, align)
            return elf_layout.layout(raw)

        before = with_tail(0x1ffeffff, 65536)
        self.assertEqual(before["extent"][0], elf_layout.BASE)
        after = with_tail(0x28000000, 65536)
        self.assertLess(after["extent"][0], elf_layout.BASE)
        self.assertGreaterEqual(after["extent"][0], elf_layout.INTERP)
        self.assertLessEqual(after["extent"][1], elf_layout.LIMIT)
        self.assertEqual(after["bias"] % 65536, 0)
        with self.assertRaisesRegex(ValueError, "window"):
            with_tail(0x30000000, 65536)
        for align in (65535, 262144):
            with self.subTest(align=align), self.assertRaisesRegex(ValueError, "alignment"):
                with_tail(0x28000000, align)

    def test_stack_libos_and_user_window(self):
        for va, issue in [(elf_layout.RESIDENT[0], "libOS"), (elf_layout.STACK[0], "stack"),
                          (1 << 30, "windows")]:
            raw = bytearray(elf(None))
            raw[16] = 2
            struct.pack_into("<Q", raw, 24, va + 128)
            struct.pack_into("<Q", raw, 80, va)
            struct.pack_into("<Q", raw, 264, va + 512)
            with self.subTest(va=va), self.assertRaisesRegex(ValueError, issue):
                elf_layout.layout(raw)

    def test_incompatible_boundary_permissions_and_interpreter_names(self):
        for path in (b"/lib/x", b"/lib/\0x\0", b"relative\0", b"/lib/../ld\0", b"/lib//ld\0"):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "interpreter"):
                elf_layout.layout(program(path=path))
        raw = bytearray(program())
        struct.pack_into("<IIQQQQQQ", raw, 232, 1, 6, 0, 0x10000, 0, 0, 1, 8)
        with self.assertRaisesRegex(ValueError, "incompatible"):
            elf_layout.layout(raw)


class Prerequisites(unittest.TestCase):
    def setUp(self):
        self.archive = newc([
            ("lib", DIR, b""), ("lib/native", DIR, b""), ("lib/ld.so", LINK, b"native/ld.so"),
            ("lib/native/ld.so", FILE, elf("ld.so")),
            ("lib/a.so", FILE, elf("a.so", "b.so", entry=0)),
            ("lib/b.so", LINK, b"/lib/native/b.so"),
            ("lib/native/b.so", FILE, elf("b.so", "a.so", entry=0))])
        self.fs = rootfs.Archive(self.archive)

    def screen(self, raw, pool=None):
        return compatibility.inspect(self.fs, {}, "boot", {"sha256": digest(raw), "raw": raw},
                                     pool or {}, lambda row: row["raw"])

    def test_transitive_and_cyclic_dsos_do_not_require_an_entry(self):
        receipt = self.screen(program("a.so"))
        self.assertEqual(receipt["status"], "candidate")
        self.assertFalse(receipt["executed"] or receipt["behavior_verified"])
        self.assertEqual(receipt["interpreter"]["path"], "/lib/native/ld.so")
        self.assertEqual(receipt["dependencies"]["b.so"]["path"], "/lib/native/b.so")

    def test_missing_direct_or_indirect_and_wrong_soname(self):
        receipt = self.screen(program("c.so"))
        self.assertEqual(receipt["missing"], ["c.so"])
        for name, message in [("c.so", "unresolved"), ("alias.so", "mismatched")]:
            lib = elf(name, "d.so")
            receipt = self.screen(program("c.so"), {"c.so": {"sha256": digest(lib), "raw": lib}})
            self.assertEqual(receipt["status"], "blocked")
            self.assertIn(message, receipt["issues"][0])

    def test_graph_export_preserves_all_edges_and_cannot_insert_names_as_code(self):
        report = self.screen(program("a.so"))
        self.assertEqual(closure_proof.graph(report), ([0], [[1], [0]]))
        report["extra"] = "bad-token#eval"
        source = closure_proof.statement(report)
        self.assertNotIn(b"bad-token", source)
        self.assertIn(digest(encode(report)).encode(), source)
        del report["dependencies"]["b.so"]
        with self.assertRaisesRegex(ValueError, "missing provider"):
            closure_proof.statement(report)

    def test_missing_provider_cannot_produce_a_closure_proof(self):
        with self.assertRaisesRegex(ValueError, "incomplete graph"):
            closure_proof.statement(self.screen(program("missing.so")))

    def test_no_executable_stack_and_no_host_lookup(self):
        for raw in (program(stack=7), program(path=b"/bin/sh\0"), program(path=b"/missing\0")):
            self.assertEqual(self.screen(raw)["status"], "blocked")
        fs = rootfs.Archive(newc([("cycle", LINK, b"./cycle")]))
        with self.assertRaisesRegex(ValueError, "symlink"):
            fs.lookup("/cycle")
        for entries in [[("a", FILE, b"1"), ("a", FILE, b"2")], [("../x", FILE, b"x")]]:
            with self.assertRaises(ValueError):
                rootfs.Archive(newc(entries))

    def test_archive_must_be_complete_and_bound_to_image(self):
        self.assertEqual(rootfs.embedded(b"_X" + self.archive + b"\0", self.archive), 2)
        with self.assertRaises(ValueError):
            rootfs.embedded(self.archive[:-1], self.archive)
        first = b"x"*4096
        with self.assertRaises(ValueError):
            rootfs.embedded(first+b"y", first+b"z")
        for raw in (self.archive[:-50], self.archive + b"/trailing"):
            with self.assertRaises(ValueError):
                rootfs.Archive(raw)


class Comparison(unittest.TestCase):
    def setUp(self):
        self.good = {"exit": 0, "stdout": {"length": 1, "sha256": digest(b"x"), "truncated": False},
                     "stderr": {"length": 0, "sha256": digest(b""), "truncated": False}}
        self.timing = {"event": "timing", "start": 10**9, "finish": 10**9 + 1}
        self.inputs = {"second": 1, "nonce": "sample"}
        self.value = {"trial": digest(encode(self.inputs)), "timing": self.timing, "result": self.good}

    def measure(self, ref):
        return comparison.measure(["CASE " + encode(ref).decode("ascii")], self.inputs, self.value)

    def test_only_complete_stable_success(self):
        self.assertTrue(self.measure(self.value)["matched"])
        for bad in [dict(self.good, exit=False), dict(self.good, exit=1), {"error": "TimeoutExpired"},
                    dict(self.good, stdout=self.good["stderr"]),
                    dict(self.good, stdout=dict(self.good["stdout"], truncated=True)),
                    dict(self.good, stdout=dict(self.good["stdout"], sha256=digest(b"y")))]:
            self.assertFalse(self.measure(dict(self.value, result=bad))["matched"])

    def test_controls_cannot_cross_cases_or_claim_another_second(self):
        self.assertFalse(self.measure(dict(self.value, timing=dict(self.timing, finish=2*10**9)))["same_second"])
        for bad in [dict(self.value, trial="other"), dict(self.value, timing=dict(self.timing, start=True)),
                    dict(self.value, timing=dict(self.timing, start=1, finish=1))]:
            with self.assertRaises(ValueError):
                self.measure(bad)
        with self.assertRaises(ValueError):
            comparison.measure([], self.inputs, self.value)

    def test_repeated_receipt_or_input_change_cannot_pass(self):
        def pair(i):
            return {**self.measure(dict(self.value)), "nonce": i, "invocation": "case",
                    "kagiroi": {**self.value, "trial": i, "run_witness": i, "prerequisites": {}},
                    "linux": {**self.value, "trial": i}}
        a, b = pair(0), pair(1)
        self.assertTrue(comparison.verdict([a, b])["strict"])
        for changed in [a, dict(b, invocation="changed"), dict(b, linux=a["linux"])]:
            with self.assertRaises(ValueError):
                comparison.verdict([a, changed])
        b["kagiroi"]["result"] = dict(self.good, exit=1)
        self.assertFalse(comparison.verdict([a, b])["strict"])


if __name__ == "__main__":
    unittest.main()
