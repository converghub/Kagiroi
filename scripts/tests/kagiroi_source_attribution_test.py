#!/usr/bin/env python3
"""Offline checks for the sources and notices linked from the contribution guides."""

import hashlib
import json
import os
import re
import runpy
import subprocess
import tarfile
import tempfile
import tomllib
import unittest
from pathlib import Path
from urllib.parse import unquote, urlsplit


ROOT = Path(__file__).resolve().parents[2]
EXPORT = runpy.run_path(str(ROOT / "scripts/public_source/export.py"))
CHECKOUT = runpy.run_path(str(ROOT / "scripts/public_source/checkout.py"))
WEB = ROOT / "web/dawn-wasm"


def source_files() -> set[str]:
    """The files of the source, without build output: as Git knows them, or all in an extracted archive."""
    if (ROOT / ".git").exists():
        listed = subprocess.run(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                                cwd=ROOT, check=True, capture_output=True).stdout.decode().split("\0")
        return {name for name in listed if name and (ROOT / name).is_file()}
    return {str(path.relative_to(ROOT)) for path in ROOT.rglob("*")
            if path.is_file() and path.relative_to(ROOT).parts[0] != "out"}


def prose(text: str) -> str:
    """Markdown without its code blocks."""
    kept, fence = [], None
    for line in text.splitlines():
        mark = re.match(r" {0,3}(`{3,}|~{3,})", line)
        if fence is None and mark:
            fence = mark[1]
        elif fence is None:
            kept.append(line)
        elif mark and mark[1].startswith(fence) and not line.strip().strip(fence[0]):
            fence = None
    return "\n".join(kept)


def links(text: str) -> list[str]:
    """The targets of inline, reference and HTML links, without those in inline code."""
    text = re.sub(r"(`+)(?!`).*?(?<!`)\1(?!`)", "", text)
    inline = re.findall(r"\]\(\s*(?:<([^>]*)>|([^)\s]+))(?:\s+[^)]*)?\)", text)
    return [*(quoted or plain for quoted, plain in inline),
            *re.findall(r"^ {0,3}\[[^\]]+\]:\s*<?([^\s>]+)", text, re.MULTILINE),
            *re.findall(r'(?:src|href)="([^"]+)"', text)]


