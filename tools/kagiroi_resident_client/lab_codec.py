"""Offline byte-level BPE for the guest lab's Qwen2.5 and SmolLM2 models.

Only prepare() materializes the JSON vocabulary and merge dictionary. On
little-endian ARM the decoder and merge lookup share one immutable buffer.
"""
from bisect import bisect_left
import hashlib
import heapq
import json
import re
import struct
import sys
import unicodedata

_MAGIC = b"KGRBPE1\n"
_MAX = 8 << 20
_MASK = (1 << 20) - 1

# Accept only the documented split rules, including how individual digits
# and newlines are treated. Never evaluate a regex from an input file.
_QWEN_SPLIT = (
    r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}|"
    r" ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+"
)

# Build a one-character-per-codepoint view for Python's regex engine, which
# lacks Unicode property classes. Keep ASCII for apostrophes and contractions.
_QWEN = re.compile(_QWEN_SPLIT.replace(r"\p{L}\p{N}", "a-zA-Z0-9")
                   .replace(r"\p{L}", "[a-zA-Z]").replace(r"\p{N}", "[0-9]"))
_SMOL = re.compile(
    r"'(?:s|t|re|ve|m|ll|d)| ?[a-zA-Z]+| ?[^\sa-zA-Z0-9]+|\s+(?!\S)|\s+"
)


def _kind(c):
    if c.isascii():
        return c if c not in "\x1c\x1d\x1e\x1f" else "."
    category = unicodedata.category(c)[0]
    if category == "L":
        return "x"
    if category == "N":
        return "0"
    return "\t" if c.isspace() else "."


def _pieces(text, qwen):
    if qwen:
        text = unicodedata.normalize("NFC", text)
    view = "".join(map(_kind, text))
    if qwen:
        for m in _QWEN.finditer(view):
            yield text[m.start():m.end()]
    else:
        # SmolLM2 separates digits *before* ByteLevel, so spaces immediately
        # before a digit are trailing spaces for the preceding regex pass.
        for span in re.finditer(r"[0-9]|[^0-9]+", view):
            if view[span.start()].isdigit():
                yield text[span.start()]
            else:
                for m in _SMOL.finditer(view, span.start(), span.end()):
                    yield text[m.start():m.end()]


def _check(ok):
    if not ok:
        raise ValueError("invalid or unsupported guest tokenizer")


def _byte_chars():
    visible = [*range(33, 127), *range(161, 173), *range(174, 256)]
    hidden = [i for i in range(256) if i not in visible]
    return {chr(i): i for i in visible} | {chr(256 + n): i for n, i in enumerate(hidden)}


