"""Bundle verified system compiler outputs and the native image's exact Linux archive."""

import argparse
import base64
import hashlib
import gzip
import json
import mmap
import os
import runpy
import stat
import sys
import subprocess
from pathlib import Path
import shutil
import tempfile
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]

# These images load directly from the URLs used by the boot workers.
# Apps, the scheduler and the recovery image retain their system/ paths.
BOOT_ROLES = {
    "displayos": "display", "storageos": "storage", "orchestratoros": "orchestrator",
    "linux_compat_guest": "linux", "networkos": "network", "diagnosticsos": "diagnostics",
    "kagiroi_kernel": "kernel",
}


def digest(path):
    with path.open("rb") as f:
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def description(size, sha):
    return {
        "integrity": "sha256-" + base64.b64encode(bytes.fromhex(sha)).decode(),
        "size": size,
    }


def describe_file(path):
    return description(path.stat().st_size, digest(path))


def check_public_module(path):
    # Even optimized panic messages can expose a developer's home directory.
    # Refuse the bundle without editing the content-addressed object.
    roots = [ROOT, Path.home(), *(Path(os.environ[k]) for k in ("CARGO_HOME", "RUSTUP_HOME") if os.environ.get(k))]
    forbidden = [os.fsencode(p) + b"/" for p in roots if p.is_absolute() and p.parent != p]
    blob = path.read_bytes()
    if any(prefix in blob for prefix in forbidden):
        raise ValueError(f"local source path in browser module {path.name}; rebuild with path remapping")


def packed_module(path):
    # Hash exactly the bytes fed to gzip, including the empty-module case.
    packed = path.with_suffix(path.suffix + ".pack")
    raw = hashlib.sha256()
    size = 0
    with path.open("rb") as source, packed.open("wb") as output:
        with gzip.GzipFile(filename="", fileobj=output, mode="wb", compresslevel=9, mtime=0) as stream:
            for chunk in iter(lambda: source.read(1024 * 1024), b""):
                raw.update(chunk)
                size += len(chunk)
                stream.write(chunk)
    return {**description(size, raw.hexdigest()), "gzip": describe_file(packed)}


def copy_guest_archive(source, destination, mode_reference):
    """Give each bundle its own rootfs file, sharing unchanged blocks on APFS."""
    if sys.platform == "darwin":
        helpers = runpy.run_path(str(Path(__file__).with_name("kagiroi_parallel_workspace.py")))
        with source.open("rb") as incoming:
            if helpers["clone_file"](incoming.fileno(), destination):
                # Match the other fresh assets' permissions, including caller umask.
                destination.chmod(stat.S_IMODE(mode_reference.stat().st_mode))
                return
    shutil.copyfile(source, destination)


def verify_guest_archive(kernel, archive):
    """Compare the exact archive bytes, including padding; store no host paths."""
    with (
        kernel.open("rb") as f,
        mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as image,
    ):
        size = archive.stat().st_size
        if size < 512 or size > 512 * 1024 * 1024:
            raise ValueError("unsupported rootfs size")
        archive_hash = digest(archive)
        with archive.open("rb") as a:
            prefix = a.read(4096)
        if not prefix.startswith(b"070701"):
            raise ValueError("expected a newc rootfs")
        start = image.find(prefix)
        while start >= 0 and start + size <= len(image):
            if (
                hashlib.sha256(memoryview(image)[start : start + size]).hexdigest()
                == archive_hash
            ):
                return {
                    "kernel_sha256": hashlib.sha256(image).hexdigest(),
                    "archive_offset": start,
                    "archive_sha256": archive_hash,
                    "archive_bytes": size,
                }
            start = image.find(prefix, start + 1)
    raise ValueError("rootfs bytes do not match the supplied native kernel image")


def inventory(directory):
    return {
        p.relative_to(directory).as_posix(): digest(p)
        for p in sorted(directory.rglob("*"))
        if p.is_file()
    }


