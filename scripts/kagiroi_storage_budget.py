#!/usr/bin/env python3
"""Finite storage budget over Kagiroi and its related local lanes.

`observe_budget` never changes what it measures.  The CLI gate additionally runs
the storage lifecycle's reversible maintenance once when the budget is unmet and
the checkout opted in, then re-measures; `--read-only` keeps the CLI a pure query.

Walking every lane on every call is the cost (#135, #160 E10).  With a
`TreeAccounting` the walk is kept for trees that can change and the last result
is reused for closed lanes: a lane whose lease is released or expired, with no
broker flight, whose cheap fingerprint (broker flight counter, lease, Git head
and index, top-level and `out/` entries) is what it was when it was walked.
Both are read under the lane's broker scheduler lock, before and after the
walk, because a broker raises its flight counter and publishes its active
record under that lock: a start can then not fall between two reads unseen.
That scheduler state can be kept outside the checkout; the guard a broker's
command runs under cannot, so its presence keeps a lane open and the time of
its directory (changed when the guard is taken and when it is given back) is
part of the fingerprint.  A
reused value is at most `max_age_secs` old, and every call walks a few of the
longest-unchecked closed lanes again and reports whether they had changed
without their fingerprint changing.  The checkout itself and every lane with a
live lease, a running flight or no lease are walked every time.  The record
says how much was reused and how old it is; the filesystem's free space is
always read fresh and never comes from this accounting.
"""
import argparse
import copy
from dataclasses import dataclass
import fcntl
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import stat
import sys
import subprocess
from concurrent.futures import ThreadPoolExecutor
import time


REPO = Path(__file__).resolve().parents[1]
PARALLEL = REPO.parent / "parallel-kagiroi"
_DEFAULT_ROOTS = object()


def parse_limit_bytes(value):
    """Canonical finite argv value; neither an ambient setting nor permission."""
    if (not isinstance(value, str) or not value or not value.isascii()
            or not value.isdecimal() or value[0] == "0"
            or len(value) > 19 or int(value) > (1 << 63) - 1):
        raise ValueError("storage_budget_limit_invalid")
    return int(value)


