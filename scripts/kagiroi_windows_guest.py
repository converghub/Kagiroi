# SPDX-License-Identifier: Apache-2.0
"""Build an opt-in Win32 userland bundle from pinned MIT sources and an optional local app."""

import argparse
import hashlib
import json
import os
import runpy
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tempfile
import zipfile
import urllib.request

BUNDLE = Path("dist/compat/windows-guest.zip")
SOURCES = Path(__file__).resolve().parents[1] / "libraryOS/windows_compat/runner"
BROWSER = "Browser86-d5ff8e77b9c37484c89ec5f36506ae7c7d6b4c65"
BROWSER_SHA256 = "07bfe038b77712aa5fec0e22fd2feed0650d3f14168c4b5da621a0a712612b06"
STB_SHA256 = "428cfe93520f2aed5e413a220b0db5bba5b17e2ebe5a64e4a8efa9eeeb67ec5f"
QUICKJS = "quickjs-2026-06-04"
QUICKJS_SHA256 = "b376e839b322978313d929fd20663b11ba58b75df5a46c126dd19ea2fa70ad2a"
FONT_SHA256 = "ab09667f530f01347f9aec09c1156d78bc4879301aa762ab4a3e96415946478e"
FALLBACK_FONT_SHA256 = (
    "5314f05d0031c6894e0024fcbe30f7c05547b4b3f470080898efd3dfe3a465b0"
)
FONT_NOTICE_SHA256 = "87d1b41d94b1ea31d9eacf415d2e851fa39c539d16baf55d46788d1b92e00438"
FONT_SOURCE = "https://raw.githubusercontent.com/hurss/fonts/3fc1181c6b4af095206068188c3ea966d6738add/"
DOWNLOADS = {
    "browser86": (
        "https://codeload.github.com/SamG-Coder/Browser86/tar.gz/"
        + BROWSER.removeprefix("Browser86-"),
        BROWSER_SHA256,
    ),
    "quickjs": ("https://bellard.org/quickjs/" + QUICKJS + ".tar.xz", QUICKJS_SHA256),
    "stb": (
        "https://raw.githubusercontent.com/nothings/stb/6b5799bae8a1fe3792691ef4b72ae26434c3e799/stb_truetype.h",
        STB_SHA256,
    ),
    "font": (FONT_SOURCE + "ttf/DOSGothic.ttf", FONT_SHA256),
    "fallback_font": (FONT_SOURCE + "ttf/DOSPilgi.ttf", FALLBACK_FONT_SHA256),
    "font_license": (FONT_SOURCE + "LICENSE.txt", FONT_NOTICE_SHA256),
}
BASE = "opt/kagiroi/windows/"
APP = BASE + "app/"
RECIPES = Path(__file__).resolve().parents[1] / "apps/jwcad"
CATALOG = "usr/share/kagiroi/pkg/catalog/jwcad/"
PKG_IMAGE_SOURCE = Path(__file__).with_name("kagiroi_pkg_image.py")
PKG_IMAGE = runpy.run_path(str(PKG_IMAGE_SOURCE))
PKG_FILES = PKG_IMAGE["FILES"]
PKG_CLI = "usr/bin/pkg"
RECIPE_FILES = ("prepare.py", "inno.py", "source.json", "kagiroi-package.toml", "licenses/inno-MIT")
PKG_TOOL = "usr/bin/kagiroi-pkg"
LAUNCHER = CATALOG + "jwcad"
TOOL_DIGESTS = CATALOG + "tools.json"
MANIFEST = BASE + "application.json"
RUNTIME = BASE + "runtime.json"
DESKTOP = "usr/share/applications/kagiroi-windows.desktop"
EXECUTABLES = {"usr/bin/winrun"}
LICENSES = {
    BASE + "licenses/" + name
    for name in [
        "Browser86-MIT",
        "QuickJS-MIT",
        "Kagiroi-Winrun-MIT",
        "stb_truetype-MIT",
        "DOS-fonts-MIT",
        "iconv-lite-MIT",
    ]
}
JS_FILES = (
    "driver.js",
    "image-loader.js",
    "catalog-store.js",
    "native-cpu.js",
    "heap.js",
    "code-page.js",
    "process-parameters.js",
    "shiftjis-table.js",
    "progress.js",
    "compat.js",
    "display.js",
    "font-api.js",
    "menu-view.js",
    "file-support.js",
    "documents.js",
    "bitmaps.js",
    "status-bar.js",
    "toolbar.js",
    "gdi-mapping.js",
    "device-contexts.js",
    "standard-controls.js",
    "dialogs.js",
    "combobox.js",
    "x87.js",
    "clipboard.js",
    "fiber-storage.js",
    "format.js",
)
REQUIRED = (
    EXECUTABLES
    | LICENSES
    | {
        MANIFEST,
        RUNTIME,
        DESKTOP,
        BASE + "fonts/DOSGothic.ttf",
        BASE + "fonts/DOSPilgi.ttf",
        BASE + "runtime/process.js",
        BASE + "runtime/cpu.js",
        *(BASE + name for name in JS_FILES),
    }
)
# Bound the local import so the native engine and the virtual process can both hold the selected files.
MAX_APP_BYTES = 64 * 1024 * 1024
JS_ENGINE = (
    "quickjs.c",
    "quickjs-libc.c",
    "dtoa.c",
    "libregexp.c",
    "libunicode.c",
    "cutils.c",
)


