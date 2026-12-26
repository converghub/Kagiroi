"""Build the fixed AArch64 image in the private workspace of a Kagiroi guest."""
from contextlib import contextmanager
import errno
import hashlib
import importlib.util
import json
import mmap
import os
import re
from pathlib import Path
import stat
import struct
import sys
import time

INPUT = Path("/opt/kagiroi/s3-source")
ROOT = Path("/tmp/k237-s3")
CHECKOUT = ROOT / "checkout"
KEX = ROOT / "kex"
TARGET = ROOT / "target"
PARENT = Path("/tmp/.kagiroi-boot-parent")
CANDIDATE = Path("/tmp/.kagiroi-candidate")
RAW = ROOT / "uefi-aarch64.bin"
REFUSALS = ROOT / "refusals.bin"
PROFILE = "dev-fast"
HELLO_FEATURE = "self-host-s3-probe"
STORAGE_FEATURE = "self-host-image-volume"
# The isolated Cargo home cannot inherit the repository's [unstable]
# bindeps setting. Cargo parses IOOS's artifact dependency even for codegen.
CARGO_FLAGS = ["-Zhost-config", "-Ztarget-applies-to-host", "-Zno-embed-metadata", "-Zbindeps"]
# Cargo appends target rustflags to those from the private config. Keep this
# override off the GNU tools and proc-macro profile. Per-unit opt-levels still
# come from dev-fast.
BARE_METAL_LTO = ('--config', 'target.aarch64-unknown-none.rustflags=["-Clto=off"]')
BASE_LIBRARY_CODEGEN = ("--config", "profile.dev-fast.package.abi.codegen-units=16",
                        "--config", "profile.dev-fast.package.libos_common.codegen-units=16")
KERNEL_FEATURES = ("kernel-build", "include-displayos", "include-linux-compat", "aarch64-run-orchestrator",
                   "aarch64-use-virtual-timer", "aarch64-heap-160m", "guest-native-input")


def verify_fifo_last_writer(path):
    # Use a fresh read description on the same inode; a leaked Cargo writer
    # would keep it from reaching EOF after our duplicated writer closes.
    flags = os.O_CLOEXEC | os.O_NONBLOCK
    with os.fdopen(os.open(path, os.O_RDONLY | flags), "rb", buffering=0) as reader:
        with os.fdopen(os.open(path, os.O_WRONLY | flags), "wb", buffering=0) as writer:
            duplicate = os.dup(writer.fileno())
        try:
            try:
                os.read(reader.fileno(), 1)
            except BlockingIOError:
                pass
            else:
                raise ValueError("generator FIFO lost its duplicated writer")
        finally:
            os.close(duplicate)
        if os.read(reader.fileno(), 1) != b"":
            raise ValueError("generator FIFO did not reach EOF after its last writer closed")


@contextmanager
def generator_jobserver(env, path, jobs):
    if jobs == 1:
        yield
        return
    if jobs != 2:
        raise ValueError("unsupported generator job count")
    os.mkfifo(path, 0o600)
    try:
        control = os.open(path, os.O_RDWR | os.O_CLOEXEC | os.O_NONBLOCK)
        try:
            opened = os.fstat(control)
            named = os.stat(path)
            if (opened.st_ino != named.st_ino or opened.st_mode != named.st_mode
                    or not stat.S_ISFIFO(opened.st_mode) or stat.S_IMODE(opened.st_mode) != 0o600):
                raise ValueError("generator jobserver descriptor and private FIFO metadata differ")
            if os.write(control, b"+") != 1:
                raise OSError("could not seed the generator jobserver")
            previous = env.get("CARGO_MAKEFLAGS")
            env["CARGO_MAKEFLAGS"] = f"-j --jobserver-auth=fifo:{path}"
            try:
                yield
                if os.read(control, 2) != b"+":
                    raise ValueError("generator jobserver token count changed")
                try:
                    os.read(control, 1)
                except BlockingIOError:
                    pass
                else:
                    raise ValueError("unexpected extra generator jobserver token")
            finally:
                if previous is None:
                    env.pop("CARGO_MAKEFLAGS")
                else:
                    env["CARGO_MAKEFLAGS"] = previous
        finally:
            os.close(control)
        verify_fifo_last_writer(path)
    finally:
        os.unlink(path)


def verify_private_fork(tools, path):
    page = mmap.PAGESIZE
    access = mmap.PROT_READ | mmap.PROT_WRITE
    with open(path, "rb", buffering=0) as source:
        original = os.pread(source.fileno(), 5, 0)
        if len(original) != 5 or original in (b"dirty", b"after", b"local"):
            raise ValueError("invalid private fork fixture")
        with (mmap.mmap(source.fileno(), page, mmap.MAP_PRIVATE, access) as file_view,
              mmap.mmap(-1, 3 * page, mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS, access) as anon):
            anon[:5] = b"birth"
            anon[2 * page] = 67
            file_view[:5] = b"dirty"
            ready, notify = os.pipe()
            try:
                child = os.fork()
                if child == 0:
                    try:
                        os.close(notify)
                        if os.read(ready, 1) != b"1" or anon[:5] != b"birth":
                            os._exit(30)
                        if anon[page] != 0 or file_view[:5] != b"dirty":
                            os._exit(31)
                        if sys.platform == "linux":
                            anon.madvise(mmap.MADV_DONTNEED, 2 * page, page)
                            if anon[2 * page] != 0:
                                os._exit(32)
                        anon[page] = 91
                        file_view[:5] = b"local"
                        os._exit(0)
                    except BaseException:
                        os._exit(33)
                os.close(ready)
                ready = -1
                try:
                    anon[:5] = b"later"
                    anon[page] = 17
                    file_view[:5] = b"after"
                    if os.write(notify, b"1") != 1:
                        raise ValueError("fork parent notification failed")
                finally:
                    os.close(notify)
                    notify = -1
                    status = tools.wait_child_until(child, time.monotonic() + tools.CHILD_WAIT_SECONDS)
                    if status is None:
                        tools.terminate_timed_out_child(child)
                        raise TimeoutError(errno.ETIMEDOUT, "private fork child deadline", path)
                code = os.waitstatus_to_exitcode(status)
                if code != 0:
                    raise ValueError(f"private fork child status {code}")
                if (anon[:5] != b"later" or anon[page] != 17 or anon[2 * page] != 67
                        or file_view[:5] != b"after" or os.pread(source.fileno(), 5, 0) != original):
                    raise ValueError("private fork changed parent or source")
            finally:
                for fd in (ready, notify):
                    if fd >= 0:
                        os.close(fd)


