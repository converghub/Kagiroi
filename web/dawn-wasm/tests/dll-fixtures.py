"""Build isolated PE32+ test graphs. Never launch PE files on the host."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

SOURCES = Path(__file__).resolve().parents[3] / "tests/fixtures/dawn-cpp"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def compile_graph(llvm, out):
    def run(*args):
        subprocess.run(args, check=True, timeout=60, stdin=subprocess.DEVNULL)

    out.mkdir(parents=True, exist_ok=False)
    report = {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
              "direct_merge": False, "sources": {}, "images": {}}
    kernel = out / "kernel32.def"
    names = ("GetStdHandle\nReadFile\nWriteFile\nGetModuleHandleA\nGetModuleHandleW\n"
             "LoadLibraryA\nLoadLibraryW\nGetProcAddress\nGetLastError\n")
    kernel.write_text("LIBRARY kernel32.dll\nEXPORTS\n" + names)
    imports = out / "kernel32.lib"
    run(llvm / "llvm-dlltool", "-m", "i386:x86-64", "-d", kernel, "-l", imports)

    def build(source, target, entry, libs=(), definitions="", extra=()):
        src = SOURCES / ("dll-" + source + ".cpp")
        report["sources"][src.name] = digest(src)
        image = out / target
        obj = image.with_suffix(".obj")
        run(llvm / "clang++", "--target=x86_64-pc-windows-msvc", "-std=c++20", "-O2", "-ffreestanding",
            "-fno-rtti", "-fno-exceptions", "-fno-stack-protector", "-Wall", "-Wextra", "-Werror",
            *extra, "-c", src, "-o", obj)
        flags = []
        if definitions:
            header = image.with_suffix(".def")
            header.write_text(f"LIBRARY {image.name}\nEXPORTS\n" + definitions)
            flags = ["/dll", "/def:" + str(header), "/implib:" + str(image.with_suffix(".lib"))]
        # All images request the same base. Correct execution requires
        # rebasing the DLLs and applying any DIR64 data relocations.
        run("lld-link", "/machine:x64", "/entry:" + entry if entry else "/noentry", "/nodefaultlib", "/timestamp:0",
            "/subsystem:console", "/dynamicbase", "/base:0x180000000", "/out:" + str(image),
            *flags, obj, *libs)
        report["images"][target] = digest(image)

    (out / "decline").mkdir()
    build("letters", "letters.dll", "letters_entry", definitions="Letter @27 NONAME\nReady @28\n")
    for prefix, extra in [("", []), ("decline/", ["-DDECLINE"])]:
        build("layer", prefix + "layer.dll", "layer_entry", [out / "letters.lib"],
              "Filter @5\nMark=letters.Ready\n", extra)
    build("main", "dll-main.exe", "start", [imports, out / "layer.lib"])
    build("main", "dll-dynamic.exe", "start", [imports], extra=["-DDYNAMIC"])
    build("events", "stock.dll", None, definitions="Count @77 DATA\nCurrent\n", extra=["-DPART=1"])
    chain = [imports, out / "stock.lib"]
    build("events", "leaf.dll", "entry", chain, "Leaf\n", ["-DPART=2"])
    build("events", "branch.dll", "entry", [*chain, out / "leaf.lib"], "Branch\n", ["-DPART=3"])
    build("events", "dll-events.exe", "entry", [*chain, out / "branch.lib"], extra=["-DPART=4"])
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm", required=True, type=Path, help="directory with clang++ and llvm-dlltool")
    parser.add_argument("--out", required=True, type=Path)
    opts = parser.parse_args()
    print(json.dumps(compile_graph(opts.llvm, opts.out), indent=2))
