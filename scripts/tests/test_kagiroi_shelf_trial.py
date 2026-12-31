"""Recheck the shelf installer with tiny, synthetic disks. No builds or boots."""
from contextlib import redirect_stdout
from copy import deepcopy
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_shelf_trial as trial

GEN = "a" * 64
KEYS = {name: "sha256:" + trial.digest(name.encode()) for name in trial.NAMES}
RECIPES = [{"name": name, "version": f"1.{at}", "id": key} for at, (name, key) in enumerate(KEYS.items())]
OFFERED = [{**one, "kind": "elf", "layout": "prefix"} for one in RECIPES]


def group(profile, number, current, packages):
    return {"profile": profile, "number": number, "current": current, "packages": packages,
            "id": "sha256:" + trial.digest(trial.encode([profile, number, packages]))}


def listing(sequence):
    held = [*(OFFERED[:count] for count in range(len(OFFERED) + 1)), OFFERED[:-1]][:sequence]
    rows = [group("system", 1, True, [{"name": "commands"}, {"name": "kagiroi-live-swap"}]),
            *(group("user", at, at == sequence, deepcopy(packages)) for at, packages in enumerate(held, 1)),
            group("shelf", 1, True, deepcopy(OFFERED))]
    return {**trial.DIAGNOSTIC, "schema": "kagiroi.pkg.store_image_list.v1", "sequence": sequence,
            "slot": (sequence - 1) % 2, "base": 0, "image": "test", "image_bytes": 16384, "disk": True,
            "staged": False, "rollbacks": [], "rollback_records": 0, "trials": [], "gate_records": 0,
            "current": {row["profile"]: {"number": row["number"], "id": row["id"]}
                        for row in (rows[0], rows[-2])}, "generation_list": rows, "generations": len(rows),
            "index_sha256": "sha256:" + trial.digest(trial.encode(rows)), "packages": 4}


