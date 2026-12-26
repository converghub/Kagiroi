#!/usr/bin/env python3
"""Per-checkout bootstrap of the kagiroi-broker standard entry.

Run from the checkout root as `python3 -I -S scripts/kagiroi_broker_install.py`.
The contract is `xtask/support/broker-entry.v1.json`; the binary compiles the
same file in (`tools/kagiroi_broker/src/entry_lock.rs`).

1. The broker source inputs of the contract must be clean (no staged,
   unstaged or untracked change), so the build equals the committed sources.
2. `cargo install --path tools/kagiroi_broker --locked --features
   standard-entry --bin kagiroi-broker --root out/broker --force` builds the
   broker-entry profile binary. The fixed native target and effective profile
   settings are explicit argv inputs, bound into the entry lock. `cargo install` is a broker-free bootstrap command
   (AGENTS.md, policy `broker_free_cargo_first_arguments`), so there is no
   chicken-and-egg with the broker it installs.  `out/broker` is not a kind
   that `scripts/kagiroi_storage_lifecycle.py` reclaims.
3. The inputs are checked again, the binary is hashed, and the lock
   `out/broker/entry-lock.v1.json` (mode 0600) records the checkout, the
   entry, the binary sha256 and size, HEAD, the sha256 of
   `git ls-tree -z HEAD -- <inputs>` and the toolchain.  Between the cargo
   replacement of the binary and the lock rename every run of the entry fails
   closed with a digest mismatch.
4. The installed entry runs its pure `--print-source-generation` query, which
   exercises its own lock check.

The report is one JSON object on stdout. A refusal a person can act on is also
explained on stderr, with the names (never the values) it concerns.

The release bytes depend on the toolchain, host, SDK and dependency registry
paths, so the lock is per checkout and is never committed.  The report and the lock are diagnostic:
acceptance_eligible=false, release_proof=false.  Nothing here takes a broker
lease, writes evidence or authorizes a flight.
"""

import sys

if __name__ == "__main__" and (not sys.flags.isolated or not sys.flags.no_site):
    sys.stderr.write("use python3 -I -S for the broker install\n")
    raise SystemExit(64)

import errno
import hashlib
import json
import os
from pathlib import Path
import platform
import secrets
import shlex
import stat
import subprocess
import time

REPORT_SCHEMA = "kagiroi.build_broker.entry_install.v1"
CONTRACT_PATH = "xtask/support/broker-entry.v1.json"
POLICY_PATH = "xtask/support/broker-policy.v1.json"
MAX_JSON = 4 * 1024 * 1024
FALSE_FLAGS = {"acceptance_eligible": False, "release_proof": False, "direct_merge": False}


class Blocked(Exception):
    def __init__(self, reason, detail=None):
        super().__init__(reason)
        self.reason = reason
        self.detail = detail or {}


def without_environment(names, command):
    """The command line that runs `command` without the named variables."""
    return shlex.join(["env", *(word for name in names for word in ("-u", name)), *command])


def explain(reason, detail):
    """What to do about a refusal, or None where only the report can say more."""
    if reason in ("broker_entry_install_profile_override",
                  "broker_entry_install_compiler_wrapper_override"):
        names = detail["keys"]
        return ("broker のビルド設定を変える環境変数があるため、ビルドを始めませんでした: " + ", ".join(names)
                + "\n次のように外して実行してください。"
                "\nThese environment variables change how the broker is built. Leave them out:\n  "
                + without_environment(names, ["python3", "dev.py", "setup"]))
    if reason == "broker_entry_install_inputs_dirty":
        files = "".join("\n  " + line for line in detail["status"] if line)
        return ("broker はコミット済みのソースから作ります。次の変更をコミットするか、元に戻してから"
                "実行してください。\nThe broker is built from committed sources. Commit or undo these changes first."
                + files)
    if reason in ("broker_entry_install_json_invalid", "broker_entry_install_root_invalid") and "path" in detail:
        return ("持ち主が違うか、ほかのユーザーが書き込めるため、使えません: " + detail["path"]
                + "\nls -l で確かめ、自分のファイルなら chmod go-w で書き込みの許可を外してください。"
                "\nIt belongs to another user or others can write to it. If it is yours, use chmod go-w.")
    if reason == "broker_entry_install_toolchain_unavailable":
        return ("Rust のツールチェーンを起動できません: " + shlex.join(detail["argv"])
                + "\nbash scripts/cargo_check.sh で、足りないものを確かめてください。"
                "\nRust does not start. bash scripts/cargo_check.sh says what is missing.")
    if reason == "broker_entry_install_build_failed":
        return ("broker のビルドに失敗しました。上に出ている cargo のエラーを確かめてください。"
                "\nThe broker did not build. See the cargo error above.")
    return None


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise Blocked("broker_entry_install_json_invalid", {"duplicate": key})
        result[key] = value
    return result


