"""The only writable projection target is one reversible generated module."""

import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

import derive
from evolution import formal, projection_run, rebuild, source_update as changes, synthesis
from evolution.image import write_json
from probe import digest, encode


def proposal(previous=None):
    stage = "bytes" if previous is None else "mark"
    model = {"bytes": [1, (1 << 32) - 1, 0], "mark": [False, True]}
    result = dict(model, mark=None) if previous is None else model
    return {"source": synthesis.render(result),
            "inference": {"advanced": stage, "next": result, "learned": model}}


EMPTY = synthesis.render({"bytes": None, "mark": None})


class HostInventory(unittest.TestCase):
    def test_rejection_before_writer_boot_or_new_evidence(self):
        class Rejected(Exception):
            pass

        snapshot = Mock(side_effect=Rejected("toolchain_extra_file"))
        driver = {"Rejected": Rejected, "toolchain_snapshot": snapshot}
        with tempfile.TemporaryDirectory() as tmp, \
                patch.object(formal.runpy, "run_path", return_value=driver) as load, \
                patch.object(changes, "writer") as writer, \
                patch.object(derive.bundle, "ROOT", Path(tmp).resolve()):
            work = derive.bundle.ROOT / "out/review/new"
            with self.assertRaisesRegex(ValueError, "toolchain_extra_file"):
                derive.main([str(work), "--apply", "--cache", tmp, "--lean-tools", tmp])
            load.assert_called_once_with(str(formal.ROOT / "scripts/kagiroi_lean_diagnostic.py"))
            snapshot.assert_called_once_with(formal.ROOT, formal.INVENTORY, formal.PIN)
            writer.assert_not_called()
            self.assertFalse(work.exists())

    def test_replay_uses_saved_receipts_without_current_toolchain(self):
        with patch.object(formal, "preflight") as probe, \
                patch.object(derive, "consume", side_effect=ValueError("saved proof missing")):
            work = derive.bundle.ROOT / "out/review/saved"
            with self.assertRaisesRegex(ValueError, "saved proof missing"):
                derive.main([str(work), "--verify-only"])
            probe.assert_not_called()


