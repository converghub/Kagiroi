"""Pure projection and transaction tests, with no compilers or virtual machines."""

from contextlib import ExitStack, redirect_stdout
from copy import deepcopy
from functools import partial
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import derive
import journal
from evolution import projection_cases as cases, projection_proof, projection_run as trials
from evolution import source_update, synthesis, wire
from evolution.image import read_json, write_json
from probe import digest, encode


EMPTY = {"bytes": None, "mark": None}
PARTIAL = {"bytes": [1, (1 << 32) - 1, 0], "mark": None}
FULL = dict(PARTIAL, mark=[False, True])


def measurements(model):
    """Implement the reference effects independently of the fitted expression."""
    answer = {}
    for group in ("calibration", "held"):
        rows = []
        for label, size, offset, initial, cmd in cases.inputs(group == "calibration"):
            if size is None:
                size = 12_345
            state = [size, offset, initial, 1 - initial]
            end = state.copy()
            rc, word = -25, cases.SENTINEL
            if cmd == cases.READ and model["bytes"] is not None:
                rc, word = 0, (size - offset) & 0xffffffff
            elif cmd in (cases.CLEAR, cases.SET) and model["mark"] is not None:
                rc, end[2] = 0, int(cmd == cases.SET)
            rows.append([label, cmd, state, rc, [17, word, 51], end])
        answer[group] = rows
    answer["controls"] = dict(missing=[-9] * 3, unknown=-25,
                              bad_address=-25 if model["bytes"] is None else -14,
                              clear=-25 if model["mark"] is None else 0,
                              set=-25 if model["mark"] is None else 0,
                              inherited=18 if model["mark"] is None else 17)
    return answer


