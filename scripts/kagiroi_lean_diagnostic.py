#!/usr/bin/env python3
"""Bounded macOS Lean diagnostic, invoked through the kagiroi-broker standard entry.

This is not an execution authority or a proof verifier. In particular, exit 0
does not check theorem statements, axioms, Rust correspondence or freshness.
Only a single non-module Lean script producing one .olean is supported; module
server/private/IR outputs remain denied. Replay uses pinned leanchecker --fresh
in a separate process; it is the same Lean kernel, accepts axiom declarations,
and is not an independent external verifier. The trusted parent validates inputs; the untrusted Lean child gets a deny-default
OS sandbox. A malicious same-euid host and native peak RSS are outside this scope.
"""

import argparse
import hashlib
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

VERSION = "4.31.0"
ARCHIVE_SHA = "264105500c8abdf37b68ffe03390a783ed259807807222698da8dd92d6ce0a27"
LEAN_SHA = "1b370cfcbf44e80d1b004ab1b1ab9a4c73951f9f7c242140bcff9bc577576554"
CHECKER_SHA = "1e0b5eaed660a8f2c61d9bd0f03c57e2aeb6d287f36e0c3e384ea9345db3483e"
CLASS = "authority-free-local-diagnostic"
MAX_TOOLCHAIN_BYTES = 4 * 1024**3
MAX_INPUT_BYTES = 1024**2
MAX_OUTPUT_BYTES = 16 * 1024**2
BROKER_FIELDS = (
    "KAGIROI_BUILD_BROKER_ACTION_ID",
    "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
    "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
)


class Rejected(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Rejected(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def identity(info):
    return (info.st_dev, info.st_ino, info.st_mode, info.st_uid, info.st_nlink,
            info.st_size, info.st_mtime_ns, info.st_ctime_ns)


def directories(path):
    """No symlink ancestors or writable foreign parents, including output parents."""
    require(path.is_absolute() and str(path) == os.path.normpath(str(path)), "path_shape")
    result = {}
    for parent in reversed((path, *path.parents)):
        info = parent.lstat()
        require(stat.S_ISDIR(info.st_mode), "directory_not_real")
        require(info.st_uid in (0, os.geteuid()) and info.st_mode & 0o022 == 0,
                "directory_owner_or_mode")
        # Directory mtime/size change when we create a fresh attempt. Bind inode,
        # owner and permissions instead; all accepted file bytes are bound below.
        result[str(parent)] = identity(info)[:4]
    return result


def private_directory(path):
    result = directories(path)
    info = path.lstat()
    require(info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) == 0o700,
            "directory_not_private")
    return result


def read_regular(path, maximum, hash_only=False):
    directories(path.parent)
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        before = os.fstat(descriptor)
        require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1
                and before.st_uid == os.geteuid() and before.st_mode & 0o022 == 0,
                "file_custody")
        require(0 <= before.st_size <= maximum, "file_size")
        chunks, count, hasher = [], 0, hashlib.sha256()
        while True:
            chunk = os.read(descriptor, min(1024**2, maximum - count + 1))
            if not chunk:
                break
            count += len(chunk)
            require(count <= maximum, "file_size")
            if hash_only:
                hasher.update(chunk)
            else:
                chunks.append(chunk)
        after = os.fstat(descriptor)
        require(identity(before) == identity(after) == identity(path.lstat()), "file_drift")
        return (hasher.hexdigest() if hash_only else b"".join(chunks)), identity(after)
    finally:
        os.close(descriptor)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate_json_key")
        result[key] = value
    return result


