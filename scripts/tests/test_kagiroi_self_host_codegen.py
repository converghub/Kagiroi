"""The component diagnostic publishes real generator output and refuses changed bytes."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import struct
import tempfile
import time
import signal
import unittest
from types import SimpleNamespace
from unittest.mock import patch


DRIVER = runpy.run_path(str(Path(__file__).resolve().parents[2] / "xtask/support/self_host/s3_guest.py"))


class CodegenOutput(unittest.TestCase):
    def test_control_rejects_incomplete_input_before_extracting_sources(self):
        control = Path(__file__).resolve().parents[1] / "kagiroi_self_host_codegen_control.py"
        unpack = runpy.run_path(str(control))["unpack"]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / "partial.cpio"
            archive.write_bytes(b"070701" + b"0" * 104)
            with self.assertRaisesRegex(ValueError, "truncated newc member"):
                unpack(archive, root / "sources", root / "rustc")
            self.assertFalse((root / "sources").exists())

    def test_publish_uses_declared_bytes_and_reports_both_guest_children(self):
        publish = DRIVER["publish_codegen"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "gen").mkdir()
            parent = b"KGBP0002" + b"P" * 32 + b"a" * 32 + bytes([4])
            binding = root / "parent"
            binding.write_bytes(parent)
            expected, bundle = {}, bytearray()
            for i in range(7):
                name, data = f"gen/file-{i}.rs", f"generated {i}".encode()
                (root / name).write_bytes(data)
                expected[name] = hashlib.sha256(data).hexdigest()
                bundle.extend(name.encode() + b"\0" + struct.pack("<I", len(data)) + data)
            timing = b"<td>Max concurrency:</td><td>2 (jobs=2 ncpu=1)</td>"
            (root / "cargo-timings").mkdir()
            (root / "cargo-timings/cargo-timing.html").write_bytes(timing)
            records = []
            build = SimpleNamespace(steps=[
                dict(program="kagiroi_guest_codegen", fresh=False, sha256="cd" * 32, pid=81, invoke_elapsed_ms=17001,
                     jobs=2, closed_fds=4, macro_sha256="12" * 32),
                dict(pid=82, invoke_elapsed_ms=12),
            ], tools=SimpleNamespace(assert_no_children=lambda: None, write_record=records.append))
            dest = root / "candidate"
            with patch.dict(publish.__globals__, ROOT=root, CHECKOUT=root, CANDIDATE=dest, TARGET=root):
                with self.assertRaisesRegex(ValueError, "output differs"):
                    publish(build, {**expected, "gen/file-6.rs": "00" * 32}, parent, binding)
                self.assertFalse(dest.exists())
                with patch.dict(build.steps[0], jobs=1), self.assertRaisesRegex(ValueError, "timing jobs"):
                    publish(build, expected, parent, binding)
                publish(build, expected, parent, binding)
                self.assertEqual(dest.read_bytes(), bundle + timing)
                result, = records
                self.assertEqual(result[:8], b"K237GEN3")
                self.assertEqual(len(result), 240)
                self.assertEqual(struct.unpack("<8s4I2Q", result[:40])[2:], (81, 82, 7, 17001, 12))
                self.assertEqual(result[72:104], hashlib.sha256(bundle).digest())
                self.assertEqual(result[104:168], parent[8:72])
                self.assertEqual(result[168:200], hashlib.sha256(bundle + timing).digest())
                self.assertEqual(struct.unpack("<II", result[200:208]), (2, 4))
                self.assertEqual(result[208:], bytes.fromhex("12" * 32))
                with self.assertRaisesRegex(ValueError, "existing codegen candidate"):
                    publish(build, expected, parent, binding)

    def test_wait_timeout_closes_parent_descriptor_and_kill_reaps_child(self):
        low = runpy.run_path(str(Path(__file__).resolve().parents[2] / "xtask/support/self_host/s1b_guest.py"))
        read, write = os.pipe()
        pid = os.fork()
        if pid == 0:
            os.close(write)
            os.read(read, 1)
            os._exit(0)
        opened = []
        def descriptor(child):
            self.assertEqual(child, pid)
            opened.append(os.dup(read))
            return opened[-1]
        try:
            with patch.object(os, "pidfd_open", side_effect=descriptor, create=True):
                self.assertIsNone(low["wait_child_until"](pid, time.monotonic() + 0.015))
            self.assertEqual(len(opened), 1)
            DRIVER["assert_closed_descriptors"](opened)
            status = low["terminate_timed_out_child"](pid)
            self.assertTrue(os.WIFSIGNALED(status))
            self.assertEqual(os.WTERMSIG(status), signal.SIGKILL)
        finally:
            os.close(write)
            os.close(read)
            try:
                os.waitpid(pid, 0)
            except ChildProcessError:
                pass

    def test_macro_store_uses_the_guest_compiler_profile_and_lock(self):
        import contextlib
        import json

        repo = Path(__file__).resolve().parents[2]
        inputs = runpy.run_path(str(repo / "scripts/kagiroi_self_host_kernel_inputs.py"))
        publish = runpy.run_path(str(repo / "xtask/support/self_host/s3_macro.py"))
        project = inputs["KernelProject"].__new__(inputs["KernelProject"])
        digest = lambda data: hashlib.sha256(data).digest()
        with tempfile.TemporaryDirectory() as directory, contextlib.chdir(directory):
            root = Path(directory).resolve()
            support = root / inputs["SUPPORT"]
            support.mkdir(parents=True)
            driver = support / "s1b_guest.py"
            driver.write_bytes(b"first compiler configuration")
            (root / project.lock).write_bytes(b"fixed lock")
            key = publish["profile_digest"](digest(driver.read_bytes()), digest(b"fixed lock")).hex()
            name = "libserde_derive-0000000000001111.so"
            slot = Path("dist/compat", "self-host-s3-macros-" + key, name)
            slot.mkdir(parents=True)
            module = slot / "module.so"
            module.write_bytes(b"x" * 64)
            record = slot / "evidence.json"
            evidence = dict(filename=name, package="serde_derive@1.0.228", bytes=64,
                            sha256=digest(module.read_bytes()).hex(), lock_sha256=digest(b"fixed lock").hex(),
                            profile_sha256=key)
            record.write_text(json.dumps(evidence))
            with patch.dict(project.macro_seed.__globals__, ROOT=root):
                self.assertEqual(project.macro_seed(), [(module, record)])
                record.write_text(json.dumps({**evidence, "profile_sha256": "0" * 64}))
                with self.assertRaisesRegex(ValueError, "invalid guest macro evidence"):
                    project.macro_seed()
                record.write_text(json.dumps(evidence))
                driver.write_bytes(b"new compiler configuration")
                self.assertEqual(project.macro_seed(), [])
                driver.write_bytes(b"first compiler configuration")
                (root / project.lock).write_bytes(b"new lock")
                self.assertEqual(project.macro_seed(), [])
                self.assertTrue(module.is_file())

    def test_fresh_only_diagnostic_requires_a_predeclared_digest_and_exact_locked_source(self):
        repo = Path(__file__).resolve().parents[2]
        support = repo / "xtask/support/self_host"
        macro = runpy.run_path(str(support / "s3_macro.py"))
        pin = json.loads((support / "s3_codegen_macro.json").read_bytes())
        digest = lambda file: hashlib.sha256(file.read_bytes()).digest()
        driver, lock = digest(support / "s1b_guest.py"), digest(support / "s3.Cargo.lock")
        check = macro["fresh_pin"]
        self.assertEqual(check(pin, driver, lock), pin)
        for invalid in [None, {}, {**pin, "extra":1}, {**pin, "sha256":"0"*64},
                        {**pin, "filename":"../" + pin["filename"]}, {**pin, "bytes": True},
                        {**pin, "package":"other"}]:
            with self.assertRaises(ValueError):
                check(invalid, driver, lock)
        for a,b in [(bytes(32),lock),(driver,bytes(32))]:
            with self.assertRaises(ValueError):
                check(pin,a,b)
        tools = SimpleNamespace(SEED="", RUSTC="/bin/rustc", HOST_SYSROOT="", digest=digest)
        build = DRIVER["Build"](tools)
        with tempfile.TemporaryDirectory() as tmp, patch.dict(build.codegen_macro_digest.__globals__, TARGET=Path(tmp).resolve()):
            data = bytes(range(256))
            fresh = Path(tmp).resolve()/"dev-fast/deps"/pin["filename"]
            fresh.parent.mkdir(parents=True)
            fresh.write_bytes(data)
            fixture = {**pin, "sha256":digest(fresh).hex(), "bytes":len(data)}
            target = dict(kind=["proc-macro"], crate_types=["proc-macro"], name="serde_derive",
                          src_path="/opt/kagiroi/s3-vendor/serde_derive-1.0.228/src/lib.rs")
            event = dict(reason="compiler-artifact", target=target, fresh=False, filenames=[str(fresh)],
                         package_id="registry+https://github.com/rust-lang/crates.io-index#serde_derive@1.0.228")
            verify = build.codegen_macro_digest
            with self.assertRaisesRegex(ValueError, "missing fresh"):
                verify([event])
            build.fresh_codegen_macro = check(pin,driver,lock)
            with self.assertRaises(ValueError):
                verify([event])
            build.fresh_codegen_macro = check(fixture,driver,lock)
            self.assertEqual(verify([event]),fixture["sha256"])
            for events in [[], [event,event], [{**event,"fresh":True}],
                           [{**event,"target":{**target,"src_path":"/tmp/lib.rs"}}],
                           [{**event,"target":{**target,"kind":["lib"]}}],
                           [{**event,"filenames":[str(fresh),"extra"]}]]:
                with self.assertRaises(ValueError):
                    verify(events)
            build.declared_codegen_macro=fixture
            with self.assertRaisesRegex(ValueError,"ambiguous"):
                verify([event])
            build.declared_codegen_macro=None
            fresh.write_bytes(data[::-1])
            with self.assertRaisesRegex(ValueError,"differs"):
                verify([event])
            alternate = fresh.with_suffix(".other")
            fresh.rename(alternate)
            alternate.write_bytes(data)
            fresh.symlink_to(alternate)
            with self.assertRaisesRegex(ValueError,"invalid fresh"):
                verify([event])
