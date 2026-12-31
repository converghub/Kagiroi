"""Local protocol tests. Guest and isolated execution are verified separately."""
import copy
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import guest_team as remote
import guest_worker as worker
import guest_learning as learning
import team

SOURCE = """pub const COUNT: u64 = 3;
const SIZES: [u64; 2] = [3, 4];
pub fn select(start: u64, slot: u64) -> impl Iterator<Item = u64> {
    SIZES
        .into_iter()
        .map(move |i| start + slot + i)
}
#[cfg(test)]
mod tests {
    use super::*;
}
"""
SPEC = dict(function="select", argument="slot", examples=[[0, 2], [2, 2], [3, 0], [4, 0]])
JOB = dict(task="task-" + "0" * 64, run="1" * 64, commit="2" * 40,
           source=team.digest(SOURCE), path="src/example.rs", spec=SPEC)


class Protocol(unittest.TestCase):
    def setUp(self):
        self.session = remote.Session(JOB, SOURCE)
        self.test = learning.plan(SOURCE, SPEC)
        self.v1 = worker.first_version(SOURCE, self.test)
        self.v2 = learning.repair(SOURCE, SPEC, self.test, self.test["test"])
        self.repaired = worker.second_version(self.v1, self.v2)
        self.token = "a" * 64
        self.begin = [dict(**JOB, arch="aarch64", supervisor=40),
                      *self.both("ready", source=team.digest(SOURCE)),
                      self.nagi("plan", plan=self.test),
                      *self.both("tests", content=team.digest(self.v1))]
        self.response = [self.nagi("diagnosis", failed=self.test["test"], probe=3, receipt=self.token),
                         self.sora("repair", patch=self.v2, receipt=self.token),
                         *self.both("reviewed", content=team.digest(self.repaired))]
        self.last = [*self.both("finish", passed=True, receipt="b" * 64, content=team.digest(self.repaired)),
                     dict(exited=41, status=0), dict(exited=42, status=0)]

    def nagi(self, phase, **data):
        return dict(pid=41, agent="Nagi", phase=phase, **data)

    def sora(self, phase, **data):
        return dict(pid=42, agent="Sora", phase=phase, **data)

    def both(self, phase, **data):
        return [self.nagi(phase, **data), self.sora(phase, **data)]

    def first(self):
        self.session.first(self.begin)
        self.session.verdicts.append("f" + self.token + self.test["test"])

    def test_cli_hands_the_pair_to_the_guest_and_closes_it(self):
        args = ["guest_team", "--url", "http://127.0.0.1:12345", "--target", "test",
                "--out", "dir", "--spec", "input"]
        data = dict(task=JOB["task"], commit=JOB["commit"], invites=[[], []])
        with patch.object(sys, "argv", args), patch.object(remote, "prepare", return_value=("dir", SPEC)), \
                patch.object(os, "chdir"), patch.object(os, "umask"), patch.object(remote.signal, "signal"), \
                patch.object(team, "handoff", return_value=data), patch.object(team.Team, "join"), \
                patch.object(team.Team, "close", return_value=True) as close, patch.object(remote, "operate") as run:
            self.assertEqual(remote.main(), 0)
        pair = run.call_args.args[1]
        self.assertEqual([p.model for p in pair.members], ["sora", "nagi"])
        close.assert_called_once()

    def test_two_processes_on_host_send_the_actual_three_journals(self):
        # Exercise the real pipe framing and serialization with a temporary
        # local volume. This unit test does not establish guest execution.
        fail = "f" + self.token + self.test["test"]
        passed = "p" + "b" * 64
        with tempfile.TemporaryDirectory() as tmp:
            volume = Path(tmp) / ".kagiroi/guest-team"
            peers = {}
            with patch.object(worker, "JOURNALS", str(volume)), \
                    patch.object(worker.os, "uname", return_value=Mock(machine="aarch64")), \
                    patch("sys.stdin", io.StringIO(fail + "\n" + passed + "\n")), patch("sys.stdout", io.StringIO()):
                worker.run(JOB, SOURCE, peers)
                with self.assertRaises(FileExistsError):
                    worker.run(JOB, SOURCE, peers)
            self.assertFalse(peers)

            def journal(index):
                raw = (volume / ("agents-" + index)).read_bytes()
                return remote.journal.recover(raw, team.digest(JOB["run"] + index))

            self.session.first(journal("1"))
            self.session.verdicts.append(fail)
            self.session.second(journal("2"))
            self.session.verdicts.append(passed)
            self.session.finish(journal("done"))
            self.assertEqual(self.session.proposal, self.repaired)

    def test_rust_module_paths(self):
        for path in ("crate/src/dir/sub.rs", "crate/src/dir/sub/mod.rs"):
            self.assertEqual(remote.test_name(path, "foo"), "dir::sub::tests::foo")
        self.assertEqual(remote.test_name("src/lib.rs", "foo"), "tests::foo")

    def test_only_the_reported_pair_can_finish(self):
        self.first()
        self.assertEqual(self.session.proposal, self.v1)
        self.session.second(self.response)
        self.session.verdicts.append("p" + "b" * 64)
        self.session.finish(self.last)
        self.assertEqual(self.session.proposal, self.repaired)
        self.assertEqual(self.repaired.split("#[cfg(test)]")[1], self.v1.split("#[cfg(test)]")[1])
        for slot, key in [(0, "content"), (1, "pid"), (2, "status"), (3, "exited")]:
            bad = copy.deepcopy(self.last)
            bad[slot][key] = 666
            with self.assertRaises(team.Stop):
                self.session.finish(bad)

    def test_wrong_run_or_same_pid(self):
        for ix, key, value in [(0, "task", "wrong"), (0, "run", "wrong"), (2, "pid", 41),
                               (4, "content", ""), (5, "phase", "old")]:
            rows = copy.deepcopy(self.begin)
            rows[ix][key] = value
            with self.assertRaises(team.Stop):
                remote.Session(JOB, SOURCE).first(rows)

    def test_no_repair_after_pass(self):
        self.session.first(self.begin)
        self.session.verdicts.append("p" + self.token)
        with self.assertRaises(team.Stop):
            self.session.second(self.response)

    def test_receipt_and_patch_are_both_bound(self):
        self.first()
        for slot in [0, 1]:
            altered = copy.deepcopy(self.response)
            altered[slot]["receipt"] = "b" * 64
            with self.assertRaises(team.Stop):
                self.session.second(altered)
        self.response[1]["patch"]["after"] += "extra"
        with self.assertRaises(ValueError):
            self.session.second(self.response)

    def test_two_queued_messages_and_partial_eof(self):
        read, write = os.pipe()
        try:
            worker.send(write, self.test)
            worker.send(write, "ok")
            os.write(write, b"\x00\x00\x00\x10short")
        finally:
            os.close(write)
        try:
            self.assertEqual(worker.receive(read), self.test)
            self.assertEqual(worker.receive(read), "ok")
            with self.assertRaises(ValueError):
                worker.receive(read)
        finally:
            os.close(read)

    def test_status_stream_cannot_type_commands(self):
        line = "f" + self.token + self.test["test"]
        self.assertTrue(list(remote.dawn._feedback([None, line, None, "p" + self.token])))
        for sequence in [[line + "\n"], ["run"], ["p"], ["p" + self.token] * 3, [None] * 1801]:
            with self.assertRaises(remote.dawn.RecordError):
                list(remote.dawn._feedback(sequence))
        with patch("sys.stdin", io.StringIO(line + "\n")):
            self.assertEqual(worker.feedback(self.test["test"]), line)
        with patch("sys.stdin", io.StringIO(line + "\n")), self.assertRaises(ValueError):
            worker.feedback("different_test")

    def test_unrelated_failure_never_triggers_repair(self):
        self.session.first(self.begin)
        pair = Mock(rev=0, path=JOB["path"], latest=dict(fix_id="fix"))
        pair.save_candidate.side_effect = lambda text: setattr(pair, "rev", 1)
        pair.writer.read.return_value = self.v1
        pair.validate.return_value = {"failure_report": {}}
        pair.reader.failed_tests.return_value = ["other::tests::select_matches_examples"]
        with self.assertRaisesRegex(team.Stop, "unrelated_failure"):
            remote.submit(pair, self.session, None)
        self.assertEqual(pair.validate.call_count, 1)


if __name__ == "__main__":
    unittest.main()
