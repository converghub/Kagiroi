"""Synthetic platform results, including failed Linux observations."""

import struct
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import check_platform as cp
from probe import digest, encode


def sample(n=1, code=0):
    return {"exit": code, "stderr": digest(b""), "stdout": digest(struct.pack("<q", n)), "values": [n]}


class PlatformComparison(unittest.TestCase):
    def test_saved_probes_bind_the_profile_driver_and_linux_bytes(self):
        modes = [["unmodified", None], ["empty", cp.policy.initial()["recipe"]]]
        with tempfile.TemporaryDirectory() as temp, patch.object(cp, "check_sparse"):
            root = Path(temp)
            dest = root / "payload"
            dest.mkdir()
            (root / "linux").mkdir()
            for source in (cp.HERE / "diagnostics/guest.py", cp.HERE / "journal.py",
                           cp.HERE / "probe.py"):
                (dest / source.name).write_bytes(source.read_bytes())
            for key in cp.SOURCES:
                (dest / key).write_bytes(key.encode())
            cfg = {"boot_image": "b" * 64, "run": "a" * 64, "modes": modes,
                   "high_numbers": True, "programs": {k: digest(k.encode()) for k in cp.SOURCES}}
            cp.write_json(dest / "trial.json", cfg)

            def pin():
                files = {"opt/kagiroi/pkg/trial/" + p.name: {"sha256": cp.file_sha(p)}
                         for p in dest.iterdir()}
                (root / "linux/inputs.json").write_bytes(encode({"files": files}))

            def replay():
                return cp.validate_payload(root, cfg["boot_image"], modes, True)

            pin()
            self.assertEqual(replay(), cfg)
            for image, profile, high in [("c" * 64, modes, True), ("b" * 64, modes[:1], True),
                                         ("b" * 64, modes, 1)]:
                with self.assertRaisesRegex(ValueError, "profile"):
                    cp.validate_payload(root, image, profile, high)
            for name in ("higher", "guest.py", "probe.py", "trial.json"):
                path = dest / name
                original = path.read_bytes()
                path.write_bytes(original + b" ")
                pin()
                with self.assertRaises(ValueError):
                    replay()
                path.write_bytes(original)
            with self.assertRaisesRegex(ValueError, "different guest inputs"):
                replay()
            pin()
            (dest / "extra").touch()
            with self.assertRaisesRegex(ValueError, "input set"):
                replay()
            (dest / "extra").unlink()
            (dest / "higher").unlink()
            with self.assertRaisesRegex(ValueError, "input set"):
                replay()

    def score(self, linux, guest, case=("concurrent", 0, 1), *, extra=()):
        cases = (case, ("steady", 0, 1))
        cfg = {"run": "a" * 64, "modes": [["plain", None], ["candidate", "1"]]}
        reference = ["PLATFORM " + encode(["linux", k, value, row]).decode()
                     for (k, value, _), row in zip(cases, (linux, sample()))]
        events = [{"start": cp.experiment.identity(cfg),
                   "uname": ["Linux", "kagiroi", "6.1.0-kagiroi", "#1", "aarch64"]}]
        for label, _ in cfg["modes"]:
            events.extend([[label, *case[:2], guest], [label, "steady", 0, sample()]])
        events.extend(extra)
        with patch.object(cp, "CASES", cases), patch.object(cp, "read_home", return_value=b""), \
                patch.object(cp.journal, "recover", return_value=events), \
                patch.object(cp, "file_sha", return_value="f" * 64):
            return cp.compare(Path("unused"), cfg, reference)

    def test_null_is_not_the_end_of_the_journal(self):
        for extra in ([None], [None, ["stale"]]):
            with self.assertRaisesRegex(ValueError, "guest record count"):
                self.score(sample(), sample(), extra=extra)

    def test_matching_errors_or_failed_references_cannot_pass(self):
        for bad in ({"error": "TimeoutExpired"}, sample(16, 1),
                    dict(sample(), stderr=digest(b"message")), dict(sample(), values=None)):
            for measured in (bad, sample()):
                report = self.score(bad, measured)
                self.assertEqual(report["failed_reference"], [["concurrent", 0]])
                self.assertEqual(report["different"], [["plain", "concurrent", 0],
                                                       ["candidate", "concurrent", 0]])
                self.assertEqual(report["modes"]["candidate"], {"passed": 1, "total": 2})

    def test_bad_measurement_preserves_other_results(self):
        for result in (sample(2), {"error": "FileNotFoundError"}, sample(1, 1)):
            report = self.score(sample(), result)
            self.assertEqual(report["failed_reference"], [])
            self.assertEqual(report["modes"]["plain"], {"passed": 1, "total": 2})
            self.assertEqual(len(report["different"]), 2)
        self.assertEqual(self.score(sample(), sample())["different"], [])

    def test_safe_truncation_still_differs_from_complete_rights_delivery(self):
        def delivery(count, cut, counter, writer):
            # Mixed pipe reader, eventfd, pipe writer with two slots at the eventfd.
            values = [0, -24, count, cut, 4098, 53, counter, writer]
            return dict(sample(), values=values, stdout=digest(struct.pack("<8q", *values)))

        full = delivery(3, 0, 23, 79)
        prefix = delivery(1, 8, 17, 0)
        case = ("higher", 11, 8)
        self.assertIn(case, cp.HIGH_CASES)
        self.assertFalse(self.score(full, full, case)["different"])
        report = self.score(full, prefix, case)
        self.assertFalse(report["failed_reference"])
        self.assertEqual(report["different"], [["plain", "higher", 11], ["candidate", "higher", 11]])

    def test_missing_wakes_and_consumed_nested_edges_are_differences(self):
        for mode, values in [
            (16, [0, 8192, 1, 4159, 41, 73, 0, -9]),
            (17, [0, 8192, -9, -9, -9, -9, 100, 0]),
            (18, [0, 8192, 1, 761, 1, 761, 29, -9]),
            (19, [0, 8192, 1, 761, 1, 761, 29, -9]),
            (20, [0, 8192, 1, 761, 1, 761, 2, -9]),
        ]:
            case = ("higher", mode, 8)
            self.assertIn(case, cp.HIGH_CASES)
            reference = dict(sample(), values=values, stdout=digest(struct.pack("<8q", *values)))
            self.assertFalse(self.score(reference, reference, case)["different"])
            for failure in ({"error": "TimeoutExpired"}, dict(reference, exit=1)):
                report = self.score(reference, failure, case)
                self.assertFalse(report["failed_reference"])
                self.assertEqual(report["different"], [["plain", "higher", mode],
                                                       ["candidate", "higher", mode]])

    def test_child_rights_cannot_succeed_if_parent_reads_the_replacement(self):
        def result(parent):
            values = [0, 8192, 21, 73, 0, parent, 47, -9]
            return dict(sample(), values=values, stdout=digest(struct.pack("<8q", *values)))

        case = ("higher", 21, 8)
        self.assertIn(case, cp.HIGH_CASES)
        self.assertFalse(self.score(result(17), result(17), case)["different"])
        report = self.score(result(17), result(47), case)
        self.assertEqual(report["different"], [["plain", "higher", 21], ["candidate", "higher", 21]])

    def test_high_file_comparison_checks_positions_locks_and_directory_identity(self):
        def packet(words):
            return dict(sample(), values=words, stdout=digest(struct.pack("<8q", *words)))

        for mode, words in [
            (26, [0, 4096, 6, 6, ord("b"), 4, ord("e"), ord("f")]),
            (27, [0, 1, ord("A"), 2, 0, 3, ord("2"), ord("B")]),
            (28, [0, 5000, 1, 0o040000, 4, 4, ord("t"), -2]),
            (29, [0, 29, 0, -11, -11, 0, 0, -9]),
            (30, [0, 30, 0, -11, -11, 0, 0, -9]),
            (31, [0, 31, 0, -11, -11, 80, 0, 0]),
            (32, [0, 32, 80, 5000, 0, -2, 0, 0]),
            (33, [0, 33, 1, 1, 0, -2, 0, 0]),
            (34, [0, 34, 0, -11, -11, 0, 0, -9]),
            (35, [0, 0x200000, -9, -9, -9, 2, -9, 2]),
            (36, [0, 36, 0, -11, -11, 0, 0, -9]),
            (37, [0, -9, 3, -9, -9, -9, 0x200000, 1]),
            (38, [0, 5000, 1, 0o040000, 4, 4, ord("t"), -2]),
            (39, [0, 0x208000, 2, ord("l"), ord("e"), ord("?"), 4, ord("t")]),
            (40, [0, 0x200000, 1, -9, -9, -9, -9, -9]),
            (41, [0, -9, 1, 2, 1, ord("z"), 0, 0x200000]),
            (42, [0, 0x200000, 0x200000, 0x204000, 0x200000, 1, -9, -20]),
        ]:
            case = ("higher", mode, 8)
            self.assertIn(case, cp.HIGH_CASES)
            self.assertNotIn(case, cp.CASES)
            expected = packet(words)
            self.assertFalse(self.score(expected, expected, case)["different"])
            # Preserve a valid digest while changing one observed result.
            for index in range(1, 8):
                with self.subTest(mode=mode, index=index):
                    changed = words.copy()
                    changed[index] ^= 1
                    report = self.score(expected, packet(changed), case)
                    self.assertFalse(report["failed_reference"])
                    self.assertEqual(report["different"], [["plain", "higher", mode],
                                                           ["candidate", "higher", mode]])
            stale = dict(expected, exit=1)
            failed = self.score(stale, stale, case)
            self.assertEqual(failed["failed_reference"], [["higher", mode]])
            self.assertEqual(len(failed["different"]), 2)

    def test_profiles_preserve_all_prior_cases_and_require_distinct_bounds(self):
        self.assertEqual(len(cp.CASES), 95)
        self.assertEqual(cp.CASES[49:57], tuple(("replace", i, 8) for i in range(8)))
        self.assertEqual(cp.CASES[57:], (*(("services", i, 8) for i in range(11)),
                                         ("wakes", 0, 8), ("wakes", 1, 8), ("services", 11, 8),
                                         *(("alone", i, 8) for i in range(6)),
                                         ("services", 12, 8), ("services", 13, 8),
                                         *(("alone", i, 8) for i in range(6, 10)),
                                         *(("reopen_wait", i, 8) for i in range(8)),
                                         *(("affinity", i, 8) for i in range(4))))
        self.assertEqual(len(cp.HIGH_CASES), 49)
        self.assertEqual(cp.HIGH_CASES, (
            *(("higher", i, 8) for i in range(43)),
            *(("highchild", i, 8) for i in range(3)),
            *(("pollmore", i, 8) for i in range(10, 13)),
        ))
        for cases in [cp.CASES, cp.HIGH_CASES]:
            self.assertEqual(len({(name, mode) for name, mode, _ in cases}), len(cases))
            self.assertTrue(all(name in cp.SOURCES for name, *_ in cases))
        self.assertEqual(set(cp.CASES) & set(cp.HIGH_CASES), {("higher", 3, 8), ("higher", 4, 8)})
        modes = [["unmodified", None], ["empty", cp.policy.initial()["recipe"]]]
        self.assertFalse(cp.high_numbers({"modes": modes}))
        self.assertTrue(cp.high_numbers({"high_numbers": True, "modes": modes}))
        with self.assertRaises(ValueError):
            cp.high_numbers({"high_numbers": True, "modes": [*modes, ["learned", "ff"]]})
        with self.assertRaises(ValueError):
            cp.high_numbers({"high_numbers": 1, "modes": modes})

    def test_malformed_data_rejected_on_both_sides(self):
        for bad in (dict(sample(), values=[True]), dict(sample(), exit=False),
                    dict(sample(), values=[1 << 63]), dict(sample(), stdout=digest(b"")), {}):
            with self.assertRaises(ValueError):
                self.score(bad, sample())
            with self.assertRaises(ValueError):
                self.score(sample(), bad)


if __name__ == "__main__":
    unittest.main()
