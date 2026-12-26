"""Populate the fixed private checkout and hash exactly the files used by Cargo."""
from contextlib import ExitStack, contextmanager
import errno
import hashlib
from io import BytesIO
import json
import os
from pathlib import Path
import zipfile


def kernel_codegen_jobs(profile):
    jobs = profile.get("kernel_codegen_jobs", 1)
    if type(jobs) is not int or jobs not in (1, 2, 4):
        raise ValueError("invalid kernel codegen jobs")
    return jobs


def display_codegen_jobs(profile):
    jobs = profile.get("display_codegen_jobs", 1)
    if type(jobs) is not int or jobs not in (1, 2, 4):
        raise ValueError("invalid DisplayOS codegen jobs")
    return jobs


def linux_compat_cargo_jobs(profile):
    jobs = profile.get("linux_compat_cargo_jobs", 1)
    if type(jobs) is not int or jobs not in (1, 4):
        raise ValueError("invalid LinuxCompat Cargo jobs")
    return jobs


def standalone_app_cargo_jobs(profile, package):
    if package not in ("hello_world", "networkos", "diagnosticsos"):
        return 1
    jobs = profile.get("standalone_app_cargo_jobs", 1)
    if type(jobs) is not int or jobs not in (1, 4):
        raise ValueError("invalid standalone application Cargo jobs")
    return jobs


def generator_cargo_jobs(profile):
    jobs = profile.get("generator_cargo_jobs", 1)
    if type(jobs) is not int or jobs not in (1, 2):
        raise ValueError("invalid generator Cargo jobs")
    # The first macro-import pass has no declared GNU object yet.
    return jobs if profile.get("declared_macros") else 1


def host_tool_abi_flags(profile):
    """Cargo override for the two build-time tools, shared with the Darwin control."""
    if "host_tool_abi_opt_level" not in profile:
        return ()
    level = profile["host_tool_abi_opt_level"]
    if type(level) is not int or level != 0:
        raise ValueError("invalid build-tool ABI optimization level")
    return ("--config", "profile.dev-fast.package.abi.opt-level=0")


def source_file(source, name):
    if Path(name).is_absolute() or any(part in (".", "..") for part in Path(name).parts):
        raise ValueError("invalid source member")
    return source / name


@contextmanager
def source_archive(path):
    # ZipFile seeks between headers and compressed bodies for each member.
    # The sealed source archive normally fits in one bounded guest allocation.
    with path.open("rb") as stream:
        size = os.fstat(stream.fileno()).st_size
        if 0 < size <= 32 << 20:
            try:
                data = stream.read(size + 1)
                buffer = BytesIO(data) if len(data) == size else None
                del data
            except MemoryError:
                buffer = None
            if buffer is not None:
                with buffer, zipfile.ZipFile(buffer) as archive:
                    yield archive
                return
            stream.seek(0)
        with zipfile.ZipFile(stream) as archive:
            yield archive


