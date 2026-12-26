"""Materialize the source closure of the fixed AArch64 guest image, without build outputs."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import runpy
import subprocess
import tempfile
import tomllib
import zipfile

ROOT = Path(__file__).resolve().parents[1]
PACK_SOURCE = Path("xtask/src/cmd/kex/encoding.rs")
BUILDER = Path("xtask/src/cmd/build.rs")
GENERATOR = Path("xtask/src/cmd/regen.rs")
SEED_ROOTS = ("displayos", "orchestratoros", "linux_compat_guest_app", "kagiroi_kernel", "kagiroi_guest_image_pack")


def read_manifest(path):
    with path.open("rb") as f:
        return tomllib.load(f)


def selected_members(root):
    manifest = read_manifest(root / "Cargo.toml")
    members = {Path(path) for path in manifest["workspace"]["members"]}
    packages = {}
    by_name = {}
    for directory in members:
        package = read_manifest(root / directory / "Cargo.toml")
        name = package["package"]["name"]
        if name in by_name:
            raise ValueError(f"ambiguous package {name}")
        by_name[name] = directory
        packages[directory] = package
    # Source of the exact base-program list used by the native xtask build.
    text = (root / BUILDER).read_text()
    decl = re.search(r'const GUEST_BASE_PROGRAMS: \[&str; (\d+)\] = \[(.*?)\];', text, re.S)
    if not decl:
        raise ValueError("missing AArch64 base-program inventory")
    entries = [part.strip() for part in decl[2].split(",") if part.strip()]
    if len(entries) != int(decl[1]) or any(not re.fullmatch(r'"[a-z0-9_]+"', part) for part in entries):
        raise ValueError("unsupported base-program inventory")
    base = [json.loads(part) for part in entries]
    if len(base) != len(set(base)):
        raise ValueError("duplicate base program")
    remaining = [by_name[name] for name in [*base, *SEED_ROOTS]]
    selected = set()
    while remaining:
        directory = remaining.pop()
        if directory in selected:
            continue
        selected.add(directory)
        package = packages[directory]
        for config in [package, *package.get("target", {}).values()]:
            for kind in ("dependencies", "build-dependencies", "dev-dependencies"):
                for name, dep in config.get(kind, {}).items():
                    parent = root / directory
                    if isinstance(dep, dict) and dep.get("workspace"):
                        parent = root
                        dep = manifest["workspace"]["dependencies"][name]
                    if isinstance(dep, dict) and "path" in dep:
                        local = (parent / dep["path"]).resolve().relative_to(root)
                        if local not in members:
                            raise ValueError(f"dependency outside the source workspace: {local}")
                        remaining.append(local)
    return base, sorted(selected)


def source_paths(root, members):
    # libos_common embeds this file outside its Cargo package directory.
    scoped = [*map(str, members), "gen", "apps/pkg/catalog.tsv",
              str(PACK_SOURCE), str(GENERATOR), "kxps.toml", "rust-toolchain.toml"]
    output = subprocess.check_output(["git", "-C", root, "ls-files", "--cached",
                                      "--others", "--exclude-standard", "-z", "--", *scoped])
    paths = sorted({Path(raw.decode()) for raw in output.split(b"\0") if raw})
    for path in paths:
        # gen/kex and target contain executable outputs. Only declarative
        # source generation inputs/outputs are read from the gen directory.
        if path.parts[0] == "gen" and path.suffix != ".rs" and path.name != "orch_topology.toml":
            continue
        if any(part in ("target", ".git", "out") for part in path.parts) or (".cargo" in path.parts and path.parts[-2:] != (".cargo", "config.toml")):
            raise ValueError(f"unexpected generated path: {path}")
        if path.suffix.lower() in {".kex", ".rlib", ".rmeta", ".elf", ".o", ".a", ".so", ".dylib", ".cpio", ".exe"}:
            raise ValueError(f"compiled member in guest sources: {path}")
        if not (root / path).is_file() or (root / path).resolve() != root / path:
            raise ValueError(f"missing or indirect guest source: {path}")
        yield path


def workspace(root, members):
    text = (root / "Cargo.toml").read_text()
    sections = re.split(r"(?m)(?=^\[)", text)
    retained = [section for section in sections if section.startswith(("[workspace.package]",
                "[workspace.dependencies]", "[workspace.lints.", "[profile."))]
    return ("[workspace]\nresolver = \"3\"\nmembers = "
            + json.dumps(list(map(str, members))) + "\n" + "".join(retained)).encode()


COMMON = runpy.run_path(str(ROOT / "scripts/kagiroi_self_host_app_inputs.py"))
SUPPORT = Path("xtask/support/self_host")
RUSTC_VERSION_OUTPUT = SUPPORT / "rustc_version_output.rs"


# The pinned GNU std chooses fork/exec for a PATH-selected compiler with
# an explicit child PATH. Keep the real probe, its arguments, status and
# stdout. Each audited call site is identified in its original locked crate.
COMPILER_PROBES = {
    "anyhow": ("1.0.102", "build.rs", (("Command::new(rustc.next().unwrap())", 1), ("Command::new(rustc)", 1))),
    "crc32fast": ("1.5.0", "build.rs", (('Command::new(env::var_os("RUSTC")?)', 1),)),
    "libc": ("0.2.186", "build.rs", (("Command::new(rustc)", 2), ("Command::new(wrapper)", 1))),
    "proc-macro2": ("1.0.106", "build.rs", (("Command::new(rustc.next().unwrap())", 1), ("Command::new(rustc)", 1))),
    "quote": ("1.0.45", "build.rs", (("Command::new(rustc)", 1),)),
    "rustc_version": ("0.4.1", "src/lib.rs", (("Command::new(rustc)", 1), ("Command::new(wrapper)", 1))),
    "serde": ("1.0.228", "build.rs", (("Command::new(rustc)", 1),)),
    "serde_core": ("1.0.228", "build.rs", (("Command::new(rustc)", 1),)),
    "zerocopy": ("0.8.48", "build.rs", (("Command::new(rustc_cmd_name)", 1),)),
}


class KernelProject:
    profile = "s3"
    lock = SUPPORT / "s3.Cargo.lock"
    cargo_groups = SUPPORT / "s3_cargo_groups.json"
    codegen_pin = SUPPORT / "s3_codegen_macro.json"
    drivers = (SUPPORT / "s3_guest.py", SUPPORT / "s3_image.py", SUPPORT / "s3_sources.py",
               SUPPORT / "s3_macro.py", SUPPORT / "s3_rustc_adapter.rs", SUPPORT / "s5_probe.rs",
               SUPPORT / "s3_updater.py", SUPPORT / "s3_delta.rs", SUPPORT / "s3_features.py",
               SUPPORT / "s3_swap.py", SUPPORT / "s3_packer.py")
    swap_inputs = (Path("swapd.py"), Path("bundle.py"),
                   Path("packages/counter-1.0.0/kagiroi-package.toml"),
                   Path("packages/counter-1.0.0/bin/counter.py"))
    max_archive = 4 * 1024 * 1024
    max_unpacked = 48 * 1024 * 1024

    def __init__(self):
        self.base, self.members = selected_members(ROOT)

    def archives(self):
        pinned = COMMON["registry_inputs"](ROOT / "Cargo.lock")
        selected = COMMON["registry_inputs"](ROOT / self.lock)
        version_check = COMMON["VERSION_CHECK"] + ".crate"
        locked_ports = [f"{name}-{row[0]}.crate" for name,row in COMPILER_PROBES.items()]
        for archive in [version_check, *locked_ports]:
            selected[archive] = pinned[archive]
        if not selected or any(pinned.get(name) != value for name, value in selected.items()):
            raise ValueError("guest lock differs from the repository registry pins")
        return {Path("dist/compat/self-host-s3") / name: digest for name, digest in selected.items()}

    def manifest(self):
        patches = [f'{name} = {{ path = "../s3-probes/{name}-{details[0]}" }}'
                   for name,details in COMPILER_PROBES.items()]
        return (workspace(ROOT, self.members) + b'\n[patch.crates-io]\nversion_check = { path = "../s3-version-check" }\n'
                + ("\n".join(patches) + "\n").encode())

    def macro_seed(self):
        # Cargo's unit filenames depend on the compiler configuration. Keep
        # each independently compiled and verified macro with its own profile.
        driver = ROOT / SUPPORT / "s1b_guest.py"
        lock = ROOT / self.lock
        profile = hashlib.sha256(bytes.fromhex(COMMON["sha"](driver)) + bytes.fromhex(COMMON["sha"](lock))).hexdigest()
        store = Path("dist/compat") / ("self-host-s3-macros-" + profile)
        if not store.exists():
            return []
        if store.resolve() != ROOT / store:
            raise ValueError("indirect guest macro store")
        result = []
        for slot in sorted(store.iterdir()):
            if (not re.fullmatch(r"libserde_derive-[0-9a-f]{16}\.so",slot.name)
                    or slot.resolve()!=ROOT/slot or not slot.is_dir()):
                raise ValueError("invalid guest macro slot")
            module, record = slot/"module.so", slot/"evidence.json"
            if any(p.resolve()!=ROOT/p or not p.is_file() for p in (module,record)):
                raise ValueError("indirect guest macro input")
            evidence = json.loads(record.read_bytes())
            if (evidence["filename"]!=slot.name or evidence["package"]!="serde_derive@1.0.228"
                    or evidence["profile_sha256"]!=profile or evidence["bytes"]!=module.stat().st_size or not 64<=evidence["bytes"]<=24<<20
                    or evidence["sha256"]!=COMMON["sha"](module) or evidence["lock_sha256"]!=COMMON["sha"](ROOT/self.lock)):
                raise ValueError("invalid guest macro evidence")
            result.append((module,record))
        return result

    def snapshot(self):
        inputs = set(source_paths(ROOT, self.members)) | {self.cargo_groups, self.codegen_pin}
        inputs.update(Path("apps/live_swap")/p for p in self.swap_inputs)
        for module,record in self.macro_seed():
            inputs.update((module,record))
        inputs.update((Path(".cargo/config.toml"), Path("Cargo.toml"), Path("Cargo.lock"), BUILDER, self.lock, COMMON["PROBE"], RUSTC_VERSION_OUTPUT,
                       Path("scripts/kagiroi_self_host_kernel_inputs.py"), Path("scripts/kagiroi_self_host_app_inputs.py"),
                       Path("dist/compat/self-host-s1a/llvm-tools-nightly-aarch64-unknown-linux-gnu.tar.xz"),
                       *self.drivers))
        digests = {str(path): COMMON["sha"](ROOT / path) for path in sorted(inputs)}
        digests["s3-project-workspace"] = hashlib.sha256(self.manifest()).hexdigest()
        for path, expected in self.archives().items():
            COMMON["verify_archive"](ROOT / path, expected)
            digests[str(path)] = expected
        return digests

    def install_probe(self, prefix):
        COMMON["GuestProject"].install_probe(self, prefix)
        for name in self.swap_inputs:
            destination = prefix/"s3-swap"/name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT/"apps/live_swap"/name, destination)
        macros = self.macro_seed()
        if macros:
            directory = prefix / "s3-proc-macros"
            directory.mkdir()
            for module, _ in macros:
                shutil.copyfile(module, directory / module.parent.name)
        ports = prefix / "s3-probes"
        ports.mkdir()
        for name,(version,relative,sites) in COMPILER_PROBES.items():
            package = name + "-" + version
            destination = ports / package
            (prefix / "s3-vendor" / package).rename(destination)
            (destination / ".cargo-checksum.json").unlink()
            script = destination / relative
            source = script.read_text()
            for site, count in sites:
                if source.count(site) != count:
                    raise ValueError(f"compiler probe changed: {package}/{relative}")
                # Keep the command owned where the unmodified Cargo helper expects it.
                source = source.replace(site, '{ let mut probe = ' + site +
                     '; probe.env("PATH", "/opt/kagiroi/rust/bin:/tmp/k237-s3/bin"); probe }')
            if name == "rustc_version":
                # Keep for_command's public behavior for user-supplied Commands. Only
                # version_meta's Cargo-selected command uses the guest capture routine.
                dispatch = "    VersionMeta::for_command(cmd)"
                if source.count(dispatch) != 1:
                    raise ValueError("pinned rustc_version metadata entry changed")
                source = source.replace(dispatch, "    kagiroi_version_meta(cmd)")
                source += "\n" + (ROOT / RUSTC_VERSION_OUTPUT).read_text()
            script.write_text(source)

    def original_tree_sha256(self):
        """Hash the exact source names and bytes the unmodified guest should verify."""
        prepare = runpy.run_path(str(ROOT / SUPPORT / "s3_sources.py"))["prepare"]
        with tempfile.TemporaryDirectory() as directory:
            seed = Path(directory) / "seed"
            self.install_workspace(seed)
            manifest = prepare(seed, Path(directory) / "checkout")
        digest = hashlib.sha256()
        for name, value in sorted(manifest.items()):
            digest.update(name.encode() + b"\0" + bytes.fromhex(value))
        return digest.hexdigest()

    def install_workspace(self, destination):
        destination.mkdir(parents=True, exist_ok=False)
        # The source tree is already copied to the private disk before Cargo runs.
        # Keep only its compressed form in the permanent RAM-backed boot image.
        recorded = {}
        with zipfile.ZipFile(destination / "sources.zip", "x") as bundle:
            for source in source_paths(ROOT, self.members):
                data = (ROOT / source).read_bytes()
                name = source.as_posix()
                recorded[name] = hashlib.sha256(data).hexdigest()
                # ZipInfo's fixed timestamp makes the bytes independent of checkout mtimes.
                bundle.writestr(zipfile.ZipInfo(name), data, compress_type=zipfile.ZIP_DEFLATED)
        (destination / "Cargo.toml").write_bytes(self.manifest())
        shutil.copyfile(ROOT / self.lock, destination / "Cargo.lock")
        for name in ["Cargo.toml","Cargo.lock"]:
            recorded[name] = COMMON["sha"](destination / name)
        (destination / "guest-source-files.json").write_text(json.dumps(recorded,sort_keys=True))
        (destination / "guest-profile.json").write_text(json.dumps(
            {"base_programs": self.base, "members": list(map(str, self.members)),
             "cargo_groups": json.loads((ROOT / self.cargo_groups).read_bytes()),
             "host_tool_abi_opt_level": 0, "generator_cargo_jobs": 2, "kernel_codegen_jobs": 4,
             "display_codegen_jobs": 4, "standalone_app_cargo_jobs": 4, "linux_compat_cargo_jobs": 4,
             "share_linux_cargo_graph": True,
             "parallel_base_libraries": True,
             "orchestrator_codegen_jobs": 4,
             "declared_macros": [json.loads(record.read_bytes()) for _, record in self.macro_seed()],
             "fresh_codegen_macro": json.loads((ROOT / self.codegen_pin).read_bytes()),
             "target": "aarch64-unknown-none"}, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--stage", type=Path)
    mode.add_argument("--stamp", action="store_true")
    mode.add_argument("--registry-cache", type=Path)
    mode.add_argument("--original-tree-sha256", action="store_true")
    args = parser.parse_args()
    project = KernelProject()
    if args.stamp:
        print(json.dumps(project.snapshot(), sort_keys=True))
    elif args.registry_cache:
        archives = {ROOT / path: digest for path, digest in project.archives().items()}
        COMMON["stage_registry_cache"](archives, args.registry_cache)
    elif args.original_tree_sha256:
        print(project.original_tree_sha256())
    else:
        project.install_workspace(args.stage)
