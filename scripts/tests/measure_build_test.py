#!/usr/bin/env python3
"""Regression corpus for the shell-free build measurement entrypoint."""

from __future__ import annotations

import importlib.util
import io
import os
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock


REPO_ROOT = Path(__file__).resolve().parents[2]
MODULE_PATH = REPO_ROOT / "scripts" / "measure_build.py"
SPEC = importlib.util.spec_from_file_location("kagiroi_measure_build", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
measure_build = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(measure_build)


class MeasureBuildContractTests(unittest.TestCase):
    def test_safe_probe_disables_rustup_auto_install(self) -> None:
        with (
            mock.patch.dict(
                measure_build.os.environ,
                {
                    "KAGIROI_REMOTE_OPS_TOKEN_FILE": "/secret/token",
                    "KAGIROI_SYNTHETIC_AUTHORITY": "raw-authority",
                },
            ),
            mock.patch.object(
                measure_build.subprocess,
                "check_output",
                return_value="probe\n",
            ) as check_output,
        ):
            self.assertEqual(measure_build.safe_probe(["rustc", "-Vv"]), "probe")
        probe_env = check_output.call_args.kwargs["env"]
        self.assertEqual(probe_env["RUSTUP_AUTO_INSTALL"], "0")
        self.assertNotIn("KAGIROI_REMOTE_OPS_TOKEN_FILE", probe_env)
        self.assertNotIn("KAGIROI_SYNTHETIC_AUTHORITY", probe_env)

    def test_parse_rejects_non_cargo_executable(self) -> None:
        rejected = (
            ["sh", "-c", "cargo check"],
            ["bash", "-lc", "cargo check"],
            ["python3", "-c", "print('escape')"],
            ["/usr/bin/cargo", "check"],
        )
        for child in rejected:
            with (
                self.subTest(child=child),
                redirect_stderr(io.StringIO()),
                self.assertRaises(SystemExit),
            ):
                measure_build.parse_args(
                    [
                        "--scope",
                        "measure-reject",
                        "--execution-class",
                        "authority-free-local-diagnostic",
                        "--",
                        *child,
                    ]
                )

    def test_sample_identity_changes_only_broker_scope(self) -> None:
        child = [
            "cargo", "+nightly", "test", "--package", "xtask",
            "--profile", "release", "--no-default-features",
            "--features", "feature_a,feature_b", "--features", "feature_c",
            "--target", "aarch64-unknown-linux-gnu",
            "--", "--exact", "sample_identity",
        ]
        with (
            mock.patch.object(
                measure_build, "run_timed", return_value=(0, 0.1)
            ) as run_timed,
            mock.patch.object(measure_build, "safe_probe", return_value="probe"),
            redirect_stdout(io.StringIO()),
        ):
            original_env = dict(os.environ)
            status = measure_build.main(
                [
                    "--scope", "measure-child-identity",
                    "--execution-class", "authority-free-local-diagnostic",
                    "--timeout-secs", "30", "--repeat", "3", "--", *child,
                ]
            )
            self.assertEqual(dict(os.environ), original_env)
        self.assertEqual(status, 0)
        self.assertEqual(run_timed.call_count, 3)
        scopes = {call.args[0][call.args[0].index("--scope") + 1] for call in run_timed.call_args_list}
        self.assertEqual(len(scopes), 3)
        for call in run_timed.call_args_list:
            invocation = list(call.args[0])
            self.assertEqual(invocation[invocation.index("--") + 1:], child)
            scope_index = invocation.index("--scope") + 1
            invocation[scope_index] = "measure-child-identity"
            self.assertEqual(
                invocation,
                measure_build.broker_argv(
                    scope="measure-child-identity",
                    execution_class="authority-free-local-diagnostic",
                    timeout_seconds=30,
                    command=child,
                ),
            )

    def test_the_log_stays_in_out_and_follows_no_link(self) -> None:
        measure_build.validated_log_path("out/measurements/build-check.log").relative_to(REPO_ROOT)
        for rejected in ("/tmp/build.log", "../out/build.log", "docs/build.log",
                         "out/../escape.log", "out/build.json"):
            with self.subTest(path=rejected), self.assertRaises(ValueError):
                measure_build.validated_log_path(rejected)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            out, external, victim = root / "out", root / "external", root / "Cargo.toml"
            out.mkdir()
            external.mkdir()
            victim.write_text("preserve", encoding="utf-8")
            (out / "build.log").symlink_to(victim)
            with mock.patch.object(measure_build, "REPO_ROOT", root):
                validated = measure_build.validated_log_path("out/build.log")
                self.assertEqual(validated, out / "build.log")
                with self.assertRaises(OSError):
                    measure_build.write_log(validated, "replace")
                self.assertEqual(victim.read_text(encoding="utf-8"), "preserve")
                (out / "build.log").unlink()
                out.rmdir()
                out.symlink_to(external, target_is_directory=True)
                with self.assertRaises((OSError, ValueError)):
                    measure_build.write_log(out / "escaped.log", "reject")
            self.assertEqual(list(external.iterdir()), [])

    def test_main_stops_at_first_nonzero_broker_status(self) -> None:
        for first_status in (78, 9, -15):
            for failed_index in (0, 1):
                results = [(0, 0.1)] * failed_index + [(first_status, 0.2)]
                with (
                    self.subTest(status=first_status, failed_index=failed_index),
                    mock.patch.object(
                        measure_build,
                        "run_timed",
                        side_effect=results + [(0, 0.3)] * 3,
                    ) as run_timed,
                    mock.patch.object(
                        measure_build, "safe_probe", return_value="probe"
                    ),
                    redirect_stdout(io.StringIO()) as stdout,
                ):
                    status = measure_build.main(
                        [
                            "--scope", "measure-status",
                            "--execution-class", "authority-free-local-diagnostic",
                            "--repeat", "3", "--", "cargo", "check",
                        ]
                    )
                self.assertEqual(status, first_status)
                self.assertEqual(run_timed.call_count, failed_index + 1)
                run_lines = [
                    line for line in stdout.getvalue().splitlines()
                    if line.startswith("run[")
                ]
                self.assertEqual(len(run_lines), failed_index + 1)
                self.assertIn(f"exit={first_status} ", run_lines[-1])
                self.assertIn("broker_status=nonzero_exit", run_lines[-1])
                self.assertNotIn("broker_status=zero_exit", run_lines[-1])

    def test_stdout_is_self_describing_non_acceptance_evidence(self) -> None:
        with (
            mock.patch.object(measure_build, "run_timed", return_value=(0, 0.1)),
            mock.patch.object(measure_build, "safe_probe", return_value="probe"),
            redirect_stdout(io.StringIO()) as stdout,
        ):
            status = measure_build.main(
                [
                    "--scope",
                    "measure-proof-boundary",
                    "--execution-class",
                    "authority-free-local-diagnostic",
                    "--",
                    "cargo",
                    "check",
                ]
            )
        self.assertEqual(status, 0)
        output = stdout.getvalue()
        self.assertIn("role: diagnostic_fallback\n", output)
        self.assertIn("acceptance_eligible: false\n", output)
        self.assertIn("release_proof: false\n", output)
        self.assertIn("timing_metric: broker_invocation_wall_time\n", output)
        self.assertIn("broker_elapsed_sec=0.10", output)
        self.assertIn("broker_status=zero_exit", output)
        self.assertIn("child_execution=unverified", output)
        self.assertIn("flight_reuse=unverified", output)

    def test_main_preserves_broker_failure_when_log_write_fails(self) -> None:
        with (
            mock.patch.object(measure_build, "run_timed", return_value=(78, 0.1)),
            mock.patch.object(measure_build, "safe_probe", return_value="probe"),
            mock.patch.object(
                measure_build,
                "write_log",
                side_effect=OSError("synthetic log failure"),
            ),
            redirect_stderr(io.StringIO()) as stderr,
        ):
            status = measure_build.main(
                [
                    "--scope",
                    "measure-status-log-failure",
                    "--execution-class",
                    "authority-free-local-diagnostic",
                    "--log",
                    "out/measurements/failure.log",
                    "--",
                    "cargo",
                    "check",
                ]
            )
        self.assertEqual(status, 78)
        self.assertIn("measure_build_log_write_failed", stderr.getvalue())

if __name__ == "__main__":
    unittest.main()
