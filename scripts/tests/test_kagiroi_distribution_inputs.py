"""Offline ML-DSA-87 approval and upstream provenance checks. No live keys or rootfs."""
from contextlib import redirect_stdout
import gzip
import hashlib
import io
import json
import lzma
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

SCRIPTS = Path(__file__).resolve().parents[1]
trust = runpy.run_path(str(SCRIPTS / "kagiroi_distribution_inputs.py"))
builder = runpy.run_path(str(SCRIPTS / "build_compat_rootfs.py"))
browser = runpy.run_path(str(SCRIPTS / "kagiroi_debian_browser.py"))
seed = runpy.run_path(str(SCRIPTS / "kagiroi_self_host_rust_seed.py"))
RUST_ROLE = "rust/channel-rust-nightly.toml"


def digest(data):
    return hashlib.sha384(data).hexdigest()


class DistributionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # RFC 9881 seed-only test value, public by construction. Pass directly
        # over a pipe. Never load or persist a private key or use a real signer.
        cls.fixture = (bytes.fromhex("3034020100300b060960864801650304031304228020")
                       + hashlib.sha256(b"Kagiroi distribution approval test only").digest())
        cls.public = cls.openssl("pkey", "-inform", "DER", "-pubout", "-outform", "DER")
        cls.fixture_id = hashlib.sha256(cls.public[len(trust["SPKI_PREFIX"]):]).hexdigest()

    @classmethod
    def openssl(cls, *command):
        return subprocess.run([trust["openssl"](), *command], input=cls.fixture,
                              check=True, capture_output=True, timeout=15, env={"LC_ALL": "C"}).stdout

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.key = self.root / trust["KEY"]
        self.release = self.root / trust["RELEASE_KEY"]
        self.doc = self.root / trust["MANIFEST"]
        self.sig = self.root / trust["SIGNATURE"]
        for path in (self.key, self.release):
            path.parent.mkdir(parents=True)
            path.write_bytes(b"")
        offline = patch("urllib.request.urlopen", side_effect=AssertionError("unexpected network access"))
        offline.start()
        self.addCleanup(offline.stop)

    def test_unprovisioned_and_partial_profiles(self):
        read = trust["read_approvals"]
        self.assertEqual(read(self.root), (None, None))
        with self.assertRaisesRegex(ValueError, "distribution public key"):
            read(self.root, required=True)
        self.release.write_bytes(b"release")
        with self.assertRaisesRegex(ValueError, "distribution public key"):
            read(self.root)
        self.release.write_bytes(b"")
        self.doc.parent.mkdir(parents=True)
        (self.doc.parent / "legacy.asc").write_bytes(b"obsolete approval")
        with self.assertRaisesRegex(ValueError, "distribution public key"):
            read(self.root)
        self.key.unlink()
        with self.assertRaises(FileNotFoundError):
            read(self.root)
        self.key.symlink_to(self.release)
        with self.assertRaises(OSError):
            read(self.root)

    def test_explicit_approval_fails_before_fetch_or_staging(self):
        stage = self.root / "unused"
        main = builder["main"]
        with patch.dict(main.__globals__, ROOT=self.root), \
                patch.object(sys, "argv", ["builder", "--require-distribution-approval", "--stage", str(stage)]), \
                self.assertRaisesRegex(ValueError, "distribution public key"):
            main()
        self.assertFalse(stage.exists())
        self.doc.parent.parent.mkdir(parents=True)
        self.doc.parent.symlink_to(self.root / "absent")
        with self.assertRaisesRegex(ValueError, "real directory"):
            trust["read_approvals"](self.root)

    def test_reject_test_key_shared_key_or_legacy_key(self):
        self.assertIn(self.fixture_id, trust["PUBLIC_TEST_KEYS"])
        for key in (self.public, bytes(32), bytes(44), self.public[:-1],
                    self.public + b"\0", b"\0" + self.public[1:],
                    trust["SPKI_PREFIX"] + bytes(2592)):
            self.key.write_bytes(key)
            with self.subTest(length=len(key)), self.assertRaises(ValueError):
                trust["read_approvals"](self.root)
        self.key.write_bytes(trust["SPKI_PREFIX"] + b"x" * 2592)
        self.release.write_bytes(self.key.read_bytes())
        with self.assertRaisesRegex(ValueError, "must differ"):
            trust["read_approvals"](self.root)
        self.release.write_bytes(b"")
        with self.assertRaises(FileNotFoundError):
            trust["read_approvals"](self.root)

    def synthetic_approvals(self, entries):
        # Permit only this test's synthetic value in the isolated test module.
        # The unmodified verifier rejects it, as tested above.
        allow = patch.dict(trust["validate_key"].__globals__,
                           {"PUBLIC_TEST_KEYS": trust["PUBLIC_TEST_KEYS"] - {self.fixture_id}})
        allow.start()
        self.addCleanup(allow.stop)
        self.key.write_bytes(self.public)
        self.doc.parent.mkdir(parents=True, exist_ok=True)
        self.doc.write_bytes(json.dumps({"schema": trust["SCHEMA"], "sha384": entries}).encode())
        self.sig.write_bytes(self.openssl("pkeyutl", "-sign", "-rawin", "-inkey", "/dev/stdin",
                                        "-keyform", "DER", "-in", str(self.doc), "-pkeyopt", "deterministic:1"))

    def test_signed_bytes_and_receipt(self):
        entries = {"images/rootfs": digest(b"image")}
        self.synthetic_approvals(entries)
        approved, stamp = trust["read_approvals"](self.root, required=True)
        self.assertEqual(approved, entries)
        expected = {str(path.relative_to(self.root)): hashlib.sha256(path.read_bytes()).hexdigest()
                    for path in (self.key, self.doc, self.sig)}
        expected[str(trust["VERIFIER"])] = hashlib.sha256(Path(trust["__file__"]).read_bytes()).hexdigest()
        self.assertEqual(stamp, expected)
        image = self.root / "image"
        image.write_bytes(b"image")

        def cli(*args):
            output = io.StringIO()
            with patch.dict(trust["main"].__globals__, ROOT=self.root), redirect_stdout(output), \
                    patch.object(sys, "argv", ["verify", *args]):
                trust["main"]()
            return output.getvalue()

        self.assertEqual(json.loads(cli("verify-manifest")), expected)
        self.assertEqual(cli("verify-file", "images/rootfs", str(image)), "verified\n")
        with self.assertRaisesRegex(ValueError, "approval"):
            cli("verify-file", "images/kernel", str(image))
        image.write_bytes(b"corrupt")
        with self.assertRaisesRegex(ValueError, "approval"):
            cli("verify-file", "images/rootfs", str(image))
        for path, changed in ((self.doc, self.doc.read_bytes() + b" "),
                              (self.key, self.public[:-1] + bytes([self.public[-1] ^ 1])),
                              (self.sig, self.sig.read_bytes()[:-1]),
                              (self.sig, bytes(64)), (self.sig, bytes(4627)),
                              (self.sig, bytes(4628)), (self.doc, bytes((1 << 20) + 1))):
            original = path.read_bytes()
            path.write_bytes(changed)
            with self.subTest(file=path.name, length=len(changed)), self.assertRaises(ValueError):
                trust["read_approvals"](self.root)
            path.write_bytes(original)

    def test_reject_ambiguous_roles_and_old_schema(self):
        schema = trust["SCHEMA"]
        parsed = trust["parse_manifest"]
        for role, value in (("", "a" * 96), ("../pkg", "a" * 96), ("a//b", "a" * 96),
                            ("pkg", "F" * 96), ("pkg", "f" * 64), ("pkg", 42)):
            with self.subTest(role=role), self.assertRaises(ValueError):
                parsed(json.dumps({"schema": schema, "sha384": {role: value}}).encode())
        row = json.dumps({"schema": schema, "sha384": {"pkg": "f" * 96}})
        for data in (row.replace(schema, "kagiroi.distribution-inputs.v0"),
                     row.replace('"pkg":', '"pkg": "", "pkg":'),
                     row.replace('"schema":', '"schema": "", "schema":'),
                     row.replace('"schema":', '"legacy": true, "schema":'),
                     json.dumps({"schema": schema, "sha384": {}})):
            with self.assertRaises(ValueError):
                parsed(data.encode())
        with self.assertRaises(ValueError):
            parsed(row.encode("utf-16"))

    def test_rootfs_receipt_identifies_approval_inputs(self):
        receipt = self.root / "inputs.json"
        stamp = {"manifest": "a" * 64}
        write = builder["write_inputs_stamp"]
        with patch.dict(write.__globals__, DAWN_KEYMAP=self.key):
            write(receipt, "0" * 64, None, None, guest_services={}, approval_digests=stamp)
            actual = json.loads(receipt.read_bytes())
            self.assertFalse(actual["release_proof"])
            self.assertEqual(actual["pqc_source_inputs"], stamp)
            write(receipt, "0" * 64, None, None, guest_services={})
            self.assertNotIn("pqc_source_inputs", json.loads(receipt.read_bytes()))

    def test_debian_index_and_cached_archives(self):
        index = gzip.compress(b"Package: demo\n")
        role = "debian/bookworm/arm64/Packages.gz"
        with patch("urllib.request.urlopen", side_effect=lambda *_a, **_kw: io.BytesIO(index)):
            fetch = builder["fetch_packages"]
            self.assertEqual(fetch("bookworm", "arm64", {role: digest(index)}), "Package: demo\n")
            with self.assertRaisesRegex(ValueError, "approval"):
                fetch("bookworm", "amd64", {role: digest(index)})
        cached = self.root / "cache"
        cached.mkdir()
        blob = b"approved deb"
        pkgs = {"demo": {"Filename": "pool/demo.deb", "SHA256": hashlib.sha256(blob).hexdigest(),
                         "Size": str(len(blob)), "Archive-Base": "https://example.invalid"}}
        dest = cached / "demo.deb"
        dest.write_bytes(b"x" * len(blob))
        download = builder["download_pkg"]
        with patch("urllib.request.urlopen", return_value=io.BytesIO(b"bad")):
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                download(pkgs, "demo", cached)
        self.assertEqual(dest.read_bytes(), b"x" * len(blob))
        with patch("urllib.request.urlopen", return_value=io.BytesIO(blob)) as remote:
            self.assertEqual(download(pkgs, "demo", cached).read_bytes(), blob)
            self.assertEqual(download(pkgs, "demo", cached), dest)
            remote.assert_called_once_with("https://example.invalid/pool/demo.deb", timeout=60)
        pkgs["demo"]["Size"] = str(len(blob) + 1)
        with patch("urllib.request.urlopen", return_value=io.BytesIO(blob)):
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                download(pkgs, "demo", cached)

    def test_approved_private_snapshot_is_the_only_input_consumed(self):
        original = self.root / "binary"
        approved = b"synthetic"
        snapshot = builder["private_snapshot"]
        for role in ("pkg/arm64/kagiroi-pkg", "windows/arm64/windows-guest.zip"):
            approvals = {role: digest(approved)}
            original.write_bytes(approved)
            with snapshot(original, approvals) as private:
                trust["check_file"](approvals, role, private)
                original.write_bytes(b"replaced")
                self.assertEqual(private.read_bytes(), approved)
                with self.assertRaisesRegex(ValueError, "approval"):
                    trust["check_file"](approvals, role, original)
                with self.assertRaisesRegex(ValueError, "approval"):
                    trust["check_file"](approvals, role + "-other", private)
            self.assertFalse(private.exists())

    def test_pinned_cpp_index_needs_both_hashes(self):
        index = lzma.compress(b"Package: demo\n")
        pin = hashlib.sha256(index).hexdigest()
        cached = self.root / (pin + ".xz")
        cached.write_bytes(index)
        packages = builder["cpp_packages"]
        role = "debian/bookworm/arm64/Packages.xz"
        with patch.dict(packages.__globals__, CPP_PACKAGES_SHA256=pin):
            self.assertEqual(packages(self.root, {role: digest(index)}), "Package: demo\n")
            with self.assertRaisesRegex(ValueError, "approval"):
                packages(self.root, {})
            cached.write_bytes(index + b"bad")
            with self.assertRaisesRegex(ValueError, "C\\+\\+ index"):
                packages(self.root, {role: digest(cached.read_bytes())})

    def test_browser_upstream_signature_and_distribution_are_both_required(self):
        google = browser["GOOGLE_CHROME_ARCHIVE"]
        archives = [*browser["ARCHIVES"], (google, "stable", "", browser["GOOGLE_LINUX_FINGERPRINT"])]
        verify = browser["verified_index"]
        for base, suite, name, primary in archives:
            is_google = base == google
            text = b"Package: demo\n"
            index = text if is_google else lzma.compress(text)
            role = "google/stable/arm64/Packages" if is_google else f"debian/{suite}/arm64/Packages.xz"
            filename = "Packages" if is_google else "Packages.xz"
            release = (f"Codename: {suite}\nOrigin: Google LLC\nSuite: stable\n"
                       "Valid-Until: Mon, 01 Jan 2091 00:00:00 GMT\n"
                       f"SHA256:\n {hashlib.sha256(index).hexdigest()} {len(index)} main/binary-arm64/{filename}\n")
            status = (f"[GNUPG:] GOODSIG {primary[-16:]} archive\n"
                      f"[GNUPG:] VALIDSIG {primary} 2026-01-01 1 0 4 0 1 10 00 {primary}\n")

            def fetch(url):
                if url.endswith("/Release"):
                    return release.encode()
                if "binary-arm64/" in url:
                    return index
                return b"synthetic GPG input"

            def check(expected):
                return verify(base, suite, name, primary,
                              approve=lambda key, raw: trust["check_bytes"](expected, key, raw))

            proc = Mock()
            proc.run.return_value.stdout = status
            with self.subTest(role=role), patch.dict(verify.__globals__, fetch=fetch, subprocess=proc):
                self.assertEqual(check({role: digest(index)}), text.decode())
                with self.assertRaisesRegex(ValueError, "approval"):
                    check({})
                proc.run.return_value.stdout = ""
                with self.assertRaisesRegex(ValueError, "archive signature"):
                    check({role: digest(index)})

    def test_private_codex_archive_and_tree_approval_before_install(self):
        target = builder["CODEX_NATIVE_TARGET"]
        role = "codex/" + target
        source = self.root / "src"
        for name in builder["CODEX_NATIVE_REQUIRED"]:
            path = source / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b"fixture")
        vendor = source / "vendor" / target
        archive = self.root / "fixture.tgz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(source, arcname="package")
        install = builder["install_codex_native_payload"]
        for package, suffix, value in ((archive, "/archive", digest(archive.read_bytes())),
                                       (source, "/tree", trust["tree_sha384"](vendor))):
            with self.subTest(suffix=suffix):
                stage = self.root / ("target-" + package.name)
                with self.assertRaisesRegex(ValueError, "approval"):
                    install(stage, package, "opt/codex", {})
                self.assertFalse(stage.exists())
                lines, package_digest = install(stage, package, "opt/codex", {role + suffix: value})
                self.assertIn(f"codex_native_package_sha256={package_digest}", lines)
                self.assertEqual((stage / "opt/codex" / target / "bin/codex").read_bytes(), b"fixture")
        initial = trust["tree_sha384"](vendor)
        binary = vendor / "bin/codex"
        binary.chmod(binary.stat().st_mode ^ 0o100)
        self.assertNotEqual(trust["tree_sha384"](vendor), initial)
        (vendor / "link").symlink_to(binary)
        with self.assertRaisesRegex(ValueError, "regular-file tree"):
            install(self.root / "link", source, "opt/codex", {role + "/tree": initial})

    def test_x64_approval_must_match_the_verified_collection(self):
        verify = builder["x64_guest_inputs"]
        manifest = {"schema": "test", "label": "demo", "apps": {}}
        raw = json.dumps(manifest).encode()
        inputs = dict(manifest, installer_sha256="1" * 64, elf_check_sha256="2" * 64)
        x64 = {"inputs": lambda label: inputs, "directory": lambda label: self.root,
               "read": lambda *_: raw}
        approved = {"x64/demo/manifest.json": digest(raw)}
        self.assertEqual(verify(x64, "demo", approved), inputs)
        with self.assertRaisesRegex(ValueError, "approval"):
            verify(x64, "other", approved)
        inputs["apps"] = {"extra": {}}
        with self.assertRaisesRegex(ValueError, "changed"):
            verify(x64, "demo", approved)

    def rust_fixture(self):
        (self.root / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "nightly-2026-02-04"\n')
        dist = self.root / "dist"
        dist.mkdir(exist_ok=True)
        host = seed["HOST"]
        invalid_digest = "0" * 64
        entry = (f'manifest-version = "2"\ndate = "2026-02-04"\n[pkg.rustc.target.{host}]\n'
                 f'available=true\nxz_url="https://static.rust-lang.org/dist/2026-02-04/rustc-nightly-{host}.tar.xz"\n'
                 f'xz_hash="{invalid_digest}"\n')
        manifest = dist / "channel-rust-nightly.toml"
        manifest.write_text(entry)
        args = SimpleNamespace(distribution=dist, output=self.root / "synthetic-seed",
                               require_distribution_approval=True, with_build_helpers=True,
                               with_target_alloc=True, with_image_tools=True,
                               gpgv=self.root / "gpgv", keyring=dist / "rust-key.gpg")
        key = seed["RUST_RELEASE_KEY"]
        status = f"[GNUPG:] VALIDSIG {key} 2026-02-04 1770163200 0 4 0 1 10 00 {key}"
        return args, manifest, status

    def test_rust_approves_the_same_snapshot_as_the_pinned_upstream_signature(self):
        args, manifest, status = self.rust_fixture()
        self.synthetic_approvals({RUST_ROLE: digest(manifest.read_bytes())})
        verify = seed["signed_manifest"]
        upstream = Mock()
        upstream.run.return_value.stdout = status
        with patch.dict(verify.__globals__, ROOT=self.root, DISTRIBUTION=trust, subprocess=upstream):
            with tempfile.TemporaryDirectory() as tmp:
                content, receipt = verify(args, Path(tmp))
                self.assertEqual(content["date"], "2026-02-04")
                self.assertEqual(receipt["pqc_source_inputs"], trust["read_approvals"](self.root)[1])
                self.assertEqual(receipt["signer"], seed["RUST_RELEASE_KEY"])
                self.assertEqual(upstream.run.call_args.args[0][-1], str(Path(tmp) / manifest.name))
            for problem in ("", status + "\n[GNUPG:] EXPKEYSIG", status.replace(" 10 ", " 2 "),
                            status.replace(seed["RUST_RELEASE_KEY"], "1" * 40), status + "\n" + status):
                upstream.run.return_value.stdout = problem
                with tempfile.TemporaryDirectory() as tmp, self.assertRaisesRegex(ValueError, "Rust"):
                    verify(args, Path(tmp))
            upstream.run.reset_mock()
            manifest.write_bytes(manifest.read_bytes() + b"\n")
            with tempfile.TemporaryDirectory() as tmp, self.assertRaisesRegex(ValueError, "approval"):
                verify(args, Path(tmp))
            upstream.run.assert_not_called()

    def test_rust_rejects_unapproved_seed_and_bad_upstream_component_digest(self):
        args, manifest, status = self.rust_fixture()
        run = seed["run"]
        upstream = Mock()
        upstream.run.return_value.stdout = status
        with patch.dict(run.__globals__, ROOT=self.root, DISTRIBUTION=trust, subprocess=upstream):
            with self.assertRaisesRegex(ValueError, "distribution public key"):
                run(args)
            self.assertFalse(args.output.exists())
            self.synthetic_approvals({RUST_ROLE: digest(manifest.read_bytes())})
            (args.distribution / f'rustc-nightly-{seed["HOST"]}.tar.xz').write_bytes(b"bad")
            with self.assertRaisesRegex(ValueError, "signed digest mismatch"):
                run(args)
            self.assertFalse(args.output.exists())

    def test_importer_cannot_drop_or_swap_the_builders_approvals(self):
        install = builder["install_self_host_seed"]
        stage = self.root / "unpublished"

        def simulate(command, check):
            self.assertIn("--require-distribution-approval", command)
            self.assertIn("--with-image-tools", command)
            self.assertTrue(check)
            output = Path(command[command.index("--output") + 1])
            output.mkdir()
            (output / "seed-inputs.json").write_text(json.dumps(receipt))

        for receipt in ({}, {"pqc_source_inputs": {"manifest": "other"}}):
            with patch.dict(install.__globals__, subprocess=SimpleNamespace(run=simulate)), \
                    patch("shutil.which", return_value="/fixture/gpgv"), \
                    self.assertRaisesRegex(ValueError, "Rust seed distribution approvals"):
                install(stage, True, SimpleNamespace(profile="s3"), approval_digests={"manifest": "pinned"})
            self.assertFalse(stage.exists())


if __name__ == "__main__":
    unittest.main()
