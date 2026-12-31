"""Resolve data dependencies from explicitly supplied, pinned Debian archives.

Only read regular files. No installation, maintainer script or host search path.
The first archive for each dependency branch must actually contain the supplied
main executable, a companion, or one of the shared objects in their closure.
"""
from functools import lru_cache
from types import MappingProxyType
import io
import lzma
from pathlib import Path
import re
import runpy
import subprocess
import tarfile

import bundle
from evolution import resources
from evolution.image import check, file_sha, regular
from probe import digest

MAX_ARCHIVE = 32 << 20
MAX_SOURCES = 24


@lru_cache(maxsize=1)
def _parsed(raw, parser_path):
    # Repeated rounds must still check the current content digest before
    # any cache lookup. No archive or selected member is cached here.
    parse = runpy.run_path(parser_path)["parse_packages"]
    entries = parse(lzma.decompress(raw).decode("utf-8"))
    return MappingProxyType({k: MappingProxyType(v) for k, v in entries.items()})


def local_index():
    tools = runpy.run_path(str(bundle.ROOT / "scripts/build_compat_rootfs.py"))
    sha = tools["CPP_PACKAGES_SHA256"]
    index = bundle.ROOT / tools["DEFAULT_CACHE"] / (sha + ".xz")
    regular(index)
    raw = index.read_bytes()
    check(digest(raw) == sha, "unexpected local Debian index")
    return sha, _parsed(raw, str(bundle.ROOT / "scripts/build_compat_rootfs.py"))


VERSION = re.compile(r"(?:[0-9]+:)?[0-9][0-9a-zA-Z+.~-]*(?<!-)")
DEPENDENCY = re.compile(
    r"([a-z0-9][a-z0-9+.-]*)(?::(arm64|any))?(?:\s*\((<<|<=|=|>=|>>)\s*([^) ]+)\))?"
)


def _order(c):
    # In Debian versions '~' precedes even the end of a run. Letters
    # precede punctuation and numeric runs compare by value.
    if c == "~":
        return -1
    if not c or c.isdigit():
        return 0
    return ord(c) + (0 if c.isalpha() else 256)


def _part(a, b):
    while a or b:
        while (a and not a[0].isdigit()) or (b and not b[0].isdigit()):
            diff = _order(a[:1]) - _order(b[:1])
            if diff:
                return diff
            a, b = a[1:], b[1:]
        x, y = re.match(r"[0-9]*", a)[0], re.match(r"[0-9]*", b)[0]
        diff = int(x or 0) - int(y or 0)
        if diff:
            return diff
        a, b = a[len(x):], b[len(y):]
    return 0


def _split(version):
    epoch, sep, rest = version.partition(":")
    if not sep:
        epoch, rest = "0", version
    upstream, sep, revision = rest.rpartition("-")
    return int(epoch), upstream if sep else rest, revision if sep else "0"


def satisfies(actual, relation, required):
    if not relation:
        return True
    if not VERSION.fullmatch(actual) or not VERSION.fullmatch(required):
        return False
    e, a, r = _split(actual)
    f, b, s = _split(required)
    diff = e - f or _part(a, b) or _part(r, s)
    return {"<<": diff < 0, "<=": diff <= 0, "=": diff == 0,
            ">=": diff >= 0, ">>": diff > 0}[relation]


def requirements(package, qualifier):
    """Each standalone bound on one name must hold at the same pinned version."""
    groups = {}
    for field in ("Pre-Depends", "Depends"):
        for entry in package.get(field, "").split(","):
            match = DEPENDENCY.fullmatch(entry.strip())
            if match:
                name, arch, relation, version = match.groups()
                if arch is None or arch == qualifier:
                    groups.setdefault(name, []).append((relation, version))
    return groups.items()


def dependencies(package, index):
    """Name candidates from each declaration. Check the joint graph before reading."""
    for field in ("Pre-Depends", "Depends"):
        for name, bounds in requirements({field: package.get(field, "")}, "any"):
            info = index.get(name)
            if info is None or info["Architecture"] != "all":
                continue
            # A strict bound can narrow an existing data grant, never add one.
            if (any(op in (None, "=", ">=", "<=") for op, _ in bounds)
                    and all(satisfies(info["Version"], op, v) for op, v in bounds)):
                yield name


def validate_versions(index, paths, architecture):
    """A different parent or declaration must not override a missing constraint."""
    for parent in paths:
        for name, bounds in requirements(index[parent], "any" if architecture == "all" else "arm64"):
            if name in paths and index[name]["Architecture"] == architecture:
                check(all(satisfies(index[name]["Version"], op, v) for op, v in bounds),
                      "conflicting dependency versions for " + name)


