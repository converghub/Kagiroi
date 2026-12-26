"""Fixed, offline build-helper workload for the S1b disposable guest."""
import errno
import hashlib
import json
import mmap
import os
import signal
import struct
import time

INPUT = "/opt/kagiroi"
SEED = INPUT + "/rust"
HOST = "aarch64-unknown-linux-gnu"
TARGET = "aarch64-unknown-none"
ROOT = "/tmp/k237-s1b"
HOST_SYSROOT = f"{SEED}/lib/rustlib/{HOST}"
LINKER_DIR = HOST_SYSROOT + "/bin"
RUST_LLD = LINKER_DIR + "/rust-lld"
CARGO = SEED + "/bin/cargo"
RUSTC = SEED + "/bin/rustc"
RUSTC_COMMIT = b"366a1b93e7f466ebe559477add05f064873d0c71"
# The pinned linker has a stable absolute path in the mounted toolchain.
TOOL_PATH = f"{SEED}/bin:{LINKER_DIR}"
CRT = "/usr/lib/aarch64-linux-gnu"
GNU_LIB = "/lib/aarch64-linux-gnu"
NATIVE_LIBRARIES = ("libc.so.6", "libgcc_s.so.1")
LIMIT = 16 * 1024 * 1024
MANIFEST = b"""[package]
name = "k237-build-helper"
version = "0.1.0"
edition = "2024"
[dependencies]
generic-array = { version = "=0.14.7", default-features = false }
[profile.dev]
panic = "abort"
debug = 0
incremental = false
strip = "symbols"
[profile.dev.package.k237-build-helper]
opt-level = 1
"""
SOURCE = b"""#![no_std]
#![no_main]
use core::arch::asm;
use generic_array::{GenericArray, typenum::U16};
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub extern "C" fn _start() -> ! {
    core::arch::naked_asm!("ldr x0, [sp]", "b {entry}", entry = sym entry);
}
extern "C" fn entry(argc: usize) -> ! {
    if argc > 1 {
        unsafe { asm!("brk #1000", options(noreturn)) };
    }
    let msg = GenericArray::<u8, U16>::from(*b"k237-link-script");
    unsafe {
        asm!("svc 0", in("x8") 64usize, inlateout("x0") 1usize => _,
             in("x1") msg.as_ptr(), in("x2") msg.len(), options(nostack));
        asm!("svc 0", in("x8") 93usize, in("x0") 23usize, options(noreturn));
    }
}
"""
BASE_FLAGS = [
    "-Zthreads=1", "-Zno-parallel-backend",
    # Select GNU LLD without enabling the compiler-internal lint suite.
    "-Clinker-flavor=ld.lld", "-Clink-arg=--mmap-output-file",
    "-Clink-arg=--threads=1",
]


def cargo_config(*, target_profile_units=False):
    # Preserve the host flags (including their order) for the fixed GNU seed.
    host_flags = ["--sysroot=" + SEED, "-Ccodegen-units=1", *BASE_FLAGS]
    target_flags = ["--sysroot=" + SEED, *BASE_FLAGS] if target_profile_units else host_flags
    return (
        "target-applies-to-host = false\n"
        '[source.crates-io]\nreplace-with = "s1b-vendor"\n'
        f'[source.s1b-vendor]\ndirectory = "{INPUT}/s1b-vendor"\n'
        "[env]\n"
        f'PATH = {{ value = "{TOOL_PATH}", force = true }}\n'
        "[host]\n"
        f'linker = "{RUST_LLD}"\n'
        "rustflags = " + json.dumps(host_flags + [
            "-Clink-arg=--dynamic-linker=/lib/ld-linux-aarch64.so.1",
            f"-Clink-arg={CRT}/Scrt1.o",
            f"-Lnative={CRT}", f"-Lnative={GNU_LIB}",
            # There is no GCC driver in this profile to supply the startup
            # runtime. Keep the exact DSOs after the static Rust archives.
            "-Clink-arg=-Bdynamic", "-Clink-arg=--no-as-needed",
            f"-Clink-arg={GNU_LIB}/libc.so.6", f"-Clink-arg={GNU_LIB}/libgcc_s.so.1",
        ]) + "\n"
        f"[target.{TARGET}]\n"
        f'linker = "{RUST_LLD}"\n'
        "rustflags = " + json.dumps(target_flags + ["-Crelocation-model=static"]) + "\n"
    ).encode("ascii")


