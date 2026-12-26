#!/usr/bin/env python3
"""Import the signed arm64 GNU self-build seed into a fresh local staging directory.

Python 3.11+ and GnuPG gpgv are required. No network calls or downloaded
installer execution. This step supplies inputs; it does not run the guest.
"""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
import runpy
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DISTRIBUTION = runpy.run_path(str(Path(__file__).with_name("kagiroi_distribution_inputs.py")))
HOST = "aarch64-unknown-linux-gnu"
FREESTANDING = "aarch64-unknown-none"
RUST_RELEASE_KEY = "108F66205EAEB0AAA8DD5E1C85AB96E6FA1BE5FE"
COMPONENTS = ("rustc", "rust-std", "cargo")


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def signed_manifest(args, private_home):
    approvals, digests = DISTRIBUTION["read_approvals"](ROOT, required=args.require_distribution_approval)
    with (ROOT / "rust-toolchain.toml").open("rb") as f:
        channel = tomllib.load(f)["toolchain"]["channel"]
    manifest = args.distribution / "channel-rust-nightly.toml"
    local = private_home / manifest.name
    shutil.copyfile(manifest, local)
    # Approve the same private TOML snapshot passed to gpgv and the parser.
    # The upstream OpenPGP check is mandatory in both profiles.
    DISTRIBUTION["check_file"](approvals, "rust/" + manifest.name, local)
    release = subprocess.run(
        [str(args.gpgv.resolve()), "--homedir", str(private_home), "--keyring",
         str(args.keyring.resolve()), "--status-fd", "1",
         str(args.distribution / (manifest.name + ".asc")), str(local)],
        check=True, capture_output=True, text=True,
    )
    rejected = {"BADSIG", "ERRSIG", "NO_PUBKEY", "REVKEYSIG", "EXPKEYSIG",
                "EXPSIG", "KEYEXPIRED", "SIGEXPIRED", "KEYREVOKED"}
    if any(line.split()[1] in rejected for line in release.stdout.splitlines()
           if line.startswith("[GNUPG:] ") and len(line.split()) > 1):
        raise ValueError("revoked, expired, or invalid Rust signature")
    valid = [line.split() for line in release.stdout.splitlines()
             if line.startswith("[GNUPG:] VALIDSIG ")]
    # Require a strong signature made directly by the pinned primary key. A
    # matching UID or a second key added to the supplied keyring is insufficient.
    if len(valid) != 1 or len(valid[0]) != 12 or valid[0][2] != RUST_RELEASE_KEY or valid[0][-1] != RUST_RELEASE_KEY or valid[0][9] not in {"8", "9", "10"}:
        raise ValueError("signed manifest does not match the pinned Rust release key")
    with local.open("rb") as f:
        data = tomllib.load(f)
    if channel != "nightly-" + data["date"] or data["manifest-version"] != "2":
        raise ValueError("signed manifest generation differs from rust-toolchain.toml")
    provenance = {"channel": channel, "manifest_sha256": sha256(local),
                  "signer": RUST_RELEASE_KEY, "signature_hash_algorithm": valid[0][9],
                  "signed_at_unix": int(valid[0][4])}
    if digests is not None:
        provenance["pqc_source_inputs"] = digests
    return data, provenance


def selection(component, triple, relative, with_build_helpers, with_target_alloc=False):
    lib = f"lib/rustlib/{triple}/lib"
    if component == "llvm-tools-preview":
        return relative == PurePosixPath(f"lib/rustlib/{HOST}/bin/llvm-objcopy")
    if component == "cargo":
        return relative == PurePosixPath("bin/cargo")
    if component == "rustc":
        return (str(relative) in {"bin/rustc", f"lib/rustlib/{HOST}/bin/rust-lld"} or
                (relative.parent == PurePosixPath("lib") and
                 (relative.match("librustc_driver-*.so") or relative.match("libLLVM.so.*"))))
    if with_build_helpers and triple == HOST:
        return relative.parent == PurePosixPath(lib) and relative.suffix in {".rmeta", ".rlib", ".so"}
    return (relative.parent == PurePosixPath(lib) and
            relative.suffix in {".rmeta", ".rlib"} and
            relative.name.startswith(("libcore-", "libcompiler_builtins-") +
                                    (("liballoc-",) if with_target_alloc and triple == FREESTANDING else ())))


