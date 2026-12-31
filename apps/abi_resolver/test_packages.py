"""Exercise the offline package resolver with small synthetic archives."""
import io
import json
from pathlib import Path
import struct
import sys
import unittest
from unittest.mock import MagicMock, Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import debian, packages
from probe import digest
from test_resources import package


def elf(name, *needed, execute=True, entry=0x10080):
    # ELF64 with a load segment, a dynamic table and no section headers.
    strings = bytearray(b"\0")
    tags = []
    for lib in needed:
        tags.append((1, len(strings)))
        strings.extend(lib.encode() + b"\0")
    if name:
        tags.append((14, len(strings)))
        strings.extend(name.encode() + b"\0")
    tags.extend([(5, 0x10200), (10, len(strings)), (0, 0)])
    raw = bytearray(512) + strings
    raw[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HHIQQ", raw, 16, 3, 183, 1, entry, 64)
    struct.pack_into("<HH", raw, 54, 56, 2)
    struct.pack_into("<IIQQQQQQ", raw, 64, 1, 4 | execute, 0, 0x10000, 0, len(raw), len(raw), 16)
    struct.pack_into("<IIQQQQQQ", raw, 120, 2, 4, 256, 0, 0, 16 * len(tags), 16 * len(tags), 8)
    for i, (kind, offset) in enumerate(tags):
        struct.pack_into("<QQ", raw, 256 + 16 * i, kind, offset)
    return bytes(raw)


MAIN = elf(None, "one.so", "base.so")
ONE = elf("one.so", "two.so")
TWO = elf("two.so", "one.so", "base.so")
LIB = "usr/lib/aarch64-linux-gnu/"


class Resolver(unittest.TestCase):
    def add(self, name, entries, mode=0o755, **fields):
        # The ar bytes stay in memory. The real reader validates each member.
        file = Mock()
        file.name = name + ".deb"
        self.index[name] = package(file, "arm64", [(n, raw, mode) for n, raw in entries], **fields)
        blob, = file.write_bytes.call_args.args
        file.read_bytes.return_value = blob
        file.open.side_effect = lambda mode: io.BytesIO(file.read_bytes())
        file.stat.return_value.st_size = len(blob)
        file.is_symlink.return_value = False
        file.is_file.return_value = file.exists.return_value = True
        self.files[file.name] = file
        return file

    def setUp(self):
        self.index, self.files = {}, {}
        self.depot = MagicMock()
        self.depot.is_dir.return_value = True
        self.depot.is_symlink.return_value = False
        absent = Mock()
        absent.is_symlink.return_value = absent.exists.return_value = False
        self.depot.__truediv__.side_effect = lambda name: self.files.get(name, absent)
        lock = patch.object(debian, "local_index", return_value=(digest(b"index"), self.index))
        lock.start()
        self.addCleanup(lock.stop)
        self.app = self.add("root", [("usr/bin/app", MAIN)], Depends="one (>= 0.9), unused")
        self.lib = self.add("one", [(LIB + "one.so.1", ONE)], **{"Pre-Depends": "two (= 1.0)"})
        self.add("two", [("lib/two.so.1", TWO)], Depends="one")
        self.add("unused", [("usr/lib/other.so", elf("other.so"))])
        self.add("unrelated", [("usr/lib/base.so", elf("base.so"))])

    def resolve(self, member=None, depots=None):
        return packages.resolve(self.app, [self.depot] if depots is None else depots, member)

    def test_graph_and_elf_closure_are_both_required(self):
        entry, providers, origins, report = self.resolve()
        self.assertEqual(entry, {"command": "app", "sha256": digest(MAIN), "raw": MAIN})
        self.assertEqual(providers, {"one.so": {"raw": ONE, "sha256": digest(ONE)},
                                     "two.so": {"raw": TWO, "sha256": digest(TWO)}})
        self.assertEqual(origins, [self.app, self.lib, self.files["two.deb"]])
        self.assertEqual(report["unresolved"], ["base.so"])
        self.assertEqual(report["providers"]["one.so"]["member"], LIB + "one.so.1")
        self.assertIn(["one", "two"], report["edges"])
        self.assertIn(["two", "one"], report["edges"])
        self.assertEqual(report, json.loads(json.dumps(report)))
        self.files["unrelated.deb"].read_bytes.assert_not_called()

    def test_no_guessing_from_missing_foreign_or_unqualified_packages(self):
        self.assertEqual(self.resolve(depots=[])[3]["unresolved"], ["base.so", "one.so"])
        for dep in ("one (>= 3.0)", "one | two", "one:amd64", "one:any", "virtual"):
            with self.subTest(dep=dep):
                self.index["root"]["Depends"] = dep
                self.assertEqual(self.resolve()[1], {})
        self.index["root"]["Depends"] = "one"
        self.index["one"]["Architecture"] = "all"
        self.assertEqual(self.resolve()[1], {})

    def test_one_matching_bound_does_not_override_a_conflicting_constraint(self):
        self.index["root"]["Pre-Depends"] = "one (<< 1.0)"
        self.index["root"]["Depends"] = "one:arm64 (>= 0.9)"
        self.assertEqual(self.resolve()[1], {})
        self.lib.read_bytes.assert_not_called()
        self.index["root"]["Pre-Depends"] = "one (<< 1.0-1)"
        self.assertEqual(set(self.resolve()[1]), {"one.so", "two.so"})

    def test_archive_pin_and_regular_files(self):
        self.index["root"]["Architecture"] = "all"
        with self.assertRaisesRegex(ValueError, "pinned ARM64"):
            self.resolve()
        self.index["root"]["Architecture"] = "arm64"
        self.lib.is_symlink.return_value = True
        with self.assertRaisesRegex(ValueError, "regular"):
            self.resolve()
        self.lib.is_symlink.return_value = False
        self.lib.read_bytes.return_value = bytes(self.lib.stat().st_size)
        with self.assertRaisesRegex(ValueError, "wrong package hash"):
            self.resolve()
        self.lib.stat.return_value.st_size += 1
        with self.assertRaisesRegex(ValueError, "wrong package size"):
            self.resolve()

    def test_exact_member_and_no_private_commands(self):
        self.app = self.add("root", [("bin/app", MAIN), ("usr/bin/app", elf(None)),
                                     ("bin/wrapper", b"#!"), ("usr/bin/sub/task", MAIN)])
        for member in (None, "app"):
            with self.assertRaisesRegex(ValueError, "ambiguous executable"):
                self.resolve(member)
        self.assertEqual(self.resolve("bin/app")[0]["raw"], MAIN)
        self.assertEqual(self.resolve("usr/bin/app")[0]["raw"], elf(None))
        for member in ("wrapper", "task", "../app", "/bin/app", "usr/bin/sub/task"):
            with self.subTest(member=member), self.assertRaises(ValueError):
                self.resolve(member)

    def test_member_mode_and_size_are_checked_before_read(self):
        self.app = self.add("root", [("bin/app", MAIN)], mode=0o644)
        with self.assertRaisesRegex(ValueError, "regular executable"):
            self.resolve()
        self.app = self.add("root", [("bin/app", MAIN), ("usr/bin/other", b"")])
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            self.resolve()
        self.assertEqual(self.resolve("app")[0]["raw"], MAIN)
        with self.assertRaisesRegex(ValueError, "member size"):
            self.resolve("other")

    def test_only_mapped_executable_entry_is_accepted(self):
        for raw in (elf(None, entry=0), elf(None, entry=0x20000), elf(None, execute=False)):
            self.app = self.add("root", [("bin/app", raw)])
            with self.assertRaisesRegex(ValueError, "entry point"):
                self.resolve()

    def test_private_libraries_and_unreferenced_bin_are_excluded(self):
        self.add("one", [("usr/lib/private/one.so", ONE), ("usr/bin/other", ONE)])
        self.assertEqual(self.resolve("app")[1], {})

    def test_collisions_and_budgets_fail_closed(self):
        with self.assertRaisesRegex(ValueError, "ambiguous package"):
            self.resolve(depots=[self.depot, self.depot])
        with patch.object(debian, "MAX_SOURCES", 2), self.assertRaisesRegex(ValueError, "too many"):
            self.resolve()
        with patch.object(packages, "MAX_CANDIDATES", 1), self.assertRaisesRegex(ValueError, "budget"):
            self.resolve()
        self.add("unused", [("usr/lib/copy.so", ONE)])
        with self.assertRaisesRegex(ValueError, "ambiguous SONAME"):
            self.resolve()

    def test_version_constraints(self):
        for a, b in (("1.0~pre", "1.0"), ("1.0~", "1.0~rc1"), ("1.0", "1.0a"),
                     ("1.0a", "1.0+"), ("1.2", "1.12"), ("1.0-2", "1.0-10"),
                     ("1.9-2~", "1.9-2"), ("9.0", "1:1"), ("2:1.0", "10:1.0")):
            with self.subTest(a=a, b=b):
                self.assertTrue(packages._satisfies(a, "<<", b))
                self.assertTrue(packages._satisfies(b, ">>", a))
                self.assertFalse(packages._satisfies(b, "<=", a))
        for a, b in (("1.0", "0:1.0-0"), ("1.01", "1.1"), ("2:1-02", "2:1-2")):
            self.assertTrue(packages._satisfies(a, "=", b))


if __name__ == "__main__":
    unittest.main()
