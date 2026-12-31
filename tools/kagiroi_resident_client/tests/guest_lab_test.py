"""Offline receipt replay tests, including the real checker child. No model download."""
from contextlib import redirect_stdout
from copy import deepcopy
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(HERE))
import guest_lab as lab
import lab_guest as guest
from lab_runtime import Child, fingerprint

RUN = "a" * 64
SPEC = dict(run=RUN, plan=dict(files={"time.py": "def step(n):\n    return n\n"}, queue=[
    dict(id="next", edits=[dict(file="time.py", function="step", request="increase by one")],
         cases=[dict(file="time.py", function="step", args=[2], expected=3)])]))


class Model:
    def __init__(self, name, pid):
        self.pid, self.name = pid, name

    def chat(self, system, question):
        return self.encode(system + question)

    def encode(self, value):
        return list(value.encode())

    def decode(self, value):
        return bytes(value).decode()

    def ask(self, system, question, limit, prefix=""):
        ids = self.chat(system, question) + self.encode(prefix)
        text = ("def step(n):\n    return n - 1" if self.name == "smol"
                else "    return n + 1\n" + chr(96) * 3)
        return dict(model=self.name, pid=self.pid, input=fingerprint(ids), tokens=len(ids),
                    limit=limit, generated=self.encode(text), answer=text)


class Offline(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        for context in (patch.object(guest, "HOME", root.name), patch.object(guest.time, "sleep"),
                        redirect_stdout(io.StringIO())):
            context.__enter__()
            self.addCleanup(context.__exit__, None, None, None)
        checker = Child(guest.serve_checks, [])
        self.addCleanup(checker.close)
        checker.ready()
        self.actors = dict(checker=checker, smol=Model("smol", checker.pid + 10),
                           qwen=Model("qwen", checker.pid + 11))

    def exercise(self):
        # Synthetic models and architecture, real OS pipes and checker child.
        with patch.object(guest.os, "uname") as uname:
            uname.return_value.machine = "aarch64"
            report = guest.workshop(RUN, SPEC["plan"], self.actors)
        report["exits"] = [report["pids"][k] for k in reversed(guest.NAMES)]
        self.raw = (self.root / RUN / "saved-0").read_bytes()
        return report

    def replay(self, report, spec=SPEC):
        def read(tag):
            return guest.read_receipt(lab.journal.recover(self.raw, tag))
        return lab.replay(spec, report, self.actors, read)

    def test_live_checker_and_offline_replay(self):
        report = self.exercise()
        self.assertEqual([r["ok"] for r in self.replay(report)], [0, 0, 1])
        self.assertNotEqual(report["pids"]["checker"], os.getpid())
        self.assertTrue(lab.collaboration(report["events"])[0]["repaired"])

    def test_other_task_pid_model_prompt_or_suite_cannot_replay(self):
        report = self.exercise()
        for kind, key, value in (("inference", "pid", 0), ("inference", "model", "qwen"),
                                 ("inference", "input", "b" * 64), ("checker", "request", "c" * 64),
                                 ("check", "suite", "d" * 64), ("edit", "accepted", 1),
                                 ("inference", "generated", [1]), ("edit", "code", "unrelated")):
            changed = deepcopy(report)
            next(e for e in changed["events"] if e["kind"] == kind)[key] = value
            with self.subTest(kind=kind, key=key), self.assertRaises(ValueError):
                self.replay(changed)
        with self.assertRaises(ValueError):
            self.replay(report, dict(SPEC, run="1" * 64))

    def test_checkpoints_and_exits_are_mandatory(self):
        report = self.exercise()
        for change in (lambda r: r["events"].pop(), lambda r: r["events"].append({}),
                       lambda r: r["exits"].pop(), lambda r: r.update(supervisor=r["pids"]["smol"]),
                       lambda r: r.update(machine="arm64"),
                       lambda r: r["result"].update(completed=True)):
            other = deepcopy(report)
            change(other)
            with self.assertRaises(ValueError):
                self.replay(other)
        self.raw = self.raw[:-4096]
        with self.assertRaises(ValueError):
            self.replay(report)

    def test_exact_serialization(self):
        name = self.root / "record"
        value = dict(answer="日本語" * 1000)
        guest.receipt(name, RUN, value)
        rows = lab.journal.recover(name.read_bytes(), RUN)
        self.assertEqual(guest.read_receipt(rows), value)
        for broken in (rows[1:], [], ["7B7D"], ["20"] + rows):
            with self.assertRaises(ValueError):
                guest.read_receipt(broken)
        with self.assertRaises(FileExistsError):
            guest.receipt(name, RUN, value)

    def test_console_uses_same_actors_until_quit(self):
        (self.root / "later.json").write_bytes(lab.encoded(
            dict(SPEC["plan"]["queue"][0], id="second")))
        data = io.StringIO("ask hello\nrun\nnext ../unknown\nnext later\nshow time.py\nquit\n")
        summary = guest.console(RUN, SPEC["plan"], self.actors, data)
        self.assertTrue(summary["result"]["passed"])
        self.assertEqual(len(summary["outcomes"]), 2)
        self.assertEqual(summary["pids"]["qwen"], self.actors["qwen"].pid)
        self.assertIn("n + 1", summary["result"]["files"]["time.py"])

    def test_no_collaboration_claim_for_already_correct_source(self):
        spec = deepcopy(SPEC)
        spec["plan"]["queue"][0]["cases"][0]["expected"] = 2
        row = guest.workshop(RUN, spec["plan"], self.actors)
        status = lab.collaboration(row["events"])[0]
        self.assertTrue(status["correct_at_start"])
        self.assertFalse(status["repaired"])
        self.assertEqual(status["authors"], [])

    def test_size_and_order_guards(self):
        team = guest.Workshop(RUN, str(self.root), self.actors)
        team.budget = 2
        with self.assertRaises(ValueError):
            team.emit("check", message="too large")
        with self.assertRaises(ValueError):
            lab.collaboration([dict(kind="job", id="a", suite="1"),
                               dict(kind="check", suite="2", attempt=0)])

    def test_command_has_no_host_verdict_or_answers(self):
        inputs = [v["text"] for v in lab.script()["steps"] if v["op"] == "text"]
        # The search of the desktop takes a line of the terminal behind ">".
        self.assertEqual(inputs, [">run python3.11 -I -S -B -u /opt/kagiroi/pkg/trial/guest.py"])


if __name__ == "__main__":
    unittest.main()