def headings(text: str) -> set[str]:
    """The anchors that GitHub makes from the headings, and those a document sets itself."""
    found, times = set(re.findall(r'<a (?:id|name)="([^"]+)"', text)), {}
    for heading in re.findall(r"^ {0,3}#{1,6}[ \t]+(.+?)(?:[ \t]+#+)?[ \t]*$", text, re.MULTILINE):
        shown = re.sub(r"<[^>]+>", "", re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", heading))
        anchor = re.sub(r"[^\w\- ]", "", shown.strip().lower()).replace(" ", "-")
        times[anchor] = times.get(anchor, -1) + 1
        found.add(f"{anchor}-{times[anchor]}" if times[anchor] else anchor)
    return found


class SourceAttributionTest(unittest.TestCase):
    def test_license_texts_and_first_party_npm_metadata(self):
        # https://www.apache.org/licenses/LICENSE-2.0.txt
        self.assert_digest(ROOT / "LICENSE", EXPORT["LICENSE_SHA256"])
        self.assertIn("Kagiroi contributors", (ROOT / "NOTICE").read_text(encoding="utf-8"))
        # GPL version 2 with the FSF address in Franklin Street, for the QEMU patches.
        # gnu.org may serve a copy with a newer address.
        self.assert_digest(ROOT / "LICENSES/GPL-2.0.txt",
                           "8177f97513213526df2cf6184d8ff986c675afb514d4e68a404010521b880643")
        # Exact copies for the patches. COPYING of virglrenderer and LICENSE of ANGLE come
        # from the commits in qemu-virgl-metal-v1/source-lock.json.
        self.assert_digest(ROOT / "LICENSES/virglrenderer.txt",
                           "3b32caf16e2402c2aff2b716858713f3e1feded85c25e71bf829816ee5009402")
        self.assert_digest(ROOT / "LICENSES/ANGLE.txt",
                           "bf4da21bd20bcfb5b60b7ecc67fa864a79be049e21d6178076887f178dd6c71a")
        for directory in (ROOT, ROOT / "crates/kagiroi_task_runtime/claude_sidecar"):
            with self.subTest(directory=directory):
                package = json.loads((directory / "package.json").read_bytes())
                lock = json.loads((directory / "package-lock.json").read_bytes())
                self.assertIs(package["private"], True)
                self.assertEqual(package["license"], "Apache-2.0")
                self.assertEqual(lock["packages"][""]["license"], package["license"])

    def test_document_links_resolve_with_exact_case(self) -> None:
        """Check the links between files and to headings in every Markdown document.

        The names come from Git, so a wrong case fails on macOS, too."""
        files = source_files()
        folders = {str(folder) for name in files for folder in Path(name).parents}
        texts = {name: prose((ROOT / name).read_text(encoding="utf-8")) for name in files if name.endswith(".md")}
        for guide in ("README.md", "README.en.md", "CONTRIBUTING.md", "THIRD_PARTY.md",
                      "tools/kagiroi_pkg_tool/README.md", "web/wasm-web-demo/README.md"):
            self.assertTrue(links(texts[guide]), guide)
        anchors, broken = {}, []
        for document, text in texts.items():
            for target in links(text):
                url = urlsplit(target)
                if url.scheme != "file" and (url.scheme or url.netloc):
                    continue
                path = os.path.normpath(Path(document).parent / unquote(url.path)) if url.path else document
                if url.scheme or path not in files and path not in folders:
                    broken.append(f"{document}: {target}: no such file")
                elif url.fragment and path in texts:
                    if path not in anchors:
                        anchors[path] = headings(texts[path])
                    if unquote(url.fragment) not in anchors[path]:
                        broken.append(f"{document}: {target}: no such heading")
        if broken:
            self.fail("\n" + "\n".join(broken))

    def test_links_are_read_as_github_shows_them(self) -> None:
        text = prose("# A *b*: `c_d`\n## 二つ目（例）\n## 二つ目（例）\n"
                     "[x](a.md#b) [y](<c d.md>) ![z](e.png 'title') `[no](code.md)`\n[ref]: f.md\n"
                     '<a id="own"></a><img src="g.png">\n```sh\n# not a heading\n[no](fence.md)\n```\n### [h](i.md) j\n')
        self.assertEqual(sorted(links(text)), ["a.md#b", "c d.md", "e.png", "f.md", "g.png", "i.md"])
        self.assertEqual(headings(text), {"a-b-c_d", "二つ目例", "二つ目例-1", "own", "h-j"})

    def assert_digest(self, path: Path, expected: str) -> None:
        self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), expected, str(path.relative_to(ROOT)))

    def test_displayos_font_files_and_notices(self) -> None:
        fonts = ROOT / "libraryOS/displayos/assets/fonts"
        sources = (fonts / "SOURCES.txt").read_text(encoding="utf-8")
        records = {}
        for block in sources.split("\n\n"):
            name = block.partition("\n")[0]
            if not name.endswith((".otf", ".ttf")):
                continue
            self.assertNotIn(name, records)
            records[name] = block
        self.assertTrue(records)
        self.assertEqual(set(records), {p.name for p in fonts.iterdir() if p.suffix in (".otf", ".ttf")})
        for name, block in records.items():
            with self.subTest(font=name):
                hashes = re.findall(r"^  SHA-256: ([a-f0-9]{64})$", block, re.MULTILINE)
                self.assertEqual(len(hashes), 1)
                self.assert_digest(fonts / name, hashes[0])
                notices = re.findall(r"^  License: .+? \(([^,()]+\.txt)[,)]", block, re.MULTILINE)
                self.assertEqual(len(notices), 1)
                self.assertGreater((fonts / notices[0]).stat().st_size, 0)

    def test_displayos_spatial_assets_are_listed(self) -> None:
        """Every embedded scene file needs a written origin before it is committed."""
        assets = ROOT / "libraryOS/displayos/assets/spatial"
        sources = (assets / "SOURCES.txt").read_text(encoding="utf-8")
        records = {}
        for block in sources.split("\n\n"):
            if re.search(r"^  SHA-256: ", block, re.MULTILINE):
                name = block.partition("\n")[0]
                self.assertNotIn(name, records)
                records[name] = block
        self.assertEqual(set(records), {p.name for p in assets.iterdir()} - {"SOURCES.txt"})
        for name, block in records.items():
            with self.subTest(asset=name):
                for field in ("Contents", "Script", "Inputs", "Origin"):
                    self.assertRegex(block, rf"(?m)^  {field}: \S")
                digest, = re.findall(r"^  SHA-256: ([a-f0-9]{64})$", block, re.MULTILINE)
                self.assert_digest(assets / name, digest)

    def test_japanese_bitmap_matches_the_ime_input(self) -> None:
        assets = ROOT / "libraryOS/displayos/assets"
        manifest = json.loads((assets / "ime/mozc/MANIFEST.json").read_bytes())
        bitmap = assets / "fonts/dawn-jp-16.bin"
        self.assert_digest(bitmap, manifest["inputs_of_this_project"][bitmap.relative_to(ROOT).as_posix()])
        notice = (assets / "fonts/dawn-jp-LICENSE.txt").read_text(encoding="utf-8")
        self.assertIn("GNU Unifont Japanese", notice)
        self.assertIn("SIL OPEN FONT LICENSE Version 1.1", notice)

    def test_vendored_s2n_files(self) -> None:
        source = ROOT / "docs/plans/evidence/issue508/bignum/upstream.json"
        hashes = json.loads(source.read_bytes())["files"]
        vendor = ROOT / "apps/hello_world/vendor/s2n-bignum"
        # The proof is in the separate upstream checkout. The C caller is local.
        for name in ("arm/generic/bignum_add.S", "include/_internal_s2n_bignum_arm.h", "LICENSE", "NOTICE"):
            with self.subTest(file=name):
                self.assert_digest(vendor / Path(name).name, hashes[name])

    def assert_inventory(self, directory: Path, records: list[dict], paths: set[Path]) -> None:
        """Require a one-to-one match before reading any manifest-supplied path."""
        self.assertTrue(paths, str(directory))
        expected = {path.relative_to(directory).as_posix() for path in paths}
        self.assertCountEqual([item["path"] for item in records], expected)
        for item in records:
            with self.subTest(file=item["path"]):
                path = directory / item["path"]
                self.assertEqual(path.resolve(strict=True), path)
                self.assert_digest(path, item["sha256"].removeprefix("sha256:"))

    def test_package_tool_notice_matches_the_locked_crates(self) -> None:
        """A version change in Cargo.lock also needs a new notice for the static binary."""
        notice = (ROOT / "apps/pkg/licenses/kagiroi-pkg").read_text(encoding="utf-8")
        crates, _, standard_library = notice.partition("\nThe Rust standard library (MIT)\n")
        listed = set(re.findall(r"(?:^|  )([a-zA-Z0-9_-]+ [0-9][^ ]*) \(", crates, re.MULTILINE))
        packages = tomllib.loads((ROOT / "Cargo.lock").read_text(encoding="utf-8"))["package"]
        self.assertTrue(listed)
        self.assertEqual(listed - {f"{item['name']} {item['version']}" for item in packages}, set())
        manifest = tomllib.loads((ROOT / "tools/kagiroi_pkg_tool/Cargo.toml").read_text(encoding="utf-8"))
        external = {name for name, value in manifest["dependencies"].items()
                    if not (isinstance(value, dict) and "path" in value)}
        self.assertEqual(external - {item.partition(" ")[0] for item in listed}, set())
        # The standard library is linked with crates of its own, which Cargo.lock does not
        # name. Their versions are in lib/rustlib/src/rust/library/Cargo.lock of the toolchain.
        channel = tomllib.loads((ROOT / "rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]
        self.assertIn(f"\nThe standard library of {channel} also contains the following crates.", standard_library)

    def test_qemu_and_renderer_patches_match_each_version(self) -> None:
        toolchains = ROOT / "xtask/support/toolchains"
        directories = sorted(toolchains.glob("qemu-virgl-metal-*"))
        self.assertTrue(directories)
        for directory in directories:
            with self.subTest(version=directory.name):
                source = json.loads((directory / "source-lock.json").read_bytes())
                patches = set(directory.rglob("*.patch"))
                # The original and readback locks use paths relative to the
                # repository. Native providers keep names under patches/.
                schema = source["schema"]
                if schema == "kagiroi.toolchain.qemu_virgl_metal_source_lock.v1":
                    records = [
                        {"path": item["patch_path"], "sha256": item["patch_sha256"]}
                        for item in source["patches"]
                    ]
                    self.assert_inventory(ROOT, records, patches)
                elif schema == "kagiroi.toolchain.qemu_virgl_metal_readback_source_lock.v1":
                    self.assert_inventory(ROOT, [source["patch"]], patches)
                elif schema == "kagiroi.qemu_virgl_native_provider_source_lock.v1":
                    records = list(source["proposal_patches"])
                    for series in source["correction_series"]:
                        records.extend(series["patches"])
                    self.assert_inventory(directory / "patches", records, patches)
                else:
                    self.fail(f"Unrecognized source lock for {directory.name}")

    def test_memory_city_records_match_the_files(self) -> None:
        city = WEB / "site/city"
        hashes = json.loads((WEB / "native/ink-source.json").read_bytes())
        module = (city / "ink-source.mjs").read_text(encoding="utf-8")
        field, = re.findall(r"^export const kernelField = (.+);$", module, re.MULTILINE)
        shader = json.loads(field).encode("utf-8")
        self.assertEqual(hashlib.sha256(shader).hexdigest(), hashes["shaders/Kernel.glsl"])
        # The page compares the optional helper with this digest before it offers a download.
        helper = hashlib.sha256((WEB / "local/kagiroi-advice.py").read_bytes()).hexdigest()
        self.assertEqual(json.loads((city / "advice.json").read_bytes()), {"sha256": helper})

    def test_scene_assets_match_the_list(self) -> None:
        directory = ROOT / "libraryOS/displayos/assets/spatial"
        text = (directory / "SOURCES.txt").read_text(encoding="utf-8")
        listed = dict(re.findall(r"^(\S+)\n(?:  .*\n)*?  SHA-256: ([0-9a-f]{64})$", text, re.MULTILINE))
        self.assertEqual(set(listed), {path.name for path in directory.iterdir()} - {"SOURCES.txt"})
        for name, digest in listed.items():
            self.assert_digest(directory / name, digest)

    def test_distribution_keeps_every_file_and_adds_an_inventory(self):
        files = {"LICENSE": (ROOT / "LICENSE").read_bytes(), "tool.sh": b"#!/bin/sh\n"}
        with self.assertRaisesRegex(ValueError, "SOURCE_DISTRIBUTION"):
            EXPORT["distribution"]({**files, EXPORT["MANIFEST"]: b""})
        with self.assertRaisesRegex(ValueError, "Apache License"):
            EXPORT["distribution"]({**files, "LICENSE": b"modified"})
        public = EXPORT["distribution"](files, revision="1" * 40, executable={"tool.sh"})
        manifest = json.loads(public.pop(EXPORT["MANIFEST"]))
        self.assertEqual(public, files)
        self.assertEqual((manifest["source_commit"], manifest["license"]), ("1" * 40, "Apache-2.0"))
        self.assertEqual(set(manifest["files"]), set(files))
        self.assertEqual(manifest["files"]["tool.sh"], {
            "mode": "100755", "sha256": hashlib.sha256(files["tool.sh"]).hexdigest()})

    @unittest.skipIf((ROOT / EXPORT["MANIFEST"]).exists() or not (ROOT / ".git").exists(),
                     "needs the commits of the development repository")
    def test_committed_tree_is_ready_to_publish(self):
        """Build the whole distribution, so a new path, address or key fails here first."""
        files, executable = EXPORT["snapshot"]("HEAD")
        EXPORT["distribution"](files, executable=executable)

    def test_private_data_is_reported_without_its_value(self):
        # Join each sample here. This file goes through the same check.
        samples = {
            "host path": [
                *(b"\x00" + prefix + b"unreviewed-person/project" for prefix in (
                    b"/Users/", b"/Volumes/", b"/home/", b"C:\\Users\\", b"C:\\\\Users\\\\")),
                b"/private/var/" + b"folders/ab/unreviewed-person/T",
                b"/private/tmp/claude-1/-Users-" + b"unreviewed-person",
            ],
            "mail address": [
                b"From: Somebody <unreviewed-person" + b"@mail-host.jp>",
                b"unreviewed-person" + b"@noreply.example.com.jp",
                b"unreviewed-person" + b"@mail-host.jp(home)",
                b"unreviewed-person" + b"@mail-host.jp_old",
            ],
            "private key": [
                b"-----BEGIN " + kind + b"-----\nunreviewed-person" for kind in (
                    b"PRIVATE KEY", b"RSA PRIVATE KEY", b"OPENSSH PRIVATE KEY", b"PGP PRIVATE KEY BLOCK")
            ],
            "access token": [prefix + b"unreviewedperson" * 5 for prefix in (b"ghp" + b"_", b"sk" + b"-", b"npm" + b"_")],
        }
        # The archive must have the licence, but the check covers every other file.
        license_text = (ROOT / "LICENSE").read_bytes()
        for kind, values in samples.items():
            for number, value in enumerate(values):
                with self.subTest(kind=kind, number=number):
                    with self.assertRaisesRegex(ValueError, f"{kind} in notes/a.txt") as caught:
                        EXPORT["distribution"]({"LICENSE": license_text, "notes/a.txt": b"x " + value})
                    self.assertNotIn("unreviewed", str(caught.exception))
        with self.assertRaisesRegex(ValueError, "member name") as caught:
            EXPORT["distribution"]({"LICENSE": license_text, "notes/Users/" + "unreviewed-person/log": b""})
        self.assertNotIn("unreviewed", str(caught.exception))
        harmless = "\n".join([
            "/home/dawn/写真 /home/shared /Users/example/project", "Co-Authored-By: Claude <noreply@anthropic.com>",
            "1+someone@users.noreply.github.com", "test@example.invalid", "git@github.com:owner/repo.git",
            "wl_registry@2.bind(1)", "import '@scope/package'", "-----BEGIN CERTIFICATE-----", "sk-short",
        ]).encode()
        self.assertEqual(list(EXPORT["private_data"](harmless)), [])

    def test_fresh_checkout_verifies_before_initializing_git(self):
        source = "1" * 40
        name = 'script "日本語".sh'
        original = b"#!/bin/sh\ntrue\n"
        files = {"LICENSE": b"license", name: original, ".gitignore": b"*.sh\n"}
        inventory = {path: {"sha256": hashlib.sha256(data).hexdigest(),
                            "mode": "100755" if path == name else "100644"}
                     for path, data in files.items()}
        manifest = {"source_commit": source, "profile": "kagiroi.source.v1",
                    "license": "Apache-2.0", "files": inventory}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "new checkout"
            root.mkdir()
            for path, data in files.items():
                (root / path).write_bytes(data)
            (root / CHECKOUT["MANIFEST"]).write_text(json.dumps(manifest), encoding="utf-8")
            target = root / name
            verify = CHECKOUT["verify"]
            with self.assertRaisesRegex(ValueError, "executable bit"):
                verify(root)
            target.chmod(0o755)
            target.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "content"):
                verify(root)
            target.unlink()
            with self.assertRaisesRegex(ValueError, "missing"):
                verify(root)
            target.symlink_to(root / "LICENSE")
            with self.assertRaisesRegex(ValueError, "without links"):
                verify(root)
            target.unlink()
            target.write_bytes(original)
            target.chmod(0o755)
            extra = root / ".env"
            extra.write_text("local", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unexpected file"):
                verify(root)
            extra.unlink()
            revision, verified = verify(root)
            self.assertEqual(revision, source)
            self.assertFalse((root / ".git").exists())
            extra.touch()
            with self.assertRaisesRegex(ValueError, "changed during import"):
                CHECKOUT["initialize"](root, revision, verified)
            extra.unlink()
            for data, mode in ((b"changed", 0o755), (original, 0o644)):
                target.write_bytes(data)
                target.chmod(mode)
                with self.assertRaisesRegex(ValueError, "changed during import"):
                    CHECKOUT["initialize"](root, revision, verified)
                self.assertFalse((root / ".git").exists())
            target.chmod(0o755)
            CHECKOUT["initialize"](root, revision, verified)

            def git(*args):
                env = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull,
                       "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C"}
                return subprocess.check_output(["git", *args], cwd=root, env=env)

            self.assertEqual(git("rev-list", "--count", "HEAD").strip(), b"1")
            fixed = b"Kagiroi source snapshot <snapshot@kagiroi.invalid> 946684800 +0000"
            self.assertEqual(git("log", "-1", "--format=%an <%ae> %ad%n%cn <%ce> %cd", "--date=raw").splitlines(),
                             [fixed, fixed])
            tracked = git("ls-tree", "-rz", "--name-only", "HEAD").decode().split("\0")
            self.assertEqual(set(tracked) - {""}, set(files))
            self.assertTrue((root / CHECKOUT["MANIFEST"]).exists())
            self.assertEqual(git("status", "--porcelain"), b"")
            self.assertEqual(git("check-ignore", "--no-index", "-q", name), b"")
            self.assertEqual(git("show", "HEAD:" + name), original)
            self.assertEqual(git("remote"), b"")
            with self.assertRaisesRegex(ValueError, "fresh extraction"):
                verify(root)

    def test_first_commit_can_name_its_author_without_an_ordinary_mail_address(self):
        signature = CHECKOUT["signature"]
        author = "Example 名前 <1+example@users.noreply.github.com>"
        self.assertEqual(signature(author, "2027-01-31T21:00:00+09:00"), author + " 1801396800 +0900")
        for refused in ("Example <example@mail-host.invalid>", "Example", "<1+a@users.noreply.github.com>",
                        " <1+a@users.noreply.github.com>", author + "\n", "A\nB <1+a@users.noreply.github.com>",
                        "A <B> <1+a@users.noreply.github.com>", "A <a@users.noreply.github.com.example.invalid>"):
            with self.subTest(author=refused), self.assertRaisesRegex(ValueError, "--author"):
                signature(refused)
        for refused in ("2027-01-31", "2027-01-31T12:00:00", "1960-01-01T00:00:00+00:00", "now", ""):
            with self.subTest(date=refused), self.assertRaisesRegex(ValueError, "--date"):
                signature(author, refused)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "source"
            root.mkdir()
            (root / "LICENSE").write_bytes(b"license")
            record = {"sha256": hashlib.sha256(b"license").hexdigest(), "mode": "100644"}
            (root / CHECKOUT["MANIFEST"]).write_text(json.dumps({
                "source_commit": "1" * 40, "profile": "kagiroi.source.v1", "license": "Apache-2.0",
                "files": {"LICENSE": record}}), encoding="utf-8")
            CHECKOUT["initialize"](root, *CHECKOUT["verify"](root), signature(author, "2027-01-31T21:00:00+09:00"))
            shown = subprocess.check_output(["git", "log", "-1", "--format=%an <%ae> %ad%n%cn <%ce> %cd", "--date=raw"],
                                            cwd=root, env={"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull,
                                                           "GIT_CONFIG_NOSYSTEM": "1", "LC_ALL": "C"})
            self.assertEqual(shown.decode().splitlines(), [author + " 1801396800 +0900"] * 2)

    def test_archive_is_reproducible_and_never_overwrites(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "source.tar.gz"
            write = EXPORT["write_archive"]
            digest = write(target, {"b": b"second", "a": b"first"}, {"b"})
            self.assertEqual(digest, hashlib.sha256(target.read_bytes()).hexdigest())
            other = target.with_name("again.tar.gz")
            write(other, {"a": b"first", "b": b"second"}, {"b"})
            self.assertEqual(target.read_bytes(), other.read_bytes())
            with self.assertRaises(FileExistsError):
                write(target, {"a": b"unexpected"}, set())
            self.assertEqual(target.read_bytes(), other.read_bytes())
            with tarfile.open(target) as archive:
                self.assertEqual(archive.getnames(), ["kagiroi/a", "kagiroi/b"])
                self.assertEqual(archive.getmember("kagiroi/b").mode, 0o755)
                self.assertEqual(archive.extractfile("kagiroi/a").read(), b"first")


if __name__ == "__main__":
    unittest.main()
