"""Offline checks for the instrumented S3 supervisor handoff."""
import copy
import hashlib
import json
import os
from pathlib import Path
import runpy
import subprocess
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT/"apps/live_swap"
MODULE = runpy.run_path(str(ROOT/"xtask/support/self_host/s3_swap.py"))
PROBE = MODULE["probe"]
CHECK = MODULE["check"]
REVIEW = runpy.run_path(str(ROOT/"xtask/support/self_host/s3_swap_review.py"))["verify"]
PROTOCOL = ROOT/"apps/guest_service/supervisor.py"
CHALLENGE = "d7189b935aa242c8bb467416867801fc"


class HandoffTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with patch.dict(PROBE.__globals__, SERVICE=PROTOCOL):
            cls.report = PROBE(FIXTURE, CHALLENGE)

    def test_actual_worker_acknowledges_six_commits_across_exec_and_rollback(self):
        result = self.report
        self.assertEqual(result["challenge"], CHALLENGE)
        self.assertLess(len(json.dumps(result).encode()), 65536)
        self.assertEqual(result["driver_pid"], os.getpid())
        self.assertEqual(result["exit_code"], 0)
        with self.assertRaises(ChildProcessError):
            os.waitpid(result["supervisor_pid"], os.WNOHANG)
        self.assertEqual([r["event"] for r in result["records"]], ["installed"]*3 + [
            "started", "supervisor_swapping", "supervisor_applied",
            "refused", "supervisor_swapping", "supervisor_rolled_back"])
        self.assertEqual(result["records"][-1]["reason"], "successor_failed:RuntimeError")
        self.assertEqual([row["job"]["checkpoint"]["count"] for row in result["transfers"]], [2, 4])
        statuses = [row["result"] for row in result["replies"] if row["op"] == "status"]
        self.assertEqual([r["supervisor"] for r in statuses], ["0.1.0", "0.2.0", "0.2.0", "0.2.0"])
        self.assertEqual([r["services"][0]["step"] for r in statuses], [2, 4, 4, 6])
        self.assertEqual({r["services"][0]["pid"] for r in statuses}, {result["worker_pid"]})
        self.assertEqual([f["step"] for _,f in result["acknowledgements"] if f["op"]=="ack"], list(range(1, 7)))
        self.assertEqual(result["acknowledgements"][-1], [result["worker_pid"], {"op":"eof"}])
        self.assertEqual(result["hashes"]["counter"],
                         hashlib.sha256((FIXTURE/"packages/counter-1.0.0/bin/counter.py").read_bytes()).hexdigest())
        self.assertEqual(result["hashes"]["swapd"], hashlib.sha256((FIXTURE/"swapd.py").read_bytes()).hexdigest())

    def test_reject_relabelled_or_modified_results(self):
        cases = [
            (["exit_code"], False),
            (["role"], "release"),
            (["release_proof"], True),
            (["direct_merge"], True),
            (["acceptance_eligible"], True),
            (["elapsed_ns"], 0),
            (["driver_pid"], self.report["worker_pid"]),
            (["supervisor_pid"], 0),
            (["challenge"], "1"*32),
            (["hashes", "successor"], self.report["hashes"]["broken"]),
            (["hashes", "counter_package"], "0"*64),
            (["records", 3, "generation"], True),
            (["records", 4, "seq"], 6),
            (["records", 5, "supervisor"], "0.1.0"),
            (["records", 5, "timings_ms", "exec_to_healthy"], 10001),
            (["preflight", "retained_sha256"], "1"*64),
            (["preflight", "damaged_sha256"], self.report["hashes"]["broken"]),
            (["records", 6, "code"], "LIVE_SWAP_NOT_INSTALLED"),
            (["records", 8, "reason"], "successor_failed:ValueError"),
            (["records", 7, "workers", "live-swap-counter"], 0),
            (["transfers", 0, "session"], "x"),
            (["transfers", 1, "accept_id"], self.report["transfers"][0]["accept_id"]),
            (["transfers", 1, "job", "work", "challenge"], "0"*32),
            (["transfers", 1, "job", "checkpoint", "count"], 3),
            (["replies", 2, "ok"], False),
            (["replies", 3, "result", "services", 0, "effect_open"], True),
            (["replies", 4, "ok"], True),
            (["replies", 6, "result", "to"], "0.2.0"),
            (["acknowledgements", 1, 1, "state", "count"], True),
            (["acknowledgements", 4, 1, "generation"], 2),
            (["acknowledgements", 6, 1, "step"], 2),
            (["acknowledgements", 7, 0], self.report["pump_pid"]),
        ]
        for path, replacement in cases:
            result = copy.deepcopy(self.report)
            target = result
            for field in path[:-1]:
                target = target[field]
            target[path[-1]] = replacement
            with self.subTest(path=path), self.assertRaises(ValueError):
                CHECK(result)

    def test_host_reconstructs_packages_and_rejects_rewritten_handoff(self):
        with patch.object(subprocess, "Popen") as creation, patch.object(runpy, "run_path") as execute:
            reviewed = REVIEW(self.report, CHALLENGE, os.getpid())
            self.assertEqual(reviewed["commits"], 6)
            self.assertTrue(reviewed["automatic_rollback"])
            self.assertTrue(reviewed["preflight_rejected"])
            self.assertFalse(reviewed["acceptance_eligible"])
            creation.assert_not_called()
            execute.assert_not_called()
        for change in ("state", "request", "worker", "age", "digest", "counter", "pid", "commit"):
            with self.subTest(change=change), self.assertRaises(ValueError):
                result = copy.deepcopy(self.report)
                if change == "state":
                    hand = result["transfers"][1]
                    data = json.loads(hand["state_wire"])
                    data["services"][0]["job"]["step"] += 1
                    hand["state_wire"] = json.dumps(data)
                    hand["state_sha256"] = hashlib.sha256(hand["state_wire"].encode()).hexdigest()
                elif change == "request":
                    result["replies"][4]["id"] = result["replies"][2]["id"]
                elif change == "worker":
                    result["records"][5]["workers"]["live-swap-counter"] += 1
                elif change == "age":
                    result["replies"][3]["result"]["monotonic_ms"] = 0
                elif change == "digest":
                    result["hashes"]["successor_package"] = result["records"][1]["package"]["sha256"] = "1"*64
                elif change == "counter":
                    result["hashes"]["counter"] = "a"*64
                elif change == "pid":
                    result["driver_pid"] += 1
                else:
                    result["acknowledgements"][3][1]["state"]["count"] = True
                REVIEW(result, CHALLENGE, os.getpid())

    def test_a_failed_handoff_cannot_retry_or_leave_its_supervisor_running(self):
        original = subprocess.Popen
        owners = []

        def launch(*args, **kwargs):
            child = original(*args, **kwargs)
            owners.append(child)
            return child

        def reject(*_):
            raise TimeoutError("no progress")

        with patch.dict(PROBE.__globals__, SERVICE=PROTOCOL, transfer=reject), \
                patch.object(subprocess, "Popen", side_effect=launch):
            with self.assertRaisesRegex(TimeoutError, "no progress"):
                PROBE(FIXTURE, "e"*32)
        self.assertEqual(len(owners), 3)  # two comparisons and one live supervisor, no retry
        for child in owners:
            self.assertIsNotNone(child.returncode)
            self.assertTrue(child.stdin.closed)
            with self.assertRaises(ChildProcessError):
                os.waitpid(child.pid, os.WNOHANG)


if __name__ == "__main__":
    unittest.main()
