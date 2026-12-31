"""Synthetic tests for the learner and verifier. No ELF, corpus or Lean invocation."""

import copy
import io
import itertools
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import admission, experiment, observations, pack, policy, single, wire
from evolution.transcript import Replay
from probe import digest, encode, fingerprint
from resolve import Depot


def output(stdout=b"ok\n", stderr=b"", code=0, *, probe=False):
    values = dict(exit=code, length=len(stdout), stdout=digest(stdout), stderr=digest(stderr),
                  diagnostic=stderr[:320].decode("utf-8", "replace"))
    if probe:
        return dict(values, sample=stdout.decode("ascii"))
    return dict(values, prefix=stdout[:observations.PREFIX].hex(), stderr_length=len(stderr),
                stderr_prefix=stderr[:observations.ERR_PREFIX].hex())


def receipt(source):
    """Protocol fixture only. The corresponding compiler outputs do not exist."""
    return {"tools": admission.FILES, "source": digest(source), "exit": 0,
            "stdout": digest(admission.CLEAN), "stderr": digest(b""), "olean": digest(b"synthetic"),
            "replay": {"exit": 0, "stdout": digest(admission.REPLAY), "stderr": digest(b"")}}


class Trial:
    """In-memory guest. Availability depends on imports and optional test faults."""

    def __init__(self, *requirements, primary=None, prefix="sample"):
        self.requirements = requirements
        self.indexes = []
        cases = []
        for i, level in enumerate(requirements):
            direct = ["dep.so"] if level == "direct" else []
            closure = ["dep.so"] if level in ("direct", "closure") else []
            self.indexes.append(dict(system=[], direct=direct, closure=closure))
            cases.append({"command": prefix + str(i), "expected": fingerprint(output())})
        self.config = {"role": "learn", "cases": cases,
                       "primary": len(cases) if primary is None else primary,
                       "reference": {k: "[]\n" for k in experiment.PRIMITIVES}}
        self.changes = {}
        self.reject = set()
        self.events = []
        self.home = b""

    def expect(self, event):
        if event["event"] in ("sweep", "control-repeat"):
            self.label = event.get("label", "control-repeat")
        if event["event"] == "offer":
            self.family = event["family"]
        self.events.extend(wire.packets(event))

    def measure(self, request, case, providers, plan, pipe, trace, test, fixed_path):
        i = request["index"]
        if test:
            result = output(b"[]\n", probe=True)
        elif self.requirements[i] == "system" or "dep.so" in providers:
            result = output()
        else:
            msg = (case["command"] + ": error while loading shared libraries: dep.so: "
                   "cannot open shared object file: No such file or directory\n")
            result = output(b"", msg.encode(), 127)
        result = self.changes.get((self.label, i), result)
        self.expect({"event": "measurement", **request, "result": result})
        return result

    def prove(self, source, transcript):
        proof = receipt(source)
        if self.family in self.reject:
            proof.update(exit=1, failure="rejected by synthetic checker")
        self.expect({"event": "proof", "transcript": transcript, "receipt": proof})
        return proof

    def publish(self, plan):
        self.home = encode({"trial": experiment.identity(self.config), "policy": plan})
        self.expect({"event": "published", "value": digest(self.home)})

    def run(self):
        self.expect({"event": "begin", "trial": experiment.identity(self.config),
                     "uname": ["Linux", "kagiroi", "6.1.0-kagiroi", "#1", "aarch64"]})
        if self.config["role"] == "learn":
            self.expect({"event": "tools", "inventory": admission.FILES})
        plan = experiment.run(self, self.config, self.indexes)
        self.expect({"event": "completed", "plan": plan})
        return self.replay(self.events, self.home)

    def replay(self, events, home):
        verifier = Replay(events, self.config, home)
        plan = experiment.run(verifier, self.config, self.indexes)
        verifier.finish(plan)
        return verifier


