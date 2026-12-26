#!/usr/bin/python3.11
"""Run the just-built hello_world in the guest and compare its actual stdout."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

PROGRAM = Path("/tmp/dawn-hello-build/target/aarch64-unknown-none/debug/hello_world")


def sha256_stream(stream):
    digest = hashlib.sha256()
    for chunk in iter(lambda: stream.read(64 * 1024), b""):
        digest.update(chunk)
    return digest.hexdigest()


def image_digest(program):
    with program.open("rb") as source:
        header = source.read(64)
        if (len(header) != 64 or header[:7] != b"\x7fELF\x02\x01\x01"
                or int.from_bytes(header[18:20], "little") != 183):
            raise ValueError("expected an AArch64 ELF")
        source.seek(0)
        return sha256_stream(source)


def check(program, arguments, expected):
    digest = image_digest(program)
    with tempfile.TemporaryFile() as output:
        with subprocess.Popen([str(program), *arguments], stdout=output) as child:
            try:
                status = child.wait(timeout=20)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
        output.seek(0)
        actual = output.read(len(expected) + 1)
        output.seek(0)
        output_digest = sha256_stream(output)
    return {"app": "hello_world", "path": str(program), "elf_sha256": digest,
            "child_pid": child.pid, "exit": status, "stdout_sha256": output_digest,
            "passed": status == 0 and actual == expected and image_digest(program) == digest}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--expect", required=True, help="expected greeting, excluding its final newline")
    parser.add_argument("name", nargs="?")
    options = parser.parse_args()
    result = check(PROGRAM, [] if options.name is None else [options.name],
                   (options.expect + "\n").encode("utf-8"))
    print(json.dumps(result))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
