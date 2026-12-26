"""Verify source selection for guest self-host builds."""
import contextlib
import errno
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import tomllib
import unittest
from unittest.mock import patch
import zipfile

ROOT = Path(__file__).resolve().parents[2]
SOURCES = runpy.run_path(str(ROOT / "xtask/support/self_host/s3_sources.py"))
APPLICATION_INPUTS = runpy.run_path(str(ROOT / "scripts/kagiroi_self_host_app_inputs.py"))


class SourceSelection(unittest.TestCase):
    def test_prepare_checks_archived_source_and_leaves_generated_files_to_the_guest(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            seed = root / "seed"
            seed.mkdir()
            manifests = {"Cargo.toml": b'patch = { path = "../s3-probes/example" }', "Cargo.lock": b"lock"}
            entries = {"crate/src/lib.rs": b"guest source" * 15000, "crate/src/empty.rs": b"",
                       "crate/src/other.rs": b"short", "gen/spec.rs": b"generated"}
            expected = {name: hashlib.sha256(data).hexdigest()
                        for name, data in {**entries, **manifests}.items()}
            for name, data in manifests.items():
                (seed / name).write_bytes(data)
            (seed / "guest-source-files.json").write_text(json.dumps(expected))
            with zipfile.ZipFile(seed / "sources.zip", "x", zipfile.ZIP_DEFLATED) as archive:
                for name, data in entries.items():
                    archive.writestr(name, data)
            checkout = root / "valid"
            large = set()
            observed = SOURCES["prepare"](seed, checkout, large_members=large)
            self.assertEqual(large, {"crate/src/lib.rs"})
            self.assertEqual((checkout / "crate/src/lib.rs").read_bytes(), entries["crate/src/lib.rs"])
            self.assertFalse((checkout / "gen/spec.rs").exists())
            self.assertEqual(observed["gen/spec.rs"], expected["gen/spec.rs"])
            self.assertEqual(observed["Cargo.toml"], hashlib.sha256((checkout / "Cargo.toml").read_bytes()).hexdigest())
            generated = checkout / "gen/spec.rs"
            generated.parent.mkdir()
            generated.write_bytes(entries["gen/spec.rs"])
            tree = hashlib.sha256()
            for name in sorted(observed):
                tree.update(name.encode() + b"\0" + hashlib.sha256((checkout / name).read_bytes()).digest())
            self.assertEqual(SOURCES["verify"](checkout, observed), tree.hexdigest())
            image = runpy.run_path(str(ROOT / "xtask/support/self_host/s3_image.py"))
            options = dict(large_members=large, digest_large=image["digest_artifact"])
            self.assertEqual(SOURCES["verify"](checkout, observed, **options), tree.hexdigest())
            with (checkout / "crate/src/lib.rs").open("r+b") as changed:
                changed.seek(-1, 2)
                changed.write(b"!")
            with self.assertRaisesRegex(ValueError, "crate/src/lib.rs"):
                SOURCES["verify"](checkout, observed, **options)
            (checkout / "crate/src/lib.rs").write_bytes(entries["crate/src/lib.rs"])
            (checkout / "crate/src/other.rs").write_bytes(b"shorX")
            with self.assertRaisesRegex(ValueError, "crate/src/other.rs"):
                SOURCES["verify"](checkout, observed)
            for case, inventory in [("absent", {**expected, "missing.rs": expected["gen/spec.rs"]}),
                                    ("changed", {**expected, "crate/src/lib.rs": "0" * 64})]:
                (seed / "guest-source-files.json").write_text(json.dumps(inventory))
                with self.subTest(case=case), self.assertRaises(ValueError):
                    SOURCES["prepare"](seed, root / case)

    def test_parent_wire_preserves_the_default_and_rejects_unknown_selectors(self):
        binding = bytes([3]) * 32 + b"a" * 32
        decode = SOURCES["source_selection"]
        self.assertEqual(decode(b"KGBP0001" + binding), "original")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x10"), "evolve_updater")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x20"), "evolve_features")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x21"), "replay_features")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x30"), "extend_recovery")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x40"), "swap_supervisor")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x50"), "evolve_packer")
        self.assertEqual(decode(b"KGBP0002" + binding + b"\x51"), "replay_packer")
        for tag, expected in [(1, "one_process"), (2, "two_processes"), (3, "compile_probe"), (4, "codegen_diagnostic"), (5, "edit_one_process"), (6, "edit_service")]:
            self.assertEqual(decode(b"KGBP0002" + binding + bytes([tag])), expected)
        for invalid in [b"KGBP0002" + binding, b"KGBP0002" + binding + b"\x07",
                        b"KGBP0002" + binding + b"\x11", b"KGBP0001" + binding + b"\x10",
                        b"KGBP0002" + binding + b"\x1f", b"KGBP0002" + binding + b"\x22",
                        b"KGBP0001" + binding + b"\x20", b"KGBP0001" + binding + b"\x21",
                        b"KGBP0001" + binding + b"\x50", b"KGBP0001" + binding + b"\x51",
                        b"KGBP0002" + binding + b"\x4f", b"KGBP0002" + binding + b"\x52",
                        b"KGBP0002" + binding + b"\x20\x21",
                        b"KGBP0001" + binding + b"\x01", b"KGBP0001" + b"\0" * 64]:
            with self.assertRaises(ValueError):
                decode(invalid)


class RegistryCacheTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name).resolve()
        self.target = root / "guest/example-1.0.0.crate"
        self.cache = root / "registry"
        self.cache.mkdir()
        self.source = self.cache / self.target.name
        self.content = b"verified archive"
        self.source.write_bytes(self.content)
        self.archives = {self.target: hashlib.sha256(self.content).hexdigest()}

    def stage(self):
        APPLICATION_INPUTS["stage_registry_cache"](self.archives, self.cache)

    def test_interruption_leaves_no_partial_archive_and_retries_are_idempotent(self):
        def interrupt(inp, out):
            out.write(inp.read(3))
            raise OSError(errno.ENOSPC, "no space")

        with patch("shutil.copyfileobj", interrupt), self.assertRaises(OSError):
            self.stage()
        self.assertEqual(list(self.target.parent.iterdir()), [])
        self.stage()
        with patch("shutil.copyfileobj", side_effect=AssertionError("copied twice")):
            self.stage()
        self.assertEqual(self.target.read_bytes(), self.content)

    def test_changed_copy_is_rejected_before_publication(self):
        with patch("shutil.copyfileobj", lambda inp, out: out.write(b"changed")):
            with self.assertRaises(ValueError):
                self.stage()
        self.assertEqual(list(self.target.parent.iterdir()), [])

    def test_invalid_source_prevents_staging_any_archives(self):
        second = self.target.with_name("second-1.0.0.crate")
        self.archives[second] = self.archives[self.target]
        (self.cache / second.name).write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.stage()
        self.assertFalse(self.target.parent.exists())

    def test_existing_archive_must_match_both_the_source_and_the_lock(self):
        self.stage()
        self.source.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.stage()
        self.assertEqual(self.target.read_bytes(), self.content)
        self.source.write_bytes(self.content)
        self.target.write_bytes(b"other")
        with self.assertRaises(ValueError):
            self.stage()
        self.assertEqual(self.target.read_bytes(), b"other")

    def test_indirect_input_and_output_are_rejected_even_for_matching_bytes(self):
        real = self.source.rename(self.cache / "other")
        self.source.symlink_to(real)
        with self.assertRaises(ValueError):
            self.stage()
        self.source.unlink()
        real.rename(self.source)
        self.target.parent.symlink_to(self.cache, target_is_directory=True)
        with self.assertRaises(ValueError):
            self.stage()
        self.target.parent.unlink()
        self.target.parent.mkdir()
        self.target.symlink_to(self.source)
        with self.assertRaises(ValueError):
            self.stage()
        self.assertTrue(self.target.is_symlink())

    def test_concurrent_publication_is_verified_and_never_overwritten(self):
        def race(staged, path):
            path.write_bytes(winner)
            raise FileExistsError

        with patch("os.link", race):
            winner = b"other"
            with self.assertRaises(ValueError):
                self.stage()
            self.assertEqual(self.target.read_bytes(), winner)
            self.target.unlink()
            winner = self.content
            self.stage()
            self.assertEqual(self.target.read_bytes(), winner)


