"""Select ARM64 ELF inputs from local packages without installing anything.

The package graph limits where we can look. Only actual DT_NEEDED names
decide which libraries are sent to the guest. The caller must check every
unresolved name against the target root filesystem.
"""
from pathlib import Path
import struct

from elf import dynamic, soname
from evolution import debian
from evolution.debian import satisfies as _satisfies
from evolution.image import check, file_sha, regular
from probe import digest


BIN = ("bin", "usr/bin")
LIB = ("lib", "usr/lib", "lib/aarch64-linux-gnu", "usr/lib/aarch64-linux-gnu")
MAX_CANDIDATES = 128 << 20


def _dependencies(info, index):
    # No virtual packages, guessing among alternatives, or cross-arch
    # substitutions. An unsupported edge never adds a search location.
    for name, bounds in debian.requirements(info, "arm64"):
        package = index.get(name)
        if (package and package["Architecture"] == "arm64"
                and all(_satisfies(package["Version"], op, v) for op, v in bounds)):
            yield name


def _graph(index, root, archive, depots):
    paths = {root: archive}
    edges = []
    queue = [root]
    for parent in queue:
        for name in sorted(set(_dependencies(index[parent], index))):
            if name not in paths:
                basename = Path(index[name]["Filename"]).name
                found = [d / basename for d in depots
                         if (d / basename).exists() or (d / basename).is_symlink()]
                if not found:
                    continue
                check(len(found) == 1, "ambiguous package dependency " + name)
                check(len(paths) < debian.MAX_SOURCES, "too many package sources")
                paths[name] = found[0]
                queue.append(name)
            edges.append([parent, name])
    debian.validate_versions(index, paths, "arm64")
    return paths, edges


def _command(raw):
    # dynamic() checks the complete program header table first. A DSO
    # dropped into bin/ is not automatically an executable.
    _, needed = dynamic(raw)
    entry, offset = struct.unpack_from("<QQ", raw, 24)
    count = struct.unpack_from("<H", raw, 56)[0]
    for i in range(count):
        kind, flags, _, va, _, size, memory, _ = struct.unpack_from("<IIQQQQQQ", raw, offset + i * 56)
        if kind == 1 and flags & 1 and entry and va <= entry < va + min(size, memory):
            return needed
    raise ValueError("missing executable ELF entry point")


def _candidates(paths, index, root, member):
    entry = None
    libraries = {}
    total = 0
    for package, path in paths.items():
        seen = set()
        for archive, item, name in debian.archive(path, index[package]):
            directory, _, basename = name.rpartition("/")
            command = package == root and directory in BIN and member in (None, name, basename)
            if not command and directory not in LIB:
                continue
            if command:
                check(entry is None, "ambiguous executable, specify the exact member")
                check(item.isreg() and item.mode & 0o111, "expected a regular executable")
            elif not item.isreg():
                continue
            check(name not in seen, "duplicate package member")
            seen.add(name)
            stream = archive.extractfile(item)
            head = stream.read(18)
            if not command and (not head.startswith(b"\x7fELF") or head[16:18] != b"\x03\0"):
                continue
            check(0 < item.size <= debian.MAX_ARCHIVE, "bad package member size")
            total += item.size
            check(total <= MAX_CANDIDATES, "package ELF budget exceeded")
            raw = head + stream.read()
            check(len(raw) == item.size, "short package member")
            if command:
                entry = (package, name, raw)
            else:
                actual, needed = dynamic(raw)
                if actual:
                    libraries.setdefault(actual, []).append((package, name, raw, needed))
    check(entry is not None, "executable absent from bin/ and usr/bin/")
    return entry, libraries


def _source(package, member, raw, needed):
    return {"package": package, "member": member, "sha256": digest(raw), "needed": list(needed)}


def resolve(archive: Path, depots: list[Path], member: str | None = None):
    """Resolve one executable. Supply explicit depot paths even for sibling packages."""
    check(member is None or isinstance(member, str), "invalid package member")
    regular(archive)
    check(archive.stat().st_size <= debian.MAX_ARCHIVE, "oversized package")
    for directory in depots:
        check(directory.is_dir() and not directory.is_symlink(), "expected a package directory")
    sha, index = debian.local_index()
    key = file_sha(archive)
    matches = [name for name, p in index.items()
               if p.get("Architecture") == "arm64" and p["SHA256"] == key]
    check(len(matches) == 1, "expected one pinned ARM64 archive")
    root = matches[0]
    paths, edges = _graph(index, root, archive, depots)
    # _archive checks the size and digest of the exact bytes read
    # for every source, including the original archive, before returning ELF data.
    (_, name, raw), libraries = _candidates(paths, index, root, member)
    imports = _command(raw)
    source = _source(root, name, raw, imports)
    entry = {"command": soname(name.rsplit("/", 1)[1]), "sha256": source["sha256"], "raw": raw}
    receipt = {"schema": "kagiroi.abi_packages.v1", "index": sha,
               "packages": {p: index[p]["SHA256"] for p in paths}, "edges": edges,
               "entry": source, "providers": {}}
    queue = list(imports)
    providers, used, missing = {}, {root}, set()
    for lib in queue:
        if lib in providers or lib in missing:
            continue
        choices = libraries.get(lib)
        if not choices:
            missing.add(lib)
            continue
        check(len(choices) == 1, "ambiguous SONAME " + lib)
        owner, path, data, children = choices[0]
        item = _source(owner, path, data, children)
        providers[lib] = {"sha256": item["sha256"], "raw": data}
        receipt["providers"][lib] = item
        used.add(owner)
        queue.extend(children)
    receipt["unresolved"] = sorted(missing)
    origins = [archive] + [paths[p] for p in sorted(used - {root})]
    return entry, providers, origins, receipt
