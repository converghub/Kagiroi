"""Reference-aware dependency area collection for StorageLifecycleV1 (#195).

The Rust Task runtime writes only reference locators here. Reservation ledgers
remain primary. The public entry deliberately has no default capture verifier:
an absent/incomplete old-entry cutover cannot be inferred from an empty index.
Isolated integration fixtures inject their closed-scope verifier; shared entry
activation must bind the reviewed admission drain/fence before enabling GC.
"""
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import secrets
import stat
import time

SCHEMA = "kagiroi.dependency_area_references.v1"
INDEX = ".references.v1.json"
LOCK = ".references.lock"
LIMIT = 1 << 20
# reserve() can supersede an old generation, which is not itself child-end
# evidence. Only release paths tied to retirement_hold or a proven boot change
# can retire a consumer locator. Unknown/legacy history stays held.
TERMINAL_RELEASE_REASONS = frozenset({"run_ended", "owner_lost_before_start",
    "owner_lost_children_ended", "owner_lost_before_restart"})


def _identity(path, api):
    path = Path(path)
    st = os.lstat(path)
    api.require(path.is_absolute() and path.resolve() == path and stat.S_ISDIR(st.st_mode)
                and st.st_uid == os.geteuid() and not st.st_mode & 0o022,
                "dependency_reference_directory_invalid")
    return {"path": str(path), "device": st.st_dev, "inode": st.st_ino}


def _read(path, api):
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
    try:
        before = os.fstat(descriptor)
        api.require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1
                    and before.st_uid == os.geteuid() and not before.st_mode & 0o022
                    and before.st_size <= LIMIT,
                    "dependency_reference_file_invalid")
        chunks, size = [], 0
        while True:
            part = os.read(descriptor, min(65536, LIMIT + 1 - size))
            if not part:
                break
            chunks.append(part)
            size += len(part)
            api.require(size <= LIMIT, "dependency_reference_file_too_large")
        after = os.fstat(descriptor)
        named = os.stat(path, follow_symlinks=False)
        stamp = lambda st: (st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns)
        api.require(stamp(before) == stamp(after) == stamp(named) and size == after.st_size,
                    "dependency_reference_file_changed")
        raw = b"".join(chunks)
        def pairs(items):
            result = {}
            for key, value in items:
                api.require(key not in result, "dependency_reference_duplicate_json_key")
                result[key] = value
            return result
        return raw, json.loads(raw, object_pairs_hook=pairs)
    finally:
        os.close(descriptor)