class GuestAppInputsTests(unittest.TestCase):
    def test_both_app_profiles_stage_only_the_two_abi_wire_inputs_and_stamp_their_bytes(self):
        embedded = {
            Path("abi/src/kex_dev_ml_dsa_87.pub"): b"fixture",
            Path("abi/src/kex_release_ml_dsa_87.spki"): b"",
        }
        wire = (ROOT / "abi/src/kex_wire.rs").read_text()
        for path in embedded:
            self.assertIn(f'include_bytes!("{path.name}")', wire)
        for profile in ("s2a", "s2b"):
            project = APPLICATION_INPUTS["GuestProject"](profile)
            with self.subTest(profile=profile), tempfile.TemporaryDirectory() as tmp, contextlib.chdir(tmp):
                # Keep the source and destination synthetic. Registry inputs
                # are independently checked by the locked-archive tests.
                script = Path("scripts/kagiroi_self_host_app_inputs.py")
                others = [Path("abi/src/unrelated.pub"), Path("abi/src/other.spki")]
                files = [script, Path("Cargo.toml"), Path("Cargo.lock"), project.lock,
                         *project.drivers, APPLICATION_INPUTS["PROBE"], Path("apps/pkg/catalog.tsv"),
                         Path("gen/libos_xchan.rs"), *(p / "Cargo.toml" for p in project.members),
                         *embedded, *others]
                for path in files:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(embedded.get(path, b"# fixture\n"))
                stage = Path("stage")
                with patch.dict(project.snapshot.__globals__, __file__=str(script.resolve())), \
                        patch.object(project, "archives", return_value={}):
                    stamp = project.snapshot()
                    project.install_workspace(stage)
                    for path, content in embedded.items():
                        self.assertEqual(stamp[str(path)], hashlib.sha256(content).hexdigest())
                        self.assertEqual((stage / path).read_bytes(), content)
                        path.write_bytes(content + b"changed")
                        self.assertNotEqual(project.snapshot()[str(path)], stamp[str(path)])
                        path.write_bytes(content)
                for path in others:
                    self.assertNotIn(str(path), stamp)
                    self.assertFalse((stage / path).exists())

    def test_both_app_profiles_refuse_missing_indirect_and_non_file_abi_inputs_before_staging(self):
        names = ("kex_dev_ml_dsa_87.pub", "kex_release_ml_dsa_87.spki")
        for profile in ("s2a", "s2b"):
            project = APPLICATION_INPUTS["GuestProject"](profile)
            for name in names:
                for kind in ("absent", "directory", "linked", "linked-parent"):
                    with self.subTest(profile=profile, name=name, kind=kind), \
                            tempfile.TemporaryDirectory() as tmp, contextlib.chdir(tmp):
                        source = Path("abi/src")
                        actual = Path("abi/real") if kind == "linked-parent" else source
                        actual.mkdir(parents=True)
                        for item in names:
                            if item != name or kind == "linked-parent":
                                (actual / item).write_bytes(b"fixture")
                        if kind == "linked-parent":
                            source.symlink_to("real", target_is_directory=True)
                        elif kind == "directory":
                            (source / name).mkdir()
                        elif kind == "linked":
                            (source / "other").write_bytes(b"unrelated")
                            (source / name).symlink_to("other")
                        with patch.dict(project.snapshot.__globals__, __file__="inputs.py"):
                            with self.assertRaisesRegex(ValueError, "non-regular ABI input"):
                                project.snapshot()
                        stage = Path("stage")
                        with self.assertRaisesRegex(ValueError, "non-regular ABI input"):
                            project.install_workspace(stage)
                        self.assertFalse(stage.exists())

    def test_all_guest_registry_archives_match_the_workspace_pins(self):
        # Check transitive registry versions and checksums before the builder
        # looks for any downloaded archives. No rootfs or network is required.
        kernel = runpy.run_path(str(ROOT / "scripts/kagiroi_self_host_kernel_inputs.py"))
        with contextlib.chdir(ROOT):
            for profile in ("s2a", "s2b", "s3"):
                with self.subTest(profile=profile):
                    project = (kernel["KernelProject"]() if profile == "s3"
                               else APPLICATION_INPUTS["GuestProject"](profile))
                    self.assertTrue(project.archives())

    def test_kernel_guest_lock_tracks_workspace_dependencies_for_all_targets(self):
        # Cargo --locked resolves target-specific dependencies too, even when
        # building the AArch64 image. The smaller guest lock can omit versions
        # from dependency names when exactly one package satisfies the name.
        inputs = runpy.run_path(str(ROOT / "scripts/kagiroi_self_host_kernel_inputs.py"))
        project = inputs["KernelProject"]()

        def dependencies(lock):
            packages = tomllib.loads(lock.read_text())["package"]
            versions = {}
            for package in packages:
                versions.setdefault(package["name"], set()).add(package["version"])

            def resolve(edge):
                name, *details = edge.split()
                if details:
                    self.assertIn(details[0], versions[name])
                    return name, details[0]
                self.assertEqual(len(versions[name]), 1, edge)
                return name, next(iter(versions[name]))

            return {p["name"]: sorted(resolve(d) for d in p.get("dependencies", ()))
                    for p in packages if "source" not in p}

        guest = dependencies(ROOT / project.lock)
        workspace = dependencies(ROOT / "Cargo.lock")
        for member in project.members:
            name = tomllib.loads((ROOT / member / "Cargo.toml").read_text())["package"]["name"]
            with self.subTest(package=name):
                self.assertEqual(guest[name], workspace[name])

    def test_kernel_archive_ships_the_package_catalog(self):
        # install_workspace puts every one of these paths in the archive.
        inputs = runpy.run_path(str(ROOT / "scripts/kagiroi_self_host_kernel_inputs.py"))
        shipped = inputs["source_paths"](ROOT, inputs["KernelProject"]().members)
        self.assertIn(Path("apps/pkg/catalog.tsv"), set(shipped))

    def test_local_dependencies_are_shipped_with_each_guest_app_profile(self):
        with contextlib.chdir(ROOT):
            for profile in ("s2a", "s2b"):
                with self.subTest(profile=profile):
                    project = APPLICATION_INPUTS["GuestProject"](profile)
                    manifests = {
                        path.resolve()
                        for path in APPLICATION_INPUTS["repo_files"](project.members)
                        if path.name == "Cargo.toml"
                    }
                    for manifest in manifests:
                        package = tomllib.loads(manifest.read_text())
                        for target in (package, *package.get("target", {}).values()):
                            for table in ("dependencies", "build-dependencies", "dev-dependencies"):
                                for dependency in target.get(table, {}).values():
                                    if isinstance(dependency, dict) and "path" in dependency:
                                        dependency_dir = manifest.parent / dependency["path"]
                                        required = (dependency_dir / "Cargo.toml").resolve()
                                        self.assertIn(required, manifests, str(manifest.relative_to(ROOT)))

                    lock = tomllib.loads(project.lock.read_text())
                    packages = {package["name"]: package for package in lock["package"]}
                    self.assertIn("kagiroi_vfs", packages["linux_compat"]["dependencies"])
                    self.assertCountEqual(packages["kagiroi_vfs"]["dependencies"], ["abi", "sha2"])
                    files = set(APPLICATION_INPUTS["repo_files"](project.members))
                    self.assertIn(Path("apps/pkg/catalog.tsv"), files)
                    for resource in ("codex_owner_helper.py", "dawn-us.xkb", "dawn_build/entry.py"):
                        self.assertIn(Path("libraryOS/common/src") / resource, files)

if __name__ == "__main__":
    unittest.main()