CONFIG = cargo_config()
STAGE = 0
CHILD = 0
STATUS = -1
STDERR = b""
CHILD_WAIT_SECONDS = 660


def fresh(path, data):
    with open(path, "xb") as file:
        file.write(data)


def digest(path):
    with open(path, "rb") as file:
        return hashlib.file_digest(file, "sha256").digest()


def verify_mapped_input(path):
    with open(path, "rb") as source:
        size = os.fstat(source.fileno()).st_size
        raw = hashlib.file_digest(source, "sha256").digest()
        with mmap.mmap(source.fileno(), size, mmap.MAP_PRIVATE, mmap.PROT_READ) as mapped:
            if hashlib.sha256(mapped).digest() != raw:
                raise ValueError("file mapping differs from read")
    return raw


def verify_shared_file(path):
    page = mmap.PAGESIZE
    length = 3 * page + 19
    with open(path, "x+b", buffering=0) as source:
        os.ftruncate(source.fileno(), length)
        with open(path, "rb", buffering=0) as reader:
            denied(lambda: mmap.mmap(reader.fileno(), page, mmap.MAP_SHARED, mmap.PROT_WRITE).close(),
                   {errno.EACCES, errno.EPERM})
            with mmap.mmap(source.fileno(), length, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE) as writer:
                with mmap.mmap(reader.fileno(), page, mmap.MAP_SHARED, mmap.PROT_READ, offset=page) as view:
                    writer[page + 5:page + 10] = b"alias"
                    if os.pread(reader.fileno(), 5, page + 5) != b"alias" or view[5:10] != b"alias":
                        raise ValueError("shared store not visible to descriptor and offset alias")
                    if os.pwrite(source.fileno(), b"write", page + 5) != 5 or view[5:10] != b"write":
                        raise ValueError("descriptor write not visible to mapping")
                    pid = os.fork()
                    if pid == 0:
                        if view[5:10] != b"write":
                            os._exit(31)
                        writer[page + 5:page + 10] = b"child"
                        os._exit(0)
                    status = wait_child_until(pid, time.monotonic() + CHILD_WAIT_SECONDS)
                    if status is None:
                        terminate_timed_out_child(pid)
                        raise TimeoutError(errno.ETIMEDOUT, "shared map child deadline", path)
                    if os.waitstatus_to_exitcode(status) != 0 or view[5:10] != b"child":
                        raise ValueError("inherited shared mapping differs")
                writer.flush()
                os.fsync(source.fileno())
                if os.pread(reader.fileno(), 5, page + 5) != b"child" or os.fstat(reader.fileno()).st_size != length:
                    raise ValueError("shared file sync or final partial page differs")
                os.rename(path, path + ".moved")
                with open(path + ".moved", "rb") as reopened:
                    if os.pread(reopened.fileno(), 5, page + 5) != b"child":
                        raise ValueError("shared mapping lost after rename")
                os.unlink(path + ".moved")
                writer[0:4] = b"open"
                if os.pread(reader.fileno(), 4, 0) != b"open":
                    raise ValueError("unlinked shared inode differs")


def denied(callback, expected):
    try:
        callback()
    except OSError as error:
        if error.errno not in expected:
            raise
        return error.errno
    raise ValueError("operation unexpectedly succeeded")


def assert_no_children():
    try:
        pid, status = os.waitpid(-1, os.WNOHANG)
    except ChildProcessError as error:
        if error.errno == errno.ECHILD:
            return
        raise
    raise ValueError(f"unexpected child wait result: pid={pid}, status={status}")


def read_child_diagnostic(stage, *, timed_out=False):
    with open(f"stage-{stage}.err", "rb") as err:
        if timed_out:
            err.seek(max(0, os.fstat(err.fileno()).st_size - 16384))
        lines = err.read(16384).splitlines()
    # Keep the first failure ahead of Cargo's full rustc command.
    index = next((i for i, line in enumerate(lines)
                  if line.startswith((b"error", b"thread ", b"rustc:"))), None)
    if timed_out and index is None:
        return b"\n".join(lines)[-280:]
    return b"\n".join(lines[index or 0:])[:280]