@contextmanager
def _locked(root, api):
    expected = _identity(root, api)
    descriptor = os.open(root / LOCK, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        held = os.fstat(descriptor)
        api.require(stat.S_ISREG(held.st_mode) and held.st_nlink == 1
                    and held.st_uid == os.geteuid() and not held.st_mode & 0o077,
                    "dependency_reference_lock_invalid")
        deadline = time.monotonic() + 10
        while True:
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                api.require(time.monotonic() < deadline, "dependency_reference_lock_busy")
                time.sleep(0.005)
        named = os.lstat(root / LOCK)
        api.require(expected == _identity(root, api)
                    and (held.st_dev, held.st_ino) == (named.st_dev, named.st_ino),
                    "dependency_reference_lock_changed")
        yield expected
    finally:
        os.close(descriptor)


def read_primary(path, api):
    """The existing primary-ledger schema reader, shared by reference users."""
    path = Path(path)
    _identity(path, api)
    maintenance = path / ".maintenance"
    _identity(maintenance, api)
    ledger_raw, ledger = _read(maintenance / "storage-ledger.v1.json", api)
    api.require(isinstance(ledger, dict) and set(ledger) == {"schema", "revision", "reservations", "released"}
                and ledger.get("schema") == "kagiroi.task.storage_ledger.v1"
                and type(ledger.get("revision")) is int and ledger["revision"] >= 1
                and isinstance(ledger.get("reservations"), list)
                and len(ledger["reservations"]) <= 256
                and isinstance(ledger.get("released"), list) and len(ledger["released"]) <= 64,
                "dependency_consumer_ledger_unreadable_keep")
    api.require(len({item["task_id"] for item in ledger["reservations"]})
                == len(ledger["reservations"]), "dependency_consumer_ledger_unreadable_keep")
    for owner in ledger["reservations"]:
        required = {"task_id", "generation", "owner_pid", "owner_nonce", "phase",
                    "created_unix_ms", "boot_session", "expires_unix_ms", "shares", "resources", "hold"}
        api.require(required <= set(owner) <= required | {"references"}
                    and type(owner.get("generation")) is int
                    and 1 <= owner["generation"] <= ledger["revision"]
                    and isinstance(owner.get("owner_nonce"), str)
                    and owner.get("phase") in ("reserved", "active", "closing")
                    and isinstance(owner.get("shares"), list) and owner["shares"]
                    and isinstance(owner.get("resources"), list)
                    and isinstance(owner.get("references", []), list),
                    "dependency_consumer_ledger_unreadable_keep")
        for share in owner["shares"]:
            api.require(isinstance(share, dict)
                        and set(share) == {"roots", "volume_path", "device_when_reserved", "reserved_bytes", "extended_bytes"}
                        and isinstance(share["roots"], list) and all(isinstance(v, str) for v in share["roots"])
                        and isinstance(share["volume_path"], str)
                        and all(type(share[v]) is int and share[v] >= 0 for v in ("device_when_reserved", "reserved_bytes", "extended_bytes"))
                        and 0 <= share["extended_bytes"] <= share["reserved_bytes"] and share["reserved_bytes"] > 0,
                        "dependency_consumer_share_invalid")
        for resource in owner["resources"]:
            fields = {"kind", "path", "identity", "grown"}
            api.require(isinstance(resource, dict) and fields <= set(resource) <= fields | {"volume_path"}
                        and isinstance(resource["path"], str) and Path(resource["path"]).is_absolute(),
                        "dependency_consumer_resource_invalid")
            grown = resource["grown"]
            api.require(isinstance(grown, dict)
                        and set(grown) == {"measure", "owned_bytes", "allocated_bytes", "logical_bytes", "entries", "clone_aware", "at_unix_ms"}
                        and grown["measure"] in ("not_measured", "complete", "lower_bound")
                        and type(grown["clone_aware"]) is bool
                        and all(type(grown[v]) is int and grown[v] >= 0 for v in ("owned_bytes", "allocated_bytes", "logical_bytes", "entries", "at_unix_ms")),
                        "dependency_consumer_resource_invalid")
        for reference in owner.get("references", []):
            api.require(isinstance(reference, dict)
                        and set(reference) == {"kind", "path", "identity", "key", "allocated_bytes", "built", "at_unix_ms"}
                        and reference["kind"] in {"dependency_area", "gate_reuse_evidence"}
                        and isinstance(reference["path"], str) and Path(reference["path"]).is_absolute()
                        and isinstance(reference["key"], str) and len(reference["key"]) == 64,
                        "dependency_consumer_reference_invalid")
    for released in ledger["released"]:
        api.require(isinstance(released, dict)
                    and set(released) == {"task_id", "generation", "reason", "at_unix_ms", "reserved_bytes", "last_owned_bytes", "last_measure"}
                    and isinstance(released["task_id"], str) and isinstance(released["reason"], str)
                    and type(released["generation"]) is int and 1 <= released["generation"] <= ledger["revision"]
                    and all(type(released[key]) is int and released[key] >= 0
                            for key in ("at_unix_ms", "reserved_bytes", "last_owned_bytes"))
                    and released["last_measure"] in ("not_measured", "complete", "lower_bound"),
                    "dependency_consumer_release_unreadable_keep")
    return ledger_raw, ledger


def _same_directory(saved, observed):
    # Persisted directory locators follow the runtime's path/inode contract.
    # Within a single operation the open descriptor still pins the device.
    return (isinstance(saved, dict) and set(saved) == {"path", "device", "inode"}
            and type(saved["device"]) is int and saved["device"] >= 0
            and type(saved["inode"]) is int and saved["inode"] == observed["inode"]
            and saved["path"] == observed["path"])


def _snapshot(root, api, capture_verifier):
    raw, index = _read(root / INDEX, api)
    api.require(isinstance(index, dict) and index.get("schema") == SCHEMA
                and set(index) == {"schema", "root", "revision", "capture_complete",
                                   "covered_stores", "capture_fence_sha256", "consumers"}
                and _same_directory(index.get("root"), _identity(root, api))
                and type(index.get("revision")) is int and index["revision"] >= 1
                and isinstance(index.get("consumers"), dict) and len(index["consumers"]) <= 1024,
                "dependency_reference_index_invalid")
    api.require(index.get("capture_complete") is True and capture_verifier is not None,
                "dependency_consumer_capture_incomplete")
    # This callable is installed by trusted code, never selected by plan JSON,
    # argv or an environment variable. It must verify the old-reader fence.
    capture_verifier(root, index)
    stores = index.get("covered_stores")
    api.require(isinstance(stores, list) and 0 < len(stores) <= 256
                and len({item["path"] for item in stores}) == len(stores),
                "dependency_consumer_store_set_invalid")
    primary, digests = {}, {}
    for store in stores:
        path = Path(store["path"])
        api.require(_same_directory(store, _identity(path, api)), "dependency_consumer_store_changed_keep")
        ledger_raw, ledger = read_primary(path, api)
        primary[str(path)] = ledger
        digests[str(path)] = hashlib.sha256(ledger_raw).hexdigest()
    for consumer in index["consumers"].values():
        api.require(set(consumer) == {"store", "owner", "area", "key", "registration"}
                    and set(consumer.get("owner", {})) == {"task_id", "generation", "owner_nonce", "ledger_revision"}
                    and any(_same_directory(consumer.get("store"), store) for store in stores)
                    and consumer.get("registration") in ("pending", "recorded"),
                    "dependency_consumer_outside_capture_keep")
    return index, hashlib.sha256(raw).hexdigest(), primary, digests


def _unreferenced(area, key, index, primary, api):
    identity = _identity(area, api)
    # Read ALL covered primary stores, including a reference whose index
    # registration was interrupted or which a caller omitted from the index.
    for ledger in primary.values():
        for owner in ledger["reservations"]:
            # A builder reserves the future area's path before staging and
            # may have published it before registering a shared read. That
            # primary owned resource also fences collection.
            if any(resource["path"] == str(area) for resource in owner["resources"]):
                return False, "dependency_area_build_owned_keep"
            for reference in owner.get("references", []):
                api.require(isinstance(reference, dict), "dependency_consumer_reference_invalid")
                if reference.get("path") == str(area) or reference.get("key") == key:
                    return False, "dependency_area_referenced_keep"
    for consumer in index["consumers"].values():
        if consumer.get("key") != key:
            continue
        owner = consumer.get("owner", {})
        ledger = primary[consumer["store"]["path"]]
        api.require(type(owner.get("ledger_revision")) is int
                    and ledger["revision"] >= owner["ledger_revision"],
                    "dependency_consumer_ledger_rollback_keep")
        if any(item.get("task_id") == owner.get("task_id")
               and item.get("generation") == owner.get("generation")
               for item in ledger["reservations"]):
            return False, "dependency_area_registration_pending_keep"
        # PID disappearance, wall time, TTL and an absent history do not end
        # a consumer. Only the same Task/generation's primary release does.
        if not any(item.get("task_id") == owner.get("task_id")
                   and item.get("generation") == owner.get("generation")
                   and item.get("reason") in TERMINAL_RELEASE_REASONS
                   for item in ledger["released"]):
            return False, "dependency_area_owner_end_unknown_keep"
        if not _same_directory(consumer.get("area"), identity):
            return False, "dependency_area_reference_identity_changed_keep"
    return True, "all_covered_primary_consumers_released"


def _seal(area, key, api):
    api.require({entry.name for entry in area.iterdir()} == {"vendor", "seal.json"},
                "dependency_area_unknown_payload_keep")
    raw, seal = _read(area / "seal.json", api)
    api.require(seal.get("schema") == "kagiroi.task.dependency_area_seal.v1"
                and seal.get("key") == key and seal.get("contract") == "kagiroi.task.dependency_area.v1"
                and seal.get("stub_rule") == "windows_target_only_families_v1"
                and seal.get("acceptance_eligible") is False and seal.get("release_proof") is False,
                "dependency_area_seal_invalid_keep")
    vendor, digest = area / "vendor", hashlib.sha256()
    api.require(not os.lstat(area).st_mode & 0o222, "dependency_area_not_immutable_keep")
    entries, bytes_read = 0, 0

    def walk(directory):
        nonlocal entries, bytes_read
        _identity(directory, api)
        api.require(not os.lstat(directory).st_mode & 0o222, "dependency_area_not_immutable_keep")
        for path in sorted(directory.iterdir()):
            entries += 1
            api.require(entries <= 4_000_000, "dependency_area_walk_limit_keep")
            st = os.lstat(path)
            relative = str(path.relative_to(vendor))
            api.require(not st.st_mode & 0o222 and st.st_uid == os.geteuid(), "dependency_area_not_immutable_keep")
            if stat.S_ISDIR(st.st_mode):
                digest.update(("d\0" + relative + "\0\n").encode())
                walk(path)
            else:
                api.require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1, "dependency_area_entry_invalid_keep")
                file_digest = hashlib.sha256()
                descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
                try:
                    before = os.fstat(descriptor)
                    api.require((before.st_dev, before.st_ino) == (st.st_dev, st.st_ino), "dependency_area_entry_changed_keep")
                    while True:
                        chunk = os.read(descriptor, 65536)
                        if not chunk:
                            break
                        bytes_read += len(chunk)
                        api.require(bytes_read <= 2 << 30, "dependency_area_byte_limit_keep")
                        file_digest.update(chunk)
                    after = os.fstat(descriptor)
                    api.require((before.st_size, before.st_mtime_ns, before.st_ctime_ns)
                                == (after.st_size, after.st_mtime_ns, after.st_ctime_ns),
                                "dependency_area_entry_changed_keep")
                finally:
                    os.close(descriptor)
                kind = "x" if st.st_mode & 0o111 else "f"
                digest.update((kind + "\0" + relative + "\0" + file_digest.hexdigest() + "\n").encode())

    walk(vendor)
    api.require(seal.get("vendor_sha256") == digest.hexdigest(), "dependency_area_digest_mismatch_keep")
    return hashlib.sha256(raw).hexdigest()


