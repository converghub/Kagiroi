# SPDX-License-Identifier: Apache-2.0
"""Offline Windows ARM64 Chrome development profile for Dawn.

Supply the original chrome.7z from the pinned Google ARM64 Enterprise installer
and build windows_compat's chrome_image example for aarch64-unknown-linux-musl.
Provide loader/main.c and main.h from wine-mirror/wine tag wine-8.0 and Zig
0.15.2 for the position-independent loader. The bundle is for local use only.
The rootfs builder resolves Wine from its pinned Debian bookworm ARM64 index.
Use scripts/kagiroi_wine_arm64.py to build the required --wine-runtime.
Only --reference-wine selects the diagnostic Debian build that requires a
Windows shared page inside the guest's reserved address range.
--x64-collection adds a verified local PE console collection to the same WSK
desktop. It stays in the local store and is checked again when staging.
Use --app-dir DIR with one or more --entry relative/path.exe arguments for a
local Windows ARM64 application directory. No browser archive is required.
The separate --chromium-archive profile is the Win_Arm64 snapshot at revision 1739898
from storage.googleapis.com/chromium-browser-snapshots. It runs a fixed offline
page in a window or a headless engine test. It is never used for Chrome or its benchmark.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import tempfile
from urllib.parse import quote
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PROBE = ROOT / "out/cargo/aarch64-unknown-linux-musl/release/examples/chrome_image"
BUNDLE = ROOT / "dist/compat/windows-guest.zip"
VERSION = "159.0.8154.108"
ARCHIVE_SIZE = 507336685
ARCHIVE_SHA256 = "c3c7fc1301052c36ae1aa2c40276788cee3250c1df315538e547708094bcfb1d"
# Debian's ARM64 wine64 uses a fixed ET_EXEC base outside the low initial
# image range. Build the upstream launcher as PIE.
LOADER_SOURCES = {
    "main.c": "bea52800d51473f2ffb425509a3b11f0b73c512865f9c01264cb61b08c1e1607",
    "main.h": "ed0a9f8950a71d30ff70b1e0bf1d6cc2b32ab267b77833ebe4843e8eaaebe1bf",
}
LOADER_HASH = "d1267a3cc0810c62730e2557033fd7ae906ba2e23f806b00881e428802b02eda"
LOADER = "usr/lib/wine/wine64-pie"
CONFIG = """#define _GNU_SOURCE 1
#define BIN_TO_DLLDIR "../aarch64-linux-gnu/wine"
#define DLLDIR "/usr/lib/aarch64-linux-gnu/wine"
"""
MARKER = "arm64-chrome.json"
ARCHIVE = "chrome.7z"
ARM_DIR = "opt/kagiroi/wsk-arm64"
TARGET = "opt/kagiroi/windows-arm64"
ENGINE = "chromium-win.zip"
ENGINE_TARGET = "opt/kagiroi/chromium-arm64"
ENGINE_SIZE = 350062751
ENGINE_SHA256 = "608becc63836dadfb3367c6df465ff8c4fe42d7d6b42a957abc70356577ccefa"
ENGINE_FILES = (
    "159.0.8154.0.manifest", "chrome.exe", "chrome.dll", "chrome_elf.dll", "icudtl.dat",
    "resources.pak", "chrome_100_percent.pak", "chrome_200_percent.pak", "v8_context_snapshot.bin",
    "locales/en-US.pak", "locales/ja.pak", "libEGL.dll", "libGLESv2.dll", "vulkan-1.dll",
    "vk_swiftshader.dll", "vk_swiftshader_icd.json", "D3DCompiler_47.dll", "dxcompiler.dll",
)
TOOL = "usr/bin/chrome-image"
COMMAND = "usr/bin/winchrome"
BENCH = "opt/kagiroi/windows-chrome-bench.py"
BENCH_SOURCE = Path(__file__).with_name("kagiroi_windows_chrome_bench.py").resolve()
READER = ROOT / "libraryOS/windows_compat"
WSK = Path(__file__).with_name("kagiroi_wsk.py").resolve()
WINE_LIB = "usr/lib/aarch64-linux-gnu/wine/aarch64-unix"
# Bookworm package and matching local build, each checked before staging.
WINE_ORIGINAL = {
    "nsiproxy.so": "10496619d38dd5b5c9ddf56089b56c598ba87b711455607fe495e73bc8d68b18",
    "advapi32.dll.so": "03d76eda0d43118f761fd3003cb1a46b2508c183db0adc8799ed39458ea388b7",
    "gdi32.dll.so": "624d390856e8c3e82be11947eaf132f2cf3fe07a4aa01893662ec4961e20104f",
    "crypt32.dll.so": "160dab0c2ec432b6a2b97981e46438401f916b4a2d44ad97434366a4a4a71bd4",
    "bcrypt.dll.so": "cce26a9057bae689289b7c8121e07fed35599c20ad78cdc9757b9e88cffd0b19",
    "rsaenh.dll.so": "e1cac0129d7e215fa6cd3e3b4fcf1dc63664e9b9ead2602a3a9a0fb7913879d3",
    "user32.dll.so": "6d649198348db35b1b4c6b358c22073d92bac2442be279721b6cf1b5ab266167",
    "win32u.so": "02047f61ddfe9d09291d875f1fea1cd1b0e369aefc260bb50374928e516921a2",
    "cmd.exe.so": "a08cb1d6f02a63ef4bf1caef7b55bf95dd5b34171296cd0711525dcb15754906",
    "wineserver64": "c88d8b73e1bb968fc4c4f87268e1d45def8c217c49853e4bc8bd498a236178bc",
    "ntdll.so": "82df5e5d9da1164c6563d4cff8591e4b75b879d2192200f97e0fe93bbff94976",
    "ntdll.dll.so": "a5135bc00ef6316a5ae6639e6207e71dc0f69d63b2fc5fb0bfe8921bb883bdba",
    "kernel32.dll.so": "571bb4297c6e8bca7773a102561057955127af347ca8559d99a136a6d7c142a9",
    "kernelbase.dll.so": "8058c78b27cd13f0f32bfbef2e4f2f1bf36a0028933f69d12757347947b44d58",
    "setupapi.dll.so": "2d99daa2f3b2b4a9cf47b99d1f3d018139c431056b6c76b8c9b6ed4befde3952",
}
WINE_ADDITIONS = {
    "wsk-verify.exe": "usr/lib/wine",
    "bcryptprimitives.dll": "usr/lib/aarch64-linux-gnu/wine/aarch64-windows",
    "bcryptprimitives.dll.so": WINE_LIB,
}
WINE_NATIVE = {
    "nsiproxy.so": "706e01e7f6328e62b1ab55e66676a7ca748f917ab4aa071728faf3c7ca858807",
    "advapi32.dll.so": "487af199c6f9d9c52e1b68c65925bb0830288ecdcb4576d1622654f435cd6223",
    "gdi32.dll.so": "a91e8959e20a3fcbdbc05124c07907d7cc0171874a64d4c6690cb47f07dab566",
    "crypt32.dll.so": "f4a14168d4c2ad90ad61e41f1040c1f2d830bc1a1b722b38189beeebae0f3a03",
    "bcrypt.dll.so": "7afb45aa2a9ffadad716a7e9232d9792ce2c741d91763c052d302cacbe872a25",
    "rsaenh.dll.so": "9598a5ba7a61c9f86ad65f3e378aa5c1a0d3dd7b817466a2e60d8e7c80c98153",
    "user32.dll.so": "561e122e4123a916dc906d85cb166e75565ba7376132080f5ff202979dfd1f8b",
    "win32u.so": "3794d786dad90143973fe3d828a210fa0b51d0cd2497e28fa49e316da127acf4",
    "wsk-verify.exe": "6c5588924339704ba5ba999e9cecb270436eb88c338e14495457842edc24d94a",
    "bcryptprimitives.dll": "bc7c4007b50faf03362d769f9d4a98b1c0deb6354911ef9e7650c183d0008779",
    "bcryptprimitives.dll.so": "1ab0cf9c339b2dff2b9904a0aec9474da8ee97edf876b1dd5afad34ad6cb317d",
    "cmd.exe.so": "4ad1a1462c282f6f33093c3b2935c1dbe66a126b61455085be0541ed81bbc047",
    "wineserver64": "4ff1aa546efb1fc5b3f2de104ddf5d873fc1e419fdb88f8183c2da3e0ff16812",
    "ntdll.so": "57aa03dbc00aa1e826c6ba6581dda084cc957c7e88d4ce6ba6c02242a6c84cf1",
    "ntdll.dll.so": "78e77cccb9f4558f4a56026249abcafc7264efbe2784b4aa17de6299b95e302d",
    "kernel32.dll.so": "efa8c85ed9218d28a507f7e2fda41821bb91489d4bb7e48db80bc432a3d439dd",
    "kernelbase.dll.so": "5dad38fa1204e28398e4d8c9e9be8bdcae6972523f2a332eb14099deba1edc13",
    "setupapi.dll.so": "bac7f204f83eae8aa57dabff4e4d6fc2b5872a05f64fa0d8c17272e2f8719f9c",
}
WINE_LIMIT = 4 << 20
RENDER_PAGE = runpy.run_path(str(WSK))["RENDER_PAGE"]
LAUNCH = f"""#!/bin/bash
set -eu
app=/{TARGET}
case "${{1:-}}" in
    engine|canvas) app=/{ENGINE_TARGET} ;;