def unpack_component(archive, stage, name, triple, with_build_helpers, artifacts, with_target_alloc=False):
    distribution_name = "llvm-tools" if name == "llvm-tools-preview" else name
    root = f"{distribution_name}-nightly-{triple}"
    component = name if name != "rust-std" else f"rust-std-{triple}"
    label = name if triple == HOST else f"{name}-{triple}"
    prefix = PurePosixPath(root, component)
    licenses = {"LICENSE.TXT"} if name == "llvm-tools-preview" else {"LICENSE-APACHE", "LICENSE-MIT", "COPYRIGHT"}
    shared_llvm = None
    tools_lib = prefix / f"lib/rustlib/{HOST}/lib"
    with tarfile.open(fileobj=archive, mode="r|xz") as package:
        for member in package:
            path = PurePosixPath(member.name)
            if name == "llvm-tools-preview" and path.parent == tools_lib and path.match("libLLVM.so.*"):
                # The guest loader uses the LLVM provided by the fixed rustc. Compare
                # the exact library shipped for objcopy without storing a second DSO.
                key = "lib/" + path.name
                if shared_llvm is not None or not member.isfile() or key not in artifacts:
                    raise ValueError("missing or ambiguous shared LLVM for image tools")
                with package.extractfile(member) as src:
                    digest = hashlib.file_digest(src, "sha256").hexdigest()
                if digest != artifacts[key]["sha256"] or member.size != artifacts[key]["size"]:
                    raise ValueError("objcopy and rustc distributions require different LLVM libraries")
                shared_llvm = key
                continue
            if path.parent == PurePosixPath(root) and path.name in licenses:
                rel = PurePosixPath("licenses", label, path.name)
            elif path.is_relative_to(prefix) and selection(
                name, triple, path.relative_to(prefix), with_build_helpers, with_target_alloc
            ):
                rel = path.relative_to(prefix)
            else:
                continue
            if ".." in path.parts or path.is_absolute() or not member.isfile() or str(rel) in artifacts:
                raise ValueError(f"unexpected selected member: {member.name}")
            target = stage / rel
            target.parent.mkdir(parents=True, exist_ok=True)
            with target.open("xb") as out, package.extractfile(member) as src:
                shutil.copyfileobj(src, out)
            target.chmod(0o555 if member.mode & 0o111 else 0o444)
            artifacts[str(rel)] = {"component": label, "size": target.stat().st_size,
                                   "sha256": sha256(target), "archive_member": member.name}


    if name == "llvm-tools-preview" and shared_llvm is None:
        raise ValueError("image-tool LLVM was not matched to the compiler seed")
    return shared_llvm


