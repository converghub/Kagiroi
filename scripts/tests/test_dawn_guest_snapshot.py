import json
import os
from pathlib import Path
import runpy
import shutil
import tempfile
import unittest

BUILD = Path(__file__).resolve().parents[2] / "xtask/support/self_host/dawn_hello_build.py"
ENTRY = BUILD.parents[3] / "libraryOS/common/src/dawn_build/entry.py"
entry = runpy.run_path(str(ENTRY))
workspace_digest = entry["workspace_digest"]
builder = runpy.run_path(str(BUILD))
snapshot = builder["snapshot"]
single_snapshot = builder["single_snapshot"]


class SnapshotTest(unittest.TestCase):
    def test_shared_inventory_cannot_escape_or_open_a_fifo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            inv = root / "inventory"
            for names in (["../file"], ["/outside"], ["src//main.rs"], ["a", "a"]):
                inv.write_text(json.dumps(names))
                with self.subTest(names=names), self.assertRaises(ValueError):
                    workspace_digest(root, inv)
            inv.unlink()
            os.mkfifo(inv)
            with self.assertRaises(ValueError):
                workspace_digest(root, inv)

    def test_single_candidate_distinguishes_edits_and_never_builds_unexpected_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            source = root / "s2a-source"
            app = Path("apps/hello_world")
            main = app / "src/main.rs"
            (source / main.parent).mkdir(parents=True)
            original = b'const GREETING: &[u8] = b"Hello from Kagiroi User Space!\\n";\n'
            changed = original.replace(b"Hello from Kagiroi User Space!", b"Hello from Dawn!")
            (source / main).write_bytes(original)
            (source / app / "Cargo.toml").write_text('path = "../../libraryOS/linux_compat"')
            (source / app / "build.rs").write_bytes(b"build script")
            (source / "app-workspace.toml").write_bytes(b"[workspace]\n")
            (source / "Cargo.lock").write_bytes(b"lock")
            inventory = source / "app-files.json"
            inventory.write_text(json.dumps(["src/main.rs", "Cargo.toml", "build.rs"]))
            shutil.copyfile(BUILD.with_name("s2a_project.py"), root / "s2a_project.py")
            shutil.copyfile(BUILD.with_name("s1b_guest.py"), root / "self-host-s1b.py")
            work = root / "work"
            runpy.run_path(str(root / "s2a_project.py"))["prepare"](source, work)
            config = runpy.run_path(str(root / "self-host-s1b.py"))["CONFIG"]
            (work / ".cargo").mkdir()
            (work / ".cargo/config.toml").write_bytes(config.replace(b"s1b-vendor", b"s2a-vendor"))

            def trial(mode, text="Hello from Dawn!"):
                dest = Path(tempfile.mkdtemp(dir=root))
                shared = workspace_digest(work, inventory)
                digest = single_snapshot(dest, inventory, mode, text, shared)
                self.assertEqual((dest / main).read_bytes(), changed)
                return digest

            pristine = workspace_digest(work, inventory)
            self.assertEqual(pristine, snapshot(work, root / "frozen", inventory))
            proposal = trial("--try-greeting")
            self.assertEqual((work / main).read_bytes(), original)
            with self.assertRaises(ValueError):
                trial("--check-edit")
            for bad in ('quote"', "bad\\n", "Hello from Kagiroi User Space!"):
                with self.subTest(text=bad), self.assertRaises(ValueError):
                    trial("--try-greeting", bad)
            (work / main).write_bytes(changed)
            # Attaching changes what the process sees. Only the shared tree
            # had the edit, and that tree need not remain mounted.
            edited = workspace_digest(work, inventory)
            self.assertEqual(edited, proposal)
            self.assertNotEqual(edited, pristine)
            (work / main).write_bytes(original)
            after = root / "after"
            self.assertEqual(single_snapshot(after, inventory, "--check-edit", "Hello from Dawn!", edited),
                             proposal)
            self.assertEqual((source / main).read_bytes(), original)
            (work / main).write_bytes(changed)
            self.assertEqual(trial("--check-edit"), proposal)
            self.assertEqual((work / main).read_bytes(), changed)
            with self.assertRaises(ValueError):
                trial("--try-greeting")
            for path in builder["input_paths"](inventory):
                before = (work / path).read_bytes()
                (work / path).write_bytes(before + b"!")
                with self.subTest(path=path), self.assertRaisesRegex(ValueError, "unexpected workspace"):
                    trial("--check-edit")
                if path != main:
                    (work / main).write_bytes(original)
                    with self.subTest(path=path), self.assertRaisesRegex(ValueError, "unexpected workspace"):
                        trial("--try-greeting")
                    (work / main).write_bytes(changed)
                (work / path).write_bytes(before)
            (work / main).unlink()
            (work / main).symlink_to(source / main)
            with self.assertRaises(OSError):
                trial("--try-greeting")


if __name__ == "__main__":
    unittest.main()
