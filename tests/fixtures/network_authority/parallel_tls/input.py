"""Package the fixed Python source and produce a standard Dawn path launch."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import zlib

HERE = Path(__file__).resolve().parent
# A single shell token with no quotes or spaces. Other arguments are inert
# base64 slices and the diagnostic admission compares every slice exactly.
STUB = (HERE / "python-command.txt").read_text().strip()
WIDTH = 200


def source():
    return ("CA_PEM=" + repr((HERE / "test-ca.pem").read_text()) + "\n").encode() + (
        HERE / "guest.py"
    ).read_bytes()


def command():
    packed = (HERE / "client.b64").read_text().strip()
    if zlib.decompress(base64.b64decode(packed, validate=True)) != source():
        raise ValueError("packaged source differs from the public CA or guest.py")
    pieces = [packed[i:i + WIDTH] for i in range(0, len(packed), WIDTH)]
    tokens = ["spawn-elf-path", "/usr/bin/python3.11", "-I", "-S", "-B", "-c", STUB, *pieces]
    if len(tokens) > 32 or max(map(len, tokens)) > 256:
        raise ValueError("fixed probe exceeds Dawn's per-argument or token limit")
    return " ".join(tokens)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pack", action="store_true")
    parser.add_argument("--command", action="store_true")
    parser.add_argument("--python-elf", type=Path, help="Verify the interpreter from the fixed guest rootfs, or regenerate its digest with --pack")
    args = parser.parse_args()
    if args.python_elf:
        image = args.python_elf.read_bytes()
        if image[:6] != b"\x7fELF\x02\x01" or image[18:20] != b"\xb7\x00":
            parser.error("expected the fixed AArch64 little-endian ELF64 interpreter")
        digest = hashlib.sha256(image).digest()
        pin = HERE / "python3.11.digest"
        if args.pack:
            pin.write_bytes(digest)
        elif pin.read_bytes() != digest:
            parser.error("guest interpreter digest differs from the admission pin")
    if args.pack:
        (HERE / "client.b64").write_text(base64.b64encode(zlib.compress(source(), 9)).decode()+"\n")
    line = command()
    if args.command:
        print(line)
    elif not args.pack:
        steps = [{"op": "text", "text": line[i:i+500]} for i in range(0, len(line), 500)]
        steps.extend([{"op": "key", "chord": ["ret"]}, {"op": "wait", "ms": 500}])
        print(json.dumps({"version": 1, "steps": steps}))