def toolchain_snapshot(repo, inventory, expected_digest):
    require(re.fullmatch(r"[0-9a-f]{64}", expected_digest) is not None, "inventory_digest_shape")
    raw, inventory_identity = read_regular(inventory, 8 * 1024**2)
    require(digest(raw) == expected_digest, "inventory_digest_mismatch")
    manifest = json.loads(raw, object_pairs_hook=unique_object)
    relative_root = "out/cache/formal-tools-v1/extracted-4.31.0/lean-4.31.0-darwin_aarch64"
    require(isinstance(manifest, dict), "inventory_object")
    require(manifest.get("root") == relative_root and manifest.get("version") == VERSION
            and manifest.get("archive_sha256") == ARCHIVE_SHA, "toolchain_pin_mismatch")
    root = repo / relative_root
    snapshot = {"inventory": inventory_identity, "directories": private_directory(root), "files": {}}
    entries = manifest.get("files")
    require(isinstance(entries, list) and 0 < len(entries) <= 20000, "inventory_entries")
    total, expected = 0, {}
    declared_dirs = manifest.get("directories")
    require(isinstance(declared_dirs, list) and 0 < len(declared_dirs) <= 2000, "inventory_directories")
    expected_dirs = set()
    for name in declared_dirs:
        require(isinstance(name, str) and len(name) <= 1024 and len(name.split("/")) <= 32
                and (name == "." or (not name.startswith("/") and name
                     and all(part not in ("", ".", "..") for part in name.split("/")))), "inventory_directory")
        require(name not in expected_dirs, "inventory_duplicate_directory")
        expected_dirs.add(name)
    for entry in entries:
        require(isinstance(entry, dict), "inventory_entry")
        name = entry["path"]
        require(isinstance(name, str) and name and not name.startswith("/")
                and all(part not in ("", ".", "..") for part in name.split("/")), "inventory_path")
        require(name not in expected and type(entry["bytes"]) is int
                and entry["bytes"] >= 0, "inventory_entry")
        total += entry["bytes"]
        require(total <= MAX_TOOLCHAIN_BYTES, "toolchain_size")
        expected[name] = entry
        require(all(str(parent) in expected_dirs for parent in Path(name).parents), "inventory_directory_missing")

    def walk_error(error):
        raise error

    observed_dirs = set()
    for parent, dirs, names in os.walk(root, followlinks=False, onerror=walk_error):
        parent = Path(parent)
        require(str(parent.relative_to(root)) in expected_dirs, "toolchain_extra_directory")
        observed_dirs.add(str(parent.relative_to(root)))
        snapshot["directories"].update(directories(parent))
        for name in dirs:
            require(str((parent / name).relative_to(root)) in expected_dirs, "toolchain_extra_directory")
            directories(parent / name)
        for name in names:
            path = parent / name
            relative = str(path.relative_to(root))
            require(relative in expected, "toolchain_extra_file")
            entry = expected[relative]
            file_digest, file_identity = read_regular(path, entry["bytes"], hash_only=True)
            require(file_identity[5] == entry["bytes"] and file_digest == entry["sha256"], "toolchain_file_mismatch")
            snapshot["files"][relative] = file_identity
    require(snapshot["files"].keys() == expected.keys(), "toolchain_missing_file")
    require(observed_dirs == expected_dirs, "toolchain_missing_directory")
    require(expected.get("bin/lean", {}).get("sha256") == LEAN_SHA, "lean_pin_mismatch")
    require(expected.get("bin/leanchecker", {}).get("sha256") == CHECKER_SHA, "checker_pin_mismatch")
    return root, snapshot


