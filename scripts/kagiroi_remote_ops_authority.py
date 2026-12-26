#!/usr/bin/env python3
"""Fail-closed RemoteOps secret-file authority for BuildFlightBrokerV1.

The external reference and original argv arrive over a NUL-delimited control
stream.  Raw token bytes never cross stdout, argv, or an environment boundary.
"""

from __future__ import annotations

import hashlib
import hmac
import array
import ctypes
import json
import os
import fcntl
import re
import select
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time


CONTRACT = "remoteops.secret_file_authority.v1"
PROJECTION_CONTRACT = "remoteops.secret_fd_projection.v1"
REFERENCE_KEY = "KAGIROI_REMOTE_OPS_TOKEN_FILE"
AUTHORITY_FD = 7
MAX_CONTROL_BYTES = 16 * 1024 * 1024
LOWER_HEX_64 = re.compile(r"[0-9a-f]{64}")
CANONICAL_SHA256 = re.compile(r"sha256:[0-9a-f]{64}")
CANONICAL_HMAC_SHA256 = re.compile(r"hmac-sha256:[0-9a-f]{64}")
EXACT_CONSUMER_ABORT_REASONS = frozenset(
    {
        "fd_count_invalid",
        "challenge_invalid",
        "fd_metadata_invalid",
        "source_changed",
        "pre_exec_failure",
        "exec_transition_failed",
    }
)
EXACT_CONSUMER_REJECT_REASONS = frozenset(
    {
        "remote_ops_exact_consumer_peer_invalid",
        "remote_ops_exact_consumer_request_invalid",
        "remote_ops_exact_consumer_source_invalid",
    }
)
EXACT_CONSUMER_CANCEL_REASONS = frozenset(
    {"launcher_failed_before_request", "broker_cancelled"}
)
EXACT_CONSUMER_LAUNCHER_REASONS = frozenset(
    {
        "control_invalid",
        "authority_slot_reservation_failed",
        "authority_slot_reservation_invalid",
        "input_identity_invalid",
        "broker_identity_invalid",
        "tool_identity_invalid",
        "consumer_identity_invalid",
        "authority_free_build_failed",
        "authority_free_metadata_failed",
        "consumer_metadata_invalid",
        "source_changed",
        "tool_identity_changed",
        "fd_count_invalid",
        "challenge_invalid",
        "fd_metadata_invalid",
        "pre_exec_failure",
        "exec_transition_failed",
        "remote_ops_exact_consumer_peer_invalid",
        "remote_ops_exact_consumer_request_invalid",
        "remote_ops_exact_consumer_source_invalid",
        "one_shot_replay_accepted",
        "one_shot_replay_inconclusive",
        "launcher_internal_invalid",
    }
)
EXACT_CONSUMER_LAUNCHER_PHASES = frozenset(
    {
        "control",
        "input_validation",
        "identity_validation",
        "build",
        "source_fence",
        "connect",
        "request_send",
        "grant_receive",
        "server_reject",
        "fd_count",
        "challenge",
        "fd_metadata",
        "source",
        "pre_exec",
        "exec_transition",
        "ack_send",
        "replay_probe",
        "consumer_exit",
    }
)
LAUNCHER_SIDECAR_KEYS = frozenset(
    {
        "schema",
        "status",
        "blocking_reason",
        "phase",
        "origin",
        "source_generation",
        "semantic_env_digest",
        "invocation_digest",
        "authority_id",
        "consumer",
        "executable_digest",
        "request_pid",
        "exec_pid",
        "launcher_exit_code",
        "consumer_exit_code",
        "ack_sent",
        "abort_sent",
        "one_shot_replay",
        "acceptance_eligible",
        "release_proof",
    }
)
EXACT_CONSUMER_REPLAY_RESULTS = frozenset(
    {
        "not_requested",
        "same_rejected",
        "modified_rejected",
        "late_rejected",
    }
)


class AuthorityRejected(Exception):
    def __init__(self, reason: str, exit_code: int = 77) -> None:
        super().__init__(reason)
        self.reason = reason
        self.exit_code = exit_code


def _zero(value: bytearray) -> None:
    for index in range(len(value)):
        value[index] = 0


def _is_lower_hex_64(value: str) -> bool:
    return LOWER_HEX_64.fullmatch(value) is not None


def _is_canonical_sha256(value: str) -> bool:
    return CANONICAL_SHA256.fullmatch(value) is not None


def _is_canonical_hmac_sha256(value: str) -> bool:
    return CANONICAL_HMAC_SHA256.fullmatch(value) is not None


def _read_mutable(descriptor: int, capacity: int) -> bytearray:
    """Read into one preallocated mutable buffer without immutable chunks."""
    payload = bytearray(capacity)
    view = memoryview(payload)
    used = 0
    try:
        while used < capacity:
            count = os.readv(descriptor, [view[used:]])
            if count == 0:
                break
            used += count
    finally:
        view.release()
    del payload[used:]
    return payload


def _read_control_fields() -> list[bytes]:
    payload = bytearray()
    try:
        while len(payload) <= MAX_CONTROL_BYTES:
            chunk = os.read(3, min(64 * 1024, MAX_CONTROL_BYTES + 1 - len(payload)))
            if not chunk:
                break
            payload.extend(chunk)
        if len(payload) > MAX_CONTROL_BYTES or not payload or payload[-1] != 0:
            raise SystemExit(74)
        return bytes(payload[:-1]).split(b"\0")
    finally:
        _zero(payload)
        try:
            os.close(3)
        except OSError:
            pass


def _identity(metadata: os.stat_result) -> tuple[int, ...]:
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_size,
        metadata.st_mtime_ns,
        metadata.st_ctime_ns,
        metadata.st_uid,
        stat.S_IMODE(metadata.st_mode),
    )


def _authority_slot_identity(metadata: os.stat_result) -> tuple[int, ...]:
    """Stable identity for the /dev/null reservation (timestamps may move)."""
    return (
        metadata.st_dev,
        metadata.st_ino,
        metadata.st_rdev,
        stat.S_IFMT(metadata.st_mode),
    )


def _read_identity_key(path: str) -> bytearray:
    try:
        before = os.lstat(path)
        if (
            stat.S_ISLNK(before.st_mode)
            or not stat.S_ISREG(before.st_mode)
            or before.st_uid != os.geteuid()
            or stat.S_IMODE(before.st_mode) != 0o600
        ):
            raise SystemExit(74)
        descriptor = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
        try:
            opened = os.fstat(descriptor)
            key = _read_mutable(descriptor, 33)
            closed = os.fstat(descriptor)
        finally:
            os.close(descriptor)
        if _identity(before) != _identity(opened) or _identity(opened) != _identity(closed):
            _zero(key)
            raise SystemExit(74)
        if len(key) != 32:
            _zero(key)
            raise SystemExit(74)
        return key
    except OSError as error:
        raise SystemExit(74) from error


def _canonical_token(payload: bytearray) -> memoryview:
    if len(payload) == 32:
        token = memoryview(payload)
    elif len(payload) == 33 and payload[-1:] == b"\n":
        token = memoryview(payload)[:32]
    elif len(payload) == 34 and payload[-2:] == b"\r\n":
        token = memoryview(payload)[:32]
    else:
        raise AuthorityRejected("remote_ops_token_file_payload_invalid")
    if any(byte not in b"0123456789abcdef" for byte in token):
        raise AuthorityRejected("remote_ops_token_file_payload_invalid")
    # Syntactically valid zero material is predictable and therefore carries no
    # usable authority.  Reject it before deriving a semantic flight identity.
    if all(byte == ord("0") for byte in token):
        raise AuthorityRejected("remote_ops_token_file_predictable_authority")
    return token


def _read_token(reference: str, *, initial_pause: bool = False) -> bytearray:
    if (
        not reference
        or not os.path.isabs(reference)
        or reference.startswith("//")
        or os.path.normpath(reference) != reference
    ):
        raise AuthorityRejected("remote_ops_token_file_must_be_absolute")
    parent, basename = os.path.split(reference)
    if not parent or basename in ("", ".", ".."):
        raise AuthorityRejected("remote_ops_token_file_must_be_absolute")

    parent_descriptor: int | None = None
    descriptor: int | None = None
    payload = bytearray()
    try:
        directory_flags = (
            os.O_RDONLY
            | getattr(os, "O_DIRECTORY", 0)
            | getattr(os, "O_NOFOLLOW", 0)
        )
        parent_descriptor = os.open("/", directory_flags)
        for component in (item for item in parent.split(os.sep) if item):
            try:
                next_descriptor = os.open(
                    component, directory_flags, dir_fd=parent_descriptor
                )
            except OSError as error:
                raise AuthorityRejected(
                    "remote_ops_token_file_parent_not_rooted_directory"
                ) from error
            opened_parent = os.fstat(next_descriptor)
            if not stat.S_ISDIR(opened_parent.st_mode):
                os.close(next_descriptor)
                raise AuthorityRejected(
                    "remote_ops_token_file_parent_not_rooted_directory"
                )
            os.close(parent_descriptor)
            parent_descriptor = next_descriptor

        try:
            before = os.stat(basename, dir_fd=parent_descriptor, follow_symlinks=False)
        except FileNotFoundError as error:
            raise AuthorityRejected("remote_ops_token_file_missing") from error
        if stat.S_ISLNK(before.st_mode):
            raise AuthorityRejected("remote_ops_token_file_symlink_forbidden")
        if not stat.S_ISREG(before.st_mode):
            raise AuthorityRejected("remote_ops_token_file_not_regular")
        if before.st_uid != os.geteuid():
            raise AuthorityRejected("remote_ops_token_file_wrong_owner")
        if stat.S_IMODE(before.st_mode) != 0o600:
            raise AuthorityRejected("remote_ops_token_file_mode_not_0600")
        if before.st_size > 64:
            raise AuthorityRejected("remote_ops_token_file_oversized")

        if initial_pause and os.environ.get("KAGIROI_BUILD_BROKER_TEST_FAKE") == "1":
            _test_marker_and_pause(
                "KAGIROI_BUILD_BROKER_TEST_AUTH_READ_OPEN_MARKER",
                "KAGIROI_BUILD_BROKER_TEST_AUTH_READ_PAUSE_MS",
            )

        descriptor = os.open(
            basename,
            os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0),
            dir_fd=parent_descriptor,
        )
        opened = os.fstat(descriptor)
        if not stat.S_ISREG(opened.st_mode) or _identity(opened) != _identity(before):
            raise AuthorityRejected("remote_ops_token_file_changed_during_validation")
        payload = _read_mutable(descriptor, 65)
        if len(payload) > 64:
            raise AuthorityRejected("remote_ops_token_file_oversized")
        closed = os.fstat(descriptor)
        if _identity(closed) != _identity(opened):
            raise AuthorityRejected("remote_ops_token_file_changed_during_validation")
        token = _canonical_token(payload)
        result = bytearray(token)
        token.release()
        return result
    except AuthorityRejected:
        raise
    except FileNotFoundError as error:
        raise AuthorityRejected("remote_ops_token_file_missing") from error
    except OSError as error:
        raise AuthorityRejected("remote_ops_token_file_validation_failed") from error
    finally:
        _zero(payload)
        if descriptor is not None:
            os.close(descriptor)
        if parent_descriptor is not None:
            os.close(parent_descriptor)


