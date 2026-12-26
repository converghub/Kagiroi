"""Payload-only retirement of a completed dispatch with original proof pins.

This never deletes proof, even if the locator index is empty or corrupt. The
Rust issuer/reader runs the existing strict broker verifier. Here the primary
reservation proves dispatch end; the index only adds retention constraints.
"""
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import stat

SCHEMA = "kagiroi.gate_reuse_retention.v1"
INDEX = Path(".git/kagiroi/gate-reuse-pins.v1.json")
LOCK = Path(".git/kagiroi/gate-reuse-pins.lock")
LIMIT = 1 << 20
END_REASONS = {"run_ended", "owner_lost_before_start", "owner_lost_children_ended", "owner_lost_before_restart"}


def present(lane):
    return os.path.lexists(Path(lane) / INDEX) or os.path.lexists(Path(lane) / LOCK)


def identity(path, api):
    path = Path(path)
    st = os.lstat(path)
    api.require(path.is_absolute() and path.resolve() == path and stat.S_ISDIR(st.st_mode)
                and st.st_uid == os.geteuid() and not st.st_mode & 0o022,
                "reuse_retention_directory_invalid")
    return {"path": str(path), "device": st.st_dev, "inode": st.st_ino}


def read(path, api, limit=LIMIT):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    try:
        before = os.fstat(fd)
        api.require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1
                    and before.st_uid == os.geteuid() and not before.st_mode & 0o022
                    and before.st_size <= limit, "reuse_retention_file_invalid")
        raw = bytearray()
        while True:
            part = os.read(fd, min(65536, limit + 1 - len(raw)))
            if not part:
                break
            raw.extend(part)
            api.checkpoint(byte_count=len(part))
            api.require(len(raw) <= limit, "reuse_retention_file_too_large")
        stamp = lambda s: (s.st_dev, s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
        api.require(stamp(before) == stamp(os.fstat(fd)) == stamp(os.lstat(path)),
                    "reuse_retention_file_changed")
        def pairs(entries):
            value = {}
            for key, item in entries:
                api.require(key not in value, "reuse_retention_duplicate_json")
                value[key] = item
            return value
        return bytes(raw), json.loads(raw, object_pairs_hook=pairs)
    finally:
        os.close(fd)


@contextmanager
def locked(lane, api):
    before = identity(lane, api)
    identity(lane / ".git", api)
    identity(lane / ".git/kagiroi", api)
    fd = os.open(lane / LOCK, os.O_RDWR | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        st = os.fstat(fd)
        api.require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and not st.st_mode & 0o077,
                    "reuse_retention_lock_invalid")
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        api.require(identity(lane, api) == before, "reuse_retention_lane_changed")
        yield
        api.require(identity(lane, api) == before, "reuse_retention_lane_changed")
    finally:
        os.close(fd)


def snapshot(lane, api):
    raw, index = read(lane / INDEX, api)
    api.require(set(index) == {"schema", "lane", "revision", "originals", "consumers", "proof_deletion_permitted"}
                and index["schema"] == SCHEMA and index["lane"] == identity(lane, api)
                and index["proof_deletion_permitted"] is False and type(index["revision"]) is int
                and 1 <= len(index["originals"]) <= 32 and len(index["consumers"]) <= 1024,
                "reuse_retention_index_invalid")
    stores, proofs, candidates, commits = {}, {}, set(), set()
    def primary(record):
        store = record["store"]
        api.require(identity(store["path"], api) == store, "reuse_retention_store_changed")
        if store["path"] not in stores:
            raw, ledger = api.read_storage_primary(Path(store["path"]))
            api.checkpoint(byte_count=len(raw))
            stores[store["path"]] = (hashlib.sha256(raw).hexdigest(), ledger)
        return stores[store["path"]][1]
    def state(record):
        owner = record["owner"]
        ledger = primary(record)
        live = [r for r in ledger["reservations"] if r["task_id"] == owner["task_id"]
                and r["generation"] == owner["generation"]]
        if live:
            api.require(len(live) == 1 and live[0]["owner_nonce"] == owner["owner_nonce"]
                        and live[0].get("hold") is None, "reuse_retention_owner_unknown")
            return live[0]
        api.require(any(r["task_id"] == owner["task_id"] and r["generation"] == owner["generation"]
                        and r["reason"] in END_REASONS for r in ledger["released"]),
                    "reuse_retention_dispatch_end_unconfirmed")
        return None
    for key, original in index["originals"].items():
        api.require(state(original) is None, "reuse_retention_original_dispatch_active")
        ref = original["original"]
        api.require(ref["task_id"] == original["owner"]["task_id"] and ref["record"]["sha256"] == key,
                    "reuse_retention_original_owner_mismatch")
        name = ref["record"]["name"]
        api.require(isinstance(name, str) and Path(name).name == name and name not in ("", ".", ".."),
                    "reuse_retention_record_path_invalid")
        data, record = read(Path(original["store"]["path"]) / ref["task_id"] / name, api, 8 << 20)
        api.require(hashlib.sha256(data).hexdigest() == key and len(data) == ref["record"]["bytes"]
                    and record.get("schema") == "kagiroi.autogenesis.gate_reuse_original.v1"
                    and record["binding"]["source_generation"] == original["cycle"]["source_generation"]
                    and original["cycle"]["workspace"] == str(lane), "reuse_retention_original_bytes_changed")
        candidates.add((original["cycle"]["candidate_tree"], original["cycle"]["object_format"]))
        commits.add(original["source_commit"])
        api.require(0 < len(original["required_nodes"]) <= 8192, "reuse_retention_roster_limit")
        for node in original["required_nodes"]:
            relative = Path(node["relative_path"])
            api.require(not relative.is_absolute() and relative.parts
                        and all(p not in ("", ".", "..") for p in relative.parts), "reuse_retention_path_invalid")
            path = lane / relative
            st = os.lstat(path)
            api.require(path.resolve() == path and (st.st_dev, st.st_ino, st.st_mode & 0o7777)
                        == (node["device"], node["inode"], node["mode"]), "reuse_retention_required_identity_changed")
            if node["kind"] == "file":
                api.require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_size == node["logical_bytes"]
                            and api.file_sha256(path) == node["sha256"], "reuse_retention_required_bytes_changed")
            else:
                api.require(node["kind"] == "directory" and stat.S_ISDIR(st.st_mode), "reuse_retention_node_invalid")
            if str(relative) in proofs:
                api.require(proofs[str(relative)] == node, "reuse_retention_conflicting_roster")
            proofs[str(relative)] = node
    for consumer in index["consumers"].values():
        api.require(consumer["registration"] == "recorded" and consumer["original_key"] in index["originals"],
                    "reuse_retention_consumer_pending_or_unknown")
        current = state(consumer)
        if current is not None:
            api.require(any(r["kind"] == "gate_reuse_evidence" and r["path"] == str(lane)
                            and r["key"] == consumer["original_key"]
                            and r["identity"] == [index["lane"]["device"], index["lane"]["inode"]]
                            for r in current.get("references", [])), "reuse_retention_primary_reference_missing")
    # A different generation may have acquired the lane since the original
    # dispatch ended. Inspect every current primary resource in every known
    # store, not just the historical owner's index locator. Only this index's
    # small metadata publication is compatible with payload retirement.
    for _, ledger in stores.values():
        for current in ledger["reservations"]:
            for resource in current["resources"]:
                path = Path(resource["path"])
                metadata_only = resource["kind"] == "gate_reuse_metadata" and path == lane / INDEX
                api.require(metadata_only or not (path == lane or lane in path.parents),
                            "reuse_retention_payload_owned_by_current_dispatch")
    return {"index_sha256": hashlib.sha256(raw).hexdigest(), "index_revision": index["revision"],
            "primary_sha256": {root: value[0] for root, value in stores.items()},
            "required_nodes": list(proofs.values()), "candidate_trees": [list(v) for v in sorted(candidates)],
            "source_commits": sorted(commits)}