def validate_replay_producer(receipt, raw, inventory_sha256, source_generation):
    """Check a caller-digest-bound diagnostic edge, not authenticate a producer."""
    require(isinstance(receipt, dict), "replay_producer_object")
    require(receipt.get("schema") == "LeanLocalDiagnosticV1" and receipt.get("mode") == "check"
            and receipt.get("execution_class") == CLASS
            and receipt.get("diagnostic_success") is True
            and type(receipt.get("exit_code")) is int and receipt["exit_code"] == 0
            and receipt.get("termination_reason") == "exited"
            and receipt.get("invalidation") is None, "replay_producer_not_successful")
    require(all(receipt.get(key) is False for key in (
        "acceptance_eligible", "release_proof", "direct_merge", "machine_checked_proof",
        "production_source_model_correspondence")), "replay_producer_claim_invalid")
    require(receipt.get("inventory_sha256") == inventory_sha256
            and receipt.get("lean_sha256") == LEAN_SHA, "replay_toolchain_mismatch")
    broker = receipt.get("broker")
    require(isinstance(broker, dict), "replay_producer_broker")
    previous = broker.get(BROKER_FIELDS[1])
    require(isinstance(previous, str) and isinstance(source_generation, str)
            and re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", previous) is not None
            and re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", source_generation) is not None
            and previous.removeprefix("sha256:") == source_generation.removeprefix("sha256:"),
            "replay_source_mismatch")
    outputs = receipt.get("outputs")
    require(isinstance(outputs, dict), "replay_object_mismatch")
    output = outputs.get("result.olean")
    require(isinstance(output, dict) and type(output.get("bytes")) is int
            and output["bytes"] == len(raw) and output.get("sha256") == digest(raw),
            "replay_object_mismatch")


def sb_literal(path):
    # SBPL strings: reject control characters instead of inventing escape rules.
    value = str(path)
    require(not any(ord(char) < 32 for char in value), "sandbox_path_control_character")
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def output_names(pid, replay=False):
    require(type(pid) is int and pid > 0, "child_pid")
    return () if replay else ("result.olean", "result.olean.tmp." + str(pid))


def sandbox_profile(root, source, attempt, pid, replay=False):
    # Lean initializes its random seed even for --version. No device-directory grant.
    reads = ["/", "/dev/null", "/dev/urandom"]
    if source is not None:
        reads.append(str(source))
        if replay:
            # leanchecker enumerates its exact one-object search directory.
            # No source/producer directory or sibling .ir/.olean grant.
            reads.append(str(source.parent))
    writes = [attempt / name for name in output_names(pid, replay)]
    metadata = {attempt / "stdout", attempt / "stderr"}
    for path in (root, attempt, *((source.parent,) if source is not None else ())):
        metadata.update((path, *path.parents))
    system_roots = ("/System/Library", "/System/Volumes/Preboot/Cryptexes/OS/System/Library",
                    "/System/Volumes/Preboot/Cryptexes/OS/usr/lib", "/usr/lib")
    return "\n".join([
        "(version 1)", "(deny default)",
        "(allow process-exec (literal " + sb_literal(root / ("bin/leanchecker" if replay else "bin/lean")) + "))",
        '(allow sysctl-read (sysctl-name "security.mac.lockdown_mode_state") (sysctl-name "kern.bootargs"))',
        "(allow file-read* " + " ".join("(literal " + sb_literal(p) + ")" for p in reads)
        + " " + " ".join("(subpath " + sb_literal(p) + ")" for p in (*system_roots, root)) + ")",
        "(allow file-read-metadata " + " ".join("(literal " + sb_literal(p) + ")" for p in sorted(metadata)) + ")",
        ("(allow file-read* file-write* " + " ".join("(literal " + sb_literal(p) + ")" for p in writes) + ")") if writes else "",
        "",  # No fork, network, generic exec, home read or directory-wide write.
    ])


def create_file(path, data=b""):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fsync(stream.fileno())


def child_environment(attempt, replay_source=None, replay_root=None):
    result = {"PATH": "/usr/bin:/bin", "HOME": "/var/empty", "LC_ALL": "C",
            "TMPDIR": str(attempt),
            "LEAN_PATH": str(replay_source.parent) if replay_source is not None else "",
            "LEAN_SRC_PATH": ""}
    if replay_source is not None:
        require(replay_root is not None, "replay_sysroot_missing")
        # findSysroot would otherwise spawn ambient `lean --print-prefix`.
        # Bind the already verified root; keep fork/generic exec denied.
        result["LEAN_SYSROOT"] = str(replay_root)
    return result


