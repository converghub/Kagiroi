"""Lab inference protocol and tensor format, independent of downloaded models."""
import hashlib
import io
import json
import math
import platform
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

CLIENT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(CLIENT))
import lab_weights as weights


class Layout(unittest.TestCase):
    def test_shape_is_bound_to_model(self):
        config = dict(model_type="llama", hidden_size=576, intermediate_size=1536,
                      num_hidden_layers=30, num_attention_heads=9, num_key_value_heads=3,
                      vocab_size=49152, rope_theta=100000, rms_norm_eps=1e-5, eos_token_id=2,
                      tie_word_embeddings=True, hidden_act="silu", max_position_embeddings=8192)
        self.assertEqual(weights.identify(config), 1)
        for key, value in [("vocab_size", 1234), ("num_key_value_heads", 1),
                           ("rope_interleaved", True), ("tie_word_embeddings", False),
                           ("rope_scaling", {"factor": 2}), ("head_dim", 32)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                weights.identify({**config, key: value})

    def test_checkpoint_layouts(self):
        # Sparse files let us check all offsets and counts without model data.
        for kind, expected, tensors in [(1, 134515008, 272), (2, 494032768, 290)]:
            table, size = {}, 0
            for name, shape in weights.tensors(kind):
                end = size + math.prod(shape) * 2
                table[name] = dict(dtype="BF16", shape=shape, data_offsets=[size, end])
                size = end
            self.assertEqual((len(table), size), (tensors, expected * 2))
            with tempfile.TemporaryFile() as f:
                header = json.dumps(table).encode()
                f.write(struct.pack("<Q", len(header)) + header)
                f.truncate(f.tell() + size)
                f.seek(0)
                self.assertEqual(len(weights.layout(f, kind)), tensors)
                f.seek(-1, 2)
                f.truncate()
                f.seek(0)
                with self.assertRaisesRegex(ValueError, "unexpected tensor data"):
                    weights.layout(f, kind)
            table["model.norm.weight"]["data_offsets"][0] -= 2
            table["model.norm.weight"]["data_offsets"][1] -= 2
            header = json.dumps(table).encode()
            with self.assertRaisesRegex(ValueError, "overlap"):
                weights.layout(io.BytesIO(struct.pack("<Q", len(header)) + header), kind)

    def test_reject_duplicate_metadata(self):
        with self.assertRaises(ValueError):
            weights.unique([("name", 1), ("name", 1)])

    def test_parts_do_not_depend_on_input_blocks(self):
        data = bytes(range(256)) * 601
        with tempfile.TemporaryDirectory() as root:
            p = Path(root) / "model"
            blocks = [data[:810], data[810:150000], data[150000:]]
            report = weights.split(blocks, p, 65536)
            self.assertEqual(report, dict(bytes=len(data), parts=3,
                                          sha256=hashlib.sha256(data).hexdigest()))
            names = sorted(p.iterdir())
            self.assertEqual([s.name for s in names], ["0000", "0001", "0002"])
            self.assertEqual(b"".join(s.read_bytes() for s in names), data)
            with self.assertRaises(FileExistsError):
                weights.split(blocks, p, 65536)


@unittest.skipUnless(sys.platform == "darwin" and platform.machine() == "arm64",
                     "the host build uses Apple Silicon ARM dot-product instructions")
class Native(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.root = Path(tmp.name)
        cls.exe = cls.root / "lab-infer"
        subprocess.run(["/usr/bin/clang", "-std=c11", "-O2", "-march=armv8.2-a+dotprod",
                        "-ffp-contract=off", "-fno-math-errno", "-Wall", "-Wextra", "-Werror",
                        str(CLIENT / "lab_infer.c"), "-o", str(cls.exe)], check=True, timeout=60)

    def model(self, bits):
        # The residual path preserves the supplied embedding. Token 3 reads
        # channel 0 and prefers token 4. Token 5 reads channel 32 and prefers
        # EOS (2). This also exercises the high signed nibble in Q4 mode.
        p = self.root / str(bits)
        p.mkdir(exist_ok=True)
        start = 16 + 1024 * 64 * 4
        row = 576 * bits // 8
        size = start
        for _, shape in weights.tensors(1):
            count = math.prod(shape)
            size += count * 4 if len(shape) == 1 else count * bits // 8 + count // 64 * 4
        with (p / "0000").open("wb") as f:
            f.write(struct.pack("<8sII", b"KGLABQ1\0", 1, bits))
            for token, channel, val in [(3, 0, 1), (4, 0, 3), (5, 32, -1), (2, 32, -3)]:
                f.seek(start + token * row + (channel if bits == 8 else 0))
                byte = val if bits == 8 or not channel else val << 4
                f.write(bytes([byte & 255]))
                f.seek(start + 49152 * row + token * 9 * 4)
                f.write(struct.pack("<f", 1))
            f.seek(size - 576 * 4)
            f.write(struct.pack("<f", 1) * 576)
        return p

    def invoke(self, p, rows):
        return subprocess.run([str(self.exe), str(p)], input=rows, capture_output=True, timeout=15)

    def test_multiple_requests_use_fresh_context_and_omit_eos(self):
        for bits in (4, 8):
            result = self.invoke(self.model(bits), b"2 3\n2 5\n1 5 3\n")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, b"READY\n4 4\n\n4\n")

    def test_invalid_protocol_stops(self):
        p = self.model(4)
        for bad in (b"1024 3\n", b"1 49152\n", b"1\n", b"2 -1\n", b"1 3"):
            with self.subTest(request=bad):
                r = self.invoke(p, bad)
                self.assertNotEqual(r.returncode, 0)
                self.assertEqual(r.stdout, b"READY\n")

    def test_reject_partial_and_excess_input_before_ready(self):
        p = self.model(4)
        with (p / "0000").open("ab") as f:
            f.write(b"x")
        for excess in (True, False):
            if not excess:
                (p / "0000").write_bytes(struct.pack("<8sII", b"KGLABQ1\0", 1, 4))
            r = self.invoke(p, b"1 3\n")
            self.assertNotEqual(r.returncode, 0)
            self.assertEqual(r.stdout, b"")


if __name__ == "__main__":
    unittest.main()