class TrainingTests(unittest.TestCase):
    def test_generalizes_across_renames_and_recomputes_after_each_step(self):
        plans = []
        for prefix in ("before-", "unrelated-"):
            trial = Trial("direct", "closure", "system", prefix=prefix)
            report = trial.run()
            self.assertIn("published", report.boundaries)
            self.assertEqual(report.boundaries["confirmed-applications"]["indices"], [0, 1])
            self.assertEqual([c["indices"] for c in report.controls], [[0], [1]])
            self.assertEqual([c["plan"]["mode"] for c in report.controls], ["system", "direct"])
            self.assertEqual([s["label"] for s in report.sweeps],
                             ["system", "start", "candidate", "replay", "candidate", "replay",
                              "frozen", "pipe", "pipe-fixed"])
            for sweep in report.sweeps:
                count = 3 if sweep["pipe"] else 3 + len(experiment.PRIMITIVES)
                self.assertEqual(len(sweep["results"]), count)
            self.assertEqual(len(report.proofs), 2)
            for _, source, _ in report.proofs:
                self.assertNotIn(prefix.encode(), source)
            plans.append([step["decision"]["plan"] for step in report.steps])
        self.assertEqual(plans[0], plans[1])
        self.assertEqual([p["mode"] for p in plans[0]], ["direct", "closure"])

    def test_proof_failure_rolls_back_before_next_candidate(self):
        trial = Trial("direct", "closure")
        trial.reject.add("direct")
        report = trial.run()
        self.assertEqual([r["decision"]["reason"] for r in report.rejected], ["proof"])
        self.assertEqual(report.boundaries["fixed-point"]["accepted"], ["closure"])
        self.assertEqual(report.steps[0]["proposal"]["parent"], experiment.identity(policy.initial()))
        self.assertEqual(report.steps[0]["decision"]["gains"], [0, 1])
        self.assertEqual(len(report.proofs), 1)
        self.assertIn("published", report.boundaries)

    def test_failed_candidates_cannot_publish(self):
        cases = [
            ("system", "candidate", 1, output(b"changed"), "no-causal-gain-or-regression"),
            ("system", "replay", 0, output(b"changed"), "replay-regression"),
            ("never", "replay", 1, output(), "unstable-gain"),
            ("system", "control-repeat", 0, output(), "parent-also-passes"),
            ("system", "control-repeat", 0, output(b"", b"other failure", 127),
             "parent-failure-not-reproduced"),
            ("system", "control-repeat", 0, {"error": "FileNotFoundError", "detail": "absent"},
             "parent-failure-not-reproduced"),
            ("system", "control-repeat", 0, {"error": "TimeoutExpired", "detail": "slow"},
             "parent-failure-not-reproduced"),
        ]
        for other, label, i, result, reason in cases:
            with self.subTest(reason=reason):
                trial = Trial("direct", other)
                trial.changes[label, i] = result
                report = trial.run()
                self.assertEqual([r["decision"]["reason"] for r in report.rejected], [reason] * 2)
                self.assertEqual(report.boundaries["fixed-point"]["plan"], policy.initial())
                self.assertFalse(trial.home)
                self.assertFalse(report.proofs)

    def test_launch_errors_do_not_establish_a_measured_failure(self):
        trial = Trial("direct", "direct")
        for label in ("start", "control-repeat"):
            trial.changes[label, 1] = {"error": "TimeoutExpired", "detail": "stalled"}
        report = trial.run()
        self.assertEqual([r["decision"]["reason"] for r in report.rejected],
                         ["parent-failure-not-reproduced"] * 2)
        self.assertFalse(trial.home)
        self.assertFalse(report.proofs)

    def test_partial_or_unattributable_success_cannot_publish(self):
        for labels, expected in [([], "incomplete"), (["frozen"], "unconfirmed-gain"),
                                 (["start", "candidate", "replay", "frozen"], "unconfirmed-gain")]:
            with self.subTest(labels=labels):
                trial = Trial("never", "direct")
                for label in labels:
                    trial.changes[label, 0] = output()
                report = trial.run()
                self.assertEqual(report.boundaries["confirmed-applications"]["indices"], [1])
                self.assertIn(expected, report.boundaries["withheld"]["reasons"])
                self.assertFalse(trial.home)

    def test_old_regressions_alone_do_not_establish_primary_improvement(self):
        trial = Trial("system", *(["direct"] * 5), primary=1)
        report = trial.run()
        self.assertEqual(report.boundaries["withheld"]["reasons"], ["incomplete", "no-primary-improvement"])
        self.assertFalse(report.steps or report.proofs)
        self.assertFalse(trial.home)

    def test_regression_only_observations_do_not_offer_more_modes(self):
        trial = Trial("direct", "closure", primary=1)
        report = trial.run()
        self.assertEqual(report.boundaries["fixed-point"]["accepted"], ["direct"])
        self.assertEqual(report.boundaries["withheld"]["reasons"], ["incomplete"])
        self.assertFalse(trial.home)
        table = {"apps": [True, False], "rows": [{"calls": []},
                 {"calls": [194], "result": {"diagnostic": "/proc/stat"}},
                 {"calls": [190]}], "ok": [True, False, False]}
        misses, _ = experiment.evidence(policy.initial(), table, trial.indexes, 1)
        self.assertEqual(misses, {"imports": [], "cpu": False, "calls": [190]})

    def test_system_exception_does_not_establish_a_gain(self):
        for exception in ("OSError", "TimeoutExpired"):
            trial = Trial("direct")
            trial.changes["system", 0] = {"error": exception, "detail": "interrupted"}
            report = trial.run()
            self.assertIn("unmeasured-control", report.boundaries["withheld"]["reasons"])
            self.assertFalse(trial.home)

    def test_all_abi_probes_are_required_at_publication(self):
        for i in range(len(experiment.PRIMITIVES)):
            trial = Trial("direct")
            trial.changes["frozen", 1 + i] = output(b"[1]\n", probe=True)
            self.assertIn("incomplete", trial.run().boundaries["withheld"]["reasons"])
            self.assertFalse(trial.home)

    def test_observer_regression_aborts(self):
        trial = Trial("system")
        trial.changes["start", 0] = output(b"changed")
        with self.assertRaisesRegex(RuntimeError, "observer regression"):
            trial.run()
        self.assertFalse(trial.home)

    def test_evaluation_has_no_answers_training_or_writes(self):
        trial = Trial("direct")
        trial.config.update(role="unseen", policy=dict(policy.initial(), mode="direct"))
        case = trial.config["cases"][0]
        reference = trial.config.pop("reference")
        expected = case.pop("expected")
        for leaked in [dict(trial.config, reference=reference),
                       dict(trial.config, cases=[dict(case, expected=expected)])]:
            with self.assertRaisesRegex(ValueError, "answers"):
                experiment.run(trial, leaked, trial.indexes)
        self.assertFalse(trial.events)
        original = copy.deepcopy(trial.config)
        report = trial.run()
        self.assertEqual([s["label"] for s in report.sweeps], ["frozen", "system", "pipe", "pipe-fixed"])
        self.assertEqual(report.by_label("frozen")["results"], [output()])
        self.assertEqual(report.by_label("system")["results"][0]["exit"], 127)
        self.assertEqual(trial.config, original)
        self.assertFalse(trial.home or report.steps or report.proofs)

    def test_replay_rejects_changed_history_even_when_records_are_well_formed(self):
        trial = Trial("direct")
        trial.run()
        for kind, replacement in [
            ("measurement", {"result": output(b"other")}), ("measurement", {"index": False}),
            ("offer", {"parent": digest(b"elsewhere")}), ("proof", {"transcript": digest(b"wrong")}),
            ("accept", {"gains": []}), ("completed", {"plan": policy.initial()})
        ]:
            with self.subTest(kind=kind, fields=replacement.keys()):
                events = copy.deepcopy(trial.events)
                next(e for e in events if e["event"] == kind).update(replacement)
                with self.assertRaises(ValueError):
                    trial.replay(events, trial.home)
        for events, disk in ((trial.events[:-1], trial.home), (trial.events, b""),
                             (trial.events + trial.events[-1:], trial.home)):
            with self.assertRaises(ValueError):
                trial.replay(events, disk)