def read_json(path):
    metadata = path.lstat()
    # Git gives tracked files the group write bit under umask 002, the default
    # where every user has a group of their own. It protects nothing here: who
    # could use it on this file could use it on this script. The contract's
    # content is checked against HEAD.
    if (not stat.S_ISREG(metadata.st_mode) or metadata.st_size > MAX_JSON
            or metadata.st_uid != os.geteuid() or stat.S_IMODE(metadata.st_mode) & 0o002):
        raise Blocked("broker_entry_install_json_invalid", {"path": str(path)})
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def sha256_label(payload):
    return "sha256:" + hashlib.sha256(payload).hexdigest()


def file_identity(metadata):
    """The identity of the installed binary across hashing.  Reading it may
    move st_atime, so access time is not part of the identity."""
    return (metadata.st_dev, metadata.st_ino, metadata.st_mode, metadata.st_uid,
            metadata.st_nlink, metadata.st_size, metadata.st_mtime_ns, metadata.st_ctime_ns)


def hash_file(path):
    digest = hashlib.sha256()
    with open(path, "rb", buffering=0) as handle:
        while True:
            chunk = handle.read(1 << 20)
            if not chunk:
                return "sha256:" + digest.hexdigest()
            digest.update(chunk)


class Checkout:
    def __init__(self, root):
        self.root = root
        self.contract = read_json(root / CONTRACT_PATH)
        contract = self.contract
        if (contract.get("schema") != "kagiroi.build_broker.entry_contract.v1"
                or any(contract.get(key) is not False for key in FALSE_FLAGS)):
            raise Blocked("broker_entry_install_contract_invalid")
        for key in ("entry", "lock", "install_root"):
            value = Path(contract[key])
            if value.is_absolute() or ".." in value.parts:
                raise Blocked("broker_entry_install_contract_invalid", {"field": key})
        policy = read_json(root / POLICY_PATH)
        runtime = policy["preexec"]["os_owned_runtime"]
        selected = runtime["platforms"].get(platform.system())
        if selected is None:
            raise Blocked(runtime["blocking_reason"], {"system": platform.system()})
        self.git_program = selected["git"]
        helper = os.lstat(self.git_program)
        if (helper.st_uid != runtime["owner_uid"] or not stat.S_ISREG(helper.st_mode)
                or helper.st_mode & runtime["forbidden_mode_bits"]):
            raise Blocked(runtime["blocking_reason"], {"git": self.git_program})
        self.git_env = dict(policy["environment"]["helper_git_environment"])
        self.git_config = list(policy["environment"]["helper_git_config_overrides"])

    def git(self, *args):
        argv = [self.git_program]
        for item in self.git_config:
            argv += ["-c", item]
        result = subprocess.run(argv + list(args), cwd=self.root, env=self.git_env,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.DEVNULL, check=False)
        if result.returncode != 0:
            raise Blocked("broker_entry_install_git_failed", {"args": list(args[:2])})
        return result.stdout

    def source(self):
        inputs = self.contract["source_inputs"]
        status = self.git("status", "--porcelain=v1", "-z", "--untracked-files=all",
                          "--ignored=no", "--", *inputs)
        if status:
            raise Blocked("broker_entry_install_inputs_dirty",
                          {"status": status.decode("utf-8", "replace").split("\0")[:20]})
        listing = self.git("ls-tree", "-z", "HEAD", "--", *inputs)
        listed = [row.split(b"\t", 1)[1].decode() for row in listing.split(b"\0") if row]
        if sorted(listed) != sorted(inputs) or len(listed) != len(inputs):
            raise Blocked("broker_entry_install_inputs_untracked",
                          {"listed": listed, "inputs": inputs})
        head = self.git("rev-parse", "--verify", "HEAD^{commit}").decode().strip()
        return {"head": head, "inputs": inputs, "ls_tree_sha256": sha256_label(listing)}


