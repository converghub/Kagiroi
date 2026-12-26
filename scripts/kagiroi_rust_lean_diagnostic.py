#!/usr/bin/env python3
"""Pinned, single-file FV-0 translation spike; canonical broker required.

The actual production core is copied byte-for-byte into private scratch. No
Cargo, rustup, build script, proc macro, network, fork or source write is
admitted. The companion driver uses its pinned JSON interface directly, with
an explicit sysroot, instead of the CLI's auto-install/Miri subprocess path.
Translation uses June Rust; the repository keeps February Rust. This is not a
compiler correspondence proof, authentication proof or acceptance authority.
"""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import resource
import stat
import subprocess
import sys
import time
from types import SimpleNamespace
from typing import NamedTuple

sys.dont_write_bytecode = True
# Support the canonical isolated Python entrypoint (-I -S); never use an
# ambient PYTHONPATH or site customization to locate the shared custody code.
sys.path.insert(0, str(Path(__file__).absolute().parent))
from kagiroi_lean_diagnostic import (  # noqa: E402
    BROKER_FIELDS, CLASS, Rejected, create_file, digest, private_directory,
    read_regular, require, sb_literal, unique_object,
)

ROOT = "out/cache/formal-tools-v1/aeneas-daa85d7-spike"
CORE = "kernel/src/cap/active_resource_observation_core.rs"
AENEAS_REV = "daa85d7e89400fa978be83fedbc7e475a83f0889"
CHARON_REV = "340b1af4df92608d0911fc2ba26eef3fd3a30ab4"
SYSROOT_INVENTORY_SHA = "15323e4b017bf60e30b5a503fc23a624be7f8463fff26a6fa548676056932b7a"
TOOL_PINS = {
    "tools/aeneas": "0dcaa38d34f37004e4f5c32a8c7120ff4883ad48497958765f38d0d65d030e2a",
    "tools/charon-driver": "b672a2fa9ea555371f5bf36676573e3889859876be1e2313101a495b0d5f2792",
    "tools/libs/libgmp.10.dylib": "1b0ae61990da7a4661f2c8c601f55f6c9950279bbfef12453dd5bb0c01e4b0df",
}
MAX_OUTPUT = 8 * 1024**2
MODES = ("aeneas-version", "aeneas-help", "charon-version", "extract", "translate")


class TranslationTarget(NamedTuple):
    source: str
    crate: str
    function: str
    cache: str
    inventory_sha256: str
    include: tuple


AUTHORIZATION = TranslationTarget(CORE, "active_resource_observation_core", "authorized",
                                  ROOT, SYSROOT_INVENTORY_SHA, ("core::option",))
XTASK_SELECTION = TranslationTarget(
    "crates/autogenesis_core/src/xtask_test_selection.rs", "xtask_test_selection", "default_selection",
    "out/cache/formal-tools-v1/xtask-selection-20260601",
    "dd23d043623d2aa3bdca0fe393110b027451c95226d7d06b1b0d0de836a699f1", (),
)


def tool_snapshot(root, target=AUTHORIZATION):
    snapshot = {"directories": private_directory(root), "files": {}}
    raw, meta = read_regular(root / "sysroot-inventory.json", 128 * 1024)
    require(digest(raw) == target.inventory_sha256, "sysroot_inventory_pin")
    manifest = json.loads(raw, object_pairs_hook=unique_object)
    snapshot["files"]["sysroot-inventory.json"] = meta
    expected = dict(TOOL_PINS)
    for entry in manifest["files"]:
        expected["sysroot/" + entry["path"]] = entry["sha256"]
    for name, wanted in expected.items():
        sha, meta = read_regular(root / name, 256 * 1024**2, hash_only=True)
        require(sha == wanted, "tool_digest_mismatch")
        snapshot["files"][name] = meta
    # Reject undeclared sysroot libraries, including symlink directories; dyld
    # gets this root, never a user-supplied search path or the ambient Rust.
    observed = set()
    expected_dirs = {str(parent) for name in expected if name.startswith("sysroot/")
                     for parent in Path(name).parents if str(parent) != "."}

    def walk_error(error):
        raise error

    for parent, dirs, names in os.walk(root / "sysroot", followlinks=False, onerror=walk_error):
        parent = Path(parent)
        require(str(parent.relative_to(root)) in expected_dirs, "sysroot_extra_directory")
        snapshot["directories"].update(private_directory(parent))
        for directory in dirs:
            require(str((parent / directory).relative_to(root)) in expected_dirs, "sysroot_extra_directory")
            private_directory(parent / directory)
        observed.update(str((parent / name).relative_to(root)) for name in names)
    require(observed == {name for name in expected if name.startswith("sysroot/")},
            "sysroot_extra_file")
    return snapshot


