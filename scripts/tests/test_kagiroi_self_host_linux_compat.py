"""Regress the workspace device representation seen by the guest Cargo build script."""
import errno
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HELPER = Path(__file__).resolve().parents[2] / "kernel/build_support/guest_linux_compat.py"
SPEC = importlib.util.spec_from_file_location("guest_linux_compat", HELPER)
GUEST = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(GUEST)


class WorkspaceProduct(unittest.TestCase):
    def test_only_the_two_exact_representations_match(self):
        for generation in (1, 37, (1 << 63) - 1):
            device = (1 << 63) | generation
            for observed in (device, device - (1 << 64)):
                GUEST.require_workspace_device(observed, generation, "test")
            for observed in (generation, device ^ 1, device + (1 << 64), device - (2 << 64)):
                with self.subTest(observed=observed), self.assertRaisesRegex(ValueError, "device"):
                    GUEST.require_workspace_device(observed, generation, "test")
        for generation in (-1, 0, 1 << 63):
            with self.assertRaisesRegex(ValueError, "invalid workspace generation"):
                GUEST.require_workspace_device(1 << 63, generation, "test")

    def test_copy_checks_each_object_and_preserves_the_producer_digest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            artifact = root / "target/aarch64-unknown-none/dev-fast/linux_compat_guest"
            artifact.parent.mkdir(parents=True)
            snapshot = root / "out/guest-linux-compat.elf"
            snapshot.parent.mkdir()
            data = b"\x7fELF" + bytes(range(256)) * 2048 + b"\x81"
            artifact.write_bytes(data)
            receipt = root / "linux-compat-producer.json"
            record = dict(pid=1, target="aarch64-unknown-none", program="linux_compat_guest",
                          package_id=f"path+file://{root}/checkout/libraryOS/linux_compat_guest_app#1",
                          features=["self-build-workspace"], sha256=hashlib.sha256(data).hexdigest())
            receipt.write_text(json.dumps(record))
            generation = 37
            signed = generation - (1 << 63)
            devices = {snapshot.parent: signed, receipt: signed, artifact: signed}
            artifact_ino = artifact.stat().st_ino
            real_stat, real_fstat = Path.stat, os.fstat

            def path_stat(path, *args, **kwargs):
                if path in devices:
                    return SimpleNamespace(st_dev=devices[path])
                return real_stat(path, *args, **kwargs)

            def fd_stat(fd):
                meta = real_fstat(fd)
                if meta.st_ino == artifact_ino:
                    return SimpleNamespace(st_dev=devices[artifact], st_mode=meta.st_mode, st_size=meta.st_size)
                return meta

            with (patch.object(GUEST, "WORKSPACE", root), patch.object(Path, "stat", path_stat),
                  patch.object(os, "fstat", fd_stat)):
                for path, role in ((snapshot.parent, "snapshot directory"), (receipt, "producer record"),
                                   (artifact, "LinuxCompat binary")):
                    with self.subTest(role=role), patch.dict(devices, {path: signed + 1}):
                        with self.assertRaisesRegex(ValueError, role):
                            GUEST.copy_product(generation, artifact, snapshot)
                        self.assertFalse(snapshot.exists())
                with self.assertRaisesRegex(ValueError, "artifact path"):
                    GUEST.copy_product(generation, receipt, snapshot)
                receipt.write_text(json.dumps({**record, "sha256": "0" * 64}))
                with self.assertRaisesRegex(ValueError, "bytes changed"):
                    GUEST.copy_product(generation, artifact, snapshot)
                self.assertFalse(snapshot.exists())
                receipt.write_text(json.dumps(record))
                def partial_clone(src, dst, limit):
                    if os.lseek(src, 0, os.SEEK_CUR):
                        raise OSError(errno.EXDEV, "test fallback after a prefix")
                    return os.write(dst, os.read(src, min(limit, 95)))

                with patch.object(os, "copy_file_range", partial_clone, create=True):
                    GUEST.copy_product(generation, artifact, snapshot)
                self.assertEqual(snapshot.read_bytes(), data)
                snapshot.unlink()
                for result in (0, len(data) + 1):
                    with patch.object(os, "copy_file_range", return_value=result, create=True):
                        with self.assertRaisesRegex(OSError, "short LinuxCompat clone"):
                            GUEST.copy_product(generation, artifact, snapshot)
                    self.assertFalse(snapshot.exists())
                def corrupt_clone(src, dst, limit):
                    raw = os.read(src, limit)
                    return os.write(dst, bytes(len(raw)))

                with patch.object(os, "copy_file_range", corrupt_clone, create=True):
                    with self.assertRaisesRegex(ValueError, "bytes changed"):
                        GUEST.copy_product(generation, artifact, snapshot)
                    self.assertFalse(snapshot.exists())
                GUEST.copy_product(generation, artifact, snapshot)
                self.assertEqual(snapshot.read_bytes(), data)
                with self.assertRaises(FileExistsError):
                    GUEST.copy_product(generation, artifact, snapshot)
                self.assertEqual(snapshot.read_bytes(), data)


if __name__ == "__main__":
    unittest.main()
