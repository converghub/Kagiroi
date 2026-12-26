# SPDX-License-Identifier: Apache-2.0
"""Build Wine 8's ARM64 user-mode libraries for the offline Kagiroi desktop.

On Apple Silicon use LLVM and lld 23.1.1, bison >= 3, flex and GNU make.
Pass --sources containing wine8.tar.gz (wine-mirror/wine tag wine-8.0)
and wine_8.0~repack-4.debian.tar.xz (Debian pool/main/w/wine). The two
archives and all sysroot packages are checked before extraction. The normal
Bookworm index/cache is reused. No cross-built code runs on the host.
Use WORK/source/loader as --wine-source and WORK/runtime as --wine-runtime.
"""

import argparse
import hashlib
import os
from pathlib import Path
import re
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
WINE = "2dc71023778b139234f4987333ec0d58da95c6f9e32952b756f7544280009d78"
DEBIAN = "caee4ff2551315abcee7e9db74c6bc4ad6c34b37e1a36fb667718f169a60c81a"
PACKAGES = ("libc6", "libc6-dev", "linux-libc-dev", "libgcc-s1", "libgcc-12-dev",
            "libunwind8", "libunwind-dev", "libfreetype-dev", "libfreetype6", "libfontconfig-dev",
            "libfontconfig1")
# Windows ARM64 reserves x18 for the TEB. These Bookworm PE builtins
# include Linux objects that use it as a scratch register. Keep the Unix
# crypto providers and build only the Windows-facing DLLs with fixed x18.
DLLS = ("ntdll", "kernelbase", "kernel32", "setupapi", "user32",
        "advapi32", "gdi32", "crypt32", "bcrypt", "rsaenh")
WITHOUT = ("mingw x freetype vulkan alsa oss gstreamer gnutls cups fontconfig usb sdl pulse "
           "gphoto dbus netapi opencl opengl pcap sane v4l2 capi udev").split()
OPTIONS = ["--enable-win64", "--disable-tests", *("--without-" + item for item in WITHOUT)]


