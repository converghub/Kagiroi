# SPDX-License-Identifier: Apache-2.0
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shutil
import tempfile
import unittest
from unittest.mock import patch
import zipfile

guest = runpy.run_path(
    str(Path(__file__).resolve().parents[1] / "kagiroi_windows_guest.py")
)


class WindowsBundleTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.stage = self.root / "rootfs"
        self.stage.mkdir()
        self.path = self.root / "app.zip"
        self.data = b"local application bytes"
        self.sha = hashlib.sha256(self.data).hexdigest()

    def make(self, *, extra=None, data=None, stale=False):
        manifest = {
            "schema": "kagiroi.windows.application.v1",
            "entry": "drawing.exe",
            "files": {"drawing.exe": len(self.data)},
            "images": {"drawing.exe": self.sha},
            "hashes": {"drawing.exe": self.sha},
        }
        with zipfile.ZipFile(self.path, "w") as z:
            for name in guest["REQUIRED"] - {guest["MANIFEST"], guest["RUNTIME"]}:
                z.writestr(name, b"test fixture")
            z.writestr(guest["MANIFEST"], json.dumps(manifest))
            z.writestr(
                guest["RUNTIME"], json.dumps({} if stale else guest["runtime_inputs"]())
            )
            z.writestr(
                guest["APP"] + "drawing.exe", self.data if data is None else data
            )
            if extra is not None:
                z.writestr(extra, b"untrusted")

    def test_installs_readonly_application_bytes_and_an_executable_userspace_runner(
        self,
    ):
        self.make()
        guest["install"](self.stage, self.path)
        self.assertEqual(
            (self.stage / guest["APP"] / "drawing.exe").read_bytes(), self.data
        )
        self.assertEqual((self.stage / "usr/bin/winrun").stat().st_mode & 0o777, 0o755)
        self.assertEqual(
            (self.stage / guest["APP"] / "drawing.exe").stat().st_mode & 0o777, 0o644
        )

    def test_rejects_substitution_and_stale_sources_before_staging(self):
        for params in [
            {"data": b"x" * len(self.data)},
            {"stale": True},
            {"extra": "usr/bin/extra"},
            {"extra": guest["APP"] + "../run.js"},
            {"extra": guest["APP"] + "Drawing.exe"},
            {"extra": "/etc/passwd"},
        ]:
            with self.subTest(params=params):
                self.make(**params)
                with self.assertRaises(ValueError):
                    guest["install"](self.stage, self.path)
                self.assertEqual(list(self.stage.iterdir()), [])
        # A link already in the stage cannot send the files elsewhere.
        self.make()
        (self.stage / "usr").symlink_to(self.root, target_is_directory=True)
        with self.assertRaises(ValueError):
            guest["install"](self.stage, self.path)
        self.assertFalse((self.root / "bin/winrun").exists())
        # The folder of an application holds no links and only portable names.
        app = self.root / "input"
        app.mkdir()
        (app / "App.exe").write_bytes(b"x")
        (app / "alias").symlink_to(self.path)
        with zipfile.ZipFile(self.path, "w") as z:
            with self.assertRaises(ValueError):
                guest["add_application"](z, app, "App.exe", "CAD")
        for name in ("C:\\app.exe", "folder//app.exe"):
            with self.assertRaises(ValueError):
                guest["relative_name"](name)

ROOT = Path(__file__).resolve().parents[2]
pkg = runpy.run_path(str(ROOT / "apps/jwcad/prepare.py"))
cli = runpy.run_path(str(ROOT / "apps/pkg/pkg.py"))


class PublisherInstallTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.file = b"synthetic application"
        self.tree = {"sample.exe": hashlib.sha256(self.file).hexdigest()}
        self.archive = b"synthetic source"
        self.source = dict(json.loads((ROOT / "apps/jwcad/source.json").read_bytes()), entry="sample.exe", file_count=1,
                           app_bytes=len(self.file), app_tree_sha256=hashlib.sha256(
                               pkg["canonical"](self.tree)).hexdigest(),
                           installer_sha256=hashlib.sha256(self.archive).hexdigest(),
                           installer_bytes=len(self.archive))

        with tempfile.TemporaryDirectory() as work:
            app = Path(work) / "app"
            self.extract(None, app, self.source)
            manifest = pkg["canonical"](pkg["application_manifest"](app, self.source))
        self.source["application_manifest_sha256"] = hashlib.sha256(manifest).hexdigest()
        self.launcher = self.root / "launcher"
        self.launcher.write_bytes(b"#!/bin/sh\nexit 0\n")
        self.definition = ROOT / "apps/jwcad/kagiroi-package.toml"
        self.catalog = self.root / "catalog"
        self.provider = self.catalog / "jwcad"
        self.provider.mkdir(parents=True)
        shutil.copyfile(self.definition, self.provider / "kagiroi-package.toml")
        (self.provider / "prepare.py").touch()
        self.store = cli["PackageStore"](self.root / "store", os.getenv("KAGIROI_PKG_TEST_TOOL", "kagiroi-pkg"))

    def download(self, src, say):
        return self.archive

    def extract(self, archive, dst, src):
        dst.mkdir()
        (dst / "sample.exe").write_bytes(self.file)

    def operate(self, action, name, *, source=None, download=None):
        (self.provider / "source.json").write_text(json.dumps(source or self.source))
        def prepare(source, layout, objects, say):
            self.assertTrue(layout.is_relative_to(self.store.root.parent))
            return pkg["prepare"](source, layout, objects, say, download=download or self.download,
                                  unpack=self.extract, launcher=self.launcher)
        provider = {**pkg, "prepare": prepare}
        with patch("runpy.run_path", return_value=provider):
            return cli["operate"](action, name, self.store, self.catalog)

    def test_publisher_response_must_cover_the_requested_range(self):
        import unittest.mock as mock
        size = 256 * 1024 + 7
        body = b"x" * size
        source = dict(self.source, installer_bytes=size, installer_sha256=hashlib.sha256(body).hexdigest())
        class Response(io.BytesIO):
            status = 206
            def __init__(self, start, end, content_range, status=206):
                super().__init__(body[start:end + 1])
                self.status = status
                self.headers = {"Content-Range": content_range, "Content-Length": str(end - start + 1)}
            def getheader(self, name):
                return self.headers[name]
        with mock.patch("http.client.HTTPSConnection") as client:
            connection = client.return_value
            connection.getresponse.side_effect = [
                Response(0, 262143, f"bytes 0-262143/{size}"),
                Response(262144, size - 1, f"bytes 262144-{size-1}/{size}"),
            ]
            self.assertEqual(pkg["fetch"](source), body)
            self.assertEqual([call.kwargs["headers"]["Range"] for call in connection.request.call_args_list],
                             ["bytes=0-262143", "bytes=262144-262150"])
            connection.close.assert_called_once()
            for status, reported in [(200, f"bytes 0-262143/{size}"), (206, f"bytes 1-262144/{size}")]:
                connection.getresponse.side_effect = [Response(0, 262143, reported, status)]
                with self.assertRaisesRegex(ValueError, "requested range"):
                    pkg["fetch"](source)
        # A short, long or wrong download is refused before anything is activated.
        for data in [self.archive[:-1], self.archive + b"x", b"x" * len(self.archive)]:
            with self.subTest(data=data), self.assertRaisesRegex(ValueError, "SHA-256"):
                self.operate("install", "jwcad", download=lambda src, say: data)
        self.assertFalse(self.store.root.exists())

    def test_invalid_or_aliased_manager_never_stages_a_partial_cli(self):
        image = guest["PKG_IMAGE"]
        stage = self.root / "native-rootfs"
        stage.mkdir()
        arm = self.root / "kagiroi-pkg"
        arm.write_bytes(b"not an ELF")
        with self.assertRaisesRegex(ValueError, "not an AArch64"):
            image["install"](stage, arm)
        self.assertEqual(list(stage.iterdir()), [])
        header = bytearray(64)
        header[:7] = bytes.fromhex("7f454c46020101")
        header[16:20] = bytes([2, 0, 183, 0])
        arm.write_bytes(header)
        (stage / "usr").mkdir()
        (stage / "other").mkdir()
        (stage / "usr/share").symlink_to(stage / "other")
        with self.assertRaisesRegex(ValueError, "unexpected package CLI destination"):
            image["install"](stage, arm)
        self.assertFalse((stage / "usr/bin/pkg").exists())
        self.assertEqual(list((stage / "other").iterdir()), [])

    def test_runtime_only_image_rejects_vendor_files_and_changed_recipe(self):
        path = self.root / "runtime.zip"
        def make(extra=None, corrupt=False, corrupt_cli=False):
            with zipfile.ZipFile(path, "w") as z:
                for name in guest["REQUIRED"] - {guest["MANIFEST"], guest["RUNTIME"]}:
                    z.writestr(name, b"runtime test fixture")
                z.writestr(guest["RUNTIME"], json.dumps(guest["runtime_inputs"]()))
                elf = bytearray(64)
                elf[:7] = b"\x7fELF\x02\x01\x01"
                elf[16:20] = bytes([2, 0, 183, 0])
                tools = {}
                for name in (guest["PKG_TOOL"], guest["LAUNCHER"]):
                    z.writestr(name, elf)
                    tools[name] = hashlib.sha256(elf).hexdigest()
                z.writestr(guest["TOOL_DIGESTS"], json.dumps(tools))
                for member, (source, _) in guest["PKG_FILES"].items():
                    if corrupt_cli and member == "usr/bin/pkg":
                        z.writestr(member, source.read_bytes() + b"x")
                    else:
                        z.write(source, member)
                for name in guest["RECIPE_FILES"]:
                    value = (guest["RECIPES"] / name).read_bytes()
                    z.writestr(guest["CATALOG"] + name, value + b"x" if corrupt else value)
                if extra:
                    z.writestr(extra, self.file)
        make()
        with zipfile.ZipFile(path) as z:
            self.assertTrue(guest["members"](z))
        for extra in (guest["APP"] + "sample.exe", guest["MANIFEST"]):
            make(extra)
            with zipfile.ZipFile(path) as z, self.assertRaisesRegex(ValueError, "unexpected"):
                guest["members"](z)
        make(corrupt_cli=True)
        with zipfile.ZipFile(path) as z, self.assertRaisesRegex(ValueError, "package catalogue CLI input mismatch"):
            guest["members"](z)
        make(corrupt=True)
        with zipfile.ZipFile(path) as z, self.assertRaisesRegex(ValueError, "catalogue"):
            guest["members"](z)


if __name__ == "__main__":
    unittest.main()