def _data_graph(index, selected, depots):
    # Resolve and check all metadata before reading any dependency archive.
    queue, links = sorted(selected), []
    for name in queue:
        for child in sorted(set(dependencies(index[name], index))):
            if child not in selected:
                basename = Path(index[child]["Filename"]).name
                found = [d / basename for d in depots if (d / basename).exists() or (d / basename).is_symlink()]
                if not found:
                    continue
                check(len(found) == 1, "ambiguous data dependency")
                check(len(selected) < MAX_SOURCES, "too many package data sources")
                selected[child] = found[0]
                queue.append(child)
            links.append([name, child])
    validate_versions(index, selected, "all")
    return queue, links


def archive(path, info):
    # Inspect metadata before filtering regular files. An additional symlink,
    # script or oversized member in bin/ also requires explicit selection.
    regular(path)
    check(path.stat().st_size == int(info["Size"]) <= MAX_ARCHIVE, "wrong package size")
    blob = path.read_bytes()
    check(digest(blob) == info["SHA256"], "wrong package hash")
    data = subprocess.run(["bsdtar", "-xOf", "-", "data.tar.*"], input=blob, check=True,
                          stdout=subprocess.PIPE, timeout=60).stdout
    with tarfile.open(fileobj=io.BytesIO(data), mode="r|*") as archive:
        for item in archive:
            name = item.name.removeprefix("./")
            if not item.isdir() and all(s not in ("", ".", "..") for s in name.split("/")):
                yield archive, item, name


def members(path, info):
    for stream, item, name in archive(path, info):
        if not item.isreg() or item.size <= 0:
            continue
        if name.startswith(("usr/bin/", "bin/", "usr/lib/", "lib/")):
            if info["Architecture"] == "arm64" and item.size <= MAX_ARCHIVE:
                yield "elf", name, stream.extractfile(item).read()
        elif (name.startswith("usr/share/") and item.size <= resources.MAX_FILE
              and item.mode & 0o111 == 0 and resources.accepted(name[10:])):
            raw = stream.extractfile(item).read()
            if not raw.startswith((b"#!", b"\x7fELF")):
                yield "data", name[10:], raw


def collect(index_sha, index, arguments, depots, allowed, paths=(), *, origins=(), permit_empty=False):
    check((arguments or origins) and len(arguments) <= MAX_SOURCES, "supply at least one originating --deb")
    check(len(paths) <= resources.MAX_FILES and all(map(resources.accepted, paths))
          and len(set(paths)) == len(paths), "invalid package data selection")
    selected_paths = frozenset(paths)
    by_hash = {p["SHA256"]: name for name, p in index.items() if p.get("Architecture") == "arm64"}
    selected = {}
    # Explicit archives must remain distinct. Executables can share a
    # package or library, so coalesce inferred origins by pinned digest.
    for explicit, archives in ((True, arguments), (False, origins)):
        for path in archives:
            regular(path)
            check(path.stat().st_size <= MAX_ARCHIVE, "oversized package")
            name = by_hash.get(file_sha(path))
            check(name and (not explicit or name not in selected), "expected a distinct pinned ARM64 origin")
            selected.setdefault(name, path)
            check(len(selected) <= MAX_SOURCES, "too many package data sources")
    for directory in depots:
        check(directory.is_dir() and not directory.is_symlink(), "expected a package directory")

    queue, links = _data_graph(index, selected, depots)
    files, data, used, matches = {}, {}, {}, {}
    total = 0
    for name in queue:
        info = index[name]
        used[name] = info["SHA256"]
        for kind, member, raw in members(selected[name], info):
            key = digest(raw)
            if kind == "elf":
                if key in allowed and raw.startswith(b"\x7fELF"):
                    matches.setdefault(name, {})[member] = key
                continue
            if selected_paths and member not in selected_paths:
                continue
            check(member not in files, "duplicate package data")
            files[member] = {"package": info["SHA256"], "bytes": len(raw), "sha256": key}
            data[member] = raw
            total += len(raw)
            check(len(files) <= resources.MAX_FILES and total <= resources.MAX_TOTAL,
                  "too much package data")
        check(info["Architecture"] == "all" or name in matches,
              "package not bound to the executable closure")
    check(used.keys() == selected.keys(), "data package outside the declared dependencies")
    check(not selected_paths or files.keys() == selected_paths, "unavailable package data selection")
    if files or not permit_empty:
        resources.validate(files)
    return {"index": index_sha, "packages": used, "sources": matches, "edges": links,
            "selection": sorted(selected_paths) or "eligible", "files": files}, data


def resolve(archives, depots, program, providers, paths=(), *, tools=(), origins=()):
    allowed = {item["sha256"] for item in (program, *tools, *providers.values())}
    return collect(*local_index(), archives, depots, allowed, paths, origins=origins)


def stage(folder, data):
    for name, raw in data.items():
        check(resources.accepted(name), "bad data path")
        path = folder / "share" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as f:
            check(f.write(raw) == len(raw), "short data file")
        path.chmod(0o444)
