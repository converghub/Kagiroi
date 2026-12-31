"""Check local package selection and temporary mappings without installing files."""

from contextlib import contextmanager
import gzip
import io
import os
from pathlib import Path
import sys
import tarfile
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parent))

from evolution import debian, resources
from probe import digest, ROOT


APP = b"\x7fELFpayload"
DATA = b"<items/>"


def package(path, arch, entries, **fields):
    # A minimal ar archive with one tar member. Exercise the real reader.
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w") as archive:
        for name, raw, mode in entries:
            header = tarfile.TarInfo("./" + name)
            header.size = len(raw)
            header.mode = mode
            archive.addfile(header, io.BytesIO(raw))
    data = gzip.compress(buffer.getvalue(), mtime=0)
    header = f"{'data.tar.gz/':16}{0:<12}{0:<6}{0:<6}{'100644':8}{len(data):<10}\x60\n"
    blob = b"!<arch>\n" + header.encode() + data + b"\n" * (len(data) % 2)
    path.write_bytes(blob)
    return dict(Filename="pool/" + path.name, Architecture=arch, Version="1.0",
                SHA256=digest(blob), Size=str(len(blob)), **fields)


def member(raw=DATA):
    return dict(sha256=digest(raw), bytes=len(raw), package=digest(b"package"))