def digest(path):
    with path.open("rb") as src:
        sha = hashlib.sha256()
        for chunk in iter(lambda: src.read(1024 * 1024), b""):
            sha.update(chunk)
        return sha.hexdigest()


def relative_name(name):
    if (
        not name
        or any(p in {"", ".", ".."} for p in name.split("/"))
        or any(c in "\\:" or ord(c) < 32 or ord(c) == 127 for c in name)
    ):
        raise ValueError(f"invalid package member: {name!r}")
    return name


def runtime_inputs():
    files = ("engine.c", "fonts.c", "wayland.c", "documents.c", "native-cpu.c", "native-ops.h", "translate.py", "LICENSE", "licenses/iconv-lite-MIT", *JS_FILES)
    return {
        "schema": "kagiroi.windows.userland_inputs.v1",
        "upstream": {name: sha for name, (_, sha) in DOWNLOADS.items()},
        "sources": {name: digest(SOURCES / name) for name in files},
        "builder": digest(Path(__file__)),
        "package_cli": {name: digest(source) for name, (source, _) in PKG_FILES.items()},
        "package_cli_builder": digest(PKG_IMAGE_SOURCE),
        "source_catalog": {name: digest(RECIPES / name) for name in (*RECIPE_FILES, "launch.c")},
    }


def application_files(directory):
    for path in sorted(directory.rglob("*")):
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            continue
        if not stat.S_ISREG(mode):
            raise ValueError(
                f"select regular application files only: {path.relative_to(directory)}"
            )
        yield relative_name(path.relative_to(directory).as_posix()), path


def checked_archive(path, expected, private_copy):
    shutil.copyfile(path, private_copy)
    if digest(private_copy) != expected:
        raise ValueError(f"upstream source digest mismatch: {path.name}")
    return tarfile.open(private_copy)


def build_engine(quickjs, target, cc, *, guest, executable=None):
    runpy.run_path(str(SOURCES / "translate.py"))["generate"](executable, quickjs / "pe-blocks.inc")
    command = [cc, "cc", "-target", "aarch64-linux-gnu.2.36"] if guest else [cc]
    command += [
        "-O2",
        "-D_GNU_SOURCE",
        '-DCONFIG_VERSION="2026-06-04"',
        "-I",
        str(quickjs),
        *(
            str(SOURCES / n)
            for n in ("engine.c", "fonts.c", "wayland.c", "documents.c", "native-cpu.c")
        ),
        *(str(quickjs / name) for name in JS_ENGINE),
        "-o",
        str(target),
        "-lm",
        "-lpthread",
    ]
    if guest:
        command.append("-ldl")
    else:
        command.append("-DWINRUN_HOST_DIAGNOSTIC")
    subprocess.run(command, check=True)