def command(mode, root, attempt, target=AUTHORIZATION):
    require(mode in (*MODES, "generate") and mode != "translate", "mode")
    environment = {"PATH": "/usr/bin:/bin", "HOME": "/var/empty", "LC_ALL": "C",
                   "TMPDIR": str(attempt)}
    if mode.startswith("aeneas-"):
        return [str(root / "tools/aeneas"),
                "-version" if mode == "aeneas-version" else "--help"], environment
    if mode == "generate":
        return [str(root / "tools/aeneas"), "-backend", "lean", "-dest", str(attempt),
                "-sequential", "-no-progress-bar", "-warnings-as-errors", "-abort-on-error",
                str(attempt / "core.llbc")], environment
    # Set dyld's fixed path *after* SIP's /usr/bin/sandbox-exec startup via env.
    # No Mach-O mutation, foreign Nix tree or ambient DYLD_* inheritance.
    argv = ["/usr/bin/env", "DYLD_LIBRARY_PATH=" + str(root / "sysroot/lib") + ":/usr/lib",
            str(root / "tools/charon-driver"), "rustc"]
    if mode == "charon-version":
        return argv + ["--version"], environment
    options = {"preset": "Aeneas", "sysroot": "default",
               "start_from": ["crate::" + target.function], "error_on_warnings": True,
               "include": list(target.include),
               "dest_file": str(attempt / "core.llbc"), "format": "Json",
               "no_dedup_serialized_ast": True}
    environment["CHARON_ARGS"] = json.dumps(options, sort_keys=True)
    # Preserve our explicit MIR-only output selection. Without this flag the
    # pinned driver replaces it with Object. Rustc still creates its bounded
    # metadata scratch; no machine code or linker execution is requested.
    environment["CHARON_EMIT_ARTIFACTS"] = "1"
    argv += ["--edition=2024", "--crate-type=lib",
             "--crate-name=" + target.crate,
             "--target=aarch64-apple-darwin", "--sysroot=" + str(root / "sysroot"),
             "-Zthreads=2", "--emit=mir", "-o", str(attempt / "core.mir"), str(attempt / "input.rs")]
    return argv, environment


def policy(mode, root, attempt):
    program = root / ("tools/aeneas" if mode.startswith("aeneas-") or mode == "generate" else "tools/charon-driver")
    system = ("/System/Library", "/usr/lib",
              "/System/Volumes/Preboot/Cryptexes/OS/System/Library",
              "/System/Volumes/Preboot/Cryptexes/OS/usr/lib")
    reads = [program, root / "tools/libs/libgmp.10.dylib", attempt,
             "/usr/bin/env", "/", "/dev/null", "/dev/urandom"]
    if mode == "extract":
        reads.append(attempt / "input.rs")
    if mode == "generate":
        reads.append(attempt / "core.llbc")
    metadata = {attempt / "stdout", attempt / "stderr"}
    for p in (root, program.parent, root / "tools/libs", attempt):
        metadata.update((p, *p.parents))
    # SBPL's regex engine does not implement Python's bounded repetition.
    scratch = "^" + re.escape(str(attempt)) + "/rmeta" + "[A-Za-z0-9]" * 6
    return "\n".join([
        "(version 1)", "(deny default)",
        "(allow process-exec (literal " + sb_literal(program) + ") (literal \"/usr/bin/env\"))",
        # Darwin libc queries the compatibility page size during Rust/OCaml
        # guard-page/heap initialization. Denial produced invalid mmap sizes.
        '(allow sysctl-read (sysctl-name "security.mac.lockdown_mode_state") (sysctl-name "kern.bootargs") (sysctl-name "hw.pagesize_compat"))',
        "(allow file-read* " + " ".join("(literal " + sb_literal(p) + ")" for p in reads)
        + " " + " ".join("(subpath " + sb_literal(p) + ")" for p in (*system, root / "sysroot")) + ")",
        "(allow file-read-metadata " + " ".join("(literal " + sb_literal(p) + ")" for p in sorted(metadata)) + ")",
        "(allow file-read* file-write* " + " ".join("(literal " + sb_literal(attempt / p) + ")" for p in ("core.llbc", "core.mir")) + ")" if mode == "extract" else "",
        "(allow file-read* file-write-create file-write-unlink (require-all (vnode-type DIRECTORY) (regex " + sb_literal(scratch + "$") + ")))" if mode == "extract" else "",
        "(allow file-read* file-write* (require-all (vnode-type REGULAR-FILE) (regex " + sb_literal(scratch + "/(full|stub)\\.rmeta$") + ")))" if mode == "extract" else "",
        "(allow file-read* file-write* (literal " + sb_literal(attempt / "Core.lean") + "))" if mode == "generate" else "",
        "",  # No fork, network, shell, source/tool writes or whole-output-directory write.
    ])