def source_state(lane, snapshot, api, source):
    # Staged Task candidates are expected; untracked/unstaged source is not.
    fmt = api.git_output(lane, "rev-parse", "--show-object-format").strip()
    # write-tree can rewrite the index cache-tree and change its inode during
    # a supposedly read-only plan/apply check. Compare the index directly
    # with the independently retained tree; do not update or recreate it.
    matching = [tree for tree, object_format in snapshot["candidate_trees"]
                if fmt == object_format and not api.git_output(
                    lane, "diff", "--cached", "--name-only", "--no-ext-diff", tree, "--")]
    api.require(matching,
                "reuse_retention_candidate_tree_changed")
    tree = matching[0]
    head = api.git_output(lane, "rev-parse", "HEAD").strip()
    refs = api.git_output(lane, "for-each-ref", "--format=%(objectname)").splitlines()
    api.require(head in snapshot["source_commits"] and all(ref == head for ref in refs),
                "reuse_retention_unrecorded_commit_keep")
    api.require(api.git_output(source, "cat-file", "-t", head).strip() == "commit",
                "reuse_retention_source_commit_unavailable")
    api.require(not api.git_output(lane, "diff-files", "--name-only", "--no-ext-diff")
                and not api.git_output(lane, "ls-files", "--others", "--exclude-standard"),
                "reuse_retention_unsaved_source_keep")
    api.require(not any(os.path.lexists(lane / name) for name in ("KEEP", ".KEEP", ".keep")),
                "reuse_retention_keep_marker")
    api.require(not any(os.path.lexists(lane / name) for name in (
        "out/cargo/debug/xtask.kagiroi-origin-placement.json",
        "out/cargo/controller/kagiroi-dev-controller.kagiroi-origin-placement.json")),
        "reuse_retention_placement_must_retire_first")
    return {"tree": tree, "object_format": fmt}