def add_runtime(bundle, temp, browser_src):
    """Share the pinned PE parser, CPU and ABI fixes across both launchers."""
    with checked_archive(browser_src, BROWSER_SHA256, temp / "browser-src") as upstream:
        for member in upstream:
            rel = member.name.partition("/")[2]
            if (
                member.isfile()
                and rel.startswith("src/runtime/")
                and rel.endswith(".js")
            ):
                source = upstream.extractfile(member).read()
                if rel == "src/runtime/pe.js":
                    # Keep one parser for inspection and execution. The loader checks
                    # the selected EXE before mapping and retains its normal DLL checks.
                    for previous, updated in [
                        (b"const image=new PEImage(this.vfs.readFile(path),path);image.validateRunnable();",
                         b"const image=new PEImage(this.vfs.readFile(path),path);validateImage(image,main);"),
                        (b"permissions.set(page,[...new Set(old+perm)].join(''));",
                         b"permissions.set(page,!old||old===perm?perm:[...new Set(old+perm)].join(''));"),
                        (b"this.m.protect(base,size,'');for(const [page,perm]of permissions)this.m.protect(page*4096,4096,perm);",
                         b"protectImage(this.m,base,size,permissions);"),
                    ]:
                        if source.count(previous) != 1:
                            raise ValueError("unexpected pinned Browser86 image loader")
                        source = source.replace(previous, updated)
                    source = b"import {validateImage, protectImage} from '../image-loader.js';\n" + source
                if rel == "src/runtime/vfs.js":
                    previous = b"e.directory?this.mkdir(p):this.writeFile(p,e.data);const node=this.get(p);"
                    if source.count(previous) != 1:
                        raise ValueError("unexpected pinned Browser86 VFS entry initialization")
                    source = (b"import {addPackageFile} from '../catalog-store.js';\n" + source.replace(
                        previous, b"e.directory?this.mkdir(p):e.openBytes?addPackageFile(this,p,e):this.writeFile(p,e.data);const node=this.get(p);"))
                if rel == "src/runtime/gui.js":
                    # The CBT creation hook runs after allocating the HWND and
                    # CREATESTRUCT, before the guest's possibly subclassed WndProc.
                    previous = b"import {paintControl} from './control-paint.js';"
                    if source.count(previous) != 1:
                        raise ValueError(
                            "unexpected pinned Browser86 standard controls"
                        )
                    source = source.replace(
                        previous,
                        b"import {paintControl} from '../standard-controls.js';",
                    )
                    lines = source.splitlines(keepends=True)
                    indices = [
                        i
                        for i, line in enumerate(lines)
                        if line.lstrip().startswith(
                            b"if(!w.proc)return finish();return p.call(w.proc,[hwnd,0x81,0,cs],"
                        )
                    ]
                    if len(indices) != 1 or not lines[indices[0]].rstrip().endswith(
                        b";});"
                    ):
                        raise ValueError(
                            "unexpected pinned Browser86 CreateWindowEx implementation"
                        )
                    i = indices[0]
                    body = lines[i].strip()[:-3]
                    lines[i] = (
                        b"        return this.beforeWindowCreate(w,cs,()=>{"
                        + body
                        + b"},reject);});\n"
                    )
                    source = b"".join(lines)
                if rel == "src/runtime/memory.js":
                    # A fault can have cached a missing page immediately before
                    # VirtualAlloc makes the same address valid again.
                    before = b"this.allocated+=(end-start)*PAGE;return address>>>0;"
                    if source.count(before) != 1:
                        raise ValueError("unexpected pinned Browser86 mapping implementation")
                    source = source.replace(before, b"this.allocated+=(end-start)*PAGE;this.cacheId=-1;return address>>>0;")
                    # All ANSI APIs share a process codec. Byte counts and heap
                    # capacity still refer to the encoded string, including DBCS.
                    for before, after in [
                        (b"export function ansiDecode(bytes)", b"function decodeLatin(bytes)"),
                        (b"export function ansiEncode(s)", b"function encodeLatin(s)"),
                        (b"export class Memory {", b"export let ansiDecode=decodeLatin,ansiEncode=encodeLatin;\nexport function selectAnsiCodec(decode,encode){ansiDecode=decode||decodeLatin;ansiEncode=encode||encodeLatin;}\nexport class Memory {"),
                        (b"this.alloc((s.length+1)*(wide?2:1))", b"this.alloc(wide?(s.length+1)*2:ansiEncode(s).length+1)"),
                    ]:
                        if source.count(before) != 1:
                            raise ValueError("unexpected pinned Browser86 ANSI memory layout")
                        source = source.replace(before, after)
                if rel in ("src/runtime/sbcs.js", "src/runtime/utf8.js"):
                    # NUL-terminated input is measured in bytes for every code page.
                    before = b"if(count<0)count=m.cstr(src).length+1;"
                    if source.count(before) != 1:
                        raise ValueError("unexpected pinned Browser86 code page length handling")
                    source = source.replace(before, b"if(count<0)count=terminatedBytes(m,src);")
                    source = b"import {terminatedBytes} from '../code-page.js';\n" + source
                if rel == "src/runtime/menus.js":
                    for item in (b"item", b"i"):
                        expression = b"label(" + item + b".text)"
                        before = expression + b".length*7"
                        if source.count(before) != 1:
                            raise ValueError("unexpected pinned Browser86 menu layout")
                        source = source.replace(
                            before, b"gui.menuTextWidth(" + expression + b")"
                        )
                    for before, after in [
                        (b"item.flags&0x800?6:22", b"isMenuSeparator(item)?7:22"),
                        (b"if(item.flags&0x803)", b"if(isMenuSeparator(item)||(item.flags&3))"),
                    ]:
                        if source.count(before) != 1:
                            raise ValueError("unexpected pinned Browser86 separator handling")
                        source = source.replace(before, after)
                    lines = source.splitlines(keepends=True)
                    paint = [i for i, line in enumerate(lines) if line.lstrip().startswith(b"gui.paintMenu=")]
                    if len(paint) != 1:
                        raise ValueError("unexpected pinned Browser86 menu painter")
                    lines[paint[0]] = b"  gui.paintMenu=w=>paintMenu(gui,w,layout(w),label);\n"
                    source = b"import {isMenuSeparator,paintMenu} from '../menu-view.js';\n" + b"".join(lines)
                if rel == "src/runtime/process.js":
                    # The native launcher already yields after a bounded instruction batch.
                    # Collect the detailed call history only for an explicitly traced run.
                    for before, after in [
                        (
                            b"if((i&255)===255&&performance.now()>=end)",
                            b"if(milliseconds!==Infinity&&(i&255)===255&&performance.now()>=end)",
                        ),
                        # Read the full frame in order before the API is counted or
                        # entered. Each callback owns its array. Keep Array.from's
                        # length coercion outside the usual fixed-size signatures.
                        (
                            b"args=Array.from({length:api.argc},(_,i)=>this.memory.u32(sp+4+i*4));",
                            b"argc=api.argc;\n"
                            b"    let args;\n"
                            b"    if ((argc>>>0)===argc && argc<=32) {\n"
                            b"      args=new Array(argc);\n"
                            b"      for(let i=0;i<argc;i++) args[i]=this.memory.u32(sp+4+i*4);\n"
                            b"    } else args=Array.from({length:argc},(_,i)=>this.memory.u32(sp+4+i*4));\n    ",
                        ),
                        (
                            b"this.callTrace.push({api:this.lastApi",
                            b"if(this.traceCalls)this.callTrace.push({api:this.lastApi",
                        ),
                    ]:
                        if source.count(before) != 1:
                            raise ValueError("unexpected pinned Browser86 dispatch")
                        source = source.replace(before, after)
                bundle.writestr(BASE + relative_name(rel.removeprefix("src/")), source)
        bundle.writestr(
            BASE + "licenses/Browser86-MIT",
            upstream.extractfile(BROWSER + "/LICENSE").read(),
        )


