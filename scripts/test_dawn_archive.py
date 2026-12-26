"""python3 -B -S test_dawn_archive.py"""
import base64
from contextlib import redirect_stdout
import gzip
import hashlib
import io
import itertools
import json
import mmap
import os
from pathlib import Path
from runpy import run_path
import stat
import sys
import tempfile
import unittest
from unittest.mock import patch

build_index = run_path(str(Path(__file__).with_name("dawn_archive.py")))["build_index"]


def member(name, payload=b"", mode=0o100755):
    name = name.encode() + b"\0"
    fields = (5, mode, 3, 4, 1, 11, len(payload), 2, 0, 0, 0, len(name), 0)
    header = b"070701" + b"".join(b"%08X" % value for value in fields)
    return header + name + bytes(-(len(header) + len(name)) % 4) + payload + bytes(-len(payload) % 4)


def records(blob):
    pos = 0
    while True:
        head = blob[pos:pos + 110]
        size = int(head[54:62], 16)
        n = int(head[94:102], 16)
        name = blob[pos+110:pos+109+n]
        start = (pos + 110 + n + 3) // 4 * 4
        yield name, head, start, size
        pos = (start + size + 3) // 4 * 4
        if name == b"TRAILER!!!":
            return


def sri(data):
    return "sha256-" + base64.b64encode(hashlib.sha256(data).digest()).decode()


class DawnArchiveTest(unittest.TestCase):
    def test_reject_compiler_paths_in_public_wasm(self):
        check = run_path(str(Path(__file__).with_name("package_dawn_web.py")))["check_public_module"]
        for base in (Path.home(), Path(__file__).resolve().parents[1]):
            data = b"\x00asm\x01\0\0\0" + os.fsencode(base) + b"/.cargo/registry/src/example.rs"
            self.path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "local source path"):
                check(self.path)
            self.assertEqual(self.path.read_bytes(), data)
        self.path.write_bytes(b"\0asm\x01\0\0\0/build/cargo/registry/src/example.rs")
        check(self.path)

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / "rootfs.cpio"
        self.stage = Path(temp.name) / "stage"

    def check_index(self, archive):
        digest = hashlib.sha256()
        with archive.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as src:
            digest.update(src)
            index = build_index(archive, self.stage)
            self.assertEqual([p.name for p in self.stage.iterdir()], ["rootfs.seed.gz"])
            packed = (self.stage / "rootfs.seed.gz").read_bytes()
            seed = gzip.decompress(packed)
            self.assertEqual(index["version"], 1)
            self.assertEqual(index["seed"], {"size":len(seed), "integrity":sri(seed)})
            self.assertEqual(index["packed"], {"size":len(packed), "integrity":sri(packed)})
            self.assertEqual(len(seed) % 512, 0)
            entries, retained = [], {}
            for old, new in itertools.zip_longest(records(src), records(seed)):
                name, head, data, size = old
                new_name, new_head, start, length = new
                self.assertEqual(name, new_name)
                self.assertEqual(head[:54] + head[62:], new_head[:54] + new_head[62:])
                self.assertEqual(src[data:data+length], seed[start:start+length])
                if size != length:
                    self.assertTrue(stat.S_ISREG(int(head[14:22], 16)) and size > 4096)
                    self.assertEqual(length, 64)
                    entries.append([start, data, size, sri(memoryview(src)[data:data+size])])
                else:
                    retained[name] = seed[start:start+length]
            self.assertEqual(entries, index["entries"])
            self.assertEqual(hashlib.sha256(src).digest(), digest.digest())
        return retained, index

    def test_boundaries_metadata_and_offsets(self):
        large = bytes(range(251)) * 19
        commands = ("bin/sh", "./bin/bash", "bin/dash", "/usr/bin/uname", "usr/bin/echo",
                    "usr/bin/cat", "lib/ld-linux-aarch64.so.1", "lib/libc.so.6",
                    "usr/lib/aarch64-linux-gnu/libtinfo.so.6.4", "etc/ld.so.cache")
        self.path.write_bytes(member("first", large) + member("bin/link", large, 0o120777)
                              + member("small", large[:4096]) + member("second", large[:4097])
                              + b"".join(member(name, large) for name in commands)
                              + member("TRAILER!!!", mode=0))
        retained, index = self.check_index(self.path)
        self.assertEqual(len(index["entries"]), 2)
        for name in (*commands, "bin/link", "small"):
            self.assertIn(name.encode(), retained)
        self.assertEqual(index, build_index(self.path, self.stage))

    def test_corruption_fails_before_publish(self):
        good = member("bin/sh", b"abcde")
        trailer = member("TRAILER!!!", mode=0)
        for invalid in (b"", good, good[:109], good[:-4], b"070702" + good[6:] + trailer,
                        good[:54] + b"GGGGGGGG" + good[62:] + trailer,
                        good[:94] + b"FFFFFFFF" + good[102:] + trailer,
                        good.replace(b"bin/sh\0", b"bin/sh!") + trailer,
                        good + trailer + b"garbage", good + member("TRAILER!!!", b"data")):
            self.path.write_bytes(invalid)
            with self.assertRaises(ValueError):
                build_index(self.path, self.stage)
            self.assertFalse((self.stage / "rootfs.seed.gz").exists())

    def test_refuse_overwriting_input(self):
        path = self.path.with_name("rootfs.seed.gz")
        payload = member("x") + member("TRAILER!!!", mode=0)
        path.write_bytes(payload)
        with self.assertRaises(ValueError):
            build_index(path, path.parent)
        self.assertEqual(path.read_bytes(), payload)


class HistoryTheaterTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.stage = Path(tmp.name).resolve()
        (self.stage / "city").mkdir()
        api = run_path(str(Path(__file__).with_name("package_dawn_web.py")))
        self.package = api["package_history_theater"]

    def test_drift_aborts_before_output(self):
        root = self.stage / "fixture"
        city = root / "web/dawn-wasm/theater"
        spatial = root / "libraryOS/displayos/assets/spatial"
        city.mkdir(parents=True)
        spatial.mkdir(parents=True)
        for leaf in ("sky", "light", "district", "flight", "stage", "cinema", "scene"):
            (city / (leaf + ".js")).write_bytes(b"")
        (city / "initial.json").write_bytes(b"private")
        (spatial / "crane.f32le").write_bytes(b"invalid")
        with patch.dict(self.package.__globals__, ROOT=root):
            for n in (0, 2):
                (city / "flight.js").write_bytes(b"CRANE_DATA" * n)
                with self.assertRaisesRegex(ValueError, "token"):
                    self.package(self.stage)
            (city / "flight.js").write_bytes(b"CRANE_DATA")
            with self.assertRaisesRegex(ValueError, "crane.f32le"):
                self.package(self.stage)
        self.assertFalse(list((self.stage / "city").iterdir()))


class DawnPackageTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.cpu = self.root / "cpu"
        self.archive = self.root / "rootfs.cpio"
        self.archive.write_bytes(member("bin/sh", b"shell" * 1024) + member("TRAILER!!!", mode=0))
        self.image = self.root / "kernel"
        self.image.write_bytes(b"native" + self.archive.read_bytes())
        self.package = run_path(str(Path(__file__).with_name("package_dawn_web.py")))["main"]
        wasm = b"\0asm\x01\x00\x00\x00"
        artifact = self.root / (hashlib.sha256(wasm).hexdigest() + ".wasm")
        artifact.write_bytes(wasm)
        names = ("displayos", "storageos", "orchestratoros", "linux_compat_guest", "networkos",
                 "diagnosticsos", "kagiroi_kernel", "wasm_policy_sched", "orchestratoros_recovery")
        self.commands = self.root / "commands"
        self.commands.write_bytes(b"\x7fELF" + b"program" * 1024)
        self.report = self.root / "report.json"
        self.report.write_text(json.dumps({
            "version": 3, "target": "wasm32-unknown-unknown", "compiled_all": True,
            "source_generation": "fixture", "native_image": {
                "source": "provided_image", "sha256": hashlib.sha256(self.image.read_bytes()).hexdigest()},
            "linux_commands": {"artifact": str(self.commands),
                               "sha256": hashlib.sha256(self.commands.read_bytes()).hexdigest()},
            "targets": [{"image": n, "state": "compiled_with_entry", "entry": "boot",
                         "artifact": str(artifact)} for n in names],
        }))

    def bundle(self, *flags):
        out = self.root / "bundle"
        args = ["package_dawn_web.py", "--out", str(out), "--system-report", str(self.report),
                "--cpu-dir", str(self.cpu), "--rootfs", str(self.archive), "--native-image", str(self.image), *flags]
        # Only the broker generation query is outside this packaging fixture.
        def check_source(generation):
            self.assertEqual(generation, "fixture")
        output = io.StringIO()
        with patch.dict(self.package.__globals__, check_source=check_source), \
                patch.object(sys, "argv", args), redirect_stdout(output):
            self.package()
        directory = Path(output.getvalue().strip())
        inventory = (directory / "assets.json").read_bytes()
        self.assertEqual(directory.name, hashlib.sha256(inventory).hexdigest())
        files = {p.relative_to(directory).as_posix() for p in directory.rglob("*") if p.is_file()}
        self.assertEqual(files, set(json.loads(inventory)) | {"assets.json"})
        for leaf in ("city/history-projection.mjs", "city/history-clouds.webp"):
            self.assertEqual(json.loads(inventory)[leaf], hashlib.sha256((directory / leaf).read_bytes()).hexdigest())
        return directory, files, json.loads((directory / "linux.json").read_bytes())

    def test_boot_image_cannot_also_be_an_app(self):
        report = json.loads(self.report.read_bytes())
        report["targets"][0]["entry"] = "_start"
        self.report.write_text(json.dumps(report))
        with self.assertRaisesRegex(ValueError, "boot image advertised as an app: displayos"):
            self.bundle("--without-linux-archive")

    def test_lite_has_one_copy_of_each_boot_module_bound_to_the_build(self):
        directory, files, _ = self.bundle("--without-linux-archive")
        records = {row["image"]: row["module"] for row in
                   json.loads((directory / "system.json").read_bytes())["targets"]}
        for image, role in (("displayos", "display"), ("kagiroi_kernel", "kernel"),
                            ("storageos", "storage"), ("orchestratoros", "orchestrator"),
                            ("linux_compat_guest", "linux"), ("networkos", "network"),
                            ("diagnosticsos", "diagnostics")):
            with self.subTest(image=image):
                self.assertNotIn("system/" + image + ".wasm", files)
                raw = (directory / (role + ".wasm")).read_bytes()
                self.assertEqual(records[image]["size"], len(raw))
                self.assertEqual(records[image]["integrity"],
                                 "sha256-" + base64.b64encode(hashlib.sha256(raw).digest()).decode())
        self.assertTrue({"system/wasm_policy_sched.wasm", "system/orchestratoros_recovery.wasm"} <= files)

    def test_lite_needs_no_cpu_artifacts_and_checks_the_native_archive(self):
        directory, files, config = self.bundle("--without-linux-archive")
        self.assertFalse(json.loads((directory / "modules.json").read_bytes())["linux_userland"])
        self.assertFalse(config["archive_included"])
        self.assertIsNone(config["cpu"])
        self.assertIsNone(config["demand"])
        self.assertNotIn("commands", config)
        self.assertFalse(files & {"commands.cpio", "cpu.wasm", "kwemu-jit.mjs", "cpu.json", "LICENSE.kwemu",
                                  "LICENSE.kwemu-js", "rootfs.cpio", "rootfs.seed.gz", "rootfs.index.gz"})
        self.assertTrue({"network.wasm", "linux/worker.mjs", "linux.wasm"} <= files)
        self.archive.write_bytes(self.archive.read_bytes() + b"X")
        with self.assertRaisesRegex(ValueError, "rootfs bytes"):
            self.bundle("--without-linux-archive")

    def check_commands(self, directory, config):
        names = Path(__file__).resolve().parents[1] / "apps/commands/names.txt"
        offered = [line.split("\t")[:2] for line in names.read_text("utf-8").splitlines()]
        before = (directory / "commands.cpio").read_bytes()
        whole = before + (directory / "rootfs.cpio").read_bytes()
        members = {name: (int(head[14:22], 16), whole[at:at + size], at) for name, head, at, size in records(whole)}
        # One program and a link to it for each name. What a browser cannot
        # do is not offered.
        mode, program, at = members.pop(b"usr/bin/commands")
        self.assertEqual((mode, program), (0o100755, self.commands.read_bytes()))
        for name, _ in offered:
            mode, body, _ = members.pop(b"usr/bin/" + name.encode())
            self.assertEqual((mode, body), (0o120777, b"commands"))
        self.assertEqual(config["list"], [row for row in offered if row[0] != "df"])
        self.assertEqual({key: config[key] for key in ("size", "integrity")},
                         {"size": len(before), "integrity": sri(before)})
        # Offsets of the index count through both files.
        index = json.loads(gzip.decompress((directory / "rootfs.index.gz").read_bytes()))
        self.assertEqual([entry[1:3] for entry in index["entries"]], [[at, len(program)]])
        self.assertIn(b"bin/sh", members)

    def test_refuse_changed_x64_inputs_and_licenses(self):
        prepared = self.root / "x64"
        prepared.mkdir()
        prepare = run_path(str(Path(__file__).resolve().parents[1] / "web/dawn-wasm/x64/prepare.py"))
        with self.assertRaisesRegex(ValueError, "missing"):
            prepare["checked"](prepared, False)
        (prepared / "remu.tar.gz").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "incorrect source digest"):
            prepare["checked"](prepared, False)
        (prepared / "NOTICES.txt").write_bytes(b"changed notices")
        (prepared / "inputs.json").write_text(json.dumps({**prepare["identity"](), "notices": "0"*64}))
        with self.assertRaisesRegex(ValueError, "prepare the x86-64 CPU again"):
            self.bundle("--without-linux-archive", "--x64-cpu", str(prepared))

    def test_refuses_changed_win32_source(self):
        altered = self.root / "source.tar.gz"
        altered.write_bytes(b"unexpected upstream contents")
        with self.assertRaisesRegex(ValueError, "upstream source digest mismatch"):
            self.bundle("--without-linux-archive", "--win32-browser86", str(altered))

    def test_full_retains_licenses_and_rejects_changed_programs(self):
        self.cpu.mkdir()
        bridge = Path(__file__).resolve().parents[1] / "web/dawn-wasm/linux"
        for leaf in ("cpu.wasm", "kwemu-jit.mjs", "LICENSE.kwemu", "LICENSE.kwemu-js"):
            (self.cpu / leaf).write_bytes(leaf.encode())
        (self.cpu / "cpu.json").write_text(json.dumps({
            "sha256": hashlib.sha256(b"cpu.wasm").hexdigest(),
            "jit_sha256": hashlib.sha256(b"kwemu-jit.mjs").hexdigest(),
            "bridge_sha256": hashlib.sha256((bridge / "cpu.c").read_bytes()).hexdigest(),
            "builder_sha256": hashlib.sha256((bridge / "build_cpu.py").read_bytes()).hexdigest(),
            "revision": "83c65c3cb496737390ed002eceac18de0db1f6a8",
        }))
        directory, files, config = self.bundle()
        self.assertTrue(config["archive_included"])
        self.assertEqual(config["cpu"]["integrity"], sri(b"cpu.wasm"))
        self.assertTrue({"rootfs.cpio", "rootfs.seed.gz", "rootfs.index.gz"} <= files)
        for src in self.cpu.iterdir():
            self.assertEqual((directory / src.name).read_bytes(), src.read_bytes())
        self.check_commands(directory, config["commands"])
        program = self.commands.read_bytes()
        self.commands.write_bytes(program + b"changed")
        with self.assertRaisesRegex(ValueError, "basic commands are not those of this build"):
            self.bundle()
        self.commands.write_bytes(program)
        (self.cpu / "kwemu-jit.mjs").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "instruction core differs"):
            self.bundle()


if __name__ == "__main__":
    unittest.main()
