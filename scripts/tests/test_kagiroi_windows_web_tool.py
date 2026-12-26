"""Offline tests for the Windows MD4C build recipe. Use --verify for a real PE run."""

import hashlib
import io
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_windows_web_tool as tool


class WindowsWebTool(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_wrong_size_or_digest_stops_before_extraction_or_compilation(self):
        with patch.object(subprocess, "run") as run:
            for size in (0, tool.SIZE - 1, tool.SIZE, tool.SIZE + 1):
                with self.assertRaisesRegex(ValueError, "SHA-256"):
                    tool.build(io.BytesIO(bytes(size)), self.root / "tool", "zig", True)
            run.assert_not_called()
        self.assertEqual(list(self.root.iterdir()), [])

    def test_preserves_an_existing_build(self):
        file = self.root / "md2html.exe"
        file.write_bytes(b"previous")
        with self.assertRaisesRegex(ValueError, "fresh"):
            tool.build(io.BytesIO(), self.root, "zig", False)
        self.assertEqual(file.read_bytes(), b"previous")

    def test_only_regular_source_members_and_license_are_materialized(self):
        names = {*tool.SOURCES, *tool.HEADERS, "LICENSE.md"}
        for link in (False, True):
            stream = io.BytesIO()
            with tarfile.open(fileobj=stream, mode="w:gz") as tar:
                for name in sorted(names | {"../extra", "configure.sh", "CMakeLists.txt"}):
                    info = tarfile.TarInfo(f"md4c-{tool.VERSION}/{name}")
                    if link and name == tool.SOURCES[0]:
                        info.type = tarfile.SYMTYPE
                        info.linkname = "../other"
                    tar.addfile(info)
            data = stream.getvalue()
            dest = self.root / str(link)
            with patch.multiple(tool, SIZE=len(data), SHA256=hashlib.sha256(data).hexdigest()):
                if link:
                    with self.assertRaisesRegex(ValueError, "regular"):
                        tool.unpack(io.BytesIO(data), dest)
                else:
                    tool.unpack(io.BytesIO(data), dest)
                    files = {p.relative_to(dest).as_posix() for p in dest.rglob("*") if p.is_file()}
                    self.assertEqual(files, names)
            self.assertFalse((self.root / "extra").exists())

    def test_a_successful_inspection_does_not_verify_execution(self):
        image = self.root / "example.exe"
        only_inspected = subprocess.CompletedProcess([], 0, b"entry checked", b"")
        with patch.object(subprocess, "run", return_value=only_inspected) as run:
            with self.assertRaisesRegex(ValueError, "unexpected md2html"):
                tool.verify(image)
        self.assertEqual(run.call_args.args[0][:2], [tool.KAPP, image.resolve()])


if __name__ == "__main__":
    unittest.main()