class Codec:
    @staticmethod
    def prepare(tokenizer_json_path, output_file):
        """Pack a local tokenizer.json, rejecting incompatible merge order."""
        with open(tokenizer_json_path, "rb") as source:
            raw = source.read(2 * _MAX + 1)
        _check(len(raw) <= 2 * _MAX)
        data = json.loads(raw)
        model = data["model"]
        _check(model["type"] == "BPE" and not any(model.get(x) for x in (
            "dropout", "byte_fallback", "ignore_merges", "continuing_subword_prefix",
            "end_of_word_suffix", "unk_token")))
        _check(data["pre_tokenizer"]["type"] == "Sequence")
        pre, level = data["pre_tokenizer"]["pretokenizers"]
        qwen = pre["type"] == "Split"
        _check(data["decoder"]["type"] == level["type"] == "ByteLevel"
               and not level["add_prefix_space"] and level["use_regex"] is not qwen)
        if qwen:
            _check(data["normalizer"] == {"type": "NFC"} and pre["behavior"] == "Isolated"
                   and not pre["invert"] and pre["pattern"] == {"Regex": _QWEN_SPLIT})
        else:
            _check(data["normalizer"] is None and pre == {"type": "Digits", "individual_digits": True})
        special = {}
        vocab = model["vocab"]
        _check(3 <= len(data["added_tokens"]) <= 64)
        for item in data["added_tokens"]:
            text, token = item["content"], item["id"]
            _check(0 < len(text) <= 64 and text.isascii() and text not in special and not any(
                item[k] for k in ("single_word", "lstrip", "rstrip", "normalized")))
            _check(vocab.setdefault(text, token) == token)
            special[text] = token
        _check(0 < len(vocab) < _MASK and sorted(vocab.values()) == list(range(len(vocab))))
        _check({"<|im_start|>", "<|im_end|>", "<|endoftext|>"} <= special.keys())

        # One u64 per merge: left, right and result each fit into 20 bits.
        # Both vocabularies assign the result IDs in merge priority order.
        pairs = []
        previous = -1
        for pair in model["merges"]:
            a, b = pair.split(" ") if isinstance(pair, str) else pair
            new = vocab[a + b]
            _check(max(previous, vocab[a], vocab[b]) < new)
            pairs.append((vocab[a] << 40) | (vocab[b] << 20) | new)
            previous = new

        chars = _byte_chars()
        singles = [_MASK] * 256
        for c, b in chars.items():
            singles[b] = vocab.get(c, _MASK)
        values = bytearray()
        offsets = [0]
        for symbol in sorted(vocab, key=vocab.get):
            values.extend(chars[c] for c in symbol)
            offsets.append(len(values))
        meta = json.dumps([qwen, special, len(vocab), len(pairs)], separators=(",", ":")).encode()
        payload = (meta + b"\n" + struct.pack("<256I", *singles)
                   + struct.pack(f"<{len(pairs)}Q", *sorted(pairs))
                   + struct.pack(f"<{len(offsets)}I", *offsets) + values)
        _check(len(payload) <= _MAX and len(meta) < 4096)
        with open(output_file, "xb") as target:
            target.write(_MAGIC + hashlib.sha256(payload).digest())
            target.write(payload)

    def __init__(self, filename):
        with open(filename, "rb") as source:
            _check(sys.byteorder == "little" and source.read(len(_MAGIC)) == _MAGIC)
            checksum = source.read(32)
            payload = source.read(_MAX + 1)
        _check(len(payload) <= _MAX and hashlib.sha256(payload).digest() == checksum)
        n = payload.index(b"\n", 0, 4096)
        self.qwen, self.special, self.size, merges = json.loads(payload[:n])
        _check(0 < self.size < _MASK and 0 <= merges <= self.size)
        markers = sorted(self.special, key=len, reverse=True)
        self._split = re.compile("(" + "|".join(map(re.escape, markers)) + ")")
        self._stops = {self.special[s] for s in ("<|endoftext|>", "<|im_end|>")}
        buf = memoryview(payload)[n + 1:]
        end = 1024 + merges * 8
        limit = end + (self.size + 1) * 4
        _check(len(buf) >= limit)
        self._single = buf[:1024].cast("I")
        self._pairs = buf[1024:end].cast("Q")
        self._offsets = buf[end:limit].cast("I")
        self._values = buf[limit:]
        _check(self._offsets[0] == 0 and self._offsets[-1] == len(self._values))

    def _merge(self, piece):
        ids = [self._single[b] for b in piece.encode()]
        if _MASK in ids:
            raise ValueError("input byte absent from model vocabulary")
        if len(ids) < 2:
            return ids
        pending = []
        count = len(ids)
        before = list(range(-1, count - 1))
        after = list(range(1, count + 1))

        def offer(i):
            if i < 0 or after[i] == count:
                return
            key = (ids[i] << 40) | (ids[after[i]] << 20)
            pos = bisect_left(self._pairs, key)
            if pos < len(self._pairs) and self._pairs[pos] <= key + _MASK:
                heapq.heappush(pending, (self._pairs[pos] & _MASK, i, ids[i], ids[after[i]]))

        for i in range(count - 1):
            offer(i)
        while pending:
            new, i, left, right = heapq.heappop(pending)
            j = after[i]
            if ids[i] != left or j == count or ids[j] != right:
                continue
            ids[i], ids[j] = new, -1
            after[i] = after[j]
            if after[i] < count:
                before[after[i]] = i
            offer(before[i])
            offer(i)
        return [x for x in ids if x >= 0]

    def encode(self, text):
        result = []
        for part in self._split.split(text):
            if part in self.special:
                result.append(self.special[part])
            else:
                for piece in _pieces(part, self.qwen):
                    result.extend(self._merge(piece))
        return result

    def decode(self, ids):
        ids = list(ids)
        _check(all(type(x) is int and 0 <= x < self.size for x in ids))
        while ids and ids[-1] in self._stops:
            ids.pop()
        return b"".join(self._values[self._offsets[x]:self._offsets[x + 1]]
                        for x in ids).decode("utf-8", errors="replace")

    def chat(self, system, user):
        """Two explicit ChatML messages and the assistant generation prefix."""
        markers = ("<|im_start|>", "<|im_end|>", "<|endoftext|>")
        if any(tag in content for content in (system, user) for tag in markers):
            raise ValueError("unexpected ChatML delimiter in message")
        return self.encode(f"<|im_start|>system\n{system}<|im_end|>\n"
                           f"<|im_start|>user\n{user}<|im_end|>\n<|im_start|>assistant\n")
