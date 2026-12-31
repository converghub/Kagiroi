"""The reference VM always gets a private initrd with the pinned prefix."""

import hashlib
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))

import reference


class ReferenceCopy(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.payload = self.root / "payload"
        self.payload.mkdir()
        (self.payload / "guest.py").write_bytes(b"print(1)\n")
        self.archive = self.root / "archive"
        self.raw = bytes(range(256)) * 128
        self.archive.write_bytes(self.raw)
        self.expected = hashlib.sha256(self.raw).hexdigest()

    def test_platform_copy_and_portable_copy_are_identical_and_independent(self):
        a, b = self.root / "a", self.root / "b"
        left = reference.ramdisk(a, self.archive, self.expected, self.payload)
        right = reference.ramdisk(b, self.archive, self.expected, self.payload, clone=lambda *_: False)
        self.assertEqual(left, right)
        self.assertEqual(left[0], len(self.raw))
        self.assertEqual(a.read_bytes(), b.read_bytes())
        self.assertEqual(a.read_bytes()[:left[0]], self.raw)
        with a.open("r+b") as f:
            f.write(b"altered")
        self.assertEqual(b.read_bytes()[:left[0]], self.raw)
        self.assertEqual(self.archive.read_bytes(), self.raw)

    def test_no_existing_destination_and_no_shared_inode(self):
        path = self.root / "other"
        path.write_bytes(b"do not replace")
        with self.assertRaises((OSError, RuntimeError)):
            reference.ramdisk(path, self.archive, self.expected, self.payload)
        self.assertEqual(path.read_bytes(), b"do not replace")

        def link(_, dest):
            os.link(self.archive, dest)
            return True

        with self.assertRaisesRegex(ValueError, "shared"):
            reference.ramdisk(self.root / "alias", self.archive, self.expected, self.payload, clone=link)
        self.assertEqual(self.archive.read_bytes(), self.raw)

    def test_bad_prefix_cannot_be_extended(self):
        path = self.root / "damaged"
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            reference.ramdisk(path, self.archive, "0" * 64, self.payload)
        self.assertEqual(path.read_bytes(), self.raw)


if __name__ == "__main__":
    unittest.main()