def wait_child_until(pid, deadline):
    # The descriptor is opened only by the parent, after fork. waitpid always
    # reaps this same child and owns its status, including when it was already
    # a zombie before pidfd_open or the guest cannot provide a pollable pidfd.
    waited, status = os.waitpid(pid, os.WNOHANG)
    if waited == pid:
        return status
    fd = None
    poller = None
    delay = 0.001
    try:
        if hasattr(os, "pidfd_open"):
            try:
                import select
                fd = os.pidfd_open(pid)
                poller = select.poll()
                poller.register(fd, select.POLLIN)
            except (ImportError, OSError):
                poller = None
        while (remaining := deadline - time.monotonic()) > 0:
            if poller is not None:
                try:
                    events = poller.poll(max(1, min(250, int(remaining * 1000))))
                except InterruptedError:
                    continue
                except OSError:
                    events = ()
                    poller = None
            else:
                time.sleep(min(remaining, delay))
                delay = min(0.25, delay * 2)
                events = ()
            waited, status = os.waitpid(pid, os.WNOHANG)
            if waited == pid:
                return status
            if events:
                # A stale/error/early event cannot establish process exit.
                # Fall back to bounded waiting instead of spinning on it.
                poller = None
        return None
    finally:
        if fd is not None:
            os.close(fd)


def terminate_timed_out_child(pid):
    # This PID denotes our still-unreaped child even if it exited at the deadline.
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    status = wait_child_until(pid, time.monotonic() + 5)
    return -1 if status is None else status


def invoke(stage, path, args, env, *, owned_fds=None):
    global STAGE, CHILD, STATUS, STDERR
    STAGE, CHILD, STATUS, STDERR = stage, 0, -1, b""
    with open(f"stage-{stage}.out", "xb") as out, open(f"stage-{stage}.err", "xb") as err:
        read_end, write_end = os.pipe()  # CLOEXEC; a successful exec closes the error channel.
        if owned_fds is not None:
            owned_fds.extend((out.fileno(), err.fileno(), read_end, write_end))
        try:
            pid = os.fork()
            if pid == 0:
                try:
                    os.close(read_end)
                    os.dup2(out.fileno(), 1)
                    os.dup2(err.fileno(), 2)
                    os.execve(path, [path, *args], env)
                except OSError as error:
                    os.write(write_end, struct.pack("<i", error.errno))
                    os._exit(126)
            CHILD = pid
            os.close(write_end)
            write_end = -1
            status = wait_child_until(pid, time.monotonic() + CHILD_WAIT_SECONDS)
            if status is None:
                STATUS = -1
                STDERR = read_child_diagnostic(stage, timed_out=True)
                STATUS = terminate_timed_out_child(pid)
                raise TimeoutError(errno.ETIMEDOUT, "child deadline expired", path)
            STATUS = status
            if not os.WIFEXITED(STATUS):
                raise ValueError("child status unavailable")
            error = os.read(read_end, 5)
            if error:
                if len(error) != 4 or os.WEXITSTATUS(STATUS) != 126:
                    raise ValueError("invalid exec failure")
                raise OSError(struct.unpack("<i", error)[0], "execve", path)
        finally:
            if write_end >= 0:
                os.close(write_end)
            os.close(read_end)
    STDERR = read_child_diagnostic(stage)
    return pid, os.WEXITSTATUS(STATUS), f"stage-{stage}.out"


