"""Tests for the optional, read-only x86-64 guest collection. No VM or compiler needed."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import runpy
import stat
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import kagiroi_x64_guest as guest


def elf(machine=62):
    return b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + bytes([2, 0, machine, 0]) + bytes(44)


def pe():
    return b"MZ".ljust(60, b"\0") + (64).to_bytes(4, "little") + (
        b"PE\x00\x00\x64\x86".ljust(24, b"\0") + b"\x0b\x02").ljust(92, b"\0") + b"\x03\x00"


class Collection(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.stage = self.root / "stage"
        self.prepared = self.root / "built"
        self.prepared.mkdir()
        self.runner = self.root / "runner"
        self.store = self.root / "collections"
        replace = patch.multiple(guest, ROOT=self.root, RUNNER=self.runner, STORE=self.store)
        replace.start()
        self.addCleanup(replace.stop)
        notices = b"sample notices"
        sources = guest.receipt(notices)
        (self.prepared / "NOTICES.txt").write_bytes(notices)
        (self.prepared / "inputs.json").write_text(json.dumps(sources))
        self.marker = b"Kagiroi/Dawn/x64/1/" + guest.sha(json.dumps(sources, sort_keys=True).encode()).encode()
        self.runner.write_bytes(elf(183) + self.marker)
        self.linux = self.root / "in1"
        self.windows = self.root / "in2"
        self.linux.write_bytes(elf())
        self.windows.write_bytes(pe())
        # The suffix is deliberately wrong.
        self.files = ["a.exe=" + str(self.linux), "b.elf=" + str(self.windows)]

    def test_only_the_local_aarch64_runner_is_executable_and_labels_do_not_leak_paths(self):
        expected = guest.pack("tools", self.prepared, self.files)
        self.assertNotIn(str(self.root), json.dumps(expected))
        self.assertEqual(expected["apps"]["a.exe"]["format"], "ELF64")
        self.assertEqual(expected["apps"]["b.elf"]["format"], "PE32+")
        self.assertEqual(guest.inputs("tools"), expected)
        self.linux.write_bytes(b"edited after pack")
        self.assertEqual(guest.install(self.stage, "tools"), expected)
        self.assertEqual((self.stage / guest.DATA / "a.exe").read_bytes(), elf())
        self.assertEqual((self.stage / guest.DATA / "b.elf").read_bytes(), pe())
        self.assertIn("run kapp b.elf --text hello", (self.stage / guest.DATA / "index.txt").read_text())
        for path in self.stage.rglob("*"):
            if path.is_file():
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o755 if path.name == "kapp" else 0o444)
        with self.assertRaises(ValueError):
            guest.pack("tools", self.prepared, [])
        builder = runpy.run_path(str(ROOT / "scripts/build_compat_rootfs.py"))
        path = self.root / "stamp"
        builder["write_inputs_stamp"](path, "f"*64, None, None, guest_services={}, x64_guest=expected)
        self.assertEqual(json.loads(path.read_bytes())["x64_guest"], expected)

    def test_fixture_approval_covers_every_selected_input_through_installation(self):
        # This tests collection identity and storage only. Fixtures are data.
        # No compiler, VM, signing key or native foreign executable is involved.
        verify = runpy.run_path(str(ROOT / "scripts/build_compat_rootfs.py"))["x64_guest_inputs"]
        directory = ROOT / "tests/fixtures/dawn-cpp"
        sources = sorted(p for p in directory.iterdir() if p.suffix in {".cpp", ".hpp", ".map", ".def"})
        self.assertTrue(sources)
        for offset in range(0, len(sources), 16):
            batch = sources[offset:offset + 16]
            label = f"cpp-{offset}"
            files = [f"{path.name}={path}" for path in batch]
            stamp = guest.pack(label, self.prepared, self.files, selections=files)
            raw = (self.store / label / "manifest.json").read_bytes()
            role = f"x64/{label}/manifest.json"
            approved = {role: hashlib.sha384(raw).hexdigest()}
            self.assertEqual(verify(vars(guest), label, approved), stamp)

            # An approval for the earlier manifest without selected files
            # cannot be reused. Also reject a reader that drops the files
            # between approval and staging, even with the right approval.
            earlier = json.loads(raw)
            del earlier["inputs"]
            old = json.dumps(earlier, sort_keys=True, indent=2).encode() + b"\n"
            with self.assertRaisesRegex(ValueError, "approval"):
                verify(vars(guest), label, {role: hashlib.sha384(old).hexdigest()})
            incomplete = {k: v for k, v in stamp.items() if k != "inputs"}
            with self.assertRaisesRegex(ValueError, "manifest changed"):
                verify({**vars(guest), "inputs": lambda _: incomplete}, label, approved)

            stage = self.stage / label
            self.assertEqual(guest.install(stage, label), stamp)
            installed = stage / guest.DATA / "inputs"
            self.assertEqual(set(stamp["inputs"]), {p.name for p in batch})
            self.assertEqual(set(stamp["inputs"]), {p.name for p in installed.iterdir()})
            for source in batch:
                with self.subTest(source=source.name):
                    data = source.read_bytes()
                    item = installed / source.name
                    self.assertEqual(stamp["inputs"][source.name], {
                        "sha256": hashlib.sha256(data).hexdigest(), "size": len(data)})
                    self.assertEqual(item.read_bytes(), data)
                    self.assertEqual(stat.S_IMODE(item.stat().st_mode), 0o444)

    def test_invalid_labels_aliases_headers_links_and_oversize_never_publish(self):
        for label in ("", "A", ".", "../set", "/tmp/a", "two words", "-h", "a"*33):
            with self.subTest(label=label), self.assertRaises(ValueError):
                guest.directory(label)
        for name in ("", "../../a", "b.elf", "A.EXE", "-help", "index.TXT", "a;b", "a"*41):
            with self.subTest(name=name), self.assertRaises(ValueError):
                guest.pack("bad", self.prepared, [*self.files, name+"="+str(self.linux)])
        link = self.root / "link"
        link.symlink_to(self.windows)
        with self.assertRaises(ValueError):
            guest.pack("bad", self.prepared, [f"link={link}"])
        for wrong in (b"", elf(183), pe()[:-1], pe()[:-2]+b"\x02\0"):
            self.linux.write_bytes(wrong)
            with self.assertRaises(ValueError):
                guest.pack("bad", self.prepared, self.files)
        with self.linux.open("wb") as big:
            big.write(elf())
            big.truncate(32*guest.MIB+1)
        with self.assertRaises(ValueError):
            guest.pack("bad", self.prepared, self.files)
        self.assertFalse(self.store.exists())

    def test_changed_source_runner_and_data_are_rejected_before_installation(self):
        guest.pack("tools", self.prepared, self.files)
        with patch.object(guest, "receipt", return_value={}):
            with self.assertRaises(ValueError):
                guest.inputs("tools")
        for path in (self.runner, self.store / "tools/apps/a.exe", self.store / "tools/NOTICES.txt"):
            original = path.read_bytes()
            path.chmod(0o600)
            path.write_bytes(original+b"x")
            with self.assertRaises(ValueError):
                guest.install(self.stage, "tools")
            self.assertFalse(self.stage.exists())
            path.write_bytes(original)
        # Nothing already in the image is overwritten and no link is followed.
        data = self.stage / guest.DATA
        data.mkdir(parents=True)
        (data / "b.elf").write_bytes(b"busy")
        with self.assertRaises(ValueError):
            guest.install(self.stage, "tools")
        self.assertEqual((data / "b.elf").read_bytes(), b"busy")
        self.assertFalse((self.stage / "usr/local").exists())
        (data / "b.elf").unlink()
        (self.stage / "usr/local").symlink_to(self.root)
        with self.assertRaises(ValueError):
            guest.install(self.stage, "tools")
        self.assertFalse((self.root / "bin/kapp").exists())

    def test_recording_disallows_network_and_other_profiles(self):
        recorder = runpy.run_path(str(ROOT / "scripts/kagiroi_dawn_record.py"))
        script = self.root / "actions.json"
        script.write_text('{"version":1,"steps":[{"op":"wait","ms":2}]}')
        for other in ("--release", "--no-build", "--with-net", "--windows-guest", "--release-display-carrier"):
            with self.subTest(other=other), contextlib.redirect_stderr(io.StringIO()) as errors:
                status = recorder["main"](["record", "--out", "out/review/unreachable",
                                           "--script", str(script), "--x64-guest", "tools", other])
                self.assertNotEqual(status, 0)
                self.assertIn("x64_requires_offline_dev_desktop", errors.getvalue())


if __name__ == "__main__":
    unittest.main()