class Comparison(unittest.TestCase):
    def test_stage_counts_and_isolated_held_stimuli(self):
        ref = measurements(FULL)
        self.assertTrue(set(cases.inputs(True)).isdisjoint(cases.inputs(False)))
        for model, scores in ((EMPTY, (0, 0, 2)), (PARTIAL, (22, 34, 3)), (FULL, (66, 102, 6))):
            rows = measurements(model)
            self.assertEqual(derive.summary(trials.score(ref, rows, model)), (scores, (66, 102, 6)))
            for group in ("calibration", "held"):
                tampered = deepcopy(rows)
                tampered[group][0][4][1] ^= 1
                with self.assertRaises(ValueError):
                    trials.score(ref, tampered, model)
            tampered = deepcopy(rows)
            tampered["controls"]["inherited"] ^= 1
            with self.assertRaises(ValueError):
                trials.score(ref, tampered, model)

    def test_proof_source_covers_exactly_the_intended_step(self):
        samples = measurements(FULL)["calibration"]
        for model, expected in ((EMPTY, PARTIAL), (PARTIAL, FULL), (FULL, FULL)):
            guest = measurements(model)["calibration"]
            plan = projection_proof.proposal(samples, guest, synthesis.render(model))
            self.assertEqual(synthesis.parse(plan["source"]), expected)
            text = projection_proof.statement(plan)
            self.assertIn(plan["binding"].encode("ascii"), text)
            self.assertIn("def generated : Affine := ⟨1, 4294967295, 0⟩".encode("utf-8"), text)
            self.assertNotIn(b"__", text)
            for change in (dict(plan, binding="bad"), dict(plan, source=synthesis.render(EMPTY)),
                           dict(plan, inference=dict(plan["inference"], before=False)),
                           dict(plan, inference=dict(plan["inference"], learned=PARTIAL))):
                with self.assertRaises(ValueError):
                    projection_proof.statement(change)

    def test_reference_requires_order_two_identical_sweeps_and_canonical_inputs(self):
        ref, nonce = measurements(FULL), "a" * 64
        lines = []
        for index in range(2):
            for group in ("calibration", "held", "controls"):
                values = [ref[group]] if group == "controls" else ref[group]
                for value in values:
                    lines.append("KPR1 " + encode({"sweep": index, group: value}).decode("ascii"))
        lines.append("KPR1 " + encode({"finished": nonce, "measurements": digest(encode([ref, ref]))})
                     .decode("ascii"))
        self.assertEqual(trials.reference_rows(lines, nonce), ref)
        for bad in (lines[:-1], lines[::-1], lines + [lines[-1]], ["extra", *lines],
                    [lines[0] + " ", *lines[1:]], [lines[1], *lines[1:]]):
            with self.assertRaises(ValueError):
                trials.reference_rows(bad, nonce)
        with self.assertRaises(ValueError):
            trials.reference_rows(lines, "b" * 64)

    def test_linux_command_and_generation_must_match_before_scoring(self):
        with tempfile.TemporaryDirectory() as tmp, ExitStack() as stack:
            work = Path(tmp)
            (work / "payload").mkdir()
            (work / "linux").mkdir()
            write_json(work / "payload/trial.json", {"run": "4" * 64})
            write_json(work / "linux/argv.json", ["broker"] * 8 + ["qemu", "fixed"])
            stack.enter_context(patch.object(trials, "payload"))
            stack.enter_context(patch.object(trials.linux, "verify_inputs"))
            record = stack.enter_context(patch.object(trials.session, "command_receipt"))
            lines = stack.enter_context(patch.object(trials.linux, "lines_from"))
            record.return_value = "1" * 64, ["qemu", "fixed"]
            with self.assertRaisesRegex(ValueError, "another generation"):
                trials.reference(work, "2" * 64)
            record.return_value = "2" * 64, ["qemu", "different"]
            with self.assertRaisesRegex(ValueError, "different reference launch"):
                trials.reference(work, "2" * 64)
            lines.assert_not_called()

    def test_measurement_journal_rejects_incomplete_or_changed_results(self):
        rows, nonce = measurements(EMPTY), "a" * 64
        records = [{"sweep": index, **deepcopy(rows)} for index in range(2)]
        records.append({"finished": nonce, "measurements": digest(encode([rows, rows]))})

        def read(events):
            stream = io.BytesIO()
            log = journal.Journal(stream, nonce)
            for event in events:
                for packet in wire.packets(event):
                    log.add(packet)
            log.close()
            with patch.object(trials, "read_home", return_value=stream.getvalue()):
                return trials.read_sweeps(None, {"run": nonce, "role": "measure"})

        self.assertEqual(read(records), (rows, None))
        for altered in (records[:-1], records[::-1], [records[0], records[0], records[2]],
                        [*records[:2], dict(records[2], finished="b" * 64)],
                        [{"error": "guest aborted"}], [*records, {"extra": 1}]):
            with self.assertRaises(ValueError):
                read(altered)
        records[0]["held"][0][3] = 0
        with self.assertRaises(ValueError):
            read(records)


