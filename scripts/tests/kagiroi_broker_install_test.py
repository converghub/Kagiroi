#!/usr/bin/env python3
"""Tests of scripts/kagiroi_broker_install.py (the per-checkout standard-entry
bootstrap) with a fake cargo in a fixture repository.

The real build and the binary's own lock check are covered by the Rust unit
tests of `tools/kagiroi_broker/src/entry_lock.rs` and by the live install
recorded in plan §12.31; this file pins the installer's refusal and lock
shape without compiling anything.  Diagnostic only.
"""

import errno
import json
import importlib.util
import os
import platform
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
CONTRACT = json.loads((ROOT / "xtask/support/broker-entry.v1.json").read_text())
POLICY = json.loads((ROOT / "xtask/support/broker-policy.v1.json").read_text())
GIT = POLICY["preexec"]["os_owned_runtime"]["platforms"].get(
    "Darwin" if sys.platform == "darwin" else "Linux", {}).get("git", "/usr/bin/git")

FAKE_CARGO = """#!/bin/sh
if [ "$1" = "-V" ]; then echo "cargo 0.0.0-fake"; exit 0; fi
[ "$1" = "install" ] || exit 9
echo "$@" > "$FAKE_LOG"
printf '%s' "$CARGO_ENCODED_RUSTFLAGS" > "$FAKE_ENV_LOG"
root=""
target=""
target_dir=""
profile=""
while [ $# -gt 0 ]; do
  if [ "$1" = "--root" ]; then root=$2; fi
  if [ "$1" = "--target" ]; then target=$2; fi
  if [ "$1" = "--target-dir" ]; then target_dir=$2; fi
  if [ "$1" = "--profile" ]; then profile=$2; fi
  shift
done
mkdir -p "$root/bin"
cat > "$root/bin/kagiroi-broker" <<'EOF'
#!/bin/sh
[ "$1" = "--print-source-generation" ] || exit 9
echo '{"schema":"kagiroi.build_source_generation.v1","algorithm":"sha256","digest":"sha256:0000000000000000000000000000000000000000000000000000000000000000"}'
EOF
chmod "${FAKE_MODE:-0755}" "$root/bin/kagiroi-broker"
if [ "$FAKE_LAYOUT" = "new" ]; then
  unit="$target_dir/$target/$profile/build/kagiroi_broker/0123456789abcdef"
  fingerprints="$unit/fingerprint"
  executable="$unit/out/kagiroi_broker"
else
  fingerprints="$target_dir/$target/$profile/.fingerprint/kagiroi_broker-fixture"
  executable="$target_dir/$target/$profile/deps/kagiroi_broker-fixture"
fi
mkdir -p "$fingerprints" "${executable%/*}"
cp "$root/bin/kagiroi-broker" "$executable"
if [ "$FAKE_CONFIG_FLAGS" = "1" ]; then
  printf '%s' '{"features":"[\\"standard-entry\\"]","rustflags":["-Dwarnings"]}' > "$fingerprints/bin-kagiroi-broker.json"
else
  printf '%s' '{"features":"[\\"standard-entry\\"]","rustflags":[]}' > "$fingerprints/bin-kagiroi-broker.json"
fi
exit "${FAKE_EXIT:-0}"
"""
MACHINE = {"arm64": "aarch64"}.get(platform.machine(), platform.machine())
HOST = MACHINE + ("-apple-darwin" if sys.platform == "darwin" else "-unknown-linux-gnu")
FAKE_RUSTC = "#!/bin/sh\necho 'rustc 0.0.0-fake'\necho 'host: " + HOST + "'\n"


