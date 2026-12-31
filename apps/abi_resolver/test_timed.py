"""Clock-paired measurements, with no guest boots, processes or real clock changes."""

from collections import namedtuple
from contextlib import nullcontext, redirect_stdout
from copy import deepcopy
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import evolve
import journal
import reference
from evolution import experiment, observations, policy, timed, timed_guest, timed_linux, wire
from probe import digest, encode
from test_evolution import output

MACHINE = namedtuple("Machine", "sysname nodename release version machine")
KAGIROI = MACHINE("Linux", "kagiroi", "test", "1", "aarch64")
MODES = [("file", False, False), ("pipe", True, False), ("pipe-fixed", True, True)]
SECOND = 1_000_000_000


class PairedInputs(unittest.TestCase):
    def setUp(self):
        self.rows = [dict(command=name, sha256=digest(name.encode()), stdin=name, args=[],
                          expected={"hidden": True}) for name in ("one", "two")]
        self.frozen = {"policy": policy.initial(), "boot_image": "b" * 64, "runtime": "f" * 64}
        self.cfg = timed.settings("a" * 64, self.rows, {}, self.frozen, all_inputs=True)
        self.events = [{"event": "begin", "trial": experiment.identity(self.cfg), "uname": list(KAGIROI)}]
        self.samples = []
        for case in self.cfg["cases"]:
            for label, _, _ in MODES:
                i = len(self.samples)
                clock = (100 + i) * SECOND
                self.samples.append({"event": "measurement", "index": i, "input": label,
                                     "case": experiment.identity(case), "start": clock + 10,
                                     "finish": clock + 20, "result": output()})
        self.events.extend(self.samples)
        self.events.append({"event": "completed", "count": len(self.samples)})
        self.control = timed.control_settings(self.cfg, self.samples)
        self.refs = [dict({k: item[k] for k in ("case", "input", "start", "finish", "result")},
                          trial=experiment.identity(self.control), repeat=repeat)
                     for item in self.samples for repeat in range(2)]

    def lines(self, refs=None):
        return [f"PAIRED {i // 2} {i % 2} " + encode(row).decode()
                for i, row in enumerate(self.refs if refs is None else refs)]

    def test_sample_journal_rejects_missing_or_exchanged_modes_cases_and_clocks(self):
        self.assertEqual(timed.measurements(self.events, self.cfg), self.samples)
        for change in (dict(input="pipe-fixed"), dict(case=self.samples[3]["case"]), dict(index=True),
                       dict(start=True), dict(start=99 * SECOND), dict(finish=101 * SECOND)):
            bad = deepcopy(self.events)
            bad[2].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                timed.measurements(bad, self.cfg)
        for bad in (self.events[:-1], self.events[:1] + self.events[2:], self.events + [self.events[-1]]):
            with self.assertRaises(ValueError):
                timed.measurements(bad, self.cfg)
        for modes in (["file"], ["pipe", "file", "pipe-fixed"], ["file", "pipe", "pipe"], None):
            bad = dict(self.cfg, inputs=modes)
            for plan in (timed.schedule, observations.clock_plan):
                with self.assertRaises(ValueError):
                    plan(bad)

    def test_matching_results_do_not_excuse_a_mixed_trial_second_or_input(self):
        self.assertEqual(self.control["seconds"], list(range(100, 106)))
        self.assertEqual(set(self.control), {"role", "init", "providers", "run", "cases", "inputs", "seconds"})
        self.assertFalse(any("expected" in case for case in self.control["cases"]))
        for change in (dict(input="file"), dict(case=self.samples[3]["case"]), dict(trial="a" * 64),
                       dict(repeat=0), dict(repeat=True),
                       dict(start=100 * SECOND), dict(finish=101 * SECOND)):
            refs = deepcopy(self.refs)
            refs[3].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                timed.compare(self.lines(refs), self.cfg, self.samples)
        new = dict(self.cfg, run="b" * 64)
        with self.assertRaises(ValueError):
            timed.compare(self.lines(), new, self.samples)
        lines = self.lines()
        for bad in (lines[:-1], lines + lines[:1], lines[:1] + lines[:1] + lines[2:],
                    [" ".join([lines[0], ""])] + lines[1:]):
            with self.assertRaises(ValueError):
                timed.compare(bad, self.cfg, self.samples)

    def test_full_hashes_and_both_repetitions_are_required(self):
        # Different bytes beyond each transported prefix still affect the comparison.
        out, err = b"x" * 4096, b"y" * 1024
        a = output(out + b"a", err + b"a")
        for different in (output(out + b"b", err + b"a"), output(out + b"a", err + b"b"),
                          output(code=1), output(b""), {"error": "TimeoutExpired", "detail": ""}):
            self.samples[1]["result"] = a
            self.refs[2]["result"] = self.refs[3]["result"] = different
            tests = timed.compare(self.lines(), self.cfg, self.samples)
            self.assertFalse(tests[1]["equal_success"])
            self.assertEqual(timed.totals(tests)["strict"], 5)
            self.samples[1]["result"] = different
            if different.get("exit") != 0 or not different["length"]:
                self.assertFalse(timed.compare(self.lines(), self.cfg, self.samples)[1]["equal_success"])
            self.refs[3]["result"] = a
            self.assertFalse(timed.compare(self.lines(), self.cfg, self.samples)[1]["linux_stable_success"])

    def test_end_in_next_second_is_never_a_strict_match(self):
        for target in (self.samples[1], self.refs[2], self.refs[3]):
            with patch.dict(target, finish=102 * SECOND):
                tests = timed.compare(self.lines(), self.cfg, self.samples)
                self.assertTrue(tests[1]["equal_success"])
                self.assertFalse(tests[1]["same_second"])
                self.assertEqual(timed.totals(tests)["strict"], 5)

    def test_linux_payload_and_replay_bind_the_input_schedule_without_results(self):
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp)
            source = work / "payload"
            source.mkdir()
            (source / "guest.py").write_bytes(b"sample driver")
            (source / "trial.json").write_bytes(encode(self.cfg))
            with patch.object(timed.linux, "boot", return_value=self.lines()):
                timed.control(work, self.cfg, self.samples, None, False)
            path = work / "control/payload/trial.json"
            self.assertEqual(path.read_bytes(), encode(self.control))
            with (patch.object(timed.linux, "verify_inputs") as inputs,
                  patch.object(timed.linux, "lines_from", return_value=self.lines())):
                self.assertEqual(timed.control(work, self.cfg, self.samples, None, True), self.lines())
                inputs.assert_called_once_with(work / "control")
                for change in (dict(inputs=self.control["inputs"][::-1]),
                               dict(seconds=self.control["seconds"][::-1]), dict(results=self.samples)):
                    path.write_bytes(encode(dict(self.control, **change)))
                    with self.assertRaisesRegex(ValueError, "modified control inputs"):
                        timed.control(work, self.cfg, self.samples, None, True)

    def test_both_guest_drivers_agree_on_input_flags_with_a_mock_clock(self):
        for all_inputs in (False, True):
            cfg = timed.settings("c" * 64, self.rows, {}, self.frozen, all_inputs=all_inputs)
            modes = MODES if all_inputs else MODES[:1]
            wanted = [(case["command"], pipe, fixed) for case in cfg["cases"] for _, pipe, fixed in modes]
            indexes = [{"system": [], "closure": []} for _ in cfg["cases"]]
            calls = []

            def run(case, paths, plan, *, pipe, fixed_path):
                calls.append((case["command"], pipe, fixed_path))
                return output(b"test" * 1200)  # exercise chunked journal recovery

            stream = io.BytesIO()
            times = [n * SECOND for n in range(100, 100 + len(wanted))]
            with (patch.object(experiment, "files", return_value=(Mock(), indexes)),
                  patch.object(observations, "run", run),
                  patch.object(timed_guest, "read", return_value=encode(cfg)),
                  patch.object(timed_guest, "open", return_value=nullcontext(stream), create=True),
                  patch.object(timed_guest, "os", Mock(uname=lambda: KAGIROI)),
                  patch.object(timed_guest.single, "start_window", side_effect=times),
                  patch.object(timed_guest, "time", Mock(time_ns=Mock(side_effect=[t + 20 for t in times])))):
                timed_guest.main()
            self.assertEqual(calls, wanted)
            events = list(wire.recover(journal.recover(stream.getvalue(), cfg["run"])))
            samples = timed.measurements(events, cfg)
            data = timed.control_settings(cfg, samples)
            if not all_inputs:
                self.assertNotIn("inputs", cfg)
                self.assertNotIn("run", data)
                self.assertTrue(all("input" not in r for r in samples))
            calls.clear()
            clock, text = Mock(CLOCK_REALTIME=0), io.StringIO()
            clock.time_ns.side_effect = [t + offset for t in times for _ in range(2) for offset in (1, 2)]
            machine = KAGIROI._replace(release="6.1.0-50-cloud-arm64", nodename="linux")
            files = {timed_linux.ROOT + "/trial.json": encode(data), "/reference-init": reference.INIT,
                     "/proc/cmdline": b"rdinit=/reference-init"}
            with (patch.object(experiment, "files", return_value=(Mock(), indexes)),
                  patch.object(observations, "run", run),
                  patch.object(timed_linux, "__file__", timed_linux.ROOT + "/guest.py"),
                  patch.object(timed_linux, "os", Mock(uname=lambda: machine, getppid=lambda: 1, geteuid=lambda: 0)),
                  patch.object(timed_linux, "time", clock),
                  patch.object(timed_linux, "read", side_effect=files.__getitem__), redirect_stdout(text)):
                for bad in (dict(data, seconds=data["seconds"][:-1]), dict(data, results=[])):
                    with self.assertRaises(RuntimeError):
                        timed_linux.check_vm(bad)
                for epoch in (0, True, 1 << 33):
                    with self.assertRaises(ValueError):
                        timed_linux.check_vm(dict(data, seconds=[*data["seconds"][:-1], epoch]))
                if all_inputs:
                    with self.assertRaises(ValueError):
                        timed_linux.check_vm(dict(data, run="wrong"))
                timed_linux.main()
            self.assertEqual(calls, [row for row in wanted for _ in range(2)])
            self.assertEqual([c.args for c in clock.clock_settime_ns.call_args_list],
                             [(0, t) for t in times for _ in range(2)])
            tests = timed.compare(text.getvalue().splitlines(), cfg, samples)
            self.assertEqual(timed.totals(tests)["strict"], len(wanted))

    def test_cli_separates_counts_and_fails_for_one_non_strict_pipe(self):
        self.refs[3]["finish"] = 102 * SECOND
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            work = root / "out/review/clock"
            control = work / "control/linux"
            control.mkdir(parents=True)
            (control / "inputs.json").write_text("{}")
            (control / "serial.log").write_text("\n".join(self.lines()))
            catalog = SimpleNamespace(groups={"fresh": self.rows})
            args = ["paired", "fresh", str(work), "--learned", temp, "--all-inputs"]
            with (patch.object(evolve.bundle, "ROOT", root),
                  patch.object(evolve.bundle, "boot_digest", return_value=self.frozen["boot_image"]),
                  patch.object(timed.pack, "implementation", return_value=self.frozen["runtime"]),
                  patch.object(timed.pack, "check_system"),
                  patch.object(evolve, "learned", return_value=self.frozen),
                  patch.object(timed.fixtures, "Catalog", return_value=catalog),
                  patch.object(timed, "sample") as sample,
                  patch.object(timed, "recover", return_value=(self.cfg, {}, self.samples)) as recover,
                  patch.object(timed, "control", return_value=self.lines()),
                  redirect_stdout(io.StringIO())):
                self.assertEqual(evolve.main(args), 1)
                self.assertEqual(evolve.main(args + ["--verify-only"]), 1)
                sample.assert_called_once()
                self.assertTrue(sample.call_args.kwargs["all_inputs"] and recover.call_args.kwargs["all_inputs"])
            report = json.loads((work / "report.json").read_bytes())
            self.assertEqual(report["schema"], "kagiroi.abi_clock_pair.v2")
            self.assertEqual(report["count"], 2)
            self.assertEqual({k: row["strict"] for k, row in report["by_input"].items()},
                             {"file": 2, "pipe": 1, "pipe-fixed": 2})
            self.assertFalse(report["acceptance_eligible"] or report["release_proof"])
            self.assertEqual(report["by_input"]["pipe"]["matched"], 2)

    def test_replay_requires_same_input_selection_at_the_cli(self):
        cfg = timed.settings(self.cfg["run"], self.rows, {}, self.frozen)
        self.assertFalse(evolve.parser().parse_args(["paired", "fresh", "here", "--learned", "dir"]).all_inputs)
        for data, switch in ((cfg, True), (self.cfg, False)):
            with (patch.object(timed, "read_json", return_value=data),
                  self.assertRaisesRegex(ValueError, "changed trial plan")):
                timed.recover(Path("."), SimpleNamespace(providers={}), self.rows, self.frozen, all_inputs=switch)


if __name__ == "__main__":
    unittest.main()
