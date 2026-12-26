"""Read-only source and locked registry inputs for guest application and service builds."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import tempfile
import tomllib

SUPPORT = Path("xtask/support/self_host")
COMMON_MEMBERS = tuple(map(Path, (
    "abi", "libraryOS/common", "libraryOS/kagiroi_rt", "libraryOS/linux_compat",
    "libraryOS/vfs", "kagiroi_test",
)))
PROBE = Path("xtask/support/self_host/version_check_probe.rs")
VERSION_CHECK = "version_check-0.9.5"
# kex_wire.rs includes both files unconditionally. The second may be empty.
# Keep the allowlist local to the ABI crate and leave other data files out.
ABI_WIRE_INPUTS = (
    Path("abi/src/kex_dev_ml_dsa_87.pub"),
    Path("abi/src/kex_release_ml_dsa_87.spki"),
)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def registry_inputs(lock):
    with lock.open("rb") as f:
        packages = tomllib.load(f)["package"]
    result = {}
    for row in packages:
        if "source" in row:
            if row["source"] != "registry+https://github.com/rust-lang/crates.io-index":
                raise ValueError("unexpected dependency source")
            name = f"{row['name']}-{row['version']}.crate"
            if Path(name).name != name or name in result:
                raise ValueError("invalid dependency identity")
            result[name] = row["checksum"]
    return result


def verify_archive(path, checksum):
    if path.is_symlink() or not path.is_file() or sha(path) != checksum:
        raise ValueError(f"archive missing, indirect or different from lock: {path}")


def stage_registry_cache(archives, cache):
    """Copy only pinned crates. Failures must leave the cache safe to retry."""
    missing = []
    for path, checksum in archives.items():
        source = cache / path.name
        verify_archive(source, checksum)
        if path.parent.resolve() != path.parent.absolute():
            raise ValueError(f"indirect archive directory: {path.parent}")
        if path.is_symlink() or path.exists():
            verify_archive(path, checksum)
        else:
            missing.append((source, path, checksum))

    for source, path, checksum in missing:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent, prefix=".stage-") as tmp:
            staged = Path(tmp) / path.name
            with source.open("rb") as inp, staged.open("xb") as out:
                shutil.copyfileobj(inp, out)
            verify_archive(staged, checksum)
            # A concurrent preparer may have published this crate first.
            # Linking within the destination filesystem never replaces it.
            try:
                os.link(staged, path)
            except FileExistsError:
                pass
            verify_archive(path, checksum)


def repo_files(members):
    # Include working-tree source (including newly added modules) and reject
    # links. Never copy a target directory or a precompiled project artifact.
    # libos_common::pkg_source embeds the catalog relative to the source tree.
    files = [Path("gen/libos_xchan.rs"), Path("apps/pkg/catalog.tsv")]
    for directory in members:
        if directory == Path("abi"):
            for path in ABI_WIRE_INPUTS:
                if any(p.is_symlink() for p in (directory, directory / "src", path)) or not path.is_file():
                    raise ValueError(f"missing, indirect or non-regular ABI input: {path}")
                files.append(path)
        # Rust also embeds Python helpers and the Dawn keymap at compile time.
        source = (p for p in (directory / "src").rglob("*")
                  if p.suffix in (".rs", ".py", ".xkb"))
        sources = [directory / "Cargo.toml", *source, *(directory / "tests").rglob("*.rs")]
        sources.extend(p for p in (directory / "build.rs", directory / "linker.ld") if p.exists())
        for path in sorted(sources):
            if path.resolve() != Path.cwd() / path:
                raise ValueError(f"symlink in app source: {path}")
            if path.is_file():
                files.append(path)
    return files


def workspace(members):
    text = Path("Cargo.toml").read_text()
    sections = re.split(r"(?m)(?=^\[)", text)
    # Preserve the repository's inherited version, edition, lints and
    # dependency specifications. Only this application's members are selected.
    inherited = [s for s in sections if s.startswith(("[workspace.package]",
                  "[workspace.lints.", "[workspace.dependencies]"))]
    data = ('[workspace]\nresolver = "3"\nmembers = '
            + json.dumps([str(p) for p in members]) + '\n' + ''.join(inherited)
            + '\n[profile.dev]\npanic = "abort"\ndebug = 0\nincremental = false\n'
              'codegen-units = 1\nstrip = "symbols"\n')
    return data.encode()


class GuestProject:
    def __init__(self, profile):
        self.profile = profile
        if profile == "s2a":
            self.package = Path("apps/hello_world")
            extra = ()
        elif profile == "s2b":
            self.package = Path("libraryOS/diagnosticsos")
            extra = (Path("libraryOS/kagiroi_compat_rt"), Path("crates/remoteops_auth_protocol"))
        else:
            raise ValueError(f"unknown guest build profile: {profile}")
        self.members = (self.package, *COMMON_MEMBERS, *extra)
        self.drivers = (SUPPORT / (profile + "_guest.py"), SUPPORT / "s2a_project.py")
        self.lock = SUPPORT / (profile + ".Cargo.lock")
        self.archive_dir = Path("dist/compat/self-host-" + profile)

    def archives(self):
        pinned = registry_inputs(Path("Cargo.lock"))
        selected = registry_inputs(self.lock)
        # The path patch retains the exact signed-off registry archive as its base.
        archive = VERSION_CHECK + ".crate"
        selected[archive] = pinned[archive]
        if not selected or any(pinned.get(k) != v for k, v in selected.items()):
            raise ValueError("app dependency differs from repository Cargo.lock")
        return {self.archive_dir / k: v for k, v in selected.items()}

    def snapshot(self):
        files = [Path(__file__).resolve().relative_to(Path.cwd()), Path("Cargo.toml"),
                 Path("Cargo.lock"), self.lock, *self.drivers, PROBE, *repo_files(self.members)]
        digests = {str(p): sha(p) for p in files}
        for path, checksum in self.archives().items():
            verify_archive(path, checksum)
            digests[str(path)] = checksum
        return digests

    def install_probe(self, prefix):
        original = prefix / (self.profile + "-vendor") / VERSION_CHECK
        port = prefix / (self.profile + "-version-check")
        shutil.copytree(original, port, ignore=shutil.ignore_patterns(".cargo-checksum.json"))
        src = port / "src/lib.rs"
        data = src.read_text()
        # The package came from the verified .crate, and only this function is replaced.
        start = data.index("fn get_version_and_date()")
        end = data.index("\n}", start) + 2
        src.write_text(data[:start] + PROBE.read_text().rstrip() + data[end:])

    def install_workspace(self, dest):
        files = repo_files(self.members)
        dest.mkdir()
        (dest / "Cargo.toml").write_bytes(workspace(self.members))
        (dest / "app-workspace.toml").write_bytes(workspace([self.package]))
        shutil.copyfile(self.lock, dest / "Cargo.lock")
        (dest / "app-files.json").write_text(json.dumps([str(p.relative_to(self.package)) for p in files if p.is_relative_to(self.package)]))
        for src in files:
            out = dest / src
            out.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(src, out)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", choices=("s2a", "s2b"), default="s2a")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--stamp", action="store_true")
    mode.add_argument("--registry-cache", type=Path)
    args = parser.parse_args()
    project = GuestProject(args.profile)
    if args.stamp:
        print(json.dumps(project.snapshot(), sort_keys=True))
    else:
        stage_registry_cache(project.archives(), args.registry_cache)
