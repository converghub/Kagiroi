"""Build, edit, and run the complete hello_world application in the Kagiroi guest."""
import ctypes
import errno
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import struct


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ROOT = Path("/tmp/k237-s2a")
INPUT = Path("/opt/kagiroi/s2a-source")
tools = load("guest_build", "/opt/kagiroi/self-host-s1b.py")
project = load("guest_project", "/opt/kagiroi/s2a_project.py")
BASE = b"Hello from Kagiroi User Space!"
EDIT = b"Hello from the Kagiroi guest build!"
PROGRAM = ROOT / "target" / tools.TARGET / "debug/hello_world"
OUTER = ("abi", "kagiroi_rt", "libos_common", "linux_compat")


def build(stage, env, cold):
    pid, status, out = tools.invoke(stage, tools.CARGO, [
        "-Zhost-config", "-Ztarget-applies-to-host", "build", "--offline", "--locked",
        "-j", "1", "--target", tools.TARGET, "--package", "hello_world", "--bin", "hello_world",
        "--features", "linux-child-stdio", "--message-format=json",
    ], env)
    if status == 0:
        tools.STDERR = b""
    binaries, libraries, scripts = [], set(), set()
    finished = False
    compiler_probe = False
    with open(out, encoding="utf-8") as stream:
        for line in stream:
            e = json.loads(line)
            reason = e["reason"]
            if reason == "compiler-artifact":
                if cold and e["fresh"]:
                    raise ValueError("cold compilation reused a unit")
                if e["target"]["kind"] == ["bin"]:
                    binaries.append(e)
                if e["target"]["kind"] == ["lib"]:
                    libraries.add(e["target"]["name"])
            elif reason == "build-script-executed":
                scripts.add(e["package_id"])
                if e["package_id"].endswith("#generic-array@0.14.7"):
                    compiler_probe = "relaxed_coherence" in e["cfgs"]
            elif reason == "build-finished":
                finished = e["success"]
            elif reason == "compiler-message" and e["message"]["level"] == "error":
                tools.STDERR = (e["package_id"] + ": " + e["message"]["message"]).encode()[:280]
    if status:
        # Capture the error itself even when Cargo prints a long rustc argv
        # between the outer error and the underlying OS error.
        with open(f"stage-{stage}.err", "rb") as errors:
            errors.seek(max(0, os.fstat(errors.fileno()).st_size - 32768))
            lines = [line.strip() for line in errors.read().splitlines() if line.strip()]
        if lines:
            cause = next((line for line in reversed(lines)
                          if b"os error" in line or b"failed to spawn" in line), lines[-1])
            tools.STDERR = tools.STDERR[:95] + b" | " + cause[:175]
    if status or not finished or len(binaries) != 1 or set(OUTER) - libraries:
        raise ValueError("Cargo did not build the application graph")
    if not compiler_probe:
        raise ValueError("dependency build script did not confirm the compiler version")
    binary = binaries[0]
    if (binary["fresh"] or binary["executable"] != str(PROGRAM)
            or binary["target"]["src_path"] != str(ROOT / "apps/hello_world/src/main.rs")
            or binary["package_id"] not in scripts):
        raise ValueError("Cargo output did not come from the edited package")
    with PROGRAM.open("rb") as stream:
        header = stream.read(64)
    if (len(header) != 64 or header[:6] != b"\x7fELF\x02\x01"
            or struct.unpack_from("<HHIQQ", header, 16) != (2, 183, 1, 0x400000, 64)):
        raise ValueError("invalid AArch64 application ELF")
    tools.assert_no_children()
    return pid


def execute(stage, path, expected, env):
    image = tools.digest(path)
    pid, status, output = tools.invoke(stage, str(path), [], env)
    if status == 0:
        tools.STDERR = b""
    with open(output, "rb") as stream:
        actual = stream.read(512)
    if status or actual != expected + b"\n" or tools.digest(path) != image:
        raise ValueError(f"application exit {status}, stdout {actual[:100]!r}")
    tools.assert_no_children()
    return pid, status, image, hashlib.sha256(actual).digest()


def exercise_child_exit():
    # Both Linux terminal syscalls are nonreturning. A private pipe carries
    # the real return/errno if either one incorrectly returns before reaping.
    syscall = ctypes.CDLL(None, use_errno=True).syscall
    syscall.restype = ctypes.c_long
    tools.STAGE = 7
    completed = 0
    for batch in range(16):
        children = {}
        ready, release = os.pipe()
        try:
            returned, report = os.pipe()
            try:
                wrong = []
                try:
                    for index in range(4):
                        number = 93 + index % 2
                        status = 17 + 4 * batch + index
                        child = os.fork()
                        if child == 0:
                            os.close(release)
                            os.close(returned)
                            if os.read(ready, 1) != b"x":
                                os._exit(250)
                            result = syscall(ctypes.c_long(number), ctypes.c_int(status))
                            error = ctypes.get_errno()
                            os.write(report, struct.pack("<4i", os.getpid(), number, result, error))
                            os._exit(251)
                        children[child] = status
                    if os.write(release, b"xxxx") != 4:
                        raise ValueError("unable to release exit probe children")
                finally:
                    # Partial fork failure must unblock and reap each existing child.
                    os.close(release)
                    release = None
                    os.close(report)
                    for child, status in children.items():
                        tools.CHILD = child
                        waited, tools.STATUS = os.waitpid(child, 0)
                        if waited != child or tools.STATUS != status << 8:
                            wrong.append((child, status, waited, tools.STATUS))
                raw = os.read(returned, 64)
            finally:
                os.close(returned)
        finally:
            os.close(ready)
            if release is not None:
                os.close(release)
        if raw or wrong:
            raise ValueError(f"exit syscall returned {list(struct.iter_unpack('<4i', raw))}, waits {wrong}")
        completed += len(children)
    tools.assert_no_children()
    return completed


