"""The Dawn editor has no path, command or general source argument."""
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "libraryOS/common/src/dawn_build/hello_tool.py"
WRAPPER = ROOT / "libraryOS/displayos/src/runtime/run_job_wrapper.py"
tool = runpy.run_path(str(HELPER))
edit = tool["edit"]
GREETING = "Hello from Dawn!"
INIT = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}
READY = {"jsonrpc": "2.0", "method": "notifications/initialized"}


def call(**kwargs):
    return {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "set_greeting", "arguments": {"greeting": GREETING, **kwargs}}}


class HelloToolTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        work, seed = self.root / "work", self.root / "seed"
        paths = patch.dict(edit.__globals__, WORK=str(work), SEED=str(seed))
        paths.start()
        self.addCleanup(paths.stop)
        self.main = work / tool["SOURCE"]
        self.original = (ROOT / tool["SOURCE"]).read_bytes()
        self.pending = self.main.with_name(".kagiroi-hello.pending")
        for path in [self.main, seed / tool["SOURCE"]]:
            path.parent.mkdir(parents=True)
            path.write_bytes(self.original)

    def test_wrapper_pins_this_source(self):
        self.assertLessEqual(HELPER.stat().st_size, 16384)
        self.assertIn(hashlib.sha256(HELPER.read_bytes()).hexdigest(), WRAPPER.read_text())

    def test_session_edits_once_reports_matching_hashes_and_never_runs_the_app(self):
        requests = [call(), INIT, call(), READY, {"jsonrpc": "2.0", "method": "tools/list", "id": 2},
                    call(path="/tmp/file"), call(command="echo"), call(), call()]
        source = io.BytesIO(b"".join(json.dumps(item).encode() + b"\n" for item in requests))
        target = io.BytesIO()
        self.assertEqual(tool["serve"](source, target), 0)
        outputs = [json.loads(line) for line in target.getvalue().splitlines()]
        self.assertEqual(len(outputs), 8)
        for index in (0, 2, 4, 5, 7):
            self.assertIn("error", outputs[index])
        self.assertEqual(outputs[3]["result"]["tools"], [tool["TOOL"]])
        result = outputs[6]["result"]
        self.assertFalse(result["isError"])
        receipt = json.loads(result["content"][0]["text"])
        candidate = self.original.replace(tool["BASE"].encode(), GREETING.encode())
        self.assertEqual(self.main.read_bytes(), candidate)
        self.assertEqual(receipt["original_sha256"], hashlib.sha256(self.original).hexdigest())
        self.assertEqual(receipt["candidate_sha256"], hashlib.sha256(candidate).hexdigest())
        self.assertFalse(self.pending.exists())
        with self.assertRaises(ValueError):
            edit("Hello again!")

    def test_refuses_invalid_text_or_existing_edits(self):
        for bad in (None, 1, "", tool["BASE"], 'hello"', "a\\b", "a\n", "a" * 65, "../a", "a\x00b"):
            with self.subTest(value=bad), self.assertRaises(ValueError):
                edit(bad)
        self.assertEqual(self.main.read_bytes(), self.original)
        self.main.write_bytes(self.original + b"// edit")
        with self.assertRaises(ValueError):
            edit(GREETING)
        self.assertEqual(self.main.read_bytes(), self.original + b"// edit")
        self.main.write_bytes(self.original)
        with patch.object(os, "rename", side_effect=OSError(5, "I/O error")):
            with self.assertRaises(OSError):
                edit(GREETING)
        self.assertFalse(self.pending.exists())
        self.assertEqual(self.main.read_bytes(), self.original)

    def test_does_not_follow_links_or_destroy_a_pending_edit(self):
        self.pending.write_bytes(b"owned by another session")
        with self.assertRaises(FileExistsError):
            edit(GREETING)
        self.assertEqual(self.pending.read_bytes(), b"owned by another session")
        self.pending.unlink()
        dest = self.root / "outside"
        self.main.rename(dest)
        self.main.symlink_to(dest)
        with self.assertRaises(OSError):
            edit(GREETING)
        self.main.unlink()
        os.link(dest, self.main)
        with self.assertRaises(ValueError):
            edit(GREETING)
        self.main.unlink()
        self.main.parent.rmdir()
        self.main.parent.symlink_to(self.root)
        with self.assertRaises(OSError):
            edit(GREETING)
        self.assertEqual(dest.read_bytes(), self.original)

if __name__ == "__main__":
    unittest.main()