esac
case "${{1:-}}" in
    scan) [ "$#" -eq 1 ] || exit 2; exec /{TOOL} arm64 "$app" "$app/{VERSION}" --summary ;;
    server) [ "$#" -eq 1 ] || exit 2; exec /usr/lib/wine/wineserver64 --version ;;
    wine) [ "$#" -eq 1 ] || exit 2; exec /{LOADER} --version ;;
    bench)
        if [ "$#" -ne 2 ] || [ -z "$2" ]; then
            echo 'Expected one machine ID' >&2
            exit 2
        fi ;;
    test|page|verify|perf|render|paint|engine|canvas) ;;
    *) echo 'winchrome scan | server | wine | test [--trace] | verify [--trace] | perf [--trace] | page|render|paint|engine|canvas [--trace|--diagnose] | bench MACHINE' >&2; exit 2 ;;
esac
export KAGIROI_WSK_HEADLESS=1
export KAGIROI_WSK_FONTS=1
case "$1" in
    bench) exec /usr/bin/python3.11 -I -S /{BENCH} measure --platform kagiroi --chrome "$app/chrome.exe" \\
        --machine "${{2:?specify a test machine ID}}" --out /tmp/winchrome.json ;;
esac
if [ "$#" -eq 2 ] && [ "$2" = --trace ]; then
    export WINEDEBUG=+loaddll,+wsk KAGIROI_WINE_TRACE=1
