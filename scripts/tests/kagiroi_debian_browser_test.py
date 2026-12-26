"""Regression cases for signed browser packages and the guest archive."""
import hashlib
import io
import os
import runpy
import stat
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path

browser = runpy.run_path(str(Path(__file__).resolve().parents[1] / "kagiroi_debian_browser.py"))


class RootfsHardlinkTests(unittest.TestCase):
    @staticmethod
    def read_entries(archive):
        # Check the extents the guest reads. Extractors can silently follow
        # hard links and would hide a zero-length file in the archive.
        data = archive.read_bytes()
        offset = 0
        entries = {}
        while True:
            if data[offset:offset + 6] != b"070701":
                raise AssertionError("expected a newc header")
            fields = [int(data[j:j + 8], 16) for j in range(offset + 6, offset + 110, 8)]
            mode, links, length, namesize = fields[1], fields[4], fields[6], fields[11]
            name_at = offset + 110
            name = data[name_at:name_at + namesize - 1].decode()
            if name == "TRAILER!!!":
                return entries
            start = (name_at + namesize + 3) & ~3
            entries[name] = (mode, links, data[start:start + length])
            offset = (start + length + 3) & ~3

    def test_external_and_cross_directory_links_are_detached_without_changing_the_source(self):
        builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / "stage"
            original = root / "source"
            original.write_bytes(b"x" * 65536)
            original.chmod(0o444)
            files = [stage / part / "shared" for part in ("first", "second")]
            for file in files:
                file.parent.mkdir(parents=True)
                os.link(original, file)
            manifest, _ = builder["write_rootfs_file_digest_manifest"](stage)
            stable = manifest.read_bytes()
            builder["write_rootfs_file_digest_manifest"](stage)
            self.assertEqual(manifest.read_bytes(), stable)
            for file in [original, *files]:
                self.assertFalse(file.is_symlink())
                self.assertEqual(file.stat().st_nlink, 1)
                self.assertEqual(stat.S_IMODE(file.stat().st_mode), 0o444)
                self.assertEqual(file.read_bytes(), b"x" * 65536)

    def test_each_command_has_its_own_bytes_and_large_sibling_libraries_share_one_copy(self):
        builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
        for chromium in (False, True):
            with self.subTest(chromium=chromium), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                stage = root / "stage"
                archive = root / "image.cpio"
                command = stage / "usr/bin/tool"
                command.parent.mkdir(parents=True)
                contents = b"real command\n" * 6000
                command.write_bytes(contents)
                command.chmod(0o755)
                os.link(command, command.with_name("tool-1"))
                command.with_name("via-link").symlink_to("tool")
                drivers = stage / "usr/lib/dri"
                drivers.mkdir(parents=True)
                driver = drivers / "a.so"
                payload = b"lib" * 30000
                driver.write_bytes(payload)
                driver.chmod(0o444)
                aliases = [f"driver-{i}.so" for i in range(42)]
                for other in [*aliases, "export.so"]:
                    os.link(driver, drivers / other)
                exports = stage / "opt/kagiroi/readonly-exports-v1"
                exports.parent.mkdir(parents=True)
                exports.write_text(f"{hashlib.sha256(payload).hexdigest()} /usr/lib/dri/export.so\n")
                helper_tar = None
                if chromium:
                    sandbox = stage / builder["CHROMIUM_SANDBOX"]
                    sandbox.parent.mkdir(parents=True)
                    sandbox.write_bytes(b"helper")
                    item = tarfile.TarInfo("./" + builder["CHROMIUM_SANDBOX"])
                    item.mode = 0o4755
                    item.size = 6
                    raw = io.BytesIO()
                    with tarfile.open(fileobj=raw, mode="w") as tar:
                        tar.addfile(item, io.BytesIO(b"helper"))
                    helper_tar = raw.getvalue()
                manifest, count = builder["write_rootfs_file_digest_manifest"](stage)
                builder["build_cpio"](stage, archive, helper_tar)
                entries = self.read_entries(archive)
                for cmd in ("tool", "tool-1"):
                    self.assertEqual(entries["usr/bin/" + cmd], (0o100755, 1, contents))
                self.assertEqual(entries["usr/bin/via-link"][2], b"tool")
                self.assertEqual(entries["usr/lib/dri/a.so"], (0o100444, 1, payload))
                self.assertEqual(entries["usr/lib/dri/export.so"], (0o100444, 1, payload))
                for alias in aliases:
                    mode, _, target = entries["usr/lib/dri/" + alias]
                    self.assertTrue(stat.S_ISLNK(mode))
                    self.assertEqual(target, b"a.so")
                rows = manifest.read_text().splitlines()
                self.assertEqual(count, len(rows))
                regular = {"/" + k for k, (m, _, _) in entries.items() if stat.S_ISREG(m)}
                regular.remove("/" + builder["ROOTFS_FILE_DIGEST_MANIFEST"].as_posix())
                self.assertEqual(regular, {row.split(" ", 2)[2] for row in rows})
                for row in rows:
                    digest, size, path = row.split(" ", 2)
                    content = entries[path[1:]][2]
                    self.assertEqual(int(size), len(content))
                    self.assertEqual(digest, hashlib.sha256(content).hexdigest())