def prepare(source, checkout, *, large_members=None):
    checkout.mkdir(mode=0o700)
    expected = json.loads((source / "guest-source-files.json").read_bytes())
    manifests = {"Cargo.toml", "Cargo.lock"}
    if not manifests.issubset(expected):
        raise ValueError("missing Cargo manifests in source inventory")
    created_dirs = {checkout}
    with source_archive(source / "sources.zip") as bundle, ExitStack() as outputs:
        pending = 0

        def open_with_room(opener):
            nonlocal pending
            try:
                return opener()
            except OSError as error:
                if error.errno not in (errno.EMFILE, errno.ENFILE) or not pending:
                    raise
                outputs.close()
                pending = 0
                return opener()

        members = bundle.namelist()
        if len(members) != len(set(members)) or set(members) != expected.keys() - manifests:
            raise ValueError("source bundle differs from the declared file inventory")
        if large_members is not None:
            # This is only a read-method hint. Every pass hashes the current
            # file through EOF and compares it with the declared digest.
            large_members.update(member.filename for member in bundle.infolist()
                                 if member.file_size >= 64 * 1024)
        for name, digest in expected.items():
            target = source_file(checkout, name)
            # gen/* is produced by a real guest child and verified after generation.
            if name.startswith("gen/"):
                continue
            parent = target.parent
            if parent not in created_dirs:
                parent.mkdir(parents=True, exist_ok=True)
                created_dirs.add(parent)
            hasher = hashlib.sha256()
            # Submit the data now, then close a bounded set together. One
            # acknowledged volume flush can cover all preceding file writes.
            if pending == 16:
                outputs.close()
                pending = 0
            with open_with_room(lambda: (source / name).open("rb") if name in manifests else bundle.open(name)) as src:
                dst = outputs.enter_context(open_with_room(lambda: target.open("xb")))
                pending += 1
                while part := src.read(65536):
                    hasher.update(part)
                    if dst.write(part) != len(part):
                        raise OSError("short source copy")
                dst.flush()
            if hasher.hexdigest() != digest:
                raise ValueError(f"input changed: {name}")
    # Path patches still refer to the verified, read-only seed archives.
    manifest = checkout / "Cargo.toml"
    body = manifest.read_bytes()
    if b'path = "../s3-' not in body:
        raise ValueError("missing pinned guest probes")
    manifest.write_bytes(body.replace(b'path = "../s3-', b'path = "/opt/kagiroi/s3-'))
    expected["Cargo.toml"] = hashlib.sha256(manifest.read_bytes()).hexdigest()
    return expected


def source_selection(parent):
    if (not any(parent[8:40]) or len(parent[40:72]) != 32
            or any(c not in b"0123456789abcdef" for c in parent[40:72])):
        raise ValueError("invalid build parent")
    if len(parent) == 72 and parent[:8] == b"KGBP0001":
        return "original"
    if len(parent) == 73 and parent[:8] == b"KGBP0002":
        selections = {1: "one_process", 2: "two_processes", 3: "compile_probe",
                      4: "codegen_diagnostic", 5: "edit_one_process", 6: "edit_service",
                      16: "evolve_updater", 32: "evolve_features", 33: "replay_features",
                      48: "extend_recovery", 64: "swap_supervisor",
                      80: "evolve_packer", 81: "replay_packer"}
        if parent[72] in selections:
            return selections[parent[72]]
    raise ValueError("unknown build source selection")


def select_telemetry(checkout, expected, selection):
    name = "libraryOS/diagnosticsos/src/telemetry.rs"
    path = source_file(checkout, name)
    original = path.read_bytes()
    before = hashlib.sha256(original).hexdigest()
    declaration = b"pub const TELEMETRY_PROC_ENTRIES: usize = 32;"
    if before != expected[name] or original.count(declaration) != 1:
        raise ValueError("unexpected baseline DiagnosticsOS source")
    limits = {"original": 32, "one_process": 1, "two_processes": 2, "edit_one_process": 1, "edit_service": 1}
    limit = limits[selection]
    changed = original.replace(declaration, declaration.replace(b"32", str(limit).encode()))
    if changed != original:
        path.write_bytes(changed)
    digest = hashlib.sha256(changed).hexdigest()
    expected[name] = digest
    return {"selection": selection, "path": name, "base_sha256": before,
            "source_sha256": digest, "telemetry_process_limit": limit}


def verify(checkout, expected, *, large_members=(), digest_large=None):
    h = hashlib.sha256()
    block = memoryview(bytearray(65536))
    for name, digest in sorted(expected.items()):
        path = source_file(checkout, name)
        if digest_large is not None and name in large_members:
            observed = digest_large(path)
        else:
            file_hash = hashlib.sha256()
            with path.open("rb", buffering=0) as f:
                while size := f.readinto(block):
                    file_hash.update(block[:size])
            observed = file_hash.digest()
        if observed.hex() != digest:
            raise ValueError(f"compiled source changed: {name}")
        h.update(name.encode() + b"\0" + observed)
    return h.hexdigest()
