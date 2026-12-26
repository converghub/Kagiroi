"""Build two console binaries from one C++ source plus Linux libc tests.

Inputs are embedded into the programs; use synthetic cases only. No app is
executed on the build host. A fresh output directory keeps old trials intact.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / "libraryOS/displayos/cpp/summary.cpp"
FIXTURE = ROOT / "tests/fixtures/dawn-cpp"
COLUMNS = ("lines", "characters", "todo", "done")


def counts(text):
    items = re.findall(r"^[ \t]*- \[([ xX])\]", text, re.MULTILINE)
    return (text.count("\n") + int(bool(text) and not text.endswith("\n")),
            len(text), items.count(" "), len(items) - items.count(" "))


def vectors(cases):
    if cases:
        if cases.stat().st_size > 2 ** 20:
            raise ValueError("cases exceed 1 MiB")
        rows = json.loads(cases.read_bytes())["cases"]
    else:
        rows = [{"text": s} for s in [
            "", "\n", "\n\n", "あ", "a\r\n次", " \t- [X] 🍊\n- [ ]", "- [x]\n",
            "\x00- [ ]", " - [x", "- [x]\t完了\n" * 256, "路地🍊\n" * 1000,
            "\t- [ ] 予定\n  - [x] 済\n" * 200,
        ]]
    if not isinstance(rows, list) or not 1 <= len(rows) <= 2048 // 44:
        raise ValueError("invalid number of records")
    data = bytearray()
    expected = []
    for i, row in enumerate(rows):
        text = row["text"]
        encoded = text.encode("utf-8")
        if len(encoded) > 65535 or len(data) + 2 + len(encoded) > 256 * 1024:
            raise ValueError("invalid length")
        values = counts(text)
        if cases and any(type(row[k]) is not int or row[k] != v
                         for k, v in zip(COLUMNS, values, strict=True)):
            raise ValueError(f"independent expectation differs at {i}")
        data.extend(struct.pack("<H", len(encoded)))
        data.extend(encoded)
        expected.append(" ".join(map(str, values)) + "\n")
    return data, "".join(expected)


def build(args):
    def run(*command):
        subprocess.run(command, check=True, stdin=subprocess.DEVNULL, timeout=300)

    data, expected = vectors(args.cases)
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    work, app = out / "work", out / "app"
    work.mkdir()
    app.mkdir()
    (work / "notes.inc").write_text(",".join(map(str, data)) + "\n")
    (work / "expected").write_text(expected, encoding="ascii")
    compiler = args.llvm / "clang++"
    lib = work / "kernel32.lib"
    run(args.llvm / "llvm-dlltool", "-m", "i386", "-k", "-d", FIXTURE / "kernel32.def", "-l", lib)
    for target in ("i686-pc-windows-msvc", "aarch64-linux-gnu"):
        windows = target.startswith("i686")
        flags = ["-march=i386", "-mno-sse", "-mno-mmx"] if windows else []
        objects = []
        for source in (FIXTURE / "entry.cpp", SOURCE):
            obj = work / f"{target}-{source.name}.o"
            run(compiler, "--target=" + target, "-std=c++20", "-O2", "-ffreestanding",
                "-fno-rtti", "-fno-exceptions", "-fno-stack-protector", "-fno-pic",
                "-Werror", "-Wall", "-Wextra", "-I", work, "-c", source, "-o", obj, *flags)
            objects.append(obj)
        if windows:
            run("lld-link", "/machine:x86", "/entry:start", "/nodefaultlib", "/subsystem:console",
                "/timestamp:0", "/out:" + str(app / "notes.exe"), *objects, lib)
        else:
            run("ld.lld", "-m", "aarch64elf", "-z", "max-page-size=4096", "-T",
                ROOT / "apps/hello_world/linker.ld", "--strip-all", "-o", work / "notes.elf", *objects)
    for name, source, flags in [("hosted", SOURCE, []),
                                ("threads", FIXTURE / "threads.cpp", ["-pthread"])]:
        run(args.zig, "c++", "-target", "aarch64-linux-gnu.2.36", "-O2", "-std=c++20",
            "-Wall", "-Wextra", *flags, source, "-o", work / (name + ".elf"))
    products = [app / "notes.exe", *sorted(work.glob("*.elf")), work / "expected"]
    return {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
            "direct_merge": False, "cases": expected.count("\n"),
            "source_sha256": hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
            "data_sha256": hashlib.sha256(data).hexdigest(),
            "files": {str(p.relative_to(out)): hashlib.sha256(p.read_bytes()).hexdigest()
                      for p in products}}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--llvm", type=Path, required=True, help="LLVM bin directory")
    parser.add_argument("--zig", type=Path, required=True, help="Zig 0.15.2 executable")
    parser.add_argument("--cases", type=Path, help="synthetic JSON data with independent counts")
    print(json.dumps(build(parser.parse_args()), indent=2))