def _seed(key: bytearray, source_generation: str, token: bytearray) -> str:
    digest = hmac.new(key, digestmod=hashlib.sha256)
    digest.update(b"remoteops.secret_file_authority.v1.validation\0")
    digest.update(source_generation.encode("ascii"))
    digest.update(b"\0")
    digest.update(token)
    return digest.hexdigest()


def _observation(*, present: bool, valid: bool, reason: str, seed: str = "") -> dict:
    return {
        "schema": "kagiroi.remoteops_secret_file_observation.v1",
        "contract": CONTRACT,
        "reference_key": REFERENCE_KEY,
        "present": present,
        "valid": valid,
        "blocking_reason": reason,
        "identity_seed": seed,
        "raw_secret_present": False,
        "token_path_persisted": False,
        "content_sha256_persisted": False,
        "acceptance_eligible": False,
        "release_proof": False,
    }


def _test_marker_and_pause(marker_key: str, pause_key: str) -> None:
    marker = os.environ.get(marker_key)
    if marker:
        try:
            descriptor = os.open(marker, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            os.close(descriptor)
        except FileExistsError:
            pass
    try:
        pause_ms = max(0, min(5000, int(os.environ.get(pause_key, "0"))))
    except ValueError:
        pause_ms = 0
    if pause_ms:
        time.sleep(pause_ms / 1000.0)


def _test_publish_server_state(
    marker_key: str,
    *,
    server_pid: int,
    broker_pid: int,
    result_path: str,
) -> None:
    """Publish a non-secret test oracle without weakening runtime receipts."""
    marker = os.environ.get(marker_key)
    if not marker:
        return
    payload = json.dumps(
        {
            "schema": "kagiroi.remoteops_exact_consumer_test_server.v1",
            "server_pid": server_pid,
            "broker_pid": broker_pid,
            "result_path": result_path,
            "acceptance_eligible": False,
            "release_proof": False,
        },
        sort_keys=True,
        separators=(",", ":"),
    ).encode("utf-8") + b"\n"
    descriptor = os.open(marker, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    try:
        offset = 0
        while offset < len(payload):
            offset += os.write(descriptor, payload[offset:])
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def observe(key_path: str, source_generation: str) -> int:
    fields = _read_control_fields()
    if len(fields) != 2 or fields[0] not in (b"true", b"false"):
        return 74
    present = fields[0] == b"true"
    if not present:
        print(json.dumps(_observation(present=False, valid=True, reason="not_applicable"), sort_keys=True, separators=(",", ":")))
        return 0
    reference = os.fsdecode(fields[1])
    token = bytearray()
    key = bytearray()
    try:
        token = _read_token(reference, initial_pause=True)
        key = _read_identity_key(key_path)
        seed = _seed(key, source_generation, token)
        value = _observation(present=True, valid=True, reason="not_applicable", seed=seed)
    except AuthorityRejected as error:
        value = _observation(present=True, valid=False, reason=error.reason)
    finally:
        _zero(token)
        _zero(key)
    print(json.dumps(value, sort_keys=True, separators=(",", ":")))
    return 0


def audit_argv(key_path: str, source_generation: str, expected_seed: str) -> int:
    fields = _read_control_fields()
    if len(fields) < 2 or fields[0] not in (b"true", b"false"):
        return 74
    present = fields[0] == b"true"
    reference = fields[1]
    argv = fields[2:]
    token = bytearray()
    key = bytearray()
    forbidden: set[int] = set()
    try:
        if present:
            for index, item in enumerate(argv):
                if reference in item:
                    forbidden.add(index)
            if expected_seed:
                token = _read_token(os.fsdecode(reference))
                key = _read_identity_key(key_path)
                if not hmac.compare_digest(_seed(key, source_generation, token), expected_seed):
                    return 74
                def contains_token_boundary(item: bytes, token_offset: int) -> bool:
                    def fold_hex(byte: int) -> int:
                        return byte + 32 if 65 <= byte <= 70 else byte

                    width = 8
                    if len(item) < width:
                        return False
                    for item_offset in range(len(item) - width + 1):
                        if all(
                            fold_hex(item[item_offset + delta])
                            == token[token_offset + delta]
                            for delta in range(width)
                        ):
                            return True
                    return False

                for index, item in enumerate(argv):
                    if (
                        contains_token_boundary(item, 0)
                        or contains_token_boundary(item, len(token) - 8)
                    ):
                        forbidden.add(index)
        reason = "remote_ops_secret_material_in_command" if forbidden else "not_applicable"
        output = sys.stdout.buffer
        output.write(reason.encode("ascii") + b"\0")
        for index, item in enumerate(argv):
            output.write(
                b"<redacted:remoteops-secret-material>" if index in forbidden else item
            )
            output.write(b"\0")
        output.flush()
        return 0
    except AuthorityRejected:
        return 74
    finally:
        _zero(token)
        _zero(key)


def _clean_child_environment() -> dict[str, str]:
    environment = os.environ.copy()
    for name in (
        REFERENCE_KEY,
        "KAGIROI_REMOTE_OPS_TOKEN",
        "KAGIROI_REMOTE_OPS_FIXED_TOKEN",
        "KAGIROI_REMOTE_OPS_AUTHORITY_FD",
        "KAGIROI_REMOTE_OPS_AUTHORITY_ID",
        "KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT",
        "KAGIROI_BUILD_BROKER_REMOTE_OPS_REFERENCE",
    ):
        environment.pop(name, None)
    return environment


def _open_verified_file(
    path: str,
    expected_digest: str,
    *,
    executable: bool,
) -> tuple[int, tuple[int, ...]]:
    if not path or not os.path.isabs(path) or os.path.normpath(path) != path:
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    before = os.lstat(path)
    if (
        stat.S_ISLNK(before.st_mode)
        or not stat.S_ISREG(before.st_mode)
        or before.st_uid != os.geteuid()
        or before.st_mode & 0o022
        or (executable and not before.st_mode & 0o100)
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    descriptor = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
    try:
        opened = os.fstat(descriptor)
        digest = hashlib.sha256()
        while True:
            chunk = os.read(descriptor, 1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
        closed = os.fstat(descriptor)
        if (
            _identity(before) != _identity(opened)
            or _identity(opened) != _identity(closed)
            or not hmac.compare_digest(digest.hexdigest(), expected_digest)
        ):
            raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
        os.set_inheritable(descriptor, False)
        return descriptor, _identity(opened)
    except BaseException:
        os.close(descriptor)
        raise


def _path_still_matches(path: str, identity: tuple[int, ...]) -> bool:
    try:
        return _identity(os.stat(path, follow_symlinks=False)) == identity
    except OSError:
        return False


def _consumer_capsule_layout(
    authority_root: str,
    expected_basename: str,
) -> tuple[str, str]:
    if (
        not authority_root
        or not os.path.isabs(authority_root)
        or os.path.normpath(authority_root) != authority_root
        or os.path.realpath(authority_root) != authority_root
        or expected_basename not in ("xtask", "mcp-kagiroi-bridge")
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    root_metadata = os.lstat(authority_root)
    if (
        stat.S_ISLNK(root_metadata.st_mode)
        or not stat.S_ISDIR(root_metadata.st_mode)
        or root_metadata.st_uid != os.geteuid()
        or stat.S_IMODE(root_metadata.st_mode) != 0o700
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    capsule_directory = os.path.join(
        authority_root, ".kagiroi-exact-consumer-capsule"
    )
    return capsule_directory, os.path.join(capsule_directory, expected_basename)


def _open_verified_consumer_capsule(
    path: str,
    expected_digest: str,
    authority_root: str,
    expected_basename: str,
) -> tuple[int, tuple[int, ...], tuple[int, ...]]:
    capsule_directory, expected_path = _consumer_capsule_layout(
        authority_root, expected_basename
    )
    if path != expected_path:
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    directory_metadata = os.lstat(capsule_directory)
    if (
        stat.S_ISLNK(directory_metadata.st_mode)
        or not stat.S_ISDIR(directory_metadata.st_mode)
        or directory_metadata.st_uid != os.geteuid()
        or stat.S_IMODE(directory_metadata.st_mode) != 0o700
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    before = os.lstat(path)
    if (
        stat.S_ISLNK(before.st_mode)
        or not stat.S_ISREG(before.st_mode)
        or before.st_uid != os.geteuid()
        or stat.S_IMODE(before.st_mode) != 0o500
        or before.st_nlink != 1
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    descriptor = os.open(
        path,
        os.O_RDONLY
        | getattr(os, "O_NOFOLLOW", 0)
        | getattr(os, "O_CLOEXEC", 0),
    )
    try:
        opened = os.fstat(descriptor)
        digest = hashlib.sha256()
        while True:
            chunk = os.read(descriptor, 1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
        closed = os.fstat(descriptor)
        directory_closed = os.lstat(capsule_directory)
        if (
            _identity(before) != _identity(opened)
            or _identity(opened) != _identity(closed)
            or _identity(directory_metadata) != _identity(directory_closed)
            or not hmac.compare_digest(digest.hexdigest(), expected_digest)
        ):
            raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
        os.set_inheritable(descriptor, False)
        return descriptor, _identity(opened), _identity(directory_metadata)
    except BaseException:
        os.close(descriptor)
        raise


def _consumer_capsule_still_matches(
    path: str,
    file_identity: tuple[int, ...],
    directory_identity: tuple[int, ...],
    authority_root: str,
    expected_basename: str,
) -> bool:
    try:
        capsule_directory, expected_path = _consumer_capsule_layout(
            authority_root, expected_basename
        )
        return (
            path == expected_path
            and _identity(os.lstat(capsule_directory)) == directory_identity
            and _identity(os.lstat(path)) == file_identity
        )
    except (OSError, AuthorityRejected):
        return False


def _create_consumer_capsule(
    source_descriptor: int,
    source_identity: tuple[int, ...],
    expected_digest: str,
    authority_root: str,
    expected_basename: str,
) -> tuple[str, tuple[int, ...], tuple[int, ...]]:
    capsule_directory, capsule_path = _consumer_capsule_layout(
        authority_root, expected_basename
    )
    os.mkdir(capsule_directory, 0o700)
    created_directory = os.lstat(capsule_directory)
    if (
        stat.S_ISLNK(created_directory.st_mode)
        or not stat.S_ISDIR(created_directory.st_mode)
        or created_directory.st_uid != os.geteuid()
        or stat.S_IMODE(created_directory.st_mode) != 0o700
    ):
        raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
    created_directory_identity = _identity(created_directory)
    destination: int | None = None
    created_file_identity: tuple[int, ...] | None = None
    try:
        destination = os.open(
            capsule_path,
            os.O_WRONLY
            | os.O_CREAT
            | os.O_EXCL
            | getattr(os, "O_NOFOLLOW", 0)
            | getattr(os, "O_CLOEXEC", 0),
            0o600,
        )
        created_file_identity = _identity(os.fstat(destination))
        if _identity(os.fstat(source_descriptor)) != source_identity:
            raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
        os.lseek(source_descriptor, 0, os.SEEK_SET)
        digest = hashlib.sha256()
        while True:
            chunk = os.read(source_descriptor, 1024 * 1024)
            if not chunk:
                break
            digest.update(chunk)
            view = memoryview(chunk)
            try:
                written = 0
                while written < len(view):
                    count = os.write(destination, view[written:])
                    if count <= 0:
                        raise AuthorityRejected(
                            "remote_ops_exact_consumer_identity_invalid"
                        )
                    written += count
            finally:
                view.release()
        if (
            _identity(os.fstat(source_descriptor)) != source_identity
            or not hmac.compare_digest(digest.hexdigest(), expected_digest)
        ):
            raise AuthorityRejected("remote_ops_exact_consumer_identity_invalid")
        os.fchmod(destination, 0o500)
        os.fsync(destination)
        completed_destination = destination
        destination = None
        os.close(completed_destination)
        capsule_descriptor, capsule_identity, directory_identity = (
            _open_verified_consumer_capsule(
                capsule_path,
                expected_digest,
                authority_root,
                expected_basename,
            )
        )
        os.close(capsule_descriptor)
        return capsule_path, capsule_identity, directory_identity
    except BaseException:
        if destination is not None:
            os.close(destination)
        if created_file_identity is not None:
            try:
                current_file_identity = _identity(os.lstat(capsule_path))
                if (
                    current_file_identity[0] == created_file_identity[0]
                    and current_file_identity[1] == created_file_identity[1]
                    and current_file_identity[5] == created_file_identity[5]
                ):
                    os.unlink(capsule_path)
            except OSError:
                pass
        try:
            current_directory_identity = _identity(
                os.lstat(capsule_directory)
            )
            if (
                current_directory_identity[0] == created_directory_identity[0]
                and current_directory_identity[1] == created_directory_identity[1]
                and current_directory_identity[5] == created_directory_identity[5]
            ):
                os.rmdir(capsule_directory)
        except OSError:
            pass
        raise


def _source_generation_matches(
    broker_path: str,
    expected_generation: str,
    repo_root: str,
    environment: dict[str, str],
) -> bool:
    try:
        completed = subprocess.run(
            ["/bin/bash", "-p", broker_path, "--print-source-generation"],
            cwd=repo_root,
            env=environment,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            close_fds=True,
            check=False,
            timeout=120,
        )
        if completed.returncode != 0:
            return False
        value = json.loads(completed.stdout)
        return (
            value.get("schema") == "kagiroi.build_source_generation.v1"
            and value.get("algorithm") == "sha256"
            and value.get("digest") == "sha256:" + expected_generation
        )
    except (OSError, subprocess.SubprocessError, ValueError, json.JSONDecodeError):
        return False


def _peer_credentials(connection: socket.socket) -> tuple[int | None, int | None]:
    peer_pid: int | None = None
    peer_uid: int | None = None
    if sys.platform.startswith("linux"):
        try:
            raw = connection.getsockopt(socket.SOL_SOCKET, 17, 12)
            peer_pid, peer_uid, _ = struct.unpack("3i", raw)
        except OSError:
            pass
    else:
        try:
            libc = ctypes.CDLL(None)
            libc.getpeereid.argtypes = [
                ctypes.c_int,
                ctypes.POINTER(ctypes.c_uint),
                ctypes.POINTER(ctypes.c_uint),
            ]
            libc.getpeereid.restype = ctypes.c_int
            uid = ctypes.c_uint()
            gid = ctypes.c_uint()
            if libc.getpeereid(connection.fileno(), ctypes.byref(uid), ctypes.byref(gid)) == 0:
                peer_uid = int(uid.value)
        except (AttributeError, OSError):
            pass
        if sys.platform == "darwin":
            try:
                peer_pid = struct.unpack("i", connection.getsockopt(0, 2, 4))[0]
            except OSError:
                pass
    return peer_pid, peer_uid


def _recv_exact(connection: socket.socket, count: int) -> bytes:
    payload = bytearray()
    try:
        while len(payload) < count:
            chunk = connection.recv(count - len(payload))
            if not chunk:
                raise AuthorityRejected("remote_ops_exact_consumer_message_invalid")
            payload.extend(chunk)
        return bytes(payload)
    finally:
        _zero(payload)


def _encode_frame(value: dict, limit: int) -> bytes:
    payload = json.dumps(
        value, sort_keys=True, separators=(",", ":")
    ).encode("utf-8")
    if not payload or len(payload) > limit:
        raise AuthorityRejected("remote_ops_exact_consumer_message_invalid")
    return struct.pack("!I", len(payload)) + payload


def _recv_json(connection: socket.socket, limit: int) -> dict:
    length = struct.unpack("!I", _recv_exact(connection, 4))[0]
    if length <= 0 or length > limit:
        raise AuthorityRejected("remote_ops_exact_consumer_message_invalid")
    value = json.loads(_recv_exact(connection, length))
    if not isinstance(value, dict):
        raise AuthorityRejected("remote_ops_exact_consumer_message_invalid")
    return value


def _recv_json_with_fds(
    connection: socket.socket, limit: int
) -> tuple[dict, list[int]]:
    descriptors: list[int] = []
    succeeded = False
    try:
        data, ancillary, flags, _ = connection.recvmsg(
            limit + 4, socket.CMSG_SPACE(array.array("i", [0]).itemsize)
        )
        if flags & getattr(socket, "MSG_CTRUNC", 0):
            raise AuthorityRejected("fd_count_invalid")
        if flags & getattr(socket, "MSG_TRUNC", 0):
            raise AuthorityRejected("challenge_invalid")
        for level, kind, descriptor_data in ancillary:
            if level != socket.SOL_SOCKET or kind != socket.SCM_RIGHTS:
                raise AuthorityRejected("fd_count_invalid")
            values = array.array("i")
            if not descriptor_data or len(descriptor_data) % values.itemsize:
                raise AuthorityRejected("fd_count_invalid")
            values.frombytes(
                descriptor_data
            )
            descriptors.extend(values.tolist())
        for descriptor in descriptors:
            os.set_inheritable(descriptor, False)
        if len(data) < 4:
            data += _recv_exact(connection, 4 - len(data))
        length = struct.unpack("!I", data[:4])[0]
        if length <= 0 or length > limit:
            raise AuthorityRejected("challenge_invalid")
        payload = data[4:]
        if len(payload) < length:
            payload += _recv_exact(connection, length - len(payload))
        if len(payload) != length:
            raise AuthorityRejected("challenge_invalid")
        value = json.loads(payload)
        if not isinstance(value, dict):
            raise AuthorityRejected("challenge_invalid")
        succeeded = True
        return value, descriptors
    except AuthorityRejected:
        raise
    except (OSError, ValueError, struct.error, json.JSONDecodeError) as error:
        raise AuthorityRejected("challenge_invalid") from error
    finally:
        if not succeeded:
            for descriptor in descriptors:
                try:
                    os.close(descriptor)
                except OSError:
                    pass


def _binding_bytes(
    source_generation: str,
    semantic_env_digest: str,
    invocation_digest: str,
    authority_id: str,
    consumer: str,
    executable_digest: str,
    peer_pid: int,
) -> bytes:
    return b"\0".join(
        (
            b"remoteops.exact_consumer_grant.v1",
            source_generation.encode("ascii"),
            semantic_env_digest.encode("ascii"),
            invocation_digest.encode("ascii"),
            authority_id.encode("ascii"),
            consumer.encode("ascii"),
            executable_digest.encode("ascii"),
            str(peer_pid).encode("ascii"),
        )
    )


def _cancel_binding_bytes(
    source_generation: str,
    semantic_env_digest: str,
    invocation_digest: str,
    authority_id: str,
    consumer: str,
    broker_pid: int,
    server_pid: int,
    cancel_pid: int,
) -> bytes:
    return b"\0".join(
        (
            b"remoteops.exact_consumer_cancel.v1",
            source_generation.encode("ascii"),
            semantic_env_digest.encode("ascii"),
            invocation_digest.encode("ascii"),
            authority_id.encode("ascii"),
            consumer.encode("ascii"),
            str(broker_pid).encode("ascii"),
            str(server_pid).encode("ascii"),
            str(cancel_pid).encode("ascii"),
        )
    )


def _send_authenticated_abort(
    connection: socket.socket,
    ticket: bytearray,
    binding: bytes,
    reason: str,
) -> None:
    if reason not in EXACT_CONSUMER_ABORT_REASONS:
        raise AuthorityRejected("remote_ops_exact_consumer_transport_invalid")
    proof = hmac.new(
        ticket,
        b"abort\0" + binding + reason.encode("ascii"),
        hashlib.sha256,
    ).hexdigest()
    connection.sendall(
        _encode_frame(
            {
                "schema": "remoteops.exact_consumer_abort.v1",
                "reason": reason,
                "abort": proof,
            },
            4096,
        )
    )


def _send_authenticated_reject(
    connection: socket.socket,
    ticket: bytearray,
    binding: bytes,
    reason: str,
) -> None:
    """Return a no-FD rejection only after the request binding is known."""
    if reason not in EXACT_CONSUMER_REJECT_REASONS:
        raise AuthorityRejected("remote_ops_exact_consumer_transport_invalid")
    proof = hmac.new(
        ticket,
        b"reject\0" + binding + reason.encode("ascii"),
        hashlib.sha256,
    ).hexdigest()
    connection.sendall(
        _encode_frame(
            {
                "schema": "remoteops.exact_consumer_reject.v1",
                "reason": reason,
                "reject": proof,
            },
            4096,
        )
    )


def _write_terminal(
    path: str,
    *,
    status: str,
    reason: str,
    projection_state: str,
    identities: dict[str, object],
) -> None:
    parent = os.path.dirname(path)
    descriptor, temporary = tempfile.mkstemp(prefix=".remoteops-grant-result-", dir=parent)
    try:
        os.fchmod(descriptor, 0o600)
        payload = json.dumps(
            {
                "schema": "kagiroi.remoteops_exact_consumer_grant.v1",
                "status": status,
                "blocking_reason": reason,
                "one_shot": True,
                "projection_state": projection_state,
                "terminal": True,
                "identities": identities,
                "acceptance_eligible": False,
                "release_proof": False,
            },
            sort_keys=True,
            separators=(",", ":"),
        ).encode("utf-8") + b"\n"
        offset = 0
        while offset < len(payload):
            offset += os.write(descriptor, payload[offset:])
        os.fsync(descriptor)
        os.close(descriptor)
        descriptor = -1
        # The one-shot server gets exactly one immutable terminal publication.
        # Never replace a result that already exists, even inside its private
        # broker-owned directory.
        os.link(temporary, path, follow_symlinks=False)
        os.unlink(temporary)
        directory = os.open(parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        if descriptor >= 0:
            os.close(descriptor)
        try:
            os.unlink(temporary)
        except FileNotFoundError:
            pass


def _terminal_parent_if_safe(
    socket_path: str, ready_path: str, result_path: str
) -> str:
    paths = (socket_path, ready_path, result_path)
    if any(
        not path
        or not os.path.isabs(path)
        or os.path.normpath(path) != path
        for path in paths
    ):
        raise AuthorityRejected(
            "remote_ops_exact_consumer_terminal_path_invalid", 74
        )
    parent = os.path.dirname(result_path)
    if (
        os.path.dirname(socket_path) != parent
        or os.path.dirname(ready_path) != parent
        or os.path.basename(socket_path) != "grant.sock"
        or os.path.basename(ready_path) != "ready"
        or os.path.basename(result_path) != "result.json"
        or os.path.realpath(parent) != parent
    ):
        raise AuthorityRejected(
            "remote_ops_exact_consumer_terminal_path_invalid", 74
        )
    metadata = os.lstat(parent)
    if (
        stat.S_ISLNK(metadata.st_mode)
        or not stat.S_ISDIR(metadata.st_mode)
        or metadata.st_uid != os.geteuid()
        or stat.S_IMODE(metadata.st_mode) != 0o700
        or any(os.path.lexists(path) for path in paths)
    ):
        raise AuthorityRejected(
            "remote_ops_exact_consumer_terminal_path_invalid", 74
        )
    return parent


def _write_launcher_sidecar(path: str, repo_root: str, value: dict) -> None:
    repo_root = os.path.realpath(repo_root)
    expected_parent = os.path.join(repo_root, "out", "run", "build-singleflight")
    parent = os.path.dirname(path)
    if (
        not path
        or not os.path.isabs(path)
        or os.path.normpath(path) != path
        or parent != expected_parent
        or os.path.realpath(parent) != expected_parent
        or not os.path.basename(path).endswith(".remoteops-launcher.json")
        or os.path.lexists(path)
    ):
        raise AuthorityRejected("launcher_result_path_invalid", 77)
    metadata = os.lstat(parent)
    if (
        stat.S_ISLNK(metadata.st_mode)
        or not stat.S_ISDIR(metadata.st_mode)
        or metadata.st_uid != os.geteuid()
        or metadata.st_mode & 0o022
    ):
        raise AuthorityRejected("launcher_result_path_invalid", 77)
    payload = json.dumps(
        value, sort_keys=True, separators=(",", ":")
    ).encode("utf-8") + b"\n"
    descriptor, temporary = tempfile.mkstemp(
        prefix=".remoteops-launcher-result-", dir=parent
    )
    published = False
    try:
        os.fchmod(descriptor, 0o600)
        offset = 0
        while offset < len(payload):
            offset += os.write(descriptor, payload[offset:])
        os.fsync(descriptor)
        os.close(descriptor)
        descriptor = -1
        os.link(temporary, path, follow_symlinks=False)
        published = True
        os.unlink(temporary)
        directory = os.open(parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        try:
            os.fsync(directory)
        finally:
            os.close(directory)
    finally:
        if descriptor >= 0:
            os.close(descriptor)
        if not published or os.path.exists(temporary):
            try:
                os.unlink(temporary)
            except FileNotFoundError:
                pass


def validate_launcher_sidecar(
    path: str,
    repo_root: str,
    source_generation: str,
    semantic_env_digest: str,
    invocation_digest: str,
    authority_id: str,
    consumer: str,
    command_exit: int,
) -> int:
    """Validate the immutable launcher result before singleflight classifies it."""
    repo_root = os.path.realpath(repo_root)
    expected_parent = os.path.join(repo_root, "out", "run", "build-singleflight")
    parent = os.path.dirname(path)
    if (
        not path
        or not os.path.isabs(path)
        or os.path.normpath(path) != path
        or parent != expected_parent
        or os.path.realpath(parent) != expected_parent
        or not os.path.basename(path).endswith(".remoteops-launcher.json")
        or not 0 <= command_exit <= 255
        or not _is_lower_hex_64(source_generation)
        or not _is_canonical_sha256(semantic_env_digest)
        or not _is_lower_hex_64(invocation_digest)
        or not _is_canonical_hmac_sha256(authority_id)
        or consumer not in {"xtask", "mcp_bridge"}
    ):
        return 1
    try:
        parent_metadata = os.lstat(parent)
        before = os.lstat(path)
        if (
            stat.S_ISLNK(parent_metadata.st_mode)
            or not stat.S_ISDIR(parent_metadata.st_mode)
            or parent_metadata.st_uid != os.geteuid()
            or parent_metadata.st_mode & 0o022
            or stat.S_ISLNK(before.st_mode)
            or not stat.S_ISREG(before.st_mode)
            or before.st_uid != os.geteuid()
            or stat.S_IMODE(before.st_mode) != 0o600
            or before.st_nlink != 1
            or before.st_size < 2
            or before.st_size > 16 * 1024
        ):
            return 1
        descriptor = os.open(path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
        try:
            opened = os.fstat(descriptor)
            payload = _read_mutable(descriptor, 16 * 1024 + 1)
            closed = os.fstat(descriptor)
        finally:
            os.close(descriptor)
        if (
            _identity(before) != _identity(opened)
            or _identity(opened) != _identity(closed)
            or len(payload) != before.st_size
        ):
            _zero(payload)
            return 1

        def reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict:
            result: dict[str, object] = {}
            for key, item in pairs:
                if key in result:
                    raise ValueError("duplicate key")
                result[key] = item
            return result

        try:
            payload_bytes = bytes(payload)
            value = json.loads(
                payload_bytes.decode("utf-8"), object_pairs_hook=reject_duplicate_keys
            )
            canonical = json.dumps(
                value, sort_keys=True, separators=(",", ":")
            ).encode("utf-8") + b"\n"
            digest = hashlib.sha256(payload_bytes).hexdigest()
        finally:
            _zero(payload)
        # Alternate JSON spellings would make the digest an ambiguous identity.
        if payload_bytes != canonical or set(value) != LAUNCHER_SIDECAR_KEYS:
            return 1
        if (
            value.get("schema") != "kagiroi.remoteops_exact_consumer_launcher.v1"
            or value.get("source_generation") != source_generation
            or value.get("semantic_env_digest") != semantic_env_digest
            or value.get("invocation_digest") != invocation_digest
            or value.get("authority_id") != authority_id
            or value.get("consumer") != consumer
            or value.get("phase") not in EXACT_CONSUMER_LAUNCHER_PHASES
            or value.get("acceptance_eligible") is not False
            or value.get("release_proof") is not False
            or type(value.get("request_pid")) is not int
            or value["request_pid"] <= 1
            or type(value.get("exec_pid")) is not int
            or value["exec_pid"] < 0
            or type(value.get("launcher_exit_code")) is not int
            or not 0 <= value["launcher_exit_code"] <= 255
            or type(value.get("ack_sent")) is not bool
            or type(value.get("abort_sent")) is not bool
            or value.get("one_shot_replay")
            not in EXACT_CONSUMER_REPLAY_RESULTS
        ):
            return 1
        executable_digest = value.get("executable_digest")
        if not isinstance(executable_digest, str) or (
            executable_digest != "" and not _is_lower_hex_64(executable_digest)
        ):
            return 1
        origin = value.get("origin")
        if origin == "consumer":
            expected_consumer_reason = (
                "not_applicable"
                if value.get("consumer_exit_code") == 0
                else "consumer_exit_nonzero"
            )
            if (
                value.get("status") != "consumer_exited"
                or value.get("blocking_reason") != expected_consumer_reason
                or value.get("phase") != "consumer_exit"
                or value["launcher_exit_code"] != 0
                or type(value.get("consumer_exit_code")) is not int
                or not -255 <= value["consumer_exit_code"] <= 255
                or value["consumer_exit_code"] % 256 != command_exit
                or value["exec_pid"] <= 1
                or not _is_lower_hex_64(executable_digest)
                or value["ack_sent"] is not True
                or value["abort_sent"] is not False
            ):
                return 1
        elif origin == "launcher":
            if (
                value.get("phase") == "consumer_exit"
                or value["launcher_exit_code"] != command_exit
                or value.get("consumer_exit_code") is not None
                or value["ack_sent"] is not False
            ):
                return 1
            if value.get("phase") == "server_reject":
                if (
                    value.get("status") != "server_rejected"
                    or value.get("blocking_reason")
                    not in EXACT_CONSUMER_REJECT_REASONS
                    or value["exec_pid"] != 0
                    or value["abort_sent"] is not False
                    or not _is_lower_hex_64(executable_digest)
                ):
                    return 1
            elif (
                value.get("status") != "launcher_rejected"
                or value.get("blocking_reason")
                not in EXACT_CONSUMER_LAUNCHER_REASONS
            ):
                return 1
        else:
            return 1
        consumer_exit = value.get("consumer_exit_code")
        print(
            "\t".join(
                (
                    str(origin),
                    str(value["status"]),
                    str(value["blocking_reason"]),
                    str(value["phase"]),
                    digest,
                    executable_digest or "none",
                    str(value["request_pid"]),
                    str(value["exec_pid"]),
                    str(value["launcher_exit_code"]),
                    "null" if consumer_exit is None else str(consumer_exit),
                    "true" if value["ack_sent"] else "false",
                    "true" if value["abort_sent"] else "false",
                )
            )
        )
        return 0
    except (OSError, UnicodeDecodeError, ValueError, TypeError, KeyError, json.JSONDecodeError):
        return 1


def cancel_one_shot(
    source_generation: str,
    semantic_env_digest: str,
    invocation_digest: str,
    authority_id: str,
    consumer: str,
    broker_pid: int,
    server_pid: int,
    reason: str,
) -> int:
    """Authenticate a broker-owned pre-request cancellation transition."""
    fields = _read_control_fields()
    if len(fields) != 2 or not all(fields):
        return 74
    socket_path = os.fsdecode(fields[0])
    ticket = bytearray()
    connection: socket.socket | None = None
    try:
        try:
            ticket = bytearray.fromhex(fields[1].decode("ascii"))
        except (UnicodeDecodeError, ValueError) as error:
            raise AuthorityRejected("cancel_control_invalid", 74) from error
        parent = os.path.dirname(socket_path)
        if (
            len(ticket) != 32
            or not _is_lower_hex_64(source_generation)
            or not _is_canonical_sha256(semantic_env_digest)
            or not _is_lower_hex_64(invocation_digest)
            or not _is_canonical_hmac_sha256(authority_id)
            or consumer not in ("xtask", "mcp_bridge")
            or broker_pid <= 1
            or server_pid <= 1
            or reason not in EXACT_CONSUMER_CANCEL_REASONS
            or os.getppid() != broker_pid
            or not os.path.isabs(socket_path)
            or os.path.normpath(socket_path) != socket_path
            or os.path.basename(socket_path) != "grant.sock"
            or os.path.realpath(parent) != parent
        ):
            raise AuthorityRejected("cancel_input_invalid", 74)
        parent_metadata = os.lstat(parent)
        socket_metadata = os.lstat(socket_path)
        if (
            stat.S_ISLNK(parent_metadata.st_mode)
            or not stat.S_ISDIR(parent_metadata.st_mode)
            or parent_metadata.st_uid != os.geteuid()
            or stat.S_IMODE(parent_metadata.st_mode) != 0o700
            or stat.S_ISLNK(socket_metadata.st_mode)
            or not stat.S_ISSOCK(socket_metadata.st_mode)
            or socket_metadata.st_uid != os.geteuid()
            or stat.S_IMODE(socket_metadata.st_mode) != 0o600
        ):
            raise AuthorityRejected("cancel_endpoint_invalid", 74)
        cancel_pid = os.getpid()
        binding = _cancel_binding_bytes(
            source_generation,
            semantic_env_digest,
            invocation_digest,
            authority_id,
            consumer,
            broker_pid,
            server_pid,
            cancel_pid,
        )
        proof = hmac.new(
            ticket,
            b"cancel\0"
            + binding
            + b"\0"
            + reason.encode("ascii"),
            hashlib.sha256,
        ).hexdigest()
        connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        connection.set_inheritable(False)
        connection.settimeout(2.0)
        connection.connect(socket_path)
        peer_pid, peer_uid = _peer_credentials(connection)
        if (
            peer_uid is None
            or peer_uid != os.geteuid()
            or peer_pid is None
            or peer_pid != server_pid
        ):
            raise AuthorityRejected("cancel_peer_invalid", 74)
        connection.sendall(
            _encode_frame(
                {
                    "schema": "remoteops.exact_consumer_cancel.v1",
                    "reason": reason,
                    "pid": cancel_pid,
                    "cancel": proof,
                },
                4096,
            )
        )
        connection.shutdown(socket.SHUT_WR)
        return 0
    except (OSError, AuthorityRejected, ValueError):
        return 77
    finally:
        _zero(ticket)
        if connection is not None:
            connection.close()


def serve_one_shot(
    source_generation: str,
    semantic_env_digest: str,
    authority_id: str,
    invocation_digest: str,
    consumer: str,
    repo_root: str,
    broker_path: str,
    broker_digest: str,
    socket_path: str,
    ready_path: str,
    result_path: str,
    timeout_seconds: int,
    broker_pid: int,
    custodian_pid: int,
) -> int:
    ticket = bytearray()
    token = bytearray()
    key = bytearray()
    snapshot_reader: int | None = None
    snapshot_writer: int | None = None
    snapshot_path = ""
    listener: socket.socket | None = None
    terminal_written = False
    terminal_path_safe = False
    terminal_identities: dict[str, object] = {
        "source_generation": source_generation,
        "semantic_env_digest": semantic_env_digest,
        "invocation_digest": invocation_digest,
        "authority_id": authority_id,
        "consumer": consumer,
        "executable_digest": "",
        "request_pid": 0,
        "exec_pid": 0,
    }
    try:
        repo_root = os.path.realpath(repo_root)
        socket_parent = _terminal_parent_if_safe(
            socket_path, ready_path, result_path
        )
        terminal_path_safe = True
        try:
            fields = _read_control_fields()
        except SystemExit as error:
            raise AuthorityRejected(
                "remote_ops_exact_consumer_control_invalid", 74
            ) from error
        if len(fields) != 4 or not all(fields):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_control_invalid", 74
            )
        reference = os.fsdecode(fields[0])
        key_path = os.fsdecode(fields[1])
        expected_seed = fields[2].decode("ascii")
        ticket = bytearray.fromhex(fields[3].decode("ascii"))
        if (
            len(ticket) != 32
            or consumer not in ("xtask", "mcp_bridge")
            or not _is_lower_hex_64(source_generation)
            or not _is_canonical_sha256(semantic_env_digest)
            or not _is_lower_hex_64(invocation_digest)
            or not _is_canonical_hmac_sha256(authority_id)
            or broker_pid <= 1
            or custodian_pid <= 1
            or os.getppid() != custodian_pid
            or os.path.dirname(socket_path) != socket_parent
            or os.path.dirname(ready_path) != socket_parent
            or os.path.dirname(result_path) != socket_parent
        ):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_server_input_invalid", 74
            )
        broker_descriptor, broker_identity = _open_verified_file(
            broker_path, broker_digest, executable=True
        )
        os.close(broker_descriptor)
        canonical_broker = os.path.join(
            repo_root, "out", "broker", "bin", "kagiroi-broker"
        )
        test_only = (
            os.environ.get("KAGIROI_BUILD_BROKER_TEST_FAKE") == "1"
            and "/kagiroi-build-broker-test." in repo_root
        )
        if os.path.realpath(broker_path) != canonical_broker and not (
            test_only and os.path.basename(broker_path) == "kagiroi-broker"
        ):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_broker_identity_invalid"
            )
        token = _read_token(reference)
        try:
            key = _read_identity_key(key_path)
        except SystemExit as error:
            raise AuthorityRejected(
                "remote_ops_exact_consumer_identity_key_invalid"
            ) from error
        if not hmac.compare_digest(_seed(key, source_generation, token), expected_seed):
            raise AuthorityRejected("secret_changed", 76)
        seed_bytes = bytearray.fromhex(expected_seed)
        try:
            expected_authority_id = "hmac-sha256:" + hmac.new(
                seed_bytes,
                b"remoteops.secret_file_authority.v1.flight\0"
                + source_generation.encode("ascii")
                + b"\0"
                + invocation_digest.encode("ascii"),
                hashlib.sha256,
            ).hexdigest()
        finally:
            _zero(seed_bytes)
        if not hmac.compare_digest(authority_id, expected_authority_id):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_authority_binding_invalid"
            )
        snapshot_writer, snapshot_path = tempfile.mkstemp(prefix=".kagiroi-remoteops-authority-")
        os.fchmod(snapshot_writer, 0o600)
        snapshot_reader = os.open(snapshot_path, os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0))
        if _identity(os.fstat(snapshot_writer)) != _identity(os.fstat(snapshot_reader)):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_snapshot_identity_invalid"
            )
        os.unlink(snapshot_path)
        snapshot_path = ""
        offset = 0
        while offset < len(token):
            offset += os.write(snapshot_writer, memoryview(token)[offset:])
        if (
            test_only
            and os.environ.get("KAGIROI_BUILD_BROKER_TEST_INVALID_FD_METADATA")
            == "1"
        ):
            os.ftruncate(snapshot_writer, 31)
        os.fsync(snapshot_writer)
        if _identity(os.fstat(snapshot_writer)) != _identity(os.fstat(snapshot_reader)):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_snapshot_identity_invalid"
            )
        os.close(snapshot_writer)
        snapshot_writer = None
        os.set_inheritable(snapshot_reader, False)
        _zero(token)
        _zero(key)
        if test_only:
            _test_publish_server_state(
                "KAGIROI_BUILD_BROKER_TEST_AUTH_SERVER_STATE_MARKER",
                server_pid=os.getpid(),
                broker_pid=broker_pid,
                result_path=result_path,
            )
            _test_marker_and_pause(
                "KAGIROI_BUILD_BROKER_TEST_AUTH_SNAPSHOT_MARKER",
                "KAGIROI_BUILD_BROKER_TEST_AUTH_SNAPSHOT_PAUSE_MS",
            )
        parent_metadata = os.lstat(socket_parent)
        if (
            stat.S_ISLNK(parent_metadata.st_mode)
            or not stat.S_ISDIR(parent_metadata.st_mode)
            or
            parent_metadata.st_uid != os.geteuid()
            or stat.S_IMODE(parent_metadata.st_mode) != 0o700
            or os.path.exists(socket_path)
        ):
            raise AuthorityRejected(
                "remote_ops_exact_consumer_terminal_path_invalid", 74
            )
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        listener.set_inheritable(False)
        listener.bind(socket_path)
        os.chmod(socket_path, 0o600)
        listener.listen(1)
        listener.settimeout(0.2)
        ready_fd = os.open(ready_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        os.write(ready_fd, b"ready\n")
        os.close(ready_fd)
        if test_only:
            if os.environ.get(
                "KAGIROI_BUILD_BROKER_TEST_AUTH_SERVER_CRASH_AFTER_READY"
            ) == "1":
                # Simulate sudden process loss: no terminal/finally transition
                # is allowed to make this look like an ordinary invalidation.
                os._exit(88)
        deadline = time.monotonic() + max(1, min(timeout_seconds, 7200))
        connection = None
        while time.monotonic() < deadline:
            if os.getppid() != custodian_pid:
                raise AuthorityRejected("custodian_orphaned")
            try:
                connection, _ = listener.accept()
                break
            except socket.timeout:
                continue
        if connection is None:
            raise AuthorityRejected("grant_timeout")
        with connection:
            connection.settimeout(5.0)
            peer_pid, peer_uid = _peer_credentials(connection)
            if (
                peer_uid is None
                or peer_uid != os.geteuid()
                or peer_pid is None
                or peer_pid <= 1
            ):
                raise AuthorityRejected("remote_ops_exact_consumer_peer_invalid")
            request = _recv_json(connection, 16 * 1024)
            if request.get("schema") == "remoteops.exact_consumer_cancel.v1":
                cancel_pid_value = request.get("pid")
                cancel_reason = request.get("reason")
                if type(cancel_pid_value) is not int:
                    raise AuthorityRejected(
                        "remote_ops_exact_consumer_transport_invalid"
                    )
                cancel_binding = _cancel_binding_bytes(
                    source_generation,
                    semantic_env_digest,
                    invocation_digest,
                    authority_id,
                    consumer,
                    broker_pid,
                    os.getpid(),
                    cancel_pid_value,
                )
                expected_cancel = hmac.new(
                    ticket,
                    b"cancel\0"
                    + cancel_binding
                    + b"\0"
                    + str(cancel_reason).encode("ascii"),
                    hashlib.sha256,
                ).hexdigest()
                if (
                    set(request) != {"schema", "reason", "pid", "cancel"}
                    or cancel_reason not in EXACT_CONSUMER_CANCEL_REASONS
                    or cancel_pid_value != peer_pid
                    or os.getppid() != custodian_pid
                    or not hmac.compare_digest(
                        request.get("cancel", ""), expected_cancel
                    )
                ):
                    raise AuthorityRejected(
                        "remote_ops_exact_consumer_transport_invalid"
                    )
                raise AuthorityRejected(str(cancel_reason))
            request_pid_value = request.get("pid")
            if type(request_pid_value) is not int:
                raise AuthorityRejected("remote_ops_exact_consumer_request_invalid")
            request_pid = request_pid_value
            executable_path = request.get("executable_path", "")
            executable_digest = request.get("executable_digest", "")
            expected_basename = "xtask" if consumer == "xtask" else "mcp-kagiroi-bridge"
            if (
                set(request) != {
                    "schema",
                    "request_proof",
                    "source_generation",
                    "semantic_env_digest",
                    "invocation_digest",
                    "authority_id",
                    "consumer",
                    "executable_path",
                    "executable_digest",
                    "pid",
                }
                or
                request.get("schema") != "remoteops.exact_consumer_request.v1"
                or request.get("source_generation") != source_generation
                or request.get("semantic_env_digest") != semantic_env_digest
                or request.get("invocation_digest") != invocation_digest
                or request.get("authority_id") != authority_id
                or request.get("consumer") != consumer
                or request_pid <= 1
                or not isinstance(executable_path, str)
                or not isinstance(executable_digest, str)
                or not _is_lower_hex_64(executable_digest)
                or not isinstance(request.get("request_proof"), str)
                or not _is_lower_hex_64(request.get("request_proof", ""))
                or os.path.basename(executable_path) != expected_basename
            ):
                raise AuthorityRejected("remote_ops_exact_consumer_request_invalid")
            binding = _binding_bytes(
                source_generation,
                semantic_env_digest,
                invocation_digest,
                authority_id,
                consumer,
                executable_digest,
                peer_pid,
            )
            terminal_identities.update(
                {
                    "executable_digest": executable_digest,
                    "request_pid": peer_pid,
                }
            )
            if peer_pid != request_pid:
                reason = "remote_ops_exact_consumer_peer_invalid"
                _send_authenticated_reject(connection, ticket, binding, reason)
                raise AuthorityRejected(reason)
            try:
                (
                    executable_descriptor,
                    executable_identity,
                    executable_directory_identity,
                ) = _open_verified_consumer_capsule(
                    executable_path,
                    executable_digest,
                    socket_parent,
                    expected_basename,
                )
            except (OSError, AuthorityRejected):
                reason = "remote_ops_exact_consumer_source_invalid"
                _send_authenticated_reject(connection, ticket, binding, reason)
                raise AuthorityRejected(reason)
            os.close(executable_descriptor)
            environment = _clean_child_environment()
            if not _source_generation_matches(
                broker_path, source_generation, repo_root, environment
            ) or not all(
                (
                    _path_still_matches(broker_path, broker_identity),
                    _consumer_capsule_still_matches(
                        executable_path,
                        executable_identity,
                        executable_directory_identity,
                        socket_parent,
                        expected_basename,
                    ),
                )
            ):
                reason = "remote_ops_exact_consumer_source_invalid"
                _send_authenticated_reject(connection, ticket, binding, reason)
                raise AuthorityRejected(reason)
            expected_request_proof = hmac.new(
                ticket, b"request\0" + binding, hashlib.sha256
            ).hexdigest()
            if not hmac.compare_digest(
                request.get("request_proof", ""), expected_request_proof
            ):
                reason = "remote_ops_exact_consumer_request_invalid"
                _send_authenticated_reject(connection, ticket, binding, reason)
                raise AuthorityRejected(reason)
            challenge = hmac.new(ticket, b"grant\0" + binding, hashlib.sha256).hexdigest()
            if (
                test_only
                and os.environ.get("KAGIROI_BUILD_BROKER_TEST_WRONG_CHALLENGE")
                == "1"
            ):
                challenge = "0" * 64
            response = _encode_frame(
                {
                    "schema": "remoteops.exact_consumer_grant.v1",
                    "challenge": challenge,
                },
                4096,
            )
            rights = array.array("i", [snapshot_reader])
            response_head = (
                response[:2]
                if test_only
                and os.environ.get("KAGIROI_BUILD_BROKER_TEST_SPLIT_GRANT_FRAME")
                == "1"
                else response
            )
            sent = connection.sendmsg(
                [response_head],
                [(socket.SOL_SOCKET, socket.SCM_RIGHTS, rights.tobytes())],
            )
            if sent <= 0:
                raise AuthorityRejected("remote_ops_exact_consumer_transport_invalid")
            if sent < len(response):
                connection.sendall(response[sent:])
            try:
                ack = _recv_json(connection, 4096)
            except AuthorityRejected as error:
                raise AuthorityRejected(
                    "remote_ops_exact_consumer_transport_invalid"
                ) from error
            if ack.get("schema") == "remoteops.exact_consumer_abort.v1":
                abort_reason = ack.get("reason", "")
                expected_abort = hmac.new(
                    ticket,
                    b"abort\0" + binding + str(abort_reason).encode("ascii"),
                    hashlib.sha256,
                ).hexdigest()
                if (
                    set(ack) != {"schema", "reason", "abort"}
                    or abort_reason not in EXACT_CONSUMER_ABORT_REASONS
                    or not hmac.compare_digest(ack.get("abort", ""), expected_abort)
                ):
                    raise AuthorityRejected(
                        "remote_ops_exact_consumer_transport_invalid"
                    )
                raise AuthorityRejected(abort_reason)
            exec_pid_value = ack.get("exec_pid")
            if type(exec_pid_value) is not int:
                raise AuthorityRejected("remote_ops_exact_consumer_ack_invalid")
            exec_pid = exec_pid_value
            expected_ack = hmac.new(
                ticket,
                b"ack\0" + binding + b"\0" + str(exec_pid).encode("ascii"),
                hashlib.sha256,
            ).hexdigest()
            if (
                set(ack) != {"schema", "ack", "exec_pid"}
                or ack.get("schema") != "remoteops.exact_consumer_ack.v1"
                or not hmac.compare_digest(ack.get("ack", ""), expected_ack)
                or exec_pid <= 1
            ):
                raise AuthorityRejected("remote_ops_exact_consumer_ack_invalid")
            terminal_identities["exec_pid"] = exec_pid
        _write_terminal(
            result_path,
            status="granted",
            reason="not_applicable",
            projection_state="consumer_exec_observed",
            identities=terminal_identities,
        )
        terminal_written = True
        return 0
    except AuthorityRejected as error:
        if terminal_path_safe and not terminal_written:
            try:
                _write_terminal(
                    result_path,
                    status="invalidated",
                    reason=error.reason,
                    projection_state="not_projected",
                    identities=terminal_identities,
                )
                terminal_written = True
            except OSError:
                pass
        return error.exit_code
    except (OSError, ValueError, json.JSONDecodeError):
        # A failure after the exclusive link publication must never trigger a
        # second terminal publication attempt.  The non-zero server exit keeps
        # that partial/durability failure fail-closed at the broker verifier.
        if os.path.isfile(result_path) and not os.path.islink(result_path):
            terminal_written = True
        if terminal_path_safe and not terminal_written:
            try:
                _write_terminal(
                    result_path,
                    status="invalidated",
                    reason="remote_ops_exact_consumer_transport_invalid",
                    projection_state="not_projected",
                    identities=terminal_identities,
                )
                terminal_written = True
            except OSError:
                pass
        return 77
    finally:
        _zero(ticket)
        _zero(token)
        _zero(key)
        if listener is not None:
            listener.close()
        for path in (socket_path, ready_path):
            try:
                os.unlink(path)
            except FileNotFoundError:
                pass
        if snapshot_reader is not None:
            os.close(snapshot_reader)
        if snapshot_writer is not None:
            os.close(snapshot_writer)
        if snapshot_path:
            try:
                os.unlink(snapshot_path)
            except FileNotFoundError:
                pass


def run_exact_consumer(
    source_generation: str,
    authority_id: str,
    request_started_ms: str,
    semantic_env_digest: str,
    invocation_digest: str,
    cargo_path: str,
    cargo_digest: str,
    consumer: str,
    repo_root: str,
    broker_path: str,
    broker_digest: str,
    runtime_args: list[str],
) -> int:
    fields = _read_control_fields()
    if len(fields) != 3 or not all(fields):
        return 74
    socket_path = os.fsdecode(fields[0])
    launcher_result_path = os.fsdecode(fields[2])
    ticket = bytearray()
    cargo_descriptor: int | None = None
    broker_descriptor: int | None = None
    consumer_descriptor: int | None = None
    capsule_path = ""
    capsule_directory = ""
    capsule_identity: tuple[int, ...] | None = None
    capsule_directory_identity: tuple[int, ...] | None = None
    received_fd: int | None = None
    consumer_process: subprocess.Popen | None = None
    replay_socket: socket.socket | None = None
    authority_slot_identity: tuple[int, ...] | None = None
    executable_digest = ""
    request_pid = os.getpid()
    exec_pid = 0
    launcher_phase = "control"
    launcher_origin = "launcher"
    launcher_reason = "launcher_internal_invalid"
    launcher_exit_code = 77
    consumer_exit_code: int | None = None
    ack_sent = False
    abort_sent = False
    one_shot_replay = "not_requested"

    def finish(
        exit_code: int,
        reason: str,
        phase: str,
        *,
        origin: str = "launcher",
        consumer_exit: int | None = None,
    ) -> int:
        nonlocal launcher_phase, launcher_origin, launcher_reason
        nonlocal launcher_exit_code, consumer_exit_code
        launcher_phase = phase
        launcher_origin = origin
        launcher_reason = reason
        launcher_exit_code = 0 if origin == "consumer" else exit_code
        consumer_exit_code = consumer_exit
        return exit_code

    try:
        try:
            ticket = bytearray.fromhex(fields[1].decode("ascii"))
        except (UnicodeDecodeError, ValueError) as error:
            raise AuthorityRejected("control_invalid", 74) from error
        try:
            os.close(AUTHORITY_FD)
        except OSError:
            pass
        reservation_descriptor: int | None = None
        try:
            reservation_descriptor = os.open(
                os.devnull,
                os.O_RDONLY | getattr(os, "O_CLOEXEC", 0),
            )
            if reservation_descriptor != AUTHORITY_FD:
                os.dup2(
                    reservation_descriptor,
                    AUTHORITY_FD,
                    inheritable=False,
                )
                os.close(reservation_descriptor)
                reservation_descriptor = None
            fcntl.fcntl(
                AUTHORITY_FD,
                fcntl.F_SETFD,
                fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFD) | fcntl.FD_CLOEXEC,
            )
            reserved = os.fstat(AUTHORITY_FD)
            if (
                not stat.S_ISCHR(reserved.st_mode)
                or fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFL) & os.O_ACCMODE
                != os.O_RDONLY
                or not fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFD)
                & fcntl.FD_CLOEXEC
            ):
                return finish(
                    77,
                    "authority_slot_reservation_invalid",
                    "control",
                )
            authority_slot_identity = _authority_slot_identity(reserved)
        except OSError:
            return finish(
                77,
                "authority_slot_reservation_failed",
                "control",
            )
        finally:
            if reservation_descriptor is not None and reservation_descriptor != AUTHORITY_FD:
                os.close(reservation_descriptor)
        if (
            len(ticket) != 32
            or not _is_lower_hex_64(source_generation)
            or not _is_canonical_sha256(semantic_env_digest)
            or not _is_lower_hex_64(invocation_digest)
            or not _is_canonical_hmac_sha256(authority_id)
            or os.environ.get("CARGO_BUILD_TARGET") is not None
        ):
            return finish(80, "input_identity_invalid", "input_validation")
        repo_root = os.path.realpath(repo_root)
        test_only = os.environ.get("KAGIROI_BUILD_BROKER_TEST_FAKE") == "1" and "/kagiroi-build-broker-test." in repo_root
        canonical_broker = os.path.join(repo_root, "out", "broker", "bin", "kagiroi-broker")
        if broker_path != canonical_broker and not (
            test_only and os.path.basename(broker_path) == "kagiroi-broker"
        ):
            return finish(80, "broker_identity_invalid", "identity_validation")
        try:
            cargo_descriptor, cargo_identity = _open_verified_file(cargo_path, cargo_digest, executable=True)
            broker_descriptor, broker_identity = _open_verified_file(broker_path, broker_digest, executable=True)
        except (OSError, AuthorityRejected):
            return finish(80, "tool_identity_invalid", "identity_validation")
        specs = {
            "xtask": ("xtask", "xtask", os.path.join(repo_root, "xtask", "Cargo.toml")),
            "mcp_bridge": ("mcp-kagiroi-bridge", "mcp-kagiroi-bridge", os.path.join(repo_root, "tools", "mcp_bridge", "Cargo.toml")),
        }
        if consumer not in specs:
            return finish(80, "consumer_identity_invalid", "identity_validation")
        package, binary_name, manifest_path = specs[consumer]
        environment = _clean_child_environment()
        build = subprocess.run(
            [cargo_path, "build", "--package", package, "--bin", binary_name],
            cwd=repo_root, env=environment, close_fds=True, check=False
        )
        if build.returncode != 0:
            return finish(78, "authority_free_build_failed", "build")
        metadata_run = subprocess.run(
            [cargo_path, "metadata", "--format-version", "1", "--no-deps"],
            cwd=repo_root, env=environment, stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, close_fds=True, check=False, timeout=120
        )
        if metadata_run.returncode != 0:
            return finish(78, "authority_free_metadata_failed", "build")
        metadata = json.loads(metadata_run.stdout)
        target_directory = os.path.realpath(metadata["target_directory"])
        package_metadata = next(item for item in metadata["packages"] if item.get("name") == package)
        if (
            os.path.realpath(package_metadata["manifest_path"]) != manifest_path
            or not any(target.get("name") == binary_name and "bin" in target.get("kind", []) for target in package_metadata.get("targets", []))
            or os.path.commonpath([repo_root, target_directory]) != repo_root
        ):
            return finish(80, "consumer_metadata_invalid", "identity_validation")
        source_executable_path = os.path.join(
            target_directory, "debug", binary_name
        )
        digest = hashlib.sha256()
        with open(source_executable_path, "rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(chunk)
        executable_digest = digest.hexdigest()
        consumer_descriptor, consumer_identity = _open_verified_file(
            source_executable_path, executable_digest, executable=True
        )
        socket_parent = os.path.dirname(socket_path)
        try:
            (
                capsule_path,
                capsule_identity,
                capsule_directory_identity,
            ) = _create_consumer_capsule(
                consumer_descriptor,
                consumer_identity,
                executable_digest,
                socket_parent,
                binary_name,
            )
        except (OSError, AuthorityRejected):
            return finish(
                80,
                "consumer_identity_invalid",
                "identity_validation",
            )
        capsule_directory = os.path.dirname(capsule_path)
        if test_only and os.environ.get(
            "KAGIROI_BUILD_BROKER_TEST_REPLACE_SOURCE_AFTER_CAPSULE"
        ) == "1":
            replacement_path = source_executable_path + ".replacement"
            replacement_descriptor = os.open(
                replacement_path,
                os.O_WRONLY
                | os.O_CREAT
                | os.O_EXCL
                | getattr(os, "O_NOFOLLOW", 0),
                0o700,
            )
            try:
                os.write(replacement_descriptor, b"#!/bin/sh\nexit 91\n")
                os.fsync(replacement_descriptor)
            finally:
                os.close(replacement_descriptor)
            os.replace(replacement_path, source_executable_path)
        executable_path = capsule_path
        if not _source_generation_matches(broker_path, source_generation, repo_root, environment):
            return finish(79, "source_changed", "source_fence")
        if not all((
            _path_still_matches(cargo_path, cargo_identity),
            _path_still_matches(broker_path, broker_identity),
            capsule_identity is not None,
            capsule_directory_identity is not None,
            _consumer_capsule_still_matches(
                executable_path,
                capsule_identity,
                capsule_directory_identity,
                socket_parent,
                binary_name,
            ),
        )):
            return finish(80, "tool_identity_changed", "source_fence")
        binding = _binding_bytes(
            source_generation,
            semantic_env_digest,
            invocation_digest,
            authority_id,
            consumer,
            executable_digest,
            request_pid,
        )
        if (
            test_only
            and os.environ.get(
                "KAGIROI_BUILD_BROKER_TEST_INVALIDATE_AUTHORITY_SLOT"
            )
            == "1"
        ):
            os.close(AUTHORITY_FD)
        try:
            if (
                authority_slot_identity is None
                or _authority_slot_identity(os.fstat(AUTHORITY_FD))
                != authority_slot_identity
                or fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFL) & os.O_ACCMODE
                != os.O_RDONLY
                or not fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFD)
                & fcntl.FD_CLOEXEC
            ):
                return finish(
                    77,
                    "authority_slot_reservation_invalid",
                    "source_fence",
                )
        except OSError:
            return finish(
                77,
                "authority_slot_reservation_invalid",
                "source_fence",
            )
        request_proof = hmac.new(
            ticket, b"request\0" + binding, hashlib.sha256
        ).hexdigest()
        request_pid_field = request_pid
        if test_only and os.environ.get(
            "KAGIROI_BUILD_BROKER_TEST_WRONG_REQUEST_HMAC"
        ) == "1":
            request_proof = "0" * 64
        if test_only and os.environ.get(
            "KAGIROI_BUILD_BROKER_TEST_WRONG_REQUEST_PID"
        ) == "1":
            request_pid_field += 1
        request_value = {
            "schema": "remoteops.exact_consumer_request.v1",
            "request_proof": request_proof,
            "source_generation": source_generation,
            "semantic_env_digest": semantic_env_digest,
            "invocation_digest": invocation_digest,
            "authority_id": authority_id,
            "consumer": consumer,
            "executable_path": executable_path,
            "executable_digest": executable_digest,
            "pid": request_pid_field,
        }
        request = _encode_frame(request_value, 16 * 1024)
        replay_mode = (
            os.environ.get("KAGIROI_BUILD_BROKER_TEST_REPLAY_MODE", "")
            if test_only
            else ""
        )
        if replay_mode not in {"same", "modified", "late"}:
            replay_mode = ""
        grant_socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        grant_phase_started = False
        grant_phase = "connect"
        terminal_frame_sent = False
        try:
            grant_socket.settimeout(5.0)
            grant_socket.connect(socket_path)
            grant_phase = "request_send"
            grant_socket.sendall(request)
            # From this transition onward the server has the authenticated
            # request and awaits exactly one ACK or authenticated Abort.
            grant_phase_started = True
            grant_phase = "grant_receive"
            response, descriptors = _recv_json_with_fds(grant_socket, 4096)
            if response.get("schema") == "remoteops.exact_consumer_reject.v1":
                if descriptors:
                    for descriptor in descriptors:
                        os.close(descriptor)
                    raise AuthorityRejected("fd_count_invalid")
                rejection_reason = response.get("reason", "")
                if (
                    set(response) != {"schema", "reason", "reject"}
                    or not isinstance(rejection_reason, str)
                    or rejection_reason not in EXACT_CONSUMER_REJECT_REASONS
                    or not isinstance(response.get("reject"), str)
                ):
                    raise AuthorityRejected("challenge_invalid")
                expected_rejection = hmac.new(
                    ticket,
                    b"reject\0" + binding + rejection_reason.encode("ascii"),
                    hashlib.sha256,
                ).hexdigest()
                if not hmac.compare_digest(
                    response.get("reject", ""), expected_rejection
                ):
                    raise AuthorityRejected("challenge_invalid")
                grant_phase = "server_reject"
                raise AuthorityRejected(rejection_reason)
            grant_phase = "fd_count"
            if len(descriptors) != 1:
                for descriptor in descriptors:
                    os.close(descriptor)
                raise AuthorityRejected("fd_count_invalid")
            received_fd = descriptors[0]
            grant_phase = "challenge"
            expected_challenge = hmac.new(ticket, b"grant\0" + binding, hashlib.sha256).hexdigest()
            if (
                set(response) != {"schema", "challenge"}
                or response.get("schema") != "remoteops.exact_consumer_grant.v1"
                or not hmac.compare_digest(response.get("challenge", ""), expected_challenge)
            ):
                raise AuthorityRejected("challenge_invalid")
            grant_phase = "fd_metadata"
            projected = os.fstat(received_fd)
            if (
                grant_socket.fileno() == AUTHORITY_FD
                or received_fd == AUTHORITY_FD
                or authority_slot_identity is None
                or _authority_slot_identity(os.fstat(AUTHORITY_FD))
                != authority_slot_identity
                or fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFL) & os.O_ACCMODE
                != os.O_RDONLY
                or not fcntl.fcntl(AUTHORITY_FD, fcntl.F_GETFD)
                & fcntl.FD_CLOEXEC
                or not stat.S_ISREG(projected.st_mode)
                or projected.st_uid != os.geteuid()
                or stat.S_IMODE(projected.st_mode) != 0o600
                or projected.st_nlink != 0
                or projected.st_size != 32
                or fcntl.fcntl(received_fd, fcntl.F_GETFL) & os.O_ACCMODE != os.O_RDONLY
            ):
                raise AuthorityRejected("fd_metadata_invalid")
            if replay_mode in {"same", "modified"}:
                replay_value = dict(request_value)
                if replay_mode == "modified":
                    replay_value["request_proof"] = "f" * 64
                replay_socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                replay_socket.set_inheritable(False)
                replay_socket.settimeout(2.0)
                try:
                    replay_socket.connect(socket_path)
                    replay_socket.sendall(_encode_frame(replay_value, 16 * 1024))
                    replay_socket.shutdown(socket.SHUT_WR)
                except OSError:
                    replay_socket.close()
                    replay_socket = None
                    one_shot_replay = replay_mode + "_rejected"
            grant_phase = "source"
            if test_only and os.environ.get(
                "KAGIROI_BUILD_BROKER_TEST_MUTATE_CAPSULE_BEFORE_EXEC"
            ) == "1":
                os.chmod(executable_path, 0o700)
                mutation_descriptor = os.open(
                    executable_path,
                    os.O_WRONLY | os.O_APPEND | getattr(os, "O_NOFOLLOW", 0),
                )
                try:
                    os.write(mutation_descriptor, b"\n")
                    os.fsync(mutation_descriptor)
                finally:
                    os.close(mutation_descriptor)
            if test_only and os.environ.get(
                "KAGIROI_BUILD_BROKER_TEST_REPLACE_CAPSULE_BEFORE_EXEC"
            ) == "1":
                replacement_path = executable_path + ".replacement"
                replacement_descriptor = os.open(
                    replacement_path,
                    os.O_WRONLY
                    | os.O_CREAT
                    | os.O_EXCL
                    | getattr(os, "O_NOFOLLOW", 0),
                    0o500,
                )
                try:
                    os.lseek(consumer_descriptor, 0, os.SEEK_SET)
                    while True:
                        chunk = os.read(consumer_descriptor, 1024 * 1024)
                        if not chunk:
                            break
                        view = memoryview(chunk)
                        try:
                            written = 0
                            while written < len(view):
                                count = os.write(
                                    replacement_descriptor, view[written:]
                                )
                                if count <= 0:
                                    raise AuthorityRejected(
                                        "source_changed", 80
                                    )
                                written += count
                        finally:
                            view.release()
                    os.fsync(replacement_descriptor)
                finally:
                    os.close(replacement_descriptor)
                os.replace(replacement_path, executable_path)
            if (
                capsule_identity is None
                or capsule_directory_identity is None
                or not _consumer_capsule_still_matches(
                    executable_path,
                    capsule_identity,
                    capsule_directory_identity,
                    socket_parent,
                    binary_name,
                )
            ):
                raise AuthorityRejected("source_changed", 80)
            grant_phase = "pre_exec"
            os.dup2(received_fd, AUTHORITY_FD, inheritable=True)
            if received_fd != AUTHORITY_FD:
                os.close(received_fd)
                received_fd = None
            if (
                grant_socket.fileno() == AUTHORITY_FD
                or _identity(os.fstat(AUTHORITY_FD)) != _identity(projected)
            ):
                raise AuthorityRejected("fd_metadata_invalid")
            os.set_inheritable(AUTHORITY_FD, True)
            environment.update({
                "KAGIROI_REMOTE_OPS_AUTHORITY_FD": str(AUTHORITY_FD),
                "KAGIROI_REMOTE_OPS_AUTHORITY_ID": authority_id,
                "KAGIROI_REMOTE_OPS_AUTHORITY_CONTRACT": PROJECTION_CONTRACT,
                "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS": request_started_ms,
                "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST": semantic_env_digest,
            })
            if (
                test_only
                and os.environ.get(
                    "KAGIROI_BUILD_BROKER_TEST_FAIL_BEFORE_CONSUMER_EXEC"
                ) == "1"
            ):
                raise AuthorityRejected("pre_exec_failure")
            # Popen returns only after its internal exec-error handshake closes,
            # so this is an observed exec transition rather than an FD-received
            # acknowledgement.  The 0700 authority root plus exact capsule
            # identity excludes other-euid replacement.  This does not claim
            # isolation from a malicious same-euid process because portable
            # macOS Python has no executable-FD transition; the immediately
            # preceding identity fence therefore remains fail-closed evidence,
            # not an OS containment claim.  The launcher then waits the same
            # child to exit.
            grant_phase = "exec_transition"
            consumer_process = subprocess.Popen(
                [capsule_path, *runtime_args],
                cwd=repo_root,
                env=environment,
                close_fds=True,
                pass_fds=(AUTHORITY_FD,),
            )
            exec_pid = consumer_process.pid
            os.close(AUTHORITY_FD)
            grant_phase = "ack_send"
            if (
                test_only
                and os.environ.get("KAGIROI_BUILD_BROKER_TEST_FAIL_ACK_SEND")
                == "1"
            ):
                grant_socket.shutdown(socket.SHUT_RDWR)
                raise OSError("test-only forced ACK transport closure")
            expected_ack = hmac.new(
                ticket,
                b"ack\0"
                + binding
                + b"\0"
                + str(consumer_process.pid).encode("ascii"),
                hashlib.sha256,
            ).hexdigest()
            grant_socket.sendall(
                _encode_frame(
                    {
                        "schema": "remoteops.exact_consumer_ack.v1",
                        "ack": expected_ack,
                        "exec_pid": consumer_process.pid,
                    },
                    4096,
                )
            )
            terminal_frame_sent = True
            ack_sent = True
            grant_phase = "replay_probe"
            if replay_mode in {"same", "modified"} and replay_socket is not None:
                try:
                    replay_byte = replay_socket.recv(1)
                except socket.timeout as error:
                    raise AuthorityRejected(
                        "one_shot_replay_inconclusive"
                    ) from error
                except OSError:
                    replay_byte = b""
                finally:
                    replay_socket.close()
                    replay_socket = None
                if replay_byte:
                    raise AuthorityRejected("one_shot_replay_accepted")
                one_shot_replay = replay_mode + "_rejected"
            elif replay_mode == "late":
                replay_deadline = time.monotonic() + 2.0
                while os.path.lexists(socket_path) and time.monotonic() < replay_deadline:
                    time.sleep(0.01)
                if os.path.lexists(socket_path):
                    raise AuthorityRejected("one_shot_replay_inconclusive")
                replay_socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                replay_socket.set_inheritable(False)
                replay_socket.settimeout(1.0)
                try:
                    replay_socket.connect(socket_path)
                except OSError:
                    one_shot_replay = "late_rejected"
                else:
                    raise AuthorityRejected("one_shot_replay_accepted")
                finally:
                    replay_socket.close()
                    replay_socket = None
        except AuthorityRejected as error:
            if (
                grant_phase_started
                and not terminal_frame_sent
                and error.reason in EXACT_CONSUMER_ABORT_REASONS
            ):
                try:
                    _send_authenticated_abort(
                        grant_socket, ticket, binding, error.reason
                    )
                    terminal_frame_sent = True
                    abort_sent = True
                except (OSError, AuthorityRejected):
                    pass
            raise
        except (
            OSError,
            subprocess.SubprocessError,
            ValueError,
            KeyError,
            StopIteration,
            json.JSONDecodeError,
        ) as error:
            if grant_phase in ("grant_receive", "challenge"):
                abort_reason = "challenge_invalid"
            elif grant_phase == "fd_count":
                abort_reason = "fd_count_invalid"
            elif grant_phase == "fd_metadata":
                abort_reason = "fd_metadata_invalid"
            elif grant_phase == "source":
                abort_reason = "source_changed"
            elif grant_phase == "pre_exec":
                abort_reason = "pre_exec_failure"
            else:
                abort_reason = "exec_transition_failed"
            if grant_phase_started and not terminal_frame_sent:
                try:
                    _send_authenticated_abort(
                        grant_socket, ticket, binding, abort_reason
                    )
                    terminal_frame_sent = True
                    abort_sent = True
                except (OSError, AuthorityRejected):
                    pass
            raise AuthorityRejected(abort_reason) from error
        finally:
            grant_socket.close()
        ack_sent = terminal_frame_sent
        consumer_result = consumer_process.wait()
        return finish(
            consumer_result,
            (
                "not_applicable"
                if consumer_result == 0
                else "consumer_exit_nonzero"
            ),
            "consumer_exit",
            origin="consumer",
            consumer_exit=consumer_result,
        )
    except AuthorityRejected as error:
        return finish(error.exit_code, error.reason, grant_phase if "grant_phase" in locals() else launcher_phase)
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, StopIteration, json.JSONDecodeError):
        return finish(
            77,
            "launcher_internal_invalid",
            grant_phase if "grant_phase" in locals() else launcher_phase,
        )
    finally:
        _zero(ticket)
        if consumer_process is not None and consumer_process.poll() is None:
            consumer_process.terminate()
            try:
                consumer_process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                consumer_process.kill()
                consumer_process.wait()
        if replay_socket is not None:
            replay_socket.close()
        for descriptor in (cargo_descriptor, broker_descriptor, consumer_descriptor, received_fd):
            if descriptor is not None:
                try:
                    os.close(descriptor)
                except OSError:
                    pass
        if capsule_path and capsule_identity is not None:
            try:
                current_capsule = _identity(os.lstat(capsule_path))
                if (
                    current_capsule[0] == capsule_identity[0]
                    and current_capsule[1] == capsule_identity[1]
                    and current_capsule[5] == capsule_identity[5]
                ):
                    os.unlink(capsule_path)
            except OSError:
                pass
        if capsule_directory and capsule_directory_identity is not None:
            try:
                current_directory = _identity(os.lstat(capsule_directory))
                if (
                    current_directory[0] == capsule_directory_identity[0]
                    and current_directory[1] == capsule_directory_identity[1]
                    and current_directory[5] == capsule_directory_identity[5]
                    and current_directory[6] == capsule_directory_identity[6]
                ):
                    os.rmdir(capsule_directory)
            except OSError:
                pass
        try:
            os.close(AUTHORITY_FD)
        except OSError:
            pass
        launcher_value = {
            "schema": "kagiroi.remoteops_exact_consumer_launcher.v1",
            "status": (
                "consumer_exited"
                if launcher_origin == "consumer"
                else "server_rejected"
                if launcher_phase == "server_reject"
                else "launcher_rejected"
            ),
            "blocking_reason": launcher_reason,
            "phase": launcher_phase,
            "origin": launcher_origin,
            "source_generation": source_generation,
            "semantic_env_digest": semantic_env_digest,
            "invocation_digest": invocation_digest,
            "authority_id": authority_id,
            "consumer": consumer,
            "executable_digest": executable_digest,
            "request_pid": request_pid,
            "exec_pid": exec_pid,
            "launcher_exit_code": launcher_exit_code,
            "consumer_exit_code": consumer_exit_code,
            "ack_sent": ack_sent,
            "abort_sent": abort_sent,
            "one_shot_replay": one_shot_replay,
            "acceptance_eligible": False,
            "release_proof": False,
        }
        try:
            _write_launcher_sidecar(launcher_result_path, repo_root, launcher_value)
        except (OSError, AuthorityRejected):
            return 77
    return 74


