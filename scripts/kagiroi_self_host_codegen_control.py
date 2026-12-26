#!/usr/bin/env python3
"""Measure the Darwin generator against the source inventory and crates in an S3 rootfs.

Run via the checkout broker. Each round uses an empty target. The output directory
contains the exact Cargo arguments, compiler identity, input and output hashes,
and timings. Only target-specific compiler, linker and helper paths differ.
"""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import platform
import runpy
import stat
import subprocess
import time


def unpack(rootfs, output, rustc):
    helpers = {}
    with rootfs.open("rb") as source, mmap.mmap(source.fileno(), 0, access=mmap.ACCESS_READ) as image:
        digest = hashlib.sha256(image).hexdigest()
        at = 0
        while at + 110 <= len(image):
            header = image[at:at + 110]
            if header[:6] != b"070701":
                raise ValueError("invalid newc header")
            name_bytes = int(header[94:102], 16)
            size = int(header[54:62], 16)
            end_name = at + 110 + name_bytes
            data = (end_name + 3) & ~3
            if name_bytes < 1 or data + size > len(image) or image[end_name - 1] != 0:
                raise ValueError("truncated newc member")
            name = image[at + 110:end_name - 1].decode().removeprefix("./")
            at = (data + size + 3) & ~3
            if name == "TRAILER!!!":
                break
            if not stat.S_ISREG(int(header[14:22], 16)) or not name.startswith("opt/kagiroi/"):
                continue
            rel = Path(name).relative_to("opt/kagiroi")
            if ".." in rel.parts or rel.is_absolute():
                raise ValueError("invalid seed member")
            if rel.parts[0] not in ("s3-source", "s3-vendor", "s3-probes", "s3-version-check", "rust-seed-inputs.json"):
                continue
            body = image[data:data + size]
            if rel.parts[0] in ("s3-probes", "s3-version-check") and rel.suffix == ".rs":
                changed = body.replace(b"/opt/kagiroi/rust/bin", os.fsencode(rustc.parent))
                if changed != body:
                    helpers[str(rel)] = [hashlib.sha256(content).hexdigest() for content in (body, changed)]
                    body = changed
            path = output / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            with path.open("xb") as dst:
                dst.write(body)
        else:
            raise ValueError("missing newc trailer")
    return digest, helpers


def run(rootfs, output, rounds):
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("S3 native control requires Apple Silicon")
    output.mkdir(mode=0o700)
    rustc = Path(subprocess.check_output(["rustup", "which", "rustc"], text=True).strip())
    cargo = rustc.with_name("cargo")
    rootfs_sha, adaptations = unpack(rootfs, output, rustc)
    stamp = json.loads(Path(str(rootfs) + ".inputs.json").read_bytes())
    manifest = Path(str(rootfs) + ".sha256").read_text().split()
    if (not stamp.get("self_host_s3") or stamp.get("rootfs_sha256") != rootfs_sha
            or manifest != [rootfs_sha, rootfs.name]):
        raise ValueError("input differs from the declared S3 rootfs")
    seed = json.loads((output / "rust-seed-inputs.json").read_bytes())
    version = subprocess.check_output([rustc, "-vV"], text=True)
    if "host: aarch64-apple-darwin" not in version or seed["archives"]["rustc"]["version"] not in version:
        raise ValueError("native compiler revision differs from guest seed")
    source = output / "s3-source"
    checkout = output / "checkout"
    source_tools = runpy.run_path(str(Path(__file__).resolve().parents[1] / "xtask/support/self_host/s3_sources.py"))
    inputs = source_tools["prepare"](source, checkout)
    profile = json.loads((source / "guest-profile.json").read_bytes())
    host_tool_abi_flags = source_tools["host_tool_abi_flags"](profile)
    jobs = source_tools["generator_cargo_jobs"](profile)
    # On the host the probes live beside the checkout as in the signed input manifest.
    (checkout / "Cargo.toml").write_bytes((source / "Cargo.toml").read_bytes())
    expected = {name: sha for name, sha in inputs.items() if name.startswith("gen/")}
    if len(expected) != 7:
        raise ValueError("incomplete declared generator output list")
    flags = ["-Ccodegen-units=1", "-Zthreads=1", "-Zno-parallel-backend"]
    args = [str(cargo), "--config", 'source.crates-io.replace-with="s3-native-control"',
            "--config", "source.s3-native-control.directory=" + json.dumps(str(output / "s3-vendor")),
            "-Zhost-config", "-Ztarget-applies-to-host", "-Zno-embed-metadata", "-Zbindeps", *host_tool_abi_flags,
            "--config", "target-applies-to-host=false", "--config", "host.rustflags=" + json.dumps(flags),
            "--config", "target.aarch64-apple-darwin.rustflags=" + json.dumps(flags),
            "rustc", "--offline", "--locked", "-j", str(jobs), "--manifest-path", str(checkout / "Cargo.toml"),
            "--target", "aarch64-apple-darwin", "--package", "kagiroi_guest_image_pack",
            "--bin", "kagiroi_guest_codegen", "--profile", "dev-fast", "--features", "codegen", "--verbose", "--timings", "--message-format=json"]
    env = dict(os.environ, RUSTC=str(rustc), CARGO_HOME=str(output / "cargo-home"),
               CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_FAST_DEBUG="0", CARGO_NET_OFFLINE="true")
    samples = []
    for n in range(rounds):
        area = output / f"round-{n + 1}"
        area.mkdir()
        target = area / "target"
        with (area / "events.jsonl").open("xb") as out, (area / "cargo.log").open("xb") as err:
            start = time.monotonic_ns()
            subprocess.run([*args, "--target-dir", str(target)], cwd=checkout, env=env, stdout=out, stderr=err, check=True)
            elapsed = time.monotonic_ns() - start
        events = [json.loads(line) for line in (area / "events.jsonl").read_bytes().splitlines()]
        artifacts = [ev for ev in events if ev["reason"] == "compiler-artifact"]
        executable = target / "aarch64-apple-darwin/dev-fast/kagiroi_guest_codegen"
        if (events[-1] != {"reason": "build-finished", "success": True} or any(ev["fresh"] for ev in artifacts)
                or sum(ev.get("executable") == str(executable) for ev in artifacts) != 1):
            raise ValueError("missing cold compiler artifact")
        gen_start = time.monotonic_ns()
        subprocess.run([executable, checkout / "kxps.toml", area / "gen"], cwd=checkout, env=env, check=True)
        gen_ns = time.monotonic_ns() - gen_start
        if any(hashlib.sha256((area / name).read_bytes()).hexdigest() != sha for name, sha in expected.items()):
            raise ValueError("generated source differs from S3 seed")
        samples.append(dict(cargo_wall_ns=elapsed, generator_wall_ns=gen_ns, fresh_artifacts=len(artifacts),
                            executable_sha256=hashlib.sha256(executable.read_bytes()).hexdigest()))
    record = dict(rootfs_sha256=rootfs_sha, compiler=version, source_files=len(inputs), profile="dev-fast",
                  source_inventory_sha256=hashlib.sha256((source / "guest-source-files.json").read_bytes()).hexdigest(),
                  native_helper_path_adaptations=adaptations, command=args, generated=expected, samples=samples,
                  role="diagnostic_fallback", acceptance_eligible=False, release_proof=False)
    (output / "measurement.json").write_text(json.dumps(record, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rootfs", type=Path, required=True)
    parser.add_argument("--artifact-dir", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=3, choices=range(1, 11))
    args = parser.parse_args()
    run(args.rootfs.resolve(), args.artifact_dir.resolve(), args.rounds)
