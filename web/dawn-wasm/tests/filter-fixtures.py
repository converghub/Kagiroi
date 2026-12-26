"""Cross-compile the same text filter on four targets, without executing any on the host."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / "tests/fixtures/dawn-cpp/filter.cpp"


def compile_filters(llvm, out, zig=None):
    def run(*command):
        subprocess.run(command, check=True, stdin=subprocess.DEVNULL, timeout=90)

    out.mkdir(parents=True, exist_ok=False)
    hashes = {}
    for arch in ["i686", "x86_64", "aarch64"]:
        for windows in ([True, False] if arch == "x86_64" else [arch == "i686"]):
            target = arch + ("-pc-windows-msvc" if windows else "-linux-gnu")
            obj = out / (target + ".o")
            image = out / (arch + (".exe" if windows else ".elf"))
            flags = ["-march=i386", "-mno-sse", "-mno-mmx"] if arch == "i686" else []
            run(llvm / "clang++", "--target=" + target, "-std=c++20", "-O2", "-ffreestanding",
                "-fno-rtti", "-fno-exceptions", "-fno-stack-protector", "-fno-pic",
                "-Werror", "-Wall", "-Wextra", "-c", SOURCE, "-o", obj, *flags)
            if windows:
                x86 = arch == "i686"
                header = out / (arch + ".def")
                imports = ["GetStdHandle@4", "ReadFile@20", "WriteFile@20", "ExitProcess@4"]
                if not x86:
                    imports = [name.split("@")[0] for name in imports]
                header.write_text("LIBRARY kernel32.dll\nEXPORTS\n" + "\n".join(imports) + "\n")
                lib = out / (arch + ".lib")
                run(llvm / "llvm-dlltool", "-m", "i386" if x86 else "i386:x86-64", "-k",
                    "-d", header, "-l", lib)
                run("lld-link", "/machine:" + ("x86" if x86 else "x64"), "/entry:start",
                    "/nodefaultlib", "/subsystem:console", "/timestamp:0", "/out:" + str(image), obj, lib)
            else:
                script = ["-T", ROOT / "apps/hello_world/linker.ld"] if arch == "aarch64" else []
                run("ld.lld", "-m", "aarch64elf" if script else "elf_x86_64", "-z",
                    "max-page-size=4096", *script, "--strip-all", "-o", image, obj)
            hashes[image.name] = hashlib.sha256(image.read_bytes()).hexdigest()
    if zig:
        src = ROOT / "libraryOS/displayos/cpp/summary.cpp"
        image = out / "notes-musl"
        run(zig, "c++", "-target", "x86_64-linux-musl", "-O2", "-std=c++20",
            "-Wall", "-Wextra", "-Werror", src, "-o", image)
        hashes[image.name] = hashlib.sha256(image.read_bytes()).hexdigest()
        hashes["summary.cpp"] = hashlib.sha256(src.read_bytes()).hexdigest()
    return {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
            "direct_merge": False, "source_sha256": hashlib.sha256(SOURCE.read_bytes()).hexdigest(),
            "sha256": hashes}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--llvm", type=Path, required=True)
    parser.add_argument("--zig", type=Path, help="also build the hosted note counter with Zig 0.15.2")
    args = parser.parse_args()
    print(json.dumps(compile_filters(args.llvm, args.out, args.zig), indent=2))
