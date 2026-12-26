#!/usr/bin/env python3
import argparse
import ast
import bz2
from contextlib import contextmanager
import gzip
import hashlib
import io
import json
import os
import re
import runpy
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from pathlib import Path, PurePosixPath
from urllib.parse import urlparse
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
DISTRIBUTION = runpy.run_path(str(Path(__file__).with_name("kagiroi_distribution_inputs.py")))
DEFAULT_RELEASE = "bookworm"
DEFAULT_ARCH = "arm64"
DEFAULT_OUT = Path("dist/compat/rootfs.cpio")
DEFAULT_STAGE = Path("dist/compat/rootfs")
DEFAULT_CACHE = Path("dist/compat/deb-cache")
DEFAULT_MANIFEST = Path("dist/compat/rootfs.packages.txt")
DEFAULT_SHA256 = Path("dist/compat/rootfs.cpio.sha256")
INPUTS_STAMP_SCHEMA = "kagiroi.compat_rootfs.builder_inputs.v1"
DEFAULT_DNS_NAMESERVER = "10.0.2.3"
DAWN_KEYMAP = Path(__file__).resolve().parents[1] / "libraryOS/common/src/dawn-us.xkb"
DAWN_BROWSER_INDEX = Path("scripts/kagiroi_debian_browser.py")
DAWN_FONT_ASSETS = Path(__file__).resolve().parents[1] / "libraryOS/displayos/assets/fonts"
DAWN_CHROMIUM_FONT_FILES = {
    "NotoSansJP-Regular.otf": "usr/share/fonts/opentype/noto/NotoSansJP-Regular.otf",
    "NotoSansJP-LICENSE.txt": "usr/share/doc/dawn-noto-sans-jp/NotoSansJP-LICENSE.txt",
    "SOURCES.txt": "usr/share/doc/dawn-noto-sans-jp/SOURCES.txt",
}
ROOTFS_FILE_DIGEST_MANIFEST = Path("opt/kagiroi/rootfs-file-digests-v1.txt")
AGENT_WORKSPACE_ROOT = Path("workspace/kagiroi")
DAWN_HELLO_BUILD = Path("xtask/support/self_host/dawn_hello_build.py")
DAWN_HELLO_TEST = Path("xtask/support/self_host/dawn_hello_test.py")
CODEX_CA_BUNDLE = Path("etc/ssl/certs/ca-certificates.crt")
DEBIAN_BASE = "https://deb.debian.org/debian"
CODEX_NATIVE_TARGET = "aarch64-unknown-linux-musl"
CODEX_NATIVE_REQUIRED = (
    f"vendor/{CODEX_NATIVE_TARGET}/bin/codex",
    f"vendor/{CODEX_NATIVE_TARGET}/codex-package.json",
    f"vendor/{CODEX_NATIVE_TARGET}/codex-path/rg",
    f"vendor/{CODEX_NATIVE_TARGET}/codex-resources/bwrap",
)
CA_CERTIFICATE_SOURCE_ROOT = Path("usr/share/ca-certificates")

ROOT_PACKAGES = [
    "bash",
    # Official Codex backend probes git helpers such as `git ls-remote`.
    # Keep this as guest userland, not a kernel policy shim.
    "git",
    # `git-remote-http` must verify TLS with a guest-owned CA bundle. This is
    # review-lineage trust material, not a secret and not release proof.
    "ca-certificates",
    # Official Codex backend also probes Linux userland facts via `getconf` and
    # `lsb_release`; provide real guest tools instead of expanding kernel shims.
    "libc-bin",
    "lsb-release",
    "highlight",
    "python3.11-minimal",
    "libpython3.11-minimal",
    # GTK4 demo (Wayland E2E). Dependencies are resolved via Packages.gz.
    "gtk-4-examples",
]

# Prefer lighter/standalone providers when dependencies offer alternatives.
# (e.g. avoid pulling dconf when a generic gsettings backend is available)
PREFERRED_ALTS = {
    "gsettings-backend",
}

ALLOW_MISSING = {
    "awk",  # virtual dependency of base-files (pre-depends)
}


# Debian bookworm 12.15 main/binary-arm64/Packages.xz, signed 2026-07-11.
# Pin the index as well as each package. No moving fallback for this image.
CPP_PACKAGES_SHA256 = "2ddb1737692e8c45c53e8d57c0ce4cd21c78c5703b830c3226b1423566a06c00"
CPP_FILES = {
    "usr/local/bin/kcpp": (Path("xtask/support/self_host/dawn_cpp.py"), 0o755),
    "usr/share/kagiroi/summary.cpp": (Path("libraryOS/displayos/cpp/summary.cpp"), 0o444),
}


def cpp_packages(cache: Path, approvals=None) -> str:
    import lzma
    archive = cache / (CPP_PACKAGES_SHA256 + ".xz")
    if not archive.exists():
        url = f"{DEBIAN_BASE}/dists/bookworm/main/binary-arm64/by-hash/SHA256/{CPP_PACKAGES_SHA256}"
        cache.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=cache) as work:
            downloaded = Path(work) / "index"
            with urllib.request.urlopen(url, timeout=60) as source, downloaded.open("xb") as output:
                shutil.copyfileobj(source, output)
            if sha256_file(downloaded) != CPP_PACKAGES_SHA256:
                raise ValueError("unexpected Debian C++ index")
            downloaded.replace(archive)
    raw = archive.read_bytes()
    if hashlib.sha256(raw).hexdigest() != CPP_PACKAGES_SHA256:
        raise ValueError("unexpected Debian C++ index")
    DISTRIBUTION["check_bytes"](approvals, "debian/bookworm/arm64/Packages.xz", raw)
    return lzma.decompress(raw).decode()


def install_cpp_guest(stage: Path) -> dict:
    inputs = {}
    for rel, (source, mode) in CPP_FILES.items():
        path = stage / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        content = source.read_bytes()
        with path.open("xb") as output:
            output.write(content)
        path.chmod(mode)
        inputs[source.as_posix()] = hashlib.sha256(content).hexdigest()
    for rel in ("usr/bin/aarch64-linux-gnu-g++-12", "usr/bin/aarch64-linux-gnu-as",
                "usr/bin/aarch64-linux-gnu-ld.bfd", "usr/lib/gcc/aarch64-linux-gnu/12/cc1plus",
                "usr/include/c++/12/iostream", "usr/include/c++/12/vector"):
        path = stage / rel
        if not path.is_file() or not path.resolve().is_relative_to(stage.resolve()):
            raise ValueError("missing guest compiler input: " + rel)
    return inputs


def fetch_packages(release: str, arch: str, approvals=None) -> str:
    url = f"{DEBIAN_BASE}/dists/{release}/main/binary-{arch}/Packages.gz"
    with urllib.request.urlopen(url, timeout=60) as source:
        data = source.read()
    DISTRIBUTION["check_bytes"](approvals, f"debian/{release}/{arch}/Packages.gz", data)
    return gzip.decompress(data).decode("utf-8", errors="replace")


def parse_packages(text: str) -> dict:
    pkgs = {}
    cur = {}
    last_key = None
    for line in text.splitlines():
        if not line:
            if cur.get("Package") and cur["Package"] not in pkgs:
                pkgs[cur["Package"]] = cur
            cur = {}
            last_key = None
            continue
        if line[0].isspace():
            if last_key:
                cur[last_key] += "\n" + line.strip()
            continue
        key, value = line.split(":", 1)
        cur[key] = value.strip()
        last_key = key
    if cur.get("Package") and cur["Package"] not in pkgs:
        pkgs[cur["Package"]] = cur
    return pkgs


def parse_depends(field: str) -> list:
    groups = []
    for part in field.split(","):
        part = part.strip()
        if not part:
            continue
        alts = []
        for alt in part.split("|"):
            name = alt.strip().split()[0]
            if ":" in name:
                name = name.split(":", 1)[0]
            alts.append(name)
        if alts:
            groups.append(alts)
    return groups


def parse_provides(field: str) -> list:
    out = []
    for part in field.split(","):
        part = part.strip()
        if not part:
            continue
        name = part.split()[0]
        if ":" in name:
            name = name.split(":", 1)[0]
        out.append(name)
    return out


def build_provides_index(pkgs: dict) -> dict:
    provides = {}
    for name, info in pkgs.items():
        field = info.get("Provides")
        if not field:
            continue
        for virt in parse_provides(field):
            providers = provides.setdefault(virt, [])
            providers.append(name)
    for virt in list(provides.keys()):
        provides[virt] = sorted(set(provides[virt]))
    return provides


def resolve_packages(pkgs: dict, roots: list) -> tuple:
    provides = build_provides_index(pkgs)

    def resolve_virtual(name: str):
        if name in pkgs:
            return name
        providers = provides.get(name)
        if not providers:
            return None
        # Keep deterministic: pick the first provider after sort.
        return providers[0]

    resolved = set()
    pending = list(roots)
    missing = set()
    while pending:
        pkg = pending.pop()
        if pkg in resolved:
            continue
        resolved_name = resolve_virtual(pkg)
        if resolved_name is None:
            missing.add(pkg)
            continue
        info = pkgs.get(resolved_name)
        if info is None:
            missing.add(pkg)
            continue
        resolved.add(resolved_name)
        for field in ("Depends", "Pre-Depends"):
            deps = info.get(field)
            if not deps:
                continue
            for alts in parse_depends(deps):
                choice = None
                for alt in alts:
                    if alt in PREFERRED_ALTS:
                        cand = resolve_virtual(alt)
                        if cand is not None:
                            choice = cand
                        break
                if choice is None:
                    for alt in alts:
                        cand = resolve_virtual(alt)
                        if cand is not None:
                            choice = cand
                            break
                if choice:
                    if choice not in resolved:
                        pending.append(choice)
                else:
                    missing.add(alts[0])
    return resolved, missing


@contextmanager
def private_snapshot(path, approvals):
    """Pin approved bytes across verification and consumption by path-based tools."""
    if approvals is None:
        yield path
        return
    with tempfile.TemporaryDirectory() as work:
        snapshot = Path(work) / "input"
        shutil.copyfile(path, snapshot)
        yield snapshot


