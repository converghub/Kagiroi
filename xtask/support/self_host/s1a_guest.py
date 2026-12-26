"""S1a workload, invoked by the fixed guest launcher inside its disposable VM."""
from errno import EEXIST
import hashlib
import json
import os
import struct

SEED = "/opt/kagiroi/rust"
RUSTC = SEED + "/bin/rustc"
CARGO = SEED + "/bin/cargo"
HOST = "aarch64-unknown-linux-gnu"
LINKER_DIRECTORY = SEED + "/lib/rustlib/" + HOST + "/bin"
LINKER = "rust-lld"
ROOT = "/tmp/k237-build"
TARGET_FLAGS = ["--sysroot="+SEED, "-Cpanic=abort", "-Crelocation-model=static", "-Clinker="+LINKER]
# The stable GNU LLD spelling avoids enabling rustc-internal lint passes.
LINK_FLAGS = ["-Clinker-flavor=ld.lld", "-Clink-arg=-nostdlib",
              "-Clink-arg=--no-mmap-output-file", "-Clink-arg=--threads=1"]
RUSTFLAGS = TARGET_FLAGS + LINK_FLAGS
CARGO_RUSTFLAGS = TARGET_FLAGS + ["-Ccodegen-units=1", "-Zthreads=1", "-Zno-parallel-backend"] + LINK_FLAGS
SOURCE = b'''#![no_std]
#![no_main]
use core::arch::asm;
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! { loop {} }
#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let msg = b"guest-one";
    unsafe {
        asm!("svc 0", in("x8") 64usize, inlateout("x0") 1usize => _,
             in("x1") msg.as_ptr(), in("x2") msg.len(), options(nostack));
        asm!("svc 0", in("x8") 93usize, in("x0") 23usize, options(noreturn));
    }
}
'''

def file_hash(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(65536), b""):
            h.update(block)
    return h.digest()

def fresh(path, payload):
    with open(path, "xb") as f:
        f.write(payload)
        f.flush()
        os.fsync(f.fileno())

STAGES = ("rustc-version", "cargo-version", "rustc-one", "elf-one", "rustc-two",
          "elf-two", "invalid", "cargo-build", "cargo-output", "cargo-warm")
CURRENT_STAGE = 0
LAST_PID = 0
LAST_STATUS = -1
LAST_STDERR = b""
CHECKPOINT_BYTES = 0
SEED_WRITE_ERRNO = -1
STALE_OUTPUT_ERRNO = -1

def checkpoint(stage, phase, pid):
    global CHECKPOINT_BYTES
    data = struct.pack("<2sBBI", b"K2", stage, phase, pid)
    if os.write(2, data) != len(data):
        raise OSError("short stage observation")
    CHECKPOINT_BYTES += len(data)