def browser_runtime(destination, browser_src):
    """Only static ES modules from the pinned archive and the checked-out libOS.

    Never mount a guest application's own files at a module URL.
    """
    destination.mkdir()

    class Modules:
        def writestr(self, path, source):
            name = relative_name(path.removeprefix(BASE))
            if not (name.startswith("runtime/") and name.endswith(".js")
                    or name == "licenses/Browser86-MIT"):
                raise ValueError("unexpected browser runtime path")
            target = destination / name
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as f:
                f.write(source)

    with tempfile.TemporaryDirectory(dir=destination.parent) as temp:
        add_runtime(Modules(), Path(temp), browser_src)
    for name in JS_FILES:
        if name not in {"driver.js", "native-cpu.js", "progress.js", "documents.js"}:
            shutil.copyfile(SOURCES / name, destination / name)
    for src, name in [("LICENSE", "Kagiroi-Winrun-MIT"), ("licenses/iconv-lite-MIT", "iconv-lite-MIT")]:
        shutil.copyfile(SOURCES / src, destination / "licenses" / name)
    return {"profile": "pe32-console-v1", "upstream_sha256": BROWSER_SHA256}


def add_engines(bundle, temp, browser_src, quickjs_src, stb, compiler, executable):
    add_runtime(bundle, temp, browser_src)
    qsrc = temp / "quickjs"
    qsrc.mkdir()
    with checked_archive(quickjs_src, QUICKJS_SHA256, temp / "quickjs-src") as upstream:
        for member in upstream:
            rel = member.name.partition("/")[2]
            if (
                member.isfile()
                and "/" not in rel
                and (rel.endswith(".h") or rel in JS_ENGINE)
            ):
                (qsrc / relative_name(rel)).write_bytes(
                    upstream.extractfile(member).read()
                )
        bundle.writestr(
            BASE + "licenses/QuickJS-MIT",
            upstream.extractfile(QUICKJS + "/LICENSE").read(),
        )
    header = qsrc / "stb_truetype.h"
    shutil.copyfile(stb, header)
    if digest(header) != STB_SHA256:
        raise ValueError("stb_truetype source digest mismatch")
    notice = (
        header.read_text()
        .split("ALTERNATIVE A - MIT License", 1)[1]
        .split("ALTERNATIVE B", 1)[0]
    )
    bundle.writestr(BASE + "licenses/stb_truetype-MIT", "MIT License\n" + notice)
    build_engine(qsrc, temp / "engine", compiler, guest=True, executable=executable)
    bundle.write(temp / "engine", "usr/bin/winrun")
    bundle.write(SOURCES / "LICENSE", BASE + "licenses/Kagiroi-Winrun-MIT")
    bundle.write(SOURCES / "licenses/iconv-lite-MIT", BASE + "licenses/iconv-lite-MIT")
    for name in JS_FILES:
        bundle.write(SOURCES / name, BASE + name)


