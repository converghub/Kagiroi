# SPDX-License-Identifier: Apache-2.0
"""Prepare and verify a named, offline x86-64 console for the Dawn desktop.

The host only packages data. The only installed executable is this checkout's
AArch64 interpreter. The selected foreign files are never host commands.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import sys


ROOT = Path(__file__).resolve().parents[1]
STORE = ROOT / "out/compat/x64-guest"
RUNNER = ROOT / "out/cargo/aarch64-unknown-linux-musl/release/kapp"
ADAPTER = ROOT / "web/dawn-wasm/x64/prepare.py"
PKG = ROOT / "scripts/kagiroi_pkg_image.py"
SCHEMA = "kagiroi.dawn.x64_guest.v1"
DATA = "usr/share/kagiroi/x64/"
MIB = 1024 * 1024


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(ok, message):
    if not ok:
        raise ValueError(message)


def directory(label):
    require(isinstance(label, str) and re.fullmatch(r"[a-z0-9][a-z0-9_-]{0,31}", label),
            "use a short lowercase x64 guest label")
    path = STORE / label
    require(path.resolve() == path, "unexpected x64 guest storage location")
    return path


def read(path, maximum, base=None, *, allow_empty=False):
    minimum = 0 if allow_empty else 1
    if base is not None:
        require(path.resolve() == base.resolve() / path.relative_to(base), "unexpected link in guest inputs")
    require(not path.is_symlink() and path.is_file() and minimum <= path.stat().st_size <= maximum,
            f"expected a regular file up to {maximum} bytes: {path.name}")
    with path.open("rb") as stream:
        data = stream.read(maximum + 1)
    require(minimum <= len(data) <= maximum, "file size changed")
    return data


def app_kind(data, library=False):
    if (len(data) >= 64 and data[:7] == b"\x7fELF\x02\x01\x01"
            and int.from_bytes(data[16:18], "little") in (2, 3)
            and data[18:20] == b"\x3e\x00"):
        if library:
            require(data[16:18] == b"\x03\x00", "shared object requires ET_DYN")
            return "SO"
        return "ELF64"
    if len(data) >= 64 and data[:2] == b"MZ":
        pe = int.from_bytes(data[60:64], "little")
        if (64 <= pe <= len(data) - 94 and data[pe:pe+6] == b"PE\0\0\x64\x86"
                and data[pe+24:pe+26] == b"\x0b\x02"):
            require(bool(data[pe+23] & 0x20) == library, "choose --lib for DLLs and --app for programs")
            if library:
                return "DLL"
            require(data[pe+92:pe+94] == b"\x03\x00", "expected a console program")
            return "PE32+"
    raise ValueError("expected an x86-64 ELF64 or PE32+ console file")


def applications(pairs, libraries, base=None):
    result = {}
    used = {"index.txt"}
    total = 0
    require(len(libraries) <= 32, "too many x64 libraries")
    for name, source in pairs:
        require(isinstance(name, str) and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,127}", name)
                and (name in libraries or len(name) <= 40) and name.lower() not in used
                and len(result) < 32 + len(libraries), "invalid or duplicate application name")
        used.add(name.lower())
        data = read(source, 32 * MIB, base)
        total += len(data)
        require(total <= 64 * MIB, "x64 guest applications exceed 64 MiB")
        if app_kind(data, name in libraries) == "DLL":
            require(name.lower().endswith(".dll"), "expected a DLL basename")
        result[name] = data
    return dict(sorted(result.items()))


def snapshots(pairs, apps, base=None):
    # These names appear in the guest command index. A file may have the
    # same name as a program, but can never replace one or become a command.
    result = {}
    used = set()
    remaining = min(4 * MIB, 64 * MIB - sum(map(len, apps.values())))
    reserved = any(name.lower() == "inputs" for name in apps)
    for name, source in pairs:
        require(not reserved and isinstance(name, str)
                and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,127}", name)
                and name.lower() not in used and len(used) < 16, "invalid or duplicate input name")
        used.add(name.lower())
        data = read(source, min(MIB, remaining), base, allow_empty=True)
        remaining -= len(data)
        result[name] = data
    return dict(sorted(result.items()))


def receipt(notices):
    identity = runpy.run_path(str(ADAPTER))["identity"]()
    return {**identity, "notices": sha(notices)}


def describe(label, sources, runner, apps, libraries, samples):
    runpy.run_path(str(PKG))["require_aarch64_elf"](runner, "kapp")
    marker = sha(json.dumps(sources, sort_keys=True).encode())
    require(b"Kagiroi/Dawn/x64/1/" + marker.encode() in runner,
            "rebuild the AArch64 kapp for these sources and notices")
    manifest = {
        "schema": SCHEMA, "label": label, "source_sha256": marker,
        "runner_sha256": sha(runner), "notices_sha256": sources["notices"],
        "apps": {name: {"sha256": sha(data), "size": len(data), "format": app_kind(data, name in libraries)}
                 for name, data in apps.items()},
    }
    if samples:
        manifest["inputs"] = {name: {"sha256": sha(data), "size": len(data)}
                              for name, data in samples.items()}
    return manifest


def write(path, content, mode=0o444):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as target:
        target.write(content)
    path.chmod(mode)


def pack(label, prepared, files, dependencies=(), selections=()):
    dest = directory(label)
    require(not dest.exists(), "choose a new x64 guest label")
    notices = read(prepared / "NOTICES.txt", MIB, prepared)
    sources = receipt(notices)
    require(json.loads(read(prepared / "inputs.json", 65536, prepared)) == sources,
            "prepare x86-64 sources again")
    pairs = []
    libraries = set()
    for group, library in ((files, False), (dependencies, True)):
        for item in group:
            name, sep, path = item.partition("=")
            require(sep and path, "expected --app or --lib NAME=PATH")
            pairs.append((name, Path(path)))
            if library:
                libraries.add(name)
    apps = applications(pairs, libraries)
    chosen = []
    for item in selections:
        name, sep, path = item.partition("=")
        require(sep and path, "expected --file NAME=PATH")
        chosen.append((name, Path(path)))
    samples = snapshots(chosen, apps)
    manifest = describe(label, sources, read(RUNNER, 16 * MIB, ROOT), apps, libraries, samples)
    # Create a fresh label only. Writing the manifest last leaves an
    # interrupted pack unusable even when the program list is empty.
    dest.mkdir(parents=True, mode=0o700)
    write(dest / "NOTICES.txt", notices)
    for name, data in apps.items():
        write(dest / "apps" / name, data)
    for name, data in samples.items():
        write(dest / "inputs" / name, data)
    write(dest / "manifest.json", json.dumps(manifest, sort_keys=True, indent=2).encode() + b"\n")
    return inputs(label)


def verified(label):
    dest = directory(label)
    manifest = json.loads(read(dest / "manifest.json", 65536, dest))
    require(isinstance(manifest, dict) and isinstance(manifest.get("apps"), dict), "invalid x64 manifest")
    notices = read(dest / "NOTICES.txt", MIB, dest)
    libraries = {name for name, entry in manifest["apps"].items()
                 if isinstance(entry, dict) and entry.get("format") in ("DLL", "SO")}
    apps = applications(((name, dest / "apps" / name) for name in manifest["apps"]), libraries, dest)
    names = manifest.get("inputs", {})
    require(isinstance(names, dict), "invalid x64 input list")
    samples = snapshots(((name, dest / "inputs" / name) for name in names), apps, dest)
    runner = read(RUNNER, 16 * MIB, ROOT)
    expected = describe(label, receipt(notices), runner, apps, libraries, samples)
    require(json.dumps(expected, sort_keys=True) == json.dumps(manifest, sort_keys=True),
            "x64 guest inputs changed, prepare a fresh label")
    stamp = {**expected, "installer_sha256": sha(Path(__file__).read_bytes()), "elf_check_sha256": sha(PKG.read_bytes())}
    if any(item["format"] == "PE32+" for item in stamp["apps"].values()):
        stamp["wsk_sha256"] = sha(Path(__file__).with_name("kagiroi_wsk.py").read_bytes())
    return stamp, runner, notices, apps, samples


def inputs(label):
    return verified(label)[0]


def install(stage, label):
    stamp, runner, notices, apps, samples = verified(label)
    def usage(name, item):
        kind = item["format"]
        example = f"--lib {name}" if kind in ("DLL", "SO") else f"run kapp {name} --text hello"
        return f"\n  {kind:<5}   {example}"
    index = "".join(usage(name, item) for name, item in stamp["apps"].items())
    for name in samples:
        flag = "--ctype" if name == "LC_CTYPE" else "--file"
        index += f"\n  input   {flag} /{DATA}inputs/{name}"
    files = {
        "usr/local/bin/kapp": (runner, 0o755),
        "usr/share/doc/kapp/copyright": (notices, 0o444),
        DATA + "index.txt": ((index + "\n").encode(), 0o444),
        **{DATA + name: (data, 0o444) for name, data in apps.items()},
        **{DATA + "inputs/" + name: (data, 0o444) for name, data in samples.items()},
    }
    for name in files:
        path = stage / name
        require(not path.is_symlink() and not path.exists() and path.resolve() == stage.resolve() / name,
                "unexpected guest entry: " + name)
        for parent in path.parents:
            if parent == stage:
                break
            require(not parent.exists() or parent.is_dir(), "non-directory in guest destination")
    for name, (data, mode) in files.items():
        write(stage / name, data, mode)
    return stamp


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    create = commands.add_parser("pack")
    create.add_argument("label")
    create.add_argument("--prepared", required=True, type=Path)
    create.add_argument("--app", action="append", default=[], metavar="NAME=PATH")
    create.add_argument("--lib", action="append", default=[], metavar="NAME=PATH")
    create.add_argument("--file", action="append", default=[], metavar="NAME=PATH",
                        help="install one read-only input, still selected explicitly at run time")
    commands.add_parser("inputs").add_argument("label")
    args = parser.parse_args()
    try:
        result = pack(args.label, args.prepared, args.app, args.lib, args.file) if args.action == "pack" else inputs(args.label)
    except (OSError, ValueError, RuntimeError) as error:
        print("x64 guest:", error, file=sys.stderr)
        return 1
    print(json.dumps(result, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