def package_history_theater(stage):
    """Share only the renderer. Never copy a session, its player or its viewer HTML."""
    city = ROOT / "web/dawn-wasm/theater"
    spatial = ROOT / "libraryOS/displayos/assets/spatial"

    def asset(path, expected=None):
        if path.resolve(strict=True) != path or not path.is_file():
            raise ValueError(f"unexpected renderer source: {path.name}")
        raw = path.read_bytes()
        if expected and hashlib.sha256(raw).hexdigest() != expected:
            raise ValueError(f"unexpected renderer asset: {path.name}")
        return raw

    # The lexical document is local to one modal. No collision with another
    # canvas or HTML id, inline script, global installation or runtime eval.
    sources = ("sky", "light", "district", "flight", "stage", "cinema", "scene")
    code = "\n".join(asset(city / f"{name}.js").decode("utf-8") for name in sources)
    for token, leaf, sha in (
        ("CRANE_DATA", "crane.f32le", "8b0f077cd20f28fe1f533bc5886ae8f0fd61ec7ac48fd512347da7914405a3d3"),
        ("EARTH_DATA", "earth.mask", "fe51297e2a1fd220de615a586ef7ceb1eb63bb903210a026242b6212c9e7b210"),
    ):
        if code.count(token) != 1:
            raise ValueError(f"missing or duplicated renderer token: {token}")
        code = code.replace(token, base64.b64encode(asset(spatial / leaf, sha)).decode("ascii"))
    clouds = asset(city / "cumulus.webp", "aebeaf25d9ac113026667eea024d61a44a31e37fd4c5967a1664294afc315b70")
    module = stage / "city/history-projection.mjs"
    with module.open("x", encoding="utf-8") as out:
        out.write("export function historyProjection(document) {\n")
        out.write(code)
        out.write("\nreturn {cityScene,cityShot,cityGroup};\n}\n")
    check_public_module(module)
    with (stage / "city/history-clouds.webp").open("xb") as out:
        out.write(clouds)


def x64_module(prepared, stage):
    # Only bundle the pinned optional CPU. Check notices and the source marker
    # in the actual build output, then bind its bytes to this distribution.
    prepare = runpy.run_path(str(ROOT / "web/dawn-wasm/x64/prepare.py"))
    notices = stage / "NOTICES.x64.txt"
    shutil.copyfile(prepared / "NOTICES.txt", notices)
    receipt = {**prepare["identity"](), "notices": digest(notices)}
    if json.loads((prepared / "inputs.json").read_bytes()) != receipt:
        raise ValueError("prepare the x86-64 CPU again for this checkout")
    target = stage / "dawn_x64.wasm"
    shutil.copyfile(ROOT / "out/cargo/wasm32-unknown-unknown/release/dawn_x64.wasm", target)
    check_public_module(target)
    marker = hashlib.sha256(json.dumps(receipt, sort_keys=True).encode()).hexdigest()
    if b"Kagiroi/Dawn/x64/1/" + marker.encode() not in target.read_bytes():
        raise ValueError("rebuild the x86-64 CPU for this checkout")
    return {"profile": "x64-console-v1", "source": marker, **describe_file(target)}


def basic_commands(program, stage):
    # One program for all of them, and the one list its own `commands` prints.
    check_public_module(program)
    rows = [line.split("\t") for line in (ROOT / "apps/commands/names.txt").read_text("utf-8").splitlines()]
    if any(len(row) not in (3, 4) for row in rows):
        raise ValueError("unexpected apps/commands/names.txt")
    archive = runpy.run_path(str(ROOT / "scripts/dawn_archive.py"))["commands_archive"]
    target = stage / "commands.cpio"
    target.write_bytes(archive(program.read_bytes(), [row[0] for row in rows]))
    # A fourth column says why a browser has nothing for the command.
    return {**describe_file(target), "list": [row[:2] for row in rows if len(row) == 3]}


