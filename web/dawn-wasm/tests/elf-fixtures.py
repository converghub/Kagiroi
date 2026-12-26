"""Build ELF64 dependency, TLS and callback fixtures as data for the isolated CPU."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[3]
SOURCE = ROOT / "tests/fixtures/dawn-cpp"


def build(out, llvm, linker):
    def run(*command):
        subprocess.run(command, check=True, stdin=subprocess.DEVNULL, timeout=60)

    out.mkdir(parents=True, exist_ok=False)
    sources = {}
    rejected_selectors = ("null", "syscall", "other_image")
    modes = {"global-dynamic": "-ftls-model=global-dynamic",
             "local-dynamic": "-ftls-model=local-dynamic", "tlsdesc": "-mtls-dialect=gnu2"}
    for name in ("reader", "lines", "letters", "versioned-letters", "versioned-lines",
                 "ifunc-letters", "ifunc-other", "state", "state-reader",
                 "state-observer", "lifetime", "lifetime-reader", "arguments"):
        src = SOURCE / ("elf-" + name + ".cpp")
        sources[src.name] = hashlib.sha256(src.read_bytes()).hexdigest()
        compile_flags = (llvm / "clang++", "--target=x86_64-linux-gnu", "-O2", "-std=c++20",
                         "-ffreestanding", "-fno-exceptions", "-fno-rtti", "-fno-stack-protector",
                         "-Wall", "-Wextra", "-Werror", "-c", src)
        tls = ["-ftls-model=initial-exec"] if name in ("state", "state-reader") else []
        run(*compile_flags, "-fPIC", *tls, "-o", out / (name + ".o"))
        if name == "lines":
            run(*compile_flags, "-fPIC", "-fno-plt", "-o", out / "got.o")
        if name == "ifunc-letters":
            for mode in rejected_selectors:
                run(*compile_flags, "-fPIC", "-DCHECK_" + mode.upper(),
                    "-o", out / ("ifunc-" + mode + ".o"))
        if name == "state":
            for mode, flag in modes.items():
                (out / mode).mkdir()
                run(*compile_flags, "-fPIC", flag, "-o", out / mode / "state.o")
        if name == "state-reader":
            run(*compile_flags, "-fno-pic", *tls, "-o", out / "copy.o")
        if name == "arguments":
            run(*compile_flags, "-fno-pic", "-DSTATIC_ENTRY", "-o", out / "static-args.o")

    link = (linker, "-m", "elf_x86_64", "-z", "max-page-size=4096", "-z", "now",
            "-z", "relro", "-z", "noexecstack", "--strip-all", "-L", out)
    run(*link, "--hash-style=gnu", "-shared", "-soname", "libletters.so.1",
        "-o", out / "libletters.so.1", out / "letters.o")
    run(*link, "--hash-style=sysv", "-shared", "-soname", "liblines.so",
        "-o", out / "liblines.so", out / "lines.o", "-l:libletters.so.1")
    versions = SOURCE / "elf-letters.map"
    sources[versions.name] = hashlib.sha256(versions.read_bytes()).hexdigest()
    (out / "versioned").mkdir()
    run(*link, "--hash-style=both", "-shared", "-soname", "libletters.so.1",
        "--version-script", versions, "-o", out / "versioned/libletters.so.1",
        out / "versioned-letters.o")
    run(*link, "--hash-style=gnu", "-shared", "-soname", "liblines.so",
        "-o", out / "versioned/liblines.so", out / "versioned-lines.o",
        out / "versioned/libletters.so.1")
    selectors = SOURCE / "elf-ifunc.map"
    sources[selectors.name] = hashlib.sha256(selectors.read_bytes()).hexdigest()
    for variant in ("letters", *rejected_selectors):
        target = out / ("ifunc-" + variant)
        target.mkdir()
        dependencies = []
        if variant == "other_image":
            run(*link, "--hash-style=gnu", "-shared", "-soname", "libother.so",
                "-o", target / "libother.so", out / "ifunc-other.o")
            dependencies.append(target / "libother.so")
        run(*link, "--hash-style=both", "-shared", "-soname", "libletters.so.1",
            "--version-script", selectors, "-o", target / "libletters.so.1",
            out / ("ifunc-" + variant + ".o"), *dependencies)
    run(*link, "--hash-style=gnu", "-shared", "-soname", "liblines.so",
        "-o", out / "ifunc-letters/liblines.so", out / "got.o",
        out / "ifunc-letters/libletters.so.1")
    # Alternate encodings of the same dependency, including a RELR bitmap.
    (out / "packed").mkdir()
    run(*link, "--hash-style=gnu", "-shared", "-soname", "liblines.so",
        "-z", "lazy", "--pack-dyn-relocs=relr", "-o", out / "packed/liblines.so",
        out / "lines.o", "-l:libletters.so.1")
    for kind, flags in (("pie", ["-pie"]), ("exec", ["-no-pie"])):
        run(*link, "--hash-style=both", "--dynamic-linker", "/lib64/ld-linux-x86-64.so.2",
            "-e", "_start", *flags, "-o", out / (kind + ".elf"), out / "reader.o", "-llines")
    run(*link, "--hash-style=gnu", "--no-dynamic-linker", "-e", "_start",
        "-pie", "-o", out / "embedded.elf", out / "reader.o", "-llines")
    run(*link, "--hash-style=gnu", "-shared", "-soname", "libstate.so",
        "-o", out / "libstate.so", out / "state.o")
    versioned_state = SOURCE / "elf-state.map"
    sources[versioned_state.name] = hashlib.sha256(versioned_state.read_bytes()).hexdigest()
    run(*link, "--hash-style=gnu", "-shared", "-soname", "libstate.so",
        "--version-script", versioned_state, "-o", out / "versioned/libstate.so",
        out / "state.o")
    for kind, obj, flag in (("tls", "state-reader", "-pie"), ("copy", "copy", "-no-pie")):
        run(*link, "--hash-style=both", "--dynamic-linker", "/lib64/ld-linux-x86-64.so.2",
            "-e", "_start", flag, "-o", out / (kind + ".elf"), out / (obj + ".o"), "-lstate")
        run(*link, "--hash-style=both", "--dynamic-linker", "/lib64/ld-linux-x86-64.so.2",
            "-e", "_start", flag, "-o", out / "versioned" / (kind + ".elf"),
            out / (obj + ".o"), out / "versioned/libstate.so")
    for mode in modes:
        run(*link, "--hash-style=gnu", "-shared", "-soname", "libstate.so",
            "-o", out / mode / "libstate.so", out / mode / "state.o")
    run(*link, "--hash-style=gnu", "-shared", "-soname", "libobserver.so",
        "-o", out / "libobserver.so", out / "state-observer.o", "-lstate")
    app = (*link, "--hash-style=both", "--dynamic-linker", "/lib64/ld-linux-x86-64.so.2",
           "-pie", "-e", "_start")
    # __tls_get_addr is provided by the isolated linker at run time.
    run(*app, "--allow-shlib-undefined", "-o", out / "observe.elf",
        out / "state-reader.o", "-lobserver", "-lstate")
    run(*link, "--hash-style=gnu", "-shared", "-soname", "liblifetime.so",
        "-init", "begin_library", "-fini", "end_library", "-o", out / "liblifetime.so",
        out / "lifetime.o")
    run(*app, "-fini", "end_program", "-o", out / "lifetime.elf",
        out / "lifetime-reader.o", "-llifetime")
    run(*app, "-o", out / "arguments.elf", out / "arguments.o", "-llifetime")
    run(*link, "-static", "-e", "_start", "-o", out / "static-args.elf", out / "static-args.o")
    for name in ("arguments.elf", "static-args.elf"):
        (out / name).chmod(0o600)
    images = {p.relative_to(out).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
              for p in sorted(out.rglob("*")) if p.is_file() and p.suffix != ".o"}
    return {"role": "diagnostic_fallback", "acceptance_eligible": False, "release_proof": False,
            "direct_merge": False, "source_sha256": sources, "sha256": images}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--llvm", type=Path, required=True, help="LLVM bin directory")
    parser.add_argument("--linker", default="ld.lld")
    args = parser.parse_args()
    print(json.dumps(build(args.out, args.llvm, args.linker), indent=2))