class ExplicitLimitAction(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        if getattr(namespace, self.dest, None) is not None:
            parser.error("storage_budget_limit_duplicate")
        setattr(namespace, self.dest, values)


def add_limit_argument(parser, required=True):
    parser.add_argument("--limit-bytes", required=required, type=parse_limit_bytes,
                        action=ExplicitLimitAction)


@dataclass(frozen=True)
class StorageBudgetPolicy:
    limit_bytes: int

    def __post_init__(self):
        if (not isinstance(self.limit_bytes, int) or isinstance(self.limit_bytes, bool)
                or not 0 < self.limit_bytes <= (1 << 63) - 1):
            raise ValueError("storage_budget_limit_invalid")

    def record(self):
        return {"schema": "kagiroi.storage_budget_policy.v1", "limit_bytes": self.limit_bytes}

    def digest(self):
        return "sha256:" + hashlib.sha256(json.dumps(
            self.record(), sort_keys=True, separators=(",", ":")).encode("ascii")).hexdigest()


def du_bytes(paths):
    """Allocated-block sums of whole trees, one `du` per batch of arguments."""
    sizes = {}
    for start in range(0, len(paths), 64):
        batch = [str(path) for path in paths[start:start + 64]]
        output = subprocess.check_output(["/usr/bin/du", "-sk", *batch], text=True)
        lines = output.rstrip("\n").split("\n")
        if len(lines) != len(batch):
            raise ValueError("storage_budget_du_root_mismatch")
        for line, path in zip(lines, batch):
            blocks, seen = line.split("\t", 1)
            if seen != path:
                raise ValueError("storage_budget_du_root_mismatch")
            sizes[path] = int(blocks) * 1024
    return sizes


ACCOUNTING_SCHEMA = "kagiroi.storage_tree_accounting.v1"


def _local_record(path):
    """Only read bounded metadata files. Never run a helper from a discovered lane."""
    if path.is_symlink() or path.parent.resolve() != path.parent:
        raise ValueError("storage_budget_metadata_link")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        st = os.fstat(fd)
        if (not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_uid != os.geteuid()
                or st.st_mode & 0o022 or st.st_size > (1 << 20)):
            raise ValueError("storage_budget_metadata_invalid")
        record = json.loads(os.read(fd, st.st_size))
    finally:
        os.close(fd)
    if not isinstance(record, dict):
        raise ValueError("storage_budget_metadata_invalid")
    return record


def _managed_lane(lane, recorded_parent):
    try:
        record = _local_record(lane / ".git/kagiroi/parallel-workspace.json")
        # A moved checkout can retain a parent alias in its manifest.
        named = record.get("workspace")
        return (record.get("schema") == "kagiroi.parallel_workspace.v1"
                and record.get("complete") is True and record.get("name") == lane.name
                and isinstance(named, str) and os.path.isabs(named)
                and Path(named).name == lane.name and Path(named).parent.resolve() == recorded_parent)
    except (FileNotFoundError, NotADirectoryError, ValueError, RuntimeError):
        return False


def _configured_lanes(repo, covered):
    """Select only Kagiroi workspaces on the checkout's volume, even in a shared root."""
    try:
        config = _local_record(repo / ".git/kagiroi/storage-lifecycle/auto.json")
    except (FileNotFoundError, NotADirectoryError):
        return None
    raw = config.get("workspace_root")
    if (config.get("schema") != "kagiroi.storage_lifecycle_auto.v2"
            or config.get("enabled") is not True or "workspace_root" not in config
            or (raw is not None and (not isinstance(raw, str) or not os.path.isabs(raw)
                                     or ".." in Path(raw).parts or not Path(raw).name))):
        raise ValueError("storage_budget_workspace_config_invalid")
    if raw is None:
        return None
    root = Path(raw).parent.resolve() / Path(raw).name
    try:
        root_stat = root.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISDIR(root_stat.st_mode):
        raise ValueError("storage_budget_workspace_root_link")
    if any(root.samefile(base) or base in root.parents for base in covered):
        return None
    device = repo.stat().st_dev
    if root_stat.st_dev != device:
        return None

    lanes = []

    def collect(parent, archive_depth=0):
        for lane in sorted(parent.iterdir()):
            st = lane.lstat()
            if (not stat.S_ISDIR(st.st_mode) or st.st_dev != device
                    or any(lane == base or base in lane.parents or lane in base.parents
                           for base in covered)):
                continue
            if parent == root and lane.name == ".released":
                collect(lane, 1)
            elif archive_depth == 1:
                # The archive bucket retains the original manifest and basename.
                collect(lane, 2)
            elif (parent == root and lane.name.startswith("parallel-")
                    and not os.path.lexists(lane / ".git")):
                collect(lane)
            elif _managed_lane(lane, root if archive_depth else parent):
                lanes.append(lane)

    collect(root)
    return root, lanes


class TreeAccounting:
    """Reuses the last walk of closed lanes under a root; see the module text."""

    def __init__(self, state, *, max_age_secs=24 * 3600, revalidate=4,
                 volatile_secs=7 * 24 * 3600, clock=time.time):
        self.state = Path(state)
        if (not all(isinstance(value, int) and not isinstance(value, bool) and value >= 0
                    for value in (max_age_secs, revalidate, volatile_secs))
                or not self.state.is_absolute()):
            raise ValueError("storage_accounting_policy_invalid")
        self.max_age_secs, self.revalidate = max_age_secs, revalidate
        self.volatile_secs, self.clock = volatile_secs, clock

    @staticmethod
    def default(repo):
        """Machine-local state in the checkout's own Git directory, never tracked.

        A directory that is not a checkout has nowhere to keep it: `None`, and
        the caller walks everything.
        """
        git = Path(repo) / ".git"
        if not os.path.lexists(git):
            return None
        if git.is_file():  # A linked worktree names its Git directory in a file.
            head = git.read_text(errors="replace").split("\n", 1)[0]
            if not head.startswith("gitdir: "):
                raise ValueError("storage_accounting_git_directory_invalid")
            git = (Path(repo) / head[len("gitdir: "):]).resolve()
        if git.is_symlink() or not git.is_dir():
            raise ValueError("storage_accounting_git_directory_invalid")
        return TreeAccounting(git / "kagiroi/storage-accounting/v1.json")

    @staticmethod
    def _stat(path):
        try:
            st = os.lstat(path)
        except OSError:
            return None
        return [st.st_dev, st.st_ino, st.st_mode, st.st_size, st.st_mtime_ns]

    @staticmethod
    def _bytes(path, limit=1 << 16):
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except OSError:
            return None
        try:
            data = os.read(fd, limit + 1)
        finally:
            os.close(fd)
        return None if len(data) > limit else hashlib.sha256(data).hexdigest()

    # Where a broker's singleflight guard lives.  It is derived from the
    # checkout's Git directory and from nothing a flight can configure; the
    # guard directory is made in it before a flight's command starts and
    # removed after it ends, which changes this directory's time both times.
    GUARD = ".git/kagiroi/build-singleflight"

    def closed(self, unit, now):
        """Why a lane's last walk may not be reused, or None when it is closed."""
        if not (unit / ".git").is_dir() or (unit / ".git").is_symlink():
            return "not_a_repository"
        if os.path.lexists(unit / ".git/kagiroi/build-broker/active.json"):
            return "broker_flight_active"
        # A broker may keep its scheduler state elsewhere
        # (`KAGIROI_BUILD_BROKER_STATE_DIR`); the guard its command runs under
        # is always here, in the checkout's own Git directory.
        if os.path.lexists(unit / self.GUARD / "repository.lock"):
            return "broker_command_running"
        try:
            lease = _local_record(unit / ".git/kagiroi/parallel-workspace-lease.json")
        except (OSError, ValueError):
            return "lease_unreadable_or_absent"
        expires = lease.get("lease_expires_at_unix")
        if lease.get("state") == "released":
            return None
        if lease.get("state") == "active" and isinstance(expires, int) and expires < now:
            return None
        return "lease_live"

    def observe(self, unit, now):
        """`(why the lane's walk may not be reused, or None; its fingerprint, or
        None)`, read while holding the lane's broker scheduler lock.

        A broker starts a flight under that lock: it raises the flight counter
        first and publishes `active.json` last.  Read without the lock, the
        time in between looks like a closed lane with its new counter, and a
        walk taken then would stay "valid" for whatever the flight writes
        afterwards.  With the lock held (shared, never waited for) the state
        read is from before a start or from after its publication.  A lock
        that is busy means someone is starting or changing the lane: not
        reusable.  A lane that never had a flight has no lock file; nothing
        is created in it, and the absence is part of the fingerprint, so the
        first flight (which creates the file) changes it.

        The scheduler state read here is the default one.  A flight whose
        broker was pointed at another state root is seen through its
        singleflight guard instead (`closed`, `fingerprint`): making and
        removing the guard is one step each, so there is no state in between
        to be mistaken for a closed lane."""
        path = unit / ".git/kagiroi/build-broker/scheduler-v2.lock"
        if (unit / "out").is_symlink() or path.parent.resolve() != path.parent:
            return "linked_metadata", None
        try:
            lock = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        except FileNotFoundError:
            lock = None
        except OSError:
            return "scheduler_lock_unreadable", None
        try:
            scheduler = None
            if lock is not None:
                st = os.fstat(lock)
                if not stat.S_ISREG(st.st_mode):
                    return "scheduler_lock_unreadable", None
                try:
                    fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
                except OSError:
                    return "scheduler_busy", None
                scheduler = [st.st_dev, st.st_ino]
            # The fingerprint is still taken before the lane is found closed.
            mark = self.fingerprint(unit, scheduler)
            reason = self.closed(unit, now)
            return reason, (None if reason else mark)
        finally:
            if lock is not None:
                os.close(lock)

    def fingerprint(self, unit, scheduler=None):
        """Everything a cooperating writer changes when it changes the lane.
        `scheduler` is the identity of the scheduler lock the caller holds."""
        outputs = unit / "out"
        try:
            children = sorted(os.listdir(outputs))
        except OSError:
            children = []
        if len(children) > 512:
            return None
        record = {
            "root": self._stat(unit),
            "scheduler": scheduler,
            "guard": self._stat(unit / self.GUARD),
            "flights": self._bytes(unit / ".git/kagiroi/build-broker/lease-epoch"),
            "lease": self._bytes(unit / ".git/kagiroi/parallel-workspace-lease.json"),
            "head": self._bytes(unit / ".git/HEAD"),
            "index": self._stat(unit / ".git/index"),
            "objects": [self._stat(unit / ".git/objects"), self._stat(unit / ".git/objects/pack")],
            "top": [self._stat(unit / name) for name in ("out", "dist", "target", ".git")],
            "out": [[name, self._stat(outputs / name)] for name in children],
        }
        return hashlib.sha256(json.dumps(record, sort_keys=True).encode()).hexdigest()

    def _load(self):
        try:
            with open(self.state) as stream:
                record = json.load(stream)
        except (OSError, ValueError):
            return {}
        if (not isinstance(record, dict) or record.get("schema") != ACCOUNTING_SCHEMA
                or not isinstance(record.get("trees"), dict)):
            return {}
        return record["trees"]

    def _save(self, trees):
        self.state.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        lock = os.open(self.state.parent / "lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
        try:
            fcntl.flock(lock, fcntl.LOCK_EX)
            temp = self.state.with_name(self.state.name + f".tmp.{os.getpid()}")
            with open(temp, "w") as stream:
                json.dump({"schema": ACCOUNTING_SCHEMA, "role": "local_storage_maintenance",
                           "acceptance_eligible": False, "release_proof": False,
                           "trees": trees}, stream, sort_keys=True)
                stream.flush()
                os.fsync(stream.fileno())
            os.replace(temp, self.state)
        finally:
            os.close(lock)

    def units(self, root):
        """Lanes under a root; one level of `parallel-<lane>` holders is opened."""
        units, loose = [], 0
        for name in sorted(os.listdir(root)):
            path = root / name
            if path.is_symlink() or not path.is_dir():
                loose += os.lstat(path).st_blocks * 512
            elif name.startswith("parallel-") and not (path / ".git").exists():
                inner = [path / child for child in sorted(os.listdir(path))]
                units += [child for child in inner if child.is_dir() and not child.is_symlink()]
                loose += sum(os.lstat(child).st_blocks * 512 for child in inner
                             if child.is_symlink() or not child.is_dir())
            else:
                units.append(path)
        return units, loose

    def measure(self, root, *, before_save=None, selected=None):
        """Total allocated bytes under `root` and how they were obtained."""
        now = int(self.clock())
        known = self._load()
        units, loose = self.units(root) if selected is None else (selected, 0)
        trees, walk, reusable = {}, {}, []
        for unit in units:
            key = str(unit)
            reason, mark = self.observe(unit, now)
            old = known.get(key)
            if reason is None and mark is None:
                reason = "too_many_outputs"
            elif reason is None and not isinstance(old, dict):
                reason = "not_walked_before"
            elif reason is None and old.get("volatile_until", 0) > now:
                reason = "changed_without_fingerprint_before"
            elif reason is None and old.get("fingerprint") != mark:
                reason = "fingerprint_changed"
            elif reason is None and now - old.get("walked_at", 0) > self.max_age_secs:
                reason = "walk_too_old"
            if reason is None:
                reusable.append((old.get("checked_at", old["walked_at"]), key))
                trees[key] = dict(old)
            else:
                walk[key] = (reason, mark)
        # The closed lanes that went longest without a walk are walked again.
        checks = {key for _, key in sorted(reusable)[:self.revalidate]}
        sizes = du_bytes([Path(key) for key in [*walk, *sorted(checks)]])

        def still(key, mark):
            """The lane was closed and unchanged across the walk: only then is
            its size the size of a closed lane, fit to be reused."""
            return mark is not None and self.observe(Path(key), int(self.clock())) == (None, mark)

        reasons, mismatches, moved = {}, [], 0
        for key, (reason, mark) in walk.items():
            reasons[reason] = reasons.get(reason, 0) + 1
            if mark is not None and not still(key, mark):
                mark, moved = None, moved + 1
            entry = {"bytes": sizes[key], "walked_at": now, "checked_at": now, "fingerprint": mark}
            if isinstance(known.get(key), dict) and known[key].get("volatile_until", 0) > now:
                entry["volatile_until"] = known[key]["volatile_until"]
            trees[key] = entry
        for key in checks:
            if not still(key, trees[key]["fingerprint"]):
                # It was opened or changed during the walk: a size of a lane
                # in motion, kept for this total only.
                trees[key].update(bytes=sizes[key], walked_at=now, checked_at=now,
                                  fingerprint=None)
                moved += 1
                continue
            if sizes[key] != trees[key]["bytes"]:
                mismatches.append({"path": key, "reused_bytes": trees[key]["bytes"],
                                   "walked_bytes": sizes[key]})
                trees[key]["volatile_until"] = now + self.volatile_secs
            trees[key].update(bytes=sizes[key], walked_at=now, checked_at=now)
        reused = [key for _, key in reusable if key not in checks]
        if trees != known:
            if before_save is not None:
                before_save()
            self._save(trees)
        return sum(entry["bytes"] for entry in trees.values()) + loose, {
            "basis": "closed_lane_reuse_bound_to_fingerprint_and_age",
            "trees": len(units), "walked": len(walk), "walk_reasons": reasons,
            "reused": len(reused), "reused_bytes": sum(trees[key]["bytes"] for key in reused),
            "oldest_reused_walk_age_secs": max(
                (now - trees[key]["walked_at"] for key in reused), default=0),
            "revalidated": len(checks), "revalidation_mismatches": mismatches,
            "changed_during_walk": moved,
            "max_age_secs": self.max_age_secs,
            "undetected_until_revalidation": "writes into a closed lane that change neither "
                                             "its broker flight counter, lease, Git head/index "
                                             "nor a top-level or out/ entry",
        }


def observe_budget(reserve_bytes=0, repo=REPO, parallel=_DEFAULT_ROOTS, *, policy, accounting=None):
    """Shared conservative allocated-byte observation; does not create a lease.

    Without `accounting` every tree is walked.  With one, closed lanes under
    `parallel` reuse their last walk as `TreeAccounting` allows; `repo` is
    always walked. Explicit roots (including None) are the caller's exact scope.
    The default also counts managed lanes under the local lifecycle root.
    """
    if not isinstance(policy, StorageBudgetPolicy):
        raise ValueError("storage_budget_policy_required")
    if (not isinstance(reserve_bytes, int) or isinstance(reserve_bytes, bool)
            or not 0 <= reserve_bytes <= policy.limit_bytes):
        raise ValueError("storage_budget_reservation_invalid")
    if accounting is not None and not isinstance(accounting, TreeAccounting):
        raise ValueError("storage_accounting_policy_invalid")
    default_roots = parallel is _DEFAULT_ROOTS
    if default_roots:
        parallel = repo.parent / PARALLEL.name
        if parallel == repo:
            parallel = None
    roots = [repo] + ([parallel] if parallel is not None and parallel.exists() else [])
    for root in roots:
        if root.is_symlink() or root.resolve() != root or not root.is_dir():
            raise ValueError("storage_budget_root_invalid")
    configured = _configured_lanes(repo, roots) if default_roots else None
    # du keeps its hard-link set per invocation. Preserve those exact
    # invocations and finish the main walk before writing its accounting file.
    disjoint = (len(roots) == 2 and repo != parallel
                and repo not in parallel.parents and parallel not in repo.parents)
    if disjoint and accounting is not None:
        with ThreadPoolExecutor(max_workers=1) as walker:
            main_walk = walker.submit(du_bytes, [repo])
            total, how = accounting.measure(parallel, before_save=main_walk.result)
            main_size = main_walk.result()[str(repo)]
        entries = [{"path": str(repo), "allocated_block_sum_bytes": main_size},
                   {"path": str(parallel), "allocated_block_sum_bytes": total, "accounting": how}]
    else:
        entries = []
        for root in roots:
            if accounting is not None and root is not repo:
                total, how = accounting.measure(root)
                entries.append({"path": str(root), "allocated_block_sum_bytes": total,
                                "accounting": how})
            else:
                entries.append({"path": str(root),
                                "allocated_block_sum_bytes": du_bytes([root])[str(root)]})
    if configured:
        root, lanes = configured
        entry = {"path": str(root), "scope": "managed_lanes_only", "lane_count": len(lanes)}
        if accounting is None:
            size = sum(du_bytes(lanes).values())
        else:
            # Keep each root's closed-lane cache across calls to measure().
            scoped = copy.copy(accounting)
            scoped.state = accounting.state.with_name("workspace-" + accounting.state.name)
            size, entry["accounting"] = scoped.measure(root, selected=lanes)
        entry["allocated_block_sum_bytes"] = size
        entries.append(entry)
    total = sum(entry["allocated_block_sum_bytes"] for entry in entries)
    fs = os.statvfs(repo)
    # Sibling builds and unrelated writers can exhaust this filesystem
    # even when the measured checkout is below its own approved limit.
    available = fs.f_bavail * fs.f_frsize
    limit_met = total + reserve_bytes <= policy.limit_bytes
    growth_fits = available >= reserve_bytes
    record = {
        "schema": "kagiroi.related_storage_budget.v1",
        "role": "local_storage_maintenance",
        "effect_class": "read_only_storage_query",
        "limit_bytes": policy.limit_bytes,
        "budget_policy": policy.record(),
        "budget_policy_digest": policy.digest(),
        "roots": entries,
        "allocated_block_sum_bytes": total,
        "reserved_growth_bytes": reserve_bytes,
        "checkout_limit_met": limit_met,
        "filesystem_headroom_met": growth_fits,
        "budget_met": limit_met and growth_fits,
        "remaining_budget_bytes": policy.limit_bytes - total - reserve_bytes,
        "filesystem_available_bytes": available,
        "closed_lane_walks_reused": accounting is not None,
        "cold_archives_and_hidden_worktrees_included": True,
        "apfs_shared_extents_may_be_counted_more_than_once": True,
        "deletion_performed": False,
        "acceptance_eligible": False,
        "release_proof": False,
        "direct_merge": False,
    }
    return record


def unmet_maintenance(repo=REPO):
    """Reversible kinds only; irreversible reclaim stays an approved explicit apply."""
    try:
        spec = importlib.util.spec_from_file_location(
            "kagiroi_storage_lifecycle_for_budget",
            Path(__file__).resolve().parent / "kagiroi_storage_lifecycle.py")
        lifecycle = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(lifecycle)
        return lifecycle.maintain(repo, "budget-unmet")
    except Exception as error:  # The gate result stays fail-closed on the re-measure.
        return {"performed": False, "skip_reason": "maintenance_error:" + type(error).__name__
                + ":" + str(error)}


def maintenance_summary(record):
    keys = ("performed", "skip_reason", "applied", "kept", "reclaimed_estimate_bytes",
            "deadline_reached", "run", "deferred_irreversible")
    return {key: record[key] for key in keys if key in record}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    add_limit_argument(parser)
    parser.add_argument("--reserve-bytes", type=int, default=0)
    parser.add_argument("--artifact-dir", type=Path)
    parser.add_argument("--read-only", action="store_true",
                        help="Never run reversible lifecycle maintenance when unmet")
    parser.add_argument("--full-walk", action="store_true",
                        help="Walk every lane instead of reusing the last walk of closed ones")
    args = parser.parse_args()
    policy = StorageBudgetPolicy(args.limit_bytes)
    if not 0 <= args.reserve_bytes <= policy.limit_bytes:
        parser.error(f"reserve-bytes must be between zero and {policy.limit_bytes} bytes")
    accounting = None if args.full_walk else TreeAccounting.default(REPO)
    record = observe_budget(args.reserve_bytes, policy=policy, accounting=accounting)
    if not record["budget_met"] and not args.read_only:
        maintenance = unmet_maintenance()
        if maintenance.get("performed"):
            initial = record
            # Maintenance removes and compresses inside closed lanes without
            # changing their fingerprint: the re-measure walks everything.
            record = observe_budget(args.reserve_bytes, policy=policy)
            record["initial_observation"] = {key: initial[key] for key in (
                "allocated_block_sum_bytes", "budget_met", "remaining_budget_bytes")}
            record["effect_class"] = "storage_query_with_reversible_lifecycle_maintenance"
            record["deletion_performed"] = maintenance.get("applied", 0) > 0
        record["maintenance"] = maintenance_summary(maintenance)
    if args.artifact_dir:
        destination = args.artifact_dir.absolute()
        if destination.resolve() != destination or REPO / "out" not in destination.parents:
            raise SystemExit("storage_budget_artifact_path_invalid")
        destination.mkdir(mode=0o700)
        with (destination / "budget.json").open("x") as stream:
            json.dump(record, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
    print(json.dumps(record, ensure_ascii=False))
    return 0 if record["budget_met"] else 2


if __name__ == "__main__":
    if sys.argv[1:2] == ["fixed-task"]:
        spec = importlib.util.spec_from_file_location(
            "kagiroi_fixed_task_storage", REPO / "scripts/kagiroi_fixed_task_storage.py")
        fixed = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(fixed)
        raise SystemExit(fixed.main(sys.argv[2:], add_limit_argument))
    raise SystemExit(main())