def exercise_worker_threads():
    import threading
    results = []
    tools.STAGE = 8
    for index in range(128):
        worker = threading.Thread(target=results.append, args=(index,))
        worker.start()
        worker.join()
    if results != list(range(128)):
        raise ValueError("worker thread join lost a result")
    return len(results)


def run():
    ROOT.mkdir(mode=0o700)
    project.prepare(INPUT, ROOT)
    os.chdir(ROOT)
    for name in ("cargo-home", "home", "tmp"):
        os.mkdir(name, 0o700)
    config = tools.CONFIG.replace(b"s1b-vendor", b"s2a-vendor")
    tools.fresh("cargo-home/config.toml", config)
    env = {"PATH": tools.TOOL_PATH, "RUSTC": "rustc", "CARGO_NET_OFFLINE": "true",
           "HOME": str(ROOT / "home"), "CARGO_HOME": str(ROOT / "cargo-home"),
           "TMPDIR": str(ROOT / "tmp"), "CARGO_TARGET_DIR": str(ROOT / "target"),
           "LD_LIBRARY_PATH": f"{tools.SEED}/lib:{tools.HOST_SYSROOT}/lib", "LC_ALL": "C"}
    main = Path("apps/hello_world/src/main.rs")
    original = main.read_bytes()
    if main.is_symlink() or original != (INPUT / main).read_bytes() or original.count(BASE) != 1:
        raise ValueError("unexpected application source")
    changed = original.replace(BASE, EDIT)
    with open("quota", "xb") as file:
        quota = tools.denied(lambda: os.ftruncate(file.fileno(), 96 * 1024**2 + 1), {errno.ENOSPC})
        if os.fstat(file.fileno()).st_size:
            raise ValueError("quota rejection mutated file")
    tools.CHILD_WAIT_SECONDS = 2900
    workers = exercise_worker_threads()
    base_build = build(1, env, True)
    saved = ROOT / "hello-baseline"
    os.rename(PROGRAM, saved)
    base_pid, base_exit, base_image, base_stdout = execute(2, saved, BASE, env)
    main.write_bytes(changed)
    # Explicitly invalidate only this app's Cargo units. This filesystem has
    # no durable timestamp contract. Dependencies stay in the same target.
    _, status, _ = tools.invoke(3, tools.CARGO, ["clean", "--offline", "--locked",
        "--target", tools.TARGET, "--package", "hello_world"], env)
    if status or PROGRAM.exists():
        raise ValueError("app output invalidation failed")
    changed_build = build(4, env, False)
    changed_pid, changed_exit, changed_image, changed_stdout = execute(5, PROGRAM, EDIT, env)
    if base_image == changed_image or tools.digest(main) != hashlib.sha256(changed).digest():
        raise ValueError("source edit did not produce distinct bytes")
    main.write_bytes(original)
    os.rename(saved, PROGRAM)
    restored_pid, restored_exit, restored_image, restored_stdout = execute(6, PROGRAM, BASE, env)
    if restored_image != base_image or main.read_bytes() != (INPUT / main).read_bytes():
        raise ValueError("restore differs from baseline")
    exit_checks = exercise_child_exit()
    identities = [os.getpid(), base_build, base_pid, changed_build, changed_pid, restored_pid, quota,
                  base_exit, changed_exit, restored_exit]
    digests = [tools.digest(main), hashlib.sha256(changed).digest(), tools.digest("Cargo.lock"),
               base_image, changed_image, restored_image, base_stdout, changed_stdout, restored_stdout]
    tools.write_record(struct.pack("<8s10I", b"K237S2A\x02", *identities) + b"".join(digests) + struct.pack("<2I", exit_checks, workers))


if __name__ == "__main__":
    try:
        run()
    except Exception as error:
        trace = error.__traceback__
        while trace.tb_next:
            trace = trace.tb_next
        message = tools.STDERR or str(error).encode("utf-8", errors="replace")
        tools.write_record(struct.pack("<8sIIiiiI", b"E237S2A\x01", os.getpid(), tools.STAGE,
            tools.CHILD, tools.STATUS, getattr(error, "errno", None) or 0, trace.tb_lineno) + message[:280])
        os._exit(2)