class ShelfTrial(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.area = Path(temp.name).resolve()
        self.work = self.area / "attempt-1"
        self.work.mkdir()
        self.before = listing(1)
        self.after = listing(trial.LAST)
        self.image = b"firmware"
        self.hook(trial, "AREA", self.area)
        self.hook(trial.update, "STORELESS_BYTES", 0)
        self.hook(trial.update, "tool", side_effect=self.tool)
        self.hook(trial.update, "prepare", side_effect=self.init_disk)
        self.hook(trial, "ROOT", self.area / "checkout")
        for name in trial.NAMES:
            folder = trial.ROOT / trial.update.SHELF / name
            folder.mkdir(parents=True)
            (folder / trial.update.MANIFEST).touch()
        self.hook(trial.update, "shelf_source", side_effect=lambda folder, _: folder)
        self.hook(trial.update, "described", side_effect=lambda folder: (
            next(one for one in RECIPES if one["name"] == folder.name), "manifest"))
        self.hook(trial.update, "pack", side_effect=lambda folder, *_: KEYS[folder.name])
        self.hook(trial.dawn, "main", side_effect=self.boot)
        self.hook(trial.session, "preflight", return_value=GEN)
        self.hook(trial.session, "_bound_broker", return_value=GEN)
        self.hook(trial.session, "copy_broker_records")
        self.hook(trial.session, "hardware", return_value="machine")
        self.hook(trial.pack, "check_system")
        self.hook(trial.bundle, "boot_digest", return_value=trial.digest(self.image))
        self.hook(trial, "clone", side_effect=self.copy)

    def hook(self, obj, name, *args, **kwargs):
        hook = patch.object(obj, name, *args, **kwargs)
        hook.start()
        self.addCleanup(hook.stop)

    def copy(self, src, dest):
        dest.write_bytes(self.image if dest.name == "firmware.bin" else src.read_bytes())

    def init_disk(self, disk):
        self.assertEqual(disk, self.work / "disk.img")
        self.assertFalse(disk.exists())
        disk.write_bytes(b"empty")
        return "created"

    def tool(self, group, action, flag, path):
        self.assertEqual((group, flag), ("image", "--disk"))
        info = deepcopy(self.before if path.read_bytes() == b"empty" else self.after)
        if action == "verify":
            seq = info["sequence"]
            info.update(schema="kagiroi.pkg.store_image_verify.v1", status="ok",
                        slots=[{"slot": at, "valid": seq > 1 or at == 0,
                                "sequence": seq - (at != info["slot"])} for at in (0, 1)])
        else:
            self.assertEqual(action, "list")
        return info

    def boot(self, argv, *, rebuild_logs):
        self.assertTrue(rebuild_logs)
        self.assertIn("--shared-guest-slot", argv)
        self.assertIn("--input-only", argv)
        self.assertNotIn("--with-net", argv)
        self.assertNotIn("--no-build", argv)
        disk = Path(argv[argv.index("--desktop-disk") + 1])
        self.assertEqual(disk, self.work / "disk.img")
        self.assertEqual(disk.read_bytes(), b"empty")
        raw = bytearray(8192)
        index = b"index"
        struct.pack_into("<QQ32s", raw, 32, len(raw), len(index), bytes.fromhex(trial.digest(index)))
        for offset, g in zip((88, 128), (self.after["generation_list"][0], self.after["generation_list"][-3])):
            struct.pack_into("<Q32s", raw, offset, g["number"], bytes.fromhex(g["id"][7:]))
        disk.write_bytes(raw + index)
        for name in (*trial.session.EVIDENCE, "boot/logs/qemu-run-outcome.json"):
            out = self.work / name
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_bytes(b'{"boot_id":"boot-1"}')
        return 0

    def call(self, action, work=None):
        output = io.StringIO()
        with redirect_stdout(output):
            trial.main([action, str(work or self.work), "--generation",
                        ("sha256:" if action == "prepare" else "") + GEN])
        return json.loads(output.getvalue())

    def test_every_program_goes_in_and_the_last_out_with_a_read_only_replay(self):
        (self.work / "prepare.log").touch()
        row = self.call("prepare")
        self.assertEqual((row["schema"], row["generation"], row["packages"]),
                         ("kagiroi.shelf_install_trial.v2", "sha256:" + GEN, RECIPES))
        self.assertEqual(row["sequences"], [1, 10])
        self.assertEqual(row["user_generations"], list(range(1, 11)))
        self.assertFalse(row["acceptance_eligible"] or row["release_proof"])
        self.assertEqual(self.call("verify"), row)
        trial.dawn.main.assert_called_once()
        trial.update.prepare.assert_called_once()
        self.assertEqual(trial.update.pack.call_count, 3 * len(trial.NAMES))
        self.assertEqual(trial.session._bound_broker.call_count, 2)

    def test_existing_disk_outside_directory_or_link_never_boots(self):
        (self.work / "disk.img").touch()
        link = self.area / "attempt-link"
        link.symlink_to(self.work)
        for root in (self.area, link, self.work):
            with self.subTest(root=root), self.assertRaises(ValueError):
                self.call("prepare", root)
        trial.update.prepare.assert_not_called()
        trial.dawn.main.assert_not_called()

    def test_unprepared_or_different_release_stops_before_boot(self):
        trial.update.shelf_source.side_effect = lambda *_: None
        with self.assertRaisesRegex(ValueError, "prepare Assemblium"):
            self.call("prepare")
        trial.dawn.main.assert_not_called()
        extra = trial.ROOT / trial.update.SHELF / "other"
        extra.mkdir()
        (extra / trial.update.MANIFEST).touch()
        with self.assertRaisesRegex(ValueError, "unexpected programs"):
            trial.recipes()
        self.before["generation_list"][-1]["packages"][0]["version"] = "other"
        with self.assertRaisesRegex(ValueError, "wrong package"):
            trial.generations(self.before, 1, RECIPES)

    def test_a_missing_step_wrong_version_or_unrelated_change_fails(self):
        self.call("prepare")
        for change in (
            lambda x: x.update(sequence=1), lambda x: x.update(staged=True),
            lambda x: x.update(trials=[{}]), lambda x: x.update(rollbacks=[{}]),
            lambda x: x["generation_list"].pop(2),
            lambda x: x["generation_list"][2].update(packages=[]),
            lambda x: x["generation_list"][2]["packages"][0].update(id="another"),
            lambda x: x["generation_list"][2]["packages"][0].update(version="0.10.0"),
            lambda x: x["generation_list"][5]["packages"][3].update(id="another"),
            lambda x: x["generation_list"][5]["packages"].pop(1),
            lambda x: x["generation_list"][10].update(packages=deepcopy(OFFERED)),
            lambda x: x["generation_list"][-1]["packages"][6].update(kind="other"),
            lambda x: x["generation_list"][-1]["packages"].pop(),
            lambda x: x["generation_list"][0]["packages"][0].update(version="other"),
            lambda x: x["current"]["user"].update(number=2),
        ):
            self.after = listing(trial.LAST)
            change(self.after)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.call("verify")

    def test_replay_rejects_another_generation_or_different_inputs_and_artifacts(self):
        self.call("prepare")
        with patch.object(trial.session, "_bound_broker", return_value="b" * 64), self.assertRaises(ValueError):
            self.call("verify")
        with patch.object(trial.update, "pack", return_value="sha256:" + "c" * 64), self.assertRaises(ValueError):
            self.call("verify")
        for name in ("before.img", "input.json", "flight.json", "firmware.bin", "witness.json"):
            path = self.work / name
            original = path.read_bytes()
            path.write_bytes(original + b"!")
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.call("verify")
            path.write_bytes(original)
        path = self.work / "disk.img"
        raw = path.read_bytes()
        for i in (40, 136, 8192):
            data = bytearray(raw)
            data[i] ^= 1
            path.write_bytes(data)
            with self.subTest(offset=i), self.assertRaises(ValueError):
                self.call("verify")


if __name__ == "__main__":
    unittest.main()