def check_source(expected):
    broker = ROOT / "out/broker/bin/kagiroi-broker"
    result = subprocess.run([broker, "--print-source-generation"], cwd=ROOT, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        # The broker gives its reason on standard output.
        raise ValueError(f"the broker refused to name this source: {result.stdout.strip()}")
    if not expected or expected != json.loads(result.stdout)["digest"]:
        raise ValueError("Web assets and compiled guests differ; rebuild with build-all --browser")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--system-report",
        type=Path,
        default=ROOT / "out/wasm/browser-system/build-report.json",
        help="Exact compiler outputs of xtask build-all --browser",
    )
    parser.add_argument("--x64-cpu", type=Path,
                        help="add the optional ELF64 and PE32+ CPU from web/dawn-wasm/x64/prepare.py")
    parser.add_argument("--win32-browser86", type=Path,
                        help="add the optional console runtime from the pinned Browser86 source tarball")
    parser.add_argument("--cpu-dir", type=Path, default=ROOT / "out/wasm/dawn-cpu")
    parser.add_argument(
        "--native-image", type=Path, default=ROOT / "out/images/uefi-aarch64.bin"
    )
    parser.add_argument("--rootfs", type=Path, default=ROOT / "dist/compat/rootfs.cpio")
    parser.add_argument("--out", type=Path, default=ROOT / "out/wasm/dawn")
    parser.add_argument("--network-origin", action="append", default=[], metavar="ORIGIN",
                        help="Allow an exact external HTTPS or secure WebSocket origin in this bundle")
    parser.add_argument("--without-linux-archive", action="store_true",
                        help="Omit the Linux userland and its instruction translator; disable the Linux terminal")
    args = parser.parse_args()
    origins = set()
    for value in args.network_origin:
        url = urlsplit(value)
        if (url.scheme not in {"https", "wss"} or not url.hostname or url.username is not None
                or url.password is not None or url.path or url.query or url.fragment
                or not value.isascii() or any(c.isspace() or c in "\\%?#*" for c in value)):
            parser.error("--network-origin requires an exact https:// or wss:// origin")
        host = url.hostname.lower()
        if ":" in host:
            host = f"[{host}]"
        origins.add(f"{url.scheme}://{host}" + (f":{url.port}" if url.port not in (None, 443) else ""))
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out) as temp:
        stage = Path(temp)
        modules = {}
        objects = {}
        report = json.loads(args.system_report.read_bytes())
        if (
            report.get("version") != 3
            or report.get("target") != "wasm32-unknown-unknown"
            or report.get("compiled_all") is not True
        ):
            raise ValueError("a complete browser target build is required")
        source_generation = report.get("source_generation")
        check_source(source_generation)
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
        shutil.copytree(ROOT / "web/dawn-wasm/site", stage, dirs_exist_ok=True)
        package_history_theater(stage)
        shutil.copyfile(ROOT / "libraryOS/displayos/cpp/summary.cpp", stage / "cpp/summary.cpp")
        records = []
        (stage / "system").mkdir()
        for item in report["targets"]:
            name = item["image"]
            if not name.isidentifier() or name in objects:
                raise ValueError("invalid or duplicate guest target")
            record = {"image": name, "entry": item["entry"], "state": item["state"]}
            objects[name] = None
            if item["state"] != "compiled_with_entry":
                raise ValueError(f"incomplete browser target: {name}")
            else:
                source = Path(item["artifact"])
                if name in BOOT_ROLES:
                    if item["entry"] == "_start":
                        raise ValueError(f"boot image advertised as an app: {name}")
                    dest = stage / (BOOT_ROLES[name] + ".wasm")
                else:
                    dest = stage / "system" / (name + ".wasm")
                shutil.copyfile(source, dest)
                sha = digest(dest)
                if source.name != sha + ".wasm":
                    raise ValueError("browser build object digest mismatch")
                if args.without_linux_archive:
                    check_public_module(dest)
                record["module"] = description(dest.stat().st_size, sha)
                objects[name] = dest
            records.append(record)
        (stage / "system.json").write_text(
            json.dumps(
                {
                    "version": 1,
                    "compiled_all": report["compiled_all"],
                    "full_boot_verified": False,
                    "source_revision": revision,
                    "source_generation": source_generation,
                    "targets": records,
                },
                sort_keys=True,
            )
        )

        def module_file(name):
            if not objects.get(name):
                raise ValueError(f"required browser module was not built: {name}")
            return objects[name]

        for image, role in BOOT_ROLES.items():
            target = module_file(image)
            # The separate Linux mount protocol consumes the ordinary Wasm.
            modules[role] = describe_file(target) if role == "linux" else packed_module(target)
        modules["policy"] = packed_module(module_file("wasm_policy_sched"))
        modules["recovery"] = packed_module(module_file("orchestratoros_recovery"))
        modules["programs"] = {
            row["image"]: packed_module(module_file(row["image"]))
            for row in records if row["entry"] == "_start"
        }
        topology = stage / "orch_topology.toml"
        shutil.copyfile(ROOT / "gen/orch_topology.toml", topology)
        modules["topology"] = describe_file(topology)
        fonts = stage / "fonts"
        fonts.mkdir()
        source_fonts = ROOT / "libraryOS/displayos/assets/fonts"
        for name in ("NotoSansJP-Regular.otf", "NotoSansJP-LICENSE.txt", "OFL.txt",
                     "Inter-LICENSE.txt", "FiraMono-LICENSE.txt", "dawn-jp-LICENSE.txt"):
            shutil.copyfile(source_fonts / name, fonts / name)
        modules["outline"] = describe_file(fonts / "NotoSansJP-Regular.otf")
        # The archive is checked against the native image either way; a
        # bundle without it says so before the page offers the terminal.
        modules["linux_userland"] = not args.without_linux_archive
        (stage / "modules.json").write_text(json.dumps(modules, sort_keys=True))
        archive = args.rootfs if args.without_linux_archive else stage / "rootfs.cpio"
        if not args.without_linux_archive:
            copy_guest_archive(args.rootfs, archive, stage / "kernel.wasm")
        boot = verify_guest_archive(args.native_image, archive)
        provenance = report["native_image"]
        if (provenance.get("source") not in {"paired_build", "provided_image"}
                or boot["kernel_sha256"] != provenance.get("sha256")):
            raise ValueError("native image differs from the browser system build input")
        boot["source"] = provenance["source"]
        # The network service is shared. Only full bundles need an AArch64
        # translator, its JIT, licenses and build record.
        cpu_record = None
        demand = None
        commands = None
        if not args.without_linux_archive:
            for leaf in (
                "cpu.wasm",
                "kwemu-jit.mjs",
                "LICENSE.kwemu",
                "LICENSE.kwemu-js",
                "cpu.json",
            ):
                shutil.copyfile(args.cpu_dir / leaf, stage / leaf)
            engine = json.loads((stage / "cpu.json").read_bytes())
            cpu = stage / "cpu.wasm"
            cpu_digest = digest(cpu)
            if (
                cpu_digest != engine["sha256"]
                or digest(stage / "kwemu-jit.mjs") != engine["jit_sha256"]
            ):
                raise ValueError("instruction core differs from its build record")
            local_bridge = ROOT / "web/dawn-wasm/linux"
            if (engine.get("bridge_sha256") != digest(local_bridge / "cpu.c")
                    or engine.get("builder_sha256") != digest(local_bridge / "build_cpu.py")):
                raise ValueError("rebuild the Linux instruction core for this checkout")
            if engine["revision"] != "83c65c3cb496737390ed002eceac18de0db1f6a8":
                raise ValueError("unexpected kwemu revision")
            cpu_record = description(cpu.stat().st_size, cpu_digest)
            # The compact index contains the complete directory structure,
            # links, ELF headers and an SRI record for each deferred body.
            built = report.get("linux_commands")
            if not built or digest(Path(built["artifact"])) != built["sha256"]:
                raise ValueError("the basic commands are not those of this build; rebuild with build-all --browser")
            commands = basic_commands(Path(built["artifact"]), stage)
            build_index = runpy.run_path(str(ROOT / "scripts/dawn_archive.py"))["build_index"]
            layout = build_index(archive, stage, (stage / "commands.cpio").read_bytes())
            with archive.open("rb") as source:
                layout["probe"] = description(110, hashlib.sha256(source.read(110)).hexdigest())
            if digest(archive) != boot["archive_sha256"]:
                raise ValueError("native archive changed while building the demand index")
            index = stage / "rootfs.index.gz"
            index.write_bytes(gzip.compress(json.dumps(layout, separators=(",", ":")).encode(), mtime=0))
            demand = describe_file(index)
        windows = None
        if args.win32_browser86:
            runner = runpy.run_path(str(ROOT / "scripts/kagiroi_windows_guest.py"))
            windows = runner["browser_runtime"](stage / "win32", args.win32_browser86)
        x64 = x64_module(args.x64_cpu, stage) if args.x64_cpu else None
        (stage / "linux.json").write_text(
            json.dumps(
                {
                    "version": 1,
                    "boot": boot,
                    "allowed_origins": sorted(origins),
                    "archive": description(boot["archive_bytes"], boot["archive_sha256"]),
                    "archive_included": not args.without_linux_archive,
                    "demand": demand,
                    **({"commands": commands} if commands else {}),
                    "service": modules["linux"],
                    "network": modules["network"],
                    "cpu": cpu_record,
                    **({"win32": windows} if windows else {}),
                    **({"x64": x64} if x64 else {}),
                },
                sort_keys=True,
            )
        )
        files = inventory(stage)
        manifest = json.dumps(files, sort_keys=True).encode()
        bundle = hashlib.sha256(manifest).hexdigest()
        (stage / "assets.json").write_bytes(manifest)
        files["assets.json"] = bundle
        destination = args.out / bundle
        try:
            stage.rename(destination)
        except OSError:
            if not destination.is_dir() or files != inventory(destination):
                raise
    # Keep the previous boot page if any source changed during packaging.
    check_source(source_generation)
    with tempfile.NamedTemporaryFile(mode="w", dir=args.out, delete=False) as f:
        f.write(
            f'<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><meta http-equiv="refresh" content="0;url=./{bundle}/"><a href="./{bundle}/">Kagiroi Dawn</a>'
        )
    os.replace(f.name, args.out / "index.html")
    print(destination)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        raise SystemExit(f"package_dawn_web.py: {error}") from None