def plan(source, root, excluded, api, capture_verifier=None):
    root = Path(root)
    try:
        with _locked(root, api):
            index, index_digest, primary, ledgers = _snapshot(root, api, capture_verifier)
            actions, keeps = [], []
            for area in sorted(root.iterdir()):
                key = area.name
                if len(key) != 64 or any(c not in "0123456789abcdef" for c in key):
                    continue
                if api.exclusion_conflict(area, excluded):
                    keeps.append({"path": str(area), "reason": "excluded_by_argv"})
                    continue
                unused, reason = _unreferenced(area, key, index, primary, api)
                if not unused:
                    keeps.append({"path": str(area), "reason": reason})
                    continue
                seal_digest = _seal(area, key, api)
                actions.append(api.action("dependency_area_collect", source, area,
                    api.allocated_bytes(area), reason, root=str(root), key=key,
                    area_identity=_identity(area, api), index_sha256=index_digest,
                    ledger_sha256=ledgers, seal_sha256=seal_digest))
            return actions, keeps
    except OSError:
        return [], [{"path": str(root), "reason": "dependency_reference_unavailable_keep"}]
    except (ValueError, KeyError, TypeError, AttributeError):
        return [], [{"path": str(root), "reason": "dependency_reference_record_invalid_keep"}]
    except api.LifecycleError as error:
        return [], [{"path": str(root), "reason": str(error)}]


