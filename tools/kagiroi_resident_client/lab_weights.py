"""Convert a local SmolLM2-135M or Qwen2.5-0.5B BF16 checkpoint for lab_infer.c.

Run on the host with NumPy. Input is data only, with no downloaded Python code.
The new directory contains sequential, bounded fragments of one little-endian stream.
Its header selects a fixed dense model and bit width. Every matrix is row-major,
grouped by 64 input channels, with a separate float scale per group. Norm weights
and projection biases are float32. Both supported architectures tie the embedding
and output matrices and use non-interleaved rotary coordinates.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import struct

CONTEXT = 1024
MAGIC = b"KGLABQ1\0"
# model_type, hidden, intermediate, layer count, Q heads, KV heads, vocab, theta, epsilon, EOS
SHAPES = {
    1: ("llama", 576, 1536, 30, 9, 3, 49152, 100000, 1e-5, 2),
    2: ("qwen2", 896, 4864, 24, 14, 2, 151936, 1000000, 1e-6, 151645),
}


def unique(items):
    data = dict(items)
    if len(data) != len(items):
        raise ValueError("duplicate key")
    return data


def identify(config):
    for n, shape in SHAPES.items():
        if all(config.get(key) == value for key, value in zip(
                ("model_type", "hidden_size", "intermediate_size", "num_hidden_layers",
                 "num_attention_heads", "num_key_value_heads", "vocab_size", "rope_theta",
                 "rms_norm_eps", "eos_token_id"), shape)):
            if (config.get("tie_word_embeddings") is True and config.get("hidden_act") == "silu"
                    and config.get("head_dim", 64) == 64 and not config.get("rope_scaling")
                    and not config.get("rope_interleaved") and not config.get("use_sliding_window")
                    and config.get("max_position_embeddings", 0) >= CONTEXT):
                return n
    raise ValueError("unsupported model")


def tensors(kind):
    _, d, ff, layers, _, heads, vocab, *_ = SHAPES[kind]
    yield "model.embed_tokens.weight", (vocab, d)
    for i in range(layers):
        p = f"model.layers.{i}."
        yield p + "input_layernorm.weight", (d,)
        for key, rows in (("q", d), ("k", heads * 64), ("v", heads * 64), ("o", d)):
            yield p + f"self_attn.{key}_proj.weight", (rows, d)
            if kind == 2 and key != "o":
                yield p + f"self_attn.{key}_proj.bias", (rows,)
        yield p + "post_attention_layernorm.weight", (d,)
        for key in ("gate", "up", "down"):
            yield p + f"mlp.{key}_proj.weight", (d, ff) if key == "down" else (ff, d)
    yield "model.norm.weight", (d,)


def layout(stream, kind):
    n, = struct.unpack("<Q", stream.read(8))
    if not 1 <= n <= 1 << 20:
        raise ValueError("invalid tensor index size")
    table = json.loads(stream.read(n), object_pairs_hook=unique)
    table.pop("__metadata__", None)
    result = []
    for key, shape in tensors(kind):
        item = table.pop(key)
        start, end = item["data_offsets"]
        if (type(start) is not int or type(end) is not int or item["dtype"] != "BF16"
                or item["shape"] != list(shape) or end - start != math.prod(shape) * 2):
            raise ValueError("wrong tensor layout for " + key)
        result.append((n + 8 + start, n + 8 + end, shape))
    cursor = n + 8
    for start, end, _ in sorted(result):
        if cursor != start:
            raise ValueError("overlap or gap")
        cursor = end
    if table or stream.seek(0, 2) != cursor:
        raise ValueError("unexpected tensor data")
    return result


def encode(stream, kind, parts, bits):
    import numpy as np

    yield struct.pack("<8sII", MAGIC, kind, bits)
    theta = SHAPES[kind][7]
    angle = np.arange(CONTEXT)[:, None] * (theta ** (-np.arange(32) / 32.0))
    yield np.stack((np.cos(angle), np.sin(angle)), axis=1).astype("<f4").tobytes()
    for start, end, shape in parts:
        # Avoid expanding a large vocabulary table into a second full model.
        scales = []
        stream.seek(start)
        for off in range(start, end, 1 << 22):
            raw = stream.read(min(end - off, 1 << 22))
            if len(raw) != min(end - off, 1 << 22):
                raise ValueError("short tensor")
            x = (np.frombuffer(raw, dtype="<u2").astype("<u4") << 16).view("<f4")
            if not np.isfinite(x).all():
                raise ValueError("non-finite coefficient")
            if len(shape) == 1:
                yield x.tobytes()
                continue
            groups = x.reshape(-1, 64)
            scale = np.max(np.abs(groups), axis=1) / ((1 << (bits - 1)) - 1)
            scale[scale == 0] = 1
            scales.append(scale.astype("<f4").tobytes())
            q = np.rint(groups / scale[:, None]).astype(np.int8)
            if bits == 4:
                q = (q[:, :32] & 15) | (q[:, 32:] << 4)
            yield q.tobytes()
        yield from scales


def split(blocks, directory, size):
    if not (1 << 16) <= size <= (64 << 20):
        raise ValueError("unsupported part size")
    digest = hashlib.sha256()
    directory.mkdir(mode=0o700)
    written = 0
    output = None
    try:
        for block in blocks:
            digest.update(block)
            view = memoryview(block)
            while view:
                if written % size == 0:
                    if output:
                        output.close()
                    output = (directory / f"{written // size:04}").open("xb")
                count = min(len(view), size - written % size)
                if output.write(view[:count]) != count:
                    raise OSError("short output")
                view = view[count:]
                written += count
    finally:
        if output:
            output.close()
    return dict(bytes=written, sha256=digest.hexdigest(), parts=(written + size - 1) // size)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--bits", type=int, default=8, choices=[4, 8])
    parser.add_argument("--part-bytes", type=int, default=8 << 20)
    args = parser.parse_args()
    kind = identify(json.loads((args.source / "config.json").read_bytes(), object_pairs_hook=unique))
    with (args.source / "model.safetensors").open("rb") as f:
        parts = layout(f, kind)
        result = split(encode(f, kind, parts, args.bits), args.output, args.part_bytes)
    print(json.dumps(dict(kind=kind, bits=args.bits, **result)))


if __name__ == "__main__":
    main()