@unittest.skipUnless(sys.platform == "darwin", "requires Darwin inode exchange")
class LocalSeries(unittest.TestCase):
    """Exercise real file exchanges and replay with deterministic in-memory guest fixtures."""

    def setUp(self):
        stack = ExitStack()
        self.addCleanup(stack.close)
        root = Path(stack.enter_context(tempfile.TemporaryDirectory())).resolve()
        self.module = root / source_update.MODULE
        self.module.parent.mkdir(parents=True)
        self.module.write_text(synthesis.render(EMPTY))
        self.module.chmod(0o600)
        self.work = root / "out/review/test"
        self.work.mkdir(mode=0o700, parents=True)
        self.image = root / "firmware"
        self.ref = measurements(FULL)

        def replace(module, name, value):
            stack.enter_context(patch.object(module, name, value))

        replace(source_update, "current", partial(source_update.current, root))
        replace(source_update, "provisional", partial(source_update.provisional, root=root))
        replace(source_update, "surrounding", lambda root=None: "a" * 64)
        self.baseline = source_update.current()
        replace(derive.session, "preflight", lambda _: digest(self.module.read_bytes()))
        replace(derive.session, "private_image", lambda _: self.image)
        replace(derive.bundle, "boot_digest", lambda: "e" * 64)
        replace(derive.rebuild, "firmware", self.firmware)
        replace(derive.rebuild, "rebuild", self.firmware)
        replace(trials, "implementation", lambda: "f" * 64)
        replace(trials, "reference", self.reference)
        replace(trials, "target", self.target)
        replace(trials, "certify", self.certify)

    def reference(self, work, generation, *, cache=None):
        if cache:
            work.mkdir()
            write_json(work / "reference.json", {"run": "9" * 64, "generation": generation})
        return self.ref

    def firmware(self, work, generation, previous, *, create, baseline=False):
        if create:
            self.image.write_text(generation)
        return {"machine": "local", "image": digest(generation.encode())}

    def record(self, work, create):
        if create:
            work.mkdir()
            write_json(work / "end.json", {"machine": "local"})
        return {"run": digest(str(work).encode())}

    def target(self, work, role, generation, image, parent, ref, *, create):
        report = self.record(work, create)
        model = synthesis.parse(parent)
        actual = measurements(model)
        if role == "measure":
            report["score"] = trials.score(ref, actual, model)
        else:
            report["proposal"] = projection_proof.proposal(
                ref["calibration"], actual["calibration"], parent)
        return report

    def certify(self, work, generation, image, proposal, *, create, tools):
        return self.record(work, create)

    def exercise(self, apply, *, corrupt=False, before_finish=None):
        with source_update.series() as journal, redirect_stdout(io.StringIO()):
            start = derive.new_state(self.work, apply)
            report, identity = derive.consume(self.work, create=True, initial=start,
                                              cache=Path("unused"), journal=journal)
            if corrupt:
                path = self.work / "step-1/transition.json"
                path.write_bytes(encode(dict(read_json(path), confirmation="corrupt")))
            self.assertEqual((report, None), derive.consume(self.work, create=False))
            if before_finish:
                before_finish()
            derive.finish(self.work, report, create=True, identity=identity)
        replay, _ = derive.consume(self.work, create=False)
        derive.finish(self.work, replay, create=False)
        return report

    def test_full_flow_requires_two_gains_then_stability(self):
        result = self.exercise(True)
        self.assertEqual(result["applied"], 2)
        self.assertTrue(result["stable"])
        self.assertEqual([r["operation"] for r in result["rounds"]], ["bytes", "mark", "stable"])
        self.assertEqual(self.module.read_text(), synthesis.render(FULL))
        self.assertTrue((self.work / "complete.json").is_file())
        (self.work / "step-0/restored.json").write_bytes(b"{}")
        with self.assertRaisesRegex(ValueError, "conflicting transaction"):
            derive.consume(self.work, create=False)

    def test_incomplete_chain_cannot_publish_or_change_source(self):
        with self.assertRaisesRegex(ValueError, "changed transition"):
            self.exercise(True, corrupt=True)
        self.assertEqual(source_update.current(), self.baseline)
        self.assertFalse((self.work / "complete.json").exists())
        with self.assertRaisesRegex(ValueError, "conflicting transaction"):
            derive.consume(self.work, create=False)

    def test_default_observation_never_exchanges_source(self):
        result = self.exercise(False)
        self.assertFalse(result["stable"])
        self.assertEqual(result["applied"], 0)
        self.assertEqual(source_update.current(), self.baseline)
        self.assertFalse((self.work / "step-0/intent.json").exists())

    def test_changed_launch_record_after_replay_rolls_back_every_step(self):
        def alter_start():
            path = self.work / "start.json"
            path.write_bytes(encode(dict(read_json(path), previous="0" * 64)))

        with self.assertRaisesRegex(ValueError, "experiment changed"):
            self.exercise(True, before_finish=alter_start)
        self.assertEqual(source_update.current(), self.baseline)
        self.assertFalse((self.work / "complete.json").exists())
        for step in (0, 1):
            self.assertTrue((self.work / f"step-{step}/restored.json").is_file())

    def test_replacement_with_same_bytes_during_replay_is_preserved(self):
        def replace_module():
            replacement = self.work / "replacement"
            replacement.write_bytes(self.module.read_bytes())
            replacement.chmod(0o600)
            replacement.replace(self.module)
            self.replacement = source_update.current()

        with self.assertRaisesRegex(ValueError, "rollback conflict"):
            self.exercise(True, before_finish=replace_module)
        self.assertEqual(source_update.current(), self.replacement)
        self.assertFalse((self.work / "complete.json").exists())
        for step in (0, 1):
            self.assertTrue((self.work / f"step-{step}/conflict.json").is_file())


if __name__ == "__main__":
    unittest.main()
