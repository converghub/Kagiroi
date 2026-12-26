#!/usr/bin/python3.11
"""kcpp: build one C++20 program in a fresh guest job.

run kcpp --example             Compile and run the Memo example.
run kcpp --text 'int main(){}' Compile a short program from the command line.
run kcpp --stdin               Type or paste C++ and end the source with Ctrl+D.
run kcpp --summary             Compile Memo's counter and pass it standard input.
"""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile

SPOOL = "/tmp"
EXAMPLE = Path("/usr/share/kagiroi/summary.cpp")
COMPILER = "/usr/bin/aarch64-linux-gnu-g++-12"
LIMIT = 65536
ENV = {"PATH": "/usr/bin:/bin", "LC_ALL": "C"}
SAMPLE = "出張の準備\n- [ ] 乗車券\n- [x] 手帳\n\t- [X] 🍊\n".encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def source(args):
    if args in (["--example"], ["--summary"]):
        return EXAMPLE.read_bytes()
    if len(args) == 2 and args[0] == "--text":
        return args[1].encode("utf-8")
    if len(args) == 2 and args[0] == "--memo":
        data = sys.stdin.buffer.read(LIMIT + 1)
        if digest(data) != args[1]:
            raise ValueError("incomplete Memo source")
        return data
    if args == ["--stdin"]:
        return sys.stdin.buffer.read(LIMIT + 1)
    raise ValueError(__doc__)


def memo_input(args):
    # Both streams share a single bounded terminal channel. Nothing from
    # either stream is part of the command, an option or a path.
    if len(args) != 4 or args[0] != "--memo" or not args[2].isascii() or not args[2].isdecimal():
        raise ValueError("invalid Memo input")
    split = int(args[2])
    if not 1 <= split <= LIMIT:
        raise ValueError("invalid Memo code size")
    stream = sys.stdin.buffer.read(2 * LIMIT + 1)
    code, text = stream[:split], stream[split:]
    if (not 1 <= len(text) <= LIMIT or b"\0" in stream or digest(code) != args[1]
            or digest(text) != args[3]):
        raise ValueError("incomplete Memo input")
    code.decode("utf-8")
    text.decode("utf-8")
    return code, text


def build(data, base, env):
    if not data or len(data) > LIMIT or b"\0" in data:
        raise ValueError("Expected 1 to 65536 bytes of UTF-8 C++.")
    data.decode("utf-8")
    with (base / "main.cpp").open("xb") as source_file:
        source_file.write(data)
    argv = [COMPILER, "-std=c++20", "-O2", "main.cpp", "-o", "main"]
    result = subprocess.call(argv, cwd=base, env=env)
    if result:
        raise ValueError(f"GCC exited with status {result}")
    path = base / "main"
    with path.open("rb") as image:
        header = image.read(20)
    if (header[:7] != b"\x7fELF\x02\x01\x01" or header[18:20] != b"\xb7\x00"
            or header[16:18] not in (b"\2\0", b"\3\0")):
        raise ValueError("GCC did not produce an AArch64 ELF")
    return path


def main(args):
    check = len(args) == 2 and args[0] == "--check"
    if check and (len(args[1]) != 12 or any(ch not in "0123456789abcdef" for ch in args[1])):
        raise ValueError("invalid trial name")
    stdin = None
    if args[:1] == ["--memo"] and len(args) > 2:
        data, stdin = memo_input(args)
    else:
        data = source(["--example"] if check else args)
    if not check:
        print("C++20   GCC 12   -O2", flush=True)
    with tempfile.TemporaryDirectory(dir=SPOOL, prefix="kcpp-") as work:
        env = dict(ENV, HOME=work, TMPDIR=work)
        if stdin is not None:
            base = Path(work)
            program = build(data, base, env)
            with (base / "input").open("xb") as writer:
                writer.write(stdin)
            with (base / "input").open("rb") as inp:
                return subprocess.call([str(program)], stdin=inp, cwd=base, env=env)
        return run(args, data, check, Path(work), env)


def run(args, data, check, base, env):
    program = build(data, base, env)
    if check or args == ["--example"]:
        (base / "input").write_bytes(SAMPLE)
        with (base / "input").open("rb") as inp, (base / "output").open("xb") as out:
            status = subprocess.call([str(program)], stdin=inp, stdout=out, cwd=base, env=env)
        result = (base / "output").read_bytes()
        expected = f"4 行  {len(SAMPLE.decode())} 文字\n未完了 1 件  完了 2 件\n".encode()
        if status != 0 or result != expected:
            raise ValueError(f"example differs: status={status}, size={len(result)}")
        if check:
            print(json.dumps(dict(schema="kagiroi.cpp.guest.v1", nonce=args[1], argv0=COMPILER,
                                  source=digest(data), size=program.stat().st_size,
                                  elf=digest(program.read_bytes()), machine="AArch64",
                                  stdin=digest(SAMPLE), stdout=result.decode(), exit=status),
                             ensure_ascii=False))
        else:
            sys.stdout.buffer.write(result)
        return 0
    # Keep the terminal's standard streams, including EOF after --stdin.
    return subprocess.call([str(program)], cwd=base, env=env)


if __name__ == "__main__":
    try:
        raise SystemExit(main(sys.argv[1:]))
    except (ValueError, OSError) as error:
        print("kcpp:", error, file=sys.stderr, flush=True)
        raise SystemExit(1)