def wait_before_deadline(child, deadline):
    """Bound launch and reaping by one monotonic deadline.

    A kqueue notification can precede a successful WNOHANG reap. In
    particular, CPython 3.15.0 can then raise TimeoutExpired early.
    A retry may only use the remaining budget. A successful exit first
    observed at or past the deadline is still too late.
    """
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            child.kill()
            return child.wait(), "wall_timeout"
        try:
            code = child.wait(timeout=remaining)
        except subprocess.TimeoutExpired:
            continue
        return code, "exited" if time.monotonic() < deadline else "wall_timeout"


def execute_child(argv, root, source, attempt, cpu_seconds, wall_seconds, output_bytes, replay=False):
    def limits():
        # This launcher is single-threaded. The trusted pre-exec callback writes
        # the policy for its own PID, then returns to Popen's close_fds + exec.
        # Lean's atomic output uses exactly .tmp.<pid>; no wildcard write grant.
        create_file(attempt / "sandbox.sb", sandbox_profile(root, source, attempt, os.getpid(), replay).encode())
        resource.setrlimit(resource.RLIMIT_CPU, (cpu_seconds, cpu_seconds))
        resource.setrlimit(resource.RLIMIT_FSIZE, (output_bytes, output_bytes))
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_NOFILE, (64, 64))

    for name in ("stdout", "stderr"):
        create_file(attempt / name)
    start = time.monotonic()
    usage_before = resource.getrusage(resource.RUSAGE_CHILDREN)
    # Regular files, not pipes: the child's FSIZE cap bounds each log too.
    with (attempt / "stdout").open("wb") as stdout, (attempt / "stderr").open("wb") as stderr:
        child = subprocess.Popen(argv, cwd=attempt,
                                 env=child_environment(attempt, source if replay else None, root if replay else None),
                                 stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr,
                                 close_fds=True, preexec_fn=limits)
        try:
            code, reason = wait_before_deadline(child, start + wall_seconds)
        finally:
            if child.poll() is None:
                child.kill()
                child.wait()
    if code < 0 and reason == "exited":
        reason = "signal"
    usage_after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu_seconds_used = (usage_after.ru_utime + usage_after.ru_stime
                        - usage_before.ru_utime - usage_before.ru_stime)
    return code, reason, time.monotonic() - start, child.pid, cpu_seconds_used