elif [[ "$1" =~ ^(page|render|paint|engine|canvas)$ ]] && [ "$#" -eq 2 ] && [ "$2" = --diagnose ]; then
    export WINEDEBUG=fixme-all,+wsk
elif [ "$#" -ne 1 ]; then
    echo 'Expected --trace, or --diagnose for a browser diagnostic' >&2
    exit 2
fi
export WINEPREFIX=/tmp/kagiroi-win-chrome
export WINESERVER=/usr/lib/wine/wineserver64
export WINELOADER=/{LOADER}
unset KAGIROI_WSK_PERF KAGIROI_WSK_TEST_VIEW KAGIROI_WSK_RUNTIME_ONLY
# Like a portable app, wait for the session helpers to release their
# output descriptors. The arguments below belong to this script only.
run_wine() {{
    exec /usr/bin/python3.11 -I -S -c '
import runpy, sys
sys.exit(runpy.run_path("/opt/kagiroi/wsk.py")["run_control"](sys.argv[1:]))
' "$@"
}}
if [ "$1" = test ]; then
    run_wine /usr/lib/aarch64-linux-gnu/wine/aarch64-windows/cmd.exe /c ver
fi
if [ "$1" = verify ] || [ "$1" = perf ]; then
    if [ "$runtime_only" = 1 ]; then
        export KAGIROI_WSK_RUNTIME_ONLY=1
        cd "${{WINELOADER%/*}}"
    else
        cd "$app"
    fi
    if [ "$1" = perf ]; then export KAGIROI_WSK_PERF=1; fi
    run_wine 'Z:\\usr\\lib\\wine\\wsk-verify.exe'
