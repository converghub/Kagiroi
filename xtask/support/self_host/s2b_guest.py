"""Compile DiagnosticsOS from the read-only inputs in a disposable Kagiroi guest."""
import hashlib
import importlib.util
import json
import os
import re
import sys
from pathlib import Path
import struct


def load(name, file):
    spec = importlib.util.spec_from_file_location(name, "/opt/kagiroi/" + file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ROOT = Path("/tmp/k237-s2b")
INPUT = Path("/opt/kagiroi/s2b-source")
SERVICE = Path("libraryOS/diagnosticsos")
SOURCE = SERVICE / "src/telemetry.rs"
BASE = b"pub const TELEMETRY_PROC_ENTRIES: usize = 32;"
EDIT = b"pub const TELEMETRY_PROC_ENTRIES: usize = 1;"


def executable(path):
    with path.open("rb") as stream:
        size = os.fstat(stream.fileno()).st_size
        header = stream.read(64)
        if len(header) != 64 or header[:7] != b"\x7fELF\x02\x01\x01":
            raise ValueError("expected little-endian ELF64")
        kind, machine, version, entry, offset = struct.unpack_from("<HHIQQ", header, 16)
        width, count = struct.unpack_from("<HH", header, 54)
        if ((kind, machine, version) != (2, 183, 1) or width != 56 or not 0 < count <= 128
                or offset < 64 or offset + width * count > size):
            raise ValueError("invalid freestanding AArch64 executable")
        stream.seek(offset)
        entered = False
        for _ in range(count):
            tag, flags, start, va, _, length, memory, _ = struct.unpack("<II6Q", stream.read(width))
            if tag == 3:
                raise ValueError("service has a dynamic interpreter")
            if tag == 1:
                if start + length > size or length > memory:
                    raise ValueError("truncated load segment")
                entered |= bool(flags & 1) and va <= entry < va + length
        if not entered:
            raise ValueError("entry is outside executable file bytes")


def compiler_error(diagnostic):
    # rustc reports a failed linker exec in a child note. Its rendered
    # command can be many KiB, so select the OS cause before bounding output.
    summary = diagnostic["message"]
    messages = [summary, *(note["message"] for note in diagnostic.get("children", []))]
    for text in messages:
        cause = re.search(r"[^\n|]{0,85}\(os error [0-9]+\)", text)
        if cause:
            return (summary[:83] + " | " + cause.group().strip()).encode()[:230]
    return summary.encode()[:230]


def build(tools, stage, env, target):
    if target.exists():
        raise ValueError("service target was not empty at admission")
    env = {**env, "CARGO_TARGET_DIR": str(target)}
    program = target / tools.TARGET / "debug/diagnosticsos"
    pid, status, messages = tools.invoke(stage, tools.CARGO, [
        "-Zhost-config", "-Ztarget-applies-to-host", "build", "--offline", "--locked", "-j", "1",
        "--target", tools.TARGET, "--package", "diagnosticsos", "--bin", "diagnosticsos",
        "--message-format=json",
    ], env)
    library = binary = script = None
    version_checked = finished = False
    with open(messages, encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            reason = event["reason"]
            if reason == "compiler-artifact":
                target = event["target"]
                if event["fresh"]:
                    raise ValueError("a cold unit was reused")
                if target["name"] == "diagnosticsos" and target["kind"] in (["lib"], ["bin"]):
                    if event["fresh"]:
                        raise ValueError("DiagnosticsOS was not recompiled")
                    if target["kind"] == ["lib"] and target["src_path"] == str(ROOT / SERVICE / "src/lib.rs"):
                        library = event["package_id"]
                    elif target["src_path"] == str(ROOT / SERVICE / "src/main.rs") and event["executable"] == str(program):
                        binary = event["package_id"]
            elif reason == "build-script-executed":
                if event["package_id"].endswith("#generic-array@0.14.7"):
                    version_checked = "relaxed_coherence" in event["cfgs"]
                if event["package_id"] == library or "/libraryOS/diagnosticsos#" in event["package_id"]:
                    script = event["package_id"]
            elif reason == "compiler-message" and event["message"]["level"] == "error":
                tools.STDERR = compiler_error(event["message"])
            elif reason == "build-finished":
                finished = event["success"]
    if status:
        with open(f"stage-{stage}.err", "rb") as err:
            err.seek(max(0, os.fstat(err.fileno()).st_size - 32768))
            lines = [line.strip() for line in err.read().splitlines() if line.strip()]
        if lines:
            cause = next((line for line in reversed(lines) if b"os error" in line), lines[-1])
            if b"os error" in cause or not tools.STDERR:
                tools.STDERR = tools.STDERR[:75] + b" | " + cause[-175:]
            else:
                tools.STDERR = tools.STDERR[:230]
    if status or not (finished and version_checked and library and library == binary == script):
        raise ValueError("missing service compilation, link or build-script evidence")
    tools.assert_no_children()
    executable(program)
    return pid, program


def run(tools):
    ROOT.mkdir(mode=0o700)
    load("guest_project", "s2a_project.py").prepare(INPUT, ROOT, service=True)
    os.chdir(ROOT)
    for name in ("cargo-home", "home", "tmp"):
        os.mkdir(name, 0o700)
    tools.fresh("cargo-home/config.toml", tools.CONFIG.replace(b"s1b-vendor", b"s2b-vendor"))
    # LLVM runs with one compiler worker. Keep rustc's jemalloc from
    # retaining growing, unused virtual extents in the bounded build guest.
    env = {"MALLOC_CONF": "narenas:1,retain:false", "PATH": tools.TOOL_PATH, "RUSTC": "rustc", "CARGO_NET_OFFLINE": "true",
           "HOME": str(ROOT / "home"), "CARGO_HOME": str(ROOT / "cargo-home"),
           "TMPDIR": str(ROOT / "tmp"),
           "LD_LIBRARY_PATH": f"{tools.SEED}/lib:{tools.HOST_SYSROOT}/lib", "LC_ALL": "C"}
    original = SOURCE.read_bytes()
    if original != (INPUT / SOURCE).read_bytes() or original.count(BASE) != 1:
        raise ValueError("unexpected DiagnosticsOS source")
    tools.CHILD_WAIT_SECONDS = 2900
    if sys.argv[1:] not in ([], ["candidate"]):
        raise ValueError("invalid service build variant")
    candidate = bool(sys.argv[1:])
    if candidate:
        SOURCE.write_bytes(original.replace(BASE, EDIT))
    pid, program = build(tools, 1, env, ROOT / "target")
    product = ROOT / "diagnosticsos.elf"
    program.rename(product)
    hashes = [hashlib.sha256(original).digest(), tools.digest(SOURCE),
              tools.digest("Cargo.lock"), tools.digest(product)]
    # Only an admitted image volume exposes the retained rootfs inode.
    imported = Path("/tmp/.kagiroi-rootfs.cpio")
    if imported.exists():
        with imported.open("rb", buffering=0) as archive:
            if archive.read(6) not in (b"070701", b"070702"):
                raise ValueError("unexpected build volume input")
        with product.open("rb", buffering=0) as binary, open("/tmp/.kagiroi-candidate", "xb", buffering=0) as candidate_file:
            while True:
                data = binary.read(32768)
                if not data:
                    break
                written = 0
                while written < len(data):
                    n = candidate_file.write(memoryview(data)[written:])
                    if not n:
                        raise OSError("short candidate write")
                    written += n
            os.fsync(candidate_file.fileno())
    tools.write_record(struct.pack("<8s3I", b"K237S2B\x02", os.getpid(), pid, candidate) + b"".join(hashes))


if __name__ == "__main__":
    tools = load("guest_build", "self-host-s1b.py")
    try:
        run(tools)
    except Exception as error:
        trace = error.__traceback__
        while trace.tb_next:
            trace = trace.tb_next
        detail = tools.STDERR or str(error).encode("utf-8", errors="replace")
        tools.write_record(struct.pack("<8sIIiiiI", b"E237S2B\x01", os.getpid(), tools.STAGE,
            tools.CHILD, tools.STATUS, getattr(error, "errno", None) or 0, trace.tb_lineno) + detail[:280])
        os._exit(2)