def add_application(bundle, directory, entry, title):
    relative_name(entry)
    if (
        not title.strip()
        or title != title.strip()
        or any(ord(c) < 32 or c == "\\" for c in title)
    ):
        raise ValueError("invalid desktop application name")
    images, files, hashes, names = {}, {}, {}, set()
    total = 0
    for name, path in application_files(directory):
        if name.casefold() in names:
            raise ValueError(f"case-insensitive Windows name collision: {name}")
        names.add(name.casefold())
        with path.open("rb") as source, bundle.open(APP + name, "w") as dest:
            sha = hashlib.sha256()
            size = 0
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                size += len(chunk)
                total += len(chunk)
                if total > MAX_APP_BYTES:
                    raise ValueError(
                        "selected application exceeds the 64 MiB VFS input budget"
                    )
                dest.write(chunk)
                sha.update(chunk)
        files[name] = size
        hashes[name] = sha.hexdigest()
        if name == entry or name.lower().endswith(".exe"):
            images[name] = sha.hexdigest()
    if entry not in images:
        raise ValueError(
            "default executable missing from the selected application directory"
        )
    manifest = {
        "schema": "kagiroi.windows.application.v1",
        "entry": entry,
        "files": files,
        "hashes": hashes,
        "images": images,
    }
    bundle.writestr(MANIFEST, json.dumps(manifest, ensure_ascii=False, sort_keys=True))
    bundle.writestr(
        DESKTOP,
        f"[Desktop Entry]\nType=Application\nName={title}\nExec=winrun\nTerminal=false\n",
    )


