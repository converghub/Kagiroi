"""Exercise the two real Mac filesystems."""
import base64
from concurrent.futures import ThreadPoolExecutor
import errno
import hashlib
import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / (name + ".py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


fixed = load("kagiroi_fixed_task_storage")
journal = load("kagiroi_task_checkpoint")
TASK = "task-" + "1" * 64


def checkpoint(i):
    data = ("measurement-%d" % i).encode()
    return dict(task_id=TASK, source_commit="2" * 40, input_sha256="3" * 64,
                purpose="Identify the booted build", boot_id="boot-1", attempt_id="test-1",
                grant_epoch=1, last_result="build_id_missing", next_action="read_image_id",
                pending_operation=None, artifact={"bytes": len(data),
                "sha256": hashlib.sha256(data).hexdigest(), "content_b64": base64.b64encode(data).decode()})


class JournalTests(unittest.TestCase):
    def test_saved_question_distinguishes_pending_and_completed_advice(self):
        question = {"expected_build_sha256": "a" * 64, "observed_build_sha256": None}
        consult = {"operation_id": "rop-" + "0" * 64, "request_id": "再起動後の照会",
                   "input_sha256": "b" * 64, "provider": "consult_codex",
                   "request_boot_id": "1" * 64, "request_attempt_id": "2" * 32,
                   "local_fixture": None, "advice": None, "question": question}
        self.assertTrue(journal.valid_consultation(consult))
        self.assertFalse(journal.valid_consultation(dict(consult, question=dict(
            question, observed_build_sha256=question["expected_build_sha256"]))))
        self.assertFalse(journal.valid_consultation(dict(consult, local_fixture=False)))
        completed = dict(consult, local_fixture=True, advice={
            "session_id": "12345678-abcd-abcd-abcd-12345678abcd", "hypothesis": "古い版",
            "measurement": "read_boot_image_id", "expected_result": "版が異なる", "uncertainty": "表示"})
        self.assertTrue(journal.valid_consultation(completed))
        del completed["question"]
        self.assertTrue(journal.valid_consultation(completed))
        self.assertFalse(journal.valid_consultation(dict(completed, request_id="bad\nkey")))

    def test_corruption_partial_publication_and_unknown_hold(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            first = journal.access(directory, TASK, record=checkpoint(1), expected=0)
            write = journal.write_all

            def interrupt(fd, data, at):
                if data.startswith(journal.MAGIC):
                    raise InterruptedError()
                write(fd, data, at)

            with patch.object(journal, "write_all", interrupt), self.assertRaises(InterruptedError):
                journal.access(directory, TASK, record=checkpoint(2), expected=1)
            self.assertEqual(journal.access(directory, TASK), first)
            rec = checkpoint(3)
            rec["pending_operation"] = "rop-123"
            journal.access(directory, TASK, record=rec, expected=1)
            with self.assertRaisesRegex(ValueError, "pending_operation_held"):
                journal.access(directory, TASK, record=checkpoint(4), expected=2)
            with (directory / TASK).open("r+b") as stream:
                stream.seek(journal.SLOT_BYTES + journal.HEADER_BYTES)
                stream.write(b"!")
            self.assertEqual(journal.access(directory, TASK), first)

    def test_invalid_artifact_and_changed_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            rec = checkpoint(1)
            rec["artifact"]["sha256"] = "a" * 64
            with self.assertRaisesRegex(ValueError, "artifact_mismatch"):
                journal.access(temp, TASK, record=rec, expected=0)
            journal.access(temp, TASK, record=checkpoint(1), expected=0)
            rec = checkpoint(2)
            rec["input_sha256"] = "f" * 64
            with self.assertRaisesRegex(ValueError, "input_changed"):
                journal.access(temp, TASK, record=rec, expected=1)


class RecoveryTests(unittest.TestCase):
    def test_progress_heartbeat_fencing_and_bounds(self):
        decide = load("kagiroi_task_recovery").decide
        record = checkpoint(1)
        record["pending_operation"] = "consult-1"
        saved = dict(record=record, generation=2, checkpoint_sha256="e"*64)
        sample = dict(at_ms=0, work_sequence=1, guest="responding", qemu="running", writer="running")
        observation = dict(task_id=TASK, boot_id="boot-1", attempt_id="test-1", generation=2,
                           stall_ms=1000, grace_ms=100, recoveries=0, max_recoveries=1,
                           subject="codex_cli", time_limit_ms=4000, samples=[sample,dict(sample,at_ms=1800)])
        def action(**changes):
            observation["samples"][-1] = dict(sample, at_ms=1800, **changes)
            result = decide(saved,observation)
            self.assertEqual(result["external_call"],"reconcile_existing")
            return result["action"]
        self.assertEqual(action(work_sequence=2),"continue_observing")
        self.assertEqual(action(),"confirm_process_stop")
        self.assertEqual(action(writer="reaped"),"restart_codex_cli")
        observation["subject"]="diagnosticsos"
        self.assertEqual(action(writer="reaped"),"restart_diagnosticsos")
        self.assertEqual(action(guest="unresponsive"),"fence_and_reap_owned_vm")
        self.assertEqual(action(guest="unresponsive",qemu="reaped",writer="reaped"),"boot_known_good_image")
        self.assertEqual(action(guest="unknown"),"quarantine_until_reconciled")
        observation["recoveries"]=1
        self.assertEqual(action(writer="reaped"),"stop_at_recovery_limit")
        observation["boot_id"]="other"
        with self.assertRaisesRegex(ValueError,"checkpoint_mismatch"):
            action()


@unittest.skipUnless(sys.platform == "darwin", "needs Mac disk images")
class PhysicalVolumeTests(unittest.TestCase):
    def test_repeated_full_work_volume_and_competing_writers(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve() / "bounded"
            budget = 25 * fixed.MIB
            fixed.create(root, budget, 8 * fixed.MIB)
            attached = fixed.attach(root)
            work = Path(attached["images"]["work"]["mount_point"])
            try:
                with self.assertRaisesRegex(ValueError, "outside_volume"):
                    fixed.require_area(work, root)
                fixed.checkpoint(root, TASK, checkpoint(0), 0)
                def compete(i):
                    try:
                        fixed.checkpoint(root, TASK, checkpoint(i), 1)
                        return "committed"
                    except ValueError as error:
                        return str(error)
                with ThreadPoolExecutor(max_workers=2) as pool:
                    self.assertCountEqual(pool.map(compete, (1, 2)),
                                          ["committed", "checkpoint_generation_conflict"])
                def sample():
                    report = fixed.inspect(root)
                    files = sum(len(fs) for volume in report["images"].values()
                                for _, _, fs in os.walk(volume["mount_point"]))
                    return report["allocated_block_sum_bytes"], files + len(list(root.iterdir()))
                retained, count = sample()
                for i in range(2):
                    scratch = work / "tmp" / "fill"
                    with scratch.open("xb", buffering=0) as stream:
                        with self.assertRaises(OSError) as raised:
                            while True:
                                stream.write(bytes(65536))
                        self.assertEqual(raised.exception.errno, errno.ENOSPC)
                    peak, _ = sample()
                    saved = fixed.checkpoint(root, TASK, checkpoint(i + 3), i + 2)
                    scratch.unlink()
                    self.assertEqual(fixed.checkpoint(root, TASK), saved)
                    after, after_files = sample()
                    self.assertLessEqual(peak, budget)
                    self.assertLessEqual(after, retained)
                    self.assertEqual(after_files, count)
            finally:
                fixed.detach(root)


if __name__ == "__main__":
    unittest.main()