class SingleTests(unittest.TestCase):
    def setUp(self):
        self.trial = Trial("system")
        self.config = dict(role="execute", policy=policy.initial(),
                           cases=[dict(command="tool", args=["", "x y", ";", "$"], stdin_b64="AP8=")])
        self.trial.config = self.config
        self.trial.expect({"event": "begin", "trial": experiment.identity(self.config),
                           "uname": ["Linux", "kagiroi", "6.1.0-kagiroi", "#1", "aarch64"]})

    def test_one_command_no_oracle_no_shell(self):
        argv, data = single.invocation(self.config)
        self.assertEqual(argv[1:], ["", "x y", ";", "$"])
        self.assertEqual(data, bytes([0, 255]))
        case = self.config["cases"][0]
        for change in ({"cases": [case, case]}, {"reference": {}}, {"role": "learn"},
                       {"cases": [dict(case, expected={})]}, {"cases": [dict(case, args=["\0"])]}):
            with self.assertRaises(ValueError):
                single.invocation(dict(self.config, **change))
        with self.assertRaisesRegex(ValueError, "invalid role"):
            experiment.run(self.trial, self.config, self.trial.indexes)

    def test_binary_result_and_truncation(self):
        out = bytes(range(256)) * 1024
        err = b"\x00" * (single.LIMIT + 1)
        single.send(self.trial, 17, io.BytesIO(out), io.BytesIO(err))
        self.trial.expect({"event": "completed", "plan": self.config["policy"]})
        replay = Replay(self.trial.events, self.config, b"")
        result, streams = single.receive(replay)
        replay.finish(self.config["policy"])
        self.assertEqual(result["exit"], 17)
        self.assertEqual(streams, {"stdout": out, "stderr": err[:single.LIMIT]})
        self.assertTrue(result["stderr"]["truncated"])
        self.assertFalse(result["stdout"]["truncated"])

    def test_timeout_keeps_partial_diagnostics_and_cannot_pass(self):
        single.send(self.trial, "TimeoutExpired", io.BytesIO(b"left"), io.BytesIO(b"right"))
        result, streams = single.receive(Replay(self.trial.events, self.config, b""))
        self.assertEqual(result["error"], "TimeoutExpired")
        self.assertNotIn("exit", result)
        self.assertEqual(streams, dict(stdout=b"left", stderr=b"right"))

    def test_verify_never_synthesizes_missing_reports(self):
        from evolve import persist
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "report.json"
            with self.assertRaises(FileNotFoundError):
                persist(target, {}, verify_only=True)
            self.assertFalse(target.exists())
            persist(target, {"x": 1})
            with self.assertRaisesRegex(ValueError, "changed report"):
                persist(target, {"x": True}, verify_only=True)

    def test_changed_or_extra_execution_rejected(self):
        single.send(self.trial, 1, io.BytesIO(b"\0\xfe"), io.BytesIO(b""))
        original = self.trial.events
        for position, mutation in [(1, dict(code=True)), (2, dict(offset=1)),
                                   (2, dict(bytes="YQ==")), (3, dict(truncated=True))]:
            events = copy.deepcopy(original)
            events[position].update(mutation)
            with self.assertRaises(ValueError):
                single.receive(Replay(events, self.config, b""))
        check = Replay(original * 2, self.config, b"")
        single.receive(check)
        with self.assertRaises(ValueError):
            check.finish(self.config["policy"])

    def test_only_transitive_providers_are_staged(self):
        meta = {b"x": (None, ("a",)), b"a": ("a", ("b",)), b"b": ("b", ("a",)),
                b"orphan": ("orphan", ())}
        with tempfile.TemporaryDirectory() as tmp, patch.object(pack, "dynamic", meta.__getitem__):
            folder = Path(tmp)
            for key in meta:
                (folder / key.decode()).write_bytes(key)
            (folder / "unrelated").write_bytes(b"not a DSO")
            _, sources = pack.local_sources(folder / "x", [], [folder])
            self.assertEqual(set(sources), {"a", "b"})
            with self.assertRaisesRegex(ValueError, "ambiguous"):
                pack.local_sources(folder / "x", [folder / "a"], [folder])
            with self.assertRaisesRegex(ValueError, "outside DT_NEEDED"):
                pack.local_sources(folder / "x", [folder / "orphan"], [folder])
            (folder / "a").write_bytes(b"b")
            with self.assertRaisesRegex(ValueError, "input changed"):
                pack.pinned(sources["a"])
            with self.assertRaisesRegex(ValueError, "SONAME"):
                pack.local_sources(folder / "x", [], [folder])


