#!/usr/bin/env python3
"""Tests of scripts/kagiroi_process_identity.py, the shared native process
birth identity that the native owner readers load instead of the bash custody
helper.

The birth corpus and the transient corpus are the same fixtures the Rust
broker (`tools/kagiroi_broker/src/hostproc.rs`) reads, so the token and the
judgement stay one contract.  The bash custody helper this module was
extracted from was removed at the standard-entry switch; no reader may load
it again.

Diagnostic only: acceptance_eligible=false, release_proof=false.
"""

from __future__ import annotations

import importlib.util
import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from typing import Any, Tuple
from unittest import mock

TEST_PATH = os.path.abspath(__file__)
REPO_ROOT = Path(os.path.realpath(os.path.join(os.path.dirname(TEST_PATH), "..", "..")))
MODULE_PATH = REPO_ROOT / "scripts" / "kagiroi_process_identity.py"
DARWIN_CORPUS_PATH = REPO_ROOT / "scripts/tests/fixtures/process-birth-identity-darwin-v1.json"
TRANSIENT_CORPUS_PATH = (
    REPO_ROOT / "scripts/tests/fixtures/process-observation-transient-darwin-v1.json"
)


def load(name: str, path: Path) -> Any:
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


IDENTITY = load("kagiroi_process_identity", MODULE_PATH)


def run_cli(path: Path, *args: str) -> Tuple[int, bytes]:
    result = subprocess.run(
        ["/usr/bin/python3", "-I", "-S", str(path), *args],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"},
        check=False,
    )
    return result.returncode, result.stdout


class ResponseTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform in ("darwin", "linux"), "native birth sources")
    def test_cli_match_roundtrip_uses_the_exact_birth_token(self) -> None:
        """The live process-identity -> process-matches roundtrip of the module."""
        child = subprocess.Popen(
            ["/bin/sleep", "30"], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL
        )
        try:
            code, payload = run_cli(MODULE_PATH, "process-identity", "--pid", str(child.pid))
            self.assertEqual(code, 0)
            observed = json.loads(payload)
            self.assertEqual(observed["status"], "observed")
            token = observed["start_token"]
            self.assertRegex(token, r"\Asha256:[0-9a-f]{64}\Z")

            def match(start_token: str) -> Tuple[int, dict]:
                code, payload = run_cli(
                    MODULE_PATH, "process-matches", "--pid", str(child.pid),
                    "--start-token", start_token,
                )
                return code, json.loads(payload)

            code, value = match(token)
            self.assertEqual((code, value["status"], value["matched"]), (0, "matched", True))
            self.assertEqual(value["observed_start_token"], token)
            self.assertFalse(value["acceptance_eligible"])
            flipped = token[:-1] + ("0" if token[-1] != "0" else "1")
            code, value = match(flipped)
            self.assertEqual(
                (code, value["status"], value["blocking_reason"], value["matched"]),
                (75, "stale", "process_identity_reused", False),
            )
            self.assertEqual(value["observed_start_token"], token)
            for malformed in (token.upper(), token[7:], "sha256:" + "g" * 64):
                code, value = match(malformed)
                self.assertEqual(
                    (code, value["status"], value["blocking_reason"]),
                    (78, "rejected", "invalid_start_token"),
                    malformed,
                )
            child.kill()
            child.wait()
            code, value = match(token)
            self.assertEqual((code, value["status"], value["matched"]), (75, "stale", False))
            self.assertIn(value["blocking_reason"], ("process_proven_dead", "process_identity_reused",
                                                     "process_terminal_state"))
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()

    @unittest.skipUnless(sys.platform in ("darwin", "linux"), "native birth sources")
    def test_live_identity_and_unavailable_shapes(self) -> None:
        value, code = IDENTITY.process_identity_response(os.getpid())
        self.assertEqual(code, 0)
        self.assertEqual(value["status"], "observed")
        self.assertEqual(value["schema"], "kagiroi.build_process_custodian.process_identity.v1")
        self.assertEqual(value["contract"], "BuildProcessCustodianV1.ProcessIdentityV1")
        self.assertFalse(value["acceptance_eligible"])
        self.assertFalse(value["release_proof"])
        self.assertNotIn("terminal_state", value)
        value, code = IDENTITY.process_identity_response(0)
        self.assertEqual((value["blocking_reason"], code), ("invalid_pid", 78))
        with mock.patch.object(IDENTITY.sys, "platform", "plan9"):
            value, code = IDENTITY.process_identity_response(os.getpid())
        self.assertEqual((value["status"], value["blocking_reason"], code),
                         ("unavailable", "unsupported_platform", 78))

class DarwinCorpusTests(unittest.TestCase):
    def test_darwin_birth_corpus_is_shared_with_the_rust_broker(self) -> None:
        corpus = json.loads(DARWIN_CORPUS_PATH.read_text(encoding="utf-8"))
        self.assertEqual(corpus["schema"], "kagiroi.build_process_custodian.darwin_birth_corpus.v1")
        self.assertGreaterEqual(len(corpus["cases"]), 30)
        keys = ("start_token", "process_group_id", "session_id", "parent_pid", "terminal_state")
        for case in corpus["cases"]:
            pid = case["pid"]
            with self.subTest(case=case["name"]):
                birth = IDENTITY.darwin_birth_from_snapshots(pid, case["before"], case["after"])
                observation = None if birth is None else {"pid": pid, **dict(zip(keys, birth))}
                expected = case["expected"]
                self.assertEqual(observation, None if expected is None else {"pid": pid, **expected})
                for matching in case["matches"]:
                    classifier = mock.Mock(return_value=("corpus_unavailable", 99))
                    with mock.patch.object(
                        IDENTITY, "process_observation", return_value=observation
                    ), mock.patch.object(IDENTITY, "classify_unavailable_process", classifier):
                        value, exit_code = IDENTITY.process_match_response(
                            pid, matching["start_token"]
                        )
                    if matching["status"] == "unavailable":
                        classifier.assert_called_once_with(pid)
                        self.assertEqual(exit_code, 99)
                        continue
                    classifier.assert_not_called()
                    self.assertEqual(exit_code, matching["exit_code"])
                    self.assertEqual(value["status"], matching["status"])
                    self.assertEqual(value["blocking_reason"], matching["blocking_reason"])

    def test_darwin_transient_shape_corpus_is_shared_with_the_rust_broker(self) -> None:
        transient = json.loads(TRANSIENT_CORPUS_PATH.read_text(encoding="utf-8"))
        self.assertEqual(
            transient["schema"], "kagiroi.build_process_custodian.darwin_transient_corpus.v1"
        )
        base = json.loads(DARWIN_CORPUS_PATH.read_text(encoding="utf-8"))
        expected = transient["base_cases"]
        self.assertEqual(set(expected), {case["name"] for case in base["cases"]})
        cases = [(case, expected[case["name"]]) for case in base["cases"]]
        cases += [(case, case["transient"]) for case in transient["cases"]]
        self.assertIn(True, [value for _, value in cases])
        self.assertIn(False, [value for _, value in cases])
        for case, value in cases:
            with self.subTest(case=case["name"]):
                self.assertEqual(
                    IDENTITY.darwin_transient_disagreement(case["pid"], case["before"], case["after"]),
                    value,
                )


if __name__ == "__main__":
    unittest.main()