def run(args):
    started = time.monotonic()
    require(args.execution_class == CLASS, "execution_class")
    require(platform.system() == "Darwin" and platform.machine() == "arm64", "platform")
    # These fields bind diagnostic provenance only; ambient strings confer no authority.
    broker = {key: os.environ.get(key, "") for key in BROKER_FIELDS}
    require(all(re.fullmatch(r"(?:sha256:)?[0-9a-f]{64}", value) for value in broker.values()),
            "broker_context_missing")
    repo = Path(__file__).absolute().parent.parent
    require(Path.cwd() == repo, "workspace_cwd")
    inventory, attempt = Path(args.inventory), Path(args.attempt_dir)
    require(inventory.is_absolute() and inventory.is_relative_to(repo / "out/cache/formal-tools-v1"),
            "inventory_location")
    require(attempt.is_absolute() and attempt.is_relative_to(repo / "out/review"), "attempt_location")
    parent_identity = private_directory(attempt.parent)
    require(not attempt.exists() and not attempt.is_symlink(), "attempt_not_fresh")
    require(1 <= args.cpu_seconds <= 60 and 1 <= args.wall_seconds <= 60
            and 4096 <= args.output_bytes <= MAX_OUTPUT_BYTES, "limits")
    source, source_snapshot, source_parents = None, None, None
    replay = args.mode == "replay"
    producer_path, producer_snapshot = None, None
    if args.mode in ("check", "replay"):
        require(args.input is not None and args.input_sha256 is not None, "input_missing")
        source = Path(args.input)
        require(source.is_absolute() and source.is_relative_to(repo / "out/review")
                and source.suffix == (".olean" if replay else ".lean"), "input_location")
        source_parents = private_directory(source.parent)
        raw, source_snapshot = read_regular(source, MAX_OUTPUT_BYTES if replay else MAX_INPUT_BYTES)
        require(digest(raw) == args.input_sha256, "input_digest_mismatch")
    else:
        require(args.input is None and args.input_sha256 is None, "unexpected_input")
    if replay:
        require(args.producer_receipt is not None and args.producer_receipt_sha256 is not None,
                "replay_producer_missing")
        producer_path = Path(args.producer_receipt)
        require(source.name == "result.olean" and producer_path == source.parent / "diagnostic.json",
                "replay_producer_location")
        producer_raw, producer_snapshot = read_regular(producer_path, MAX_INPUT_BYTES)
        require(digest(producer_raw) == args.producer_receipt_sha256, "replay_producer_digest_mismatch")
        producer = json.loads(producer_raw, object_pairs_hook=unique_object)
        validate_replay_producer(producer, raw, args.inventory_sha256, broker[BROKER_FIELDS[1]])
    else:
        require(args.producer_receipt is None and args.producer_receipt_sha256 is None,
                "unexpected_producer")
    root, before = toolchain_snapshot(repo, inventory, args.inventory_sha256)
    attempt.mkdir(mode=0o700)
    attempt_identity = private_directory(attempt)
    child_source, replay_snapshot = source, None
    argv = [str(root / ("bin/leanchecker" if replay else "bin/lean"))]
    if replay:
        snapshot_dir = attempt / "input"
        snapshot_dir.mkdir(mode=0o700)
        child_source = snapshot_dir / "ReplayTarget.olean"
        create_file(child_source, raw)
        replay_parents = private_directory(snapshot_dir)
        _, replay_snapshot = read_regular(child_source, MAX_OUTPUT_BYTES)
        argv += ["--fresh", "ReplayTarget"]
    elif source is None:
        argv += ["--version" if args.mode == "version" else "--help"]
    else:
        argv += ["-j1", "-M512", "--root=" + str(source.parent),
                 "-o", str(attempt / "result.olean"), str(source)]
    code, reason, elapsed, child_pid, child_cpu = execute_child(
        ["/usr/bin/sandbox-exec", "-f", str(attempt / "sandbox.sb"), *argv],
        root, child_source, attempt, args.cpu_seconds, args.wall_seconds, args.output_bytes, replay)
    policy = sandbox_profile(root, child_source, attempt, child_pid, replay).encode()
    valid, invalidation = False, None
    try:
        require(private_directory(attempt) == attempt_identity
                and private_directory(attempt.parent) == parent_identity, "output_parent_drift")
        require(toolchain_snapshot(repo, inventory, args.inventory_sha256)[1] == before, "toolchain_drift")
        if source is not None:
            raw, after_source = read_regular(source, MAX_OUTPUT_BYTES if replay else MAX_INPUT_BYTES)
            require(after_source == source_snapshot and digest(raw) == args.input_sha256
                    and private_directory(source.parent) == source_parents, "input_drift")
        if replay:
            snapshot_raw, after_snapshot = read_regular(child_source, MAX_OUTPUT_BYTES)
            require(after_snapshot == replay_snapshot and digest(snapshot_raw) == args.input_sha256
                    and private_directory(child_source.parent) == replay_parents
                    and set(p.name for p in child_source.parent.iterdir()) == {"ReplayTarget.olean"},
                    "replay_snapshot_drift")
            producer_raw, after_producer = read_regular(producer_path, MAX_INPUT_BYTES)
            require(after_producer == producer_snapshot
                    and digest(producer_raw) == args.producer_receipt_sha256, "replay_producer_drift")
        require(read_regular(attempt / "sandbox.sb", 65536)[0] == policy, "policy_drift")
        require(set(p.name for p in attempt.iterdir()) <= {
            "sandbox.sb", "stdout", "stderr", *output_names(child_pid, replay),
            *(["input"] if replay else [])}, "unexpected_output")
        valid = code == 0 and reason == "exited"
        if source is not None and not replay:
            require((attempt / "result.olean").exists() if valid else True, "output_missing")
    except (Rejected, OSError, ValueError) as error:
        invalidation = str(error) if isinstance(error, Rejected) else type(error).__name__
    outputs = {}
    for name in ("stdout", "stderr", *output_names(child_pid, replay)):
        path = attempt / name
        if path.exists() or path.is_symlink():
            try:
                raw, _ = read_regular(path, args.output_bytes)
                outputs[name] = {"bytes": len(raw), "sha256": digest(raw)}
            except (Rejected, OSError):
                invalidation = "output_custody_or_size"
    receipt = {
        "schema": "LeanLocalDiagnosticV1", "execution_class": CLASS, "broker": broker,
        "mode": args.mode,
        "acceptance_eligible": False, "release_proof": False, "direct_merge": False,
        "machine_checked_proof": False, "production_source_model_correspondence": False,
        "same_euid_host_adversary_contained": False, "native_peak_rss_bounded": False,
        "diagnostic_success": valid and invalidation is None,
        "child_pid": child_pid, "exit_code": code, "termination_reason": reason, "invalidation": invalidation,
        "child_elapsed_seconds": elapsed, "parent_elapsed_seconds_to_receipt": time.monotonic() - started,
        "child_cpu_seconds": child_cpu,
        "toolchain_version": VERSION,
        "archive_sha256": ARCHIVE_SHA, "lean_sha256": LEAN_SHA,
        "checker_sha256": CHECKER_SHA if replay else None,
        "replay_scope": "fresh_environment_same_Lean_kernel_not_external_verifier" if replay else None,
        "producer_receipt_sha256": args.producer_receipt_sha256,
        "replay_snapshot_sha256": args.input_sha256 if replay else None,
        "inventory_sha256": args.inventory_sha256, "input_sha256": args.input_sha256,
        "policy_sha256": digest(policy), "argv": argv,
        "environment": child_environment(attempt, child_source if replay else None, root if replay else None),
        "limits": {"cpu_seconds": args.cpu_seconds, "wall_seconds": args.wall_seconds,
                   "per_file_bytes": args.output_bytes, "open_fds": 64,
                   "lean_heap_mb": 512 if source is not None and not replay else None},
        "outputs": outputs,
    }
    create_file(attempt / "diagnostic.json", (json.dumps(receipt, sort_keys=True, indent=2) + "\n").encode())
    print(json.dumps({"diagnostic_success": receipt["diagnostic_success"],
                      "receipt": str(attempt / "diagnostic.json"), "termination_reason": reason}))
    return 0 if receipt["diagnostic_success"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--execution-class", required=True, choices=[CLASS])
    parser.add_argument("--inventory", required=True)
    parser.add_argument("--inventory-sha256", required=True)
    parser.add_argument("--attempt-dir", required=True)
    parser.add_argument("--mode", required=True, choices=["version", "help", "check", "replay"])
    parser.add_argument("--input")
    parser.add_argument("--input-sha256")
    parser.add_argument("--producer-receipt")
    parser.add_argument("--producer-receipt-sha256")
    parser.add_argument("--cpu-seconds", type=int, default=30)
    parser.add_argument("--wall-seconds", type=int, default=60)
    parser.add_argument("--output-bytes", type=int, default=MAX_OUTPUT_BYTES)
    args = parser.parse_args()
    try:
        return run(args)
    except (Rejected, OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        reason = str(error) if isinstance(error, Rejected) else type(error).__name__
        print(json.dumps({"diagnostic_success": False, "blocking_reason": reason,
                          "acceptance_eligible": False}), file=sys.stderr)
        return 78


if __name__ == "__main__":
    sys.exit(main())