def main() -> int:
    if len(sys.argv) < 2:
        return 64
    mode = sys.argv[1]
    if mode == "observe" and len(sys.argv) == 4:
        return observe(sys.argv[2], sys.argv[3])
    if mode == "audit-argv" and len(sys.argv) == 5:
        return audit_argv(sys.argv[2], sys.argv[3], sys.argv[4])
    if mode == "validate-launcher-sidecar" and len(sys.argv) == 10:
        return validate_launcher_sidecar(
            sys.argv[2],
            sys.argv[3],
            sys.argv[4],
            sys.argv[5],
            sys.argv[6],
            sys.argv[7],
            sys.argv[8],
            int(sys.argv[9]),
        )
    if mode == "cancel-one-shot" and len(sys.argv) == 10:
        return cancel_one_shot(
            sys.argv[2],
            sys.argv[3],
            sys.argv[4],
            sys.argv[5],
            sys.argv[6],
            int(sys.argv[7]),
            int(sys.argv[8]),
            sys.argv[9],
        )
    if mode == "serve-one-shot" and len(sys.argv) == 16:
        return serve_one_shot(
            sys.argv[2],
            sys.argv[3],
            sys.argv[4],
            sys.argv[5],
            sys.argv[6],
            sys.argv[7],
            sys.argv[8],
            sys.argv[9],
            sys.argv[10],
            sys.argv[11],
            sys.argv[12],
            int(sys.argv[13]),
            int(sys.argv[14]),
            int(sys.argv[15]),
        )
    if mode == "run-exact-consumer" and len(sys.argv) >= 14 and sys.argv[13] == "--":
        return run_exact_consumer(
            sys.argv[2],
            sys.argv[3],
            sys.argv[4],
            sys.argv[5],
            sys.argv[6],
            sys.argv[7],
            sys.argv[8],
            sys.argv[9],
            sys.argv[10],
            sys.argv[11],
            sys.argv[12],
            sys.argv[14:],
        )
    return 64


if __name__ == "__main__":
    raise SystemExit(main())