class BrowserArchiveTests(unittest.TestCase):
    def test_desktop_account_keeps_system_users_and_refuses_id_collisions(self):
        builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
        with tempfile.TemporaryDirectory() as directory:
            stage = Path(directory)
            etc = stage / "etc"
            etc.mkdir()
            passwd, group = etc / "passwd", etc / "group"
            passwd.write_text("root:x:0:0:root:/root:/bin/bash")
            group.write_text("root:x:0:\n")
            for _ in range(2):
                builder["ensure_desktop_account"](stage)
            self.assertEqual(passwd.read_text().splitlines(), [
                "root:x:0:0:root:/root:/bin/bash", "dawn:!:1000:1000:Dawn:/tmp/dawn:/bin/sh",
            ])
            self.assertEqual(group.read_text().splitlines(), ["root:x:0:", "dawn:!:1000:"])
            passwd.write_text("other:x:1000:999:Other:/home/other:/bin/sh\n")
            with self.assertRaisesRegex(ValueError, "conflicting"):
                builder["ensure_desktop_account"](stage)
            self.assertTrue(passwd.read_text().startswith("other:"))

    def test_chromium_helper_privileges_exist_only_in_the_guest_archive(self):
        builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
        name = builder["CHROMIUM_SANDBOX"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / "stage"
            (stage / name).parent.mkdir(parents=True)
            contents = b"fixture ELF contents"
            item = tarfile.TarInfo("./" + name)
            item.mode = 0o4755
            item.size = len(contents)
            with tarfile.open(root / "data.tar", "w") as data:
                data.addfile(item, io.BytesIO(contents))
            subprocess.run(["bsdtar", "--format=ar", "-cf", "fixture.deb", "data.tar"], cwd=root, check=True)
            helper = builder["extract_deb"](root / "fixture.deb", stage, chromium_sandbox=True)
            staged = stage / name
            self.assertEqual(stat.S_IMODE(staged.stat().st_mode), 0o755)
            image = root / "rootfs.cpio"
            builder["build_cpio"](stage, image, helper)
            listed = subprocess.check_output(["bsdtar", "-tf", str(image)], text=True).splitlines()
            self.assertEqual(listed.count(name), 1)
            self.assertEqual(subprocess.check_output(["bsdtar", "-xOf", str(image), name]), contents)
            with tarfile.open(fileobj=io.BytesIO(subprocess.check_output(
                ["bsdtar", "--format=ustar", "-cf", "-", "--include", name, "@" + str(image)]
            ))) as tar:
                shipped = tar.getmember(name)
                self.assertEqual((shipped.uid, shipped.gid, shipped.mode), (0, 0, 0o4755))
            staged.write_bytes(b"replacement")
            with self.assertRaisesRegex(ValueError, "differs from its signed package"):
                builder["build_cpio"](stage, image, helper)

    def test_broker_umask_keeps_public_library_searchable_and_private_file_private(self):
        import io
        import os
        import runpy
        import stat
        import tarfile
        builder = runpy.run_path(str(Path(__file__).resolve().parents[1] / "build_compat_rootfs.py"))
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            stage = root / "stage"
            stage.mkdir(mode=0o700)
            with tarfile.open(root / "data.tar", "w") as archive:
                for name, mode in [("lib", 0o755), ("lib/public.so", 0o644), ("lib/private", 0o600)]:
                    info = tarfile.TarInfo(name)
                    info.mode = mode
                    if name == "lib":
                        info.type = tarfile.DIRTYPE
                    archive.addfile(info, io.BytesIO(b""))
            package = root / "fixture.deb"
            subprocess.run(["bsdtar", "--format=ar", "-cf", package, "data.tar"], cwd=root, check=True)
            previous = os.umask(0o077)
            try:
                builder["extract_deb"](package, stage)
            finally:
                os.umask(previous)
            self.assertEqual(stat.S_IMODE(stage.stat().st_mode), 0o700)
            for name, mode in [("lib", 0o755), ("lib/public.so", 0o644), ("lib/private", 0o600)]:
                self.assertEqual(stat.S_IMODE((stage / name).stat().st_mode), mode)

    def test_only_the_same_current_signature_from_a_pinned_key_counts(self):
        key = "1" * 40
        sub = "2" * 40
        good = f"[GNUPG:] GOODSIG {sub[-16:]} archive"
        valid = f"[GNUPG:] VALIDSIG {sub} 2026-01-01 1 0 4 0 1 10 00 {key}"
        def accepted(*records):
            return browser["trusted_archive_signature"]("\n".join(records), [key])
        self.assertTrue(accepted("[GNUPG:] NEWSIG", good, valid))
        self.assertFalse(accepted(valid))
        self.assertFalse(accepted(good, "[GNUPG:] NEWSIG", valid))
        self.assertFalse(accepted(good.replace("2", "3"), valid))
        self.assertFalse(accepted(good, valid.replace(key, "4" * 40)))
        self.assertFalse(accepted(good.replace("GOODSIG", "EXPKEYSIG"), valid))

    def test_google_stable_is_pinned_to_one_arm64_package(self):
        stable = {"Package": "google-chrome-stable", "Architecture": "arm64", "Version": "158.0-1",
                  "Filename": "pool/main/g/google-chrome-stable/google-chrome-stable_158.0-1_arm64.deb"}
        select = browser["chrome_stable_package"]
        self.assertEqual(select({"google-chrome-stable": stable})["Archive-Base"],
                         "https://dl.google.com/linux/chrome/deb")
        for changed in ({"Architecture": "amd64"}, {"Package": "google-chrome-beta"},
                        {"Filename": "/tmp/google-chrome-stable_158.0-1_arm64.deb"}):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                select({"google-chrome-stable": dict(stable, **changed)})
        newer = browser["newer_version"]
        for latest, old in (("1:2-1", "42.0-1"), ("156.0-2+deb12u10", "156.0-2+deb12u9"),
                            ("1.0", "1.0~rc2"), ("2.0-1", "2.0-1~bpo1"), ("2.0+1", "2.0a1")):
            with self.subTest(latest=latest, old=old):
                self.assertTrue(newer(latest, old))
                self.assertFalse(newer(old, latest))

if __name__ == "__main__":
    unittest.main()