PROFILE_KEYS = {"opt-level", "debug", "split-debuginfo", "strip", "debug-assertions",
                "overflow-checks", "lto", "panic", "incremental", "codegen-units", "rpath"}
PACKAGE_FORBIDDEN = {"lto", "panic", "rpath"}
# The rustc wrapper variables (tools/kagiroi_broker/src/compiler_wrapper.rs).
COMPILER_WRAPPER_ENV = ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                        "CARGO_BUILD_RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER")


def build_profile(contract):
    value = contract.get("build_profile")
    if (not isinstance(value, dict)
            or set(value) != {"name", "inherits", "settings", "package_overrides", "rustflags"}
            or value["name"] != "broker-entry" or value["inherits"] != "release"
            or value["rustflags"] != []):
        raise Blocked("broker_entry_install_profile_invalid")
    settings = value["settings"]
    if (not isinstance(settings, dict) or set(settings) != PROFILE_KEYS
            or settings["panic"] != "abort" or settings["lto"] != "off"
            or type(settings["debug"]) is not int or settings["debug"] != 0 or settings["strip"] != "none"
            or settings["split-debuginfo"] != "off"
            or any(settings[key] is not False for key in
                   ("debug-assertions", "overflow-checks", "incremental", "rpath"))
            or type(settings["opt-level"]) is not int or settings["opt-level"] not in range(4)
            or type(settings["codegen-units"]) is not int
            or not 1 <= settings["codegen-units"] <= 256
            or value["package_overrides"] != {"sha2@0.10.8": {"opt-level": 3}}):
        raise Blocked("broker_entry_install_profile_invalid")
    return value


def host_target(rustc):
    hosts = [line[6:] for line in rustc.splitlines() if line.startswith("host: ")]
    if (len(hosts) != 1 or not hosts[0] or len(hosts[0]) > 128
            or any(c not in "abcdefghijklmnopqrstuvwxyz0123456789_-" for c in hosts[0])):
        raise Blocked("broker_entry_install_native_target_unavailable")
    return hosts[0]


def profile_argv(contract, profile, target):
    argv = ["install", "--path", "tools/" + contract["package"], "--locked",
            "--profile", profile["name"], "--target", target, "--target-dir", "out/cargo",
            "--features", ",".join(contract["features"]), "--bin", contract["binary"],
            "--root", contract["install_root"], "--force"]
    def setting(prefix, key, value):
        argv.extend(["--config", prefix + "." + key + "=" + json.dumps(value, separators=(",", ":"))])
    prefix = "profile." + profile["name"]
    for key, value in sorted(profile["settings"].items()):
        setting(prefix, key, value)
    # A package-specific config takes priority over the general profile. Pin
    # the broker's fields there too, rather than trusting an ambient config.
    for key, value in sorted(profile["settings"].items()):
        if key not in PACKAGE_FORBIDDEN:
            setting(prefix + ".package." + contract["package"], key, value)
    for package, settings in sorted(profile["package_overrides"].items()):
        for key, value in sorted(settings.items()):
            setting(prefix + ".package." + json.dumps(package), key, value)
    return argv