class InferenceTests(unittest.TestCase):
    def test_abi_gain_requires_its_own_probes_and_joint_reuse(self):
        candidate = dict(policy.initial(), recipe=bytes([1, 2, 3, 1] + [0] * 7).hex())

        def score(missing):
            return {"apps": [True], "ok": [True] + [p not in missing for p in experiment.PRIMITIVES]}

        required = (*experiment.CONTRACTS["counters"], "reuse")
        before = score(required)
        self.assertTrue(experiment.improved("counters", candidate, before, score([]), {}))
        for absent in required:
            with self.subTest(absent=absent):
                self.assertFalse(experiment.improved("counters", candidate, before, score([absent]), {}))
        unrelated = score(["limits"])
        self.assertFalse(experiment.improved("counters", candidate, unrelated, score([]), {}))

    def test_descriptor_inference_checks_duplicate_as_an_independent_control(self):
        target = [[i, [25, i, 0], [23, i, 0], [56, i, 0], [56, i, 1]] for i in range(3)]
        actual = copy.deepcopy(target)
        self.assertFalse(policy.infer_lowest(actual, target))
        actual[1][2][1] = 4
        self.assertTrue(policy.infer_lowest(actual, target))
        self.assertFalse(policy.infer_lowest([row[:2] for row in actual], target))
        for invalid in ([77, 0, 1], [23, -1, 0], [23, 99, False], [23, 4, 1], [23]):
            bad = copy.deepcopy(actual)
            bad[1][2] = invalid
            self.assertFalse(policy.infer_lowest(bad, target))
        actual[1][1][1] = 4
        self.assertFalse(policy.infer_lowest(actual, target))

    def test_sign_operations_are_identifiable_only_with_all_three_witnesses(self):
        examples = [[2, -1, 0, 0, 1], [2, 0, 0, -11, 2], [2, 1, 0, 0, 3]]
        for steps in itertools.permutations(examples):
            self.assertEqual(policy.infer_ops(dict(steps=steps, remove=0)), (2, 3, 1))
            self.assertIsNone(policy.infer_ops(dict(steps=steps[:-1], remove=0)))
        for more in ([2, -1, 0, 0, 3], [1, 0, -1, -11, 1]):
            self.assertIsNone(policy.infer_ops(dict(steps=examples + [more], remove=0)))
        self.assertIsNone(policy.infer_ops(dict(steps=examples, remove=-1)))
        self.assertEqual(policy.evaluate((2, 3, 1), 0, -1), (-11, 0))
        self.assertEqual(policy.evaluate((2, 3, 1), 32767, 1), (-34, 32767))

    def test_masks_require_consistent_reference_data(self):
        rows = [[n, -22, -22] for n in range(8)]
        rows[:3] = [[0, 0, 0], [1, 1, 42], [2, 1, 42]]
        self.assertEqual(policy.infer_priorities(rows), (7, 6, 1, 42))
        self.assertIsNone(policy.infer_priorities(rows[:-1]))
        rows[2][2] = 43
        self.assertIsNone(policy.infer_priorities(rows))
        self.assertEqual(policy.infer_limits([[0, 512, 4096]] * 2), (9, 12))
        for limits in ([[0, 512, 4096], [0, 1024, 4096]], [[0, 513, 4096]] * 2):
            self.assertIsNone(policy.infer_limits(limits))
        clocks = [[i, 0, 0, [0] * 4, 0, 0, -22] for i in range(2)]
        self.assertEqual(policy.infer_clocks(clocks), (3,))
        clocks[1][-1] = 0
        self.assertEqual(policy.infer_clocks(clocks), (1,))
        self.assertIsNone(policy.infer_clocks(clocks[::-1]))

    def test_candidates_require_a_miss_and_never_reenable_an_active_feature(self):
        parent = policy.initial()
        ref = {"limits": [[0, 512, 4096]] * 2, "descriptors": []}
        absent = {"imports": [], "cpu": False, "calls": []}
        self.assertFalse(list(policy.candidates(parent, absent, ref, ref)))
        signals = {"imports": ["direct"], "cpu": True, "calls": [194]}
        changes = dict(policy.candidates(parent, signals, ref, ref))
        self.assertEqual(set(changes), {"direct", "cpu", "aliases"})
        self.assertEqual(parent, policy.initial())
        for key, candidate in changes.items():
            self.assertNotIn(key, dict(policy.candidates(candidate, signals, ref, ref)))

    def test_notifications_are_derived_only_from_an_arm_refusal(self):
        expected = [0, 14, 14, 0, -2, True, True, True, True, 0]
        ref = dict(limits=[], descriptors=[], notice=expected)
        misses = dict(imports=[], cpu=False, calls=[])

        def infer(flags, clocks, notice, target=ref):
            parent = dict(policy.initial(), recipe=bytes([flags] + [0] * 9 + [clocks]).hex())
            return dict(policy.candidates(parent, misses, dict(ref, notice=notice), target))

        for flags in range(4):
            for rc in (-38, -95):
                child = infer(flags, 3, [rc, 0])["notifications"]
                self.assertEqual(policy.decode(child), bytes([flags | 4] + [0] * 9 + [3]))
                self.assertFalse(infer(flags | 4, 3, [rc, 0]))
        for sample in (None, [0, 0], [False, False], [-13, 0], [-95, -22], {"create": -38}):
            self.assertFalse(infer(0, 3, sample))
        for mask in (0, 1):
            self.assertFalse(infer(0, mask, [-95, 0]))
        for i in range(len(expected)):
            row = expected.copy()
            row[i] = -1
            self.assertFalse(infer(0, 3, [-95, 0], dict(ref, notice=row)))

    def test_notices_require_every_delivery_path(self):
        plan = dict(policy.initial(), recipe=bytes([4] + [0] * 9 + [2]).hex())

        def table(missing):
            return {"apps": [], "ok": [k not in missing for k in experiment.PRIMITIVES]}

        group = experiment.CONTRACTS["notifications"]
        old = table(group)
        self.assertTrue(experiment.improved("notifications", plan, old, table([]), {}))
        for missing in group:
            self.assertFalse(experiment.improved("notifications", plan, old, table([missing]), {}))


    def test_origin_capture_requires_a_live_but_incomplete_delivery(self):
        ref = [[0, 10, 10, 0, cause, True, True] for cause in (0, -6)]
        old = [[0, 10, 10, 0, 0, False, True]] * 2
        self.assertTrue(policy.infer_origins(old, ref))
        self.assertFalse(policy.infer_origins(ref, ref))
        for bad in ([], None, [old[0]], [old[0], []],
                    [old[0], [-1, -11, 0, 0, 0, False, True]],
                    [old[0], [0, 10, 10, 0, 0, 0, True]]):
            self.assertFalse(policy.infer_origins(bad, ref))
            self.assertFalse(policy.infer_origins(old, bad))
        observed = dict(limits=[], descriptors=[], sender=old)
        reference = dict(observed, sender=ref)
        misses = dict(imports=[], cpu=False, calls=[])
        proposals = dict(policy.candidates(policy.initial(), misses, observed, reference))
        self.assertEqual(set(proposals), {"origins"})
        updated = proposals["origins"]
        self.assertEqual(policy.decode(updated), bytes([0x10]) + bytes(10))
        self.assertFalse(dict(policy.candidates(updated, misses, observed, reference)))
        self.assertEqual(observations.launch_env([], updated)["KAGIROI_ABI_RECIPE"],
                         "v2:" + updated["recipe"])
        self.assertEqual(observations.launch_env([], policy.initial())["KAGIROI_ABI_RECIPE"],
                         "v1:" + "00" * 11)

    def test_interval_needs_two_real_misses_and_an_admitted_route(self):
        target = [0, [0, 0, 0, 0], *([-22] * 7), -14, -14, -14, 0, [2, 345],
                  True, True, 0, 0, [0, 0, 0, 0]]
        old = [-38, -38]
        observed = dict(limits=[], descriptors=[], real_clock=old)
        reference = dict(observed, real_clock=target)
        misses = dict(imports=[], cpu=False, calls=[102, 103])
        parent = dict(policy.initial(), recipe="1400000000000000000002")
        updated = dict(policy.candidates(parent, misses, observed, reference))
        self.assertEqual(set(updated), {"interval"})
        child = updated["interval"]
        self.assertEqual(policy.decode(child)[0], 0x34)
        self.assertEqual(observations.launch_env([], child)["KAGIROI_ABI_RECIPE"],
                         "v3:" + child["recipe"])
        self.assertFalse(dict(policy.candidates(child, misses, observed, reference)))
        self.assertFalse(dict(policy.candidates(policy.initial(), misses, observed, reference)))
        for flags in (4, 16):
            incomplete = dict(parent, recipe=f"{flags:02x}" + parent["recipe"][2:])
            self.assertNotIn("interval", dict(policy.candidates(incomplete, misses, observed, reference)))
        for failed in ([], [-38], [-38.0, -38], [-95, -38], None, target):
            self.assertFalse(policy.infer_real(failed, target, [102, 103]))
        for calls in ([], [102], [103], [102, 107], [107, 110]):
            self.assertFalse(policy.infer_real(old, target, calls))
        for at in range(len(target)):
            bad = target[:]
            bad[at] = 1 if at in (14, 15) else None
            self.assertFalse(policy.infer_real(old, bad, [102, 103]))

    def test_streams_and_pairs_need_directional_and_identity_evidence(self):
        old = dict(limits=[], descriptors=[], reopen_stream=[-2, -2], same_ids=[[True, -38]] * 2)
        reference = dict(old, reopen_stream=[[1, 133120, 0, 0, 132096, 0],
                                             [1, 133121, 1, 0, 132097, 1]],
                         same_ids=[[True, 0]] * 2)
        misses = dict(imports=[], cpu=False, calls=[143, 145])
        def choices(plan, probes=old, ref=reference, missing=misses):
            return dict(policy.candidates(plan, missing, probes, ref))
        for flags in (0, 3, 0x14, 0x37):
            plan = dict(policy.initial(), recipe=bytes([flags] + [0] * 9 + [3]).hex())
            for key, bit, other in (("streams", 64, "identity"), ("identity", 128, "streams")):
                newer = choices(plan)[key]
                self.assertEqual(policy.decode(newer)[0], flags | bit)
                self.assertEqual(observations.launch_env([], newer)["KAGIROI_ABI_RECIPE"],
                                 "v4:" + newer["recipe"])
                self.assertEqual(set(choices(newer)), {other})
                final = choices(newer)[other]
                self.assertEqual(policy.decode(final)[0], flags | 192)
                self.assertFalse(choices(final))
        for values in ([-2, -1], [-2, -2.0], [-2], [-2, -2, -2], None):
            self.assertNotIn("streams", choices(plan, dict(old, reopen_stream=values)))
        for row in range(2):
            for pos in range(6):
                bad = copy.deepcopy(reference)
                bad["reopen_stream"][row][pos] = False
                self.assertNotIn("streams", choices(plan, ref=bad))
        for calls in ([], [143], [145], [144, 146]):
            self.assertNotIn("identity", choices(plan, missing=dict(misses, calls=calls)))
        for bad in (None, [True, 0], [[1, 0]] * 2, [[True, False]] * 2, [[True, 0], [False, 0]]):
            self.assertNotIn("identity", choices(plan, ref=dict(reference, same_ids=bad)))
        self.assertFalse(choices(plan, probes=reference))

    def test_accepted_octets_are_exact_even_with_all_signal_extensions(self):
        for flags in range(256):
            for clocks in range(5):
                raw = bytes([flags]) + bytes(9) + bytes([clocks])
                plan = dict(policy.initial(), recipe=raw.hex())
                valid = (not flags & ~0xf7 and clocks <= 3 and (clocks or not flags & 4)
                         and (not flags & 32 or flags & 0x14 == 0x14))
                if valid:
                    self.assertEqual(policy.decode(plan), raw)
                else:
                    with self.assertRaises(ValueError):
                        policy.decode(plan)

    def test_every_evaluation_excludes_control_data(self):
        for role in experiment.EVALUATIONS:
            trial = Trial("direct")
            trial.config.update(role=role, policy=dict(policy.initial(), mode="direct"))
            trial.config.pop("reference")
            case = trial.config["cases"][0]
            case.pop("expected")
            for name in ("file_expected", "oracle", "answers"):
                with self.assertRaisesRegex(ValueError, "answers"):
                    experiment.run(trial, dict(trial.config, cases=[dict(case, **{name: 0})]),
                                   trial.indexes)
            report = trial.run()
            self.assertEqual(report.sweeps[0]["label"], "frozen")
            self.assertFalse(trial.home or report.steps or report.proofs)

    def test_paired_comparison_preserves_seconds_status_and_hashes(self):
        from evolution import timed
        case = {"command": "new"}
        sample = {"start": 12_900_000_000, "finish": 12_980_000_000,
                  "case": experiment.identity(case), "result": output()}
        cfg = {"cases": [case]}

        def run(item, pair):
            lines = ["PAIRED 0 %d " % n + encode(row).decode("ascii")
                     for n, row in enumerate(pair)]
            return timed.compare(lines, cfg, [item])[0]

        good = [sample, sample]
        self.assertTrue(run(sample, good)["equal_success"])
        self.assertFalse(run(dict(sample, finish=13_000_000_000), good)["same_second"])
        for k, bad in (("case", "wrong"), ("start", 11_999_999_999), ("finish", 1)):
            with self.assertRaises(ValueError):
                run(sample, [sample, dict(sample, **{k: bad})])
        for bad in [output(b"changed\n"), output(b"ok\n", b"warning"), output(code=1), output(b"")]:
            wrong = dict(sample, result=bad)
            self.assertFalse(run(wrong, good)["equal_success"])
            self.assertFalse(run(sample, [wrong, sample])["linux_stable_success"])
        empty = dict(sample, result=output(b""))
        self.assertFalse(run(empty, [empty, empty])["equal_success"])


    def test_bad_encodings(self):
        parent = policy.initial()
        for change in (dict(app="name"), dict(cpu_hint=1), dict(schema=2.0), dict(mode="auto"),
                       dict(recipe="00"), dict(recipe="0A" * 11)):
            with self.assertRaises(ValueError):
                policy.decode(dict(parent, **change))
        for index, byte in ((0, 4), (0, 8), (1, 1), (5, 1), (6, 1), (8, 9), (9, 8), (10, 4)):
            code = bytearray(11)
            code[index] = byte
            with self.assertRaises(ValueError):
                policy.decode(dict(parent, recipe=code.hex()))

    def test_omitted_provider_at_either_depth_is_not_a_system_library(self):
        case = {"command": "tool", "sha256": digest(b"elf"), "stdin": ""}
        catalog = {"direct.so": digest(b"d"), "child.so": digest(b"c")}
        graph = {"direct.so": ("child.so",), "child.so": ("system.so",)}
        config = {"cases": [case], "providers": catalog}
        with patch.object(experiment, "read", return_value=b"elf"), \
             patch.object(experiment, "dynamic", return_value=(None, ("direct.so",))), \
             patch.object(Depot, "imports", side_effect=graph.__getitem__):
            _, indexes = experiment.files("root", config, catalog)
            self.assertEqual(indexes[0]["closure"], ["child.so", "direct.so"])
            for incomplete in ({}, {"direct.so": catalog["direct.so"]}):
                with self.assertRaisesRegex(ValueError, "omitted provider"):
                    experiment.files("root", dict(config, providers=incomplete), catalog)


