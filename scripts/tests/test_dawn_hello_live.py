"""A live build never replaces a good worker until the requested generation is ready."""
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import Mock

ROOT = Path(__file__).resolve().parents[2]
live = runpy.run_path(str(ROOT / "libraryOS/common/src/dawn_build/live.py"))
entry = runpy.run_path(str(ROOT / "libraryOS/common/src/dawn_build/entry.py"))


class Worker:
    def __init__(self, generation, text, source):
        self.child = Mock()
        self.child.poll.return_value = None
        self.generation, self.text, self.source = generation, text, source
        self.image = "%064x" % generation
        self.size = 8192 - generation
        self.closed = False
        self.queries = []
        self.fail = False

    def label(self):
        return "v%d" % self.generation

    def query(self, number):
        if self.fail or self.closed:
            raise RuntimeError("no reply")
        self.queries.append(number)
        return self.text

    def close(self):
        self.closed = True


class LiveSessionTest(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.workspace = Mock()
        self.workspace.worker.side_effect = Worker
        self.job = Mock()
        self.job.poll.return_value = 0
        self.workspace.start.return_value = (self.job, "a" * 64)
        self.workspace.shared_digest.return_value = "a" * 64
        self.session = live["Session"](self.workspace, self.events.append)
        self.session.start(live["BASE"])
        self.session.poll()
        self.old = self.session.active
        self.addCleanup(self.session.close)

    def test_serve_while_building_apply_and_restore_the_original_process(self):
        s = self.session
        s.command("ask")
        self.job.poll.return_value = None
        s.command("stage-edit Second")
        self.workspace.start.assert_called_with("Second", True, None)
        s.poll()
        s.command("ask")
        self.assertEqual(s.requests, 2)
        self.assertIs(s.active, self.old)
        for cmd in ("apply 2", "stage Other", "undo"):
            with self.assertRaises(ValueError):
                s.command(cmd)
        self.job.poll.return_value = 0
        s.poll()
        new = s.staged
        s.command("ask")
        self.assertIs(s.active, self.old)
        with self.assertRaises(ValueError):
            s.command("apply 1")
        s.command("apply 2")
        s.command("ask")
        self.assertIs(s.active, new)
        self.assertFalse(self.old.closed)
        s.command("undo")
        self.assertTrue(new.closed)
        self.assertIs(s.active, self.old)
        s.command("ask")
        self.assertEqual(s.requests, 5)
        self.assertEqual(sorted(self.old.queries + new.queries), list(range(1, s.queries + 1)))

    def test_an_intervening_edit_cannot_switch_or_displace_the_previous_generation(self):
        s = self.session
        s.command("stage Second")
        s.poll()
        s.command("apply 2")
        second = s.active
        self.workspace.shared_digest.assert_not_called()
        s.command("stage-edit Third")
        s.poll()
        obsolete = s.staged
        self.workspace.shared_digest.return_value = "b" * 64
        with self.assertRaisesRegex(ValueError, "workspace changed"):
            s.command("apply 3")
        self.assertTrue(obsolete.closed)
        self.assertIsNone(s.staged)
        self.assertIs(s.active, second)
        self.assertIs(s.previous, self.old)
        s.command("undo")
        self.assertIs(s.active, self.old)

    def test_crash_recovers_without_replaying_the_failed_request(self):
        s = self.session
        s.command("stage Second")
        s.poll()
        s.command("apply 2")
        failed = s.active
        failed.fail = True
        with self.assertRaisesRegex(RuntimeError, "not replayed"):
            s.command("ask")
        self.assertIs(s.active, self.old)
        self.assertTrue(failed.closed)
        self.assertEqual(s.requests, 0)
        s.command("ask")
        self.assertEqual(s.requests, 1)

    def test_reader_extracts_only_the_editable_literal(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp).resolve()
            path = work / live["MAIN"]
            path.parent.mkdir(parents=True)
            original = (ROOT / live["MAIN"]).read_bytes()
            for text in ("Hello!", "X" * 64, live["BASE"]):
                path.write_bytes(original.replace(live["BASE"].encode(), text.encode()))
                self.assertEqual(entry["shared_greeting"](work, ROOT), text.encode())
            for bad in (original + b"//change", original.replace(live["BASE"].encode(), b"X" * 65),
                        original.replace(live["BASE"].encode(), b'unsafe"')):
                path.write_bytes(bad)
                with self.assertRaises(ValueError):
                    entry["shared_greeting"](work, ROOT)
            path.unlink()
            path.symlink_to(ROOT / live["MAIN"])
            with self.assertRaises(OSError):
                entry["shared_greeting"](work, ROOT)

    def test_real_persistent_pipes_reject_stale_replies(self):
        with tempfile.TemporaryDirectory() as tmp:
            program = Path(tmp).resolve() / "worker"
            program.write_text("#!" + sys.executable + "\n"
                               "import os\n"
                               "tag = os.read(0, 8)\n"
                               "os.write(1, tag + b'Hello\\n')\n"
                               "os.read(0, 8)\n"
                               "os.write(1, tag + b'Hello\\n')\n"
                               "os.read(0, 8)\n")
            program.chmod(0o700)
            worker = live["Worker"](program, 1, "Hello", "x", "y")
            try:
                self.assertEqual(worker.query(1), "Hello")
                with self.assertRaises(RuntimeError):
                    worker.query(2)
            finally:
                worker.close()
            self.assertIsNotNone(worker.child.returncode)


if __name__ == "__main__":
    unittest.main()
