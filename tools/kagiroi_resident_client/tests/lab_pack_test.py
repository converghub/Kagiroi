"""The offline lab pack is verifiable without downloading or running any model."""
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import lab_pack as pack


def signature(data):
    return len(data), hashlib.sha256(data).hexdigest()


class Pack(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.base = Path(root.name)
        self.root = self.base / "fresh"
        self.sources = [self.base / name for name in ("smol", "qwen")]
        self.models = {}
        for path in self.sources:
            path.mkdir()
            data = path.name.encode()
            config = json.dumps({"kind": path.name}).encode()
            inputs = {"model.safetensors": data, "tokenizer.json": data, "config.json": config}
            for filename, content in inputs.items():
                (path / filename).write_bytes(content)
            (path / "not-a-model.py").write_bytes(b"raise SystemExit")
            self.models[path.name] = dict(inputs={k: signature(v) for k, v in inputs.items()},
                                          q8=signature(data + b"."), bpe=signature(data))
        self.change(pack, "MODELS", self.models)
        self.change(pack, "PART_BYTES", 4)
        self.change(pack, "_build", lambda: b"local")
        # Isolate pack policy from the separate tensor and BPE tests.
        self.change(pack.weights, "identify", lambda value: value["kind"])
        self.change(pack.weights, "layout", lambda stream, name: ())
        self.change(pack.weights, "encode", lambda stream, *args: stream.read() + b".")
        self.change(pack.weights, "split", self.split)
        self.change(pack.Codec, "prepare", lambda src, dst: dst.write_bytes(src.read_bytes()))

    def change(self, target, name, value):
        swap = patch.object(target, name, value)
        swap.start()
        self.addCleanup(swap.stop)

    @staticmethod
    def split(data, output, size):
        output.mkdir()
        for i in range(0, len(data), size):
            (output / f"{i // size:04}").write_bytes(data[i:i + size])

    def prepare(self):
        pack.prepare(*self.sources, self.root)

    def test_only_fixed_files_and_digests(self):
        self.prepare()
        names = {"pack.json", "lab-infer", "qwen.bpe", "smol.bpe",
                 "smol/0000", "smol/0001", "qwen/0000", "qwen/0001"}
        expected = {name: signature((self.root / name).read_bytes())[1] for name in names}
        self.assertEqual(pack.validate(self.root), expected)
        with self.assertRaises(FileExistsError):
            self.prepare()
        self.assertEqual(pack.validate(self.root), expected)

    def test_originals_are_pinned_before_conversion(self):
        (self.sources[0] / "model.safetensors").write_bytes(b"oops")
        with self.assertRaisesRegex(ValueError, "unexpected contents"):
            self.prepare()
        self.assertFalse((self.root / "pack.json").exists())

    def test_manifest_cannot_authorize_a_changed_decoder_tokenizer_or_part(self):
        self.prepare()
        manifest = self.root / "pack.json"
        original = manifest.read_bytes()
        for name in ("lab-infer", "smol.bpe", "qwen/0000"):
            path = self.root / name
            old = path.read_bytes()
            new = old[::-1]
            path.write_bytes(new)
            info = json.loads(manifest.read_bytes())["files"]
            info[name]["sha256"] = signature(new)[1]
            manifest.write_bytes(pack._manifest(info))
            with self.subTest(name=name), self.assertRaises(ValueError):
                pack.validate(self.root)
            path.write_bytes(old)
            manifest.write_bytes(original)

    def test_noncanonical_manifest_and_changed_executable_mode(self):
        self.prepare()
        path = self.root / "pack.json"
        original = path.read_bytes()
        path.write_bytes(original[:-1] + b" ")
        with self.assertRaisesRegex(ValueError, "unexpected contents"):
            pack.validate(self.root)
        path.write_bytes(original)
        (self.root / "lab-infer").chmod(0o600)
        with self.assertRaisesRegex(ValueError, "executable"):
            pack.validate(self.root)

    def test_reject_links_even_when_the_bytes_match(self):
        self.prepare()
        for name in ("smol", "qwen.bpe", "smol/0001", "pack.json", "lab-infer"):
            path = self.root / name
            dest = self.base / ("external-" + path.name)
            path.rename(dest)
            path.symlink_to(dest)
            with self.subTest(name=name), self.assertRaises(ValueError):
                pack.validate(self.root)
            path.unlink()
            dest.rename(path)
        os.link(self.root / "smol/0001", self.base / "hardlink")
        with self.assertRaisesRegex(ValueError, "link count"):
            pack.validate(self.root)

    def test_extra_missing_and_repartitioned_chunks(self):
        self.prepare()
        for name in ("extra", "qwen/0002"):
            path = self.root / name
            path.write_bytes(b"")
            with self.assertRaises(ValueError):
                pack.validate(self.root)
            path.unlink()
        path = self.root / "smol/0001"
        path.unlink()
        with self.assertRaises(ValueError):
            pack.validate(self.root)
        path.write_bytes(b"l.")
        (self.root / "smol/0000").write_bytes(b"smo")
        with self.assertRaisesRegex(ValueError, "size"):
            pack.validate(self.root)


class Build(unittest.TestCase):
    def test_compiler_is_fixed_and_does_not_inherit_user_flags(self):
        calls = []

        def run(cmd, *, env, cwd, stdin, check, timeout):
            self.assertTrue(check)
            self.assertGreater(timeout, 0)
            self.assertEqual(set(env), {"PATH", "TMPDIR"})
            self.assertTrue(Path(cmd[0]).is_absolute())
            calls.append(cmd)
            if cmd[-1] == "lab-infer":
                (Path(cwd) / cmd[-1]).write_bytes(b"built")

        with patch.dict(os.environ, {"CC": "foreign", "C_INCLUDE_PATH": "other"}), \
                patch.object(pack.subprocess, "run", run):
            self.assertEqual(pack._build(), b"built")
        self.assertEqual([Path(cmd[0]).name for cmd in calls], ["clang", "ld.lld"])
        self.assertIn("--target=aarch64-linux-gnu", calls[0])
        self.assertIn("-static", calls[1])


if __name__ == "__main__":
    unittest.main()