def apply(item, api, capture_verifier=None):
    root, area, key = Path(item["root"]), Path(item["path"]), item["key"]
    api.require(area == root / key and len(key) == 64
                and all(c in "0123456789abcdef" for c in key), "dependency_area_path_invalid")
    with _locked(root, api):
        index, digest, primary, ledgers = _snapshot(root, api, capture_verifier)
        api.require(digest == item["index_sha256"] and ledgers == item["ledger_sha256"],
                    "dependency_area_references_changed_keep")
        unused, reason = _unreferenced(area, key, index, primary, api)
        api.require(unused, reason)
        api.require(_identity(area, api) == item["area_identity"], "dependency_area_identity_changed_keep")
        api.require(_seal(area, key, api) == item["seal_sha256"], "dependency_area_seal_changed_keep")
        reclaim = root / (".reclaim-dependency-" + key + "-" + secrets.token_hex(16))
        os.rename(area, reclaim)
        api.fsync_directory(root)
        # Exact immutable payload only. Never chmod through a symlink.
        for parent, directories, files in os.walk(reclaim, followlinks=False):
            api.require(not Path(parent).is_symlink(), "dependency_area_reclaim_symlink")
            os.chmod(parent, 0o700, follow_symlinks=False)
            for name in directories + files:
                api.require(not (Path(parent) / name).is_symlink(), "dependency_area_reclaim_symlink")
        api.remove_tree(reclaim, root)
        # The primary reservation release is retained. These were only
        # obsolete index locators for the exact area just reclaimed.
        index["consumers"] = {k: value for k, value in index["consumers"].items()
                              if value["key"] != key}
        index["revision"] += 1
        raw = json.dumps(index, sort_keys=True, separators=(",", ":")).encode()
        api.require(len(raw) <= LIMIT, "dependency_reference_index_full")
        temp = root / (".references.tmp-gc-" + secrets.token_hex(16))
        descriptor = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        try:
            with os.fdopen(descriptor, "wb", closefd=False) as handle:
                handle.write(raw)
                handle.flush()
                os.fsync(descriptor)
        finally:
            os.close(descriptor)
        os.rename(temp, root / INDEX)
        api.fsync_directory(root)
        return {"key": key, "removed": True, "index_revision": index["revision"],
                "acceptance_eligible": False, "release_proof": False}
