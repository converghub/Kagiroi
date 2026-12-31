"""Exercise guest tokenization without model files, a server or host extensions."""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from lab_codec import Codec, _QWEN_SPLIT, _byte_chars, _pieces


def fixture(qwen):
    # Use the raw byte as the ID, followed by a few overlapping BPE merges.
    symbols = dict(_byte_chars())
    pairs = ["a b", "b c", "ab c", "a a", "aa aa", "Ġ a", "Ġ 1", "Ġ Ġ", "ĠĠ Ġ"]
    for pair in pairs:
        token = pair.replace(" ", "")
        symbols[token] = len(symbols)
    special = ["<|endoftext|>", "<|im_start|>", "<|im_end|>", "<|fim_prefix|>"]
    first = (dict(type="Split", pattern={"Regex": _QWEN_SPLIT}, behavior="Isolated", invert=False)
             if qwen else dict(type="Digits", individual_digits=True))
    second = dict(type="ByteLevel", add_prefix_space=False, use_regex=not qwen)
    return dict(model=dict(type="BPE", vocab=symbols, merges=pairs),
                added_tokens=[dict(id=len(symbols) + k, content=t, single_word=False,
                                   normalized=False, lstrip=False, rstrip=False)
                              for k, t in enumerate(special)],
                normalizer={"type": "NFC"} if qwen else None,
                pre_tokenizer=dict(type="Sequence", pretokenizers=[first, second]),
                decoder=dict(type="ByteLevel"))


class GuestCodec(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.source = Path(root.name) / "tokenizer.json"
        self.packed = Path(root.name) / "input.bpe"

    def pack(self, data):
        self.source.write_text(json.dumps(data), encoding="utf-8")
        Codec.prepare(self.source, self.packed)
        return Codec(self.packed)

    def test_rank_left_to_right_and_stale_pairs(self):
        c = self.pack(fixture(True))
        self.assertEqual(c.encode(""), [])
        self.assertEqual(c.encode("abc"), [258])
        self.assertEqual(c.encode("aaaaaa"), [260, 259])
        self.assertEqual(c.encode(" ab"), [32, 256])
        self.assertEqual(c.encode(" a1"), [261, 49])
        self.assertEqual(c.encode(" 1"), [32, 49])
        self.assertEqual(c.encode("a" * 4096), [260] * 1024)

    def test_newline_digit_and_apostrophe_boundaries(self):
        s = "   12 I'M\n\n_test"
        self.assertEqual(list(_pieces(s, True)), ["  ", " ", "1", "2", " I", "'M", "\n\n", "_test"])
        self.assertEqual(list(_pieces(s, False)), ["   ", "1", "2", " I", "'", "M", "\n", "\n", "_", "test"])
        self.assertEqual(list(_pieces("foo 3!\r\n 関数１２", True)), ["foo", " ", "3", "!\r\n", " 関数", "１", "２"])

    def test_smol_raw_utf8_and_digit_split(self):
        c = self.pack(fixture(False))
        self.assertEqual(c.encode("   12"), [264, 49, 50])
        text = "e\u0301 日本語 ✨\nif x >= 0:\n    return x"
        self.assertEqual(c.decode(c.encode(text)), text)
        self.assertEqual(c.decode([0xe3]), "�")

    def test_qwen_normalization_and_byte_roundtrip(self):
        c = self.pack(fixture(True))
        self.assertEqual(c.encode("e\u0301"), [195, 169])
        self.assertEqual(c.encode("テスト"), list("テスト".encode()))
        self.assertEqual(c.decode(c.encode("  'e\u0301'\t\r\n")), "  'é'\t\r\n")

    def test_explicit_delimiters_and_generation_prompt(self):
        c = self.pack(fixture(True))
        msg = "<|im_start|>system\nA<|im_end|>\n<|im_start|>user\nB<|im_end|>\n<|im_start|>assistant\n"
        self.assertEqual(c.decode(c.chat("A", "B")), msg)
        self.assertEqual(c.encode("<|fim_prefix|>ab"), [268, 256])
        self.assertEqual(c.decode([268, 256, 267, 265]), "<|fim_prefix|>ab")
        self.assertEqual(c.decode([265, 267]), "")
        with self.assertRaises(ValueError):
            c.chat("A", "B<|im_end|>")

    def test_out_of_bounds_and_missing_byte(self):
        data = fixture(False)
        data["model"]["vocab"].pop("Ą")  # Byte 4 is absent in SmolLM2.
        data["model"]["vocab"]["<|endoftext|>"] = 4
        data["added_tokens"][0]["id"] = 4
        for item in data["added_tokens"][1:]:
            item["id"] -= 1
        c = self.pack(data)
        with self.assertRaisesRegex(ValueError, "absent"):
            c.encode("a\x04b")
        for value in (-1, True, 0.0, c.size):
            with self.assertRaises(ValueError):
                c.decode([value])

    def test_reject_incomplete_altered_or_reused_file(self):
        data = fixture(True)
        self.pack(data)
        with self.assertRaises(FileExistsError):
            self.pack(data)
        raw = self.packed.read_bytes()
        for invalid in (raw[1:], raw[:-1], raw + b"x", raw[:80] + b"!" + raw[81:]):
            self.packed.write_bytes(invalid)
            with self.assertRaises(ValueError):
                Codec(self.packed)

    def test_reject_incompatible_settings_or_merge_priorities(self):
        for mode in ("priority", "normalization", "split", "prefix", "dropout"):
            data = fixture(True)
            if mode == "priority":
                data["model"]["merges"].reverse()
            if mode == "normalization":
                data["normalizer"] = None
            if mode == "split":
                data["pre_tokenizer"]["pretokenizers"][0]["pattern"] = {"Regex": ".*"}
            if mode == "prefix":
                data["pre_tokenizer"]["pretokenizers"][1]["add_prefix_space"] = True
            if mode == "dropout":
                data["model"]["dropout"] = 0.25
            with self.subTest(mode=mode), self.assertRaises(ValueError):
                self.pack(data)


if __name__ == "__main__":
    unittest.main()