def profile_environment(target):
    environment = dict(os.environ)
    conflicting = [name for name, value in environment.items() if value and
                   (name == "RUSTFLAGS" or name.endswith("_RUSTFLAGS")
                    or name.startswith("CARGO_PROFILE_BROKER_ENTRY_")
                    or (name == "CARGO_BUILD_TARGET" and value != target))]
    if conflicting:
        # Names only: never print values from the caller's environment.
        raise Blocked("broker_entry_install_profile_override", {"keys": sorted(conflicting)})
    # Like the broker itself, the bootstrap refuses an ambient compiler wrapper
    # before the build.
    wrappers = [name for name in COMPILER_WRAPPER_ENV if environment.get(name)]
    if wrappers:
        raise Blocked("broker_entry_install_compiler_wrapper_override", {"keys": wrappers})
    # Do not erase Cargo config flags. The actual compiler fingerprint is
    # checked after install and must equal the contract before lock publication.
    return environment


def verify_compiler_flags(root, target, profile, installed_digest, installed_size):
    target_root = root / "out/cargo"
    if target_root.resolve() != target_root:
        raise Blocked("broker_entry_install_target_directory_invalid")
    directory = target_root / target / profile["name"]
    fingerprint_root = directory / ".fingerprint"
    new_units = directory / "build/kagiroi_broker"
    if any(path.resolve() != path for path in (fingerprint_root, new_units)):
        raise Blocked("broker_entry_install_compiler_fingerprint_invalid")
    candidates = [
        (path, directory / "deps" / path.parent.name)
        for path in sorted(fingerprint_root.glob("kagiroi_broker-*/bin-kagiroi-broker.json"))
    ]
    for path in sorted(new_units.glob("*/fingerprint/bin-kagiroi-broker.json")):
        unit = path.parent.parent
        if len(unit.name) == 16 and all(c in "0123456789abcdef" for c in unit.name):
            candidates.append((path, unit / "out/kagiroi_broker"))
    if not candidates or len(candidates) > 64:
        raise Blocked("broker_entry_install_compiler_fingerprint_unavailable")
    matched = []
    for path, executable in candidates:
        if path.resolve() != path or executable.resolve() != executable:
            raise Blocked("broker_entry_install_compiler_fingerprint_invalid")
        if not executable.exists():
            continue
        before = executable.lstat()
        if not stat.S_ISREG(before.st_mode) or before.st_size > 512 * 1024 * 1024:
            raise Blocked("broker_entry_install_compiler_artifact_invalid")
        if before.st_size != installed_size:
            continue
        digest = hash_file(executable)
        if file_identity(executable.lstat()) != file_identity(before):
            raise Blocked("broker_entry_install_compiler_artifact_changed")
        if digest != installed_digest:
            continue
        metadata = path.lstat()
        value = read_json(path)
        if metadata.st_nlink != 1 or file_identity(path.lstat()) != file_identity(metadata):
            raise Blocked("broker_entry_install_compiler_fingerprint_changed")
        if json.loads(value.get("features", "null")) != ["standard-entry"]:
            raise Blocked("broker_entry_install_compiler_features_mismatch")
        if value.get("rustflags") != profile["rustflags"]:
            # Config-derived flags are preserved in the failed build, never
            # silently removed to make a faster accepted binary.
            raise Blocked("broker_entry_install_rustflags_mismatch",
                          {"fingerprint": str(path), "values_persisted": False})
        fingerprint_digest = hash_file(path)
        if file_identity(path.lstat()) != file_identity(metadata):
            raise Blocked("broker_entry_install_compiler_fingerprint_changed")
        matched.append({"path": str(path), "sha256": fingerprint_digest,
                        "executable_sha256": digest, "rustflags": value["rustflags"]})
    if not matched:
        raise Blocked("broker_entry_install_compiler_fingerprint_unavailable")
    return matched


