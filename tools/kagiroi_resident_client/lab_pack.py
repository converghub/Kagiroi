"""Prepare the offline lab payload on a trusted host with local data only.

The checkout, Python and Homebrew LLVM/lld are trusted, not pack.json or the
files in a candidate pack. Both conversions are pinned by content. The guest
ELF must match a fresh local build and is never run here. After validating a
pack, compare the returned digests with the staged copies before use.
"""
import hashlib
import json
from pathlib import Path
import stat
import subprocess
import tempfile

from lab_codec import Codec
import lab_weights as weights

PART_BYTES = 8 << 20
MODELS = {
    "smol": {
        "repo": "HuggingFaceTB/SmolLM2-135M-Instruct",
        "revision": "12fd25f77366fa6b3b4b768ec3050bf629380bac",
        "inputs": {
            "model.safetensors": (269060552, "5af571cbf074e6d21a03528d2330792e532ca608f24ac70a143f6b369968ab8c"),
            "config.json": (861, "8eb740e8bbe4cff95ea7b4588d17a2432deb16e8075bc5828ff7ba9be94d982a"),
            "tokenizer.json": (2104556, "9ca9acddb6525a194ec8ac7a87f24fbba7232a9a15ffa1af0c1224fcd888e47c"),
            "tokenizer_config.json": (3764, "4ec77d44f62efeb38d7e044a1db318f6a939438425312dfa333b8382dbad98df"),
        },
        "bpe": (921574, "b76bf887ac956be76099ac8483318d04f32a6ad18ff648d6ce3f376da7f65e08"),
        "q8": (143287568, "5a0fc8e3eca34a891be1022c87ab997abbe8d2533d5f54ad9afc169a49190582"),
    },
    "qwen": {
        "repo": "Qwen/Qwen2.5-Coder-0.5B-Instruct",
        "revision": "ea3f2471cf1b1f0db85067f1ef93848e38e88c25",
        "inputs": {
            "model.safetensors": (988097824, "f9523886352217ded3aeeef552b381af79d568c6d49a4b9e423288cea56b0a44"),
            "config.json": (659, "b1e58593cd31852f7da5c2fc31ddf6135b9c066c0fd9177a4bbe95717083adff"),
            "tokenizer.json": (7031645, "c0382117ea329cdf097041132f6d735924b697924d6f6fc3945713e96ce87539"),
            "tokenizer_config.json": (7305, "959e7f1d9a1b7641a6d6ce05ca97b75c7894fcb66cbe5a040406458fb1128ee4"),
        },
        "bpe": (2795624, "6478a3a974cb1bc10e9bd1c574f575bcb77995a9ae013903e62d0fd080a92900"),
        "q8": (525382160, "dbd5bdfc59b90b98f10e75351b499d5c29f9f90ee76a91591b6bffe94064ee12"),
    },
}


def _build():
    source = Path(__file__).resolve().with_name("lab_infer.c")
    with tempfile.TemporaryDirectory() as folder:
        commands = [
            ["/opt/homebrew/opt/llvm/bin/clang", "--no-default-config",
             "--target=aarch64-linux-gnu", "-std=c11", "-O3", "-march=armv8.2-a+dotprod",
             "-ffp-contract=off", "-fno-math-errno", "-Wall", "-Wextra", "-Werror",
             "-ffreestanding", "-fno-builtin", "-fno-stack-protector", "-ffixed-x18",
             "-c", str(source), "-o", "lab.o"],
            ["/opt/homebrew/bin/ld.lld", "-m", "aarch64elf", "-e", "_start",
             "-z", "max-page-size=4096", "-static", "lab.o", "-o", "lab-infer"],
        ]
        for cmd in commands:
            subprocess.run(cmd, cwd=folder, env={"PATH": "/usr/bin:/bin", "TMPDIR": folder},
                           stdin=subprocess.DEVNULL, check=True, timeout=60)
        return (Path(folder) / "lab-infer").read_bytes()


def _directory(folder, names=None):
    if not stat.S_ISDIR(folder.lstat().st_mode):
        raise ValueError("expected an unlinked directory: " + folder.name)
    if names is not None and {p.name for p in folder.iterdir()} != names:
        raise ValueError("unexpected pack inventory: " + folder.name)


def _check(path, size, expected=None, total=None):
    st = path.lstat()
    if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size != size:
        raise ValueError("wrong file type, link count or size: " + path.name)
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
            if total is not None:
                total.update(block)
    if expected is not None and digest.hexdigest() != expected:
        raise ValueError("unexpected contents: " + path.name)
    return {"bytes": size, "sha256": digest.hexdigest()}


def _inventory(root, program):
    files = {"lab-infer": _check(root / "lab-infer", len(program), hashlib.sha256(program).hexdigest())}
    if not (root / "lab-infer").stat().st_mode & stat.S_IXUSR:
        raise ValueError("guest decoder must be executable")
    for name, model in MODELS.items():
        bpe = name + ".bpe"
        files[bpe] = _check(root / bpe, *model["bpe"])
        size, expected = model["q8"]
        parts = [f"{offset // PART_BYTES:04}" for offset in range(0, size, PART_BYTES)]
        _directory(root / name, set(parts))
        total = hashlib.sha256()
        for i, part in enumerate(parts):
            rel = name + "/" + part
            files[rel] = _check(root / rel, min(PART_BYTES, size - i * PART_BYTES), total=total)
        if total.hexdigest() != expected:
            raise ValueError("unexpected Q8 weights: " + name)
    return files


def _manifest(files):
    value = dict(schema="kagiroi.guest_lab.pack.v1", models=MODELS, bits=8,
                 part_bytes=PART_BYTES, files=files)
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def validate(output):
    """Return the entire allowlist, including the canonical manifest. No NumPy needed."""
    root = Path(output)
    _directory(root, {"lab-infer", "pack.json", *MODELS, *(name + ".bpe" for name in MODELS)})
    files = _inventory(root, _build())
    data = _manifest(files)
    files["pack.json"] = _check(root / "pack.json", len(data), hashlib.sha256(data).hexdigest())
    return {name: info["sha256"] for name, info in files.items()}


def prepare(smol_dir, qwen_dir, output):
    """Write only to a fresh private directory. Its final file is the manifest."""
    root = Path(output)
    root.mkdir(mode=0o700)
    for name, source in (("smol", Path(smol_dir)), ("qwen", Path(qwen_dir))):
        _directory(source)
        for filename, signature in MODELS[name]["inputs"].items():
            _check(source / filename, *signature)
        config = json.loads((source / "config.json").read_bytes(), object_pairs_hook=weights.unique)
        kind = weights.identify(config)
        with (source / "model.safetensors").open("rb") as f:
            parts = weights.layout(f, kind)
            weights.split(weights.encode(f, kind, parts, 8), root / name, PART_BYTES)
        Codec.prepare(source / "tokenizer.json", root / (name + ".bpe"))
    program = _build()
    with (root / "lab-infer").open("xb") as f:
        f.write(program)
    (root / "lab-infer").chmod(0o700)
    files = _inventory(root, program)
    with (root / "pack.json").open("xb") as f:
        f.write(_manifest(files))