class Transitions(unittest.TestCase):
    def test_saved_mode_cannot_enable_source_updates(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            original = {"mode": "observe"}
            write_json(work / "start.json", {"mode": "apply"})
            with self.assertRaisesRegex(ValueError, "changed start"):
                derive.consume(work, create=True, initial=(None, original))

    def test_learning_payload_never_includes_test_inputs_or_a_proof(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            cfg = {"role": "propose", "run": "d" * 64}
            projection_run.payload(work, cfg, create=True)
            projection_run.payload(work, cfg, create=False)
            members = {p.name for p in (work / "payload").rglob("*")}
            self.assertIn("synthesis.py", members)
            for extra in ["Projection.lean.in", "projection_held.py", "admission.py",
                          "lean_files.json", "proof"]:
                self.assertNotIn(extra, members)
                leak = work / "payload/evolution" / extra
                leak.write_text("unexpected")
                with self.assertRaisesRegex(ValueError, "payload changed"):
                    projection_run.payload(work, cfg, create=False)
                leak.unlink()
            (work / "payload/extra-empty").mkdir()
            with self.assertRaisesRegex(ValueError, "payload changed"):
                projection_run.payload(work, cfg, create=False)

    def test_controls_only_ship_to_measurement_and_reference_guests(self):
        # Inspect actual staged code. Proof tool binaries are independent of
        # the stimulus allowlist and unnecessary for this packaging test.
        for role in ("propose", "certify", "measure", "reference"):
            with self.subTest(role=role), tempfile.TemporaryDirectory() as folder:
                work = Path(folder)
                cfg = {"role": role, "run": "f" * 64}
                with patch.object(projection_run.pack, "stage_tools"), \
                     patch.object(projection_run.admission, "check_tools"), \
                     patch.object(projection_run.admission, "inventory", return_value={"files": {}}):
                    projection_run.payload(work, cfg, create=True)
                    projection_run.payload(work, cfg, create=False)
                files = {p.name: p.read_text() for p in (work / "payload").rglob("*.py")}
                for marker in ("def controls(", "def inherited(", "0x54fe", "93, 94"):
                    providers = [name for name, body in files.items() if marker in body]
                    self.assertEqual(providers, ["projection_held.py"]
                                     if role in ("measure", "reference") else [])

    def test_measurement_has_no_training_material(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            cfg = projection_run.config("measure", "d" * 64, "a" * 64, EMPTY, ["answers"])
            self.assertEqual(cfg.keys(), {"role", "run", "boot_image"})
            projection_run.payload(work, cfg, create=True)
            members = {p.name for p in (work / "payload").rglob("*")}
            self.assertIn("projection_held.py", members)
            for extra in ("synthesis.py", "admission.py", "projection_proof.py", "proof"):
                self.assertNotIn(extra, members)

    def test_completion_marker_requires_the_entire_report(self):
        with tempfile.TemporaryDirectory() as folder:
            work = Path(folder)
            report = {"mode": "apply", "stable": True, "applied": 2,
                      "rounds": [{"generation": "b" * 64, "module": "c" * 64}]}
            write_json(work / "result.json", report)
            with self.assertRaises(FileNotFoundError):
                derive.finish(work, report, create=False)
            write_json(work / "complete.json", {"result": "a" * 64})
            with self.assertRaisesRegex(ValueError, "changed complete"):
                derive.finish(work, report, create=False)
            with self.assertRaisesRegex(ValueError, "not converged"):
                derive.finish(work, dict(report, stable=False), create=False)

    def test_strict_gain_and_fixed_point_require_all_three_comparisons(self):
        first = dict(calibration=0, train_size=66, held=0, held_size=102, controls=2, control_size=6)
        second = dict(first, calibration=22, held=34, controls=3)
        last = dict(first, calibration=66, held=102, controls=6)
        derive.advanced(first, second)
        derive.advanced(second, last)
        derive.complete(last)
        for bad in (dict(last, calibration=22), dict(last, held=34), dict(last, controls=2),
                    dict(last, controls=True), dict(last, control_size=6.0), dict(last, held_size=103)):
            with self.assertRaises(ValueError):
                derive.advanced(second, bad)
            with self.assertRaises(ValueError):
                derive.complete(bad)

    def test_gate_ids_commands_and_timing_are_jointly_bound(self):
        one = {"gate_id": "a", "command": ["cargo", "test"]}
        measured = {"measurements": [one]}
        planned = {"gates": [{**one, "invalidated": True}], "invalidated_gate_count": 1,
                   "gate_count": 1, "timing_report_digest": "sha256:" + digest(encode(measured))}
        rebuild.bind_measurements(planned, measured)
        with self.assertRaisesRegex(ValueError, "timing report"):
            rebuild.bind_measurements(planned, {**measured, "other": 1})
        for tweak in [{"gate_id": "b"}, {"command": ["cargo", "check"]}, {"invalidated": False}]:
            with self.assertRaisesRegex(ValueError, "inventory"):
                rebuild.bind_measurements(
                    {**planned, "gates": [{**planned["gates"][0], **tweak}]}, measured)

    def test_finite_steps_only(self):
        first = changes.validate(EMPTY, proposal())
        second = changes.validate(first, proposal(first))
        for current, plan in [(EMPTY, proposal(first)), (second, proposal(first)), (first, proposal())]:
            with self.assertRaises(ValueError):
                changes.validate(current, plan)

    def test_canonical_source_and_exact_inference(self):
        plan = proposal()
        with self.assertRaises(ValueError):
            changes.validate(EMPTY, {**plan, "source": plan["source"] + "\n"})
        plan["inference"]["learned"]["bytes"] = [33, 19, 7]
        with self.assertRaises(ValueError):
            changes.validate(EMPTY, plan)


@unittest.skipUnless(sys.platform == "darwin", "requires renameatx_np")
class Exchanges(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.path = self.root / changes.MODULE
        self.path.parent.mkdir(parents=True)
        self.path.write_text(EMPTY)
        self.path.chmod(0o644)
        self.baseline = changes.current(self.root)
        self.work = self.root / "out/review/round"
        self.work.mkdir(mode=0o700, parents=True)
        self.snapshot = "1" * 64
        sandbox = patch.object(changes, "surrounding", return_value=self.snapshot)
        self.context = sandbox.start()
        self.addCleanup(sandbox.stop)

    def transaction(self, journal=None):
        return changes.provisional(self.work, self.baseline, proposal(), self.snapshot,
                                   root=self.root, journal=journal)

    def advance_twice(self, journal):
        with self.transaction(journal) as stage:
            self.assertEqual(changes.current(self.root), stage)
        second = self.root / "out/review/next"
        second.mkdir(mode=0o700)
        with changes.provisional(second, stage, proposal(stage[1]), self.snapshot,
                                 root=self.root, journal=journal) as finished:
            self.assertEqual(changes.current(self.root), finished)
        return second, finished

    def test_final_replay_error_rolls_back_both_completed_steps_in_reverse_order(self):
        with self.assertRaisesRegex(ValueError, "failed replay"):
            with changes.series() as journal:
                second, _ = self.advance_twice(journal)
                raise ValueError("failed replay")
        self.assertEqual(changes.current(self.root), self.baseline)
        for path in self.work, second:
            self.assertTrue((path / "restored.json").is_file())
        self.assertEqual((self.work / "exchange.rs").read_text(), proposal()["source"])
        self.assertEqual((second / "exchange.rs").read_text(), proposal(EMPTY)["source"])

    def test_complete_series_preserves_both_displaced_files(self):
        with changes.series() as journal:
            second, final = self.advance_twice(journal)
        self.assertEqual(changes.current(self.root), final)
        self.assertEqual((self.work / "exchange.rs").read_text(), EMPTY)
        self.assertEqual((second / "exchange.rs").read_text(), proposal()["source"])
        self.assertFalse((second / "restored.json").exists())

    def test_interruption_in_second_step_also_restores_the_first(self):
        with self.assertRaises(KeyboardInterrupt):
            with changes.series() as journal:
                with self.transaction(journal) as stage:
                    self.assertEqual(changes.current(self.root), stage)
                second = self.root / "out/review/next"
                second.mkdir(mode=0o700)
                with changes.provisional(second, stage, proposal(stage[1]), self.snapshot,
                                         root=self.root, journal=journal):
                    raise KeyboardInterrupt
        self.assertEqual(changes.current(self.root), self.baseline)

    def test_concurrent_edit_is_preserved_even_during_multiple_rollbacks(self):
        with self.assertRaises(ValueError):
            with changes.series() as journal:
                second, _ = self.advance_twice(journal)
                self.path.write_bytes(b"concurrent edit")
                raise RuntimeError("failed replay")
        self.assertEqual(self.path.read_bytes(), b"concurrent edit")
        self.assertEqual((self.work / "exchange.rs").read_text(), EMPTY)
        self.assertEqual((second / "exchange.rs").read_text(), proposal()["source"])
        for path in self.work, second:
            self.assertTrue((path / "conflict.json").is_file())

    def test_provisional_then_accepted_with_displaced_file(self):
        with self.transaction() as staged:
            self.assertEqual(changes.current(self.root), staged)
            self.assertEqual(self.path.read_text(), proposal()["source"])
            self.assertTrue((self.work / "intent.json").is_file())
            self.assertFalse((self.work / "accepted.json").exists())
        self.assertEqual(changes.current(self.root), staged)
        self.assertTrue((self.work / "accepted.json").is_file())
        self.assertEqual((self.work / "exchange.rs").stat().st_ino, self.baseline[0][1])

    def test_interrupt_restores_the_original_inode(self):
        with self.assertRaises(KeyboardInterrupt):
            with self.transaction():
                raise KeyboardInterrupt
        self.assertEqual(changes.current(self.root), self.baseline)
        self.assertTrue((self.work / "restored.json").is_file())
        self.assertFalse((self.work / "accepted.json").exists())

    def test_unrelated_change_stops_acceptance(self):
        with self.assertRaisesRegex(ValueError, "changed during rebuild"):
            with self.transaction():
                self.context.return_value = "2" * 64
        self.assertEqual(changes.current(self.root), self.baseline)

    def test_preserve_edit_on_rollback(self):
        with self.assertRaises(ValueError):
            with self.transaction():
                self.path.write_bytes(b"owner change")
                raise RuntimeError
        self.assertEqual(self.path.read_bytes(), b"owner change")
        self.assertEqual((self.work / "exchange.rs").read_text(), EMPTY)
        self.assertTrue((self.work / "conflict.json").is_file())
        self.assertFalse((self.work / "accepted.json").exists())

    def interleaved_save(self, direction, content):
        exchange = changes.exchange
        other = self.work / "editor-save"
        other.write_bytes(content)
        inode = other.stat().st_ino
        turns = 0

        def save_first(at, store):
            nonlocal turns
            turns += 1
            if turns == direction:
                os.replace(other, self.path)
            exchange(at, store)

        with patch.object(changes, "exchange", side_effect=save_first):
            with self.assertRaisesRegex(ValueError, "concurrent save restored"):
                with self.transaction():
                    if direction == 1:
                        self.fail("must not rebuild an unexpected pair")
                    raise RuntimeError("rebuild interrupted")
        self.assertEqual(turns, direction + 1)
        self.assertEqual(self.path.stat().st_ino, inode)
        self.assertEqual(self.path.read_bytes(), content)
        self.assertEqual((self.work / "exchange.rs").read_text(),
                         proposal()["source"] if direction == 1 else EMPTY)
        self.assertTrue((self.work / "conflict.json").is_file())
        self.assertFalse((self.work / "restored.json").exists())
        self.assertFalse((self.work / "accepted.json").exists())

    def test_save_after_preflight_keeps_the_edit_at_its_path(self):
        self.interleaved_save(1, b"owner change" + bytes([255]))

    def test_same_bytes_saved_at_exchange_keep_the_editors_inode(self):
        self.interleaved_save(1, EMPTY.encode("ascii"))

    def test_save_at_rollback_keeps_the_edit_at_its_path(self):
        self.interleaved_save(2, b"concurrent owner save")

    def test_later_edit_of_the_new_source_is_never_reverted(self):
        exchange = changes.exchange
        with patch.object(changes, "exchange") as swap:
            def save_after(at, store):
                exchange(at, store)
                self.path.write_bytes(b"later save")
            swap.side_effect = save_after
            with self.assertRaises(ValueError):
                with self.transaction():
                    self.fail("must not accept a changed installation")
            swap.assert_called_once()
        self.assertEqual(self.path.read_bytes(), b"later save")
        self.assertEqual((self.work / "exchange.rs").read_text(), EMPTY)
        self.assertTrue((self.work / "conflict.json").is_file())

    def test_replacement_with_same_bytes_is_detected(self):
        other = self.work / "other"
        other.write_text(EMPTY)
        os.replace(other, self.path)
        with self.assertRaises(ValueError):
            with self.transaction():
                self.fail("unexpected replacement")
        self.assertEqual(self.path.read_text(), EMPTY)

    def test_reject_linked_input_or_staging_path(self):
        alias = self.work / "elsewhere"
        os.link(self.path, alias)
        with self.assertRaises(ValueError):
            changes.current(self.root)
        alias.unlink()
        alias.write_text("leave intact")
        (self.work / "exchange.rs").symlink_to(alias)
        with self.assertRaises(FileExistsError):
            with self.transaction():
                self.fail("linked staging path was used")
        self.assertEqual(alias.read_text(), "leave intact")
        self.assertEqual(self.path.read_text(), EMPTY)


if __name__ == "__main__":
    unittest.main()