class Packages(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.app = self.root / "main.deb"
        self.assets = self.root / "tables.deb"
        self.index = {
            "main": package(self.app, "arm64", [("usr/bin/sample", APP, 0o755)],
                            Depends="ignore | maybe, tables (= 1.0), unmet (>= 2.0)"),
            "tables": package(self.assets, "all", [
                ("usr/share/data/rules.xml", DATA, 0o644),
                ("usr/share/data/examples/demo.txt", b"example", 0o644),
                ("usr/share/doc/rules.xml", DATA, 0o644),
                ("usr/share/data/code.json", APP, 0o644),
                ("usr/share/data/file.csv", b"#!/bin/sh", 0o644),
                ("usr/share/data/executable.txt", b"exec", 0o755),
            ]),
        }

    def collect(self, paths=(), **kwargs):
        return debian.collect(digest(b"index"), self.index, kwargs.get("archives", [self.app]),
                              kwargs.get("depots", [self.root]), kwargs.get("allowed", {digest(APP)}), paths)

    def test_only_eligible_data_from_declared_dependencies(self):
        manifest, data = self.collect()
        self.assertEqual(manifest["edges"], [["main", "tables"]])
        self.assertEqual(manifest["sources"], {"main": {"usr/bin/sample": digest(APP)}})
        self.assertEqual(manifest["selection"], "eligible")
        self.assertEqual(data, {"data/rules.xml": DATA, "data/examples/demo.txt": b"example"})
        self.assertEqual(manifest["files"]["data/rules.xml"]["package"], self.index["tables"]["SHA256"])

    def test_recursive_data_graph_requires_every_pinned_bound(self):
        # An intermediate metadata package may carry no eligible data.
        catalog = self.root / "catalog.deb"
        self.index["catalog"] = package(catalog, "all", [("usr/share/doc/info.txt", b"doc", 0o644)],
                                        **{"Pre-Depends": "tables:any (>= 1.0~rc2), tables (<= 1.1)"})
        self.index["catalog"]["Version"] = "2:1.10-4"
        self.index["main"]["Depends"] = "catalog (>= 2:1.9-10), catalog (<< 2:1.11)"
        self.index["tables"]["Depends"] = "catalog (<= 2:1.10-5)"
        files, data = self.collect(["data/rules.xml"])
        self.assertEqual(files["edges"], [["main", "catalog"], ["catalog", "tables"],
                                           ["tables", "catalog"]])
        self.assertEqual(data, {"data/rules.xml": DATA})
        self.assertEqual(files["files"]["data/rules.xml"]["package"], self.index["tables"]["SHA256"])
        self.assertEqual(files["packages"]["catalog"], self.index["catalog"]["SHA256"])
        with patch.object(debian, "MAX_SOURCES", 2), self.assertRaisesRegex(ValueError, "too many"):
            self.collect()
        self.index["main"]["Pre-Depends"] = "catalog (<= 2:1.10-3)"
        with patch.object(debian, "archive") as read, self.assertRaisesRegex(ValueError, "conflicting"):
            self.collect(["data/rules.xml"])
        read.assert_not_called()

    def test_another_parent_cannot_override_a_transitive_constraint(self):
        self.index["main"]["Depends"] = "tables (>= 0.9), intermediate"
        helper = self.root / "intermediate.deb"
        self.index["intermediate"] = package(helper, "all", [
            ("usr/share/other/names.txt", b"data", 0o644)], Depends="tables (>= 1.5)")
        with patch.object(debian, "archive") as read, self.assertRaisesRegex(ValueError, "conflicting"):
            self.collect()
        read.assert_not_called()

    def test_version_ranges_are_intersections_not_new_supply_authority(self):
        def selected(*terms):
            return list(debian.dependencies({"Depends": ", ".join(terms)}, self.index))
        self.assertEqual(selected("tables (>= 0.2)", "tables (<= 1.1)"), ["tables"])
        self.assertEqual(selected("tables (>= 1.0~)", "tables (<< 1.0-1)"), ["tables"])
        for terms in [
                ("tables (>= 0.1)", "tables (<= 0.9)"),
                ("tables (<= 1.8)", "tables (>> 1.0)"),
                ("tables", "tables (= 1.2)"), ("tables (>= 1.0-1)",),
                ("tables (<= 1.0~)",), ("tables:any (>> 0.1)",), ("tables (<< 1.2)",),
                ("tables | another",), ("tables:arm64 (>= 0.1)",), ("main (>= 0.1)",),
                ("tables (>= 0.1) | another",), ("tables (>= unknown)",)]:
            with self.subTest(terms=terms):
                self.assertEqual(selected(*terms), [])
        self.index["main"]["Depends"] = "tables (>= 0.9)"
        self.assets.write_bytes(b"." * self.assets.stat().st_size)
        with self.assertRaisesRegex(ValueError, "wrong package hash"):
            self.collect()

    def test_exact_selection_before_budget_and_verified_staging(self):
        paths = ["data/rules.xml"]
        with patch.object(resources, "MAX_FILES", 1):
            with self.assertRaisesRegex(ValueError, "too much"):
                self.collect()
            manifest, data = self.collect(paths)
        self.assertEqual(manifest["selection"], paths)
        self.assertEqual(data, {"data/rules.xml": DATA})
        debian.stage(self.root, data)
        dest = self.root / "share/data/rules.xml"
        self.assertEqual(dest.stat().st_mode & 0o777, 0o444)
        resources.verify_files(str(self.root / "share") + "/", manifest["files"])
        with self.assertRaises(FileExistsError):
            debian.stage(self.root, data)
        dest.chmod(0o600)
        dest.write_bytes(DATA.lower().replace(b"i", b"o"))
        with self.assertRaisesRegex(ValueError, "changed"):
            resources.verify_files(str(self.root / "share") + "/", manifest["files"])

    def test_missing_or_ambiguous_selection_fails(self):
        for paths in (["data/missing.txt"], ["data/../file.xml"], ["data/rules.xml"] * 2):
            with self.subTest(paths=paths), self.assertRaises(ValueError):
                self.collect(paths)
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            self.collect(depots=[self.root] * 2)

    def test_origins_must_be_arm64_and_bound_to_the_closure(self):
        for archives in ([self.assets], [self.app, self.assets], [self.app] * 2):
            with self.subTest(archives=archives), self.assertRaisesRegex(ValueError, "ARM64"):
                self.collect(archives=archives)
        with self.assertRaisesRegex(ValueError, "not bound"):
            self.collect(allowed={digest(b"elsewhere")})

    def test_untrusted_or_unrelated_dependency_is_never_used(self):
        self.assets.write_bytes(b"." * self.assets.stat().st_size)
        with self.assertRaisesRegex(ValueError, "wrong package hash"):
            self.collect()
        self.index["main"]["Depends"] = "tables | unrelated, tables (= 2.0), tables:any (>> 0.1)"
        with self.assertRaisesRegex(ValueError, "invalid data set"):
            self.collect()
        self.index["main"]["Pre-Depends"] = "tables (>= 1.0)"
        self.assertEqual(list(debian.dependencies(self.index["main"], self.index)), ["tables"])

    def test_malformed_names_and_ambiguous_case(self):
        for name in (None, "lib/a.xml", "../a.csv", "locale/t.xml", "/x/a.csv", "x//a.csv", "file",
                     "x/../a.json", "data/f.so", "x/./a.csv", "x/a.csv\x00.dat", "x/" + "a" * 96 + ".txt"):
            with self.subTest(name=name):
                self.assertFalse(resources.accepted(name))
        for name in ("Data/other.txt", "data/FILE.xml", "data/file.xml/other.dat"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "ambiguous"):
                resources.validate({"data/file.xml": member(), name: member()})
        for size in (True, 0, resources.MAX_FILE + 1):
            with self.assertRaises(ValueError):
                resources.validate({"data/file.xml": dict(member(), bytes=size)})


class Mount(unittest.TestCase):
    def setUp(self):
        self.out = Mock()
        self.table = {"files": {"items/raw.xml": member()}}
        self.cfg = {"role": "execute", "cases": [{}], "data": self.table}

    @contextmanager
    def simulated_guest(self):
        with tempfile.TemporaryDirectory() as directory:
            original = Path(directory) / "pkg"
            share = Path(directory) / "share"
            share.mkdir()
            (original / "items").mkdir(parents=True)
            (original / "items/raw.xml").write_bytes(DATA)
            mock = Mock(wraps=os)
            mock.uname.return_value = SimpleNamespace(sysname="Linux", nodename="kagiroi",
                                                      release="6.1.0-kagiroi", machine="aarch64")
            with patch.multiple(resources, os=mock, SHARE=str(share) + "/", PREFIX=str(original) + "/",
                                __file__=ROOT + "/evolution/resources.py"):
                yield original, share, mock

    def test_host_and_multi_case_denied(self):
        with self.assertRaisesRegex(ValueError, "private"):
            with resources.mounted(self.out, self.cfg):
                self.fail("host reached mounting")
        with self.simulated_guest(), self.assertRaisesRegex(ValueError, "private"):
            with resources.mounted(self.out, dict(self.cfg, cases=[{}, {}])):
                self.fail("multi-case reached mounting")

    def test_content_and_receipts(self):
        with self.simulated_guest() as (_, share, _):
            with resources.mounted(self.out, self.cfg):
                self.assertEqual((share / "items/raw.xml").read_bytes(), DATA)
            self.assertFalse((share / "items").is_symlink())
            events = [call.args[0] for call in self.out.expect.call_args_list]
            self.assertEqual(events, [resources.receipt(self.table, phase) for phase in ("installed", "removed")])
            changed = {"files": {"items/raw.xml": member(b"different")}}
            self.assertNotEqual(events[-1], resources.receipt(changed, "removed"))

    def test_refuse_existing_dangling_link(self):
        with self.simulated_guest() as (_, share, _):
            (share / "items").symlink_to("absent")
            with self.assertRaises(FileExistsError):
                with resources.mounted(self.out, self.cfg):
                    self.fail("existing link replaced")
            self.assertEqual(os.readlink(share / "items"), "absent")
            self.out.expect.assert_not_called()

    def test_io_error_after_unlink_cannot_issue_removal_receipt(self):
        with self.simulated_guest() as (_, share, mock):
            def fail_after(path):
                if path == str(share / "items") and not os.path.islink(path):
                    raise OSError("unavailable")
                return os.lstat(path)

            with self.assertRaisesRegex(OSError, "unavailable"):
                with resources.mounted(self.out, self.cfg):
                    mock.lstat.side_effect = fail_after
            self.assertEqual(self.out.expect.call_count, 1)

    def test_tamper_rejected_after_cleanup(self):
        with self.simulated_guest() as (original, share, _):
            with self.assertRaisesRegex(ValueError, "changed"):
                with resources.mounted(self.out, self.cfg):
                    (original / "items/raw.xml").write_bytes(b"different")
            self.assertFalse((share / "items").is_symlink())
            self.assertEqual(self.out.expect.call_count, 1)

    def test_cleanup_on_error_and_never_unlink_replacement(self):
        with self.simulated_guest() as (_, share, _):
            with self.assertRaisesRegex(RuntimeError, "child"):
                with resources.mounted(self.out, self.cfg):
                    raise RuntimeError("child")
            self.assertFalse((share / "items").is_symlink())
            with self.assertRaisesRegex(RuntimeError, "mapping"):
                with resources.mounted(self.out, self.cfg):
                    (share / "items").unlink()
                    (share / "items").symlink_to("different")
            self.assertEqual(os.readlink(share / "items"), "different")
            self.assertEqual(self.out.expect.call_count, 2)


if __name__ == "__main__":
    unittest.main()
