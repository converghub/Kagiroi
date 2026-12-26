"""Synthetic only. No browser process, guest, network or profile is required."""

import copy
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_windows_chrome_bench as bench


EPOCH = 1797370000000000


def dump(token, work=5000):
    return (f"<!DOCTYPE html>\r\n<html><head><title>Local DOM</title></head><body>"
            f"{token}/86000/{EPOCH + 200000}/2000/{work}</body></html>\r\n")


class WindowsChromeBench(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.chrome = self.root / "chrome.exe"
        self.chrome.write_bytes(b"synthetic launcher")
        self.elf = self.root / "chrome_elf.dll"
        self.elf.write_bytes(b"browser helper")
        self.loader = self.root / "wine64-pie"
        self.loader.write_bytes(b"test loader")
        self.mock(bench, "LOADER", self.loader)
        self.mock(bench, "LOADER_HASH", bench.file_hash(self.loader))
        self.mock(bench, "GUEST_CHROME", self.chrome.resolve())
        self.dll = self.root / "chrome.dll"
        self.dll.write_bytes(b"synthetic library")
        self.build = {**bench.BUILDS[0],
                      "chrome.exe": hashlib.sha256(self.chrome.read_bytes()).hexdigest(),
                      "chrome_elf.dll": bench.file_hash(self.elf),
                      "chrome.dll": hashlib.sha256(self.dll.read_bytes()).hexdigest()}
        self.mock(bench, "BUILDS", (self.build, bench.BUILDS[1]))
        self.mock(sys, "platform", "win32")
        self.mock(bench.platform, "machine", return_value="ARM64")
        self.mock(bench.time, "time_ns", return_value=EPOCH * 1000)
        self.mock(bench.time, "perf_counter_ns", side_effect=iter(range(0, 10**12, 300000000)))
        self.run_mock = self.mock(subprocess, "run", side_effect=self.browser)

    def mock(self, *args, **kwargs):
        mocked = patch.object(*args, **kwargs)
        self.addCleanup(mocked.stop)
        return mocked.start()

    def browser(self, args, *, cwd, stdin, stdout, stderr, timeout, env=None):
        if env:
            self.assertEqual(env["WINELOADER"], str(self.loader))
            self.assertEqual(env["KAGIROI_WSK_HEADLESS"], "1")
            self.assertEqual(env["WINEDLLOVERRIDES"], "winepulse.drv=")
            self.assertEqual(env["WINESERVER"], "/usr/lib/wine/wineserver64")
            self.assertEqual(args[0], str(self.loader))
            args = args[1:]
        binary = str(self.chrome.resolve())
        self.assertEqual(args[0], "Z:" + binary.replace("/", chr(92)) if env else binary)
        self.assertEqual(stdin, subprocess.DEVNULL)
        self.assertEqual(timeout, bench.TIMEOUT)
        self.assertIn("--headless", args)
        self.assertIn("--dump-dom", args)
        self.assertNotIn("--no-sandbox", args)
        profile = str(cwd / "profile")
        if env:
            profile = "Z:" + profile.replace("/", chr(92))
        self.assertIn(f"--user-data-dir={profile}", args)
        uri, token = args[-1].split("#")
        expected = (cwd / "local.html").as_uri()
        self.assertEqual(uri, expected.replace("file://", "file:///Z:") if env else expected)
        self.assertEqual((cwd / "local.html").read_bytes(), bench.PAGE.encode())
        stdout.write(dump(token).encode())
        return subprocess.CompletedProcess(args, 0)

    def pair(self):
        reference = bench.measure(self.chrome, "windows", "cpu-a-8gb-idle")
        with patch.object(sys, "platform", "linux"):
            return reference, bench.measure(self.chrome, "kagiroi", "cpu-a-8gb-idle")

    def test_profiles_are_unique_and_medians_are_diagnostic(self):
        ref, candidate = self.pair()
        runs = {call.kwargs["cwd"] for call in self.run_mock.call_args_list}
        self.assertEqual(len(runs), bench.COUNT * 2)
        self.assertTrue(all(not p.exists() for p in runs))
        for sample in candidate["samples"][1:]:
            sample["dump"] = sample["dump"].replace("/5000<", "/10000<")
        comparison = bench.compare(ref, candidate)
        metrics = comparison["metrics"]
        self.assertEqual(metrics["launch_to_dom_content_loaded"]["windows_median_us"], 202000)
        self.assertEqual(metrics["js_dom_layout"]["kagiroi_over_windows"], 2)
        self.assertEqual(metrics["launch_through_exit"]["windows_median_us"], 300000)
        self.assertIs(comparison["acceptance_eligible"], False)
        self.assertIs(comparison["release_proof"], False)

    def test_versioned_and_adjacent_layouts_and_digest_guards(self):
        subdir = self.root / self.build["version"]
        subdir.mkdir()
        self.assertEqual(bench.check_bundle(self.chrome), self.build)
        self.dll.rename(subdir / self.dll.name)
        self.assertEqual(bench.check_bundle(self.chrome), self.build)
        self.dll.write_bytes(b"bad")
        with self.assertRaisesRegex(ValueError, "chrome.dll"):
            bench.check_bundle(self.chrome)
        (subdir / self.dll.name).unlink()
        with self.assertRaisesRegex(ValueError, "chrome.dll"):
            bench.check_bundle(self.chrome)
        self.chrome.write_bytes(b"bad")
        with self.assertRaisesRegex(ValueError, "chrome.exe"):
            bench.measure(self.chrome, "windows", "test")
        self.run_mock.assert_not_called()

    def test_helper_and_wine_build_must_match_before_start(self):
        with patch.object(sys, "platform", "linux"):
            self.loader.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "Wine loader"):
                bench.measure(self.chrome, "kagiroi", "test")
        self.elf.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "chrome_elf.dll"):
            bench.measure(self.chrome, "windows", "test")
        self.run_mock.assert_not_called()

    def test_no_launch_on_another_host_or_translated_cpu(self):
        with patch.object(sys, "platform", "darwin"), self.assertRaises(ValueError):
            bench.measure(self.chrome, "windows", "test")
        with patch.object(bench.platform, "machine", return_value="AMD64"), self.assertRaises(ValueError):
            bench.measure(self.chrome, "windows", "test")
        self.run_mock.assert_not_called()

    def test_mismatches_replays_bad_dumps_and_timing_errors_fail_closed(self):
        ref, candidate = self.pair()
        sample = candidate["samples"][0]
        for update in ({"platform": "windows"}, {"machine": "other"}, {"cpus": 0}, {"cpus": ref["cpus"] + 1},
                       {"workload": "other"}, {"cpu_arch": "x86_64"}, {"samples": ref["samples"]},
                       {"build": bench.BUILDS[1], "cpu_arch": "x86_64"},
                       {"samples": [sample] * bench.COUNT}, {"samples": candidate["samples"][:-1]},
                       *({"build": {**self.build, k: "bad"}} for k in self.build)):
            with self.subTest(field=list(update)), self.assertRaises(ValueError):
                bench.compare(ref, {**candidate, **update})
        for change in ({"process_us": True}, {"process_us": float("nan")}, {"process_us": 1},
                       {"process_us": bench.TIMEOUT * 1000000}, {"launch_epoch_us": EPOCH + 500000},
                       {"dump": ""}, {"dump": sample["dump"] * 2}, {"dump": dump("a" * 32, 0)},
                       {"dump": sample["dump"] + " " * 4096},
                       {"dump": sample["dump"].replace("86000", "0")}):
            bad = copy.deepcopy(candidate)
            bad["samples"][0].update(change)
            with self.subTest(field=list(change)), self.assertRaises(ValueError):
                bench.compare(ref, bad)

    def test_valid_cli_round_trip_and_no_overwrite(self):
        paths = []
        for system in ("windows", "kagiroi"):
            path = self.root / (system + ".json")
            paths.append(str(path))
            self.mock(sys, "argv", ["bench", "measure", "--platform", system, "--machine", "test",
                                    "--chrome", str(self.chrome), "--out", str(path)])
            with patch.object(sys, "platform", "win32" if system == "windows" else "linux"):
                bench.main()
            original = path.read_bytes()
            with patch.object(sys, "stderr", io.StringIO()), self.assertRaises(SystemExit):
                bench.main()
            self.assertEqual(path.read_bytes(), original)
        self.mock(sys, "argv", ["bench", "compare", *paths])
        output = self.mock(sys, "stdout", io.StringIO())
        bench.main()
        report = json.loads(output.getvalue())
        self.assertEqual(report["metrics"]["js_dom_layout"]["kagiroi_over_windows"], 1)
        self.assertEqual(report["machine"], "test")
        self.assertEqual(report["build"], self.build)

    def test_cli_invalid_pair_prints_no_ratio(self):
        ref, candidate = self.pair()
        a, b = self.root / "win.json", self.root / "guest.json"
        a.write_text(json.dumps(ref), encoding="utf-8")
        b.write_text('{"cpus": 1,' + json.dumps(candidate)[1:], encoding="utf-8")
        self.mock(sys, "argv", ["bench", "compare", str(a), str(b)])
        output = self.mock(sys, "stdout", io.StringIO())
        error = self.mock(sys, "stderr", io.StringIO())
        with self.assertRaises(SystemExit):
            bench.main()
        self.assertIn("duplicate result field", error.getvalue())
        self.assertEqual(output.getvalue(), "")

    def test_timeout_nonzero_or_wrong_nonce_writes_no_report(self):
        path = self.root / "result.json"
        self.mock(sys, "argv", ["bench", "measure", "--platform", "windows", "--machine", "test",
                                "--chrome", str(self.chrome), "--out", str(path)])
        output = self.mock(sys, "stdout", io.StringIO())
        self.mock(sys, "stderr", io.StringIO())

        def stale(*args, **kwargs):
            kwargs["stdout"].write(dump("a" * 32).encode())
            return subprocess.CompletedProcess(args, 0)

        for error in (subprocess.TimeoutExpired("chrome", 60), [subprocess.CompletedProcess([], 1)], stale):
            self.run_mock.side_effect = error
            with self.assertRaises(SystemExit):
                bench.main()
            self.assertFalse(path.exists())
            self.assertEqual(output.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