@unittest.skipUnless(os.path.exists(GIT), "OS-owned git of the policy")
class InstallTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        base = Path(self.dir.name).resolve()
        self.repo = base / "repo"
        self.bin = base / "bin"
        self.bin.mkdir()
        for name, body in (("cargo", FAKE_CARGO), ("rustc", FAKE_RUSTC)):
            path = self.bin / name
            path.write_text(body)
            path.chmod(0o755)
        (self.repo / "scripts").mkdir(parents=True)
        shutil.copy2(ROOT / "scripts/kagiroi_broker_install.py", self.repo / "scripts")
        for relative in ("xtask/support/broker-entry.v1.json", "xtask/support/broker-policy.v1.json"):
            (self.repo / relative).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / relative, self.repo / relative)
        for relative in CONTRACT["source_inputs"]:
            path = self.repo / relative
            if relative.endswith("/src"):
                path.mkdir(parents=True, exist_ok=True)
                (path / "main.rs").write_text("fn main() {}\n")
            elif not path.exists():
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("# " + relative + "\n")
        (self.repo / ".gitignore").write_text("/out/\n")
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.name=t", "-c", "user.email=t@e", "commit", "-q", "-m", "fixture")
        self.log = base / "cargo.log"
        self.env_log = base / "cargo-env.log"

    def tearDown(self):
        self.dir.cleanup()

    def git(self, *args):
        subprocess.run([GIT, *args], cwd=self.repo, check=True, stdout=subprocess.DEVNULL,
                       env={"PATH": "/usr/bin:/bin", "HOME": "/var/empty", "LC_ALL": "C",
                            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"})

    def install(self, **env):
        result = self.last = subprocess.run(
            ["/usr/bin/python3", "-I", "-S", "scripts/kagiroi_broker_install.py"],
            cwd=self.repo, stdin=subprocess.DEVNULL, capture_output=True, check=False,
            env={"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": "/var/empty", "LC_ALL": "C",
                 "FAKE_LOG": str(self.log), "FAKE_ENV_LOG": str(self.env_log), **env})
        return result.returncode, json.loads(result.stdout)

    def refused(self, reason, cargo_ran=False, **env):
        self.log.unlink(missing_ok=True)
        code, report = self.install(**env)
        self.assertEqual((code, report["blocking_reason"]), (78, reason))
        self.assertEqual(self.log.exists(), cargo_ran)
        self.assertFalse((self.repo / CONTRACT["lock"]).exists())
        return report

    def test_new_layout_binds_verified_fingerprint_to_installed_binary(self):
        # Flags from a Cargo configuration are not erased; they stop the lock.
        report = self.refused("broker_entry_install_rustflags_mismatch", cargo_ran=True,
                              FAKE_LAYOUT="new", FAKE_CONFIG_FLAGS="1")
        self.assertNotIn("-Dwarnings", json.dumps(report))
        code, report = self.install(FAKE_LAYOUT="new")
        self.assertEqual(code, 0, report)
        fingerprints = report["compiler_fingerprints"]
        self.assertEqual(len(fingerprints), 1)
        self.assertIn("/build/kagiroi_broker/0123456789abcdef/fingerprint/",
                      fingerprints[0]["path"])
        self.assertEqual(fingerprints[0]["executable_sha256"], report["binary_sha256"])

    def test_unavailable_toolchain_identifies_the_missing_program(self):
        for program in ("cargo", "rustc"):
            with self.subTest(program=program):
                tool = self.bin / program
                tool.chmod(0o600)
                try:
                    code, report = self.install(PATH=str(self.bin))
                finally:
                    tool.chmod(0o755)
                self.assertEqual(code, 78, report)
                self.assertEqual(report["blocking_reason"], "broker_entry_install_toolchain_unavailable")
                self.assertEqual(report["detail"]["argv"][0], program)
                self.assertFalse((self.repo / CONTRACT["lock"]).exists())

    def test_clean_inputs_install_and_lock_shape(self):
        # An unrelated edit does not block, and an empty wrapper setting is no wrapper.
        (self.repo / "notes.txt").write_text("scratch\n")
        code, report = self.install(RUSTC_WRAPPER="")
        self.assertEqual(code, 0, report)
        self.assertEqual(report["status"], "installed")
        self.assertFalse(report["acceptance_eligible"])
        entry = self.repo / CONTRACT["entry"]
        lock_path = self.repo / CONTRACT["lock"]
        lock = json.loads(lock_path.read_text())
        self.assertEqual(stat.S_IMODE(lock_path.stat().st_mode), 0o600)
        self.assertEqual(lock["schema"], CONTRACT["lock_schema"])
        self.assertEqual(lock["checkout_root"], str(self.repo))
        self.assertEqual(lock["entry"], CONTRACT["entry"])
        self.assertEqual(lock["binary_size"], entry.stat().st_size)
        self.assertEqual(lock["binary_sha256"], report["binary_sha256"])
        self.assertEqual(lock["source"]["inputs"], CONTRACT["source_inputs"])
        self.assertEqual(lock["toolchain"]["cargo"], "cargo 0.0.0-fake")
        self.assertEqual(
            sorted(lock),
            sorted(["schema", "contract", "role", "acceptance_eligible", "release_proof",
                    "direct_merge", "checkout_root", "entry", "binary_sha256", "binary_size",
                    "source", "toolchain", "build"]))
        argv = self.log.read_text().split()
        self.assertEqual(argv[:4], ["install", "--path", "tools/kagiroi_broker", "--locked"])
        self.assertIn("standard-entry", argv)
        self.assertEqual(argv[argv.index("--root") + 1], CONTRACT["install_root"])
        self.assertEqual(lock["build"]["argv"], argv)
        self.assertEqual(lock["build"]["profile"], "broker-entry")
        self.assertEqual(lock["build"]["profile_contract"], CONTRACT["build_profile"])
        self.assertEqual(lock["build"]["target"], HOST)
        self.assertEqual(lock["build"]["rustflags"], [])
        self.assertEqual(self.env_log.read_text(), "")
        self.assertEqual(argv[argv.index("--profile") + 1], "broker-entry")
        self.assertEqual(argv[argv.index("--target") + 1], HOST)
        self.assertIn('profile.broker-entry.panic="abort"', argv)
        self.assertIn('profile.broker-entry.lto="off"', argv)
        self.assertIn('profile.broker-entry.package.kagiroi_broker.codegen-units=16', argv)
        self.assertIn('profile.broker-entry.package."sha2@0.10.8".opt-level=3', argv)
        self.assertEqual(report["build_profile"], lock["build"])
        self.assertEqual(report["compiler_fingerprints"][0]["executable_sha256"], report["binary_sha256"])
        self.assertEqual(set(report["phases_ms"]), {"source_precheck", "toolchain", "cargo_install",
                                                "source_postcheck", "hash_lock_smoke", "total"})
        self.assertTrue(all(value >= 0 for value in report["phases_ms"].values()))

    def test_a_checkout_and_build_under_umask_002_install_an_entry_only_the_owner_writes(self):
        # Git and Cargo leave these modes where a user's default umask is 002.
        for path in self.repo.rglob("*"):
            if ".git" not in path.parts:
                path.chmod(path.stat().st_mode | 0o020)
        previous = os.umask(0o002)
        try:
            code, report = self.install(FAKE_MODE="0775")
        finally:
            os.umask(previous)
        self.assertEqual(code, 0, report)
        self.assertEqual(self.last.stderr, b"")
        for path in (CONTRACT["entry"], "out", "out/cargo"):
            self.assertEqual(stat.S_IMODE((self.repo / path).stat().st_mode) & 0o022, 0, path)
        # What any other user of the host could write is still refused.
        contract = self.repo / "xtask/support/broker-entry.v1.json"
        contract.chmod(0o666)
        code, report = self.install()
        self.assertEqual((code, report["blocking_reason"]), (78, "broker_entry_install_json_invalid"))
        self.assertIn("chmod go-w", self.last.stderr.decode())

    def test_ambient_build_overrides_are_refused_before_build(self):
        # #239 K2-1: the bootstrap is uncached; only the broker provider may
        # set a wrapper, and it does not exist before the broker.
        for name, reason in [
                ("CARGO_PROFILE_BROKER_ENTRY_OPT_LEVEL", "broker_entry_install_profile_override"),
                ("RUSTFLAGS", "broker_entry_install_profile_override"),
                ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", "broker_entry_install_profile_override"),
                ("CARGO_BUILD_TARGET", "broker_entry_install_profile_override"),
                ("RUSTC_WRAPPER", "broker_entry_install_compiler_wrapper_override"),
                ("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "broker_entry_install_compiler_wrapper_override")]:
            with self.subTest(name=name):
                report = self.refused(reason, **{name: "/opt/secret-path/value"})
                self.assertEqual(report["detail"]["keys"], [name])
                self.assertIn(f"env -u {name} python3 dev.py setup", self.last.stderr.decode())
                self.assertNotIn(b"secret-path", self.last.stdout + self.last.stderr)

    def test_changed_inputs_and_failed_builds_write_no_lock(self):
        self.refused("broker_entry_install_build_failed", cargo_ran=True, FAKE_EXIT="3")
        extra = self.repo / "tools/kagiroi_broker/src/extra.rs"
        extra.write_text("// untracked\n")
        self.refused("broker_entry_install_inputs_dirty")
        self.assertIn("extra.rs", self.last.stderr.decode())
        extra.unlink()
        lock = self.repo / "Cargo.lock"
        original = lock.read_bytes()
        lock.write_text("# edited\n")
        self.refused("broker_entry_install_inputs_dirty")
        lock.write_bytes(original)
        path = self.repo / "xtask/support/broker-entry.v1.json"
        value = json.loads(path.read_text())
        value["build_profile"]["settings"]["panic"] = "unwind"
        path.write_text(json.dumps(value))
        self.refused("broker_entry_install_profile_invalid")

    def test_requires_isolated_python_and_checkout_cwd(self):
        result = subprocess.run(["/usr/bin/python3", "scripts/kagiroi_broker_install.py"],
                                cwd=self.repo, capture_output=True, check=False)
        self.assertEqual(result.returncode, 64)
        result = subprocess.run(["/usr/bin/python3", "-I", "-S",
                                 str(self.repo / "scripts/kagiroi_broker_install.py")],
                                cwd=self.repo.parent, capture_output=True, check=False)
        self.assertEqual(json.loads(result.stdout)["blocking_reason"], "broker_entry_install_cwd_invalid")


class FileIdentityTests(unittest.TestCase):
    def setUp(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location(
            "kagiroi_broker_install", ROOT / "scripts/kagiroi_broker_install.py")
        self.module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.module)

    def test_lock_publication_handles_short_writes(self):
        real_write = os.write
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "lock.json"
            record = {"hello": "short write", "count": 42}
            with mock.patch.object(os, "write", side_effect=lambda fd, buf: real_write(fd, buf[:3])):
                self.module.publish_lock(path, record)
            self.assertEqual(json.loads(path.read_bytes()), record)
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            self.assertEqual(list(path.parent.iterdir()), [path])

    def test_incomplete_publication_keeps_previous_lock_and_cleans_own_temporary(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "lock.json"
            path.write_bytes(b"previous")
            for syscall, failure in [
                ("write", [0]),
                ("write", [2, OSError(errno.ENOSPC, "no space")]),
                ("fsync", OSError(errno.EIO, "sync failed")),
                ("replace", OSError(errno.EACCES, "replace failed")),
            ]:
                with self.subTest(syscall=syscall, failure=failure):
                    with mock.patch.object(os, syscall, side_effect=failure), self.assertRaises(OSError):
                        self.module.publish_lock(path, {"new": True})
                    self.assertEqual(path.read_bytes(), b"previous")
                    self.assertEqual(list(path.parent.iterdir()), [path])

    def test_temporary_collision_does_not_remove_another_writers_file(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "lock.json"
            other = path.with_name(".lock.json.existing.tmp")
            other.write_bytes(b"another writer")
            with mock.patch.object(self.module.secrets, "token_hex", return_value="existing"):
                with self.assertRaises(FileExistsError):
                    self.module.publish_lock(path, {"new": True})
            self.assertEqual(other.read_bytes(), b"another writer")
            self.assertFalse(path.exists())

    def test_access_time_is_not_identity_but_content_change_is(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "kagiroi-broker"
            path.write_bytes(b"binary\n")
            before = path.lstat()
            # Hashing reads the file; its atime may move, the identity must not.
            self.module.hash_file(path)
            identity = self.module.file_identity
            self.assertEqual(identity(path.lstat()), identity(before))
            fields = ("st_dev", "st_ino", "st_mode", "st_uid", "st_nlink", "st_size",
                      "st_mtime_ns", "st_ctime_ns")
            moved = types.SimpleNamespace(**{name: getattr(before, name) for name in fields},
                                          st_atime_ns=before.st_atime_ns + 10**9)
            self.assertEqual(identity(moved), identity(before))
            path.write_bytes(b"binary changed\n")
            self.assertNotEqual(identity(path.lstat()), identity(before))


if __name__ == "__main__":
    unittest.main()