def run(args):
    dest = args.output.absolute()
    dest.parent.mkdir(parents=True, exist_ok=True)
    # mkdir reserves the fresh output. The completion receipt is written last.
    dest.mkdir(mode=0o700)
    try:
        with tempfile.TemporaryDirectory(dir=dest) as temp:
            manifest, provenance = signed_manifest(args, Path(temp))
            archives = {}
            files = {}
            packages = [(name, HOST) for name in COMPONENTS]
            if args.with_build_helpers:
                packages.append(("rust-std", FREESTANDING))
            if args.with_image_tools:
                packages.append(("llvm-tools-preview", HOST))
            for name, triple in packages:
                label = name if triple == HOST else f"{name}-{triple}"
                entry = manifest["pkg"][name]["target"][triple]
                distribution_name = "llvm-tools" if name == "llvm-tools-preview" else name
                filename = f"{distribution_name}-nightly-{triple}.tar.xz"
                expected_url = f"https://static.rust-lang.org/dist/{manifest['date']}/{filename}"
                if not entry["available"] or entry["xz_url"] != expected_url:
                    raise ValueError(f"unexpected {name} distribution entry")
                path = args.distribution / filename
                with path.open("rb") as f:
                    # Extract only from the same private verified snapshot.
                    copy = Path(temp) / filename
                    with copy.open("xb") as snap:
                        shutil.copyfileobj(f, snap)
                digest = sha256(copy)
                if digest != entry["xz_hash"]:
                    raise ValueError(f"signed digest mismatch: {name}")
                with copy.open("rb") as f:
                    shared_llvm = unpack_component(f, dest / "sysroot", name, triple, args.with_build_helpers, files, args.with_target_alloc)
                archives[label] = {"source": expected_url, "sha256": digest,
                                  "version": manifest["pkg"][name]["version"]}
                if shared_llvm:
                    archives[label]["shared_library"] = shared_llvm
        required = ["bin/cargo","bin/rustc",f"lib/rustlib/{HOST}/bin/rust-lld",
                    "lib/librustc_driver-*.so","lib/libLLVM.so.*"]
        required += [f"lib/rustlib/{HOST}/lib/lib{crate}-*.{suffix}"
                     for crate in ("core", "compiler_builtins") for suffix in ("rlib", "rmeta")]
        if args.with_build_helpers:
            required += [f"lib/rustlib/{HOST}/lib/lib{crate}-*.rlib" for crate in ("std", "proc_macro")]
            required += [f"lib/rustlib/{FREESTANDING}/lib/lib{crate}-*.{suffix}"
                         for crate in ("core", "compiler_builtins") for suffix in ("rlib", "rmeta")]
        if args.with_target_alloc:
            required += [f"lib/rustlib/{FREESTANDING}/lib/liballoc-*.{suffix}" for suffix in ("rlib", "rmeta")]
        if args.with_image_tools:
            required.append(f"lib/rustlib/{HOST}/bin/llvm-objcopy")
        if any(len(list((dest / "sysroot").glob(pattern))) != 1 for pattern in required):
            raise ValueError("missing or ambiguous required seed member")
        if any(f"licenses/{name}/" + ("LICENSE.TXT" if name == "llvm-tools-preview" else "LICENSE-MIT")
               not in files for name in archives):
            raise ValueError("missing distribution license")
        record = {**provenance, "compiler_host":HOST, "first_output_target": FREESTANDING if args.with_build_helpers else HOST,
                  "archives":archives,"files":files,"guest_execution_observed":False,
                  "release_proof":False}
        if args.with_image_tools:
            # The compiler, linker and image converter can all be looked up in
            # the same read-only bin directory. Keep their distribution paths
            # for direct callers and bind each alias to the verified member.
            aliases = {}
            for tool in ("rust-lld", "llvm-objcopy"):
                member = f"lib/rustlib/{HOST}/bin/{tool}"
                alias = f"bin/{tool}"
                target = "../" + member
                (dest / "sysroot" / alias).symlink_to(target)
                aliases[alias] = {"target": target, "member_sha256": files[member]["sha256"]}
            record["path_aliases"] = aliases
        (dest / "seed-inputs.json").write_text(json.dumps(record, indent=2)+"\n")
    except BaseException:
        shutil.rmtree(dest)
        raise


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--require-distribution-approval", action="store_true",
                        help="require an independent ML-DSA-87 approval in addition to the Rust signature")
    parser.add_argument("--distribution", required=True, type=Path)
    parser.add_argument("--gpgv", required=True, type=Path)
    parser.add_argument("--keyring", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--with-build-helpers", action="store_true")
    parser.add_argument("--with-target-alloc", action="store_true")
    parser.add_argument("--with-image-tools", action="store_true",
                        help="include the pinned guest-hosted llvm-objcopy for AArch64 raw images")
    args = parser.parse_args()
    if args.with_image_tools and not args.with_build_helpers:
        parser.error("--with-image-tools requires --with-build-helpers for the freestanding target")
    run(args)