def payload_paths(lane):
    # Evidence/control default to retention. A new out/ root is never assumed
    # to be scratch. .git/kagiroi (all broker failures) and all out/run/reactor
    # are preserved, not only the reusable gate's subset.
    paths = [p for p in lane.iterdir() if p.name not in (".git", "out", "xtask", ".agents")]
    for parent, keep in [(lane / "xtask", {"support"}), (lane / "xtask/support", {"broker-policy.v1.json"})]:
        if parent.is_dir():
            paths.extend(p for p in parent.iterdir() if p.name not in keep)
    paths.extend(lane / p for p in (".git/objects", ".git/index", ".git/logs", "out/cargo",
                                  "out/broker/bin", "out/isolated-candidate")
                 if os.path.lexists(lane / p))
    return sorted(paths)


def plan(source, root, lane, owner, evidence, excluded, now, cwds, api):
    lane = Path(os.path.abspath(lane))
    def keep(reason): return [], [{"path": str(lane), "reason": reason}]
    try:
        api.require(root is not None and lane.parent == root and api.lane_location_ok(source, root, lane)
                    and not api.exclusion_conflict(lane, excluded), "reuse_retention_lane_scope_invalid")
        with locked(lane, api):
            decision, reasons, manifest, lease = api.evaluate_task_lane(source, lane, owner, now, cwds,
                                                                       allow_retained_payload=True)
            api.require(decision == "retire", "reuse_retention_lane_held:" + ";".join(reasons))
            view = snapshot(lane, api)
            if not payload_paths(lane):
                return keep("reuse_retention_payload_already_retired")
            state = source_state(lane, view, api, source)
            records, _ = api.task_evidence(evidence, lane)
            # #160 E11a §22.1: the payload is listed with the whole plan
            # budget, as on master (an apply removes exactly the whole
            # current list, and once part of it is gone the source state no
            # longer holds, so a payload is never retired over several
            # attempts). A listing the budget does not complete is no plan:
            # a typed keep, nothing removed.
            payload, total = [], 0
            try:
                for path in payload_paths(lane):
                    api.checkpoint(entries=1)
                    st = os.lstat(path)
                    api.require(not path.is_symlink() and path.resolve() == path,
                                "reuse_retention_payload_special_keep")
                    size, tokens, counts = (api.lane_inventory(path) if path.is_dir()
                                            else (st.st_blocks * 512, None, None))
                    entry = {"relative": str(path.relative_to(lane)),
                             "identity": api.file_identity(st), "bytes": size}
                    if tokens is not None:
                        entry["inventory"] = api.inventory_record(tokens, counts)
                    payload.append(entry); total += size
            except api.MaintenanceBudgetExceeded:
                return keep("reuse_retention_payload_exceeds_plan_budget")
            return [api.action("task_lane_payload_retire", source, lane, total,
                "dispatch_ended_original_proof_retained", identity=api.file_identity(os.lstat(lane)),
                workspace_root=str(root), owner=owner, lease_generation=lease["generation"],
                manifest_sha256=manifest, evidence=records, retention=view, source_state=state, payload=payload,
                task_lane_retire_contract=api.TASK_LANE_CONTRACT, size_measurement="complete")], []
    except (api.MaintenanceBudgetExceeded, api.MaintenanceDeadline):
        raise
    except (OSError, ValueError, KeyError, TypeError, api.LifecycleError) as error:
        return keep("reuse_retention_keep:" + str(error))