fi
[ -f "$app/chrome.exe" ] || {{ echo 'This browser is not installed' >&2; exit 2; }}
cd "$app"
# No PulseAudio service is present in this offline image. Use local audio discovery.
export WINEDLLOVERRIDES=winepulse.drv=
if [[ "$1" =~ ^(render|paint|engine|canvas)$ ]]; then
    action=--dump-dom
    exe='Z:\\opt\\kagiroi\\windows-arm64\\chrome.exe'
    profile='C:\\DawnRender'
    mode=--in-process-gpu
    if [ "$1" = paint ]; then action='--screenshot=C:\\Dawn.png'; fi
    if [ "$1" = engine ] || [ "$1" = canvas ]; then
        echo 'Chromium 159 ARM64 | local engine test only' >&2
        exe='Z:\\opt\\kagiroi\\chromium-arm64\\chrome.exe'
        profile='C:\\DawnEngine'
        mode=--single-process
        if [ "$1" = canvas ]; then action='--screenshot=C:\\Engine.png'; fi
    fi
    run_wine "$exe" --headless "$action" --window-size=1024,640 \\
        "$mode" --use-gl=angle --use-angle=swiftshader --no-first-run --no-default-browser-check \\
        --disable-background-networking --disable-sync '--host-resolver-rules=MAP * ~NOTFOUND' --user-data-dir="$profile" \\
        'data:text/html,{quote(RENDER_PAGE)}'
fi
# wsk check bounds the lifetime of page by its direct PID.
exec "$WINELOADER" 'Z:\\opt\\kagiroi\\windows-arm64\\chrome.exe' --headless --dump-dom --no-first-run --no-default-browser-check \\
    --disable-background-networking --disable-sync --user-data-dir='C:\\DawnProfile' \\
    'data:text/html,%3Ctitle%3EDawn%3C/title%3E%3Cp%3EKagiroi%20Windows%20ARM64%3C/p%3E'