def tool_output(root, *argv):
    try:
        result = subprocess.run(list(argv), cwd=root, stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, check=False)
    except OSError as error:
        raise Blocked("broker_entry_install_toolchain_unavailable",
                      {"argv": list(argv), "error": type(error).__name__}) from error
    if result.returncode != 0:
        raise Blocked("broker_entry_install_toolchain_unavailable", {"argv": list(argv)})
    return result.stdout.decode("utf-8", "replace").strip()


def private_install_root(path):
    if path.is_symlink():
        raise Blocked("broker_entry_install_root_invalid", {"path": str(path)})
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    metadata = path.lstat()
    if (not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.geteuid()
            or stat.S_IMODE(metadata.st_mode) & 0o022):
        raise Blocked("broker_entry_install_root_invalid", {"path": str(path)})


def publish_lock(path, value):
    payload = (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()
    temporary = path.with_name("." + path.name + "." + secrets.token_hex(8) + ".tmp")
    fd = os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        try:
            remaining = memoryview(payload)
            while remaining:
                written = os.write(fd, remaining)
                if written == 0:
                    raise OSError(errno.EIO, "no progress writing the broker entry lock")
                remaining = remaining[written:]
            os.fsync(fd)
        finally:
            os.close(fd)
        os.replace(temporary, path)
    except BaseException:
        # Only clean up a temporary file we actually created. O_EXCL failures
        # above must never remove an existing writer's file.
        temporary.unlink(missing_ok=True)
        raise
    directory = os.open(path.parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


def install(root, cargo):
    install_started = time.monotonic()
    checkout = Checkout(root)
    contract = checkout.contract
    profile = build_profile(contract)
    before = checkout.source()
    source_precheck_ms = round((time.monotonic() - install_started) * 1000)
    install_root = root / contract["install_root"]
    private_install_root(install_root)
    if (root / "out/cargo").resolve() != root / "out/cargo":
        raise Blocked("broker_entry_install_target_directory_invalid")
    toolchain_started = time.monotonic()
    toolchain = {"cargo": tool_output(root, cargo, "-V"),
                 "rustc": tool_output(root, "rustc", "-vV")}
    target = host_target(toolchain["rustc"])
    environment = profile_environment(target)
    argv = [cargo] + profile_argv(contract, profile, target)
    toolchain_ms = round((time.monotonic() - toolchain_started) * 1000)
    started = time.monotonic()
    result = subprocess.run(argv, cwd=root, stdin=subprocess.DEVNULL,
                            stdout=sys.stderr, stderr=sys.stderr, env=environment, check=False)
    cargo_install_ms = round((time.monotonic() - started) * 1000)
    if result.returncode != 0:
        raise Blocked("broker_entry_install_build_failed", {"exit_code": result.returncode})
    postcheck_started = time.monotonic()
    if checkout.source() != before:
        raise Blocked("broker_entry_install_inputs_changed")
    source_postcheck_ms = round((time.monotonic() - postcheck_started) * 1000)
    entry = root / contract["entry"]
    metadata = entry.lstat()
    if stat.S_ISREG(metadata.st_mode) and stat.S_IMODE(metadata.st_mode) & 0o022:
        # Cargo installs a copy of what it built, so a binary built under
        # another umask before keeps the write bits of that build.
        os.chmod(entry, stat.S_IMODE(metadata.st_mode) & ~0o022)
        metadata = entry.lstat()
    if (not stat.S_ISREG(metadata.st_mode) or metadata.st_uid != os.geteuid()
            or stat.S_IMODE(metadata.st_mode) & 0o022):
        raise Blocked("broker_entry_install_binary_invalid", {"entry": str(entry)})
    digest = hash_file(entry)
    if file_identity(entry.lstat()) != file_identity(metadata):
        raise Blocked("broker_entry_install_binary_changed")
    compiler_fingerprints = verify_compiler_flags(root, target, profile, digest, metadata.st_size)
    lock = {
        "schema": contract["lock_schema"],
        "contract": contract["lock_contract"],
        "role": "diagnostic_fallback",
        **FALSE_FLAGS,
        "checkout_root": str(root),
        "entry": contract["entry"],
        "binary_sha256": digest,
        "binary_size": metadata.st_size,
        "source": before,
        "toolchain": toolchain,
        "build": {"argv": argv[1:], "features": contract["features"], "profile": profile["name"],
                  "profile_contract": profile,
                  "profile_contract_sha256": sha256_label(json.dumps(profile, sort_keys=True, separators=(",", ":")).encode()),
                  "target": target, "rustflags": profile["rustflags"]},
    }
    lock_path = root / contract["lock"]
    publish_lock(lock_path, lock)
    smoke = subprocess.run([str(entry), "--print-source-generation"], cwd=root,
                           env={"PATH": "/usr/bin:/bin", "HOME": os.environ.get("HOME", "/var/empty"),
                                "LC_ALL": "C"},
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                           stderr=subprocess.DEVNULL, check=False)
    try:
        generation = json.loads(smoke.stdout)
    except ValueError:
        generation = None
    if (smoke.returncode != 0 or not isinstance(generation, dict)
            or generation.get("schema") != "kagiroi.build_source_generation.v1"):
        raise Blocked("broker_entry_install_smoke_failed",
                      {"exit_code": smoke.returncode,
                       "stdout": smoke.stdout[:4096].decode("utf-8", "replace")})
    return {
        "schema": REPORT_SCHEMA, "status": "installed", "blocked": False,
        "blocking_reason": "not_applicable", "role": "diagnostic_fallback", **FALSE_FLAGS,
        "entry": contract["entry"], "lock": contract["lock"], "binary_sha256": digest,
        "head": before["head"], "ls_tree_sha256": before["ls_tree_sha256"],
        "build_seconds": round(time.monotonic() - started, 3),
        "build_profile": lock["build"],
        "compiler_fingerprints": compiler_fingerprints,
        "phases_ms": {"source_precheck": source_precheck_ms, "toolchain": toolchain_ms,
                      "cargo_install": cargo_install_ms, "source_postcheck": source_postcheck_ms,
                      "hash_lock_smoke": round((time.monotonic() - postcheck_started) * 1000) - source_postcheck_ms,
                      "total": round((time.monotonic() - install_started) * 1000)},
        "smoke_source_generation": generation.get("digest"),
    }


def main(argv=None):
    args = list(sys.argv[1:] if argv is None else argv)
    cargo = "cargo"
    if args[:1] == ["--cargo"] and len(args) == 2:
        cargo = args[1]
    elif args:
        sys.stderr.write("usage: python3 -I -S scripts/kagiroi_broker_install.py [--cargo PATH]\n")
        return 64
    # What this builds is not for the group to write, whatever the caller's umask.
    os.umask(os.umask(0o022) | 0o022)
    root = Path(__file__).resolve().parent.parent
    try:
        if Path.cwd().resolve() != root or not (root / ".git").exists():
            raise Blocked("broker_entry_install_cwd_invalid", {"root": str(root)})
        report = install(root, cargo)
        code = 0
    except Blocked as error:
        report = {"schema": REPORT_SCHEMA, "status": "awaiting_review", "blocked": True,
                  "blocking_reason": error.reason, "detail": error.detail,
                  "role": "diagnostic_fallback", **FALSE_FLAGS}
        code = 78
    except (OSError, KeyError, TypeError, ValueError) as error:
        report = {"schema": REPORT_SCHEMA, "status": "awaiting_review", "blocked": True,
                  "blocking_reason": "broker_entry_install_failed",
                  "detail": {"error": type(error).__name__},
                  "role": "diagnostic_fallback", **FALSE_FLAGS}
        code = 78
    sys.stdout.write(json.dumps(report, sort_keys=True) + "\n")
    sys.stdout.flush()
    advice = explain(report["blocking_reason"], report.get("detail") or {})
    if advice:
        sys.stderr.write(advice + "\n")
    return code


if __name__ == "__main__":
    raise SystemExit(main())