class EvidenceTests(unittest.TestCase):
    def test_frozen_generation_is_checked_before_starting_a_guest(self):
        from evolution import session
        digest = "a" * 64
        with patch.object(session.subprocess, "check_output", return_value=encode({"digest": "sha256:" + digest})):
            self.assertEqual(session.preflight(None), digest)
            self.assertEqual(session.preflight({"generation": digest}), digest)
            with self.assertRaisesRegex(ValueError, "changed before evaluation"):
                session.preflight({"generation": "b" * 64})
        for bad in [None, [], {}, {"digest": 4}, {"digest": digest}, {"digest": "sha256:" + digest[:63]}]:
            with patch.object(session.subprocess, "check_output", return_value=encode(bad)):
                with self.assertRaisesRegex(ValueError, "malformed source generation"):
                    session.preflight(None)

    def test_other_launch_cannot_replace_this_runs_receipt(self):
        from evolution import session
        disk = Path("/trial/disk.img")
        record = dict(ts_unix_ms=4, run_id="Aarch64-4", arch="Aarch64", boot_id="boot-Aarch64-4",
                      serial_log="/trial/boot/logs/serial.log",
                      qemu_args=["-kernel", "out/images/uefi-aarch64.bin", "-nic", "none",
                                 "-drive", "if=none,id=desktop-disk,format=raw,file=/trial/disk.img",
                                 "-qmp", "private", "-accel", "hvf", "-smp", "4", "-m", "2048",
                                 "-cpu", "host"])
        session.run_metadata(record, disk, "private", 3000000)
        for extra in (["-netdev", "a"], ["-drive", "another"], ["-qmp", "private"]):
            with self.assertRaises(ValueError):
                session.run_metadata(dict(record, qemu_args=record["qemu_args"]+extra), disk, "private", 0)
        with self.assertRaises(ValueError):
            session.run_metadata(record, disk, "other", 0)
        with self.assertRaises(ValueError):
            session.run_metadata(record, disk, "private", 5000000)

    def test_proof_inputs_must_be_a_repeatable_strict_improvement(self):
        old = policy.initial()
        new = dict(old, mode="direct")
        transcript = digest(b"measurement")
        one, two = [True, False], [True, True]
        source = admission.render(old, new, one, two, two, transcript)
        self.assertIn(transcript.encode(), source)
        for rows in ((one, one, one), (one, two, one), (one, one[::-1], two),
                     (one, [True, 1], two), (one, two, [True])):
            with self.assertRaises(ValueError):
                admission.render(old, new, *rows, transcript)
        with self.assertRaises(ValueError):
            admission.render(old, new, one, two, two, transcript + "\n")

    def test_proof_and_fresh_replay_must_both_match(self):
        source = b"synthetic"
        good = receipt(source)
        self.assertTrue(admission.accepted(source, good))
        self.assertFalse(admission.accepted(b"modified", good))
        for change in (dict(olean=digest(b"")), dict(exit=False), dict(tools=digest(b"other")),
                       dict(stdout=digest(b"axiom")), dict(stderr=digest(b"warn")), dict(extra=True),
                       dict(replay=None), dict(replay=dict(good["replay"], exit=1)),
                       dict(replay=dict(good["replay"], stdout=digest(b"")))):
            self.assertFalse(admission.accepted(source, dict(good, **change)))

    def test_observation_bytes_are_bound_to_their_metadata(self):
        original = output(b"binary\0", b"details")
        self.assertEqual(observations.inspect(original, None, False), ([], None))
        for change in (dict(exit=False), dict(prefix="00"), dict(stderr_length=0),
                       dict(diagnostic=""), dict(stderr=digest(b"")), dict(refusals="00" * 64)):
            with self.assertRaises(ValueError):
                observations.inspect(dict(original, **change), None, False)
        for data in (output(b"[1, 2]\n", probe=True), output(b"0\n", probe=True),
                     dict(output(b"[]\n", probe=True), sample="[1]\n")):
            with self.assertRaises(ValueError):
                observations.inspect(data, "probe", True)

    def test_only_intact_missing_operation_records_are_usable(self):
        def row(nr=190, errno=38, request=1, lost=0):
            # libraryOS/linux_libos/src/refusal.rs::Row, wire v1
            words = [int.from_bytes(b"KLRF\x01\0\0\0", "little"), 1, 1 | 1 << 32,
                     request | nr << 32, errno, 0, lost << 32]
            check = 0xcbf29ce484222325
            for word in words:
                check = (check ^ word) * 0x100000001b3 % 2**64
                check = (check << 29 | check >> 35) % 2**64
            return struct.pack("<8Q", *words, check)

        raw = row() + row(125, request=2) + row(107, errno=14, request=3)
        original = dict(output(), refusals=raw.hex())
        self.assertEqual(observations.inspect(original, None, True), ([125, 190], None))
        for broken in (raw[:-1], row(request=256), row(lost=1), row(nr=42), b"\0" + raw[1:]):
            with self.assertRaises(ValueError):
                observations.refusals(broken)

    def test_split_and_direct_transport_are_canonical_and_bounded(self):
        for size in (3600, 3601, 65536):
            event = {"v": "a" * (size - len(encode({"v": ""})))}
            packets = wire.packets(event)
            self.assertEqual(list(wire.recover(packets)), [event])
            self.assertEqual(len(packets) == 1, size == 3600)
        for broken in ([event], packets[:-1], packets[1:], packets[:1] + packets,
                       [dict(packets[0], size=True), *packets[1:]]):
            with self.assertRaises(ValueError):
                list(wire.recover(broken))
        with self.assertRaises(ValueError):
            wire.packets({"v": event["v"] + "a"})


if __name__ == "__main__":
    unittest.main()