def build(env):
    global STDERR
    pid, status, output = invoke(2, CARGO, [
        "-Zhost-config", "-Ztarget-applies-to-host", "build", "--offline", "--locked",
        "-j", "1", "--target", TARGET, "--message-format=json",
    ], env)
    scripts, executable = [], []
    with open(output, encoding="utf-8") as stream:
        for line in stream:
            event = json.loads(line)
            if status != 0 and event["reason"] == "compiler-message":
                message = event["message"]
                if message["level"] == "error":
                    detail = message["rendered"] or message["message"]
                    STDERR = detail.encode("utf-8")[:280]
                    break
            if event["reason"] == "build-script-executed":
                scripts.append(event)
            elif (event["reason"] == "compiler-artifact" and event.get("executable")
                  and event["target"]["kind"] == ["bin"]):
                executable.append(event)
    if status != 0:
        raise ValueError("Cargo build failed")
    path = f"{ROOT}/target/{TARGET}/debug/k237-build-helper"
    if len(scripts) != 2 or len(executable) != 1:
        raise ValueError(f"Cargo reported {len(scripts)} executed scripts and {len(executable)} binaries")
    artifact = executable[0]
    if artifact["executable"] != path or artifact["fresh"] is not False:
        raise ValueError(f"unexpected Cargo artifact {artifact['executable']}, fresh={artifact['fresh']}")
    if sum(event["package_id"] == artifact["package_id"] for event in scripts) != 1:
        raise ValueError("missing application build script execution")
    if not any(event["package_id"].endswith("#generic-array@0.14.7") for event in scripts):
        raise ValueError(f"dependency build script missing: {[s['package_id'] for s in scripts]}")
    with open(path, "rb") as elf:
        header = elf.read(64)
    if (len(header) != 64 or header[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<HHIQQ", header, 16) != (2, 183, 1, 0x400000, 64)):
        raise ValueError("missing linker-script entry or invalid target ELF")
    return pid, path


def run():
    os.mkdir(ROOT, 0o700)
    os.chdir(ROOT)
    for name in ("cargo-home", "home", "tmp", "src"):
        os.mkdir(name, 0o700)
    originals = {name: f"{INPUT}/hello-{name}" for name in ("build.rs", "linker.ld")}
    originals["Cargo.lock"] = f"{INPUT}/s1b-Cargo.lock"
    for name, origin in originals.items():
        with open(origin, "rb") as file:
            fresh(name, file.read(65536))
    for name, data in (("Cargo.toml", MANIFEST),
                       ("src/main.rs", SOURCE), ("cargo-home/config.toml", CONFIG)):
        fresh(name, data)
    paths = ("build.rs", "linker.ld", "Cargo.toml", "Cargo.lock", "src/main.rs", "cargo-home/config.toml")
    inputs = {path: digest(path) for path in paths}
    if any(inputs[name] != digest(path) for name, path in originals.items()):
        raise ValueError("copied inputs differ from read-only source")
    libraries = [verify_mapped_input(f"{GNU_LIB}/{name}") for name in NATIVE_LIBRARIES]
    read_only = denied(lambda: os.close(os.open(originals["build.rs"], os.O_WRONLY)), {
        errno.EROFS, errno.EPERM, errno.EACCES,
    })
    fresh("日本語", b"old-fd")
    fd = os.open("日本語", os.O_RDONLY)
    os.close(fd)
    closed_fd = denied(lambda: os.read(fd, 1), {errno.EBADF})
    os.unlink("日本語")
    fresh("日本語", b"fd-lifetime")
    reopened = os.open("日本語", os.O_RDONLY)
    if reopened != fd:
        try:
            os.dup2(reopened, fd, inheritable=False)
        finally:
            os.close(reopened)
    try:
        if os.read(fd, 32) != b"fd-lifetime":
            raise ValueError("incorrect descriptor reuse")
    finally:
        os.close(fd)
    with open("capacity", "xb") as file:
        full = denied(lambda: os.ftruncate(file.fileno(), LIMIT + 1), {errno.ENOSPC})
        if os.fstat(file.fileno()).st_size != 0:
            raise ValueError("quota rejection changed output")
    os.unlink("capacity")
    payload = b"workspace-write" * 2048
    with open("日本語", "wb", buffering=0) as stream:
        written = 0
        while written < len(payload):
            n = stream.write(payload[written:])
            if n is None or not 0 < n <= len(payload) - written:
                raise ValueError("no progress in workspace write")
            written += n
    if digest("日本語") != hashlib.sha256(payload).digest():
        raise ValueError("short write changed bytes")
    verify_mapped_input("日本語")
    verify_shared_file("mapped-work-file")
    os.unlink("日本語")
    # rustc closes its temporary archive directory using fdopendir after rename.
    os.mkdir("archive-test", 0o700)
    fresh("archive-test/tmp.a", b"archive")
    os.rename("archive-test/tmp.a", "archive-test.a")
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    denied(lambda: os.close(os.open("archive-test.a", flags)), {errno.ENOTDIR})
    fd = os.open("archive-test", flags)
    try:
        if os.listdir(fd):
            raise ValueError("temporary archive directory is not empty")
    finally:
        os.close(fd)
    os.rmdir("archive-test")
    os.unlink("archive-test.a")
    vendor_cwd = f"{INPUT}/s1b-vendor/version_check-0.9.5"
    os.chdir(vendor_cwd)
    if os.getcwd() != vendor_cwd:
        raise ValueError("incorrect read-only build working directory")
    os.chdir(ROOT)
    env = {
        "PATH": TOOL_PATH,
        "LD_LIBRARY_PATH": f"{SEED}/lib:{HOST_SYSROOT}/lib",
        "RUSTC": "rustc", "HOME": ROOT + "/home", "TMPDIR": ROOT + "/tmp",
        "CARGO_HOME": ROOT + "/cargo-home", "CARGO_TARGET_DIR": ROOT + "/target",
        "CARGO_NET_OFFLINE": "true", "LC_ALL": "C",
    }
    no_exec = denied(lambda: invoke(1, ROOT + "/missing-executable", [], env), {errno.ENOENT})
    exec_pid = CHILD
    assert_no_children()
    missing = ROOT + "/missing-executable"
    denied(lambda: os.posix_spawn(missing, [missing], env), {errno.ENOENT})
    assert_no_children()
    output = ROOT + "/spawned-compiler.out"
    actions = [(os.POSIX_SPAWN_OPEN, 1, output, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)]
    compiler_pid = os.posix_spawn(RUSTC, [RUSTC, "-vV"], env, file_actions=actions)
    raw_status = wait_child_until(compiler_pid, time.monotonic() + CHILD_WAIT_SECONDS)
    if raw_status is None:
        terminate_timed_out_child(compiler_pid)
        raise TimeoutError(errno.ETIMEDOUT, "spawned compiler deadline", RUSTC)
    version_status = os.waitstatus_to_exitcode(raw_status)
    with open(output, "rb") as version:
        fields = dict(line.split(b": ", 1) for line in version.read(4096).splitlines() if b": " in line)
    if (version_status != 0 or fields.get(b"commit-hash") != RUSTC_COMMIT
            or fields.get(b"host") != HOST.encode("ascii")):
        raise ValueError("unexpected guest Rust compiler identity")
    assert_no_children()
    cargo_pid, elf = build(env)
    assert_no_children()
    out_hash = digest(elf)
    run_pid, exit_code, output = invoke(3, elf, [], env)
    with open(output, "rb") as stream:
        if stream.read(32) != b"k237-link-script" or exit_code != 23:
            raise ValueError("generated program outcome")
    trapped_pid, breakpoint_exit, _ = invoke(5, elf, ["breakpoint"], env)
    if breakpoint_exit != 128 + signal.SIGTRAP:
        raise ValueError("breakpoint child did not terminate")
    if inputs != {path: digest(path) for path in paths} or out_hash != digest(elf):
        raise ValueError("build inputs or output changed")
    assert_no_children()
    record = struct.pack("<8s11I", b"K237S1B\x02", os.getpid(), exec_pid, cargo_pid,
                         run_pid, no_exec, read_only, closed_fd, full, exit_code,
                         trapped_pid, breakpoint_exit)
    write_record(record + b"".join(inputs.values()) + b"".join(libraries) + out_hash)


def write_record(record):
    if os.write(1, record) != len(record):
        raise OSError("short S1b observation")


if __name__ == "__main__":
    try:
        run()
    except Exception as error:
        trace = error.__traceback__
        while trace.tb_next is not None:
            trace = trace.tb_next
        record = struct.pack("<8sIIiiiI", b"E237S1B\x01", os.getpid(), STAGE, CHILD,
                             STATUS, getattr(error, "errno", None) or 0, trace.tb_lineno)
        detail = STDERR if STATUS != 0 and STDERR else str(error).encode("utf-8", errors="replace")[:280]
        write_record(record + detail)
        os._exit(2)
