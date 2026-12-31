# SPDX-License-Identifier: Apache-2.0
"""Offline tests for the optional shelf package. No builds or network."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import kagiroi_assemblium as app


def elf(machine):
    return b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + bytes([2, 0, machine, 0]) + bytes(44)


def archive(members):
    target = io.BytesIO()
    with tarfile.open(fileobj=target, mode="w:gz") as package:
        for name, data in members:
            item = tarfile.TarInfo(app.RELEASE + "/" + name)
            if data is None:
                item.type = tarfile.SYMTYPE
                item.linkname = "other"
            else:
                item.size = len(data)
            package.addfile(item, io.BytesIO(data or b""))
    return target.getvalue()


class Reader(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.store = self.root / "out/compat/assemblium"
        self.prepared = self.root / "prepared"
        self.prepared.mkdir()
        self.runner = self.root / "kapp"
        self.notices = b"runner notices"
        receipt = json.dumps(app.X64.receipt(self.notices), sort_keys=True).encode()
        self.bin = elf(183) + b"Kagiroi/Dawn/x64/1/" + app.X64.sha(receipt).encode()
        self.runner.write_bytes(self.bin)
        (self.prepared / "NOTICES.txt").write_bytes(self.notices)
        (self.prepared / "inputs.json").write_bytes(receipt)
        self.members = [("assemblium", elf(62)), ("LICENSE", b"test license")]
        self.tar = archive(self.members)
        self.local = self.root / "release.tar.gz"
        self.local.write_bytes(self.tar)
        pins = {n: (len(d), app.X64.sha(d)) for n, d in self.members}
        mocks = [
            patch.multiple(app, ROOT=self.root, STORE=self.store, MEMBERS=pins,
                           SIZE=len(self.tar), DIGEST=app.X64.sha(self.tar)),
            patch.object(app.X64, "RUNNER", self.runner),
            patch.object(app.urllib.request, "urlopen", side_effect=AssertionError("unexpected network")),
            patch.object(app.subprocess, "run", side_effect=AssertionError("unexpected command")),
        ]
        for mock in mocks:
            mock.start()
            self.addCleanup(mock.stop)

    def test_opt_in_snapshot_and_disable(self):
        self.assertEqual(app.shelf_payload(), {})
        self.assertFalse(self.store.exists())
        with redirect_stdout(io.StringIO()):
            self.assertEqual(app.main(["--archive", str(self.local), "--prepared", str(self.prepared)]), 0)
        self.local.unlink()
        self.runner.unlink()
        self.assertEqual(app.shelf_payload(), {
            "lib/kapp": (self.bin, 0o755), "lib/kapp-NOTICES.txt": (self.notices, 0o444),
            "lib/Assemblium-LICENSE.txt": (b"test license", 0o444),
            "lib/assemblium.x64": (elf(62), 0o444),
        })
        with redirect_stdout(io.StringIO()):
            self.assertEqual(app.main(["--disable"]), 0)
        self.assertEqual(app.shelf_payload(), {})
        self.assertTrue((self.store / app.DIGEST).exists())

    def test_wrong_version_duplicate_missing_link_or_unpinned_member(self):
        with self.assertRaisesRegex(ValueError, "archive mismatch"):
            app.upstream(self.tar[:-1])
        for members in (self.members * 2, self.members[:1], [self.members[0], ("LICENSE", None)],
                        [("assemblium", elf(183)), self.members[1]],
                        [self.members[0], ("../LICENSE", self.members[1][1])]):
            raw = archive(members)
            with self.subTest(members=members), patch.multiple(app, SIZE=len(raw), DIGEST=app.X64.sha(raw)):
                with self.assertRaisesRegex(ValueError, "member"):
                    app.upstream(raw)

    def test_failed_replacement_keeps_the_previously_enabled_snapshot(self):
        app.prepare(self.local, self.prepared)
        old = app.shelf_payload()
        for invalid in [elf(183), elf(62) + self.bin, self.bin[:-1]]:
            self.runner.write_bytes(invalid)
            with self.assertRaises(ValueError):
                app.prepare(self.local, self.prepared)
            self.assertEqual(app.shelf_payload(), old)
        self.runner.write_bytes(self.bin)
        (self.prepared / "NOTICES.txt").write_bytes(b"changed")
        with self.assertRaises(ValueError):
            app.prepare(self.local, self.prepared)
        self.assertEqual(app.shelf_payload(), old)

    def test_shelf_rechecks_source_digest_and_rejects_substitution(self):
        app.prepare(self.local, self.prepared)
        with patch.object(app.X64, "receipt", return_value={}):
            with self.assertRaises(ValueError):
                app.shelf_payload()
        item = self.store / app.X64.sha(self.bin)
        item.unlink()
        item.symlink_to(self.runner)
        with self.assertRaises(ValueError):
            app.shelf_payload()
        item.unlink()
        item.write_bytes(self.bin + b"x")
        with self.assertRaises(ValueError):
            app.shelf_payload()
        marker = self.store / "enabled.json"
        marker.unlink()
        marker.symlink_to(marker)
        with self.assertRaises(ValueError):
            app.shelf_payload()
        marker.unlink()
        marker.write_text(json.dumps({"archive": app.DIGEST, "runner": "../kapp", "notices": "x"}))
        with self.assertRaises(ValueError):
            app.shelf_payload()

    def test_unsupported_build_python_stops_before_download_or_changes(self):
        with patch.object(app.sys, "version_info", (3, 9)), patch.object(app.sys, "stderr", io.StringIO()) as err, \
                patch.object(app.urllib.request, "urlopen") as get:
            self.assertEqual(app.main(["--fetch"]), 1)
            self.assertIn("3.11", err.getvalue())
            get.assert_not_called()
            self.assertFalse(self.store.exists())

    def test_build_goes_through_the_checkout_broker_and_fetch_is_explicit(self):
        def prepared(inputs, dest, fetch):
            self.assertEqual(inputs, self.store.parent / "x64-src")
            self.assertEqual(fetch, online)
            dest.mkdir()
            for file in self.prepared.iterdir():
                (dest / file.name).write_bytes(file.read_bytes())

        recipe = SimpleNamespace(run_path=lambda _: {"prepare": prepared})
        for online in False, True:
            with patch.object(app, "runpy", recipe), patch.object(app.subprocess, "run") as build, \
                    patch.object(app.urllib.request, "urlopen", return_value=io.BytesIO(self.tar)) as get:
                app.prepare(None if online else self.local, None)
                if online:
                    get.assert_called_once_with(app.URL, timeout=60)
                else:
                    get.assert_not_called()
                build.assert_called_once()
                words = build.call_args.args[0]
                self.assertEqual(words[0], "out/broker/bin/kagiroi-broker")
                self.assertIn("authority-free-local-diagnostic", words)
                self.assertEqual(words[words.index("--")+1:][:3], ["cargo", "build", "--manifest-path"])
                self.assertIn("--offline", words)
                self.assertEqual(words[-2:], ["--target", "aarch64-unknown-linux-musl"])
                self.assertEqual(build.call_args.kwargs, {"cwd": self.root, "check": True})


if __name__ == "__main__":
    unittest.main()
