import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("guest_supervisor", HERE / "supervisor.py")
supervisor = importlib.util.module_from_spec(spec)
spec.loader.exec_module(supervisor)

# This is an external service speaking the public protocol on its own pipes.
WORKER = """
import json, os, signal, sys, time
mode, witness = sys.argv[1:]
r = json.loads(sys.stdin.readline())
frame = {k:r[k] for k in ('protocol','job','generation','step')}
def reply(op, **data):
    print(json.dumps(dict(frame, op=op, **data)), flush=True)
def ack():
    return json.loads(sys.stdin.readline())
def stall():
    while True: time.sleep(0.1)
with open(witness, 'a') as f:
    print(r['generation'], os.getpid(), r['step'], r['checkpoint'], file=f)
if mode == 'after':
    reply('begin_effect')
    assert ack()['op']=='ack'
    with open(witness + '.effect', 'a') as f: f.write('x')
    stall()
elif mode == 'partial':
    sys.stdout.write('{'); sys.stdout.flush(); stall()
elif mode == 'bad':
    frame['generation'] += 1
    reply('finish', value='bad')
elif mode == 'stale':
    frame['step'] += 1
    reply('checkpoint', state='wrong')
elif mode == 'oversize':
    print('a' * 20000, flush=True)
elif r['generation'] == 1:
    reply('checkpoint', state=31)
    a=ack()
    assert a['step']==1 and a['op']=='ack'
    stall()
else:
    assert r['checkpoint']==31
    reply('finish', value=r['checkpoint']+r['input'])
"""


class HandoffTests(unittest.TestCase):
    def exercise(self, mode, work=11, restarts=1):
        with tempfile.TemporaryDirectory() as folder:
            evidence = Path(folder) / "attempts"
            report = supervisor.supervise([sys.executable, "-I", "-S", "-c", WORKER, mode, str(evidence)],
                                          "job-1", work, 1.2, restarts)
            launches = evidence.read_text().splitlines()
            effects = evidence.with_suffix(".effect")
            return report, launches, effects.read_text() if effects.exists() else ""

    def test_lost_service_is_reaped_and_job_continues_from_committed_work(self):
        report, launches, _ = self.exercise("resume")
        self.assertEqual((report["status"], report["result"]), ("done", 42))
        first, second = report["attempts"]
        self.assertEqual((first["end"], first["wait_status"], second["start_step"]),
                         ("deadline", -signal.SIGKILL, 1))
        self.assertEqual(first["signal_sent"], int(signal.SIGKILL))
        self.assertNotEqual(first["pid"], second["pid"])
        self.assertEqual(launches, [f"1 {first['pid']} 0 None", f"2 {second['pid']} 1 31"])
        with self.assertRaises(ChildProcessError):
            os.waitpid(first["pid"], os.WNOHANG)

    def test_missing_reply_after_effect_does_not_issue_another_effect(self):
        report, launches, effects = self.exercise("after")
        self.assertEqual((report["status"], len(launches), effects), ("outcome_unknown", 1, "x"))
        self.assertNotIn("result", report)

    def test_unterminated_reply_exhausts_a_finite_budget(self):
        report, launches, _ = self.exercise("partial")
        self.assertEqual((report["status"], len(launches)), ("exhausted", 2))
        self.assertTrue(all(a["end"] == "deadline" for a in report["attempts"]))

    def test_foreign_or_oversized_frames_never_publish(self):
        for mode in ("bad", "stale", "oversize"):
            with self.subTest(mode=mode):
                report, launches, _ = self.exercise(mode)
                self.assertEqual((report["status"], len(launches), report["step"]), ("refused",1,0))
                self.assertNotIn("result", report)

    def test_resume_must_fit_and_invalid_json_values_are_refused(self):
        job = supervisor.Job("job", "x" * 9500)
        candidate = job.frame(1, "checkpoint", state="b" * 9500)
        with self.assertRaises(supervisor.ProtocolError):
            job.accept(1, candidate)
        self.assertEqual((job.step, job.checkpoint), (0, None))
        with self.assertRaises(supervisor.ProtocolError):
            supervisor.decode(b'{"v":NaN}')

    def test_an_inherited_output_writer_blocks_handoff_after_the_child_is_reaped(self):
        read, write = os.pipe()
        try:
            child = subprocess.Popen([sys.executable, "-I", "-S", "-c", "import time;time.sleep(10)"],
                                     stdin=subprocess.PIPE, stdout=write)
            child.stdout = os.fdopen(read, "rb", buffering=0)
            record = {}
            with self.assertRaises(supervisor.WorkerLost):
                supervisor.stop_worker(child, 2.0, False, record)
            self.assertEqual((record["signal_sent"], record["wait_status"]), (9, -9))
        finally:
            os.close(write)

    def test_command_indexes_real_files(self):
        with tempfile.TemporaryDirectory() as folder:
            files = []
            chain = bytes(32)
            for i, data in enumerate((b"first", b"second")):
                path = Path(folder) / str(i)
                path.write_bytes(data)
                files.append(str(path))
                chain = hashlib.sha256(chain + hashlib.sha256(data).digest()).digest()
            cli = [sys.executable, str(HERE / "supervisor.py"), "--job", "files",
                   "--input", "-", "--", sys.executable, str(HERE / "file_index.py")]
            result = subprocess.run(cli, input=json.dumps(files), text=True,
                                    capture_output=True, timeout=8, check=True)
            report = json.loads(result.stdout)
            self.assertEqual(report["result"], dict(files=2, sha256=chain.hex()))
            self.assertEqual((report["status"], report["step"]), ("done", 2))


if __name__ == "__main__":
    unittest.main()