def guest_tools(name="self-host-s1b"):
    spec = importlib.util.spec_from_file_location(name, "/opt/kagiroi/" + name + ".py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def cargo_stderr_detail(lines, fallback):
    # Keep the Cargo unit, launch outcome and OS error together inside the
    # guest failure record. The original verbose command stays on disk.
    units = ("error: could not compile `", "error: failed to run custom build command for `")
    start = next((i for i in range(len(lines)-1, -1, -1)
                  if lines[i].startswith(units)), None)
    cause = next((line.strip() for line in reversed(lines[start:] if start is not None else lines)
                  if "(os error " in line or "Function not implemented" in line), None)
    if start is not None and cause:
        launch = next((line.strip() for line in lines[start+1:] if
                       line.lstrip().startswith("could not execute process `")
                       and line.endswith("` (never executed)")), None)
        context = b" | process launch (never executed)" if launch else b""
        return lines[start].encode()[:115] + context + b" | " + cause.encode()[:105]
    if start is not None:
        prior = (line.strip() for line in reversed(lines[:start]) if line.strip())
        preceding = next(prior, "")
        # The adapter owns the scratch directory. Only a child status
        # explicitly emitted by that adapter identifies the codegen child.
        adapter = preceding.startswith("guest compiler ")
        response = re.fullmatch(
            r"error: failed to load argument file: IO error: /tmp/k237-s3/tmp/cargo-link-"
            r"([1-9][0-9]{0,9})/(compile|link)\.args: [^()\r\n]{1,80} \(os error ([1-9][0-9]{0,3})\)",
            next(prior, "") if adapter else preceding)
        if response and (int(response[1]) > 0xffffffff or int(response[3]) > 4095):
            response = None
        if adapter:
            # Older adapters recorded only their own PID and the exit code.
            failure = re.fullmatch(
                r"guest compiler input pid=([1-9][0-9]{0,9}): guest compiler code generation failed: "
                r"(?:child pid=([1-9][0-9]{0,9}) args=(direct|response): )?exit status: ([1-9][0-9]{0,2})",
                preceding)
            if (failure and int(failure[1]) <= 0xffffffff and int(failure[4]) <= 255
                    and (not failure[2] or (failure[2] != failure[1] and int(failure[2]) <= 0xffffffff))):
                parent, child, mode, status = failure.groups()
                if child:
                    preceding = (f"guest compiler parent pid={parent}: child pid={child} "
                                 f"args={mode} | child exit status {status}")
                if response and response[1] == parent and response[2] == "compile" and mode != "direct":
                    owner = (f"guest compiler parent pid={parent}: child pid={child}" if child
                             else f"guest compiler input pid={parent}:")
                    preceding = (f"{owner} compile.args read failed "
                                 f"(os error {response[3]}) | child exit status {status}")
            return lines[start].encode()[:115] + b" | " + preceding.encode()[:142]
        leaf = re.fullmatch(
            r"error: failed to load argument file: IO error: /tmp/k237-s3/tmp/"
            r"cargo-build-script-([1-9][0-9]{0,9})\.args: [^()\r\n]{1,80} \(os error ([1-9][0-9]{0,3})\)",
            preceding)
        if not fallback or fallback.startswith((b"warning", lines[start].encode())):
            for line in lines[start+1:]:
                if line.lstrip().startswith("process didn't exit successfully: `"):
                    status = re.search(r"` \(exit status: ([0-9]{1,3})\)$", line)
                    if status and 0 < int(status[1]) <= 255:
                        if (leaf and int(leaf[1]) <= 0xffffffff and int(leaf[2]) <= 4095
                                and lines[start].startswith("error: could not compile ")
                                and lines[start].endswith(" (build script)") and line.lstrip().startswith(
                                    "process didn't exit successfully: `/tmp/k237-s3/bin/kagiroi-guest-rustc "
                                    "/opt/kagiroi/rust/bin/rustc --crate-name build_script_build ")):
                            detail = (f"build-script args read failed (os error {leaf[2]}) | "
                                      f"file owner pid={leaf[1]} | exit status {status[1]}")
                            return lines[start].encode()[:115] + b" | " + detail.encode()[:142]
                        # Link exec replaces the adapter. The adjacent error
                        # identifies a directory owner, not another child.
                        if (response and response[2] == "link" and line.lstrip().startswith(
                                "process didn't exit successfully: `/tmp/k237-s3/bin/kagiroi-guest-rustc ")):
                            detail = (f"link.args read failed (os error {response[3]}) | "
                                      f"directory owner pid={response[1]} | exit status {status[1]}")
                            return lines[start].encode()[:115] + b" | " + detail.encode()[:142]
                        return lines[start].encode()[:115] + b" | child exit status " + status[1].encode()
    if cause:
        return cause.encode()[:260]
    # Cargo can print hundreds of rerun directives before the build-script
    # panic. Keep its source location and reason within the same limit.
    for i in range(len(lines) - 2, -1, -1):
        if "panicked at " in lines[i] and "build.rs:" in lines[i]:
            return lines[i].strip().encode()[:115] + b" | " + lines[i+1].strip().encode()[:142]
    # A long chain of workspace members can displace the actual parse
    # error from the bounded record. Keep the innermost manifest and cause.
    for i in range(len(lines) - 3, -1, -1):
        if lines[i].strip().startswith("failed to parse manifest at `"):
            detail = next((line.strip() for line in lines[i+1:]
                           if line.strip() and line.strip() != "Caused by:"), "")
            if detail:
                return lines[i].strip().encode()[:115] + b" | " + detail.encode()[:142]
            break
    if not fallback or fallback.startswith(b"warning"):
        return next((line.encode()[:260] for line in lines if line.startswith("error:")), fallback)
    return fallback


def base_builds(profile, inputs, seed_manifest_sha256):
    # Source preparation relocates the seed's path patches. Bind both the
    # measured seed graph and the manifest Cargo will actually open.
    base = profile["base_programs"]
    plan = profile.get("cargo_groups", {})
    manifests = {k: v for k, v in inputs.items() if k == "Cargo.lock" or Path(k).name == "Cargo.toml"}
    def matches(inventory, key):
        encoded = json.dumps(inventory, sort_keys=True, separators=(",", ":")).encode()
        return hashlib.sha256(encoded).hexdigest() == plan.get(key)

    seed = {**manifests, "Cargo.toml": seed_manifest_sha256}
    if not matches(seed, "manifests_sha256") or not matches(manifests, "effective_manifests_sha256"):
        return [[name] for name in base]
    if base == plan.get("base_group", {}).get("programs") and "libraryOS/orchestratoros/src/recovery_main.rs" in inputs:
        return [base]
    groups = plan.get("groups", [])
    batches = []
    index = 0
    while index < len(base):
        group = next((g for g in groups if g and base[index:index+len(g)] == g), None)
        batch = group or [base[index]]
        batches.append(batch)
        index += len(batch)
    # Use one wire format per complete graph, including when an inventory changes.
    if [b for b in batches if len(b) > 1] != groups:
        return [[name] for name in base]
    return batches


def image_format(batches, shared_orchestrator, steps, *, edit=False, delta=False):
    # Revision B has fifteen base programs. The adapter, both probe steps,
    # codegen and packer cost six steps. Nine more follow the base builds.
    programs = sum(map(len, batches))
    if delta:
        if edit or programs != 15 or steps != 32 or len(batches) != 1 or not shared_orchestrator:
            raise ValueError("unsupported native updater graph")
        return b"K237IMD9"
    if edit:
        if programs != 15 or steps != 33 or len(batches) != 1 or not shared_orchestrator:
            raise ValueError("unsupported guest edit graph")
        return b"K237IMC9"
    if programs != 15 or steps != 6 + len(batches) + programs + 9:
        raise ValueError("unexpected guest image build graph")
    if len(batches) == 1 and shared_orchestrator:
        return b"K237IMB9"
    if len(batches) == 6:
        return b"K237IMB8" if shared_orchestrator else b"K237IMB5"
    if len(batches) == programs:
        return b"K237IMB6" if shared_orchestrator else b"K237IMB4"
    raise ValueError("unsupported guest image grouping")


def assert_closed_descriptors(descriptors):
    for fd in descriptors:
        try:
            os.get_inheritable(fd)
        except OSError as error:
            if error.errno == errno.EBADF:
                continue
            raise
        raise ValueError("Cargo invocation descriptor is still open")


class Build:
    def __init__(self, tools, hash_artifact=None, *, hash_elf=None):
        self.tools = tools
        self.host_tool_abi_flags = ()
        self.declared_codegen_macro = None
        self.fresh_codegen_macro = None
        self.packer_review = None
        self.share_base_digest = False
        self.share_linux_graph = False
        self.parallel_base_libraries = False
        self.hash_artifact = hash_artifact or (lambda path: tools.digest(path))
        self.hash_elf = hash_elf or self.check_elf_then_hash
        self.stage = 0
        self.steps = []
        self.env = {
            "PATH": tools.SEED + "/bin:/usr/bin", "RUSTC": tools.RUSTC, "LC_ALL": "C",
            "MALLOC_CONF": "narenas:1,retain:false", "CARGO_NET_OFFLINE": "true",
            "LD_LIBRARY_PATH": f"{tools.SEED}/lib:{tools.HOST_SYSROOT}/lib",
            "HOME": str(ROOT / "home"), "CARGO_HOME": str(ROOT / "cargo-home"),
            "TMPDIR": str(ROOT / "tmp"), "CARGO_TARGET_DIR": str(TARGET),
            "KAGIROI_REFUSALS": str(REFUSALS),
            # LinuxCompat and DisplayOS compile complementary sides of the same
            # mounted volume. Cargo must see the profile throughout the graph.
            "HELLO_WORLD_FEATURES": HELLO_FEATURE, "STORAGEOS_FEATURES": STORAGE_FEATURE,
        }

    def check_elf_then_hash(self, path):
        with path.open("rb") as source:
            if source.read(4) != b"\x7fELF":
                raise ValueError(f"unexpected ELF for {path.name}")
        return self.hash_artifact(path)

    def invoke(self, executable, args, env, *, owned_fds=None):
        self.stage += 1
        started = time.monotonic_ns()
        custody = {"owned_fds": owned_fds} if owned_fds is not None else {}
        pid, status, output = self.tools.invoke(self.stage, executable, args, env, **custody)
        elapsed = (time.monotonic_ns() - started) // 1_000_000
        return {"stage": self.stage, "pid": pid, "invoke_elapsed_ms": elapsed}, status, output

    def native_rustc_flags(self):
        host = self.tools.CONFIG.split(b"[host]")[1]
        flags = json.loads(host.split(b"rustflags = ")[1].splitlines()[0])
        # Workspace executables are read in full on exec. Match Cargo's
        # debug-free profile when linking the distributed standard library.
        return ["--edition=2024", "--target", self.tools.HOST, f"-Clinker={self.tools.RUST_LLD}",
                *flags, "-Cdebuginfo=0", "-Cstrip=debuginfo"]

    def bootstrap_adapter(self, declared):
        tools = self.tools
        adapter = ROOT / "bin/kagiroi-guest-rustc"
        source = Path("/opt/kagiroi/s3_rustc_adapter.rs")
        extern = []
        compiler_env = self.env.copy()
        if declared:
            if len(declared) != 1:
                raise ValueError("ambiguous compiler dependency")
            record = declared[0]
            fixed = Path("/opt/kagiroi/s3-proc-macros") / record["filename"]
            if record["package"] != MACRO.PACKAGE or tools.digest(fixed).hex() != record["sha256"]:
                raise ValueError("declared serde derive input differs from boot seed")
            self.declared_codegen_macro = record
            # The driver uses the same ordinary compiler and immutable crate
            # as Cargo. Fail before the build graph if this seed cannot load it.
            compiler_env["KAGIROI_DECLARED_SERDE_FILE"] = record["filename"]
            extern = ["--cfg", "kagiroi_declared_serde", "--extern", "serde_derive=" + str(fixed)]
        step, status, _ = self.invoke(tools.RUSTC, [
            "--crate-name", "kagiroi_guest_rustc", *self.native_rustc_flags(), "--cfg", "kagiroi_workspace_snapshot", *extern,
            str(source), "-o", str(adapter)], compiler_env)
        if status or not adapter.is_file():
            errors = Path(f"stage-{self.stage}.err").read_bytes().splitlines()
            message = next((line for line in errors if b"failed to map" in line or line.startswith(b"error")), b"guest compiler adapter build failed")
            tools.STDERR = message[:275]
            raise ValueError("guest compiler adapter build failed")
        tools.assert_no_children()
        # Give Cargo the executable we just built even when its child PATH changes.
        self.env["RUSTC_WRAPPER"] = str(adapter)
        self.steps.append({**step,"program":"rustc","output":"kagiroi_guest_rustc",
                           "target":tools.HOST,"source_sha256":tools.digest(source).hex(),"sha256":self.hash_artifact(adapter).hex()})

    def library_rustc_flags(self):
        # As for the in-guest proc macro, retain the GNU standard library,
        # libc and unwinder but no executable's entry point or interpreter.
        # In particular libcore's EH references must resolve before dlopen.
        excluded = {"-Clink-arg=" + self.tools.CRT + "/Scrt1.o",
                    "-Clink-arg=--dynamic-linker=/lib/ld-linux-aarch64.so.1"}
        flags = [arg for arg in self.native_rustc_flags() if arg not in excluded]
        return [*flags, "--crate-type=cdylib", "-Copt-level=3", "-Cpanic=abort",
                "-Clink-arg=--no-undefined"]

    def compile_delta(self, updater):
        import ctypes
        tools = self.tools
        source = Path("/opt/kagiroi/s3_delta.rs")
        output = ROOT / "bin/libkagiroi_spans.so"
        if output.exists() or output.is_symlink():
            raise ValueError("native updater destination already exists")
        step, status, _ = self.invoke(tools.RUSTC, [
            "--crate-name", "kagiroi_spans", *self.library_rustc_flags(),
            str(source), "-o", str(output)], self.env)
        if status or not output.is_file() or output.is_symlink():
            errors = Path(f"stage-{self.stage}.err").read_bytes().splitlines()
            tools.STDERR = next((line for line in errors if line.startswith(b"error")),
                                b"guest delta compiler failed")[:275]
            raise ValueError("guest delta compiler failed")
        tools.assert_no_children()
        digest = self.hash_elf(output).hex()
        # A fresh, fixed path inside our private instance, never a name
        # supplied by the launcher, a downloaded module or a user account.
        library = ctypes.CDLL(str(output))
        if tools.digest(output).hex() != digest:
            raise ValueError("guest delta library changed")
        self.steps.append({**step, "program": "rustc", "target": tools.HOST, "output": output.name,
                           "sha256": digest, "source_sha256": tools.digest(source).hex()})
        return updater.native_scan(library), digest

    def compile_probe(self, challenge):
        tools = self.tools
        source = Path("/opt/kagiroi/s5_probe.rs")
        program = ROOT / "bin/generation-probe"
        if program.exists():
            raise ValueError("fresh probe destination already exists")
        step, status, _ = self.invoke(tools.RUSTC, [
            "--crate-name", "kagiroi_generation_probe", *self.native_rustc_flags(),
            str(source), "-o", str(program)], self.env)
        if status or not program.is_file():
            raise ValueError("fresh guest probe compilation failed")
        tools.assert_no_children()
        binary = self.hash_artifact(program).hex()
        self.steps.append({**step, "program": "rustc",
            "target": tools.HOST, "output": program.name, "sha256": binary,
            "source_sha256": tools.digest(source).hex()})
        step, status, output = self.invoke(str(program), [challenge], self.env)
        actual = Path(output).read_bytes()
        if status or actual != b"guest-build:" + challenge[::-1].encode() + b"\n":
            raise ValueError("fresh guest probe output mismatch")
        tools.assert_no_children()
        self.steps.append({**step, "program": program.name,
            "input_elf_sha256": binary, "output": "generation-probe.stdout",
            "sha256": hashlib.sha256(actual).hexdigest(), "stdout": actual.decode("ascii")})

    def invoke_cargo(self, args, env, jobs, *, timings=False):
        if jobs == 1 and not timings:
            return self.invoke(self.tools.CARGO, args, env)
        descriptors = []
        try:
            step, status, messages = self.invoke(self.tools.CARGO, args, env, owned_fds=descriptors)
        finally:
            self.tools.assert_no_children()
            assert_closed_descriptors(descriptors)
        if len(descriptors) != 4 or len(set(descriptors)) != 4:
            raise ValueError("missing Cargo invocation descriptors")
        step.update(jobs=jobs, closed_fds=len(descriptors))
        return step, status, messages

    def cargo(self, package, binary=None, features=(), extra_flags=(), recovery=False, host=False, timings=False, jobs=1):
        binary = binary or package
        generator = (host and not recovery and package == "kagiroi_guest_image_pack"
                     and binary == "kagiroi_guest_codegen" and tuple(features) == ("codegen",))
        kernel = (not host and not recovery and package == binary == "kagiroi_kernel"
                  and tuple(features) == KERNEL_FEATURES)
        display = (not host and not recovery and package == binary == "displayos"
                   and tuple(features) == ("self-host-service-trial",))
        linux = (not host and not recovery and not extra_flags and package == "linux_compat_guest_app"
                 and binary == "linux_compat_guest" and tuple(features) == ("self-build-workspace",))
        orchestrator = (not host and not recovery and not extra_flags and package == "orchestratoros"
                        and binary in ("orchestratoros", "orchestratoros_recovery")
                        and tuple(features) == ("standalone", "embed-display-kex"))
        supported = (1, 2, 4) if display or kernel else (1, 4) if linux or orchestrator else (1, 2) if generator else (1,)
        if not host and not recovery and package == binary and not extra_flags and (
            (package == "hello_world" and tuple(features) == (HELLO_FEATURE,))
            or (package in ("networkos", "diagnosticsos") and not features)
        ):
            supported = (1, 4)
        if type(jobs) is not int or jobs not in supported:
            raise ValueError("parallel Cargo requires the S3 source generator, final kernel, DisplayOS or a supported standalone application")
        shared_digest = self.share_base_digest and (display or linux or (
            package == "orchestratoros" and not host and not recovery and not extra_flags
            and binary in ("orchestratoros", "orchestratoros_recovery")
            and tuple(features) == ("standalone", "embed-display-kex")))
        if kernel:
            # The desktop's dev-fast kernel keeps DWARF for live updates. The
            # S3 boot capsule needs symbols, but its ELF suffix is bounded.
            # Override only this final binary, including linked debug sections.
            extra_flags = [*extra_flags, "-Cdebuginfo=0", "-Cstrip=debuginfo"]
        if (kernel or (display and not shared_digest)) and jobs > 1:
            # These rustc arguments go only to the selected final binary.
            extra_flags = [*extra_flags, f"-Zthreads={jobs}"]
        triple = self.tools.HOST if host else self.tools.TARGET
        target = ROOT / "recovery" if recovery else TARGET
        program = target / triple / PROFILE / binary
        # Cargo includes this switch in the fingerprint of every unit, even
        # native build scripts shared by two targets. Large freestanding
        # libraries keep separate metadata; the adapter preserves the native
        # dependency layout required by the signed GNU proc-macro.
        args = CARGO_FLAGS.copy()
        if (linux and jobs == 4) or (self.share_linux_graph and shared_digest):
            args.extend(["--config", "profile.dev-fast.package.linux_compat.codegen-units=16"])
        if orchestrator and jobs == 4:
            args.extend(["--config", "profile.dev-fast.package.orchestratoros.codegen-units=16"])
        if not host:
            args.extend(BARE_METAL_LTO)
            if self.parallel_base_libraries:
                args.extend(BASE_LIBRARY_CODEGEN)
        elif package == "kagiroi_guest_image_pack":
            args.extend(self.host_tool_abi_flags)
        # Match the heapless/serde dependency already built by the S3 services.
        # The explicit binary filter keeps ioos out of the build roots.
        share_service_deps = (not host and not recovery and not extra_flags
                              and package == binary and package in ("hello_world", "diagnosticsos"))
        multi_package = share_service_deps or shared_digest
        args.extend([
            "build" if multi_package else "rustc", "--offline", "--locked", "-j", str(jobs), "--manifest-path",
            str(CHECKOUT / "Cargo.toml"), "--target", triple, "--package", package,
            "--bin", binary, "--profile", PROFILE, "--message-format=json",
        ])
        if share_service_deps:
            args.extend(["--package", "ioos"])
        if shared_digest:
            # Only the named --bin is built. This workspace member selects
            # digest/mac, already compiled by the base programs and kernel.
            args.extend(["--package", "remoteops_auth_protocol"])
            if self.share_linux_graph and not linux:
                self.select_linux_workspace_dependencies(args)
        if package == "kagiroi_guest_image_pack":
            args.append("--verbose")
        if timings:
            args.append("--timings")
        if features:
            requested = [f"{package}/{feature}" for feature in features] if multi_package else features
            args.extend(["--features", ",".join(requested)])
        if recovery:
            args.append("--no-default-features")
        if extra_flags:
            args.extend(["--", *extra_flags])
        # Each VM starts with an empty private target. Cargo fingerprints select
        # compatible dependency units, while recovery keeps its own final ELF.
        env = dict(self.env, CARGO_TARGET_DIR=str(target), CARGO_BUILD_BUILD_DIR=str(TARGET))
        if shared_digest and display and jobs > 1:
            env["KAGIROI_S3_DISPLAY_WORKERS"] = str(jobs)
        if (linux and jobs == 4) or (self.share_linux_graph and shared_digest):
            env["KAGIROI_S3_LINUX_COMPAT_WORKERS"] = "4"
        if orchestrator and jobs == 4:
            env["KAGIROI_S3_ORCHESTRATOR_WORKERS"] = "4"
        if (kernel or display or linux or orchestrator) and jobs == 4:
            # Reuse virtual extents across the four-worker LLVM invocation.
            # The compiler process releases its arena when this stage exits.
            env["MALLOC_CONF"] = "narenas:1,retain:true"
        if package in ("diagnosticsos", "displayos", "orchestratoros"):
            env.update(KAGIROI_KEX_DIR=str(KEX), KAGIROI_USER_TARGET=triple, KAGIROI_PROFILE_DIR=PROFILE)
        if package == "kagiroi_kernel":
            env.update(KAGIROI_PROFILE_DIR=PROFILE, KAGIROI_AARCH64_RUN_ORCHESTRATOR="1",
                       KAGIROI_AARCH64_RUN_DISPLAYOS="1", KAGIROI_AARCH64_USE_VIRTUAL_TIMER="1")
        step, status, messages = self.invoke_cargo(args, env, jobs, timings=timings)
        records = self.cargo_results(step, status, messages, {str(program): binary}, triple,
                                     generator and (timings or jobs > 1))
        self.steps.append({**step, **records[binary]})
        return program

    @staticmethod
    def select_linux_workspace_dependencies(args):
        # Cargo's --bin filter selects the current producer. Keep the feature
        # graph of its future LinuxCompat consumer throughout the cold build.
        args.extend(["--package", "linux_compat_guest_app", "--features",
                     "linux_compat_guest_app/self-build-workspace"])

    def cargo_batch(self, names, plan, *, edit=None):
        triple = self.tools.TARGET
        paths = [TARGET / triple / PROFILE / name for name in names]
        group = plan.get("base_group", {})
        combined = names == group.get("programs")
        jobs = group["jobs"] if combined else plan.get("jobs", 1)
        if type(jobs) is not int or jobs not in ((4,) if combined else (1, 2)):
            raise ValueError("invalid grouped Cargo jobs")
        # Keep all Cargo configuration options before the subcommand. Mixing
        # their positions can discard the target LTO override for this graph.
        args = [*CARGO_FLAGS, *BARE_METAL_LTO]
        if combined and self.parallel_base_libraries:
            args.extend(BASE_LIBRARY_CODEGEN)
        if combined and self.share_linux_graph:
            args.extend(["--config", "profile.dev-fast.package.linux_compat.codegen-units=16"])
        args.extend(["build", "--offline", "--locked", "-j", str(jobs), "--manifest-path",
                     str(CHECKOUT / "Cargo.toml"), "--target", triple, "--profile", PROFILE,
                     "--message-format=json", "--package", "ioos"])
        for name in names:
            args.extend(["--package", name, "--bin", name])
        env = dict(self.env, CARGO_BUILD_BUILD_DIR=str(TARGET))
        if combined and self.parallel_base_libraries:
            env["KAGIROI_S3_BASE_LIBRARY_WORKERS"] = "4"
        if combined:
            args.extend(["--features", f"hello_world/{HELLO_FEATURE},storageos/{STORAGE_FEATURE}"])
            env.update(KAGIROI_KEX_DIR=str(KEX), KAGIROI_USER_TARGET=triple, KAGIROI_PROFILE_DIR=PROFILE)
        if combined and self.share_linux_graph:
            self.select_linux_workspace_dependencies(args)
            env["KAGIROI_S3_LINUX_COMPAT_WORKERS"] = "4"
        step, status, messages = self.invoke_cargo(args, env, jobs)
        version = plan["package_version"] if combined and self.share_linux_graph else None
        records = self.cargo_results(step, status, messages, dict(zip(map(str, paths), names)),
                                     triple, linux_dependency_version=version)
        artifacts = [records[name] for name in names]
        for name, artifact in zip(names, artifacts):
            directory = "libraryOS" if combined and name in group["service_packages"] else "apps"
            package_id = f"path+file://{CHECKOUT}/{directory}/{name}#{plan['package_version']}"
            expected_features = group["features"] if combined else plan["features"]
            if artifact["package_id"] != package_id or artifact["features"] != expected_features.get(name, []):
                raise ValueError(f"unexpected grouped Cargo unit for {name}")
        identity = hashlib.sha256(b"".join(bytes.fromhex(a["sha256"]) for a in artifacts)).hexdigest()
        self.steps.append({**step, "program": "cargo", "artifacts": artifacts, "sha256": identity,
                           "manifests_sha256": plan["manifests_sha256"]})
        for path, artifact in zip(paths, artifacts):
            if edit is not None and path.name == "diagnosticsos":
                self.pack(path, name="diagnosticsos.before", expected_elf=artifact["sha256"])
            else:
                self.pack(path, expected_elf=artifact["sha256"])
        if edit is not None:
            self.edit_service(args, env, paths, artifacts, edit)

    def edit_service(self, args, env, paths, artifacts, edit):
        # Keep every package, feature, profile and tool setting fixed in the
        # same private target. Only narrow the requested binary roots.
        if (len(paths) != 15 or len(self.steps) != 22 or paths[-1].name != "diagnosticsos"
                or self.steps[-1]["output"] != "diagnosticsos.before.kex"):
            raise ValueError("unsupported service edit baseline")
        selected = []
        bins = []
        it = iter(args)
        for arg in it:
            if arg == "--bin":
                bins.append(next(it))
                if bins[-1] == "diagnosticsos":
                    selected.extend([arg, bins[-1]])
            else:
                selected.append(arg)
        if bins != [path.name for path in paths] or selected.count("--bin") != 1:
            raise ValueError("unexpected edit roots")
        previous = self.steps[-1]
        started = time.monotonic_ns()
        source, tree = edit()
        path = paths[-1]
        # Guest mtimes alone did not invalidate the DiagnosticsOS library.
        # Its build.rs already tracks KAGIROI_BUILD_ID. Pass the edited
        # source digest to this one invocation, never to the shared env.
        build_id = source["source_sha256"]
        step, status, messages = self.invoke_cargo(selected, dict(env, KAGIROI_BUILD_ID=build_id), 4)
        step.update(requested_bins=[path.name], edit_build_id=build_id)
        record = self.cargo_results(step, status, messages, {str(path):path.name},
                                    self.tools.TARGET)[path.name]
        if (step.get("edited_library") != record["package_id"]
                or record["sha256"] == artifacts[-1]["sha256"]
                or any(record[k] != artifacts[-1][k] for k in ("program","package_id","target","features"))):
            raise ValueError("service edit did not replace the selected unit")
        self.steps.append({**step, **record, "diagnostics_source":source, "source_tree_sha256":tree})
        self.pack(path, expected_elf=record["sha256"])
        if self.steps[-1]["sha256"] == previous["sha256"]:
            raise ValueError("service edit did not change the signed image")
        retained = []
        for binary, unit, package in zip(paths[:-1], artifacts[:-1], self.steps[7:21], strict=True):
            packed = KEX / (binary.name + ".kex")
            if (package["output"] != packed.name or binary.is_symlink() or packed.is_symlink()
                    or self.hash_elf(binary).hex() != unit["sha256"]
                    or self.hash_artifact(packed).hex() != package["sha256"]):
                raise ValueError(f"retained product changed: {binary.name}")
            retained.append([binary.name, unit["sha256"], package["sha256"]])
        self.steps[-2]["retained_products"] = retained
        self.steps[-1]["edit_elapsed_ms"] = (time.monotonic_ns() - started) // 1_000_000

    def linux_libos_dependency(self, artifact, scripts, units, version, triple):
        # Cargo emits one additional executable for IOOS's artifact build
        # dependency. It is never a base program or a standalone KEX input.
        package = f"path+file://{CHECKOUT}/libraryOS/linux_libos#{version}"
        ioos = f"path+file://{CHECKOUT}/libraryOS/ioos#{version}"
        consumers = [unit for unit in units if unit["package"] == ioos]
        if (triple != "aarch64-unknown-none" or len(scripts) != 1 or len(consumers) != 1
                or consumers[0]["features"] != ["default", "linux-libos"]
                or consumers[0]["fresh"] is not False
                or not artifact or artifact["package_id"] != package
                or artifact["target"]["name"] != "linux_libos"
                or artifact["target"]["kind"] != ["bin"] or artifact["features"] != []
                or artifact["fresh"] is not False or artifact["filenames"] != [artifact["executable"]]):
            raise ValueError("unbound linux_libos build dependency")
        profile = TARGET / triple / PROFILE
        unit = Path(artifact["executable"]).name
        if not re.fullmatch(r"linux_libos-[0-9a-f]{16}", unit):
            raise ValueError("invalid linux_libos unit name")
        program = profile / "deps/artifact" / unit / "bin" / unit
        output = Path(scripts[0])
        if (artifact["executable"] != str(program)
                or output.parent.parent != profile / "build" or output.name != "out"
                or not re.fullmatch(r"ioos-[0-9a-f]{16}", output.parent.name)):
            raise ValueError("foreign linux_libos artifact or IOOS output")
        copy = output / "linux_libos.bin"
        if any(p.is_symlink() or not p.is_file() for p in (program, copy)):
            raise ValueError("missing or indirect linux_libos artifact")
        original = self.hash_elf(program).hex()
        copied = self.hash_elf(copy).hex()
        if original != copied:
            raise ValueError("IOOS did not embed the emitted linux_libos artifact")
        return {"package": package, "consumer": ioos, "target": triple, "unit": unit,
                "fresh": False, "sha256": original, "ioos_copy_sha256": copied}

    def cargo_results(self, step, status, messages, outputs, triple, verify_generator=False,
                      *, linux_dependency_version=None):
        artifacts = {}
        libos = None
        ioos_scripts = []
        finished = False
        compiler_error = None
        macro_events = []
        codegen_macros = []
        with open(messages, encoding="utf-8") as stream:
            for line in stream:
                try:
                    event = json.loads(line)
                except json.JSONDecodeError:
                    if status:
                        continue
                    raise
                if status and (event.get("reason")=="compiler-artifact" and event["target"].get("kind")==["proc-macro"]
                        or event.get("reason")=="compiler-message" and event["message"]["level"]=="error"):
                    macro_events.append(event)
                if (self.share_linux_graph and event.get("reason") == "compiler-artifact"
                        and event["target"]["name"] in ("linux_compat", "ioos")
                        and event["target"]["kind"] in (["lib"], ["rlib"])):
                    step.setdefault("service_dependency_units", []).append({
                        "package": event["package_id"], "features": event["features"],
                        "fresh": event["fresh"], "files": event["filenames"],
                    })
                if (linux_dependency_version and event.get("reason") == "build-script-executed"
                        and event["package_id"] == f"path+file://{CHECKOUT}/libraryOS/ioos#{linux_dependency_version}"):
                    ioos_scripts.append(event["out_dir"])
                if ("requested_bins" in step and event.get("reason") == "compiler-artifact"
                        and event["target"]["name"] == "diagnosticsos" and event["target"]["kind"] == ["lib"]):
                    if event["fresh"] is not False or "edited_library" in step:
                        raise ValueError("missing fresh DiagnosticsOS library")
                    step["edited_library"] = event["package_id"]
                executable = event.get("executable")
                if verify_generator and event.get("reason") == "compiler-artifact" and event["target"].get("kind") == ["proc-macro"]:
                    codegen_macros.append(event)
                if event["reason"] == "compiler-artifact" and executable in outputs:
                    binary = outputs[executable]
                    if binary in artifacts or event["fresh"] is not False or event["target"]["name"] != binary or event["target"]["kind"] != ["bin"]:
                        raise ValueError(f"missing fresh output for {binary}")
                    artifacts[binary] = event
                elif event["reason"] == "compiler-artifact" and executable and "requested_bins" in step:
                    raise ValueError(f"unrequested edit output {executable}")
                elif event["reason"] == "compiler-artifact" and executable and len(outputs) > 1:
                    if not linux_dependency_version or libos is not None:
                        raise ValueError(f"unexpected Cargo output {executable}")
                    libos = event
                elif event["reason"] == "build-finished":
                    finished = event["success"]
                elif event["reason"] == "compiler-message" and event["message"]["level"] == "error":
                    if compiler_error is None:
                        diagnostic = event["message"]
                        compiler_error = diagnostic["message"].encode()[:250]
                        cause = next((note["message"] for note in diagnostic.get("children", [])
                                      if "(os error " in note["message"] and len(note["message"]) < 160), None)
                        self.tools.STDERR = ((compiler_error[:95] + b" | " + cause.encode())[:260]
                                             if cause else compiler_error)
        if status:
            MACRO.needed(macro_events, TARGET, step["pid"], status)
            if compiler_error and b"can't find crate for `serde`" in compiler_error:
                metadata = list((TARGET / triple / PROFILE / "deps").glob("libserde-*.rmeta"))
                if len(metadata) == 1:
                    with metadata[0].open("rb") as item:
                        self.tools.STDERR = (compiler_error[:90] + b"; " + metadata[0].name.encode()
                            + f" bytes={os.fstat(item.fileno()).st_size} header=".encode()
                            + item.read(16).hex().encode())
            with Path(f"stage-{self.stage}.err").open("rb") as stderr:
                stderr.seek(max(0, os.fstat(stderr.fileno()).st_size - 32768))
                lines = stderr.read(32768).decode(errors="replace").splitlines()
            self.tools.STDERR = cargo_stderr_detail(lines, self.tools.STDERR)
        if status or len(artifacts) != len(outputs) or not finished:
            raise ValueError(f"Cargo failed for {', '.join(outputs.values())} at stage {self.stage}")
        self.tools.assert_no_children()
        if linux_dependency_version:
            step["linux_libos_dependency"] = self.linux_libos_dependency(
                libos, ioos_scripts, step.get("service_dependency_units", []),
                linux_dependency_version, triple)
        if verify_generator:
            step["macro_sha256"] = self.codegen_macro_digest(codegen_macros)
            if self.fresh_codegen_macro is not None:
                step["macro_source"] = "fresh_pin"
        result = {}
        for filename, binary in outputs.items():
            program = Path(filename)
            artifact = artifacts[binary]
            result[binary] = {"program": binary, "package_id": artifact["package_id"],
                              "features": artifact["features"], "target": triple, "fresh": False,
                              "sha256": self.hash_elf(program).hex()}
        return result

    def codegen_macro_digest(self, events):
        # A compiler that can load its own proc macro does not need a
        # previously imported binary. Its *expected* identity must still
        # come from the read-only seed, before seeing this Cargo invocation.
        record = self.declared_codegen_macro
        if self.fresh_codegen_macro is not None:
            if record is not None:
                raise ValueError("ambiguous codegen macro origin")
            record = self.fresh_codegen_macro
        if len(events) != 1 or record is None:
            raise ValueError("missing fresh declared codegen macro")
        fresh = TARGET / PROFILE / "deps" / record["filename"]
        event = events[0]
        if self.fresh_codegen_macro is not None:
            target = event["target"]
            meta = fresh.lstat()
            if (event["reason"] != "compiler-artifact" or target["kind"] != ["proc-macro"]
                    or target["crate_types"] != ["proc-macro"]
                    or target["src_path"] != "/opt/kagiroi/s3-vendor/serde_derive-1.0.228/src/lib.rs"
                    or not stat.S_ISREG(meta.st_mode) or meta.st_size != record["bytes"]
                    or fresh.resolve(strict=True) != fresh):
                raise ValueError("invalid fresh macro artifact")
        if (event.get("fresh") is not False or event["target"]["name"] != "serde_derive"
                or event["package_id"] != "registry+https://github.com/rust-lang/crates.io-index#" + record["package"]
                or event["filenames"] != [str(fresh)] or self.tools.digest(fresh).hex() != record["sha256"]):
            raise ValueError("fresh codegen macro differs from the declared input")
        return record["sha256"]

    def command(self, tool, args, product):
        if product.exists():
            raise ValueError(f"output already exists: {product}")
        step, status, stdout = self.invoke(str(tool), list(map(str, args)), self.env)
        if status or product.stat().st_size == 0:
            raise ValueError(f"{tool} failed to create {product.name}")
        self.tools.assert_no_children()
        self.steps.append({**step, "program": tool.name, "output": product.name,
                           "sha256": self.hash_artifact(product).hex()})
        return stdout

    def pack_orchestrator_pair(self, jobs=1):
        shared = None
        for binary in ("orchestratoros_recovery", "orchestratoros"):
            elf = self.cargo("orchestratoros", binary, features=["standalone", "embed-display-kex"], jobs=jobs)
            compiled = self.steps[-1]
            with Path(f"stage-{self.stage}.out").open() as stream:
                libs = [event for line in stream if (event := json.loads(line)).get("reason") == "compiler-artifact"
                        and event["package_id"] == compiled["package_id"]
                        and event["target"]["name"] == "orchestratoros" and event["target"]["kind"] == ["lib"]]
            if len(libs) != 1 or libs[0]["fresh"] is not (shared is not None):
                raise ValueError("unexpected OrchestratorOS library build state")
            paths = [Path(f) for f in libs[0]["filenames"] if f.endswith(".rlib")]
            if (len(paths) != 1 or paths[0].parent != TARGET / self.tools.TARGET / PROFILE / "deps"
                    or not re.fullmatch(r"liborchestratoros-[0-9a-f]{16}\.rlib", paths[0].name)
                    or libs[0]["features"] != ["default", "embed-display-kex", "standalone"]):
                raise ValueError("unbound OrchestratorOS library")
            unit = {"file": paths[0].name, "sha256": self.hash_artifact(paths[0]).hex()}
            if shared is not None and unit != shared:
                raise ValueError("OrchestratorOS library changed between binaries")
            compiled["service_library"] = {**unit, "fresh": libs[0]["fresh"]}
            shared = unit
            self.pack(elf, expected_elf=compiled["sha256"])

    def pack(self, program, name=None, expected_elf=None):
        pages = {"storageos": 32, "displayos": 256, "networkos": 128,
                 "diagnosticsos": 128, "orchestratoros": 128, "orchestratoros_recovery": 128}.get(program.name, 64)
        output = KEX / ((name or program.name) + ".kex")
        if expected_elf is None:
            # A standalone build, including DisplayOS, immediately precedes
            # its packer. A group instead supplies the digest of each member.
            if self.steps[-1]["program"] != program.name:
                raise ValueError("wrong Cargo producer before packing")
            expected_elf = self.steps[-1]["sha256"]
        if self.hash_artifact(program).hex() != expected_elf:
            raise ValueError(f"Cargo output changed before packing {program.name}")
        if self.packer_review:
            packer = self.hash_artifact(self.packer).hex()
            if packer != self.steps[5]["sha256"]:
                raise ValueError("packer changed after compilation")
        stdout = self.command(self.packer, [program, output, pages], output)
        self.steps[-1]["input_elf_sha256"] = expected_elf
        if self.packer_review:
            encoder = self.steps[4]["packer_update"]["files"][self.packer_review.ENCODER][2]
            self.steps[-1]["packer_measure"] = self.packer_review.measurement(
                stdout, self.steps[-1], output, encoder, packer)
        # DisplayOS also embeds two compact ELF payloads for Linux startup.
        # Pin the exact Cargo outputs beside the signed KEX files, without
        # re-running a compiler or adding a second packer invocation.
        probe = {"hello_world.kex": "hello_world.self_host_s3.elf",
                 "wayland_probe_xdg_toplevel.kex": "wayland_probe_xdg_toplevel.elf"}.get(output.name)
        if not probe:
            return
        size = program.stat().st_size
        if size > 1024 * 1024:
            raise ValueError("Linux probe exceeds the compact ELF limit")
        if output.name == "hello_world.kex" and (output.stat().st_size > 384 * 1024
                or output.stat().st_size + size > 448 * 1024):
            raise ValueError("hello payload exceeds the trial observation bound")
        with program.open("rb") as stream:
            elf = stream.read(size + 1)
        if len(elf) != size or not elf.startswith(b"\x7fELF") or hashlib.sha256(elf).hexdigest() != expected_elf:
            raise ValueError(f"{program.name} changed during packing")
        with (KEX / probe).open("xb") as pinned:
            if pinned.write(elf) != len(elf):
                raise OSError("short Linux probe write")
        if output.name == "hello_world.kex":
            # Only the build driver is also needed for the next generation.
            self.steps[-1]["probe_elf_hex"] = elf.hex()
            self.steps[-1]["kex_hex"] = output.read_bytes().hex()


def publish_service_edit(build, parent, parent_file):
    # No boot payloads or unsigned reconstruction on the host. Retain just
    # the baseline hashes, edited pair, and the exact 24-step build journal.
    tools = build.tools
    if len(build.steps) != 24 or CANDIDATE.exists() or parent_file.read_bytes() != parent:
        raise ValueError("invalid service edit publication")
    cargo, pack = build.steps[-2:]
    if cargo["program"] != "diagnosticsos" or pack["output"] != "diagnosticsos.kex":
        raise ValueError("wrong service edit output")

    def checked(path, expected):
        if path.is_symlink() or not 64 <= path.stat().st_size <= 2 << 20:
            raise ValueError("invalid service edit file")
        with path.open("rb") as stream:
            data = stream.read((2 << 20) + 1)
        if len(data) != path.stat().st_size or hashlib.sha256(data).hexdigest() != expected:
            raise ValueError("service edit file changed")
        return data

    elf = checked(TARGET / tools.TARGET / PROFILE / "diagnosticsos", cargo["sha256"])
    kex = checked(KEX / "diagnosticsos.kex", pack["sha256"])
    steps = [{k:v for k,v in item.items() if k not in ("probe_elf_hex", "kex_hex")}
             for item in build.steps]
    journal = json.dumps(steps, sort_keys=True, separators=(",", ":")).encode()
    if not 1 <= len(journal) <= 1 << 20:
        raise ValueError("service edit journal size")
    tag = b"K501SVC1"
    bundle = struct.pack("<8s3I", tag, len(elf), len(kex), len(journal)) + elf + kex + journal
    pending = ROOT / "diagnosticsos.bundle"
    tools.fresh(str(pending), bundle)
    pending.rename(CANDIDATE)
    with CANDIDATE.open("rb") as disk:
        os.fsync(disk.fileno())
    tools.assert_no_children()
    if parent_file.read_bytes() != parent:
        raise ValueError("parent identity changed during service edit")
    tools.write_record(struct.pack("<8s4IQ", tag, os.getpid(), cargo["pid"], pack["pid"],
                                   len(steps), len(bundle))
                       + bytes.fromhex(cargo["sha256"]) + bytes.fromhex(pack["sha256"])
                       + hashlib.sha256(journal).digest() + hashlib.sha256(bundle).digest()
                       + parent[8:72])


def publish_codegen(build, inputs, parent, parent_file):
    # These are the seven generator outputs declared as source inputs in the seed.
    # Publish their complete bytes so the host verifies the sealed disk after exit.
    names = sorted(name for name in inputs if name.startswith("gen/"))
    if len(names) != 7 or parent_file.read_bytes() != parent:
        raise ValueError("codegen input set changed")
    cargo, generator = build.steps[-2:]
    if cargo["program"] != "kagiroi_guest_codegen" or cargo["fresh"] is not False:
        raise ValueError("missing fresh Cargo generator")
    bundle = bytearray()
    for name in names:
        data = (CHECKOUT / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != inputs[name]:
            raise ValueError(f"codegen output differs: {name}")
        bundle.extend(name.encode() + b"\0" + struct.pack("<I", len(data)) + data)
    # The compiler's standard report belongs to this fresh target and invocation.
    with (TARGET / "cargo-timings/cargo-timing.html").open("rb") as report:
        timing = report.read((2 << 20) + 1)
    if not 0 < len(timing) <= 2 << 20:
        raise ValueError("invalid Cargo timing report size")
    observed = re.findall(rb"^<td>Max concurrency:</td><td>[0-9]+ \(jobs=([0-9]+) ncpu=[0-9]+\)</td>$",
                          timing, re.MULTILINE)
    if observed != [str(cargo["jobs"]).encode()] or cargo["jobs"] not in (1, 2):
        raise ValueError("Cargo timing jobs differ from the invocation")
    artifact = ROOT / "codegen-outputs.bin"
    if CANDIDATE.exists():
        raise ValueError("existing codegen candidate")
    with artifact.open("x+b") as disk:
        disk.truncate(len(bundle) + len(timing))
        with mmap.mmap(disk.fileno(), 0, mmap.MAP_SHARED, mmap.PROT_READ | mmap.PROT_WRITE) as mapped:
            mapped[:len(bundle)] = bundle
            mapped[len(bundle):] = timing
            mapped.flush()
    artifact.rename(CANDIDATE)
    with CANDIDATE.open("rb") as disk:
        os.fsync(disk.fileno())
    build.tools.assert_no_children()
    tag = b"K237GEN4" if cargo.get("macro_source") == "fresh_pin" else b"K237GEN3"
    build.tools.write_record(struct.pack("<8s4I2Q", tag, os.getpid(), cargo["pid"],
        generator["pid"], len(names), cargo["invoke_elapsed_ms"], generator["invoke_elapsed_ms"])
        + bytes.fromhex(cargo["sha256"]) + hashlib.sha256(bundle).digest() + parent[8:72]
        + hashlib.sha256(bundle + timing).digest()
        + struct.pack("<II", cargo["jobs"], cargo["closed_fds"]) + bytes.fromhex(cargo["macro_sha256"]))


def guest_cargo_config(tools, compiler_path):
    # Keep the GNU host flags pinned for the signed proc-macro.
    config = tools.cargo_config(target_profile_units=True).replace(b"s1b-vendor", b"s3-vendor")
    # The packer is a target GNU program as well as a build-time guest executable.
    host_settings = config.split(b"[host]\n", 1)[1].split(b"[target.", 1)[0]
    config += f"[target.{tools.HOST}]\n".encode() + host_settings

    config = config.replace(tools.TOOL_PATH.encode(), compiler_path.encode())
    # Package overrides in the desktop manifest outrank the profile default.
    # Keep DWARF out of the intermediate files that share the 2 GiB volume
    # with the boot image. The desktop profile and symbol tables stay intact.
    config += (b"\n[profile.dev-fast]\ndebug = 0\nincremental = false\ncodegen-units = 1\n"
               b"package.libos_common.debug = 0\n"
               b"package.kagiroi_compat_rt.debug = 0\n"
               b"package.memoryos.debug = 0\n"
               b"package.ioos.debug = 0\n"
               b"package.linux_compat.debug = 0\n"
               b"package.kagiroi_rt.debug = 0\n"
               b'[profile.dev-fast.package.hello_world]\nstrip = "symbols"\n'
               b'[profile.dev-fast.package.wayland_probe_xdg_toplevel]\nstrip = "symbols"\n'
               b"[profile.dev-fast.package.kagiroi_kernel]\ndebug = 0\ncodegen-units = 32\n"
               b"[profile.dev-fast.package.displayos]\ndebug = 0\ncodegen-units = 32\n")
    return config


def run(tools):
    ROOT.mkdir(mode=0o700)
    os.chdir(ROOT)
    for name in ("cargo-home", "home", "tmp", "kex", "bin"):
        os.mkdir(name, 0o700)
    # Search the mounted toolchain before the workspace helper.
    compiler_path = tools.SEED + "/bin:" + str(ROOT / "bin")
    tools.fresh("cargo-home/config.toml", guest_cargo_config(tools, compiler_path))
    tools.CHILD_WAIT_SECONDS = 3500
    image = guest_tools("s3_image")
    build = Build(tools, image.digest_artifact,
                  hash_elf=lambda path: image.digest_artifact(path, require_elf=True))
    parent_file = PARENT
    parent = parent_file.read_bytes()
    sources = guest_tools("s3_sources")
    selection = sources.source_selection(parent)
    if selection == "codegen_diagnostic":
        tools.verify_shared_file(str(ROOT / "mapped-work-file"))
        verify_private_fork(tools, INPUT / "Cargo.lock")
    challenge = parent[40:72].decode("ascii")
    handoff = None
    if selection == "swap_supervisor":
        tools.assert_no_children()
        handoff = guest_tools("s3_swap").probe(Path("/opt/kagiroi/s3-swap"), challenge)
        tools.assert_no_children()
    if selection == "compile_probe":
        build.compile_probe(challenge)
        compiled, executed = build.steps
        program = ROOT / "bin/generation-probe"
        size = program.stat().st_size
        if CANDIDATE.exists() or not 64 <= size <= 24 << 20 or parent_file.read_bytes() != parent:
            raise ValueError("invalid generation probe publication")
        program.rename(CANDIDATE)
        with CANDIDATE.open("rb") as disk:
            os.fsync(disk.fileno())
        tools.assert_no_children()
        tools.write_record(struct.pack("<8s3IQ", b"K237PRB1", os.getpid(), compiled["pid"], executed["pid"], size)
            + bytes.fromhex(compiled["source_sha256"]) + bytes.fromhex(compiled["sha256"])
            + parent[8:72] + executed["stdout"].encode("ascii"))
        return
    profile = json.loads((INPUT / "guest-profile.json").read_bytes())
    build.host_tool_abi_flags = sources.host_tool_abi_flags(profile)
    build.bootstrap_adapter(profile["declared_macros"])
    build.env["PATH"] = compiler_path + ":/usr/bin"
    if profile["target"] != tools.TARGET or len(set(profile["base_programs"])) != len(profile["base_programs"]):
        raise ValueError("unexpected guest build profile")
    build.compile_probe(challenge)
    if selection == "codegen_diagnostic":
        _, status, out = build.invoke(str(ROOT / "bin/generation-probe"),
            ["--shared-file", str(ROOT / "mapping-after-close")], build.env)
        if status or Path(out).read_bytes() != b"shared file checks passed\n":
            raise ValueError("shared mapping after descriptor close failed")
        _, status, out = build.invoke(str(ROOT / "bin/generation-probe"), ["--spawn-overlap"], build.env)
        if status or Path(out).read_bytes() != b"overlapping spawn passed\n":
            raise ValueError("overlapping spawn failed: " + Path(out).read_bytes()[-200:].decode(errors="replace"))
        tools.assert_no_children()
    large_members = set()
    inputs = sources.prepare(INPUT, CHECKOUT, large_members=large_members)
    def verify_sources():
        return sources.verify(CHECKOUT, inputs, large_members=large_members,
                              digest_large=image.digest_artifact)
    codegen_only = selection == "codegen_diagnostic"
    service_only = selection == "edit_service"
    edit = service_only or selection == "edit_one_process"
    evolving = selection == "evolve_updater"
    features = selection in ("evolve_features", "replay_features", "extend_recovery")
    packing = selection in ("evolve_packer", "replay_packer")
    unedited = codegen_only or edit or evolving or features or packing or handoff
    selected = sources.select_telemetry(CHECKOUT, inputs, "original" if unedited else selection)
    if codegen_only and TARGET.exists():
        raise ValueError("codegen diagnostic requires an empty Cargo target")
    jobs = sources.generator_cargo_jobs(profile)
    if codegen_only and not profile["declared_macros"]:
        if jobs != 1 or Path("/opt/kagiroi/s3-proc-macros").exists():
            raise ValueError("unbound generator macro source")
        build.fresh_codegen_macro = MACRO.fresh_pin(
            profile["fresh_codegen_macro"], tools.digest(tools.__file__), tools.digest(INPUT / "Cargo.lock"))
    with generator_jobserver(build.env, ROOT / "generator-jobserver.fifo", jobs):
        generator = build.cargo("kagiroi_guest_image_pack", binary="kagiroi_guest_codegen", features=["codegen"],
                                host=True, timings=codegen_only, jobs=jobs)
    generated = CHECKOUT / "gen"
    build.command(generator, [CHECKOUT / "kxps.toml", generated], generated / "spec_hash.hex")
    if codegen_only:
        publish_codegen(build, inputs, parent, parent_file)
        return
    generation_step = build.steps[-1]
    if handoff is not None:
        generation_step["supervisor_handoff"] = handoff
    if evolving:
        if len(sys.argv) != 2:
            raise ValueError("missing self-host updater from the running launcher")
        updater = guest_tools("s3_updater")
        # Only this explicit boot experiment can edit the private launcher.
        # Keep the pre-edit and post-edit source trees in the sealed journal.
        before = verify_sources()
        native = build.compile_delta(updater)
        record = updater.advance(CHECKOUT, inputs, sys.argv[1], challenge, native)
        generation_step["updater"] = {**record, "original_tree": before}
    if features:
        if len(sys.argv) != 2:
            raise ValueError("missing feature program from the running launcher")
        before = verify_sources()
        record = guest_tools("s3_features").advance(
            CHECKOUT, inputs, sys.argv[1], challenge, selection == "replay_features",
            extend=selection == "extend_recovery")
        generation_step["feature_update"] = {**record, "original_tree": before}
    if packing:
        if len(sys.argv) != 2:
            raise ValueError("missing packer from the running launcher")
        before = verify_sources()
        build.packer_review = guest_tools("s3_packer")
        record = build.packer_review.advance(
            CHECKOUT, inputs, sys.argv[1], challenge, selection == "replay_packer")
        generation_step["packer_update"] = {**record, "original_tree": before}
    tree = verify_sources()
    generation_step["source_tree_sha256"] = tree
    generation_step["diagnostics_source"] = selected
    build.packer = build.cargo("kagiroi_guest_image_pack", host=True, extra_flags=["-Copt-level=2"])
    batches = base_builds(profile, inputs, tools.digest(INPUT / "Cargo.toml").hex())
    complete_group = batches == [profile["base_programs"]] and len(profile["base_programs"]) > 1
    build.share_base_digest = complete_group
    build.share_linux_graph = complete_group and profile.get("share_linux_cargo_graph") is True
    build.parallel_base_libraries = complete_group and profile.get("parallel_base_libraries") is True
    if edit and not (complete_group and build.share_linux_graph and build.parallel_base_libraries):
        raise ValueError("service edit requires the reviewed combined graph")

    def edit_source():
        nonlocal tree
        if verify_sources() != tree:
            raise ValueError("baseline changed before service edit")
        change = sources.select_telemetry(CHECKOUT, inputs, selection)
        tree = verify_sources()
        return change, tree

    for batch in batches:
        if len(batch) > 1:
            build.cargo_batch(batch, profile["cargo_groups"], edit=edit_source if edit else None)
            continue
        package, = batch
        features = {"storageos": [STORAGE_FEATURE], "hello_world": [HELLO_FEATURE]}.get(package, [])
        flags = [f"-Clink-arg=-T{CHECKOUT}/libraryOS/storageos/linker-aarch64.ld"] if package == "storageos" else []
        jobs = sources.standalone_app_cargo_jobs(profile, package)
        build.pack(build.cargo(package, features=features, extra_flags=flags, jobs=jobs))
    if service_only:
        if verify_sources() != tree:
            raise ValueError("sources changed during service edit")
        publish_service_edit(build, parent, parent_file)
        return
    shared_orchestrator = "libraryOS/orchestratoros/src/recovery_main.rs" in inputs
    if not shared_orchestrator:
        build.pack(build.cargo("orchestratoros", features=["standalone"], recovery=True),
                   name="orchestratoros_recovery")
    build.pack(build.cargo("displayos", features=["self-host-service-trial"],
                           jobs=sources.display_codegen_jobs(profile)))
    if shared_orchestrator:
        build.pack_orchestrator_pair(profile.get("orchestrator_codegen_jobs", 1) if complete_group else 1)
    else:
        build.pack(build.cargo("orchestratoros", features=["standalone", "embed-display-kex"]))
    linux = build.cargo("linux_compat_guest_app", "linux_compat_guest", features=["self-build-workspace"],
                        jobs=sources.linux_compat_cargo_jobs(profile) if complete_group else 1)
    tools.fresh("linux-compat-producer.json", json.dumps(build.steps[-1], sort_keys=True).encode())
    if image.digest_artifact(linux).hex() != build.steps[-1]["sha256"]:
        raise ValueError("LinuxCompat changed after compilation")
    if verify_sources() != tree:
        raise ValueError("sources changed during service compilation")
    kernel = build.cargo("kagiroi_kernel", features=KERNEL_FEATURES,
        jobs=sources.kernel_codegen_jobs(profile),
        extra_flags=[f"-Clink-arg=-T{CHECKOUT}/kernel/linker-aarch64.ld", "-Cforce-frame-pointers=yes"])
    objcopy = Path(tools.LINKER_DIR) / "llvm-objcopy"
    build.command(objcopy, ["-O", "binary", kernel, RAW], RAW)
    if verify_sources() != tree:
        raise ValueError("sources changed during kernel compilation")
    format_tag = image_format(batches, shared_orchestrator, len(build.steps), edit=edit, delta=evolving)
    journal = json.dumps(build.steps, sort_keys=True, separators=(",", ":")).encode()
    size, raw_hash, boot_elf_hash, journal_hash, capsule_hash = image.finish(
        kernel, RAW, Path("/tmp/.kagiroi-rootfs.cpio"), journal)
    tools.fresh("build-steps.json", journal)
    if CANDIDATE.exists():
        raise ValueError("candidate already exists")
    RAW.rename(CANDIDATE)
    with CANDIDATE.open("rb") as disk:
        os.fsync(disk.fileno())
    tools.assert_no_children()
    if parent_file.read_bytes() != parent:
        raise ValueError("parent identity changed during build")
    tools.write_record(struct.pack("<8s4IQ", format_tag, os.getpid(), build.steps[-2]["pid"],
                       build.steps[-1]["pid"], len(build.steps), size)
                       + tools.digest(INPUT / "Cargo.lock") + image.digest_artifact(kernel) + raw_hash
                       + boot_elf_hash + journal_hash + capsule_hash + b"K237UPD1" + parent[8:72])


def refused_calls():
    """The last two rows the libOS wrote about failed calls (linux_libos::refusal)."""
    try:
        return REFUSALS.read_bytes()[-128:]
    except OSError:
        return b""


if __name__ == "__main__":
    tools = guest_tools()
    MACRO = guest_tools("s3_macro")
    try:
        try:
            run(tools)
        except MACRO.PendingMacro as error:
            MACRO.publish(tools,error,tools.STAGE,INPUT / "Cargo.lock")
    except Exception as error:
        trace = error.__traceback__
        while trace.tb_next:
            trace = trace.tb_next
        local_error = f"{type(error).__name__}: {error}".encode()
        # A successful child's warnings must not hide a driver rejection.
        detail = (tools.STDERR if isinstance(error, ValueError) and tools.STATUS and tools.STDERR
                  else local_error)
        tools.write_record(struct.pack("<8sIIiiiI", b"E237IMG1", os.getpid(), tools.STAGE,
            tools.CHILD, tools.STATUS, getattr(error, "errno", None) or 0, trace.tb_lineno) + detail[:280] + refused_calls())
        os._exit(2)