def apply(source, item, cwds, api):
    lane = Path(item["path"])
    with locked(lane, api):
        api.require(api.file_identity(os.lstat(lane)) == item["identity"], "reuse_retention_lane_changed")
        decision, _, manifest, lease = api.evaluate_task_lane(source, lane, item["owner"], int(api.time.time()), cwds,
                                                             allow_retained_payload=True)
        api.require(decision == "retire" and manifest == item["manifest_sha256"]
                    and lease["generation"] == item["lease_generation"], "reuse_retention_lane_reactivated")
        view = snapshot(lane, api)
        api.require(view == item["retention"], "reuse_retention_reference_changed_replan")
        api.require(source_state(lane, view, api, source) == item["source_state"], "reuse_retention_source_changed")
        records, _ = api.task_evidence([e["path"] for e in item["evidence"]], lane)
        api.require(records == item["evidence"], "reuse_retention_evidence_changed")
        api.require([str(p.relative_to(lane)) for p in payload_paths(lane)] == [p["relative"] for p in item["payload"]],
                    "reuse_retention_payload_changed_replan")
        removed, removed_bytes, deferred = 0, 0, 0
        try:
            for payload in item["payload"]:
                path = lane / payload["relative"]
                api.require(api.file_identity(os.lstat(path)) == payload["identity"], "reuse_retention_payload_identity_changed")
                if "inventory" in payload:
                    tokens = api.inventory_tokens(payload["inventory"])
                    summary = api.remove_task_lane(path, tokens)
                    removed += summary["removed_entries"]
                    removed_bytes += summary["removed_allocated_bytes"]
                    deferred += summary["deferred_directories"]
                else:
                    removed_bytes += os.lstat(path).st_blocks * 512
                    path.unlink(); removed += 1
            # Never remove the root or update original source/run/nonce records.
            api.require(snapshot(lane, api) == view, "reuse_retention_original_changed_after_payload")
        except api.PartialDeletion as error:
            # §28.4: a removal stopped part way (its own counts, its cause)
            # adds to what went before it; it is not wrapped again.
            summary = dict(error.summary)
            summary.update({"removed_allocated_bytes": removed_bytes + summary.get("removed_allocated_bytes", 0),
                            "deferred_directories": deferred + summary.get("deferred_directories", 0),
                            "lane_remaining": True})
            raise api.PartialDeletion(error.cause, removed + error.removed, summary) from error.cause
        except (api.LifecycleError, OSError) as error:
            if removed:
                raise api.PartialDeletion(error, removed, {"removed_allocated_bytes": removed_bytes,
                                                           "deferred_directories": deferred,
                                                           "lane_remaining": True}) from error
            raise
        # #160 E11a ④, §22.2: the payload is gone only when nothing of it is
        # left (a deferred directory, an entry that came back); the lane and
        # its evidence stay, no tail. Anything less is a partial effect the
        # Task holds until its whole-lane retirement.
        return {"removed_entries": removed, "removed_allocated_bytes": removed_bytes,
                "deferred_directories": deferred, "lane_remaining": bool(payload_paths(lane)),
                "tail": "not_started", "evidence_skeleton_retained": True,
                "workspace_directory_removed": False, "proof_deletion_permitted": False,
                "original_index_sha256": view["index_sha256"], "acceptance_eligible": False, "release_proof": False}