require_aarch64_elf = PKG_IMAGE["require_aarch64_elf"]


def add_catalogue(bundle, temp, compiler, manager):
    manager = manager or Path("out/cargo/aarch64-unknown-linux-musl/release/kagiroi-pkg")
    if not manager.is_file():
        raise ValueError("build the guest kagiroi-pkg on the package-manager branch or supply --pkg-manager")
    launcher = temp / "jwcad"
    subprocess.run([compiler, "cc", "-target", "aarch64-linux-musl", "-Os", "-s", "-static",
                    RECIPES / "launch.c", "-o", launcher], check=True)
    hashes = {}
    for path, name in ((manager, PKG_TOOL), (launcher, LAUNCHER)):
        data = path.read_bytes()
        require_aarch64_elf(data, name)
        hashes[name] = hashlib.sha256(data).hexdigest()
        bundle.writestr(name, data)
    for name, (source, _) in PKG_FILES.items():
        bundle.write(source, name)
    bundle.writestr(TOOL_DIGESTS, json.dumps(hashes, sort_keys=True))
    for name in RECIPE_FILES:
        bundle.write(RECIPES / name, CATALOG + name)
    bundle.writestr(DESKTOP, "[Desktop Entry]\nType=Application\nName=Windows\nExec=winrun\nTerminal=false\n")


def pack(
    browser,
    quickjs,
    stb,
    font,
    fallback_font,
    font_notice,
    application,
    entry,
    title,
    output,
    cc,
    *,
    manager=None,
):
    if application is not None:
        application = application.resolve(strict=True)
        if output.resolve().is_relative_to(application):
            raise ValueError("output must be outside the application directory")
    elif entry is not None or title is not None:
        raise ValueError("runtime-only bundles cannot select an application")
    output.parent.mkdir(parents=True, exist_ok=True)
    if output.exists():
        raise FileExistsError(output)
    with tempfile.TemporaryDirectory(dir=output.parent) as work:
        temp = Path(work)
        target = temp / "bundle.zip"
        inputs = runtime_inputs()
        with zipfile.ZipFile(
            target, "x", compression=zipfile.ZIP_DEFLATED, compresslevel=1
        ) as bundle:
            executable = None
            if application is None:
                add_catalogue(bundle, temp, cc, manager)
            else:
                add_application(bundle, application, entry, title)
                executable = bundle.read(APP + entry)
            add_engines(bundle, temp, browser, quickjs, stb, cc, executable)
            for source, destination, sha in [
                (font, BASE + "fonts/DOSGothic.ttf", FONT_SHA256),
                (fallback_font, BASE + "fonts/DOSPilgi.ttf", FALLBACK_FONT_SHA256),
                (font_notice, BASE + "licenses/DOS-fonts-MIT", FONT_NOTICE_SHA256),
            ]:
                data = source.read_bytes()
                if hashlib.sha256(data).hexdigest() != sha:
                    raise ValueError(f"font input digest mismatch: {destination}")
                bundle.writestr(destination, data)
            if inputs != runtime_inputs():
                raise ValueError("Windows runtime sources changed during compilation")
            bundle.writestr(RUNTIME, json.dumps(inputs, sort_keys=True))
        with zipfile.ZipFile(target) as bundle:
            members(bundle)
        os.link(target, output)