def scratch_bytes(attempt):
    """Bound each poll's work; this monitor is not a filesystem quota."""
    count, total = 0, 0
    with os.scandir(attempt) as entries:
        for index, entry in enumerate(entries):
            require(index < 16, "scratch_entry_limit")
            if not entry.name.startswith("rmeta"):
                continue
            require(re.fullmatch(r"rmeta[A-Za-z0-9]{6}", entry.name) is not None,
                    "scratch_name")
            count += 1
            require(count <= 1, "scratch_directory_limit")
            try:
                require(stat.S_ISDIR(entry.stat(follow_symlinks=False).st_mode), "scratch_directory_type")
                with os.scandir(entry.path) as files:
                    for file_index, file in enumerate(files):
                        require(file_index < 2 and file.name in ("full.rmeta", "stub.rmeta"), "scratch_file_name")
                        info = file.stat(follow_symlinks=False)
                        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1
                                and info.st_uid == os.geteuid(), "scratch_file_type")
                        require(info.st_size <= MAX_OUTPUT, "scratch_file_size")
                        total += info.st_size
            except FileNotFoundError:
                pass  # rustc can retire this exact transient directory while observed
    return total


def validate_extraction(raw, receipt, source, generation, target=AUTHORIZATION):
    """Pipeline binding checks, not a theorem about the translated semantics."""
    require(receipt.get("schema") == "RustLeanTranslationDiagnosticV1"
            and receipt.get("mode") == "extract" and receipt.get("diagnostic_success") is True
            and receipt.get("exit_code") == 0 and receipt.get("termination_reason") == "exited"
            and receipt.get("invalidation") is None, "extraction_failed")
    require(all(receipt.get(k) is False for k in ("acceptance_eligible", "release_proof", "direct_merge",
                                               "machine_checked_proof", "compiler_correspondence_proved")),
            "extraction_authority_claim")
    require(receipt.get("broker", {}).get(BROKER_FIELDS[1]) == generation
            and receipt.get("source") == target.source and receipt.get("source_sha256") == digest(source),
            "extraction_source_context")
    require(receipt.get("sysroot_inventory_sha256") == target.inventory_sha256
            and receipt.get("tool_pins") == TOOL_PINS
            and receipt.get("charon_revision") == CHARON_REV, "extraction_tool_context")
    require(receipt.get("outputs", {}).get("core.llbc") == {"bytes": len(raw), "sha256": digest(raw)},
            "extraction_output_binding")
    data = json.loads(raw, object_pairs_hook=unique_object)
    require(data.get("charon_version") == "0.1.232" and data.get("has_errors") is False,
            "llbc_errors_or_version")
    translated = data["translated"]
    require(translated["crate_name"] == target.crate, "llbc_crate")
    local = [f for f in translated["files"] if "Local" in f["name"]]
    require(len(local) == 1 and local[0]["name"] == {"Local": "input.rs"}
            and local[0]["contents"].encode() == source, "llbc_source_bytes")
    opts = translated["options"]
    require(opts["start_from"] == ["crate::" + target.function] and opts["preset"] == "Aeneas"
            and opts["include"] == list(target.include)
            and opts["skip_borrowck"] is False and opts["no_typecheck"] is False
            and opts["error_on_warnings"] is True, "llbc_check_options")
    name = [{"Ident": [target.crate, 0]}, {"Ident": [target.function, 0]}]
    functions = [f for f in translated["fun_decls"] if f and f["item_meta"]["name"] == name]
    require(len(functions) == 1 and isinstance(functions[0]["body"], dict)
            and "Structured" in functions[0]["body"], "llbc_production_body_missing")
    require(all(isinstance(f["body"], dict) and "Structured" in f["body"]
                for f in translated["fun_decls"] if f), "llbc_opaque_function")