def invoke(tag, path, args, env):
    global CURRENT_STAGE, LAST_PID, LAST_STATUS, LAST_STDERR
    CURRENT_STAGE = STAGES.index(tag) + 1
    LAST_PID, LAST_STATUS, LAST_STDERR = 0, -1, b""
    output = ROOT + "/" + tag + ".out"
    write_out = os.open(output, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        read_err, write_err = os.pipe()
        try:
            done_read, done_write = os.pipe()
            # Only a pre-exec failure writes to this pipe. A successful exec
            # closes the writer, including when the program starts threads.
            if os.get_inheritable(done_write):
                raise ValueError("exec status pipe lacks CLOEXEC")
            pid = os.fork()
            if pid > 0:
                LAST_PID = pid
                checkpoint(CURRENT_STAGE, 1, pid)
            if pid == 0:
                step = 1
                try:
                    os.close(done_read)
                    os.close(read_err)
                    step = 2
                    if write_out != 1:
                        os.dup2(write_out, 1)
                    step = 3
                    if write_err != 2:
                        os.dup2(write_err, 2)
                    step = 4
                    for fd in (write_out, write_err):
                        if fd not in (1, 2):
                            os.close(fd)
                    step = 5
                    os.execve(path, [path] + args, env)
                except OSError as exc:
                    # This channel remains valid when redirecting stderr fails.
                    os.write(done_write, struct.pack("<4sii", b"EXEC", step, exc.errno))
                    os.close(done_write)
                    os._exit(126)
        finally:
            os.close(write_err)
    finally:
        os.close(write_out)
    os.close(done_write)
    control = b""
    try:
        while len(control) < 12:
            chunk = os.read(done_read, 12-len(control))
            if not chunk:
                break
            control += chunk
    finally:
        os.close(done_read)
    # Drain before wait so a child's diagnostic can exceed the pipe's capacity.
    # The first 64 KiB remain available even if workspace opens or wait fail.
    captured = bytearray()
    try:
        while True:
            chunk = os.read(read_err, 4096)
            if not chunk:
                break
            captured.extend(chunk[:65536-len(captured)])
    finally:
        LAST_STDERR = control + bytes(captured)
        os.close(read_err)
    waited, status = os.waitpid(pid, 0)
    LAST_STATUS = status
    checkpoint(CURRENT_STAGE, 2, waited)
    if control:
        if len(control) != 12 or control[:4] != b"EXEC" or waited != pid or status != 126 << 8:
            raise ValueError("invalid child setup result")
        raise OSError(struct.unpack_from("<i", control, 8)[0], "child setup")
    if waited != pid or not os.WIFEXITED(status):
        raise ValueError("unconsumed or signaled child")
    return pid, os.WEXITSTATUS(status), output

def elf_digest(path):
    with open(path, "rb") as f:
        head = f.read(64)
    if (len(head) != 64 or head[:6] != b"\x7fELF\x02\x01" or
            struct.unpack_from("<H", head, 18)[0] != 183):
        raise ValueError("wrong output image")
    return file_hash(path)

def require_absent(path):
    try:
        os.lstat(path)
    except FileNotFoundError:
        return
    raise FileExistsError(EEXIST, "prior output exists", path)


def compile_fresh(tag, source, target, env):
    require_absent(target)
    return invoke(tag, RUSTC, [source, "--edition=2024", "--target", HOST, "-o", target] + RUSTFLAGS, env)


def reject_stale_elf(env):
    # A real ELF already present in the disposable rootfs is used only as the
    # negative fixture. It must never be executed or credited to this build.
    origin = "/lib/ld-linux-aarch64.so.1"
    target = ROOT + "/stale"
    with open(origin, "rb") as src, open(target, "xb") as dst:
        for block in iter(lambda: src.read(65536), b""):
            dst.write(block)
    expected = elf_digest(origin)
    inode = os.lstat(target).st_ino
    fresh("stale.rs", SOURCE)
    try:
        compile_fresh("rustc-one", "stale.rs", target, env)
    except FileExistsError as exc:
        if (exc.errno == EEXIST and exc.filename == target and CURRENT_STAGE == 0
                and LAST_PID == 0 and os.lstat(target).st_ino == inode and elf_digest(target) == expected):
            return exc.errno
        raise
    raise ValueError("accepted a pre-existing ELF")


INVALID_SOURCE = b"#![no_std]\nconst BROKEN: u8 = ;\n"

def emitted_invalid_source_diagnostic(stderr):
    for line in stderr:
        try:
            message = json.loads(line)
        except (UnicodeDecodeError, json.JSONDecodeError):
            # The loader and allocator may also write to stderr.
            continue
        if (isinstance(message, dict) and message.get("$message_type") == "diagnostic"
                and message.get("level") == "error"
                and any(span.get("file_name") == "invalid.rs" and span.get("is_primary") is True
                        and span.get("byte_start") == INVALID_SOURCE.index(b";")
                        for span in message.get("spans", []) if isinstance(span, dict))):
            return True
    return False


def checked_version(tag, path, env):
    pid, status, output = invoke(tag+"-version", path, ["--version"], env)
    if status: raise ValueError(tag+" version failed")
    # The distribution's Cargo package version uses its internal crate
    # numbering. Both release binaries include the signed commit and date.
    with open("/opt/kagiroi/rust-seed-inputs.json", encoding="utf-8") as stream:
        version = json.load(stream)["archives"][tag]["version"]
    with open(output, "rb") as stream:
        reported = stream.read(257)
    revision = version[version.index("("):].encode("ascii")
    if len(reported) > 256 or not reported.startswith(tag.encode("ascii")+b" ") or not reported.rstrip().endswith(revision):
        raise ValueError(tag+" version identity")
    return pid


def run():
    global SEED_WRITE_ERRNO, STALE_OUTPUT_ERRNO
    checkpoint(0, 1, os.getpid())
    # Probe write access without writing any seed bytes. Keep the outcome even
    # if an independent compiler test fails later in this disposable guest.
    try:
        fd = os.open(RUSTC, os.O_WRONLY)
    except OSError as exc:
        SEED_WRITE_ERRNO = exc.errno
    else:
        os.close(fd)
        SEED_WRITE_ERRNO = 0
    os.mkdir(ROOT, 0o700)
    os.chdir(ROOT)
    for d in ["home", "cargo-home", "tmp", "src"]:
        os.mkdir(d, 0o700)
    # These DSOs are part of the same signed seed as the executables. The
    # guest does not inherit library search paths from the host or its shell.
    env = {"PATH": LINKER_DIRECTORY + ":" + SEED + "/bin", "LD_LIBRARY_PATH": SEED+"/lib",
           "RUSTC": RUSTC, "HOME": ROOT+"/home",
           "CARGO_HOME": ROOT+"/cargo-home", "TMPDIR": ROOT+"/tmp",
           "CARGO_TARGET_DIR": ROOT+"/target", "CARGO_INCREMENTAL": "0",
           "CARGO_NET_OFFLINE":"true", "LC_ALL":"C"}
    # The compiler searches its fixed sysroot and this immutable PATH. Bind
    # the exact named linker to the file from the signed compiler archive.
    linker = LINKER_DIRECTORY + "/" + LINKER
    with open(SEED + "-seed-inputs.json", encoding="utf-8") as stream:
        signed = json.load(stream)["files"][linker[len(SEED)+1:]]
    if signed["component"] != "rustc" or file_hash(linker).hex() != signed["sha256"]:
        raise ValueError("linker seed identity")
    STALE_OUTPUT_ERRNO = reject_stale_elf(env)
    checkpoint(0, 2, os.getpid())
    rustc_version_pid = checked_version("rustc", RUSTC, env)
    record = bytearray()
    for tag, message in [("one",b"guest-one"), ("two",b"guest-two")]:
        source, target = tag+".rs", ROOT+"/"+tag
        fresh(source, SOURCE.replace(b"guest-one", message))
        pid, status, _ = compile_fresh("rustc-"+tag, source, target, env)
        if status: raise ValueError("rustc failed")
        digest = elf_digest(target)
        child, status, out = invoke("elf-"+tag,target,[],env)
        with open(out,"rb") as output:
            if status != 23 or output.read(10) != message: raise ValueError("generated ELF outcome")
        record.extend(struct.pack("<II",pid,child) + file_hash(source) + digest)
    fresh("invalid.rs", INVALID_SOURCE)
    require_absent("invalid-output")
    pid, status, _ = invoke("invalid", RUSTC, ["invalid.rs", "--crate-type=lib",
                            "--error-format=json", "-o", "invalid-output"] + RUSTFLAGS, env)
    if status != 1:
        raise ValueError("unexpected invalid-source compiler exit")
    require_absent("invalid-output")
    if not emitted_invalid_source_diagnostic(LAST_STDERR.splitlines()):
        raise ValueError("missing diagnostic for invalid.rs")
    record.extend(struct.pack("<II",pid,status))
    cargo_version_pid = checked_version("cargo", CARGO, env)
    record = bytearray(struct.pack("<8sIII", b"K237S1A\x03", os.getpid(), rustc_version_pid, cargo_version_pid)) + record
    fresh("Cargo.toml",b'[package]\nname="k237"\nversion="0.1.0"\nedition="2024"\n[profile.dev]\npanic="abort"\ndebug=0\nincremental=false\n')
    fresh("Cargo.lock",b'version = 4\n\n[[package]]\nname = "k237"\nversion = "0.1.0"\n')
    fresh("src/main.rs",SOURCE.replace(b"guest-one",b"cargo-one"))
    # Both the tool and linker come from the signed, read-only seed. Make
    # Cargo propagate that exact search path to each compiler invocation.
    env["RUSTC"] = "rustc"
    require_absent(LINKER_DIRECTORY + "/rustc")
    with open(SEED + "-seed-inputs.json", encoding="utf-8") as seed_input:
        compiler = json.load(seed_input)["files"]["bin/rustc"]
    if compiler["component"] != "rustc" or file_hash(RUSTC).hex() != compiler["sha256"]:
        raise ValueError("compiler seed identity")
    fresh("cargo-home/config.toml", ('[env]\nPATH = { value = "' + env["PATH"] + '", force = true }\n').encode("ascii"))
    env["CARGO_ENCODED_RUSTFLAGS"]="\x1f".join(CARGO_RUSTFLAGS)
    require_absent("target")
    cargo_args = ["build", "--offline", "--locked", "-j", "1", "--target", HOST, "--message-format=json"]
    exe = ROOT+"/target/"+HOST+"/debug/k237"
    def cargo_artifact(tag, expected_fresh):
        pid, status, out = invoke(tag, CARGO, cargo_args, env)
        if status:
            raise ValueError(tag+" failed")
        with open(out, encoding="utf-8") as output:
            artifacts = [e for line in output if (e := json.loads(line)).get("reason") == "compiler-artifact"
                         and e["target"]["name"] == "k237" and e.get("executable")]
        if len(artifacts) != 1 or artifacts[0]["fresh"] is not expected_fresh or artifacts[0]["executable"] != exe:
            raise ValueError(tag+" artifact identity")
        return pid, artifacts[0]["fresh"]
    pid, _ = cargo_artifact("cargo-build", False)
    digest=elf_digest(exe)
    child,status,out=invoke("cargo-output",exe,[],env)
    with open(out,"rb") as f:
        if status!=23 or f.read(10)!=b"cargo-one": raise ValueError("Cargo ELF outcome")
    record.extend(struct.pack("<II",pid,child)+file_hash("src/main.rs")+digest+file_hash("Cargo.lock"))
    record.extend(struct.pack("<i", SEED_WRITE_ERRNO))
    # A distinct child performs the warm trial after the cold output has run.
    # Both invocations must name the same bytes with the same locked inputs.
    warm, fresh_result = cargo_artifact("cargo-warm", True)
    if elf_digest(exe) != digest or file_hash("Cargo.lock") != record[244:276]:
        raise ValueError("warm invocation changed cold inputs or output")
    record.extend(struct.pack("<IIi", warm, int(fresh_result), STALE_OUTPUT_ERRNO))
    if os.write(1, record) != len(record):
        raise OSError("short observation write")

if __name__ == "__main__":
    try:
        run()
    except Exception as exc:
        # The partial record is a failure even when one or more stages succeeded.
        errno = getattr(exc, "errno", None) or 0
        tb = exc.__traceback__
        while tb.tb_next is not None:
            tb = tb.tb_next
        # The launcher's subsequent EOF/wait may itself be broken. Record the
        # failure coordinates on its separately bound diagnostic sink first.
        marker = struct.pack("<8sIIiiiI", b"K237ERR1", os.getpid(), CURRENT_STAGE,
                             LAST_PID, LAST_STATUS, errno, tb.tb_lineno)
        try:
            os.write(2, marker)
        except OSError:
            pass
        # Preserve the child's own bytes, including when consuming wait itself
        # failed. The line is bound to the rootfs driver source in this run.
        diagnostic = LAST_STDERR
        # Preserve a positioned suffix of the actual stderr. Tool version
        # warnings and echoed argv may precede the failure by hundreds of bytes.
        remaining = max(0, 512 - CHECKPOINT_BYTES - 40 - 32 - 48)
        cause = diagnostic.find(b"expecting a current working directory")
        offset = cause if cause >= 0 else max(0, len(diagnostic) - remaining)
        diagnostic = diagnostic[offset:offset + remaining]
        os.write(1, struct.pack("<8sIIiiiiiIII", b"E237S1A\x04", os.getpid(),
                                CURRENT_STAGE, LAST_PID, LAST_STATUS, errno, SEED_WRITE_ERRNO,
                                STALE_OUTPUT_ERRNO, tb.tb_lineno, offset, len(diagnostic)) + diagnostic)
        os._exit(2)