"""


def launcher(chrome):
    return LAUNCH.replace("set -eu\n", f"set -eu\nruntime_only={int(not chrome)}\n", 1)


def sha(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def x64_tools():
    return runpy.run_path(str(Path(__file__).with_name("kagiroi_x64_guest.py")))


def inputs(collection=None, native=False, engine=False, apps=None, standalone=False):
    sources = (BENCH_SOURCE, WSK, Path(__file__).resolve(), Path(__file__).with_name("kagiroi_windows_guest.py").resolve(),
               READER / "examples/chrome_image.rs", READER / "src/pe_image.rs",
               READER / "src/pe_image/imports.rs")
    stamp = {
        "schema": "kagiroi.windows.chrome_arm64.v1", "version": VERSION,
        "archive_sha256": ARCHIVE_SHA256, "probe_sha256": None if standalone else sha(PROBE),
        "loader_sources": LOADER_SOURCES, "loader_sha256": LOADER_HASH,
        "sources": {str(p.relative_to(ROOT)): sha(p) for p in sources},
        "release_proof": False,
    }
    if native:
        stamp["wine_arm64"] = WINE_NATIVE
    if engine:
        if not native:
            raise ValueError("the Chromium diagnostic requires the native runtime")
        stamp.update(version="159.0.8154.0", archive_sha256=ENGINE_SHA256, browser="chromium_snapshot")
    if standalone:
        stamp.update(version=None, archive_sha256=None, browser="none")
    if apps is not None:
        if not native:
            raise ValueError("Windows applications require the native runtime")
        stamp["arm64"] = apps
    if collection is not None:
        group = x64_tools()["inputs"](collection)
        if (not any(entry["format"] == "PE32+" for entry in group["apps"].values())
                or any(entry["format"] not in ("PE32+", "DLL") or name.lower() == "chrome.exe"
                       for name, entry in group["apps"].items())):
            raise ValueError("use a Windows console collection without a conflicting chrome.exe")
        if apps and {Path(e).name.casefold() for e in apps["entries"]} & {n.casefold() for n in group["apps"]}:
            raise ValueError("ambiguous Windows program")
        stamp["x64"] = group
    return stamp


def marker(collection=None, native=False, engine=False, apps=None, standalone=False):
    data = json.dumps(inputs(collection, native, engine, apps, standalone), sort_keys=True).encode()
    if len(data) > 65536:
        raise ValueError("unexpected Windows profile size")
    return data


def bundle_inputs(archive):
    with zipfile.ZipFile(archive) as bundle:
        return checked_profile(bundle)


def app_data(name, data):
    # Inspect only PE headers here. Execution takes place exclusively in the guest.
    if name.lower().endswith((".exe", ".dll")):
        nt = int.from_bytes(data[60:64], "little")
        header = data[nt:nt + 94]
        if (data[:2] != b"MZ" or nt < 64 or len(header) < 94 or header[:6] != b"PE\0\0\x64\xaa"
                or header[24:26] != b"\x0b\x02" or not header[22] & 2
                or bool(header[23] & 0x20) != name.lower().endswith(".dll")
                or (name.lower().endswith(".exe") and int.from_bytes(header[92:94], "little") not in (2, 3))):
            raise ValueError(f"expected an ARM64 Windows desktop PE: {name}")
    return {"sha256": hashlib.sha256(data).hexdigest(), "size": len(data)}


def windowed_pe(data):
    # The validated PE32+ optional header's Subsystem field.
    offset = int.from_bytes(data[60:64], "little") + 24 + 68
    return data[offset:offset + 2] == b"\x02\x00"


def app_bundle(directory, entries):
    if directory is None:
        if entries:
            raise ValueError("--entry needs --app-dir")
        return {}, None
    if directory.is_symlink() or not directory.is_dir() or not entries:
        raise ValueError("use a dedicated application directory and select --entry")
    root = directory.resolve()
    helpers = runpy.run_path(str(WSK))
    remaining = helpers["ARM_LIMIT"]
    files = {}
    for path in root.rglob("*"):
        if path.is_symlink() or path.resolve() != path:
            raise ValueError("unexpected link in Windows application")
        if path.is_dir() or (path.name == ".DS_Store" and path.is_file()):
            continue
        if len(files) >= 256 or not path.is_file() or path.stat().st_size > remaining:
            raise ValueError("invalid or oversized Windows application")
        with path.open("rb") as source:
            data = source.read(remaining + 1)
        remaining -= len(data)
        if remaining < 0:
            raise ValueError("Windows application exceeded its size limit")
        files[path.relative_to(root).as_posix()] = data
    group = {"entries": list(entries), "files": {n: app_data(n, data) for n, data in files.items()}}
    helpers["arm_paths"](group["files"], group["entries"])
    group["gui"] = [name for name in group["entries"] if windowed_pe(files[name])]
    return files, group


def checked_profile(bundle):
    items = bundle.namelist()
    native = any(name in items for name in WINE_NATIVE)
    engine = ENGINE in items
    chrome = ARCHIVE in items
    names = [MARKER, LOADER, *(WINE_NATIVE if native else [])]
    if chrome:
        names.append(ARCHIVE)
    if engine:
        names.append(ENGINE)
    if (engine and chrome or len(set(items)) != len(items) or MARKER not in items or LOADER not in items
            or (engine and bundle.getinfo(ENGINE).file_size != ENGINE_SIZE)
            or any(name not in items or bundle.getinfo(name).file_size > WINE_LIMIT for name in names[2:] if name in WINE_NATIVE)
            or bundle.getinfo(MARKER).file_size > 65536
            or (chrome and bundle.getinfo(ARCHIVE).file_size != ARCHIVE_SIZE)
            or bundle.getinfo(LOADER).file_size > 65536):
        raise ValueError("wrong or stale ARM64 Chrome bundle")
    data = bundle.read(MARKER)
    profile = json.loads(data)
    if not isinstance(profile, dict) or not isinstance(profile.get("x64", {}), dict):
        raise ValueError("invalid Windows collection")
    group = profile.get("arm64")
    if group is not None:
        if not isinstance(group, dict) or set(group) != {"entries", "files", "gui"}:
            raise ValueError("invalid ARM64 application profile")
        runpy.run_path(str(WSK))["arm_paths"](group["files"], group["entries"])
        if (not isinstance(group["gui"], list)
                or group["gui"] != [name for name in group["entries"] if name in group["gui"]]):
            raise ValueError("invalid windowed application list")
        for name, item in group["files"].items():
            key = "apps/" + name
            if key not in items or bundle.getinfo(key).file_size != item["size"]:
                raise ValueError("missing or changed Windows application")
            names.append(key)
    if sorted(items) != sorted(names) or not (chrome or engine or group):
        raise ValueError("wrong or stale ARM64 Chrome bundle")
    expected = inputs(profile.get("x64", {}).get("label"), native, engine, group, not (chrome or engine))
    if data != json.dumps(expected, sort_keys=True).encode():
        raise ValueError("wrong or stale ARM64 Chrome bundle")
    return expected


def check_payload(path):
    if path.stat().st_size != ARCHIVE_SIZE or sha(path) != ARCHIVE_SHA256:
        raise ValueError("expected the pinned Windows ARM64 Chrome archive")


def build_loader(source, zig):
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        for name, digest in LOADER_SOURCES.items():
            data = (source / name).read_bytes()
            if hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f"unexpected Wine 8.0 input: {name}")
            (work / name).write_bytes(data)
        (work / "config.h").write_text(CONFIG)
        output = work / "wine64-pie"
        subprocess.run([zig, "cc", "-target", "aarch64-linux-gnu.2.36", "-O2", "-fPIE", "-pie",
                        "-Wl,--export-dynamic", "-s", work / "main.c", "-o", output, "-ldl", "-lpthread"],
                       check=True, timeout=180)
        return output.read_bytes()


def checked_library(name, data):
    if len(data) > WINE_LIMIT or hashlib.sha256(data).hexdigest() != WINE_NATIVE[name]:
        raise ValueError(f"unexpected ARM64 Wine library: {name}")
    return data


def check_engine(path):
    if path.is_symlink() or not path.is_file() or path.stat().st_size != ENGINE_SIZE or sha(path) != ENGINE_SHA256:
        raise ValueError("expected the pinned Windows ARM64 Chromium snapshot")


def zip_member(name):
    # Keep the image identity independent of local timestamps and umask.
    member = zipfile.ZipInfo(name)
    member.create_system = 3
    member.external_attr = 0o100444 << 16
    return member


def add_archive(bundle, name, path):
    with path.open("rb") as source, bundle.open(zip_member(name), "w") as target:
        shutil.copyfileobj(source, target, 1 << 20)


def pack(payload, output, loader, collection=None, runtime=None, engine=None, app_dir=None, entries=()):
    standalone = payload is None and engine is None
    files, apps = app_bundle(app_dir, entries)
    if (standalone and not apps) or (payload is not None and engine is not None):
        raise ValueError("choose exactly one ARM64 browser")
    if engine is not None:
        check_engine(engine)
    elif payload is not None:
        check_payload(payload)
    if hashlib.sha256(loader).hexdigest() != LOADER_HASH:
        raise ValueError("expected the pinned Wine 8.0 PIE loader")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        private = Path(tmp) / "windows.zip"
        with zipfile.ZipFile(private, "x", compression=zipfile.ZIP_STORED) as bundle:
            bundle.writestr(zip_member(MARKER), marker(collection, runtime is not None, engine is not None, apps, standalone))
            for name in sorted(files):
                bundle.writestr(zip_member("apps/" + name), files[name])
            if engine is not None:
                add_archive(bundle, ENGINE, engine)
            if runtime is not None:
                for name in WINE_NATIVE:
                    path = runtime / name
                    if path.is_symlink() or not path.is_file() or path.stat().st_size > WINE_LIMIT:
                        raise ValueError(f"missing or invalid ARM64 Wine library: {name}")
                    bundle.writestr(zip_member(name), checked_library(name, path.read_bytes()))
            bundle.writestr(zip_member(LOADER), loader)
            if payload is not None:
                add_archive(bundle, ARCHIVE, payload)
        # Publish only a complete bundle, and never replace another Windows profile.
        os.link(private, output)


def stage_parent(root, path):
    # Only directories in the newly created private tree may change mode.
    for parent in reversed(path.relative_to(root).parents):
        directory = root / parent
        if not directory.exists():
            directory.mkdir()
            directory.chmod(0o755)


def install(stage, archive):
    """Stage only the pinned archive, locally built reader and fixed guest commands."""
    for name in (TARGET, TOOL, COMMAND, LOADER, BENCH, ENGINE_TARGET, ARM_DIR):
        path = stage / name
        if path.resolve() != stage.resolve() / name or path.exists() or path.is_symlink():
            raise ValueError(f"occupied or symlinked Windows ARM64 path: {name}")
    for name in ("wine64", "wineserver64"):
        if not (stage / "usr/lib/wine" / name).is_file():
            raise ValueError("Wine ARM64 package missing")
    with tempfile.TemporaryDirectory(dir=stage) as temp:
        folder = Path(temp)
        payload = folder / ARCHIVE
        with zipfile.ZipFile(archive) as bundle:
            expected = checked_profile(bundle)
            loader = bundle.read(LOADER)
            if hashlib.sha256(loader).hexdigest() != LOADER_HASH:
                raise ValueError("Wine loader mismatch")
            libraries = {}
            for name in expected.get("wine_arm64", {}):
                directory = WINE_ADDITIONS.get(name, "usr/lib/wine" if name == "wineserver64" else WINE_LIB)
                dst = stage / directory / name
                if dst.resolve() != stage.resolve() / directory / name or not dst.parent.is_dir():
                    raise ValueError(f"invalid Wine library destination: {name}")
                if name in WINE_ADDITIONS:
                    if os.path.lexists(dst):
                        raise ValueError(f"unexpected preexisting Wine library: {name}")
                elif not dst.is_file() or dst.stat().st_size > WINE_LIMIT or sha(dst) != WINE_ORIGINAL[name]:
                    raise ValueError(f"unexpected Debian Wine library: {name}")
                libraries[dst] = checked_library(name, bundle.read(name))
            if "arm64" in expected:
                apps = folder / "apps"
                for name, identity in expected["arm64"]["files"].items():
                    data = bundle.read("apps/" + name)
                    if app_data(name, data) != identity:
                        raise ValueError("changed ARM64 application file")
                    if (name in expected["arm64"]["entries"]
                            and windowed_pe(data) != (name in expected["arm64"]["gui"])):
                        raise ValueError("changed Windows application subsystem")
                    dst = apps / name
                    stage_parent(apps, dst)
                    with dst.open("xb") as stream:
                        stream.write(data)
                        os.fchmod(stream.fileno(), 0o444)
            diagnostic = expected.get("browser") == "chromium_snapshot"
            chrome = "browser" not in expected
            if chrome:
                with bundle.open(ARCHIVE) as source, payload.open("xb") as target:
                    shutil.copyfileobj(source, target)
                check_payload(payload)
            elif diagnostic:
                snapshot = folder / ENGINE
                with bundle.open(ENGINE) as source, snapshot.open("xb") as target:
                    shutil.copyfileobj(source, target)
                check_engine(snapshot)
                engine = folder / "chromium"
                with zipfile.ZipFile(snapshot) as files:
                    for name in ENGINE_FILES:
                        dst = engine / name
                        stage_parent(engine, dst)
                        with files.open("chrome-win/" + name) as source, dst.open("xb") as target:
                            shutil.copyfileobj(source, target)
                            os.fchmod(target.fileno(), 0o444)
        if chrome:
            tool = PROBE.read_bytes()
            runpy.run_path(str(Path(__file__).with_name("kagiroi_pkg_image.py")))["require_aarch64_elf"](tool, TOOL)
            if hashlib.sha256(tool).hexdigest() != expected["probe_sha256"]:
                raise ValueError("Chrome image reader changed during staging")
            subprocess.run(["bsdtar", "--no-same-permissions", "-xf", str(payload), "-C", str(folder)],
                           check=True, umask=0o022)
            app = folder / "Chrome-bin"
            if app.is_symlink() or not all((app / f).is_file() for f in
                                           ("chrome.exe", f"{VERSION}/chrome.dll", f"{VERSION}/chrome_elf.dll")):
                raise ValueError("missing Chrome ARM64 modules")
            for path in app.rglob("*"):
                if path.is_symlink() or not (path.is_dir() or path.is_file()):
                    raise ValueError("expected regular Chrome files")
                path.chmod(0o755 if path.is_dir() else 0o444)
            # With a drive-qualified image path Wine resolves the side-by-side
            # manifest. Keep the vendor's versioned path, with no shadow copy.
            if (app / "chrome_elf.dll").exists() or (app / "chrome.dll").exists():
                raise ValueError("ambiguous Chrome library")
            app.chmod(0o755)
        bench = BENCH_SOURCE.read_bytes()
        if hashlib.sha256(bench).hexdigest() != expected["sources"][str(BENCH_SOURCE.relative_to(ROOT))]:
            raise ValueError("benchmark changed during staging")
        if "x64" in expected:
            collection = expected["x64"]
            if x64_tools()["install"](stage, collection["label"]) != collection:
                raise ValueError("Windows console inputs changed during installation")
        for dst, data in libraries.items():
            # Replace only a verified package member in the private stage.
            # Do not write through hard links into the package cache.
            copy = folder / dst.name
            with copy.open("xb") as stream:
                stream.write(data)
                os.fchmod(stream.fileno(), 0o755)
            if dst.name in WINE_ADDITIONS:
                os.link(copy, dst)
            else:
                os.replace(copy, dst)
        commands = [(LOADER, loader), (COMMAND, launcher(chrome).encode())]
        if chrome:
            commands += [(TOOL, tool), (BENCH, bench)]
        for name, data in commands:
            dst = stage / name
            dst.parent.mkdir(parents=True, exist_ok=True)
            with dst.open("xb") as stream:
                stream.write(data)
                os.fchmod(stream.fileno(), 0o444 if name == BENCH else 0o755)
        for parent in (stage / "opt", (stage / TARGET).parent):
            if not parent.exists():
                parent.mkdir()
                parent.chmod(0o755)
        if diagnostic:
            engine.rename(stage / ENGINE_TARGET)
        elif chrome:
            app.rename(stage / TARGET)
        if "arm64" in expected:
            apps.rename(stage / ARM_DIR)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app-dir", type=Path, help="dedicated ARM64 application folder including DLLs and data")
    parser.add_argument("--entry", action="append", default=[], help="relative app.exe to register, repeatable")
    browser = parser.add_mutually_exclusive_group()
    browser.add_argument("--chrome-archive", type=Path)
    browser.add_argument("--chromium-archive", type=Path, help="pinned Chromium offline engine test")
    parser.add_argument("--wine-source", type=Path, required=True, help="Wine 8.0 loader source directory")
    wine = parser.add_mutually_exclusive_group(required=True)
    wine.add_argument("--wine-runtime", type=Path, help="Kagiroi ARM64 Wine 8.0 runtime directory")
    wine.add_argument("--reference-wine", action="store_true", help="diagnose unmodified Debian Wine")
    parser.add_argument("--zig", default="zig")
    parser.add_argument("--output", type=Path, default=BUNDLE)
    parser.add_argument("--x64-collection", help="local PE console label from kagiroi_x64_guest.py")
    args = parser.parse_args()
    if bool(args.entry) != bool(args.app_dir) or not (args.app_dir or args.chrome_archive or args.chromium_archive):
        parser.error("select --app-dir with --entry, or a browser archive")
    pack(args.chrome_archive, args.output, build_loader(args.wine_source, args.zig), args.x64_collection,
         args.wine_runtime, args.chromium_archive, args.app_dir, args.entry)
    print(f"{sha(args.output)}  {args.output}")