def matches_package(path, info):
    return (not path.is_symlink() and path.is_file() and path.stat().st_size == int(info["Size"])
            and sha256_file(path) == info["SHA256"])


def download_pkg(pkgs: dict, pkg: str, cache_dir: Path) -> Path:
    info = pkgs[pkg]
    filename = info["Filename"]
    url = f"{info.get('Archive-Base', DEBIAN_BASE)}/{filename}"
    cache_dir.mkdir(parents=True, exist_ok=True)
    dest = cache_dir / Path(filename).name
    if matches_package(dest, info):
        return dest
    with tempfile.NamedTemporaryFile(dir=cache_dir, delete=False) as output:
        partial = Path(output.name)
        try:
            with urllib.request.urlopen(url, timeout=60) as resp:
                shutil.copyfileobj(resp, output)
            output.flush()
            if not matches_package(partial, info):
                raise ValueError(f"{pkg}: package digest mismatch")
            os.replace(partial, dest)
        finally:
            partial.unlink(missing_ok=True)
    return dest


CHROMIUM_SANDBOX = "usr/lib/chromium/chrome-sandbox"


def extract_deb(deb_path: Path, stage_dir: Path, *, chromium_sandbox=False):
    # libarchive recognises both common ar name encodings used by .deb files.
    members = subprocess.check_output(["bsdtar", "-tf", str(deb_path)], text=True).splitlines()
    formats = {"data.tar", "data.tar.gz", "data.tar.bz2", "data.tar.lzma", "data.tar.xz", "data.tar.zst"}
    data = [member for member in members if member in formats]
    if len(data) != 1:
        raise ValueError(f"expected one data archive in {deb_path}")
    with tempfile.TemporaryFile() as packed:
        subprocess.run(["bsdtar", "-xOf", str(deb_path), data[0]], stdout=packed, check=True)
        packed.seek(0)
        # The broker's private host umask must not remove search/read bits
        # from public Debian payloads. Keep the staging root private; the
        # explicit no-same-permissions option also strips privileged mode bits.
        extract = ["bsdtar", "--no-same-permissions", "-xf", "-", "-C", str(stage_dir)]
        if not chromium_sandbox:
            subprocess.run(extract, stdin=packed, check=True, umask=0o022)
            return None
        # The signed helper belongs to guest root. Keep its privileged mode
        # in archive metadata only, even when the builder runs as host root.
        member = "./" + CHROMIUM_SANDBOX
        subprocess.run([*extract, "--exclude", member], stdin=packed, check=True, umask=0o022)
        packed.seek(0)
        helper_tar = subprocess.check_output(
            ["bsdtar", "--format=ustar", "-cf", "-", "--include", member, "@-"], stdin=packed
        )
        with tarfile.open(fileobj=io.BytesIO(helper_tar)) as archive:
            entries = archive.getmembers()
            if len(entries) != 1 or entries[0].name != member or not entries[0].isreg():
                raise ValueError("expected one regular Chromium sandbox helper in its package")
            helper = entries[0]
            if (helper.uid, helper.gid, helper.mode) != (0, 0, 0o4755):
                raise ValueError("unexpected Debian Chromium sandbox helper metadata")
            target = stage_dir / CHROMIUM_SANDBOX
            if target.parent.resolve() != stage_dir.resolve() / Path(CHROMIUM_SANDBOX).parent:
                raise ValueError("unexpected staged Chromium sandbox directory")
            with target.open("xb") as staged:
                shutil.copyfileobj(archive.extractfile(helper), staged)
            target.chmod(0o755)
        return helper_tar


def install_arm64_glibc_getpid(stage: Path, release: str, arch: str, version: str):
    """Install the source-built libc only on the exact Debian package it extends."""
    if (release, arch, version) != ("bookworm", "arm64", "2.36-9+deb12u14"):
        return None
    inputs = Path(__file__).resolve().parents[1] / "tools" / "compat_glibc"
    original_sha = "e4ac8ae1d81e4865e3aadedb962879cf9415903b3f2ba81ec75e9962b86ab8b0"
    result_sha = "40743e8afe9726bdecb2a5605360c0d436cc3b13cb89d2c613349936fe5240e3"
    delta_sha = "a93cdf5d7addf716ba52eb3f112ecd391a149830ea7dd49a33540c4d565e23dc"
    source_sha = "b15102f90b903b8ae5989b8e9869a64a713edf7f55dcb371e761caccc1244095"
    library = stage / "lib" / "aarch64-linux-gnu" / "libc.so.6"
    delta_path = inputs / "bookworm-arm64-getpid.bsdiff"
    if library.is_symlink() or not library.resolve().is_relative_to(stage.resolve()):
        raise ValueError("unexpected staged arm64 libc path")
    original = library.read_bytes()
    patch = delta_path.read_bytes()
    if (hashlib.sha256(original).hexdigest() != original_sha
            or hashlib.sha256(patch).hexdigest() != delta_sha
            or sha256_file(inputs / "getpid.c") != source_sha):
        raise ValueError("arm64 libc, Debian source overlay or runtime delta digest differs")
    # BSDIFF40 offsets use little-endian sign-magnitude. Each of the pinned
    # patch's difference runs is wholly within the original 1.6 MiB ELF.
    control_len, diff_len, result_size = struct.unpack_from("<QQQ", patch, 8)
    if patch[:8] != b"BSDIFF40" or result_size != 1_651_400:
        raise ValueError("unexpected arm64 libc delta header")
    diff_start = 32 + control_len
    extra_start = diff_start + diff_len
    controls = bz2.decompress(patch[32:diff_start])
    differences = bz2.decompress(patch[diff_start:extra_start])
    extras = bz2.decompress(patch[extra_start:])
    result = bytearray()
    old = diff = extra = 0
    for count, literals, seek in struct.iter_unpack("<QQQ", controls):
        if (old < 0 or old + count > len(original) or diff + count > len(differences)
                or extra + literals > len(extras) or len(result) + count + literals > result_size):
            raise ValueError("invalid arm64 libc delta span")
        result.extend((a + b) & 255 for a, b in zip(original[old:old + count], differences[diff:diff + count]))
        result.extend(extras[extra:extra + literals])
        old += count + (-(seek & ((1 << 63) - 1)) if seek >> 63 else seek)
        diff += count
        extra += literals
    if (len(result) != result_size or diff != len(differences) or extra != len(extras)
            or hashlib.sha256(result).hexdigest() != result_sha):
        raise ValueError("rebuilt arm64 libc differs from its source-built image")
    with tempfile.TemporaryDirectory(dir=library.parent) as scratch:
        candidate = Path(scratch) / library.name
        candidate.write_bytes(result)
        shutil.copymode(library, candidate)
        candidate.replace(library)
    return f"kagiroi_glibc_getpid={version} sha256={result_sha} upstream={original_sha} source={source_sha}"


def prune_stage(stage_dir: Path) -> None:
    prune_paths = [
        "usr/share/doc",
        "usr/share/man",
        "usr/share/info",
        "usr/share/lintian",
        "usr/share/locale",
        "usr/share/zoneinfo",
        "usr/share/common-licenses",
        "var/cache",
        "var/lib/apt",
        "var/log",
    ]
    for rel in prune_paths:
        path = stage_dir / rel
        if path.exists():
            shutil.rmtree(path, ignore_errors=True)


def ensure_symlink(path: Path, target: str) -> None:
    if path.is_symlink() or path.exists():
        path.unlink()
    path.parent.mkdir(parents=True, exist_ok=True)
    os.symlink(target, path)


