#!/usr/bin/env python3
"""Exercise the offline identity gate on a small, independent workspace."""

import json
import runpy
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
CHECK = runpy.run_path(str(ROOT / "scripts/kagiroi_check_identity.py"))["check"]
HARNESS = "libraryOS/kagiroi_rt/tests/no_std_harness/Cargo.lock"


def setUpModule():
    print(CHECK(ROOT))


def entry(name):
    # Cargo's field order and newline conventions are not significant.
    return f'[[package]]\r\nversion = "1.2.3"\r\nname = "{name}"\r\n'


class IdentityTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.write("Cargo.toml", """\
[workspace]
members = ["example", "independent"]
[workspace.package]
version = "1.2.3"
license = "Apache-2.0"
[workspace.metadata.kagiroi]
active_track = "autogenesis-reactor"
active_milestone_id = "autogenesis-m3.1"
""")
        self.write("example/Cargo.toml", '[package]\nname = "example"\nlicense.workspace = true\nversion.workspace = true\n')
        self.write("independent/Cargo.toml", '[package]\nname = "independent"\nlicense.workspace = true\nversion = "4.5.6"\n')
        self.write("Cargo.lock", entry("kagiroi_rt") + entry("example"))
        self.write(HARNESS, entry("kagiroi_rt"))
        self.write("rust-toolchain.toml", '[toolchain]\nchannel = "nightly-2026-02-04"\n')
        package = {"name": "kagiroi", "version": "1.2.3"}
        self.write("package.json", json.dumps(package))
        self.write("package-lock.json", json.dumps({**package, "packages": {"": package}}))

    def write(self, filename, text):
        path = self.root / filename
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode())

    def rejects(self, filename, before, after, message):
        path = self.root / filename
        original = path.read_bytes()
        self.assertIn(before.encode(), original)
        try:
            path.write_bytes(original.replace(before.encode(), after.encode(), 1))
            with self.assertRaisesRegex(ValueError, message):
                CHECK(self.root)
        finally:
            path.write_bytes(original)

    def test_all_packages_inherit_the_project_license(self):
        self.rejects("Cargo.toml", "Apache-2.0", "ISC", "workspace.package.license")
        for crate in ("example", "independent"):
            self.rejects(f"{crate}/Cargo.toml", "license.workspace = true",
                         "license.workspace = false", "license.workspace")

    def test_only_local_inheriting_entries_count(self):
        # A registry version of the same name is not an ambiguous local entry.
        registry = entry("example").replace("1.2.3", "7.0.0") + 'source = "registry+example"\n'
        self.write("Cargo.lock", registry + (self.root / "Cargo.lock").read_text())
        self.assertIn("inheriting_members=1", CHECK(self.root))

    def test_unrelated_tables_do_not_supply_values(self):
        self.rejects("Cargo.toml", "metadata.kagiroi", "metadata.other", "metadata.kagiroi")
        self.rejects("rust-toolchain.toml", "[toolchain]", "[other]", "toolchain.channel")

    def test_version_and_milestone_are_different_grammars(self):
        for bad in ("01.2.3", "1.2.3-rc.1", "1.2"):
            self.rejects("Cargo.toml", "1.2.3", bad, "plain X.Y.Z")
        for bad in ("autogenesis-m03.1", "autogenesis-m3.2"):
            self.rejects("Cargo.toml", "autogenesis-m3.1", bad, "active_milestone_id")
        self.rejects("Cargo.toml", "autogenesis-reactor", "other", "active_track")

    def test_milestone_rejects_embedded_semver_independently(self):
        for bad in ("3.1.0", "autogenesis-m3.1.0", "a2.3.4-m1.0"):
            self.rejects("Cargo.toml", "autogenesis-m3.1", bad, "must not contain X.Y.Z")

    def test_rejects_retired_metadata_even_with_indentation(self):
        for key in ("product_epoch", "active_milestone"):
            self.rejects("Cargo.toml", "active_track", f'  {key} = "old"\nactive_track', "retired")

    def test_harness_pins_the_local_runtime(self):
        self.rejects(HARNESS, "1.2.3", "0.1.2", "kagiroi_rt")

    def test_root_lock_missing_duplicate_and_outdated(self):
        for name in ("example", "kagiroi_rt"):
            local = entry(name)
            for replacement in ("", local * 2, local.replace("1.2.3", "0.0.0")):
                with self.subTest(name=name, replacement=replacement):
                    self.rejects("Cargo.lock", local, replacement, name)

    def test_unreadable_inheritance_is_not_an_independent_version(self):
        for bad in ("false", "1"):
            self.rejects("example/Cargo.toml", "version.workspace = true",
                         f"version.workspace = {bad}", "version.workspace")
        self.rejects("example/Cargo.toml", "version.workspace = true", "", "package.version")
        self.rejects("Cargo.toml", '"example",', '"example", "example",', "duplicate workspace")

    def test_npm_root_and_packages_entry(self):
        for filename in ("package.json", "package-lock.json"):
            self.rejects(filename, "kagiroi", "different", "name")
            self.rejects(filename, "1.2.3", "9.9.9", "version")
        self.rejects("package-lock.json", '"":', '"extra":', "packages")
        self.rejects("package-lock.json", '"": {', '"": {"version": "1", ', "duplicate JSON key")

    def test_json_extension_numbers_are_invalid_even_in_other_fields(self):
        for bad in ("NaN", "Infinity", "-Infinity"):
            self.rejects("package-lock.json", "{", '{"unused": ' + bad + ', ', "invalid JSON number")

    def test_toolchain_requires_a_calendar_date(self):
        for bad in ("stable", "nightly", "nightly-2025-02-29"):
            self.rejects("rust-toolchain.toml", "nightly-2026-02-04", bad, "date-pinned")

    def test_input_errors_identify_the_file(self):
        self.rejects("example/Cargo.toml", "[package]", "[package", "example/Cargo.toml")
        (self.root / HARNESS).unlink()
        with self.assertRaisesRegex(ValueError, HARNESS):
            CHECK(self.root)


if __name__ == "__main__":
    unittest.main()