def digest(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def checked(path, expected):
    if not path.is_file() or path.is_symlink() or digest(path) != expected:
        raise ValueError(f"unexpected build input: {path}")
    return path


def run(directory, *argv, env=None):
    subprocess.run(argv, cwd=directory, env=env, check=True, timeout=600)


def check_layout(symbols, sections):
    # Wine 8 rounds the reserved header up to 64 KiB in open_builtin_so_file.
    # If .init follows code, negative offsets wrap by 4 GiB in ULONG export RVAs.
    reserve = int(symbols["__wine_spec_pe_header"])
    base = (reserve + 65535) & ~65535
    start, length = sections[".init"]
    if not (start <= reserve and base + 4096 <= start + length):
        raise ValueError("missing space for the Wine PE header")
    for name in (".text", ".rodata", ".data", ".bss"):
        addr, length = sections[name]
        if addr < base + 4096 or addr + length > base + (1 << 32):
            raise ValueError(f"unrepresentable Wine PE RVA: {name}")
    for name in ("LdrInitializeThunk", "RtlUserThreadStart"):
        if name in symbols and not (base + 4096 <= symbols[name] < base + (1 << 32)):
            raise ValueError(f"unrepresentable Wine export: {name}")


def inspect_dll(path):
    lines = subprocess.check_output(["llvm-nm", "--defined-only", path], text=True, timeout=30)
    symbols = {name: int(value, 16) for value, name in re.findall(
        r"^([a-f0-9]+) \w (\w+)$", lines, re.MULTILINE)}
    sections = {}
    lines = subprocess.check_output(["llvm-readelf", "-SW", path], text=True, timeout=30)
    for line in lines.splitlines():
        match = re.match(r"\s*\[\s*\d+\]\s+(\.\w+)\s+\w+\s+(\w+)\s+\w+\s+(\w+)", line)
        if match:
            sections[match[1]] = int(match[2], 16), int(match[3], 16)
    if path.name == "ntdll.dll.so" and not {"LdrInitializeThunk", "RtlUserThreadStart"} <= symbols.keys():
        raise ValueError("missing ntdll entry points")
    check_layout(symbols, sections)


def check_server_protocol(original, generated):
    # Debian Unix modules also issue Wine requests. An insertion in the
    # middle silently changes their operation numbers, even with matching
    # structure sizes. Both private messages must be append-only.
    requests = re.compile(r"^\s*REQ_(\w+),", re.MULTILINE)
    expected = requests.findall(original) + ["receive_startup_data", "flush_data_view"]
    if (len(expected) < 3 or requests.findall(generated) != expected
            or not re.search(r"^#define SERVER_PROTOCOL_VERSION 760$", generated, re.MULTILINE)):
        raise ValueError("incompatible Wine server protocol")


def prepare(work, sources, cache):
    src, root = work / "source", work / "root"
    wine = checked(sources / "wine8.tar.gz", WINE)
    deb = checked(sources / "wine_8.0~repack-4.debian.tar.xz", DEBIAN)
    for directory in (src, root, work / "linux", work / "host"):
        directory.mkdir()
    run(src, "bsdtar", "-xf", wine, "--strip-components=1")
    tmp = "debian/patches/fixes/temporary-directory.patch"
    run(work, "bsdtar", "-xf", deb, tmp)
    # Use Debian's server-directory rules on both sides of the connection.
    run(src, "patch", "-p1", "-i", work / tmp)
    header = src / "include/wine/server_protocol.h"
    original = header.read_text()
    run(src, "patch", "-p1", "-i", HERE / "wine/kagiroi-arm64.patch")
    # Generate both sides of the private Wine protocol from the same source.
    run(src, "perl", "tools/make_requests")
    check_server_protocol(original, header.read_text())
    packages = runpy.run_path(str(HERE / "build_compat_rootfs.py"))
    index = packages["parse_packages"](packages["cpp_packages"](cache))
    for name in PACKAGES:
        meta = index[name]
        file = Path(meta["Filename"]).name
        archive = next((d / file for d in (cache, sources) if (d / file).exists()), None)
        if archive is None:
            archive = packages["download_pkg"](index, name, work / "packages")
        packages["extract_deb"](checked(archive, meta["SHA256"]), root)


def build_process_prng(work):
    # Debian Wine 8 omits this Windows 8+ API. Wine uses a PE descriptor
    # with a matching native implementation for its built-in DLLs.
    linux, host = work / "linux", work / "host/tools"
    wine = HERE / "wine"
    sysroot = f"--sysroot={work / 'root'}"
    run(linux, "clang", "--target=aarch64-linux-gnu", sysroot, "-O2", "-fPIC", "-ffixed-x18",
        "-Werror", "-c", wine / "processprng.c", "-o", "processprng.o")
    link = [host / "winegcc/winegcc", "--wine-objdir", ".", "--winebuild", host / "winebuild/winebuild",
            "-b", "aarch64-linux-gnu", "-mno-cygwin", "-fPIC", "-fasynchronous-unwind-tables", "-shared",
            wine / "bcryptprimitives.spec"]
    run(linux, *link, "-o", "bcryptprimitives.dll.so", "processprng.o", "dlls/winecrt0/libwinecrt0.a",
        "dlls/ucrtbase/libucrtbase.a", "dlls/kernel32/libkernel32.a", "dlls/ntdll/libntdll.a",
        sysroot, f"-Wl,-T,{wine}/builtin.ld", "-lc")
    run(linux, *link, "-o", work / "runtime/bcryptprimitives.dll", "-Wb,--fake-module")
    inspect_dll(linux / "bcryptprimitives.dll.so")


def build_verifier(work):
    # Cross-compile a regular Windows executable with only kernel32
    # imports. Its absolute pointer requires a real ARM64 DIR64 relocation.
    linux, wine = work / "linux", HERE / "wine"
    src = work / "source/include"
    run(linux, "make", "include/dwrite.h")
    run(linux, "clang", "-target", "aarch64-windows-gnu", "-Os", "-ffreestanding",
        "-fno-stack-protector", "-fno-omit-frame-pointer", "-fno-strict-aliasing", "-Wno-pragma-pack", "-Werror",
        "-Iinclude", f"-I{src}", f"-I{src}/msvcrt", "-c", wine / "verify.c", "-o", "verify.obj")
    run(linux, "llvm-dlltool", "-m", "arm64", "-d", wine / "kernel32.def", "-l", "kernel32.lib")
    run(linux, "lld-link", "/machine:arm64", "/timestamp:0", "/subsystem:console", "/entry:start",
        "/nodefaultlib", f"/out:{work / 'runtime/wsk-verify.exe'}", "verify.obj", "kernel32.lib")


def compile_runtime(work):
    host, linux, src, root = (work / name for name in ("host", "linux", "source", "root"))
    configure = src / "configure"
    run(host, configure, *OPTIONS, "--without-coreaudio", "--without-inotify", "--without-unwind",
        env=dict(os.environ, CC="/usr/bin/clang", CFLAGS="-O1"))
    run(host, "make", "-j6", "tools/makedep", "tools/winebuild/winebuild", "tools/widl/widl",
        "tools/wrc/wrc", "tools/wmc/wmc", "tools/winegcc/winegcc", "nls/locale.nls", "nls/c_1252.nls")
    flags = "-O2 -fPIC -ffixed-x18"
    env = dict(os.environ, AR="llvm-ar", RANLIB="llvm-ranlib", STRIP="llvm-strip", NM="llvm-nm",
               CC=f"clang --target=aarch64-linux-gnu --sysroot={root} -Qunused-arguments -fuse-ld=lld",
               CFLAGS=flags, READELF="llvm-readelf", FREETYPE_CFLAGS=f"-I{root}/usr/include/freetype2",
               FREETYPE_LIBS="-lfreetype", FONTCONFIG_LIBS="-lfontconfig",
               PKG_CONFIG_LIBDIR=str(root / "usr/lib/aarch64-linux-gnu/pkgconfig"),
               PKG_CONFIG_SYSROOT_DIR=str(root))
    target_options = [opt for opt in OPTIONS if opt not in ("--without-freetype", "--without-fontconfig")]
    run(linux, configure, "--host=aarch64-linux-gnu", "--build=aarch64-apple-darwin",
        f"--with-wine-tools={host}", "--prefix=/usr", "--libdir=/usr/lib/aarch64-linux-gnu/wine",
        "--bindir=/usr/lib/wine", "--datarootdir=/usr/share", *target_options, env=env)
    flags += f" -ffile-prefix-map={src}/= -ffile-prefix-map={linux}/="
    make = ["make", "-j8", f"CFLAGS={flags}"]
    ld = f"LDFLAGS=--sysroot={root}"
    dlls = [f"dlls/{name}/{name}.dll.so" for name in DLLS] + ["programs/cmd/cmd.exe.so"]
    run(linux, *make, ld, "dlls/ntdll/ntdll.so", "dlls/win32u/win32u.so", "dlls/nsiproxy.sys/nsiproxy.so")
    run(linux, *make, ld + " -pie", "server/wineserver")
    run(linux, *make, ld + f" -Wl,-T,{HERE}/wine/builtin.ld", *dlls)
    for dll in dlls:
        inspect_dll(linux / dll)
    out = work / "runtime"
    out.mkdir()
    build_process_prng(work)
    build_verifier(work)
    for item in ["server/wineserver", "dlls/ntdll/ntdll.so", "dlls/win32u/win32u.so", "dlls/nsiproxy.sys/nsiproxy.so", *dlls, "bcryptprimitives.dll.so"]:
        path = out / ("wineserver64" if item == "server/wineserver" else Path(item).name)
        run(work, "llvm-strip", "--strip-unneeded", "-o", path, linux / item)
        print(digest(path), path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sources", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True, help="fresh local directory")
    parser.add_argument("--deb-cache", type=Path, default=HERE.parent / "dist/compat/deb-cache")
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    prepare(work, args.sources.resolve(), args.deb_cache.resolve())
    compile_runtime(work)


if __name__ == "__main__":
    main()