def ensure_file(path: Path, content: str, mode: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists():
        path.write_text(content, encoding="utf-8")
        os.chmod(path, mode)


# GTK programs end when the settings that they declare are not there in the
# form that GLib reads. Debian makes that file (GLib's GVDB format) on the
# installed system with glib-compile-schemas, a program of the guest that the
# build host cannot run. The functions down to `install_gsettings` write it for
# the schemas that the packages bring: keys of the types below and
# enumerations, each with a plain default value. A file that uses anything
# else is left out as a whole and named, so that no key gets a wrong meaning.
GSETTINGS_SCHEMAS = Path("usr/share/glib-2.0/schemas")
GSETTINGS_COMPILED = "gschemas.compiled"
# Basic GVariant types: struct format, whose size is also the alignment.
GVARIANT_FIXED = {"b": "<B", "y": "<B", "i": "<i", "u": "<I", "d": "<d"}
GSETTINGS_ABOUT = {"summary", "description"}
# The entry of a table that lists the others, and the parent of one not listed.
GVDB_ROOT = ""
GVDB_NO_PARENT = 0xFFFFFFFF


class UnsupportedSchema(ValueError):
    """The schema uses something that this compiler does not write."""


def split_gvariant_type(text: str) -> tuple:
    """The first complete type of `text` as (kind, its member types), and the rest."""
    if text[:1] == "s" or text[:1] in GVARIANT_FIXED:
        return (text[0], []), text[1:]
    if text[:1] == "a":
        member, rest = split_gvariant_type(text[1:])
        return ("a", [member]), rest
    if text[:1] == "(":
        members, rest = [], text[1:]
        while rest[:1] != ")":
            member, rest = split_gvariant_type(rest)
            members.append(member)
        return ("(", members), rest[1:]
    raise UnsupportedSchema(f"type {text!r}")


def gvariant_type(text: str) -> tuple:
    kind, rest = split_gvariant_type(text)
    if rest:
        raise UnsupportedSchema(f"type {text!r}")
    return kind


def gvariant_alignment(kind: tuple) -> int:
    name, members = kind
    if name in GVARIANT_FIXED:
        return struct.calcsize(GVARIANT_FIXED[name])
    return max(map(gvariant_alignment, members), default=1)


def gvariant_is_fixed(kind: tuple) -> bool:
    name, members = kind
    return name in GVARIANT_FIXED or (name == "(" and all(map(gvariant_is_fixed, members)))


def padded(body: bytes, align: int) -> bytes:
    return body + b"\0" * (-len(body) % align)


def gvariant_framed(body: bytes, ends: list) -> bytes:
    """`body` followed by the ends of its members of variable size."""
    for size, code in ((1, "<B"), (2, "<H"), (4, "<I")):
        if len(body) + size * len(ends) < 1 << (8 * size):
            return body + b"".join(struct.pack(code, end) for end in ends)
    raise UnsupportedSchema("value too large")


def gvariant_bytes(kind: tuple, value) -> bytes:
    name, members = kind
    if name == "s":
        if not isinstance(value, str) or "\0" in value:
            raise UnsupportedSchema(f"{value!r} is no string")
        return value.encode() + b"\0"
    if name in GVARIANT_FIXED:
        wanted = {"b": bool, "d": (int, float)}.get(name, int)
        if not isinstance(value, wanted) or (name != "b" and isinstance(value, bool)):
            raise UnsupportedSchema(f"{value!r} is not of type {name}")
        try:
            return struct.pack(GVARIANT_FIXED[name], value)
        except struct.error as error:
            raise UnsupportedSchema(f"{value!r} is not of type {name}") from error
    if name == "a":
        if not isinstance(value, list):
            raise UnsupportedSchema(f"{value!r} is no array")
        kinds, ends_wanted = members * len(value), not gvariant_is_fixed(members[0])
    else:
        if not isinstance(value, tuple) or len(value) != len(members):
            raise UnsupportedSchema(f"{value!r} does not fit its tuple")
        kinds, ends_wanted = members, False
    body, ends = b"", []
    for at, (member, item) in enumerate(zip(kinds, value)):
        body = padded(body, gvariant_alignment(member)) + gvariant_bytes(member, item)
        # A tuple keeps the ends of its variable members but the last,
        # last one first; an array those of all, in order.
        if ends_wanted:
            ends.append(len(body))
        elif name == "(" and not gvariant_is_fixed(member) and at + 1 < len(kinds):
            ends.insert(0, len(body))
    if name == "(" and gvariant_is_fixed(kind):
        return padded(body, gvariant_alignment(kind)) or b"\0"
    return gvariant_framed(body, ends)


def gvariant(text: str, value) -> bytes:
    """`value` in a variant: the value, a zero byte and its type."""
    return gvariant_bytes(gvariant_type(text), value) + b"\0" + text.encode()


def only_attributes(element, *names) -> dict:
    """The attributes of `element`, which may have no others than `names`."""
    extra = set(element.attrib) - set(names)
    if extra:
        raise UnsupportedSchema(f"{element.tag} with {', '.join(sorted(extra))}")
    return element.attrib


def gsettings_enum_words(values: dict) -> list:
    """The names of an enumeration as GLib searches them: 32-bit words with
    the value, then the name and at least one zero between 0xff bytes."""
    out = b""
    for nick, number in values.items():
        name = b"\xff" + nick.encode() + b"\0"
        out += struct.pack("<I", number) + name + b"\0" * (3 - len(name) % 4) + b"\xff"
    return list(struct.unpack(f"<{len(out) // 4}I", out))


def gsettings_default(kind: str, text: str):
    if "s" not in kind:
        text = re.sub(r"\b(true|false)\b", lambda found: found[0].capitalize(), text)
    try:
        return ast.literal_eval(text.strip())
    except (ValueError, SyntaxError) as error:
        raise UnsupportedSchema(f"default value {text!r}") from error


def read_gsettings_enum(element) -> tuple:
    values = {}
    for value in element:
        found = only_attributes(value, "nick", "value")
        if value.tag != "value" or found["nick"] in values:
            raise UnsupportedSchema(f"{value.tag} in an enumeration")
        values[found["nick"]] = int(found["value"], 0)
    return only_attributes(element, "id")["id"], values


def read_gsettings_key(element, enums: dict) -> tuple:
    found = only_attributes(element, "name", "type", "enum")
    texts = {child.tag: only_attributes(child) or child.text or "" for child in element}
    if set(texts) - GSETTINGS_ABOUT != {"default"} or ("type" in found) == ("enum" in found):
        raise UnsupportedSchema(f"key {found['name']}")
    if "type" in found:
        kind = found["type"]
        return found["name"], gvariant(f"({kind})", (gsettings_default(kind, texts["default"]),))
    values = enums.get(found["enum"])
    default = gsettings_default("s", texts["default"])
    if values is None or default not in values:
        raise UnsupportedSchema(f"key {found['name']}")
    return found["name"], gvariant("(s(yau))", (default, (ord("e"), gsettings_enum_words(values))))


def read_gschema(text: bytes) -> dict:
    """The schemas of one file: id to entries, each a serialized variant."""
    root = ET.fromstring(text)
    if root.tag != "schemalist":
        raise UnsupportedSchema(f"root element {root.tag}")
    only_attributes(root)
    enums, schemas = {}, {}
    for element in root:
        if element.tag == "enum":
            name, values = read_gsettings_enum(element)
            enums[name] = values
        elif element.tag == "schema":
            found = only_attributes(element, "id", "path")
            entries = {".path": gvariant("s", found["path"])} if "path" in found else {}
            for key in element:
                if key.tag != "key":
                    raise UnsupportedSchema(f"{key.tag} in a schema")
                name, value = read_gsettings_key(key, enums)
                if name in entries:
                    raise UnsupportedSchema(f"key {name} twice")
                entries[name] = value
            schemas[found["id"]] = entries
        else:
            raise UnsupportedSchema(element.tag)
    return schemas


def gvdb_hash(key: str) -> int:
    value = 5381
    for byte in key.encode():
        value = (value * 33 + (byte - 256 if byte > 127 else byte)) & 0xFFFFFFFF
    return value


def gvdb_table(out: bytearray, entries: dict) -> tuple:
    """Appends the hash table of `entries` (bytes are variants, a dict is a
    table of its own) and returns where it starts and ends. The entry with
    the empty name lists the others; those that begin with a dot tell about
    the schema and are not in it."""
    buckets = [[] for _ in range(len(entries) + 1)]
    for key in sorted([GVDB_ROOT, *entries]):
        buckets[gvdb_hash(key) % len(buckets)].append(key)
    ordered = [key for bucket in buckets for key in bucket]
    listed = [at for at, key in enumerate(ordered) if key != GVDB_ROOT and not key.startswith(".")]
    out += b"\0" * (-len(out) % 4)
    start = len(out)
    out += struct.pack("<II", 5 << 27, len(buckets))
    first = 0
    for bucket in buckets:
        out += struct.pack("<I", first)
        first += len(bucket)
    at = len(out)
    out += b"\0" * (24 * len(ordered))
    end = len(out)
    for index, key in enumerate(ordered):
        name, value = key.encode(), entries.get(key)
        parent = ordered.index(GVDB_ROOT) if index in listed else GVDB_NO_PARENT
        name_at = len(out)
        out += name
        if key == GVDB_ROOT:
            out += b"\0" * (-len(out) % 4)
            code, value_at = b"L", len(out)
            out += struct.pack(f"<{len(listed)}I", *listed)
            value_end = len(out)
        elif isinstance(value, dict):
            code, (value_at, value_end) = b"H", gvdb_table(out, value)
        else:
            out += b"\0" * (-len(out) % 8)
            code, value_at = b"v", len(out)
            out += value
            value_end = len(out)
        struct.pack_into("<IIIHcxII", out, at, gvdb_hash(key), parent, name_at, len(name), code, value_at, value_end)
        at += 24
    return start, end


def gvdb(schemas: dict) -> bytes:
    out = bytearray(24)
    start, end = gvdb_table(out, schemas)
    struct.pack_into("<8sIIII", out, 0, b"GVariant", 0, 0, start, end)
    return bytes(out)


def compile_gschemas(files: dict) -> tuple:
    """The database of `files` (name to content), and why some are not in it."""
    schemas, left_out = {}, {}
    for name in sorted(files):
        try:
            found = read_gschema(files[name])
            twice = found.keys() & schemas.keys()
            if twice:
                raise UnsupportedSchema(f"schema {min(twice)} twice")
        except (UnsupportedSchema, ET.ParseError, KeyError, ValueError) as error:
            left_out[name] = str(error)
            continue
        schemas.update(found)
    return gvdb(schemas) if schemas else None, left_out


def install_gsettings(stage: Path) -> list:
    """Writes the database into the image at `stage`; returns its lines for
    the list of what the image holds."""
    folder = stage / GSETTINGS_SCHEMAS
    if not folder.is_dir() or (folder / GSETTINGS_COMPILED).exists():
        return []
    files = {path.name: path.read_bytes() for path in folder.glob("*.gschema.xml")}
    # Changed defaults of a vendor would be lost without a word.
    left_out = {path.name: "changed defaults" for path in folder.glob("*.gschema.override")}
    body, refused = compile_gschemas(files)
    left_out.update(refused)
    if body is not None:
        with (folder / GSETTINGS_COMPILED).open("xb") as output:
            output.write(body)
        (folder / GSETTINGS_COMPILED).chmod(0o644)
    return [f"gsettings_schemas={len(files) - len(refused)}"] + [
        f"gsettings_left_out={name}: {left_out[name]}" for name in sorted(left_out)
    ]


def install_dawn_browser_fonts(stage: Path, engines) -> dict:
    if engines not in ("chromium", "all"):
        return {}
    digests = {}
    for name, relative in DAWN_CHROMIUM_FONT_FILES.items():
        target = stage / relative
        if target.resolve() != stage.resolve() / relative:
            raise ValueError(f"unexpected system font destination: {relative}")
        # Debian directories retain their modes. Make new public directories
        # searchable even under the broker's private staging umask.
        for directory in reversed(target.relative_to(stage).parents):
            directory = stage / directory
            if not directory.exists():
                directory.mkdir()
                directory.chmod(0o755)
        with target.open("xb") as output:
            with (DAWN_FONT_ASSETS / name).open("rb") as source:
                shutil.copyfileobj(source, output)
        target.chmod(0o444)
        digests[name] = sha256_file(target)
    return digests


def ensure_desktop_account(stage: Path) -> None:
    # This account has no usable password. The private mount is bound to the
    # process separately by its launcher; passwd only provides NSS metadata.
    for filename, record in (
        ("passwd", "dawn:!:1000:1000:Dawn:/tmp/dawn:/bin/sh"),
        ("group", "dawn:!:1000:"),
    ):
        path = stage / "etc" / filename
        if path.resolve() != stage.resolve() / "etc" / filename or not path.is_file():
            raise ValueError(f"unexpected guest account database: {filename}")
        content = path.read_text(encoding="utf-8")
        rows = [line for line in content.splitlines() if line and not line.startswith("#")]
        matches = [line for line in rows if line.split(":")[0] == "dawn" or line.split(":")[2:3] == ["1000"]]
        if matches and matches != [record]:
            raise ValueError(f"conflicting guest desktop account in {filename}")
        if not matches:
            with path.open("a", encoding="utf-8") as output:
                if content and not content.endswith("\n"):
                    output.write("\n")
                output.write(record + "\n")


def validate_agent_workspace_remote_url(value: str) -> str:
    remote = value.strip()
    if not remote or remote != value:
        raise RuntimeError("unsafe agent workspace remote URL: empty or whitespace-padded")
    if any(ord(ch) < 0x20 for ch in remote):
        raise RuntimeError("unsafe agent workspace remote URL: control character")
    if len(remote) > 512:
        raise RuntimeError("unsafe agent workspace remote URL: too long")

    parsed = urlparse(remote)
    if parsed.scheme != "https":
        raise RuntimeError("unsafe agent workspace remote URL: only https is allowed")
    if not parsed.netloc or parsed.username or parsed.password or ":" in parsed.netloc:
        raise RuntimeError("unsafe agent workspace remote URL: credential-bearing URL")
    if parsed.query or parsed.fragment or parsed.params:
        raise RuntimeError("unsafe agent workspace remote URL: query/fragment/params denied")
    path_tail = parsed.path[1:] if parsed.path.startswith("/") else parsed.path
    path_parts = path_tail.split("/")
    if not path_tail or any(part in {"", ".", ".."} for part in path_parts):
        raise RuntimeError("unsafe agent workspace remote URL: invalid path")
    return remote


def ensure_default_cursor_theme(stage_dir: Path) -> None:
    default_theme_dir = stage_dir / "usr/share/icons/default"
    ensure_file(
        default_theme_dir / "index.theme",
        "[Icon Theme]\nName=default\nComment=Default cursor theme alias\nInherits=Adwaita\n",
        0o644,
    )
    adwaita_cursors = stage_dir / "usr/share/icons/Adwaita/cursors"
    if adwaita_cursors.exists():
        ensure_symlink(default_theme_dir / "cursors", "../Adwaita/cursors")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


# The boot index reads each newc member's own extent. It cannot recover bytes
# stored only under a different name with the same device and inode.
COMMAND_DIRS = ("usr/local/bin/", "usr/bin/", "bin/", "usr/sbin/", "sbin/")
READONLY_EXPORTS = Path("opt/kagiroi/readonly-exports-v1")
DEDUP_MIN_BYTES = 64 * 1024


def expand_staged_hardlinks(stage_dir: Path, groups: dict) -> None:
    """Normalize a freshly unpacked stage before generating its digest rows."""
    if not groups:
        return
    keep = {CHROMIUM_SANDBOX, READONLY_EXPORTS.as_posix(), ROOTFS_FILE_DIGEST_MANIFEST.as_posix()}
    exports = stage_dir / READONLY_EXPORTS
    if exports.is_file() and not exports.is_symlink():
        for row in exports.read_text(encoding="utf-8").splitlines():
            _, _, path = row.partition(" ")
            keep.add(path.lstrip("/"))

    for paths in groups.values():
        original = paths[0].lstat()
        # Keep the original inode for one name only if all peers are staged.
        # Names outside the stage must not share any changes to the output.
        exclusive = original.st_nlink == len(paths)
        siblings = {}
        for index, path in enumerate(paths):
            rel = path.relative_to(stage_dir).as_posix()
            target = None
            if (
                original.st_size >= DEDUP_MIN_BYTES
                and not original.st_mode & (stat.S_ISUID | stat.S_ISGID)
                and rel not in keep
                and not rel.startswith(COMMAND_DIRS)
            ):
                target = siblings.get(path.parent)
                siblings.setdefault(path.parent, path.name)
            if exclusive and index == 0:
                continue
            # Use a sibling on the staging filesystem. In particular, never
            # truncate a linked file in place or follow a staged symlink.
            with tempfile.TemporaryDirectory(dir=path.parent) as scratch:
                new = Path(scratch) / "entry"
                if target is None:
                    shutil.copy2(path, new, follow_symlinks=False)
                else:
                    new.symlink_to(target)
                os.replace(new, path)


def write_rootfs_file_digest_manifest(stage_dir: Path) -> tuple[Path, int]:
    """Write digest metadata for regular rootfs files before packing the cpio."""
    manifest_path = stage_dir / ROOTFS_FILE_DIGEST_MANIFEST
    files = []
    groups = {}
    for path in sorted(stage_dir.rglob("*")):
        info = path.lstat()
        if stat.S_ISREG(info.st_mode):
            files.append(path)
            if info.st_nlink > 1:
                groups.setdefault((info.st_dev, info.st_ino), []).append(path)
    expand_staged_hardlinks(stage_dir, groups)

    rows = []
    for path in files:
        if path == manifest_path or path.is_symlink():
            continue
        rel = "/" + path.relative_to(stage_dir).as_posix()
        rows.append(f"{sha256_file(path)} {path.stat().st_size} {rel}")
    manifest_path.parent.mkdir(parents=True, exist_ok=True)
    manifest_path.write_text("\n".join(rows) + "\n", encoding="utf-8")
    os.chmod(manifest_path, 0o644)
    return manifest_path, len(rows)


def safe_members(tar: tarfile.TarFile) -> list:
    members = []
    for member in tar.getmembers():
        name = member.name
        pure = Path(name)
        if pure.is_absolute() or ".." in pure.parts:
            raise RuntimeError(f"unsafe codex native package member: {name}")
        if not (member.isfile() or member.isdir()):
            raise RuntimeError(f"unsafe codex native package member type: {name}")
        members.append(member)
    return members


def find_codex_package_root(extracted: Path) -> Path:
    candidates = [extracted / "package", extracted]
    for candidate in candidates:
        if all((candidate / rel).exists() for rel in CODEX_NATIVE_REQUIRED):
            return candidate
    for candidate in extracted.rglob("codex-package.json"):
        if len(candidate.parents) < 3:
            continue
        root = candidate.parents[2]
        if all((root / rel).exists() for rel in CODEX_NATIVE_REQUIRED):
            return root
    raise RuntimeError(
        f"codex native package missing required {CODEX_NATIVE_TARGET} vendor layout"
    )


def install_codex_native_payload(
    stage_dir: Path, package_path: Path, install_prefix: str, approvals=None
) -> tuple:
    """Return manifest entries and the identity of the package actually extracted."""
    if package_path is None:
        return [], None
    if not package_path.exists():
        raise RuntimeError(f"codex native package not found: {package_path}")
    clean_prefix = install_prefix.strip("/")
    if not clean_prefix or ".." in Path(clean_prefix).parts:
        raise RuntimeError(f"unsafe codex install prefix: {install_prefix}")

    with tempfile.TemporaryDirectory() as td:
        extracted = Path(td)
        role = f"codex/{CODEX_NATIVE_TARGET}"
        if package_path.is_dir():
            package_digest = "directory"
            vendor_root = package_path / "vendor" / CODEX_NATIVE_TARGET
            if approvals is not None:
                snapshot = extracted / "vendor"
                shutil.copytree(vendor_root, snapshot, symlinks=True)
                DISTRIBUTION["check"](approvals, role + "/tree", DISTRIBUTION["tree_sha384"](snapshot))
                vendor_root = snapshot
        else:
            with private_snapshot(package_path, approvals) as archive:
                DISTRIBUTION["check_file"](approvals, role + "/archive", archive)
                package_digest = sha256_file(archive)
                with tarfile.open(archive, "r:*") as tar:
                    tar.extractall(extracted, members=safe_members(tar))
            vendor_root = find_codex_package_root(extracted) / "vendor" / CODEX_NATIVE_TARGET

        install_root = stage_dir / clean_prefix / CODEX_NATIVE_TARGET
        if install_root.resolve() != stage_dir.resolve() / clean_prefix / CODEX_NATIVE_TARGET:
            raise ValueError("unexpected Codex install destination")
        if install_root.exists():
            shutil.rmtree(install_root)
        shutil.copytree(vendor_root, install_root)
        for rel in CODEX_NATIVE_REQUIRED:
            installed = stage_dir / clean_prefix / rel.removeprefix("vendor/")
            if not installed.exists():
                raise RuntimeError(f"codex payload install missing: {installed}")
        codex_bin = install_root / "bin" / "codex"
        codex_bin.chmod(0o755)
        for tool in (install_root / "codex-path" / "rg", install_root / "codex-resources" / "bwrap"):
            if tool.exists():
                tool.chmod(0o755)
        usr_local = stage_dir / "usr" / "local" / "bin"
        usr_local.mkdir(parents=True, exist_ok=True)
        ensure_symlink(usr_local / "codex", f"/{clean_prefix}/{CODEX_NATIVE_TARGET}/bin/codex")
        return [
            "codex_native_payload=true",
            f"codex_native_target={CODEX_NATIVE_TARGET}",
            f"codex_native_package={package_path}",
            f"codex_native_package_sha256={package_digest}",
            f"codex_native_install=/{clean_prefix}/{CODEX_NATIVE_TARGET}/bin/codex",
            "codex_native_release_proof=false",
        ], package_digest


def install_agent_workspace_git_seed(stage_dir: Path, remote_url) -> list:
    if not remote_url:
        return []
    remote = validate_agent_workspace_remote_url(remote_url)
    git_dir = stage_dir / AGENT_WORKSPACE_ROOT / ".git"
    (git_dir / "objects").mkdir(parents=True, exist_ok=True)
    (git_dir / "refs" / "heads").mkdir(parents=True, exist_ok=True)
    (git_dir / "refs" / "tags").mkdir(parents=True, exist_ok=True)
    config = (
        "[core]\n"
        "\trepositoryformatversion = 0\n"
        "\tfilemode = true\n"
        "\tbare = false\n"
        "\tlogallrefupdates = true\n"
        "[remote \"origin\"]\n"
        f"\turl = {remote}\n"
        "\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
    )
    ensure_file(git_dir / "config", config, 0o644)
    ensure_file(git_dir / "HEAD", "ref: refs/heads/main\n", 0o644)
    digest = hashlib.sha256(remote.encode("utf-8")).hexdigest()
    return [
        "agent_workspace_git_seed=true",
        "agent_workspace_git_seed_path=/workspace/kagiroi/.git/config",
        f"agent_workspace_git_remote_url={remote}",
        f"agent_workspace_git_remote_url_sha256=sha256:{digest}",
        "agent_workspace_git_seed_release_proof=false",
        "agent_workspace_git_seed_direct_merge=false",
    ]


def write_deterministic_ca_bundle(stage_dir: Path) -> int:
    source_root = stage_dir / CA_CERTIFICATE_SOURCE_ROOT
    certs = sorted(source_root.rglob("*.crt")) if source_root.exists() else []
    if not certs:
        raise RuntimeError(f"rootfs CA certificate source missing: /{CA_CERTIFICATE_SOURCE_ROOT.as_posix()}")
    bundle = stage_dir / CODEX_CA_BUNDLE
    bundle.parent.mkdir(parents=True, exist_ok=True)
    with bundle.open("wb") as out:
        for cert in certs:
            data = cert.read_bytes()
            out.write(data)
            if not data.endswith(b"\n"):
                out.write(b"\n")
            out.write(b"\n")
    os.chmod(bundle, 0o644)
    return len(certs)


def rootfs_ca_bundle_manifest_lines(stage_dir: Path) -> list:
    cert_count = write_deterministic_ca_bundle(stage_dir)
    bundle = stage_dir / CODEX_CA_BUNDLE
    if not bundle.is_file():
        raise RuntimeError(f"rootfs CA bundle missing: /{CODEX_CA_BUNDLE.as_posix()}")
    return [
        "linux_compat_ca_certificates=true",
        f"linux_compat_ca_bundle_path=/{CODEX_CA_BUNDLE.as_posix()}",
        f"linux_compat_ca_bundle_sha256={sha256_file(bundle)}",
        f"linux_compat_ca_bundle_source_count={cert_count}",
        "linux_compat_ca_bundle_direct_merge=false",
        "linux_compat_ca_bundle_release_proof=false",
        "linux_compat_ca_bundle_secret=false",
    ]


def build_cpio(stage_dir: Path, out_path: Path, helper_tar=None) -> None:
    paths = []
    for root, dirs, files in os.walk(stage_dir):
        rel_root = os.path.relpath(root, stage_dir)
        if rel_root == ".":
            rel_root = ""
        for name in dirs + files:
            rel = os.path.join(rel_root, name).lstrip("/")
            if rel:
                paths.append(rel)
    paths.sort()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    if helper_tar is not None:
        paths.remove(CHROMIUM_SANDBOX)
        with tarfile.open(fileobj=io.BytesIO(helper_tar)) as archive:
            if (stage_dir / CHROMIUM_SANDBOX).read_bytes() != archive.extractfile("./" + CHROMIUM_SANDBOX).read():
                raise ValueError("staged Chromium sandbox differs from its signed package")
        with tempfile.NamedTemporaryFile() as helper:
            helper.write(helper_tar)
            helper.flush()
            subprocess.run(
                ["bsdtar", "--format=newc", "-cf", str(out_path.resolve()), "-s", r"|^\./||", "--no-recursion",
                 "--null", "-T", "-", "@" + helper.name],
                input=b"".join(os.fsencode(path) + b"\0" for path in paths),
                cwd=stage_dir, check=True,
            )
        return
    with out_path.open("wb") as out_f:
        proc = subprocess.run(
            ["cpio", "-o", "-H", "newc"],
            input="\n".join(paths) + "\n",
            text=True,
            cwd=stage_dir,
            stdout=out_f,
            check=True,
        )
        if proc.returncode != 0:
            raise RuntimeError("cpio failed")


def write_manifest(
    pkgs: dict,
    resolved: set,
    out_path: Path,
    release: str,
    arch: str,
    extra_lines: list,
) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    lines = [
        f"release={release}",
        f"arch={arch}",
        "",
    ]
    for name in sorted(resolved):
        info = pkgs[name]
        ver = info.get("Version", "?")
        fname = info.get("Filename", "?")
        lines.append(f"{name}\t{ver}\t{fname}")
    if extra_lines:
        lines.extend(["", "[extra]"])
        lines.extend(extra_lines)
    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def write_sha256(path: Path, out_path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    out_path.write_text(f"{h.hexdigest()}  {path.name}\n", encoding="utf-8")
    return h.hexdigest()


SELF_HOST_DISTRIBUTION = Path("dist/compat/self-host-s1a")
SELF_HOST_GUEST = Path("xtask/support/self_host/s1a_guest.py")
SELF_HOST_IMPORTER = Path("scripts/kagiroi_self_host_rust_seed.py")
SELF_HOST_BUILD_HELPERS = {
    Path("xtask/support/self_host/s1b_guest.py"): "self-host-s1b.py",
    Path("apps/hello_world/build.rs"): "hello-build.rs",
    Path("apps/hello_world/linker.ld"): "hello-linker.ld",
}
SELF_HOST_S1B_ARCHIVES = Path("dist/compat/self-host-s1b")
SELF_HOST_S1B_LOCK = Path("xtask/support/self_host/s1b.Cargo.lock")


def self_host_s1b_packages():
    import tomllib  # S1b already requires the Python 3.11+ Rust seed importer.

    with SELF_HOST_S1B_LOCK.open("rb") as source:
        fixture = tomllib.load(source)["package"]
    with Path("Cargo.lock").open("rb") as source:
        workspace = tomllib.load(source)["package"]
    registry = "registry+https://github.com/rust-lang/crates.io-index"
    packages = {row["name"]: row for row in fixture if row.get("source") == registry}
    if set(packages) != {"generic-array", "typenum", "version_check"}:
        raise ValueError("invalid S1b build-helper dependencies")
    if any(row not in workspace for row in packages.values()):
        raise ValueError("S1b build-helper dependencies differ from Cargo.lock")
    return {
        SELF_HOST_S1B_ARCHIVES / f"{name}-{row['version']}.crate": row["checksum"]
        for name, row in packages.items()
    }


def install_self_host_vendor(vendor_dir, packages, max_unpacked=4 * 1024 * 1024, max_archive=1024 * 1024):
    for archive, checksum in packages.items():
        with archive.open("rb") as source:
            data = source.read(max_archive + 1)
        if len(data) > max_archive or hashlib.sha256(data).hexdigest() != checksum:
            raise ValueError(f"S1b crate does not match Cargo.lock: {archive}")
        package = vendor_dir / archive.stem
        package.mkdir(parents=True)
        checksums = {}
        remaining = max_unpacked
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as crate:
            for member in crate:
                path = PurePosixPath(member.name)
                if path.parts[:1] != (archive.stem,) or ".." in path.parts:
                    raise ValueError(f"unexpected S1b crate path: {member.name}")
                relative = PurePosixPath(*path.parts[1:])
                if member.isdir():
                    continue
                if not member.isfile() or not 0 <= member.size <= remaining or relative == PurePosixPath("."):
                    raise ValueError(f"unexpected S1b crate member: {member.name}")
                remaining -= member.size
                content = crate.extractfile(member).read()
                destination = package / relative
                destination.parent.mkdir(parents=True, exist_ok=True)
                with destination.open("xb") as out:
                    out.write(content)
                checksums[str(relative)] = hashlib.sha256(content).hexdigest()
        with (package / ".cargo-checksum.json").open("x", encoding="utf-8") as out:
            json.dump({"package": checksum, "files": checksums}, out, sort_keys=True)


def self_host_inputs(build_helpers, app=None):
    files = [SELF_HOST_IMPORTER, *SELF_HOST_BUILD_HELPERS] if build_helpers else [SELF_HOST_GUEST, SELF_HOST_IMPORTER]
    files += [SELF_HOST_DISTRIBUTION / name for name in (
        "channel-rust-nightly.toml", "channel-rust-nightly.toml.asc", "rust-key.gpg",
        "rustc-nightly-aarch64-unknown-linux-gnu.tar.xz",
        "cargo-nightly-aarch64-unknown-linux-gnu.tar.xz",
        "rust-std-nightly-aarch64-unknown-linux-gnu.tar.xz",
    )]
    if build_helpers:
        files.append(SELF_HOST_DISTRIBUTION / "rust-std-nightly-aarch64-unknown-none.tar.xz")
        if not app:
            files.extend((Path("Cargo.lock"), SELF_HOST_S1B_LOCK, *self_host_s1b_packages()))
    if app:
        return {**{str(path): sha256_file(path) for path in files}, **app.snapshot()}
    return {str(path): sha256_file(path) for path in files}


def install_self_host_seed(stage, build_helpers, app=None, *, approval_digests=None):
    verifier = shutil.which("gpgv")
    if verifier is None:
        raise RuntimeError("gpgv is required to verify the self-build seed")
    with tempfile.TemporaryDirectory(dir=stage.parent) as temp:
        seeded = Path(temp) / "verified"
        command = [sys.executable, "-I", "-S", str(SELF_HOST_IMPORTER),
                        "--distribution", str(SELF_HOST_DISTRIBUTION),
                        "--keyring", str(SELF_HOST_DISTRIBUTION / "rust-key.gpg"),
                        "--gpgv", verifier, "--output", str(seeded)]
        if approval_digests is not None:
            command.append("--require-distribution-approval")
        if app:
            command.append("--with-target-alloc")
        if app and app.profile == "s3":
            command.append("--with-image-tools")
        if build_helpers:
            command.append("--with-build-helpers")
        subprocess.run(command, check=True)
        seed_receipt = (seeded / "seed-inputs.json").read_bytes()
        if json.loads(seed_receipt).get("pqc_source_inputs") != approval_digests:
            raise ValueError("Rust seed distribution approvals differ from rootfs approvals")
        prefix = stage / "opt/kagiroi"
        prefix.mkdir(exist_ok=True, parents=True)
        (seeded / "sysroot").rename(prefix / "rust")
        (prefix / "rust-seed-inputs.json").write_bytes(seed_receipt)
        if build_helpers:
            for source, name in SELF_HOST_BUILD_HELPERS.items():
                shutil.copyfile(source, prefix / name)
            if app:
                app.install_workspace(prefix / (app.profile + "-source"))
                install_self_host_vendor(prefix / (app.profile + "-vendor"), app.archives(),
                                         max_unpacked=getattr(app,"max_unpacked",5 * 1024 * 1024),
                                         max_archive=getattr(app,"max_archive",1024 * 1024))
                app.install_probe(prefix)
                for driver in app.drivers:
                    shutil.copyfile(driver, prefix / driver.name)
            else:
                install_self_host_vendor(prefix / "s1b-vendor", self_host_s1b_packages())
                shutil.copyfile(SELF_HOST_S1B_LOCK, prefix / "s1b-Cargo.lock")
            ensure_symlink(stage / "usr/lib/aarch64-linux-gnu/libgcc_s.so", "/lib/aarch64-linux-gnu/libgcc_s.so.1")
        else:
            shutil.copyfile(SELF_HOST_GUEST, prefix / "self-host-s1a.py")


def install_dawn_codex_workspace(stage):
    # Source bytes come from the same checked inventory as the full S2a build.
    # All dependency paths embedded in Cargo.toml name the guest filesystem.
    prefix = Path("/opt/kagiroi")
    source = prefix / "s2a-source"
    dest = stage / AGENT_WORKSPACE_ROOT
    prepare = runpy.run_path("xtask/support/self_host/s2a_project.py")["prepare"]
    prepare(stage / source.relative_to("/"), dest, guest_source=source)
    config = runpy.run_path("xtask/support/self_host/s1b_guest.py")["CONFIG"]
    (dest / ".cargo").mkdir()
    (dest / ".cargo/config.toml").write_bytes(config.replace(b"s1b-vendor", b"s2a-vendor"))
    executable = stage / "usr/local/bin/kagiroi-build-hello"
    executable.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(DAWN_HELLO_BUILD, executable)
    executable.chmod(0o755)
    tester = executable.with_name("kagiroi-test-hello")
    shutil.copyfile(DAWN_HELLO_TEST, tester)
    tester.chmod(0o755)
GUEST_SERVICE_FILES = {
    "apps/guest_service/supervisor.py": "usr/bin/kagiroi-service",
    "apps/guest_service/tools.py": "usr/bin/kagiroi-tools",
    "apps/guest_service/live.py": "usr/bin/kagiroi-live",
    "apps/guest_service/codex_peer.py": "usr/bin/kagiroi-codex-peer",
    "apps/guest_service/file_index.py": "usr/bin/kagiroi-file-index",
}


def install_guest_services(stage):
    source_root = Path(__file__).resolve().parents[1]
    digests = {}
    for name, destination in GUEST_SERVICE_FILES.items():
        content = (source_root / name).read_bytes()
        target = stage / destination
        with target.open("xb") as installed:
            installed.write(content)
            os.fchmod(installed.fileno(), 0o755)
        digests[name] = hashlib.sha256(content).hexdigest()
    return digests


def install_wsk(stage, x64, arm):
    """Publish only checked PE programs. ELF and DLL entries are never launch targets."""
    source = Path(__file__).with_name("kagiroi_wsk.py").read_bytes()
    digest = hashlib.sha256(source).hexdigest()
    if arm:
        x64 = arm.get("x64")
        if digest != arm["sources"]["scripts/kagiroi_wsk.py"]:
            raise ValueError("Windows subsystem source changed")
    if x64 and digest != x64["wsk_sha256"]:
        raise ValueError("Windows console launcher changed")
    apps = (x64 or {}).get("apps", {})
    chrome = None
    # Never register the separate Chromium engine test as Google Chrome.
    if arm and "browser" not in arm:
        base = stage / "opt/kagiroi/windows-arm64"
        version = arm["version"]
        chrome = {"version": version, "launcher": sha256_file(stage / "usr/bin/winchrome"),
                  "loader": sha256_file(stage / "usr/lib/wine/wine64-pie"),
                  "chrome.exe": sha256_file(base / "chrome.exe"),
                  "chrome.dll": sha256_file(base / version / "chrome.dll"),
                  "chrome_elf.dll": sha256_file(base / version / "chrome_elf.dll")}
    catalog = {"schema": "kagiroi.wsk.v1",
               "console": {n: a["sha256"] for n, a in apps.items() if a["format"] == "PE32+"},
               "libraries": {n: a["sha256"] for n, a in apps.items() if a["format"] == "DLL"},
               "inputs": {n: a["sha256"] for n, a in (x64 or {}).get("inputs", {}).items()},
               "runner": x64["runner_sha256"] if x64 else None,
               "chrome": chrome}
    if arm and arm.get("browser") == "chromium_snapshot":
        base = stage / "opt/kagiroi/chromium-arm64"
        catalog["chromium"] = {
            "version": arm["version"], "loader": sha256_file(stage / "usr/lib/wine/wine64-pie"),
            **{name: sha256_file(base / name) for name in ("chrome.exe", "chrome.dll", "chrome_elf.dll")}}
    if arm and "arm64" in arm:
        catalog["arm64"] = {**arm["arm64"], "loader": sha256_file(stage / "usr/lib/wine/wine64-pie")}
    files = {
        "usr/bin/wsk": (b'#!/bin/bash\nexec /usr/bin/python3.11 -I -S /opt/kagiroi/wsk.py "$@"\n', 0o755),
        "opt/kagiroi/wsk.py": (source, 0o444),
        "opt/kagiroi/wsk.json": (json.dumps(catalog, sort_keys=True).encode(), 0o444),
    }
    if chrome or catalog.get("chromium"):
        # The regular tab and the headless check open the same local document.
        # Extract it from the bytes just authenticated, without re-reading or
        # executing a launcher that a parallel build could have changed.
        pages = [ast.literal_eval(node.value) for node in ast.parse(source).body
                 if isinstance(node, ast.Assign) and len(node.targets) == 1
                 and isinstance(node.targets[0], ast.Name) and node.targets[0].id == "RENDER_PAGE"]
        if len(pages) != 1 or not isinstance(pages[0], str):
            raise ValueError("missing offline Windows browser page")
        page = pages[0]
        files["opt/kagiroi/Dawn.html"] = (page.encode(), 0o444)
    for name in files:
        path = stage / name
        if path.resolve() != stage.resolve() / name or path.is_symlink() or path.exists():
            raise ValueError(f"occupied Windows subsystem destination: {name}")
    for name, (data, mode) in files.items():
        path = stage / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as output:
            output.write(data)
            os.fchmod(output.fileno(), mode)


def write_inputs_stamp(
    out_path: Path,
    rootfs_sha256: str,
    package_digest,
    agent_workspace_remote_url,
    rust_inputs=None,
    build_helpers=False,
    app=False,
    dawn_workspace=False,
    dawn_browser=False,
    browser_font_inputs=None,
    *,
    guest_services,
    windows_guest=None,
    cpp_guest=None,
    x64_guest=None,
    package_cli=None,
    approval_digests=None,
) -> None:
    """Record what this build consumed, as plain sha256 digests of bytes.

    xtask compares these fields with its own inputs to decide whether the
    rootfs is current, by content rather than by modification time.
    """
    remote_digest = None
    if agent_workspace_remote_url is not None:
        remote_digest = hashlib.sha256(agent_workspace_remote_url.encode("utf-8")).hexdigest()
    stamp = {
        "schema": INPUTS_STAMP_SCHEMA,
        "builder_sha256": sha256_file(Path(__file__)),
        "wayland_keymap_sha256": sha256_file(DAWN_KEYMAP),
        "guest_services": guest_services,
        "codex_native_package_sha256": package_digest,
        "agent_workspace_remote_url_sha256": remote_digest,
        "rootfs_sha256": rootfs_sha256,
        "release_proof": False,
    }
    if approval_digests is not None:
        stamp["pqc_source_inputs"] = approval_digests
    if dawn_browser:
        stamp["dawn_browser_index"] = sha256_file(DAWN_BROWSER_INDEX)
        stamp["dawn_browser_engines"] = dawn_browser
    if browser_font_inputs:
        stamp["dawn_chromium_fonts"] = browser_font_inputs
    if dawn_workspace:
        stamp["dawn_codex_workspace"] = sha256_file(DAWN_HELLO_TEST)
        stamp["dawn_hello_builder"] = sha256_file(DAWN_HELLO_BUILD)
    if rust_inputs is not None:
        stamp["self_host_" + app.profile if app else "self_host_s1b" if build_helpers else "self_host_s1a"] = rust_inputs
    if package_cli is not None:
        stamp["package_cli"] = package_cli
    if windows_guest is not None:
        stamp["windows_guest"] = windows_guest
    if cpp_guest is not None:
        stamp["cpp_guest"] = cpp_guest
    if x64_guest is not None:
        stamp["x64_guest"] = x64_guest
    out_path.write_text(json.dumps(stamp, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def inputs_stamp_path(output: Path, explicit) -> Path:
    """A candidate output owns its own stamp, never the default image's."""
    return explicit if explicit is not None else output.with_name(output.name + ".inputs.json")


def validate_ipv4_literal(value: str) -> bool:
    parts = value.split(".")
    if len(parts) != 4:
        return False
    for part in parts:
        if not part or not part.isdecimal():
            return False
        if int(part) > 255:
            return False
    return True


def x64_guest_inputs(x64, label, approvals):
    # x64.inputs verifies the runner, applications, libraries and notices
    # against this manifest. Bind exactly that collection to its label.
    inputs = x64["inputs"](label)
    if approvals is not None:
        raw = x64["read"](x64["directory"](label) / "manifest.json", 65536)
        DISTRIBUTION["check_bytes"](approvals, f"x64/{label}/manifest.json", raw)
        # Locally derived tool hashes stay in the installation stamp only.
        expected = {k: v for k, v in inputs.items() if k not in ("installer_sha256", "elf_check_sha256", "wsk_sha256")}
        if json.loads(raw) != expected:
            raise ValueError("x64 guest manifest changed before installation")
    return inputs


def windows_guest_inputs(windows, approvals):
    archive = windows["BUNDLE"]
    digest = sha256_file(archive)
    runtime = windows["bundle_inputs"](archive)
    if approvals is not None and "x64" in runtime:
        # The Windows archive names a separately stored x64 collection.
        embedded = runtime["x64"]
        tools = runpy.run_path(str(Path(__file__).with_name("kagiroi_x64_guest.py")))
        if x64_guest_inputs(tools, embedded["label"], approvals) != embedded:
            raise ValueError("Windows console collection changed before installation")
    return {"bundle_sha256": digest, "runtime": runtime}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--require-distribution-approval", action="store_true",
                        help="require operator-approved ML-DSA-87 distribution inputs")
    parser.add_argument("--release", default=DEFAULT_RELEASE)
    parser.add_argument("--arch", default=DEFAULT_ARCH)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--stage", type=Path, default=DEFAULT_STAGE)
    parser.add_argument("--cache", type=Path, default=DEFAULT_CACHE)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--sha256", type=Path, default=DEFAULT_SHA256)
    parser.add_argument("--inputs-stamp", type=Path)
    parser.add_argument("--codex-native-package", type=Path)
    parser.add_argument("--codex-install-prefix", default="opt/kagiroi/codex")
    parser.add_argument("--agent-workspace-remote-url")
    parser.add_argument("--dns-nameserver", default=DEFAULT_DNS_NAMESERVER)
    self_host = parser.add_mutually_exclusive_group()
    parser.add_argument("--dawn-browser", nargs="?", const="all", choices=("all", "netsurf", "chromium", "chrome", "firefox"),
                        help="install Chromium and NetSurf together (all), or select a single browser")
    parser.add_argument("--mime-database-tool", default="update-mime-database", help="native build tool for the shared MIME data in the browser image")
    self_host.add_argument("--dawn-codex-workspace", action="store_true")
    self_host.add_argument("--self-host-s1a", action="store_true")
    self_host.add_argument("--self-host-s1b", action="store_true")
    self_host.add_argument("--self-host-s2a", action="store_true")
    self_host.add_argument("--self-host-s2b", action="store_true")
    self_host.add_argument("--self-host-s3", action="store_true")
    parser.add_argument("--x64-guest", metavar="LABEL", help="add the offline x86-64 console to a development desktop")
    self_host.add_argument("--cpp-guest", action="store_true", help="offline AArch64 development desktop with GCC C++20")
    self_host.add_argument("--windows-guest", action="store_true",
                           help="install the prepared desktop Windows profile (Win32 or ARM64 Chrome)")
    parser.add_argument("--pkg-manager", type=Path, help="include the common guest pkg CLI and this AArch64 P2 executable")
    parser.add_argument("--keep-stage", action="store_true")
    parser.add_argument("--keep-cache", action="store_true")
    args = parser.parse_args()
    if not shutil.which("bsdtar"):
        parser.error("bsdtar が必要です。libarchive のツールを導入してください"
                     "（Debian・Ubuntu は libarchive-tools、Fedora は bsdtar）。")

    approvals, approval_digests = DISTRIBUTION["read_approvals"](
        ROOT, required=args.require_distribution_approval
    )
    windows = None
    windows_inputs = None
    if args.cpp_guest and ((args.release, args.arch) != (DEFAULT_RELEASE, DEFAULT_ARCH)
                           or args.codex_native_package or args.dawn_browser or args.pkg_manager):
        parser.error("--cpp-guest requires the standalone bookworm arm64 desktop")
    x64_inputs = None
    if args.x64_guest is not None:
        if ((args.release, args.arch) != (DEFAULT_RELEASE, DEFAULT_ARCH) or args.codex_native_package
                or args.dawn_browser or args.dawn_codex_workspace or args.pkg_manager or args.windows_guest
                or args.self_host_s1a or args.self_host_s1b or args.self_host_s2a or args.self_host_s2b or args.self_host_s3):
            parser.error("--x64-guest requires the regular or C++ bookworm arm64 desktop")
        x64 = runpy.run_path(str(Path(__file__).with_name("kagiroi_x64_guest.py")))
        x64_inputs = x64_guest_inputs(x64, args.x64_guest, approvals)
    arm64_chrome = False
    if args.windows_guest:
        if (args.release, args.arch) != (DEFAULT_RELEASE, DEFAULT_ARCH):
            parser.error("--windows-guest requires Debian bookworm arm64")
        helper = Path(__file__).with_name("kagiroi_windows_guest.py")
        windows = runpy.run_path(str(helper))
        windows_inputs = windows_guest_inputs(windows, approvals)
        arm64_chrome = windows_inputs["runtime"]["schema"] == "kagiroi.windows.chrome_arm64.v1"
        if arm64_chrome and (args.dawn_browser or args.codex_native_package or args.pkg_manager):
            parser.error("Windows ARM64 Chrome requires its own desktop profile")

    if args.pkg_manager and (args.release, args.arch) != (DEFAULT_RELEASE, DEFAULT_ARCH):
        parser.error("--pkg-manager requires Debian bookworm arm64")

    if not validate_ipv4_literal(args.dns_nameserver):
        print(f"invalid --dns-nameserver: {args.dns_nameserver}", file=sys.stderr)
        return 1

    app = None
    if args.dawn_codex_workspace and args.codex_native_package is None:
        parser.error("--dawn-codex-workspace requires --codex-native-package")
    if args.self_host_s2a or args.self_host_s2b or args.dawn_codex_workspace:
        project = runpy.run_path("scripts/kagiroi_self_host_app_inputs.py")["GuestProject"]
        app = project("s2b" if args.self_host_s2b else "s2a")
    if args.self_host_s3:
        app = runpy.run_path("scripts/kagiroi_self_host_kernel_inputs.py")["KernelProject"]()
    helpers = args.self_host_s1b or app is not None
    rust_inputs = self_host_inputs(helpers, app) if args.self_host_s1a or helpers else None
    if rust_inputs and (args.release != DEFAULT_RELEASE or args.arch != DEFAULT_ARCH
                        or (args.codex_native_package and not args.dawn_codex_workspace) or args.agent_workspace_remote_url):
        raise ValueError("self-build requires the fixed token-free bookworm arm64 profile")
    if args.dawn_browser:
        if (args.release, args.arch) != ("bookworm", "arm64"):
            raise ValueError("the Dawn browser image requires bookworm arm64")
        pkgs = runpy.run_path(str(DAWN_BROWSER_INDEX))["packages"](
            parse_packages, chrome=args.dawn_browser == "chrome",
            approve=lambda role, data: DISTRIBUTION["check_bytes"](approvals, role, data),
        )
    elif args.cpp_guest or x64_inputs or arm64_chrome:
        pkgs = parse_packages(cpp_packages(args.cache, approvals))
    else:
        pkgs = parse_packages(fetch_packages(args.release, args.arch, approvals))
    if args.self_host_s3:
        # S3 embeds the rootfs in guest RAM. Its offline Cargo inputs need
        # Python, the GNU runtime and libgcc_s, previously pulled in by git.
        roots = ["bash", "ca-certificates", "libc-bin", "libgcc-s1", "python3.11-minimal"]
    else:
        # The application fixtures omit the graphics demo from their embedded rootfs.
        roots = [pkg for pkg in ROOT_PACKAGES if not app or pkg != "gtk-4-examples"]
    # The checkpoint protocol and the installed service use the standard JSON library.
    roots.append("libpython3.11-stdlib")
    if args.cpp_guest:
        roots += ["g++", "libc6-dev"]
    if arm64_chrome:
        roots.append("wine64")
        # Console-only packages need no X11 to Wayland bridge.
        runtime = windows_inputs["runtime"]
        if runtime.get("browser") != "none" or runtime.get("arm64", {}).get("gui"):
            roots += ["xwayland", "x11-utils", "x11-xkb-utils", "fonts-ipafont-gothic", "libxinerama1", "libxcomposite1",
                      "libxrandr2", "libxi6", "libxxf86vm1"]
    if args.dawn_browser:
        roots = [name for name in roots if name != "gtk-4-examples"]
        if args.dawn_browser in ("all", "netsurf"):
            roots.append("netsurf-gtk")
        if args.dawn_browser in ("all", "chromium"):
            roots.extend(["chromium", "chromium-sandbox"])
        if args.dawn_browser == "chrome":
            roots.append("google-chrome-stable")
        if args.dawn_browser == "firefox":
            roots.append("firefox-esr")
    if helpers:
        roots += ["libc6-dev"]
    resolved, missing = resolve_packages(pkgs, roots)
    missing = {m for m in missing if m not in ALLOW_MISSING}
    if missing:
        print(f"missing dependencies: {sorted(missing)}", file=sys.stderr)
        return 1

    if args.stage.exists():
        shutil.rmtree(args.stage)
    args.stage.mkdir(mode=0o700, parents=True, exist_ok=True)

    helper_tar = None
    for pkg in sorted(resolved):
        with private_snapshot(download_pkg(pkgs, pkg, args.cache), approvals) as deb:
            if approvals is not None and not matches_package(deb, pkgs[pkg]):
                raise ValueError(f"{pkg}: package changed after download")
            if pkg == "chromium-sandbox":
                helper_tar = extract_deb(deb, args.stage, chromium_sandbox=True)
            else:
                extract_deb(deb, args.stage)

    glibc_getpid = install_arm64_glibc_getpid(
        args.stage, args.release, args.arch, pkgs["libc6"]["Version"] if "libc6" in resolved else ""
    )
    prune_stage(args.stage)
    gsettings = install_gsettings(args.stage)
    browser_font_inputs = install_dawn_browser_fonts(args.stage, args.dawn_browser)
    if args.dawn_browser:
        # Chromium creates unnamed shared images here. The archive keeps
        # standard tmpfs mount-point permissions for unprivileged clients.
        shm = args.stage / "dev/shm"
        shm.mkdir(parents=True, exist_ok=True)
        shm.chmod(0o1777)
        # The architecture-independent GTK content type cache normally comes
        # from a Debian postinst. Build it from the guest's signed XML files.
        subprocess.run([args.mime_database_tool, str(args.stage / "usr/share/mime")], check=True, umask=0o022)
        if not (args.stage / "usr/share/mime/mime.cache").is_file():
            raise RuntimeError("browser image is missing its generated MIME cache")


    ensure_symlink(args.stage / "bin/sh", "/bin/bash")
    if (args.stage / "usr/bin/python3.11").exists():
        ensure_symlink(args.stage / "usr/bin/python3", "/usr/bin/python3.11")
    # 多くのローダは /lib や /lib64 を優先するため、multiarch 配下の主要ライブラリを /lib に露出する。
    multiarch = args.stage / "lib" / "aarch64-linux-gnu"
    if multiarch.exists():
        libs = (
            "libc.so.6",
            "libm.so.6",
            "libdl.so.2",
            "libpthread.so.0",
            "libtinfo.so.6",
            "libz.so.1",
            "libexpat.so.1",
        )
        for name in libs:
            if (multiarch / name).exists():
                ensure_symlink(args.stage / "lib" / name, f"/lib/aarch64-linux-gnu/{name}")
        tls_dir = multiarch / "tls"
        tls_dir.mkdir(parents=True, exist_ok=True)
        for name in libs:
            if (multiarch / name).exists():
                ensure_symlink(tls_dir / name, f"/lib/aarch64-linux-gnu/{name}")
    ensure_symlink(args.stage / "lib64", "/lib")
    ensure_symlink(args.stage / "usr/lib64", "/usr/lib")
    ensure_default_cursor_theme(args.stage)

    ensure_file(
        args.stage / "etc/passwd",
        "root:x:0:0:root:/root:/bin/bash\n",
        0o644,
    )
    ensure_file(args.stage / "etc/group", "root:x:0:\n", 0o644)
    if args.dawn_browser in ("chromium", "all"):
        ensure_desktop_account(args.stage)
    ensure_file(
        args.stage / "etc/nsswitch.conf",
        "passwd: files\n"
        "group: files\n"
        "hosts: files dns\n"
        "networks: files\n",
        0o644,
    )
    ensure_file(
        args.stage / "etc/resolv.conf",
        f"nameserver {args.dns_nameserver}\noptions timeout:1 attempts:1\n",
        0o644,
    )
    ensure_file(
        args.stage / "etc/hosts",
        "127.0.0.1 localhost kagiroi\n"
        "127.0.1.1 kagiroi\n"
        "::1 localhost ip6-localhost ip6-loopback kagiroi\n",
        0o644,
    )
    ensure_file(
        args.stage / "usr/local/ssl/openssl.cnf",
        "openssl_conf = openssl_init\n\n[openssl_init]\n",
        0o644,
    )
    (args.stage / "root").mkdir(mode=0o700, parents=True, exist_ok=True)
    (args.stage / "root").chmod(0o700)
    (args.stage / "tmp").mkdir(parents=True, exist_ok=True)
    os.chmod(args.stage / "tmp", 0o1777)
    (args.stage / "dev").mkdir(parents=True, exist_ok=True)
    for dev_name in ("null", "zero", "tty"):
        dev_path = args.stage / "dev" / dev_name
        if not dev_path.exists():
            dev_path.write_bytes(b"")
            os.chmod(dev_path, 0o666)

    extra_manifest_lines, package_digest = install_codex_native_payload(
        args.stage, args.codex_native_package, args.codex_install_prefix, approvals
    )
    extra_manifest_lines.extend(
        install_agent_workspace_git_seed(args.stage, args.agent_workspace_remote_url)
    )
    if glibc_getpid:
        extra_manifest_lines.append(glibc_getpid)
    extra_manifest_lines.extend(gsettings)
    extra_manifest_lines.append("codex_guest_git_client=true")
    extra_manifest_lines.append("codex_guest_probe_tools=true")
    extra_manifest_lines.append(f"resolv_conf_nameserver={args.dns_nameserver}")
    extra_manifest_lines.append("linux_compat_nsswitch_hosts=files,dns")
    extra_manifest_lines.append("linux_compat_nsswitch_networks=files")
    extra_manifest_lines.append("linux_compat_hosts=true")
    extra_manifest_lines.append("linux_compat_hosts_nodename=kagiroi")
    extra_manifest_lines.append("linux_compat_openssl_config=true")
    extra_manifest_lines.extend(rootfs_ca_bundle_manifest_lines(args.stage))

    if rust_inputs:
        install_self_host_seed(args.stage, helpers, app, approval_digests=approval_digests)
        if args.dawn_codex_workspace:
            install_dawn_codex_workspace(args.stage)
            extra_manifest_lines.append("dawn_codex_workspace=/workspace/kagiroi")
        if self_host_inputs(helpers, app) != rust_inputs:
            raise RuntimeError("self-build seed inputs changed during import")
        profile = app.profile if app else "s1b" if helpers else "s1a"
        extra_manifest_lines.append(f"self_host_{profile}_seed=true")
    keymap = args.stage / "usr/share/kagiroi/dawn-us.xkb"
    keymap.parent.mkdir(parents=True, exist_ok=True)
    keymap.parent.chmod(0o755)
    keymap.write_bytes(DAWN_KEYMAP.read_bytes() + b"\0")
    keymap.chmod(0o444)
    # Export just this immutable object to the compositor. The kernel verifies
    # the extent and its digest when loading the archive.
    exports = args.stage / READONLY_EXPORTS
    exports.parent.mkdir(parents=True, exist_ok=True)
    exports.write_text(f"{sha256_file(keymap)} /{keymap.relative_to(args.stage).as_posix()}\n", encoding="utf-8")
    exports.chmod(0o444)
    guest_services = install_guest_services(args.stage)
    cpp_inputs = install_cpp_guest(args.stage) if args.cpp_guest else None
    if cpp_inputs:
        extra_manifest_lines.append("cpp_guest_index_sha256=" + CPP_PACKAGES_SHA256)
    if x64_inputs:
        if x64["install"](args.stage, args.x64_guest) != x64_inputs:
            raise ValueError("x64 guest inputs changed during installation")
        extra_manifest_lines.append("x64_guest_runner_sha256=" + x64_inputs["runner_sha256"])
    if windows:
        with private_snapshot(windows["BUNDLE"], approvals) as archive:
            DISTRIBUTION["check_file"](approvals, "windows/arm64/windows-guest.zip", archive)
            if approvals is not None and sha256_file(archive) != windows_inputs["bundle_sha256"]:
                raise ValueError("Windows userland bundle changed before installation")
            windows["install"](args.stage, archive)
        if sha256_file(windows["BUNDLE"]) != windows_inputs["bundle_sha256"]:
            raise ValueError("Windows userland bundle changed during installation")
        extra_manifest_lines.append("windows_guest_bundle_sha256=" + windows_inputs["bundle_sha256"])
    if arm64_chrome or (x64_inputs and "wsk_sha256" in x64_inputs):
        install_wsk(args.stage, x64_inputs, windows_inputs["runtime"] if arm64_chrome else None)
    package_cli = None
    if args.pkg_manager:
        pkg_image = runpy.run_path(str(Path(__file__).with_name("kagiroi_pkg_image.py")))
        with private_snapshot(args.pkg_manager, approvals) as manager:
            DISTRIBUTION["check_file"](approvals, "pkg/arm64/kagiroi-pkg", manager)
            package_cli = pkg_image["install"](args.stage, manager)
        extra_manifest_lines.append("package_cli=true")

    _digest_manifest_path, digest_manifest_rows = write_rootfs_file_digest_manifest(args.stage)
    extra_manifest_lines.append(
        f"rootfs_file_digest_manifest=/{ROOTFS_FILE_DIGEST_MANIFEST.as_posix()}"
    )
    extra_manifest_lines.append(f"rootfs_file_digest_manifest_rows={digest_manifest_rows}")
    extra_manifest_lines.append("rootfs_file_digest_manifest_release_proof=false")

    if DISTRIBUTION["read_approvals"](ROOT, required=args.require_distribution_approval)[1] != approval_digests:
        raise ValueError("distribution approvals changed during the build")
    build_cpio(args.stage, args.out, helper_tar)
    write_manifest(pkgs, resolved, args.manifest, args.release, args.arch, extra_manifest_lines)
    rootfs_sha256 = write_sha256(args.out, args.sha256)
    write_inputs_stamp(
        inputs_stamp_path(args.out, args.inputs_stamp),
        rootfs_sha256,
        package_digest,
        args.agent_workspace_remote_url,
        rust_inputs,
        helpers,
        app,
        args.dawn_codex_workspace,
        args.dawn_browser,
        browser_font_inputs,
        guest_services=guest_services,
        windows_guest=windows_inputs,
        cpp_guest=cpp_inputs,
        x64_guest=x64_inputs,
        package_cli=package_cli,
        approval_digests=approval_digests,
    )

    if not args.keep_stage:
        shutil.rmtree(args.stage)
    if not args.keep_cache:
        shutil.rmtree(args.cache, ignore_errors=True)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