def members(bundle):
    entries = bundle.infolist()
    runtime_only = CATALOG + "source.json" in bundle.namelist()
    required = REQUIRED
    if runtime_only:
        required = (REQUIRED - {MANIFEST}) | {PKG_TOOL, LAUNCHER, TOOL_DIGESTS, *PKG_FILES}
        required.update(CATALOG + n for n in RECIPE_FILES)
    names = set()
    size = 0
    for info in entries:
        name = relative_name(info.filename)
        kind = stat.S_IFMT(info.external_attr >> 16)
        if (
            kind not in (0, stat.S_IFREG)
            or name in names
            or not (
                name in required
                or (not runtime_only and name.startswith(APP))
                or (name.startswith(BASE + "runtime/") and name.endswith(".js"))
            )
        ):
            raise ValueError(f"unexpected or duplicate Windows bundle member: {name!r}")
        names.add(name)
        size += info.file_size
    if size > MAX_APP_BYTES + 32 * 1024 * 1024 or not required <= names:
        raise ValueError(
            f"incomplete or oversized Windows bundle; missing {sorted(required - names)}"
        )
    if json.loads(bundle.read(RUNTIME)) != runtime_inputs():
        raise ValueError("Windows runtime sources changed; rebuild the bundle")
    if runtime_only:
        for member, (source, _) in PKG_FILES.items():
            if hashlib.sha256(bundle.read(member)).hexdigest() != digest(source):
                raise ValueError(f"package catalogue CLI input mismatch: {member}")
        tools = json.loads(bundle.read(TOOL_DIGESTS))
        for name in (PKG_TOOL, LAUNCHER):
            data = bundle.read(name)
            require_aarch64_elf(data, name)
            if hashlib.sha256(data).hexdigest() != tools.get(name):
                raise ValueError(f"catalogue tool digest mismatch: {name}")
        for name in RECIPE_FILES:
            if hashlib.sha256(bundle.read(CATALOG + name)).hexdigest() != digest(RECIPES / name):
                raise ValueError(f"Windows source catalogue mismatch: {name}")
        return entries
    manifest = json.loads(bundle.read(MANIFEST))
    files = {
        e.filename[len(APP) :]: e.file_size
        for e in entries
        if e.filename.startswith(APP)
    }
    images, hashes = manifest.get("images"), manifest.get("hashes")
    if (
        manifest.get("schema") != "kagiroi.windows.application.v1"
        or manifest.get("files") != files
        or not isinstance(images, dict)
        or not isinstance(hashes, dict)
        or manifest.get("entry") not in images
        or not images.keys() <= files.keys()
        or hashes.keys() != files.keys()
        or len({n.casefold() for n in files}) != len(files)
        or any(hashes[n] != sha for n, sha in images.items())
    ):
        raise ValueError("invalid Windows application manifest")
    return entries


def arm64_profile(archive):
    with zipfile.ZipFile(archive) as bundle:
        if "arm64-chrome.json" in bundle.namelist():
            return runpy.run_path(str(Path(__file__).with_name("kagiroi_windows_chrome.py")))
    return None


def bundle_inputs(archive):
    profile = arm64_profile(archive)
    return profile["bundle_inputs"](archive) if profile else runtime_inputs()