def run(args, translation=None, target=AUTHORIZATION):
    require(args.execution_class == CLASS, "execution_class")
    require(platform.system() == "Darwin" and platform.machine() == "arm64", "platform")
    repo = Path(__file__).absolute().parent.parent
    require(Path.cwd() == repo, "workspace_cwd")
    broker = {key: os.environ.get(key, "") for key in BROKER_FIELDS}
    require(all(re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", v) for v in broker.values()),
            "broker_context_missing")
    attempt = Path(args.attempt_dir)
    require(attempt.is_absolute() and attempt.is_relative_to(repo / "out/review"), "attempt_location")
    parents = private_directory(attempt.parent)
    require(not attempt.exists() and not attempt.is_symlink(), "attempt_not_fresh")
    if args.mode == "translate":
        attempt.mkdir(mode=0o700)
        extract = SimpleNamespace(execution_class=CLASS, mode="extract", attempt_dir=str(attempt / "extract"))
        result = run(extract, target=target)
        producer_raw, producer_meta = read_regular(attempt / "extract/diagnostic.json", 65536)
        producer = json.loads(producer_raw, object_pairs_hook=unique_object)
        generated_receipt = None
        if result == 0:
            raw, _ = read_regular(attempt / "extract/core.llbc", MAX_OUTPUT)
            generate = SimpleNamespace(execution_class=CLASS, mode="generate", attempt_dir=str(attempt / "generate"))
            result = run(generate, (raw, producer), target)
            require(read_regular(attempt / "extract/diagnostic.json", 65536) == (producer_raw, producer_meta),
                    "producer_receipt_drift")
            generated_raw, _ = read_regular(attempt / "generate/diagnostic.json", 65536)
            generated_receipt = {"path": "generate/diagnostic.json", "bytes": len(generated_raw),
                                 "sha256": digest(generated_raw)}
        create_file(attempt / "pipeline.json", (json.dumps({
            "diagnostic_success": result == 0, "source_generation": broker[BROKER_FIELDS[1]],
            "extract_receipt_sha256": digest(producer_raw), "acceptance_eligible": False,
            "generate_receipt": generated_receipt,
            "machine_checked_proof": False, "compiler_correspondence_proved": False,
            "release_proof": False, "direct_merge": False,
        }, indent=2, sort_keys=True) + "\n").encode())
        return result
    require(args.mode in MODES or (args.mode == "generate" and translation is not None), "mode")
    root = repo / target.cache
    before = tool_snapshot(root, target)
    source, source_meta = read_regular(repo / target.source, 64 * 1024)
    rust_pin, rust_meta = read_regular(repo / "rust-toolchain.toml", 4096)
    attempt.mkdir(mode=0o700)
    attempt_meta = private_directory(attempt)
    if args.mode == "extract":
        create_file(attempt / "input.rs", source)
    if args.mode == "generate":
        validate_extraction(translation[0], translation[1], source, broker[BROKER_FIELDS[1]], target)
        create_file(attempt / "core.llbc", translation[0])
    profile = policy(args.mode, root, attempt).encode()
    create_file(attempt / "sandbox.sb", profile)
    argv, environment = command(args.mode, root, attempt, target)
    for name in ("stdout", "stderr"):
        create_file(attempt / name)

    def limits():
        resource.setrlimit(resource.RLIMIT_CPU, (30, 30))
        resource.setrlimit(resource.RLIMIT_FSIZE, (MAX_OUTPUT, MAX_OUTPUT))
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_NOFILE, (128, 128))

    started = time.monotonic()
    with (attempt / "stdout").open("wb") as stdout, (attempt / "stderr").open("wb") as stderr:
        child = subprocess.Popen(["/usr/bin/sandbox-exec", "-f", str(attempt / "sandbox.sb"), *argv],
                                 cwd=attempt, env=environment, stdin=subprocess.DEVNULL,
                                 stdout=stdout, stderr=stderr, close_fds=True, preexec_fn=limits)
        reason, observed_scratch_peak = "exited", 0
        try:
            while True:
                try:
                    if args.mode == "extract":
                        observed_scratch_peak = max(observed_scratch_peak, scratch_bytes(attempt))
                    if time.monotonic() - started >= 45:
                        reason = "wall_timeout"
                        child.kill()
                    code = child.wait(timeout=0.02)
                    break
                except subprocess.TimeoutExpired:
                    continue
                except (Rejected, OSError) as error:
                    reason = str(error) if isinstance(error, Rejected) else "scratch_observation_error"
                    child.kill()
                    code = child.wait()
                    break
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    if code < 0 and reason == "exited":
        reason = "signal"
    outputs, invalidation = {}, None
    try:
        require(private_directory(attempt.parent) == parents and private_directory(attempt) == attempt_meta,
                "attempt_drift")
        require(tool_snapshot(root, target) == before, "tool_drift")
        require(read_regular(repo / target.source, 64 * 1024) == (source, source_meta), "source_drift")
        require(read_regular(repo / "rust-toolchain.toml", 4096) == (rust_pin, rust_meta), "rust_pin_drift")
        require(read_regular(attempt / "sandbox.sb", 65536)[0] == profile, "policy_drift")
        expected = {"sandbox.sb", "stdout", "stderr"}
        if args.mode == "extract":
            expected.update(("input.rs", "core.llbc", "core.mir"))
            require(read_regular(attempt / "input.rs", 64 * 1024)[0] == source, "copy_drift")
            if code == 0:
                require((attempt / "core.llbc").is_file(), "llbc_missing")
        if args.mode == "generate":
            expected.update(("core.llbc", "Core.lean"))
            require(read_regular(attempt / "core.llbc", MAX_OUTPUT)[0] == translation[0], "llbc_input_drift")
            if code == 0:
                require((attempt / "Core.lean").is_file(), "lean_missing")
        require(set(p.name for p in attempt.iterdir()) <= expected, "unexpected_output")
        for name in sorted(expected - {"sandbox.sb", "input.rs"}):
            if (attempt / name).exists():
                raw, _ = read_regular(attempt / name, MAX_OUTPUT)
                outputs[name] = {"bytes": len(raw), "sha256": digest(raw)}
    except (Rejected, OSError, ValueError, KeyError, TypeError, RecursionError) as error:
        invalidation = str(error) if isinstance(error, Rejected) else type(error).__name__
    receipt = {
        "schema": "RustLeanTranslationDiagnosticV1", "mode": args.mode,
        "execution_class": CLASS, "broker": broker,
        "diagnostic_success": code == 0 and reason == "exited" and invalidation is None,
        "exit_code": code, "termination_reason": reason, "invalidation": invalidation,
        "child_pid": child.pid, "elapsed_seconds": time.monotonic() - started,
        "observed_scratch_peak_bytes": observed_scratch_peak,
        "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
        "machine_checked_proof": False, "compiler_correspondence_proved": False,
        "same_euid_host_adversary_contained": False, "native_peak_rss_bounded": False,
        "aeneas_revision": AENEAS_REV, "charon_revision": CHARON_REV,
        "translation_rust_date": "2026-06-01", "repository_rust_pin_sha256": digest(rust_pin),
        "sysroot_inventory_sha256": target.inventory_sha256, "tool_pins": TOOL_PINS,
        "source": target.source, "source_sha256": digest(source), "policy_sha256": digest(profile),
        "extraction_receipt": translation[1] if translation is not None else None,
        "argv": argv, "environment": environment, "outputs": outputs,
        "limits": {"cpu_seconds": 30, "wall_seconds": 45, "per_file_bytes": MAX_OUTPUT,
                   "fork_permitted": False, "scratch_directory_limit": 1,
                   "scratch_monitor_seconds": 0.02, "hard_aggregate_disk_quota": False,
                   "write_paths": (["core.llbc", "core.mir", "rmeta{six_alnum}/{full,stub}.rmeta"] if args.mode == "extract"
                                   else ["Core.lean"] if args.mode == "generate" else [])},
    }
    create_file(attempt / "diagnostic.json", (json.dumps(receipt, indent=2, sort_keys=True) + "\n").encode())
    print(json.dumps({"diagnostic_success": receipt["diagnostic_success"],
                      "receipt": str(attempt / "diagnostic.json"), "exit_code": code,
                      "invalidation": invalidation}))
    return 0 if receipt["diagnostic_success"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execution-class", required=True, choices=[CLASS])
    parser.add_argument("--mode", required=True, choices=MODES)
    parser.add_argument("--attempt-dir", required=True)
    parser.add_argument("--target", choices=("authorization", "xtask-selection"), default="authorization")
    args = parser.parse_args()
    try:
        return run(args, target=XTASK_SELECTION if args.target == "xtask-selection" else AUTHORIZATION)
    except (Rejected, OSError, ValueError, KeyError, TypeError, RecursionError) as error:
        # A pipeline failure may occur after extraction but before generation;
        # never label all errors as if no child had run.
        print(json.dumps({"diagnostic_success": False, "rejection":
                         str(error) if isinstance(error, Rejected) else type(error).__name__}))
        return 78


if __name__ == "__main__":
    raise SystemExit(main())
