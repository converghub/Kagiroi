"""Offline command inventory, using the actual package and ELF readers."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import debian, packages, shelf
from probe import digest
from test_packages import elf
from test_resources import package


class CommandShelf(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.catalog = {}
        self.lookup = patch.object(debian, "local_index", return_value=(digest(b"index"), self.catalog))
        self.read_index = self.lookup.start()
        self.addCleanup(self.lookup.stop)

    def add(self, name, members, directory=None, arch="arm64"):
        path = (directory or self.root) / (name + ".deb")
        self.catalog[name] = package(path, arch, members)
        return path

    def test_absent_opt_in_skips_catalog_but_empty_or_nested_inputs_fail(self):
        self.assertEqual(shelf.index([]), ({}, {}))
        self.read_index.assert_not_called()
        sub = self.root / "other"
        sub.mkdir()
        self.add("unseen", [("bin/task", elf(None), 0o755)], sub)
        (self.root / "notes").write_text("not a package")
        with self.assertRaisesRegex(ValueError, "no command archives"):
            shelf.index([self.root])
        self.add("text", [("bin/task", b"#!/bin/sh", 0o755)])
        with self.assertRaisesRegex(ValueError, "no eligible"):
            shelf.index([self.root])

    def test_public_order_hashes_and_exact_private_members(self):
        other = self.root / "other"
        other.mkdir()
        main, second = elf(None, "libx.so"), elf(None)
        a = self.add("first", [("usr/bin/zulu", main, 0o755), ("bin/helper_1", second, 0o711),
                               ("bin/not+executable", main, 0o644), ("bin/private/task", main, 0o755),
                               ("bin/!", main, 0o755), ("usr/sbin/other", main, 0o755),
                               ("bin/script", b"#!/bin/sh", 0o755)])
        b = self.add("another", [("bin/alpha", main, 0o755)], other)
        public, private = shelf.index([other, self.root])
        self.assertEqual(list(public), ["alpha", "helper_1", "zulu"])
        self.assertEqual(list(private), list(public))
        self.assertEqual((public, private), shelf.index([self.root, other]))
        self.assertEqual(private, {"alpha": (b, "bin/alpha"), "helper_1": (a, "bin/helper_1"),
                                   "zulu": (a, "usr/bin/zulu")})
        self.assertEqual(public, json.loads(json.dumps(public)))
        for name, (path, member) in private.items():
            program, _, _, receipt = packages.resolve(path, [], member)
            self.assertEqual(name, program["command"])
            self.assertEqual(public[name], {"package": receipt["packages"][receipt["entry"]["package"]],
                                            "sha256": digest(program["raw"])})

    def test_every_archive_must_be_uniquely_pinned_even_without_executables(self):
        self.add("good", [("bin/good", elf(None), 0o755)])
        p = self.add("unused", [("share/file", b"x", 0o644)], arch="all")
        with self.assertRaisesRegex(ValueError, "pinned ARM64"):
            shelf.index([self.root])
        self.catalog["unused"]["Architecture"] = "arm64"
        self.catalog["copy"] = self.catalog["unused"]
        with self.assertRaisesRegex(ValueError, "ambiguous command archive pin"):
            shelf.index([self.root])
        del self.catalog["copy"]
        p.write_bytes(bytes(p.stat().st_size))
        with self.assertRaisesRegex(ValueError, "pinned ARM64"):
            shelf.index([self.root])

    def test_reject_linked_directory_and_archive(self):
        path = self.add("valid", [("usr/bin/member", elf(None), 0o755)])
        alias = self.root / "path"
        alias.symlink_to(self.root, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "directory"):
            shelf.index([alias])
        (self.root / "copy.deb").symlink_to(path)
        with self.assertRaisesRegex(ValueError, "regular"):
            shelf.index([self.root])

    def test_link_members_are_never_offered_or_read(self):
        self.add("archive", [("usr/bin/app", elf(None), 0o755), ("bin/link", elf(None), 0o755)])
        archive = debian.archive

        def with_link(*args):
            for stream, item, member in archive(*args):
                if member == "bin/link":
                    item.type, item.linkname = b"2", "../usr/bin/app"
                yield stream, item, member

        with patch.object(debian, "archive", with_link):
            self.assertEqual(list(shelf.index([self.root])[0]), ["app"])

    def test_duplicate_names_within_and_between_packages_fail(self):
        entry = ("usr/bin/tool", elf(None), 0o755)
        for other in [entry, ("bin/tool", elf(None), 0o755), ("bin/Tool", b"#!", 0o755)]:
            with self.subTest(other=other[0]):
                self.add("two", [entry, other])
                with self.assertRaisesRegex(ValueError, "ambiguous command"):
                    shelf.index([self.root])
        self.add("two", [entry])
        with self.assertRaisesRegex(ValueError, "duplicate command archive"):
            shelf.index([self.root, self.root])
        self.add("other", [("bin/tool", elf(None, "other.so"), 0o755)])
        with self.assertRaisesRegex(ValueError, "ambiguous command"):
            shelf.index([self.root])

    def test_malformed_or_non_executable_elf_invalidates_whole_offer(self):
        for raw in [b"\x7fELF", elf(None, execute=False), elf(None, entry=0), b""]:
            self.add("package", [("bin/ok", elf(None), 0o755), ("bin/bad", raw, 0o755)])
            with self.assertRaises(ValueError):
                shelf.index([self.root])

    def test_each_budget_is_global_and_inclusive(self):
        raw = elf(None)
        for name in ("first", "second"):
            self.add(name, [("bin/" + name, raw, 0o755)])
        for key, limit in [("MAX_ARCHIVES", 2), ("MAX_COMMANDS", 2), ("MAX_ELF_BYTES", len(raw) * 2)]:
            with self.subTest(key=key):
                with patch.object(shelf, key, limit):
                    self.assertEqual(list(shelf.index([self.root])[0]), ["first", "second"])
                with patch.object(shelf, key, limit - 1), self.assertRaises(ValueError):
                    shelf.index([self.root])

    def test_probe_bytes_are_charged_before_opening_a_member(self):
        raw = elf(None)
        self.add("pair", [("bin/one", raw, 0o755), ("bin/two", b"#!/bin/sh", 0o755)])
        with patch.object(shelf, "MAX_ELF_BYTES", len(raw) + 4):
            self.assertEqual(list(shelf.index([self.root])[0]), ["one"])
        with patch.object(shelf, "MAX_ELF_BYTES", len(raw) + 3), self.assertRaisesRegex(ValueError, "budget"):
            shelf.index([self.root])


if __name__ == "__main__":
    unittest.main()