def install(stage, archive):
    profile = arm64_profile(archive)
    if profile:
        return profile["install"](stage, archive)
    with zipfile.ZipFile(archive) as bundle:
        for info in members(bundle):
            target = stage / info.filename
            if (
                target.parent.resolve() != stage.resolve() / Path(info.filename).parent
                or target.exists()
                or target.is_symlink()
            ):
                raise ValueError(f"occupied or symlinked destination: {info.filename}")
        # Verify app bytes before publishing any of its runtime or files to the stage.
        hashes = json.loads(bundle.read(MANIFEST))["hashes"] if MANIFEST in bundle.namelist() else {}
        for name, expected in hashes.items():
            with bundle.open(APP + name) as src:
                sha = hashlib.sha256()
                for chunk in iter(lambda: src.read(1024 * 1024), b""):
                    sha.update(chunk)
            if sha.hexdigest() != expected:
                raise ValueError(f"application digest mismatch: {name}")
        for info in bundle.infolist():
            target = stage / info.filename
            target.parent.mkdir(parents=True, exist_ok=True)
            with bundle.open(info) as src, target.open("xb") as dest:
                shutil.copyfileobj(src, dest)
            target.chmod(0o755 if info.filename in EXECUTABLES | {PKG_TOOL, LAUNCHER, PKG_CLI} else 0o644)


def source_input(name, explicit):
    if explicit:
        return explicit
    url, expected = DOWNLOADS[name]
    directory = Path("dist/compat/windows-source-cache")
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / expected
    if not target.exists():
        with tempfile.TemporaryDirectory(dir=directory) as temp:
            copy = Path(temp) / "source"
            with (
                urllib.request.urlopen(url, timeout=60) as remote,
                copy.open("xb") as local,
            ):
                shutil.copyfileobj(remote, local)
            if digest(copy) != expected:
                raise ValueError(f"{name}: upstream source digest mismatch")
            try:
                os.link(copy, target)
            except FileExistsError:
                pass
    if digest(target) != expected:
        raise ValueError(f"{name}: cached source digest mismatch")
    return target


if __name__ == "__main__":
    import sys

    if sys.argv[1:] == ["--inputs"]:
        print(json.dumps(bundle_inputs(BUNDLE) if BUNDLE.is_file() else runtime_inputs(), sort_keys=True))
        raise SystemExit(0)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--browser86", type=Path, help="pinned Browser86 source archive"
    )
    parser.add_argument("--quickjs", type=Path, help="QuickJS 2026-06-04 source tar.xz")
    parser.add_argument(
        "--zig", default="zig", help="Zig cross compiler for AArch64 Linux"
    )
    parser.add_argument("--stb", type=Path, help="pinned stb_truetype.h (MIT option)")
    parser.add_argument(
        "--fallback-font",
        type=Path,
        help="unmodified MIT DOSPilgi.ttf for missing glyphs",
    )
    parser.add_argument("--font", type=Path, help="unmodified MIT DOSGothic.ttf")
    parser.add_argument(
        "--font-license", type=Path, help="original DOSGothic license notice"
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--runtime-only", action="store_true", help="ship the engine and source recipes only")
    mode.add_argument(
        "--app-dir",
        type=Path,
        help="only this application's selected files",
    )
    parser.add_argument(
        "--entry", help="executable path relative to --app-dir"
    )
    parser.add_argument("--name", help="name offered by Dawn")
    parser.add_argument("--output", type=Path, default=BUNDLE)
    parser.add_argument("--pkg-manager", type=Path,
                        help="guest AArch64 kagiroi-pkg from the package-manager build")
    args = parser.parse_args()
    if args.app_dir and not (args.entry and args.name):
        parser.error("--app-dir requires --entry and --name")
    if args.runtime_only and (args.entry or args.name):
        parser.error("--runtime-only takes no application name or entry")
    inputs = [source_input(name, getattr(args, name)) for name in DOWNLOADS]
    pack(*inputs, args.app_dir, args.entry, args.name, args.output, args.zig, manager=args.pkg_manager)
    print(f"{digest(args.output)}  {args.output}")
