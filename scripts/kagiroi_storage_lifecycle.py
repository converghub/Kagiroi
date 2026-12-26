#!/usr/bin/env python3
"""Reference-derived storage lifecycle for Kagiroi local outputs.

`plan` is read-only.  It derives what must stay raw from the references that
already exist (tracked files at HEAD, the source checkout's docs, commit
messages, other review artifacts and parallel workspace leases) and proposes
bounded actions:

- review/run bulk binaries -> lossless gzip into a content-addressed cold store
  with a per-file restore stub (SHA-verified before the original is unlinked);
  a rootfs embedded in a kernel image becomes a reference to the session's
  rootfs object instead of a second and third copy;
- stale Cargo unit variants -> regenerable cache deletion;
- released/expired clean parallel workspaces -> reclaim (owner changes kept);
  a closed lane's build outputs are dropped and its bulk evidence and compat
  rootfs copy go to the source's cold store, where identical bytes from every
  lane share one object.  Lanes are found by their manifests, including lanes
  that other lanes created (`parallel-<lane>/<lane>`) and sibling roots;
- unreferenced cold review sessions -> irreversible deletion;
- a released Task lane (lease owner `kagiroi-task:<id>`) -> irreversible
  deletion, planned for that one lane only after the Task's own copies of its
  cycle evidence are named: every lane path that evidence refers to is
  recorded in the plan with its digest, so no reference dangles silently.
  The plan's one walk of the lane also records its listing, and the apply
  removes the lane from that listing, listing again only a directory that
  changed since the plan (#195).

`apply` executes only the kinds named on argv from a plan bound by its SHA-256,
re-checking every identity before each effect.  This is local maintenance:
it never grants acceptance, release proof, direct merge, or execution authority.
"""

import sys

# Heavy modules are imported where they are used: both brokers run this helper
# synchronously at every flight end (`maintain --trigger flight-end`), and the
# free-space-healthy skip there needs only json, os and pathlib.

if __name__ == "__main__" and (not sys.flags.isolated or not sys.flags.no_site):
    sys.stderr.write("use python3 -I -S for storage lifecycle\n")
    raise SystemExit(64)

from contextlib import contextmanager
from contextvars import ContextVar
import errno
import fcntl
import gzip
import hashlib
import json
import mmap
import os
from pathlib import Path
import re
import stat
import time
import types

# The clock a Task-lane scope's sections are stamped with, the one the Task
# runtime stamps its child's start and confirmed exit with (#195), so that
# both records lie on one time line.
CLOCK, CLOCK_NAME = ((time.CLOCK_UPTIME_RAW, "CLOCK_UPTIME_RAW") if hasattr(time, "CLOCK_UPTIME_RAW")
                     else (time.CLOCK_MONOTONIC, "CLOCK_MONOTONIC"))
# When this helper had loaded (after interpreter start-up and its imports).
PROCESS_STARTED_NS = time.clock_gettime_ns(CLOCK)

PLAN_SCHEMA = "kagiroi.storage_lifecycle_plan.v1"
STUB_SCHEMA = "kagiroi.storage_lifecycle_cold_stub.v1"
RESULT_SCHEMA = "kagiroi.storage_lifecycle_result.v1"
JOURNAL_SCHEMA = "kagiroi.storage_lifecycle_journal.v1"
STUB_SUFFIX = ".cold.json"
COLD_ROOT = Path("out/cold/lifecycle-v1")
BULK_MIN_BYTES = 64 * 1024 * 1024
MAX_TEXT_REFERENCE_BYTES = 4 * 1024 * 1024
MAX_PLAN_AGE_SECONDS = 24 * 3600
MAX_POLICY_DAYS = 3650
CHUNK_BYTES = 1024 * 1024
SEARCH_PREFIX_BYTES = 1024 * 1024
KINDS = ("review_bulk_compress", "run_bulk_compress", "cargo_stale_variant",
         "workspace_retire", "workspace_cargo_drop", "workspace_output_drop",
         "workspace_bulk_compress", "review_session_retire", "task_lane_retire",
         "evidence_bulk_expire", "xtask_placement_retire", "xtask_origin_collect",
         "xtask_staging_collect", "dependency_area_collect", "task_lane_payload_retire")
# Kinds a plan examines only when it is asked for them by name.
EXPLICIT_ONLY_KINDS = frozenset({"task_lane_retire", "evidence_bulk_expire",
                                 "xtask_placement_retire", "xtask_origin_collect",
                                 "xtask_staging_collect", "dependency_area_collect", "task_lane_payload_retire"})
# Kinds planned from one Task lane, each alone (`--task-lane`, `--task-owner`).
TASK_LANE_KINDS = frozenset({"task_lane_retire", "xtask_placement_retire", "task_lane_payload_retire"})
# Kinds of a lanes root's xtask origin store (`--xtask-origin-store`, #195).
XTASK_STORE_KINDS = frozenset({"xtask_origin_collect", "xtask_staging_collect"})
# `evidence_bulk_expire`: what a verification run recorded stays (its small
# files); the large files it copied or produced go after a retention period.
EVIDENCE_EXPIRE_MIN_BYTES = 1024 * 1024
EXPIRED_MANIFEST = ".expired-bulk.v1.jsonl"
EXPIRED_SCHEMA = "kagiroi.storage_lifecycle_expired_bulk.v1"
# Cold objects that only backed expired evidence are listed here when they go.
EXPIRED_OBJECTS = "expired-objects.v1.jsonl"
COLD_STUB_SCAN_TTL_SECONDS = 60
_COLD_STUB_SCANS = {}
COLD_STORE_LOCK = "store.lock"
COLD_REFERENCES = "references.v1.jsonl"
COLD_LOCK_WAIT_SECONDS = 120
EFFECTS = {"review_bulk_compress": "lossless_compress", "run_bulk_compress": "lossless_compress",
           "cargo_stale_variant": "regenerable_cache_delete",
           "workspace_cargo_drop": "regenerable_cache_delete",
           "workspace_output_drop": "regenerable_cache_delete",
           "workspace_bulk_compress": "lossless_compress",
           "workspace_retire": "irreversible_delete",
           "review_session_retire": "irreversible_delete",
           "task_lane_retire": "irreversible_delete",
           "task_lane_payload_retire": "irreversible_delete",
           "evidence_bulk_expire": "irreversible_delete",
           "xtask_placement_retire": "irreversible_delete",
           "xtask_origin_collect": "irreversible_delete",
           "xtask_staging_collect": "irreversible_delete",
           "dependency_area_collect": "irreversible_delete"}
# Existing keepers from the bounded compaction contract stay raw and present.
PROTECTED_REVIEW = frozenset({"gtk-metal-selection68-session", "cache", "cold"})
PROTECTED_RUN = frozenset({"build-broker", "bounded-storage-v1"})
COMPRESSED_SUFFIXES = (".gz", ".zst", ".xz", ".bz2", ".zip", ".tgz", ".lz4")
REFERENCE = re.compile(r"out/(?:review|run)/[A-Za-z0-9._+/-]+")
GIT_REFERENCE = "out/(review|run)/[A-Za-z0-9._+/-]+"
RUN_FAMILY = re.compile(r"(.+)-([0-9a-f]{64})\Z")
SHA256 = re.compile(r"[0-9a-f]{64}\Z")
CARGO_UNIT = re.compile(r"(.+)-([0-9a-f]{16})\Z")
CARGO_DEP = re.compile(r".+-([0-9a-f]{16})(?:\..+)?\Z")
INCREMENTAL = re.compile(r"(.+)-([0-9a-z]{10,16})\Z")
REVERSIBLE_KINDS = ("review_bulk_compress", "run_bulk_compress", "cargo_stale_variant",
                    "workspace_cargo_drop", "workspace_output_drop", "workspace_bulk_compress")
AUTO_SCHEMA = "kagiroi.storage_lifecycle_auto.v2"
# How this helper validates `kinds` in an auto config.  Helpers without this
# marker accept only a config whose kinds equal their REVERSIBLE_KINDS exactly;
# lane creation reads it statically before writing an inherited config.
AUTO_KINDS_RULE = "reversible_subset"
AUTO_DIR = Path(".git/kagiroi/storage-lifecycle")
AUTO_RUNS = Path("out/run/storage-lifecycle/auto")
AUTO_RUNS_KEPT = 20
TRIGGERS = ("flight-end", "budget-unmet")
MAX_AUTO_SECONDS = 4 * 3600
MAX_AUTO_INTERVAL_SECONDS = 7 * 86400
MAINTENANCE_DEADLINE = ContextVar("storage_maintenance_deadline", default=None)
TASK_LANE_BUDGET = ContextVar("storage_task_lane_budget", default=None)
# What the entry units of a Task-lane budget are spent on (#195), recorded in
# its `directory_entries_by_category`.  Accounting only: it changes no limit.
CHARGE_CATEGORY = ContextVar("storage_charge_category", default="other")
# Where a Task-lane scope's time went, by the same categories (#195): each
# stretch of one category with its start and end on CLOCK, the entry units
# and bytes it charged, and what remained of the time, entry and byte limits
# when it ended; and the total per category.  A run that comes close to its
# deadline shows which section (process inventory, lease and lane checks,
# evidence, removal, journal) took the time.  Accounting only: it changes no
# limit.  Sections of the user-facing grouping:
#   process and lease checks: process_inventory, checkout_guard, lane_metadata
#   evidence read, hash and inventory: plan, evidence, references, lane_walk
#   file removal: lane_removal (cold_registry: the store's release record)
#   journal and result save: journal; then from `snapshot_ns` (the result's
#   own save) to the exit the runtime confirms
PHASE_CLOCK = ContextVar("storage_phase_clock", default=None)
MAX_TIMELINE = 64
# The listing a task_lane_retire plan records of its lane (#195), so that the
# apply removes the lane without listing again every directory whose listing
# has not changed since the plan.
TASK_LANE_INVENTORY = "kagiroi.storage_lifecycle_task_lane_inventory.v1"
MAX_TASK_LANE_INVENTORY_BYTES = 32 * 1024 * 1024
FLIGHT_END_KINDS = ("cargo_stale_variant", "workspace_cargo_drop", "workspace_output_drop")
# Build outputs that a closed lane regenerates on its next build.  Source, Git,
# evidence and the compat rootfs input are never in this list.
WORKSPACE_OUTPUTS = ("out/cargo-recovery-orchestrator", "out/images", "out/swiftpm", "out/wasm",
                     "out/cache/fixed-vm-bulk-v1", "out/uefi.img", "out/uefi-aarch64.img",
                     "target/uefi.img", "target/uefi-aarch64.img")
# How long a lane must have done no work (no commit, branch switch or flight)
# before its regenerable outputs may go while it still exists: when its lease
# has expired, or when its lease is active but its commit is already in the
# source.  A policy may set `cache_idle_hours`; this is the value without one.
CACHE_IDLE_HOURS = 24
MAX_CACHE_IDLE_HOURS = 24 * 366
# A lane kept warm on purpose (a verifier that reuses its outputs between
# merges) says so with this file; while its lease is active its outputs stay.
OUTPUT_HOLD = Path(".git/kagiroi/storage-lifecycle/keep-outputs")
# Lane bulk that is compressed into the source cold store instead of deleted.
WORKSPACE_BULK_ROOTS = ("out/review", "out/run", "dist/compat")
# Directories directly under the workspace root, or beside the source, that
# hold lanes created from another lane (`parallel-<lane>/<lane>`).
LANE_CONTAINER_PREFIX = "parallel-"
FALSE_FLAGS = {"acceptance_eligible": False, "release_proof": False, "direct_merge": False}
# A Task lane's lease owner (#148): the Task runtime creates and releases it.
TASK_OWNER_PREFIX = "kagiroi-task:"
# A relative path in a Task's cycle evidence that names something in its lane.
TASK_LANE_REFERENCE = re.compile(r"(?:out|target)/[A-Za-z0-9._+/-]+\Z")

_WORKSPACE = None


def workspace():
    """kagiroi_parallel_workspace.py, loaded once on first use."""
    global _WORKSPACE
    if _WORKSPACE is None:
        import importlib.util
        spec = importlib.util.spec_from_file_location(
            "kagiroi_parallel_workspace_for_lifecycle",
            Path(__file__).resolve().parent / "kagiroi_parallel_workspace.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        _WORKSPACE = module
    return _WORKSPACE


def __getattr__(name):
    # `LIFECYCLE.WORKSPACE` from importers keeps working (PEP 562).
    if name == "WORKSPACE":
        return workspace()
    raise AttributeError("module %r has no attribute %r" % (__name__, name))


class LifecycleError(RuntimeError):
    pass


class MaintenanceDeadline(LifecycleError):
    pass


class MaintenanceBudgetExceeded(LifecycleError):
    pass


class PartialDeletion(LifecycleError):
    """Something irreversible happened before the action failed: `removed`
    entries are gone, or (with any count) an entry is no longer under its
    name.  `summary` is what a Task-lane removal recorded up to the failure
    (#160 E11a)."""
    def __init__(self, cause, removed, summary=None):
        super().__init__(str(cause))
        self.cause, self.removed, self.summary = cause, removed, summary or {}


def stop_class(error):
    """A stable name for what stopped an action (#160 E11a): the scope's own
    bound (`deadline`, `budget`), an OS error by its errno name (`EACCES`),
    or the reason a check refused."""
    cause = error.cause if isinstance(error, PartialDeletion) else error
    if isinstance(cause, MaintenanceDeadline):
        return "deadline"
    if isinstance(cause, MaintenanceBudgetExceeded):
        return "budget"
    if isinstance(cause, OSError):
        return errno.errorcode.get(cause.errno or 0, "unknown")
    if isinstance(cause, LifecycleError):
        return str(cause).split(":", 1)[0] or "unknown"
    return type(cause).__name__


class CrossesFilesystem(LifecycleError):
    """A directory of the lane on another filesystem (`path`, names)."""
    def __init__(self, path):
        super().__init__("task_lane_crosses_filesystem")
        self.path = path


class Displaced(LifecycleError):
    """An entry was moved to a private name and could not be put back."""


@contextmanager
def task_lane_budget(kinds, max_hash_bytes=None, max_directory_entries=None, max_seconds=None):
    """Opt-in Task-only cooperative bounds, never an execution authority.

    Bytes are charged for input reads and hashing (including repeated reads).
    Entries conservatively include metadata/JSON/reference visits and delete
    operations as well as directory enumeration. Output evidence is exempt so
    exhaustion cannot prevent an attempt to preserve the journal and result.
    Checkpoints cannot preempt one OS metadata/read/fsync or JSON codec call;
    this is not a hard wall-clock or filesystem-operation latency guarantee.
    """
    limits = (max_hash_bytes, max_directory_entries, max_seconds)
    if all(value is None for value in limits):
        yield
        return
    require(all(isinstance(value, int) and not isinstance(value, bool) and value >= 0
                for value in limits), "task_lane_budget_requires_all_three_non_negative_limits")
    require(set(kinds or ()) in ({"task_lane_retire"}, {"task_lane_payload_retire"}), "task_lane_budget_kind_required")
    require(TASK_LANE_BUDGET.get() is None, "task_lane_budget_nested_scope")
    budget = {"hash_bytes": 0, "directory_entries": 0,
              "max_hash_bytes": max_hash_bytes, "max_directory_entries": max_directory_entries,
              "max_seconds": max_seconds, "directory_entries_by_category": {}}
    deadline = time.monotonic() + max_seconds
    previous = MAINTENANCE_DEADLINE.get()
    token = TASK_LANE_BUDGET.set(budget)
    deadline_token = MAINTENANCE_DEADLINE.set(min(previous, deadline)
                                             if previous is not None else deadline)
    started = time.clock_gettime_ns(CLOCK)
    effective = MAINTENANCE_DEADLINE.get()
    clock_token = PHASE_CLOCK.set({
        "category": CHARGE_CATEGORY.get(), "since": started, "started": started,
        "deadline": started + int((effective - time.monotonic()) * 1e9),
        "entries": 0, "bytes": 0, "spent": {}, "timeline": [], "dropped": 0})
    try:
        yield
    except LifecycleError as error:
        error.maintenance_budget = budget_snapshot()
        raise
    finally:
        PHASE_CLOCK.reset(clock_token)
        MAINTENANCE_DEADLINE.reset(deadline_token)
        TASK_LANE_BUDGET.reset(token)


def phase_switch(category):
    """Closes the current section (see PHASE_CLOCK) and makes `category`
    current.  Outside a Task-lane scope it does nothing."""
    clock, budget = PHASE_CLOCK.get(), TASK_LANE_BUDGET.get()
    if clock is None or budget is None:
        return
    now = time.clock_gettime_ns(CLOCK)
    current, since = clock["category"], clock["since"]
    entries = budget["directory_entries"] - clock["entries"]
    charged = budget["hash_bytes"] - clock["bytes"]
    clock["spent"][current] = clock["spent"].get(current, 0) + now - since
    timeline = clock["timeline"]
    if timeline and timeline[-1]["section"] == current and timeline[-1]["end_ns"] == since:
        section = timeline[-1]
    elif now > since or entries or charged:
        section = {"section": current, "start_ns": since, "entries": 0, "hash_bytes": 0}
        if len(timeline) < MAX_TIMELINE:
            timeline.append(section)
        else:
            clock["dropped"] += 1
    else:
        section = None
    if section is not None:
        section["end_ns"] = now
        section["entries"] += entries
        section["hash_bytes"] += charged
        section["remaining_ms"] = (clock["deadline"] - now) // 1_000_000
        section["remaining_entries"] = budget["max_directory_entries"] - budget["directory_entries"]
        section["remaining_hash_bytes"] = budget["max_hash_bytes"] - budget["hash_bytes"]
    clock.update(category=category, since=now, entries=budget["directory_entries"],
                 bytes=budget["hash_bytes"])


def budget_snapshot():
    """The Task-lane scope's budget with its `timing` up to now, or None
    outside a scope."""
    budget = TASK_LANE_BUDGET.get()
    if budget is None:
        return None
    clock = PHASE_CLOCK.get()
    if clock is not None:
        phase_switch(clock["category"])
        budget["timing"] = {
            "clock": CLOCK_NAME, "process_started_ns": PROCESS_STARTED_NS,
            "scope_started_ns": clock["started"], "deadline_ns": clock["deadline"],
            "snapshot_ns": clock["since"], "wall_ms": (clock["since"] - clock["started"]) // 1_000_000,
            "wall_ms_by_section": {name: spent // 1_000_000
                                   for name, spent in sorted(clock["spent"].items())},
            "timeline": [dict(section) for section in clock["timeline"]],
            "timeline_dropped": clock["dropped"]}
    return dict(budget)


def checkpoint(entries=0, byte_count=0):
    remaining_seconds()
    budget = TASK_LANE_BUDGET.get()
    if budget is not None:
        for name, amount in (("hash_bytes", byte_count), ("directory_entries", entries)):
            if budget[name] + amount > budget["max_" + name]:
                raise MaintenanceBudgetExceeded("maintenance_" + name + "_exhausted")
            budget[name] += amount
        if entries:
            categories = budget["directory_entries_by_category"]
            category = CHARGE_CATEGORY.get()
            categories[category] = categories.get(category, 0) + entries


@contextmanager
def charged_as(category):
    """Entry units charged, and time spent, inside are recorded under
    `category` (a nested category's time is its own, not the outer one's)."""
    outer = CHARGE_CATEGORY.get()
    phase_switch(category)
    token = CHARGE_CATEGORY.set(category)
    try:
        yield
    finally:
        CHARGE_CATEGORY.reset(token)
        phase_switch(outer)


def input_chunks(stream, size):
    """Charge before each bounded read; even short reads reserve their cost."""
    left = size
    while left:
        count = min(CHUNK_BYTES, left)
        checkpoint(byte_count=count)
        chunk = stream.read(count)
        checkpoint()
        if not chunk:
            break
        left -= len(chunk)
        yield chunk


def input_bytes(path):
    checkpoint(entries=1)
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    with os.fdopen(descriptor, "rb") as stream:
        before = os.fstat(stream.fileno())
        require(stat.S_ISREG(before.st_mode), "maintenance_input_not_regular")
        raw = b"".join(input_chunks(stream, before.st_size))
        after = os.fstat(stream.fileno())
        require(file_identity(before) == file_identity(after)
                and before.st_ctime_ns == after.st_ctime_ns and len(raw) == before.st_size,
                "maintenance_input_changed")
    checkpoint()
    return raw


def json_values(document):
    """Iterative, charged visits: neither deep nor wide JSON bypasses limits."""
    stack = [iter((document,))]
    while stack:
        checkpoint()
        try:
            value = next(stack[-1])
        except StopIteration:
            stack.pop()
            continue
        checkpoint(entries=1)
        yield value
        if isinstance(value, dict):
            stack.append(iter(value.values()))
        elif isinstance(value, list):
            stack.append(iter(value))


def input_json(raw, strings=None):
    """Parse and visit every value once (charged); the string values are
    appended to `strings` when it is given, so a caller that needs them does
    not visit the document a second time."""
    checkpoint()
    try:
        value = json.loads(raw)
    except RecursionError as error:
        raise LifecycleError("maintenance_json_too_deep") from error
    for item in json_values(value):
        if strings is not None and isinstance(item, str):
            strings.append(item)
    checkpoint()
    return value


def remaining_seconds():
    deadline = MAINTENANCE_DEADLINE.get()
    if deadline is None:
        return None
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise MaintenanceDeadline("maintenance_deadline_reached")
    return remaining


def require(condition, reason):
    if not condition:
        raise LifecycleError(reason)


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def sha256_bytes(data):
    digest = hashlib.sha256()
    checkpoint()
    view = memoryview(data)
    for start in range(0, len(data), CHUNK_BYTES):
        chunk = view[start:start + CHUNK_BYTES]
        checkpoint(byte_count=len(chunk))
        digest.update(chunk)
    checkpoint()
    return digest.hexdigest()


def git_output(repo, *arguments, allow_no_match=False):
    import subprocess
    executable = ("/Library/Developer/CommandLineTools/usr/bin/git"
                  if sys.platform == "darwin" else "/usr/bin/git")
    try:
        result = subprocess.run(
            [executable, "-c", "core.hooksPath=/dev/null", "-C", str(repo), *arguments],
            env=workspace().git_environment(), stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False, timeout=remaining_seconds())
    except subprocess.TimeoutExpired as error:
        # The same stop as ps/lsof: run() has killed and reaped git. A plan
        # records it as its read-only deadline stop instead of crashing (#195).
        raise MaintenanceDeadline("maintenance_deadline_reached") from error
    if result.returncode == 1 and allow_no_match:
        return ""
    require(result.returncode == 0, "git_command_failed:" + arguments[0])
    return result.stdout.decode("utf-8", "replace")


def file_identity(st):
    return {"dev": st.st_dev, "ino": st.st_ino, "size": st.st_size,
            "mtime_ns": st.st_mtime_ns}


def bounded_tree_stats(path):
    """Lazy FD-relative traversal. No whole-directory list or recursion.

    Symlinks are counted, never followed. Each directory is bound to its
    pinned parent before descent, allowing a stop between individual
    enumeration operations.
    """
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
    path, stack, parent_fd = Path(path), [], None

    def descend(parent, name, before):
        checkpoint()
        descriptor = os.open(name, flags, dir_fd=parent)
        try:
            require(same_inode(before, os.fstat(descriptor)), "maintenance_directory_changed")
            entries = os.scandir(descriptor)
        except BaseException:
            os.close(descriptor)
            raise
        stack.append((descriptor, entries))

    try:
        checkpoint(entries=1)
        before = os.lstat(path)
        yield before
        if not stat.S_ISDIR(before.st_mode):
            return
        parent_fd = os.open(path.parent, flags)
        descend(parent_fd, path.name, before)
        while stack:
            descriptor, entries = stack[-1]
            # Charging the EOF probe too is deliberate and conservative.
            checkpoint(entries=1)
            try:
                entry = next(entries)
            except StopIteration:
                entries.close()
                os.close(descriptor)
                stack.pop()
                continue
            current = os.stat(entry.name, dir_fd=descriptor, follow_symlinks=False)
            yield current
            if stat.S_ISDIR(current.st_mode):
                descend(descriptor, entry.name, current)
    finally:
        for descriptor, entries in reversed(stack):
            entries.close()
            os.close(descriptor)
        if parent_fd is not None:
            os.close(parent_fd)


def same_inode(left, right):
    return (left.st_dev, left.st_ino) == (right.st_dev, right.st_ino)


def allocated_bytes(path):
    """Allocated block sum of a tree without following symlinks."""
    if TASK_LANE_BUDGET.get() is not None:
        return sum(st.st_blocks * 512 for st in bounded_tree_stats(path))
    try:
        st = os.lstat(path)
    except FileNotFoundError:
        return 0
    if not stat.S_ISDIR(st.st_mode):
        return st.st_blocks * 512
    total = st.st_blocks * 512
    for parent, directories, files in os.walk(path, followlinks=False):
        remaining_seconds()
        for name in directories + files:
            try:
                total += os.lstat(os.path.join(parent, name)).st_blocks * 512
            except FileNotFoundError:
                pass
    return total


def newest_mtime(path):
    """Newest content write.  Directory mtimes also move on unrelated unlinks
    (for example an earlier cold retirement), so only file mtimes count."""
    newest = None
    for parent, _, files in os.walk(path, followlinks=False):
        remaining_seconds()
        for name in files:
            try:
                st = os.lstat(os.path.join(parent, name))
            except FileNotFoundError:
                continue
            newest = st.st_mtime if newest is None else max(newest, st.st_mtime)
    return os.lstat(path).st_mtime if newest is None else newest


def normalize_reference(raw):
    return raw.rstrip(".,:;)'\"`]}>").rstrip("/")


def repository_references(source):
    """Exact paths kept raw during compression. Re-read all refs, HEAD and
    on-disk documents (including untracked ones) before each effect."""
    messages = git_output(source, "log", "--all", "--format=%B")
    return {normalize_reference(m) for m in REFERENCE.findall(messages)} | live_repository_references(source)


def collect_references(source):
    """Only review session selection and retirement also need artifact references."""
    repo, artifact = repository_references(source), set()
    # Cold manifests and broker receipts under out/run cite review paths too.
    for area in ("review", "run"):
        tree = source / "out" / area
        if not tree.is_dir():
            continue
        for parent, _, names in os.walk(tree, followlinks=False):
            for name in names:
                path = Path(parent) / name
                if path.suffix in {".json", ".jsonl", ".md", ".txt"} and not path.is_symlink():
                    owner = (area, path.relative_to(source).parts[2])
                    text = read_text(path)
                    # The lifecycle's own plans, journals and stubs list candidates;
                    # they must not turn a candidate into a referenced artifact.
                    if "kagiroi.storage_lifecycle" in text or name.endswith(STUB_SUFFIX):
                        continue
                    for match in REFERENCE.findall(text):
                        reference = normalize_reference(match)
                        parts = Path(reference).parts
                        if len(parts) >= 3 and (parts[1], parts[2]) != owner:
                            artifact.add(reference)
    return {"repository": sorted(repo), "artifact": sorted(artifact)}


def read_text(path):
    remaining_seconds()
    try:
        st = os.lstat(path)
        if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_TEXT_REFERENCE_BYTES:
            return ""
        return Path(path).read_text(errors="replace")
    except OSError:
        return ""


def top_names(references, area):
    names = set()
    for reference in references:
        parts = Path(reference).parts
        if len(parts) >= 3 and parts[1] == area:
            names.add(parts[2])
    return names


def bulk_candidates(tree):
    for parent, directories, files in os.walk(tree, followlinks=False):
        directories[:] = sorted(d for d in directories if not os.path.islink(os.path.join(parent, d)))
        for name in sorted(files):
            path = Path(parent) / name
            if name.endswith(COMPRESSED_SUFFIXES) or name.endswith(STUB_SUFFIX):
                continue
            st = os.lstat(path)
            if (stat.S_ISREG(st.st_mode) and st.st_size >= BULK_MIN_BYTES
                    and st.st_nlink == 1):
                yield path, st


def action(kind, source, path, size, reason, **extra):
    relative = os.path.relpath(path, source) if Path(path).is_relative_to(source) else str(path)
    record = {"kind": kind, "effect": EFFECTS[kind], "path": str(path),
              "relative_path": relative, "bytes": size, "reason": reason, **extra}
    record["action_id"] = sha256_bytes(canonical({"kind": kind, "path": str(path)}))[:24]
    return record


def plan_review(source, policy, references, excluded, now):
    actions, keeps = [], []
    root = source / "out/review"
    if not root.is_dir():
        return actions, keeps
    repo_refs = set(references["repository"])
    session_refs = top_names(repo_refs, "review") | top_names(references["artifact"], "review")
    sessions = []
    for entry in sorted(root.iterdir()):
        if entry.is_symlink() or not entry.is_dir():
            continue
        sessions.append((newest_mtime(entry), entry))
    hot = {entry.name for _, entry in sorted(sessions, reverse=True)[:policy["hot_sessions"]]}
    cutoff = now - policy["hot_days"] * 86400
    for mtime, entry in sessions:
        name = entry.name
        keep_reason = ("excluded_by_argv" if str(entry) in excluded else
                       "protected_keeper" if name in PROTECTED_REVIEW
                       or name.lower().startswith(("m04", "m05", "hello-hotload", "hello_hotload", "surface-capture", "vm-capture")) else
                       "hot_newest_sessions" if name in hot else
                       "hot_recent_mtime" if mtime >= cutoff else None)
        if keep_reason:
            keeps.append({"path": str(entry), "reason": keep_reason})
            continue
        if name not in session_refs:
            actions.append(action("review_session_retire", source, entry, allocated_bytes(entry),
                                  "unreferenced_by_repository_commits_and_artifacts",
                                  identity=file_identity(os.lstat(entry)),
                                  newest_mtime=int(mtime)))
            continue
        for path, st in bulk_candidates(entry):
            relative = os.path.relpath(path, source)
            if relative in repo_refs:
                keeps.append({"path": str(path), "reason": "exact_repository_reference_raw"})
                continue
            actions.append(action("review_bulk_compress", source, path, st.st_blocks * 512,
                                  "session_referenced_bulk_kept_lossless",
                                  identity=file_identity(st)))
    return actions, keeps


def plan_run(source, policy, references, excluded, now):
    actions, keeps = [], []
    root = source / "out/run"
    if not root.is_dir():
        return actions, keeps
    repo_refs = set(references["repository"])
    families = {}
    for entry in sorted(root.iterdir()):
        if entry.is_symlink() or not entry.is_dir():
            continue
        match = RUN_FAMILY.fullmatch(entry.name)
        if (entry.name in PROTECTED_RUN or not match or str(entry) in excluded
                or entry.name.lower().startswith(("m04", "m05", "surface-workload-input-",
                                                  "hello_hotload-workload-input-", "vm-capture-qemu-gpu-input-"))
                or "-m04-" in entry.name or "-m05-" in entry.name
                or "-surface-capture-" in entry.name or "-hello-hotload-capture-" in entry.name):
            keeps.append({"path": str(entry), "reason": "excluded_by_argv" if str(entry) in excluded
                          else "protected_or_unowned_run_layout"})
            continue
        families.setdefault(match[1], []).append((newest_mtime(entry), entry))
    cutoff = now - policy["hot_days"] * 86400
    for family, entries in sorted(families.items()):
        entries.sort(reverse=True)
        for index, (mtime, entry) in enumerate(entries):
            if index < policy["hot_sessions"] or mtime >= cutoff:
                keeps.append({"path": str(entry), "reason": "hot_family_member"})
                continue
            for path, st in bulk_candidates(entry):
                relative = os.path.relpath(path, source)
                if relative in repo_refs:
                    keeps.append({"path": str(path), "reason": "exact_repository_reference_raw"})
                    continue
                actions.append(action("run_bulk_compress", source, path, st.st_blocks * 512,
                                      "cold_run_family_member_kept_lossless",
                                      identity=file_identity(st)))
    return actions, keeps


MAX_LIVE_REFERENCE_BYTES = 64 * 1024 * 1024
DIRECTORY_FLAGS = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
# Called by tests between the steps of one file's expiry; never set otherwise.
EXPIRE_TEST_HOOK = None


def live_repository_references(source):
    """Exact evidence paths named by documents someone can still open: HEAD's
    tracked files and the docs tree.  Commit messages name evidence for good
    and are not a reason to keep its large files past their retention.

    This protects files from an irreversible removal, so a document that
    cannot be listed or read is an error here, never an empty list of names."""
    live = set()
    head = git_output(source, "grep", "-I", "-h", "-o", "-E", GIT_REFERENCE, "HEAD", "--",
                      allow_no_match=True)
    for line in head.splitlines():
        live.add(normalize_reference(line.split(":", 1)[1] if line.startswith("HEAD:") else line))
    return live | live_document_references(source)


def live_document_files(source):
    """The document files `live_document_references` reads, with their lstat:
    the docs tree and AGENTS.md.  A place that cannot be listed or a file that
    cannot be looked at is an error, never a missing document."""
    def unreadable(error):
        raise LifecycleError("live_reference_source_unreadable:" + str(error.filename))

    for root in (source / "docs", source / "AGENTS.md"):
        if not os.path.lexists(root):
            continue
        candidates = [root] if root.is_file() else [
            Path(parent) / name
            for parent, _, names in os.walk(root, followlinks=False, onerror=unreadable)
            for name in names]
        for path in candidates:
            if path.suffix not in {".md", ".yaml", ".yml", ".json", ".txt"}:
                continue
            remaining_seconds()
            try:
                st = os.lstat(path)
            except OSError as error:
                raise LifecycleError("live_reference_source_unreadable:" + str(path)) from error
            if stat.S_ISREG(st.st_mode):
                yield path, st


def live_document_references(source):
    """Exact evidence paths named by the docs tree and AGENTS.md of a checkout
    as they are on disk now (tracked or not)."""
    live = set()
    for path, st in live_document_files(source):
        require(st.st_size <= MAX_LIVE_REFERENCE_BYTES,
                "live_reference_source_too_large:" + str(path))
        try:
            text = path.read_text(errors="replace")
        except OSError as error:
            raise LifecycleError("live_reference_source_unreadable:" + str(path)) from error
        live.update(normalize_reference(m) for m in REFERENCE.findall(text))
    return live


def checkout_is_repository(checkout):
    """Whether `checkout` is the top of a Git working tree.  A lane location
    may hold a directory that is no repository (any more): it has no HEAD, and
    only its documents on disk can name anything."""
    try:
        os.lstat(checkout / ".git")
    except (FileNotFoundError, NotADirectoryError):
        return False
    except OSError as error:
        raise LifecycleError("live_reference_source_unreadable:" + str(checkout)) from error
    return True


class LiveReferences:
    """The exact evidence paths that current documents name, for a decision
    that removes a cold object for good.

    A cold object is free only if no document someone can still open names
    the file it restores, or the stub left in its place.  The documents asked
    are those of the checkout the stub is in (its HEAD and its docs tree) and
    those of the source the store belongs to: evidence made in a lane is cited
    by documents that end up in the source.  One naming document is enough.
    A checkout that is a repository but whose documents cannot be listed or
    read gives a reason to keep, never an empty set of names.

    What was read is used again only while the documents are the same ones
    (the commit HEAD names, and every document file's identity, size and last
    write), and that is looked at again at every question: a reference written
    after a plan, or between two objects of one apply, is seen.  Documents
    that changed while they were being read give a reason to keep for that
    question, never the names read across the change.  The cold registry's
    generation says nothing about documents and is not used."""

    def __init__(self):
        self.read = {}

    @staticmethod
    def signature(checkout, repository):
        head = (git_output(checkout, "rev-parse", "--verify", "HEAD").strip()
                if repository else None)
        return head, tuple(sorted(
            (str(path), st.st_ino, st.st_size, st.st_mtime_ns)
            for path, st in live_document_files(checkout)))

    def of(self, checkout):
        """The set of names, or the reason (a string) the object must stay."""
        checkout = Path(checkout)
        try:
            repository = checkout_is_repository(checkout)
            signature = self.signature(checkout, repository)
            known = self.read.get(checkout)
            if known is None or known[0] != signature:
                names = (live_repository_references(checkout) if repository
                         else live_document_references(checkout))
                if self.signature(checkout, repository) != signature:
                    # A document was written while the documents were read.
                    # What was read may be from before that write: it says
                    # nothing about what is named now, so it frees nothing.
                    # This question keeps the object, nothing read is used
                    # again, and a later bounded pass reads the documents anew.
                    self.read.pop(checkout, None)
                    return "live_reference_changed_during_read_keep"
                known = (signature, names)
                self.read[checkout] = known
            return known[1]
        except LifecycleError as error:
            self.read.pop(checkout, None)
            return "live_reference_unreadable_keep:" + str(error)

    def names(self, stub, source):
        """Whether a current document names the stub or the file it stands
        for: True, False, or the reason the documents could not be read."""
        relative = os.path.relpath(stub["path"], stub["checkout"])
        wanted = {relative, relative[:-len(STUB_SUFFIX)]}
        for checkout in dict.fromkeys((Path(stub["checkout"]), Path(source))):
            names = self.of(checkout)
            if isinstance(names, str):
                return names
            if wanted & names:
                return True
        return False


_LIVE_REFERENCES = LiveReferences()


def expire_unit_keep_reason(source, entry, excluded):
    """Why a directory under out/review or out/run is not a unit of expiry."""
    area = entry.parent.name
    if exclusion_conflict(entry, excluded):
        return "excluded_by_argv"
    if area == "review" and entry.name in PROTECTED_REVIEW:
        return "protected_keeper"
    # Only run directories named `<family>-<sha256>` are one run's own record.
    # The broker's state, the compaction store and other shared layouts are
    # read back by running machinery and are never expired here.
    if area == "run" and (entry.name in PROTECTED_RUN or not RUN_FAMILY.fullmatch(entry.name)):
        return "protected_or_unowned_run_layout"
    return None


def open_directory(name, parent_fd=None):
    """A directory opened by one name below an already opened directory (or by
    path when there is none).  A symbolic link in that place is refused."""
    return os.open(name, DIRECTORY_FLAGS, dir_fd=parent_fd)


def open_below(root_fd, parts):
    """The directory `parts` below `root_fd`, every step a real directory.
    The caller closes the returned descriptor."""
    current = os.dup(root_fd)
    try:
        for part in parts:
            require(part not in ("", ".", ".."), "expire_path_outside_scope")
            following = open_directory(part, current)
            os.close(current)
            current = following
        return current
    except BaseException:
        os.close(current)
        raise


def scan_unit(unit_fd):
    """Newest file write under an opened unit and its expiry candidates as
    `(relative path, stat)`.  Every directory must be listed and every entry
    read: a unit that cannot be read completely has no known newest write, and
    the caller keeps it."""
    newest, candidates = None, []

    def walk(directory_fd, prefix):
        nonlocal newest
        with os.scandir(directory_fd) as entries:
            listed = sorted(entries, key=lambda entry: entry.name)
        for entry in listed:
            remaining_seconds()
            st = os.stat(entry.name, dir_fd=directory_fd, follow_symlinks=False)
            relative = prefix + entry.name
            if stat.S_ISDIR(st.st_mode):
                child = open_directory(entry.name, directory_fd)
                try:
                    walk(child, relative + "/")
                finally:
                    os.close(child)
                continue
            newest = st.st_mtime if newest is None else max(newest, st.st_mtime)
            if (stat.S_ISREG(st.st_mode) and st.st_nlink == 1
                    and st.st_size >= EVIDENCE_EXPIRE_MIN_BYTES
                    and not entry.name.endswith(STUB_SUFFIX) and entry.name != EXPIRED_MANIFEST):
                candidates.append((relative, st))

    walk(unit_fd, "")
    return (os.fstat(unit_fd).st_mtime if newest is None else newest), candidates


def remove_quarantined(directory_fd, name):
    os.unlink(name, dir_fd=directory_fd)


def expire_bound_file(directory_fd, name, identity, record, digest=True):
    """Removes the file `name` in an opened directory only if it is the planned
    file, and removes exactly the file that was examined.

    The file is opened without following a link and its identity compared on
    that descriptor; its digest is read from the same descriptor.  It is then
    moved, without replacing anything, to a private name in the same directory
    and compared again there: what is removed is the inode that was hashed,
    whatever has been put under the old name meanwhile.

    `record(phase, st, sha, private)` writes durably what is done to the file:
    "intent" (with the private name) before its name is touched, "removed"
    once it is gone.  A failure before the removal puts the name back, so the
    caller's "nothing was removed" stays true; when the name cannot be put
    back `Displaced` says under which name the file was left, and a removal
    whose "removed" line could not be written is a `PartialDeletion`.

    Returns the removed stat, or None when the planned file is no longer
    there as planned."""
    import errno
    import secrets
    try:
        descriptor = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC,
                             dir_fd=directory_fd)
    except OSError as error:
        if error.errno in (errno.ENOENT, errno.ELOOP, errno.ENOTDIR):
            return None
        raise
    try:
        st = os.fstat(descriptor)
        if (not stat.S_ISREG(st.st_mode) or st.st_nlink != 1
                or file_identity(st) != identity):
            return None
        sha = None
        if digest:
            hasher = hashlib.sha256()
            while True:
                remaining_seconds()
                chunk = os.read(descriptor, CHUNK_BYTES)
                if not chunk:
                    break
                hasher.update(chunk)
            after = os.fstat(descriptor)
            if file_identity(after) != identity or after.st_ctime_ns != st.st_ctime_ns:
                return None
            sha = hasher.hexdigest()
        if EXPIRE_TEST_HOOK is not None:
            EXPIRE_TEST_HOOK("examined", directory_fd, name)

        def planned(entry):
            try:
                found = os.stat(entry, dir_fd=directory_fd, follow_symlinks=False)
            except FileNotFoundError:
                return False
            return ((found.st_dev, found.st_ino) == (st.st_dev, st.st_ino)
                    and file_identity(found) == identity)

        if not planned(name):
            return None  # Already something else: no intent to write down.
        private = ".expire-" + secrets.token_hex(16)
        record("intent", st, sha, private)

        def put_back():
            try:
                rename_noreplace(directory_fd, private, name)
            except OSError as error:
                raise Displaced("expire_displaced_entry_left_as:" + private) from error

        rename_noreplace(directory_fd, name, private)
        try:
            # Something else may have been under the name by then.
            examined = planned(private)
            if examined:
                if EXPIRE_TEST_HOOK is not None:
                    EXPIRE_TEST_HOOK("moved", directory_fd, name)
                remove_quarantined(directory_fd, private)
        except BaseException:
            put_back()
            raise
        if not examined:
            put_back()
            return None
        try:
            record("removed", st, sha, private)
        except (LifecycleError, OSError) as error:
            raise PartialDeletion("expire_removed_but_unrecorded:%s:%s" % (
                name, type(error).__name__), 1) from error
        return st
    finally:
        os.close(descriptor)


def write_all(descriptor, data):
    """Writes every byte or raises.  `os.write` reports how much it wrote and
    a short count is not an error of its own; what was not written is tried
    again, and a write that makes no progress is a failure."""
    import errno
    view = memoryview(data)
    while view:
        written = os.write(descriptor, view)
        if written <= 0:
            raise OSError(errno.EIO, "write made no progress")
        view = view[written:]


def append_record(directory_fd, name, line):
    """Appends one whole line durably, or leaves the file as it was.

    Writers of one record file take turns on a lock of that file, so their
    lines never interleave.  A line that cannot be written completely (a full
    disk or a size limit ends a write short) is taken back out before the
    error is raised: the caller's next step never follows a partial record.
    If it cannot be taken back the file ends in a torn line, which the next
    writer closes with a newline and every reader reports as unreadable."""
    descriptor = os.open(name, os.O_RDWR | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW | os.O_CLOEXEC,
                         0o600, dir_fd=directory_fd)
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX)
        size = os.fstat(descriptor).st_size
        torn = size > 0 and os.pread(descriptor, 1, size - 1) != b"\n"
        try:
            write_all(descriptor, (b"\n" if torn else b"") + line + b"\n")
            os.fsync(descriptor)
        except BaseException:
            try:
                os.ftruncate(descriptor, size)
                os.fsync(descriptor)
            except OSError:
                pass
            raise
    finally:
        os.close(descriptor)


@contextmanager
def cold_store_lock(source, exclusive):
    """The lock of one cold store, the one in `source`.

    A stub makes a file depend on objects of the store.  Compaction holds this
    lock shared from before it looks at the store until its stub is on disk
    and named in the reference log; removing an object holds it exclusively.
    So while an object is examined and removed no compaction is between
    "the object is there, I will name it" and "the stub that names it exists".
    Waiting is bounded; a store that stays busy keeps what it has."""
    cold = Path(source) / COLD_ROOT
    cold.mkdir(mode=0o700, parents=True, exist_ok=True)
    require(cold.resolve() == cold, "cold_store_path_symlink_keep")
    lock = os.open(cold / COLD_STORE_LOCK,
                   os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        metadata = os.fstat(lock)
        require(stat.S_ISREG(metadata.st_mode) and metadata.st_uid == os.getuid()
                and metadata.st_nlink == 1, "cold_store_lock_identity_invalid")
        give_up = time.monotonic() + COLD_LOCK_WAIT_SECONDS
        while True:
            try:
                fcntl.flock(lock, (fcntl.LOCK_EX if exclusive else fcntl.LOCK_SH) | fcntl.LOCK_NB)
                break
            except BlockingIOError as error:
                remaining_seconds()
                if time.monotonic() >= give_up:
                    raise LifecycleError("cold_store_busy_keep") from error
                time.sleep(0.05)
        yield
    finally:
        os.close(lock)


def cold_reference_generation(source):
    """What the store's registry looked like: every compaction appends to it
    under the shared lock before its stub appears, so under the exclusive
    lock an unchanged registry means no stub was added through this helper."""
    try:
        st = os.lstat(Path(source) / COLD_ROOT / COLD_REFERENCES)
    except FileNotFoundError:
        return None
    require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1, "cold_reference_log_invalid")
    return (st.st_dev, st.st_ino, st.st_size)


def note_cold_registry(cold, event):
    """Appends one event to a store's registry (`references.v1.jsonl`):

    - `create`: an object this helper put into the store;
    - `add`: a stub in a checkout is about to name objects;
    - `release`: a checkout was removed whole, with every stub in it.

    The registry is the store's own record of who depends on it.  What may be
    removed is decided from it and never from the arguments or configuration
    of a later command."""
    store_fd = open_directory(str(cold))
    try:
        append_record(store_fd, COLD_REFERENCES, canonical({**event, "at_unix": int(time.time())}))
    finally:
        os.close(store_fd)


def note_cold_reference(source, checkout, stub_path, segments):
    """Called with the store lock held shared, before the stub is written."""
    note_cold_registry(Path(source) / COLD_ROOT, {
        "event": "add", "checkout": str(checkout), "stub": str(stub_path),
        "objects": sorted({Path(segment["object"]).name for segment in segments})})


def note_cold_release(source, checkout):
    """A checkout the helper removed whole no longer holds a stub.  The
    removal has happened by now: a release that cannot be written only leaves
    what the checkout was recorded to name in the store, and is not an error
    of the removal.  Returns whether the registry is up to date."""
    try:
        if os.path.lexists(Path(source) / COLD_ROOT / COLD_REFERENCES):
            note_cold_registry(Path(source) / COLD_ROOT,
                               {"event": "release", "checkout": str(checkout)})
        return True
    except (OSError, LifecycleError):
        return False


MAX_COLD_REGISTRY_BYTES = 256 * 1024 * 1024


def read_cold_registry(source):
    """`(created, recorded)` from the store's registry: the objects whose
    creation it records, and for every checkout that was given a stub and not
    released since, the objects those stubs named.

    A registry that cannot be read or holds a line that is not understood is
    `ColdScanIncomplete`: a reference may be in the part that was not read."""
    path = Path(source) / COLD_ROOT / COLD_REFERENCES
    created, recorded = set(), {}

    def incomplete(detail):
        return ColdScanIncomplete("cold_reference_scan_incomplete:registry:" + detail)

    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        return created, recorded
    except OSError as error:
        raise incomplete(type(error).__name__) from error
    try:
        fcntl.flock(descriptor, fcntl.LOCK_SH)  # No writer is in the middle of a line.
        st = os.fstat(descriptor)
        if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_COLD_REGISTRY_BYTES:
            raise incomplete("not_a_bounded_file")
        raw = b""
        while len(raw) < st.st_size:
            remaining_seconds()
            chunk = os.read(descriptor, min(CHUNK_BYTES, st.st_size - len(raw)))
            if not chunk:
                break
            raw += chunk
    except OSError as error:
        raise incomplete(type(error).__name__) from error
    finally:
        os.close(descriptor)
    if len(raw) != st.st_size or (raw and not raw.endswith(b"\n")):
        raise incomplete("torn")
    text = lambda value: isinstance(value, str) and bool(value)
    for number, line in enumerate(raw.splitlines(), 1):
        try:
            event = json.loads(line)
            kind = event["event"]
            if kind == "create" and text(event["object"]):
                created.add(event["object"])
            elif (kind == "add" and os.path.isabs(event["checkout"]) and text(event["stub"])
                  and isinstance(event["objects"], list) and all(map(text, event["objects"]))):
                recorded.setdefault(event["checkout"], set()).update(event["objects"])
            elif kind == "release" and os.path.isabs(event["checkout"]):
                recorded.pop(event["checkout"], None)
            else:
                raise ValueError(kind)
        except (ValueError, KeyError, TypeError) as error:
            raise incomplete("line_%d" % number) from error
    return created, recorded


def store_owner_runs_this_helper(source):
    """Removal is synchronized with compaction only through the lock above,
    which helpers before it never take.  Automatic compaction into a store is
    run by the helper of the checkout that owns it, so objects are removed
    only by that same helper: byte for byte the file that is running."""
    own = Path(source) / "scripts/kagiroi_storage_lifecycle.py"
    try:
        st = os.lstat(own)
    except FileNotFoundError:
        return True  # No helper there: nothing compacts into the store on its own.
    if not stat.S_ISREG(st.st_mode):
        return False
    return own.read_bytes() == Path(__file__).read_bytes()


def cold_stubs_current(source, workspace_root):
    """The reference state as it is now.  Only under the exclusive store lock: a scan
    made under it is reused while the reference log is unchanged (and for at
    most a minute, which bounds what a stub copied in by hand can be missed
    for)."""
    key = (str(source), str(workspace_root))
    generation = cold_reference_generation(source)
    cached = _COLD_STUB_SCANS.get(key)
    if (cached and cached[1] == generation
            and time.monotonic() - cached[0] < COLD_STUB_SCAN_TTL_SECONDS):
        return cached[2]
    found = cold_stub_map(source, workspace_root)
    _COLD_STUB_SCANS[key] = (time.monotonic(), generation, found)
    return found


class ColdScanIncomplete(LifecycleError):
    """The stubs that may name a store's objects could not all be read."""


def cold_reference_checkouts(source, workspace_root, recorded=()):
    """`(checkouts to read, {recorded checkout that is not there: reason})`.

    Read are the source, every checkout the registry recorded a stub in
    (wherever it is: a workspace root given once is not given again), and
    whatever sits where a lane may sit (under the given workspace root, the
    root the source's automatic maintenance uses, the source's parent and the
    lane containers in them), whether or not it still identifies itself as a
    lane.  A place that cannot be listed is an error, not an empty place.  A
    recorded checkout that is not there (removed by hand, or on a volume that
    is not mounted) cannot be read either: what it was recorded to name stays."""
    roots = [workspace_root] if workspace_root else []
    config = source / AUTO_DIR / "auto.json"
    found, seen, missing = [source], {source}, {}
    try:
        if os.path.lexists(config):
            configured = json.loads(config.read_text()).get("workspace_root")
            if isinstance(configured, str) and os.path.isabs(configured):
                roots.append(Path(configured).resolve())
        for root in roots or [None]:
            for parent in lane_scan_parents(source, root):
                with os.scandir(parent) as entries:
                    listed = sorted(entries, key=lambda entry: entry.name)
                for entry in listed:
                    remaining_seconds()
                    path = Path(entry.path)
                    if path not in seen and entry.is_dir(follow_symlinks=False):
                        seen.add(path)
                        found.append(path)
    except (OSError, ValueError, AttributeError) as error:
        raise ColdScanIncomplete("cold_reference_scan_incomplete:lane_locations:"
                                 + type(error).__name__) from error
    for text in sorted(recorded):
        path = canonical_checkout(text)
        try:
            st = os.lstat(path)
        except (FileNotFoundError, NotADirectoryError):
            missing[text] = "recorded_checkout_missing_keep:" + text
            continue
        except OSError as error:
            raise ColdScanIncomplete("cold_reference_scan_incomplete:" + text) from error
        if not stat.S_ISDIR(st.st_mode):
            raise ColdScanIncomplete("cold_reference_scan_incomplete:" + text)
        if path not in seen:
            seen.add(path)
            found.append(path)
    return found, missing


def cold_stub_map(source, workspace_root):
    """Who depends on this source's store: `stubs`, every cold stub that names
    it, by the object it restores from (`{object file name: [{path, sha256,
    checkout, evidence, unit, mtime}]}`); `created`, the objects whose
    creation the store's registry records; `unverifiable`, objects a recorded
    checkout that is not there was recorded to name, with the reason.

    A lane's stubs restore from the source's store, so an object is free only
    when no stub anywhere names it.  A lane's `dist/compat` stub is a build
    input the lane needs to reopen, not evidence.

    The map decides an irreversible removal: a directory that cannot be
    listed, or a stub that cannot be read or understood, may be the one
    reference that protects an object, so it raises `ColdScanIncomplete`
    instead of being left out."""
    found = {}

    def incomplete(where):
        return ColdScanIncomplete("cold_reference_scan_incomplete:" + str(where))

    def unlisted(error):
        raise incomplete(error.filename) from error

    created, recorded = read_cold_registry(source)
    checkouts, missing = cold_reference_checkouts(source, workspace_root, recorded)
    # What a checkout that cannot be read was recorded to name is not free.
    unverifiable = {name: reason for checkout, reason in sorted(missing.items())
                    for name in recorded[checkout]}
    for checkout in checkouts:
        for relative in WORKSPACE_BULK_ROOTS:
            base = checkout / relative
            try:
                st = os.lstat(base)
            except (FileNotFoundError, NotADirectoryError):
                continue
            except OSError as error:
                raise incomplete(base) from error
            if stat.S_ISLNK(st.st_mode):
                raise incomplete(base)  # What it leads to is not read here.
            if not stat.S_ISDIR(st.st_mode):
                continue
            for parent, _, files in os.walk(base, followlinks=False, onerror=unlisted):
                remaining_seconds()
                for name in files:
                    if not name.endswith(STUB_SUFFIX):
                        continue
                    path = Path(parent) / name
                    try:
                        raw = path.read_bytes()
                        stub = json.loads(raw)
                    except (OSError, ValueError) as error:
                        raise incomplete(path) from error
                    if not isinstance(stub, dict) or stub.get("schema") != STUB_SCHEMA:
                        continue  # Some other tool's file under the same suffix.
                    segments, origin = stub.get("segments"), stub.get("cold_source")
                    if (not isinstance(segments, list) or not segments
                            or not all(isinstance(segment, dict)
                                       and isinstance(segment.get("object"), str)
                                       for segment in segments)
                            or not isinstance(origin, (str, type(None)))
                            or not isinstance(stub.get("mtime_ns"), int)):
                        raise incomplete(path)
                    if stub_cold_source(stub, checkout) != source:
                        continue
                    parts = path.relative_to(checkout).parts
                    # Evidence is what a unit of expiry holds: a review session,
                    # or one run's own `<family>-<sha256>` directory.  Anything
                    # else (a lane's rootfs, an input layout shared by runs) is
                    # something a build reads back.
                    evidence = (len(parts) > 3 and parts[:2] in (("out", "review"), ("out", "run"))
                                and expire_unit_keep_reason(
                                    checkout, checkout.joinpath(*parts[:3]), []) is None)
                    record = {"path": str(path), "sha256": sha256_bytes(raw),
                              "checkout": str(checkout), "evidence": evidence,
                              "unit": str(checkout.joinpath(*parts[:3])),
                              "mtime": stub["mtime_ns"] / 1e9}
                    for segment in segments:
                        found.setdefault(Path(segment["object"]).name, []).append(record)
    return {"stubs": found, "created": created, "unverifiable": unverifiable,
            "source": str(source)}


def unit_newest_write(checkout, unit):
    """Newest write in a unit, read the way the unit's own expiry reads it, or
    the reason it is not known."""
    try:
        unit_fd = open_unit(Path(checkout), Path(unit))
        try:
            return scan_unit(unit_fd)[0]
        finally:
            os.close(unit_fd)
    except OSError as error:
        return "unit_unreadable_keep:" + type(error).__name__


def cold_object_keep_reason(name, state, cutoff, excluded, unit_writes):
    """Why a cold object must stay.  One stub that needs it is enough; the
    reason named is the strongest one.

    Only an object whose creation the registry records can be shown to be
    free: every stub this helper made for it since is recorded too.  An
    object from before the registry may be named by a stub in a place no
    record points to, and stays."""
    if name not in state["created"]:
        return "cold_object_predates_reference_registry"
    if name in state["unverifiable"]:
        return state["unverifiable"][name]
    return cold_stubs_keep_reason(state["stubs"].get(name, []), cutoff, excluded, unit_writes,
                                  source=state["source"])


def cold_stubs_keep_reason(stubs, cutoff, excluded, unit_writes, source=None, live=None):
    """Current documents are asked last, and only for an object nothing else
    keeps: an object that is otherwise free still stays while a document names
    the file it restores, exactly as that file would have stayed uncompacted
    (`exact_live_reference_raw`).  `source` is the checkout the store belongs
    to; `live` the `LiveReferences` to ask (the shared one when not given)."""
    live = _LIVE_REFERENCES if live is None else live
    if not stubs:
        return "cold_object_without_known_stub"
    if any(exclusion_conflict(stub["path"], excluded) for stub in stubs):
        return "excluded_by_argv"
    if any(not stub["evidence"] for stub in stubs):
        return "backs_a_build_input_or_shared_layout"
    if any(stub["mtime"] >= cutoff for stub in stubs):
        return "original_within_retention"
    for stub in stubs:
        unit = stub["unit"]
        if unit not in unit_writes:
            unit_writes[unit] = unit_newest_write(stub["checkout"], unit)
        if isinstance(unit_writes[unit], str):
            return unit_writes[unit]  # Not readable: not known to be unused.
        if unit_writes[unit] >= cutoff:
            return "written_within_retention"
    for stub in stubs:
        named = live.names(stub, stub["checkout"] if source is None else source)
        if isinstance(named, str):
            return named  # Documents cannot be read: not known to be unnamed.
        if named:
            return "exact_live_reference_cold"
    return None


def plan_cold_expire(source, workspace_root, cutoff, excluded):
    """Cold objects every stub of which is evidence past its retention."""
    actions, keeps = [], []
    objects = source / COLD_ROOT / "objects"
    if not objects.is_dir():
        return actions, keeps
    try:
        state = cold_stub_map(source, workspace_root)
    except ColdScanIncomplete as error:
        # No object is known to be free while a reference may be unread.
        return actions, [{"path": str(objects), "reason": str(error)}]
    stubs, unit_mtimes = state["stubs"], {}
    for fan in sorted(os.listdir(objects)):
        directory = objects / fan
        if directory.is_symlink() or not directory.is_dir():
            continue
        for name in sorted(os.listdir(directory)):
            path = directory / name
            st = os.lstat(path)
            if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1:
                continue
            reason = cold_object_keep_reason(name, state, cutoff, excluded, unit_mtimes)
            if reason:
                keeps.append({"path": str(path), "reason": reason})
                continue
            actions.append(action(
                "evidence_bulk_expire", source, path, st.st_blocks * 512,
                "cold_object_backs_only_evidence_past_retention", cold_object=True,
                identity=file_identity(st), cutoff_unix=cutoff,
                stubs=sorted(({"path": stub["path"], "sha256": stub["sha256"]}
                              for stub in stubs[name]), key=lambda stub: stub["path"])))
    return actions, keeps


def expire_cold_object(source, plan, item, plan_sha, now):
    """Removes one cold object if the stubs that name it are still exactly
    the planned ones and none of them came back into use."""
    path = Path(item["path"])
    objects = source / COLD_ROOT / "objects"
    require(path.resolve() == path and path.parent.parent == objects, "expire_path_outside_scope")
    root = Path(plan["workspace_root"]) if plan.get("workspace_root") else None
    require(store_owner_runs_this_helper(source), "cold_store_owner_helper_differs_keep")
    with source_maintenance_lock(source), cold_store_lock(source, exclusive=True):
        return expire_cold_object_locked(source, plan, item, plan_sha, now, path, root)


@contextmanager
def source_maintenance_lock(source):
    """Keeps the source's automatic maintenance (any helper version) from
    running while an object is removed; it is never waited for."""
    directory = Path(source) / AUTO_DIR
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    lock = os.open(directory / "maintain.lock",
                   os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
    try:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise LifecycleError("maintenance_in_progress_keep") from error
        yield
    finally:
        os.close(lock)


def expire_cold_object_locked(source, plan, item, plan_sha, now, path, root):
    # Under the exclusive store lock: no compaction is naming an object, and
    # the stubs read here are the ones that exist while the object is removed.
    state = cold_stubs_current(source, root)
    stubs = state["stubs"].get(path.name, [])
    require(sorted(({"path": stub["path"], "sha256": stub["sha256"]} for stub in stubs),
                   key=lambda stub: stub["path"]) == item["stubs"],
            "cold_object_stubs_changed_replan")
    reason = cold_object_keep_reason(path.name, state, item["cutoff_unix"],
                                     plan.get("excluded", []), {})
    require(reason is None, reason or "")
    source_fd = open_directory(str(source))
    try:
        store_fd = open_below(source_fd, COLD_ROOT.parts)
        try:
            fan_fd = open_below(store_fd, ("objects", path.parent.name))
            try:
                def record(phase, st, _sha, private):
                    append_record(store_fd, EXPIRED_OBJECTS, canonical({
                        "schema": EXPIRED_SCHEMA, "phase": phase, "private_name": private,
                        "object": os.path.relpath(path, source),
                        "content_sha256": path.name.split(".")[0], "compressed_bytes": st.st_size,
                        "stubs": [stub["path"] for stub in item["stubs"]],
                        "plan_sha256": plan_sha, "expired_at_unix": now, **FALSE_FLAGS}))
                # The object is named by the digest of what it restores to.
                try:
                    removed = expire_bound_file(fan_fd, path.name, item["identity"], record,
                                                digest=False)
                except Displaced as error:
                    raise PartialDeletion(error, 0) from error
            finally:
                os.close(fan_fd)
        finally:
            os.close(store_fd)
    finally:
        os.close(source_fd)
    require(removed is not None, "cold_object_changed_keep")
    return {"removed_files": 1, "removed_bytes": removed.st_blocks * 512, "stubs": len(stubs)}


def open_unit(source, entry):
    """The unit opened below the source, every step a real directory."""
    source_fd = open_directory(str(source))
    try:
        return open_below(source_fd, entry.relative_to(source).parts)
    finally:
        os.close(source_fd)


def plan_evidence_expire(source, policy, excluded, now, workspace_root=None):
    """Large files of verification records nobody has written to for the
    retention period.  A unit (one review session, one run directory) that had
    any file written inside the period is in use and is kept whole; so is a
    unit that cannot be read completely."""
    actions, keeps = [], []
    cutoff = now - policy["evidence_expire_days"] * 86400
    live = live_repository_references(source)
    for area in ("review", "run"):
        root = source / "out" / area
        if not root.is_dir():
            continue
        for entry in sorted(root.iterdir()):
            if entry.is_symlink() or not entry.is_dir():
                continue
            reason = expire_unit_keep_reason(source, entry, excluded)
            mtime, candidates, identity = None, [], None
            if reason is None:
                try:
                    unit_fd = open_unit(source, entry)
                    try:
                        identity = file_identity(os.fstat(unit_fd))
                        mtime, candidates = scan_unit(unit_fd)
                    finally:
                        os.close(unit_fd)
                except OSError as error:
                    reason = "unit_unreadable_keep:" + type(error).__name__
            if reason is None and mtime >= cutoff:
                reason = "written_within_retention"
            if reason:
                keeps.append({"path": str(entry), "reason": reason})
                continue
            files, total = [], 0
            for relative, st in candidates:
                path = entry / relative
                if os.path.relpath(path, source) in live:
                    keeps.append({"path": str(path), "reason": "exact_live_reference_raw"})
                    continue
                files.append({"relative": relative, "identity": file_identity(st),
                              "bytes": st.st_blocks * 512})
                total += st.st_blocks * 512
            if files:
                actions.append(action("evidence_bulk_expire", source, entry, total,
                                      "large_files_past_retention", identity=identity,
                                      newest_mtime=int(mtime), cutoff_unix=cutoff, files=files))
    cold_actions, cold_keeps = plan_cold_expire(source, workspace_root, cutoff, excluded)
    return actions + cold_actions, keeps + cold_keeps


def expire_evidence(source, item, plan_sha, now):
    """Removes one unit's planned large files.  The unit and every directory
    on the way to a file are held open, so a directory swapped for a link
    cannot redirect a removal; each file goes through `expire_bound_file`."""
    entry = Path(item["path"])
    require(entry.resolve() == entry and not entry.is_symlink()
            and entry.parent in (source / "out/review", source / "out/run"),
            "expire_path_outside_scope")
    require(expire_unit_keep_reason(source, entry, []) is None, "expire_unit_protected_keep")
    live = live_repository_references(source)
    try:
        unit_fd = open_unit(source, entry)
    except OSError as error:
        raise LifecycleError("unit_unreadable_keep:" + type(error).__name__) from error
    removed = removed_bytes = changed = cited = 0
    recorded = []
    try:
        opened = os.fstat(unit_fd)
        require((opened.st_dev, opened.st_ino)
                == (item["identity"]["dev"], item["identity"]["ino"]), "expire_unit_replaced_keep")
        try:
            newest, _ = scan_unit(unit_fd)
        except OSError as error:
            raise LifecycleError("unit_unreadable_keep:" + type(error).__name__) from error
        require(int(newest) <= item["newest_mtime"] and newest < item["cutoff_unix"],
                "evidence_written_since_plan_keep")

        def settle_record_time():
            # The record of what went must not make the unit look written to.
            if not recorded:
                return
            manifest_fd = os.open(EXPIRED_MANIFEST, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC,
                                  dir_fd=unit_fd)
            try:
                os.utime(manifest_fd, (newest, newest))
            finally:
                os.close(manifest_fd)

        try:
            for record in item["files"]:
                parts = Path(record["relative"]).parts
                if os.path.relpath(entry.joinpath(*parts), source) in live:
                    cited += 1
                    continue
                try:
                    parent_fd = open_below(unit_fd, parts[:-1])
                except OSError:
                    changed += 1
                    continue
                try:
                    def write(phase, st, sha, private, relative=record["relative"]):
                        recorded.append(phase)
                        append_record(unit_fd, EXPIRED_MANIFEST, canonical({
                            "schema": EXPIRED_SCHEMA, "phase": phase, "private_name": private,
                            "relative_path": relative,
                            "bytes": st.st_size, "sha256": sha, "mtime_ns": st.st_mtime_ns,
                            "plan_sha256": plan_sha, "expired_at_unix": now, **FALSE_FLAGS}))
                    gone = expire_bound_file(parent_fd, parts[-1], record["identity"], write)
                finally:
                    os.close(parent_fd)
                if gone is None:
                    changed += 1
                    continue
                removed += 1
                removed_bytes += gone.st_blocks * 512
            settle_record_time()
        except (LifecycleError, OSError) as error:
            try:
                settle_record_time()
            except OSError:
                pass
            if isinstance(error, PartialDeletion):
                raise PartialDeletion(error.cause, removed + error.removed) from error
            if removed or isinstance(error, Displaced):
                # Removals are not undone, and a file left under a private
                # name is not where it was: the journal must say so.
                raise PartialDeletion(error, removed) from error
            raise
    finally:
        os.close(unit_fd)
    return {"removed_files": removed, "removed_bytes": removed_bytes,
            "kept_changed_since_plan": changed, "kept_now_cited": cited}


BROKER_ACTIVE_SCHEMA = "kagiroi.build_flight_broker.active.v2"
BROKER_ACTION_ENV = "KAGIROI_BUILD_BROKER_ACTION_ID"
MAX_ANCESTRY = 64


def process_ancestors(pid=None):
    """This process and its parents, read through ps."""
    import subprocess
    chain, pid = [], os.getpid() if pid is None else pid
    while pid > 1 and len(chain) < MAX_ANCESTRY:
        chain.append(pid)
        try:
            result = subprocess.run(["/bin/ps", "-o", "ppid=", "-p", str(pid)],
                                    capture_output=True, text=True, check=False,
                                    timeout=remaining_seconds())
        except subprocess.TimeoutExpired as error:
            raise MaintenanceDeadline("maintenance_deadline_reached") from error
        checkpoint(entries=1, byte_count=len(result.stdout.encode()))
        parent = result.stdout.strip()
        if result.returncode != 0 or not parent.isdigit():
            break
        pid = int(parent)
    return chain


def own_broker_flight(active, ancestors=None):
    """The active record is the authority-free flight running this process:
    its action id is ours and its broker is our ancestor. The checkout's
    singleflight then holds no other build."""
    try:
        record = (input_json(input_bytes(active)) if TASK_LANE_BUDGET.get() is not None
                  else json.loads(active.read_text()))
    except (OSError, ValueError):
        return False
    if not isinstance(record, dict):
        return False
    action = record.get("action_id")
    pid = record.get("pid")
    if (record.get("schema") != BROKER_ACTIVE_SCHEMA
            or record.get("execution_class") != "authority-free-local-diagnostic"
            or not isinstance(action, str) or not isinstance(pid, int)
            or os.environ.get(BROKER_ACTION_ENV) != "sha256:" + action):
        return False
    return pid in (process_ancestors() if ancestors is None else ancestors)


def broker_active(checkout):
    """Another broker flight may be building in `checkout`. The flight that
    runs this process (a plan, apply or budget-unmet maintenance) does not
    count: excluding it would hide the checkout's own stale Cargo variants
    from every brokered reclaim."""
    active = checkout / ".git/kagiroi/build-broker/active.json"
    return active.exists() and not own_broker_flight(active)


@contextmanager
def checkout_mutation_guard(checkout):
    """Fence broker admission, without waiting for another owner.

    ActiveV2 is checked *under* the scheduler lock used by both broker
    implementations. Merely observing its absence has a check/use race.
    This is not the singleflight guard and grants no execution authority.

    Yields the paths (of names under `checkout`) this guard created for its
    lock, so that a removal planned before it knows which new names in its
    directories are the guard's own (#160 E11a).
    """
    checkout = Path(checkout)
    lock, created = None, set()
    try:
        with charged_as("checkout_guard"):
            require(checkout.resolve() == checkout and (checkout / ".git").is_dir()
                    and not (checkout / ".git").is_symlink(), "independent_checkout_required")
            base = checkout / ".git/kagiroi/build-broker"
            require(base.resolve() == base, "scheduler_path_symlink_keep")
            for path, mode in ((SCHEDULER_LOCK[:2], 0o777), (SCHEDULER_LOCK[:3], 0o700)):
                try:
                    os.mkdir(checkout.joinpath(*map(os.fsdecode, path)), mode)
                    created.add(path)
                except FileExistsError:
                    pass
            name = base / "scheduler-v2.lock"
            try:
                lock = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
                               | os.O_CLOEXEC, 0o600)
                created.add(SCHEDULER_LOCK)
            except FileExistsError:
                lock = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC,
                               0o600)
            metadata = os.fstat(lock)
            require(stat.S_ISREG(metadata.st_mode) and metadata.st_uid == os.getuid()
                    and metadata.st_nlink == 1, "scheduler_lock_identity_invalid")
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise LifecycleError("scheduler_busy_keep") from error
            require(not broker_active(checkout), "broker_active_keep")
            own = own_broker_flight(base / "active.json")
            require(own or not (checkout / ".git/kagiroi/build-singleflight/repository.lock")
                    .exists(), "singleflight_active_keep")
        yield frozenset(created)
    finally:
        if lock is not None:
            os.close(lock)


def exclusion_conflict(path, excluded):
    """True when deleting `path` would touch an excluded path: the path is
    excluded, lies inside an excluded path, or contains one."""
    path = Path(path)
    return any(path == Path(root) or Path(root) in path.parents or path in Path(root).parents
               for root in excluded)


def excluded_path(path, excluded):
    path = Path(path)
    return any(path == Path(root) or Path(root) in path.parents for root in excluded)


def cargo_profiles(cargo):
    if not cargo.is_dir() or cargo.is_symlink():
        return []
    profiles = []
    for first in sorted(cargo.iterdir()):
        if first.is_dir() and not first.is_symlink():
            if (first / ".fingerprint").is_dir():
                profiles.append(first)
            for second in sorted(first.iterdir()):
                if (second.is_dir() and not second.is_symlink()
                        and (second / ".fingerprint").is_dir()):
                    profiles.append(second)
    return profiles


def cargo_stale_units(profile, cutoff):
    """Group unit variants by name; keep the newest and every recent variant."""
    groups = {}
    for entry in (profile / ".fingerprint").iterdir():
        remaining_seconds()
        match = CARGO_UNIT.fullmatch(entry.name)
        if match and entry.is_dir() and not entry.is_symlink():
            groups.setdefault(match[1], []).append((newest_mtime(entry), match[2], entry))
    stale = {}
    for variants in groups.values():
        variants.sort(reverse=True)
        for mtime, unit_hash, entry in variants[1:]:
            if mtime < cutoff:
                stale[unit_hash] = [entry]
    if stale and (profile / "build").is_dir():
        for entry in (profile / "build").iterdir():
            match = CARGO_UNIT.fullmatch(entry.name)
            if match and match[2] in stale:
                stale[match[2]].append(entry)
    if stale and (profile / "deps").is_dir():
        for entry in (profile / "deps").iterdir():
            match = CARGO_DEP.fullmatch(entry.name)
            if match and match[1] in stale:
                stale[match[1]].append(entry)
    incremental = []
    if (profile / "incremental").is_dir():
        sessions = {}
        for entry in (profile / "incremental").iterdir():
            match = INCREMENTAL.fullmatch(entry.name)
            if match and entry.is_dir() and not entry.is_symlink():
                sessions.setdefault(match[1], []).append((newest_mtime(entry), entry))
        for variants in sessions.values():
            variants.sort(reverse=True)
            incremental.extend(entry for mtime, entry in variants[1:] if mtime < cutoff)
    return stale, incremental


def plan_cargo(checkouts, policy, now, excluded=()):
    actions, keeps = [], []
    cutoff = now - policy["cargo_stale_days"] * 86400
    for checkout in checkouts:
        if excluded_path(checkout / "out/cargo", excluded):
            keeps.append({"path": str(checkout / "out/cargo"), "reason": "excluded_by_argv"})
            continue
        if broker_active(checkout):
            keeps.append({"path": str(checkout / "out/cargo"), "reason": "broker_active"})
            continue
        for profile in cargo_profiles(checkout / "out/cargo"):
            stale, incremental = cargo_stale_units(profile, cutoff)
            for unit_hash, paths in sorted(stale.items()):
                actions.append(action(
                    "cargo_stale_variant", checkout, paths[0], sum(map(allocated_bytes, paths)),
                    "superseded_unit_variant_older_than_cutoff", checkout=str(checkout),
                    unit_hash=unit_hash, paths=sorted(map(str, paths)), cutoff_unix=int(cutoff),
                    path_identities={str(p): file_identity(os.lstat(p)) for p in paths}))
            for entry in incremental:
                actions.append(action(
                    "cargo_stale_variant", checkout, entry, allocated_bytes(entry),
                    "superseded_incremental_session_older_than_cutoff", checkout=str(checkout),
                    unit_hash=None, paths=[str(entry)], cutoff_unix=int(cutoff),
                    path_identities={str(entry): file_identity(os.lstat(entry))}))
    return actions, keeps


def process_cwds():
    with charged_as("process_inventory"):
        return _process_cwds()


def _process_cwds():
    import subprocess
    if TASK_LANE_BUDGET.get() is not None:
        import selectors
        checkpoint()
        process = subprocess.Popen(["/usr/sbin/lsof", "-a", "-d", "cwd", "-Fn"],
                                   stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                   stderr=subprocess.DEVNULL)
        chunks = []
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                while selector.get_map():
                    checkpoint()
                    for key, _ in selector.select(timeout=min(0.05, remaining_seconds())):
                        budget = TASK_LANE_BUDGET.get()
                        capacity = min(CHUNK_BYTES, budget["max_hash_bytes"] - budget["hash_bytes"])
                        if capacity == 0:
                            raise MaintenanceBudgetExceeded("maintenance_hash_bytes_exhausted")
                        chunk = os.read(key.fileobj.fileno(), capacity)
                        checkpoint(byte_count=len(chunk))
                        if chunk:
                            chunks.append(chunk)
                        else:
                            selector.unregister(key.fileobj)
                code = process.wait(timeout=remaining_seconds())
            result = subprocess.CompletedProcess([], code, b"".join(chunks).decode("utf-8", "replace"))
        except subprocess.TimeoutExpired as error:
            raise MaintenanceDeadline("maintenance_deadline_reached") from error
        finally:
            if process.poll() is None:
                process.kill()
            process.wait()
            process.stdout.close()
    else:
        result = subprocess.run(["/usr/sbin/lsof", "-a", "-d", "cwd", "-Fn"], capture_output=True,
                                text=True, check=False, timeout=remaining_seconds())
    require(result.returncode == 0, "process_inventory_unavailable_keep")
    checkpoint(byte_count=len(result.stdout.encode()))
    cwds = set()
    for line in result.stdout.splitlines():
        checkpoint(entries=1)
        if line.startswith("n/"):
            cwds.add(line[1:])
    return cwds


def cold_store_present(entry):
    """A lane's `out/cold` may hold the only restore object of another
    checkout's stub, so any entry in it (or an unreadable store) keeps the
    lane from retirement.  Cache drops never touch `out/cold`."""
    cold = entry / "out/cold"
    try:
        if cold.is_symlink() or (cold.exists() and not cold.is_dir()):
            return True
        if not cold.exists():
            return False
        with os.scandir(cold) as entries:
            checkpoint(entries=1)
            return any(True for _ in entries)
    except OSError:
        return True


def lane_last_work(entry):
    """When the lane last committed, switched branches or ran a flight.  The
    Git index is left out: a status run in passing rewrites it."""
    return max((p.stat().st_mtime for p in (
        entry / ".git/HEAD", entry / ".git/logs/HEAD",
        entry / "out/run/build-broker/receipts") if p.exists()), default=0)


def evaluate_workspace(source, entry, policy, now, cwds, cache_only=False):
    """Return (decision, reasons).  Owner changes are never reclaimed."""
    if seed_claim_present(entry):
        return "keep", [GATE_SEED_CLAIM_PINNED]
    if reuse_retention_present(entry):
        return "keep", ["gate_reuse_evidence_pinned"]
    name = entry.name
    if not (entry / workspace().MANIFEST).is_file():
        return "keep", ["unmanaged_workspace_without_manifest"]
    try:
        manifest = json.loads((entry / workspace().MANIFEST).read_text())
        lease = workspace().read_lease(entry, name)
    except (OSError, ValueError, workspace().WorkspaceError):
        return "keep", ["workspace_manifest_or_lease_invalid"]
    if (not isinstance(manifest, dict) or manifest.get("schema") != workspace().SCHEMA
            or workspace().RETIRED_TASK_MARKER in manifest
            or not names_checkout(manifest.get("workspace"), entry)):
        return "keep", ["workspace_manifest_identity_mismatch"]
    state = workspace().lease_state(lease, now)
    cache_cutoff = now - policy.get("cache_idle_hours", CACHE_IDLE_HOURS) * 3600
    merged_idle = False
    if state == "active":
        # A lease outlives the work it was taken for.  Once the lane's commit is
        # in the source and the lane has rested, only what it can rebuild goes;
        # the lease, the source, Git and the evidence stay.
        merged_idle = (cache_only and not os.path.lexists(entry / OUTPUT_HOLD)
                       and lane_last_work(entry) < cache_cutoff and contained_in_source(
                           source, git_output(entry, "rev-parse", "HEAD").strip()))
        if not merged_idle:
            return "keep", ["lease_active"]
    if state in ("legacy_unleased", "expired") and cache_only:
        if lane_last_work(entry) >= cache_cutoff:
            return "keep", [state + "_recent_activity"]
    elif state in ("legacy_unleased", "expired"):
        activity = max((p.stat().st_mtime for p in (
            entry / ".git/index", entry / ".git/HEAD", entry / ".git/logs/HEAD",
            entry / "out/run/build-broker/receipts") if p.exists()), default=0)
        if activity >= now - policy["workspace_idle_days"] * 86400:
            return "keep", [state + "_recent_activity"]
    if broker_active(entry):
        return "keep", ["broker_active"]
    if any(cwd == str(entry) or cwd.startswith(str(entry) + "/") for cwd in cwds):
        return "keep", ["process_cwd_inside_workspace"]
    if cache_only:
        # No source, Git history or evidence is removed. Walking them and
        # proving integration would add latency without protecting this cache.
        return "cargo_only", ["lease_active_merged_idle_regenerable_cache" if merged_idle
                              else "inactive_regenerable_cache"]
    reasons = []
    status = git_output(entry, "status", "--porcelain", "--untracked-files=all", "--ignored")
    for line in status.splitlines():
        path = line[3:]
        if line.startswith("!! ") and (path.startswith(("out/", "dist/"))
                                       or "__pycache__" in Path(path).parts
                                       or Path(path).name == ".DS_Store"):
            continue
        reasons.append("owner_changes_present")
        break
    tips = set(git_output(entry, "for-each-ref", "--format=%(objectname)", "refs/heads",
                          "refs/stash").split())
    tips.add(git_output(entry, "rev-parse", "HEAD").strip())
    if not all(contained_in_source(source, tip) for tip in sorted(tips)):
        reasons.append("commits_not_contained_in_source_refs")
    review = entry / "out/review"
    if review.is_dir() and any(review.iterdir()):
        reasons.append("workspace_review_evidence_present")
    if cold_store_present(entry):
        reasons.append("workspace_cold_store_present")
    return ("cargo_only" if reasons else "retire"), reasons or ["lease_" + state + "_clean_integrated"]


def contained_in_source(source, tip):
    """A lane commit is integrated only when a source ref already contains it."""
    try:
        git_output(source, "cat-file", "-e", tip + "^{commit}")
    except (MaintenanceBudgetExceeded, MaintenanceDeadline):
        raise  # A stop is not an answer about the commit (#195).
    except LifecycleError:
        return False
    return bool(git_output(source, "for-each-ref", "--count=1", "--contains", tip).strip())


def canonical_checkout(recorded):
    """Where a recorded absolute checkout path is now.  Only its parents are
    resolved: lanes and sources that moved together to another volume keep
    their old parent as a symlink, so one directory has two spellings.  A
    checkout whose own name is a symlink is not followed."""
    path = Path(recorded)
    return Path(os.path.realpath(path.parent)) / path.name


def names_checkout(recorded, checkout):
    """A recorded path names `checkout` itself.  A copy of a lane still names
    the original, and an unresolvable path names nothing."""
    if not isinstance(recorded, str) or not os.path.isabs(recorded):
        return False
    if recorded == str(checkout):
        return True
    try:
        return canonical_checkout(recorded) == Path(checkout)
    except (OSError, ValueError, RuntimeError):
        return False


def lane_manifest(entry):
    """The lane's own bootstrap manifest and its digest, or None."""
    path = entry / workspace().MANIFEST
    if entry.is_symlink() or not path.is_file() or path.is_symlink():
        return None
    try:
        raw = input_bytes(path) if TASK_LANE_BUDGET.get() is not None else path.read_bytes()
        manifest = input_json(raw) if TASK_LANE_BUDGET.get() is not None else json.loads(raw)
    except (OSError, ValueError):
        return None
    if (not isinstance(manifest, dict) or manifest.get("schema") != workspace().SCHEMA
            or workspace().RETIRED_TASK_MARKER in manifest
            or not names_checkout(manifest.get("workspace"), entry)):
        return None
    return manifest, sha256_bytes(raw)


def task_lane_lease(lane):
    if TASK_LANE_BUDGET.get() is None:
        return workspace().read_lease(lane, lane.name)
    # Preserve every read_lease predicate; do not call its unbounded read_text.
    path = lane / workspace().LEASE
    checkpoint(entries=1)
    if path.is_symlink():
        raise workspace().WorkspaceError("workspace_lease_invalid")
    if not path.exists():
        return None
    try:
        lease = input_json(input_bytes(path))
    except (OSError, ValueError) as error:
        raise workspace().WorkspaceError("workspace_lease_invalid") from error
    if (not isinstance(lease, dict) or lease.get("schema") != workspace().LEASE_SCHEMA
            or lease.get("name") != lane.name or lease.get("state") not in {"active", "released"}
            or not isinstance(lease.get("lease_expires_at_unix"), int)
            or not isinstance(lease.get("generation"), int)
            or any(lease.get(flag) is not False for flag in FALSE_FLAGS)):
        raise workspace().WorkspaceError("workspace_lease_invalid")
    workspace().validate_owner(lease.get("owner"))
    return lease


def evaluate_task_lane(source, lane, owner, now, cwds, found=None, allow_retained_payload=False):
    """Return (decision, reasons, manifest_sha256, lease) for a Task lane: its
    lease names this Task as owner and is no longer active, its manifest
    names this source, and no broker flight or process works in it.  The
    manifest digest and the lease are what was read here (`found`: the
    manifest a caller already read), so the caller records them without
    reading them a second time."""
    def keep(reason):
        return "keep", [reason], None, None

    # #160 E11a §32.4 (P1-1): a gate seed's claim holds both kinds of
    # retirement, at every plan and at the apply's check of its own.
    if seed_claim_present(lane):
        return keep(GATE_SEED_CLAIM_PINNED)
    if reuse_retention_present(lane) and not allow_retained_payload:
        return keep("gate_reuse_evidence_pinned")

    if not (isinstance(owner, str) and owner.startswith(TASK_OWNER_PREFIX)
            and len(owner) > len(TASK_OWNER_PREFIX)):
        return keep("task_lane_owner_invalid")
    found = lane_manifest(lane) if found is None else found
    if found is None:
        return keep("task_lane_manifest_invalid")
    if found[0].get("source_repository") != str(source):
        return keep("task_lane_source_mismatch")
    try:
        lease = task_lane_lease(lane)
    except workspace().WorkspaceError:
        return keep("workspace_manifest_or_lease_invalid")
    if lease is None:
        return keep("task_lane_unleased")
    if lease.get("owner") != owner:
        return keep("task_lane_owner_mismatch")
    state = workspace().lease_state(lease, now)
    if state == "active":
        return keep("lease_active")
    if broker_active(lane):
        return keep("broker_active")
    if any(cwd == str(lane) or cwd.startswith(str(lane) + "/") for cwd in cwds):
        return keep("process_cwd_inside_workspace")
    # The Task's own evidence cannot vouch for another checkout's stub whose
    # only restore object lives in this lane's cold store (PR #151 review).
    if cold_store_present(lane):
        return keep("workspace_cold_store_present")
    return "retire", ["lease_" + state + "_task_owner"], found[1], lease


def task_evidence_bytes(path, lane):
    """Read the file through its pinned, verified parent, never by reopening
    the pathname after a location check. Parent aliases may name an external
    copy, but their resolved directory chain must stay outside the lane and
    still name the same open directories before and after the read. This is
    path/read revalidation, not containment of unrelated filesystem writers."""
    descriptors, edges = [], []

    def same_inode(left, right):
        return (left.st_dev, left.st_ino) == (right.st_dev, right.st_ino)

    try:
        try:
            parent = path.parent.resolve(strict=True)
        except RuntimeError as error:  # pathlib's symlink-loop error on older Python
            raise LifecycleError("task_evidence_unavailable") from error
        require(parent != lane and lane not in parent.parents, "task_evidence_inside_lane")
        lane_stat = os.stat(lane, follow_symlinks=False)
        require(stat.S_ISDIR(lane_stat.st_mode), "task_evidence_lane_changed")
        flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
        descriptors.append(os.open(parent.anchor, flags))
        for component in parent.parts[1:]:
            checkpoint(entries=1)
            child = os.open(component, flags, dir_fd=descriptors[-1])
            edges.append((descriptors[-1], component, child))
            descriptors.append(child)
            require(not same_inode(os.fstat(child), lane_stat), "task_evidence_inside_lane")
        parent_fd = descriptors[-1]

        def verify_parent():
            for directory, component, child in edges:
                checkpoint(entries=1)
                current = os.stat(component, dir_fd=directory, follow_symlinks=False)
                require(stat.S_ISDIR(current.st_mode)
                        and same_inode(current, os.fstat(child)), "task_evidence_parent_changed")
            # Also bind an original alias to the directory pinned above. An
            # alias swap cannot make the advertised evidence path point inside
            # the lane while we read the old, still-open external directory.
            require(same_inode(os.stat(path.parent), os.fstat(parent_fd)),
                    "task_evidence_parent_changed")

        verify_parent()
        descriptor = os.open(path.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC
                             | os.O_NONBLOCK, dir_fd=parent_fd)
        descriptors.append(descriptor)
        before = os.fstat(descriptor)
        require(stat.S_ISREG(before.st_mode) and before.st_size <= MAX_TEXT_REFERENCE_BYTES,
                "task_evidence_invalid")
        verify_parent()
        with os.fdopen(descriptor, "rb", closefd=False) as stream:
            data = (b"".join(input_chunks(stream, before.st_size))
                    if TASK_LANE_BUDGET.get() is not None
                    else stream.read(MAX_TEXT_REFERENCE_BYTES + 1))
        after = os.fstat(descriptor)
        entry = os.stat(path.name, dir_fd=parent_fd, follow_symlinks=False)
        require(len(data) <= MAX_TEXT_REFERENCE_BYTES and file_identity(before) == file_identity(after)
                and before.st_ctime_ns == after.st_ctime_ns and stat.S_ISREG(entry.st_mode)
                and same_inode(entry, after), "task_evidence_changed_during_read")
        verify_parent()
        return data
    except OSError as error:
        raise LifecycleError("task_evidence_unavailable") from error
    finally:
        for descriptor in reversed(descriptors):
            os.close(descriptor)


def task_evidence(paths, lane):
    """The Task's own copies of what its cycle recorded: regular JSON files
    outside the lane, each with its digest, and the string values of their
    documents (each document is visited once, #195)."""
    records, strings = [], []
    require(paths, "task_evidence_required")
    for raw in paths:
        remaining_seconds()
        path = Path(os.path.abspath(raw))
        require(path != lane and lane not in path.parents, "task_evidence_inside_lane")
        data = task_evidence_bytes(path, lane)
        try:
            input_json(data, strings)
        except ValueError as error:
            raise LifecycleError("task_evidence_unreadable") from error
        records.append({"path": str(path), "sha256": sha256_bytes(data), "bytes": len(data)})
    return records, strings


def file_sha256(path):
    checkpoint(entries=1)
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    digest = hashlib.sha256()
    with os.fdopen(descriptor, "rb") as stream:
        before = os.fstat(stream.fileno())
        require(stat.S_ISREG(before.st_mode), "task_reference_not_regular")
        for chunk in input_chunks(stream, before.st_size):
            checkpoint(byte_count=len(chunk))
            digest.update(chunk)
        after = os.fstat(stream.fileno())
        require(file_identity(before) == file_identity(after)
                and before.st_ctime_ns == after.st_ctime_ns, "task_reference_changed_during_read")
    checkpoint()
    return digest.hexdigest()


# #160 E11a review 8: a referenced file is hashed only while the hash fits a
# quarter of the hash bytes its scope has left; a larger one is recorded by
# its identity and size alone (`digest: unmeasured_size_bound`).
REFERENCE_DIGEST_SHARE = 4


def reference_paths(lane, strings):
    found = set()
    for value in strings:
        if value.startswith(str(lane) + "/"):
            relative = value[len(str(lane)) + 1:]
        elif TASK_LANE_REFERENCE.match(value):
            relative = value
        else:
            continue
        parts = relative.rstrip("/").split("/")
        if all(part not in ("", ".", "..") for part in parts):
            found.add("/".join(parts))
    return sorted(found)


def reference_identity(record):
    """A reference without its digest: what an apply checks again."""
    return {key: value for key, value in record.items() if key not in ("sha256", "digest")}


def lane_references(lane, strings, baseline=None):
    """Every path in the lane that the Task's evidence names (an absolute path
    under the lane, or a relative `out/...` / `target/...` path) among the
    evidence's string values, with what is there now: a directory by its
    identity `(dev, ino, mtime_ns)` without walking it (its size is
    `unmeasured`), a file by its identity `(dev, ino, size, mtime_ns)` and
    its SHA-256 (#160 E11a).  The digest is taken once, by the first plan of
    the lane (the lane intact): with `baseline` (that plan's references) a
    file still the recorded one keeps the recorded digest instead of being
    read again.  A file larger than the hash bytes the scope can spare is
    recorded without one (`unmeasured_size_bound`).  The first plan,
    archived with its attempt, is the record of what the retirement
    destroys."""
    references = []
    for relative in reference_paths(lane, strings):
        checkpoint(entries=1)
        path = lane / relative
        try:
            st = os.lstat(path)
        except (FileNotFoundError, NotADirectoryError):
            references.append({"path": relative, "state": "absent"})
            continue
        if stat.S_ISREG(st.st_mode):
            record = {"path": relative, "state": "file", "bytes": st.st_size, "dev": st.st_dev,
                      "ino": st.st_ino, "mtime_ns": st.st_mtime_ns, "ctime_ns": st.st_ctime_ns}
            prior = (baseline or {}).get(relative)
            budget = TASK_LANE_BUDGET.get()
            spare = (None if budget is None else
                     (budget["max_hash_bytes"] - budget["hash_bytes"]) // REFERENCE_DIGEST_SHARE)
            if isinstance(prior, dict) and reference_identity(prior) == record:
                # Still the file the first plan recorded: its record stands.
                if isinstance(prior.get("sha256"), str):
                    record.update(sha256=prior["sha256"], digest="first_plan")
                else:
                    record["digest"] = "unmeasured_size_bound"
            elif spare is not None and st.st_size > spare:
                record["digest"] = "unmeasured_size_bound"
            else:
                record.update(sha256=file_sha256(path), digest="measured")
            references.append(record)
        elif stat.S_ISDIR(st.st_mode):
            references.append({"path": relative, "state": "directory", "dev": st.st_dev,
                               "ino": st.st_ino, "mtime_ns": st.st_mtime_ns,
                               "size_measurement": "unmeasured"})
        elif stat.S_ISLNK(st.st_mode):
            references.append({"path": relative, "state": "symlink",
                               "target": os.readlink(path)})
        else:
            references.append({"path": relative, "state": "other", "mode": st.st_mode})
    return references


def references_unchanged(lane, strings, recorded):
    """The apply's check of the plan's references: each is still what the
    plan recorded, by identity; nothing is read again (#160 E11a)."""
    current = [reference_identity(item) for item in lane_references(lane, strings, {
        item["path"]: item for item in recorded if item.get("state") == "file"})]
    return current == [reference_identity(item) for item in recorded]


def reference_baseline(path, expected_sha256, lane):
    """The references of the first plan of this lane's retirement, from the
    Task's saved copy of that plan (outside the lane), by path."""
    data = task_evidence_bytes(Path(os.path.abspath(path)), lane)
    require(sha256_bytes(data) == expected_sha256, "task_lane_reference_baseline_changed")
    try:
        plan = input_json(data)
    except ValueError as error:
        raise LifecycleError("task_lane_reference_baseline_invalid") from error
    actions = plan.get("actions") if isinstance(plan, dict) else None
    require(plan.get("schema") == PLAN_SCHEMA and isinstance(actions, list) and len(actions) == 1
            and actions[0].get("kind") == "task_lane_retire"
            and actions[0].get("path") == str(lane)
            and isinstance(actions[0].get("references"), list),
            "task_lane_reference_baseline_invalid")
    return {item["path"]: item for item in actions[0]["references"]
            if isinstance(item, dict) and isinstance(item.get("path"), str)}


def directory_identity(st):
    return b"%d:%d:%d" % (st.st_dev, st.st_ino, st.st_mtime_ns)


# The contract of `task_lane_retire` plans and results (#160 E11a review 5):
# partial inventories, the identity tail and the progress fields.  A runtime
# refuses a plan without it instead of applying it.
TASK_LANE_CONTRACT = "partial_inventory.v2"
# A listing share smaller than this many entry units is no plan (#160 E11a
# review 8): the plan stops as out of budget instead of listing nothing.
LISTING_MIN_UNITS = 256
# The directories of a Task lane where its apply guard may create names: their
# files are listed with their identity (`g`).
GUARD_DIRECTORIES = frozenset({(b".git", b"kagiroi"), (b".git", b"kagiroi", b"build-broker")})
# #160 E11a: a bounded listing may use this fraction (1/LISTING_SHARE) of the
# entry units and of the time its scope has left when the listing starts, and
# a quarter of the hash bytes left for its own record: the plan's other
# stages have been paid for by then, and its apply, given a scope of the same
# size, re-reads that record and removes what it lists.  A fixed share, never
# an operating value: a lane that does not fit is listed over several passes.
LISTING_SHARE = 2
LISTING_RECORD_SHARE = 4


def lane_inventory(directory, listing_limit=None, held=frozenset(), pinned=frozenset()):
    """The allocated bytes and the removal listing of `directory`, from one
    lazy fd-relative walk (#195), charged as `bounded_tree_stats` charges.

    The listing is NUL-terminated tokens: `d<name>` and then
    `<dev>:<ino>:<mtime_ns>` when a directory is entered (the directory
    itself first, with an empty name), `f<name>` for any other entry, and
    `e` when a directory's listing ends.  A directory's identity is taken
    from its open descriptor before its listing is read, and adding,
    removing or renaming an entry in it moves its mtime.

    `held` (paths of names under `directory`, `()` for itself) is what a
    removal never takes (#160 E11a): such a directory is entered as
    `k<name>` and such another entry is recorded as `h<name>`, each after
    every other entry of its directory, so that a listing cut short never
    reaches them before the rest.

    In a directory of `pinned` (paths), any other entry is recorded as
    `g<name>` and then `<dev>:<ino>:<mtime_ns>`, so that a removal knows it
    by its identity, not only its name (#160 E11a review 10).  Every
    directory must be on the filesystem of `directory`: a mount below it
    refuses the listing (`task_lane_crosses_filesystem`).

    `listing_limit` (entry units) bounds the walk (#160 E11a); with it the
    walk also stops at a share of the time and hash bytes its scope has
    left.  Where it stops, each directory still open is closed with `p`
    (entered, not wholly listed, never removed) and the listing is not
    `complete`: it is a valid listing of what it names, so a lane larger
    than one plan is retired over several passes.  The bytes are those of
    the entries listed, a lower bound when the listing is partial."""
    flags = DIRECTORY_FLAGS
    directory, stack, parent_fd = Path(directory), [], None
    tokens, total = [], 0
    counts = {"entries": 0, "directories": 0, "listed_entries": 0, "complete": True}
    units, raw_size, stop_at, raw_cap = 0, 0, None, MAX_TASK_LANE_INVENTORY_BYTES
    if listing_limit is not None:
        require(isinstance(listing_limit, int) and not isinstance(listing_limit, bool)
                and listing_limit >= 0, "listing_limit_invalid")
        left = remaining_seconds()
        if left is not None:
            stop_at = time.monotonic() + left / LISTING_SHARE
        budget = TASK_LANE_BUDGET.get()
        if budget is not None:
            raw_cap = min(raw_cap, (budget["max_hash_bytes"] - budget["hash_bytes"])
                          // LISTING_RECORD_SHARE)

    def emit(token):
        nonlocal raw_size
        tokens.append(token)
        raw_size += len(token) + 1

    def bounded():
        # Room for closing every open directory and one more entry.
        return listing_limit is not None and (
            units >= listing_limit
            or (stop_at is not None and time.monotonic() >= stop_at)
            or raw_size + len(stack) * 2 + 1024 + 64 > raw_cap)

    def enter(parent, name, before, path):
        checkpoint()
        try:
            descriptor = os.open(name, flags, dir_fd=parent)
        except OSError as error:
            error.lane_path = path
            raise
        try:
            opened = os.fstat(descriptor)
            require(same_inode(before, opened), "maintenance_directory_changed")
            listing = os.scandir(descriptor)
        except OSError as error:
            os.close(descriptor)
            error.lane_path = path
            raise
        except BaseException:
            os.close(descriptor)
            raise
        stack.append((descriptor, listing, path, []))
        emit((b"k" if path in held else b"d") + (path[-1] if path else b""))
        emit(directory_identity(opened))

    def record(descriptor, name, current, path):
        nonlocal total
        total += current.st_blocks * 512
        counts["entries"] += 1
        if stat.S_ISDIR(current.st_mode):
            if current.st_dev != root.st_dev:
                raise CrossesFilesystem(path)
            counts["directories"] += 1
            enter(descriptor, name, current, path)
        elif path in held:
            emit(b"h" + path[-1])
        elif path[:-1] in pinned:
            emit(b"g" + path[-1])
            emit(directory_identity(current))
        else:
            emit(b"f" + path[-1])

    try:
        checkpoint(entries=1)
        root = os.lstat(directory)
        require(stat.S_ISDIR(root.st_mode), "task_lane_not_directory")
        total += root.st_blocks * 512
        parent_fd = os.open(directory.parent, flags)
        enter(parent_fd, directory.name, root, ())
        while stack:
            descriptor, listing, path, late = stack[-1]
            if bounded():
                while stack:
                    descriptor, listing, _, _ = stack.pop()
                    listing.close()
                    os.close(descriptor)
                    emit(b"p")
                counts["complete"] = False
                break
            # Charging the EOF probe too is deliberate and conservative.
            checkpoint(entries=1)
            units += 1
            entry = next(listing, None)
            if entry is None:
                if late:
                    record(descriptor, *late.pop(0))
                    continue
                listing.close()
                os.close(descriptor)
                stack.pop()
                emit(b"e")
                continue
            name = os.fsencode(entry.name)
            try:
                current = os.stat(entry.name, dir_fd=descriptor, follow_symlinks=False)
            except OSError as error:
                error.lane_path = path + (name,)
                raise
            counts["listed_entries"] += 1
            if path + (name,) in held:
                late.append((entry.name, current, path + (name,)))
                continue
            record(descriptor, entry.name, current, path + (name,))
    finally:
        for descriptor, listing, _, _ in reversed(stack):
            listing.close()
            os.close(descriptor)
        if parent_fd is not None:
            os.close(parent_fd)
    return total, b"\0".join(tokens) + b"\0", counts


def inventory_record(raw, counts):
    """The listing as the plan records it: compressed, with its size and
    digest; the plan's own SHA-256 binds it to the apply."""
    import base64
    import zlib
    return {"format": TASK_LANE_INVENTORY, "encoding": "zlib+base64", "bytes": len(raw),
            "sha256": sha256_bytes(raw), **counts,
            "data": base64.b64encode(zlib.compress(raw, 9)).decode("ascii")}


def parse_directory_identity(token):
    parts = token.split(b":")
    require(len(parts) == 3 and all(part.isdigit() for part in parts),
            "task_lane_inventory_invalid_replan")
    return tuple(int(part) for part in parts)


def inventory_tokens(record):
    """The recorded listing, decoded and checked before anything is removed:
    its size (bounding the decompression), digest, grammar and counts.  A
    `p` (a directory not wholly listed) is valid only in a listing that says
    it is not complete (#160 E11a)."""
    import base64
    import binascii
    import zlib
    invalid = "task_lane_inventory_invalid_replan"
    numbers = ("bytes", "entries", "directories", "listed_entries")
    require(isinstance(record, dict)
            and set(record) == {"format", "encoding", "sha256", "data", "complete", *numbers}
            and record["format"] == TASK_LANE_INVENTORY and record["encoding"] == "zlib+base64"
            and all(isinstance(record[key], int) and not isinstance(record[key], bool)
                    and record[key] >= 0 for key in numbers)
            and isinstance(record["complete"], bool)
            and record["listed_entries"] >= record["entries"]
            and 0 < record["bytes"] <= MAX_TASK_LANE_INVENTORY_BYTES
            and isinstance(record["sha256"], str) and SHA256.match(record["sha256"])
            and isinstance(record["data"], str), invalid)
    checkpoint(byte_count=len(record["data"]))
    try:
        packed = base64.b64decode(record["data"].encode("ascii"), validate=True)
    except (binascii.Error, ValueError, UnicodeEncodeError) as error:
        raise LifecycleError(invalid) from error
    # Reserve the recorded size before inflating; never inflate past it.
    checkpoint(byte_count=record["bytes"])
    inflater = zlib.decompressobj()
    try:
        raw = inflater.decompress(packed, record["bytes"] + 1)
    except zlib.error as error:
        raise LifecycleError(invalid) from error
    require(len(raw) == record["bytes"] and inflater.eof and not inflater.unconsumed_tail
            and not inflater.unused_data, invalid)
    require(sha256_bytes(raw) == record["sha256"], invalid)
    tokens = raw.split(b"\0")
    require(tokens.pop() == b"" and tokens[:1] in ([b"d"], [b"k"]), invalid)
    depth, index, entries, directories = 0, 0, 0, 0
    while index < len(tokens):
        require(depth > 0 or index == 0, invalid)
        kind, name = tokens[index][:1], tokens[index][1:]
        index += 1
        if kind in (b"e", b"p") and not name:
            require(kind == b"e" or not record["complete"], invalid)
            depth -= 1
            continue
        require(kind in (b"d", b"k", b"f", b"h", b"g") and (name or index == 1)
                and b"/" not in name and name not in (b".", b".."), invalid)
        if kind in (b"f", b"h"):
            entries += 1
            continue
        if kind == b"g":
            require(index < len(tokens), invalid)
            parse_directory_identity(tokens[index])
            index += 1
            entries += 1
            continue
        require(index < len(tokens), invalid)
        parse_directory_identity(tokens[index])
        index += 1
        depth += 1
        if index > 2:
            entries += 1
            directories += 1
    require(depth == 0 and (entries, directories) == (record["entries"], record["directories"]),
            invalid)
    return tokens


SCHEDULER_LOCK = (b".git", b"kagiroi", b"build-broker", b"scheduler-v2.lock")


def lane_skeleton():
    """What lets a plan recognise a directory as this Task's lane (#160
    E11a), as paths of names under the lane in the order the tail removes
    them: the lane's manifest and lease, the apply guard's scheduler lock and
    its directory, `.git/kagiroi`, `.git` and the lane itself.  An
    ordinary pass never removes them; the tail does, last of all."""
    manifest, lease = workspace().MANIFEST, workspace().LEASE
    require(manifest.parent == lease.parent and manifest.parts[:2] == (".git", "kagiroi")
            and len(manifest.parts) == 3, "task_lane_identity_layout_unknown")
    kagiroi = (b".git", b"kagiroi")
    # #160 E11a review 6 (L4): the scheduler lock as late as it can go (after
    # the manifest and the lease, before the directory that holds it), so a
    # lock on it is held over every other removal of the lane's identity.
    return (kagiroi + (os.fsencode(manifest.name),), kagiroi + (os.fsencode(lease.name),),
            SCHEDULER_LOCK, SCHEDULER_LOCK[:-1], kagiroi, (b".git",), ())


def remove_task_lane(directory, tokens, guard_created=frozenset(), skeleton=frozenset()):
    """Remove what the plan's listing names, through pinned descriptors, and
    nothing else (#160 E11a); the plan's walk is not repeated.

    Every directory is opened by name under its pinned parent, never
    following a link, and must be the directory the plan saw (device and
    inode).  When its mtime is still the plan's, its entries are the listed
    ones: each `f` is unlinked and each `d` entered by name.  When it moved
    (an entry was added, removed or renamed since the plan), a listed name
    may now be another file: its files stay, its listed directories are
    still entered when they are the ones recorded, and it is not removed
    unless empty; it is counted in `deferred_directories` for a later plan.
    The only names that do not move it are those this apply's own guard
    created (`guard_created`, paths under `directory`), and only while the
    directory holds exactly its listed names and those.  `k` / `h` entries
    and `p` directories stay (`lane_inventory`); a listed name that is in
    `skeleton` without being held refuses the listing.  Each open, unlink,
    listing step and removal of a directory is one charged entry unit."""
    flags = DIRECTORY_FLAGS
    directory = Path(directory)
    stack, parent_fd, index = [], None, 0
    summary = {"removed_entries": 0, "removed_allocated_bytes": 0, "deferred_directories": 0,
               "listed_directories": 0}
    skeleton = frozenset(skeleton)

    def frame_names(position):
        """The names a frame's listing records and whether it ends with `e`."""
        names, depth = set(), 0
        while True:
            checkpoint()
            token = tokens[position]
            kind = token[:1]
            if kind in (b"e", b"p"):
                if depth == 0:
                    return names, kind == b"e"
                depth -= 1
                position += 1
                continue
            if depth == 0:
                names.add(token[1:])
            if kind in (b"d", b"k", b"g"):
                depth += kind != b"g"
                position += 2
            else:
                position += 1

    def guard_only(descriptor, path, position):
        """The directory moved only by names this apply's guard created.  Its
        other files are `g` entries, each removed only while it is still the
        recorded file (#160 E11a review 10)."""
        created = {item[-1] for item in guard_created if item[:-1] == path}
        if not created:
            return False
        names, whole = frame_names(position)
        if not whole:
            return False
        expected, current = names | created, set()
        with os.scandir(descriptor) as listing:
            for entry in listing:
                checkpoint(entries=1)
                current.add(os.fsencode(entry.name))
                if len(current) > len(expected):
                    return False
        return current == expected

    def enter(parent, name, planned, path, held, position):
        """Open `name` under `parent`; None when it is not the recorded
        directory and its parent moved (deferred)."""
        descriptor = os.open(name, flags, dir_fd=parent)
        try:
            opened = os.fstat(descriptor)
            if (opened.st_dev, opened.st_ino) != planned[:2]:
                os.close(descriptor)
                return None
            # Never into another filesystem (#160 E11a review 7).
            require(not stack or opened.st_dev == stack[0]["opened"].st_dev,
                    "task_lane_crosses_filesystem")
            moved = (opened.st_mtime_ns != planned[2]
                     and not guard_only(descriptor, path, position))
        except BaseException:
            os.close(descriptor)
            raise
        stack.append({"parent": parent, "name": name, "fd": descriptor, "opened": opened,
                      "path": path, "held": held, "moved": moved, "stays": False})
        summary["listed_directories"] += 1
        return stack[-1]

    def skip_subtree(position):
        depth = 1
        while depth:
            checkpoint()
            token = tokens[position]
            position += 1
            if token[:1] in (b"d", b"k"):
                depth, position = depth + 1, position + 1
            elif token[:1] == b"g":
                position += 1
            elif token in (b"e", b"p"):
                depth -= 1
        return position

    def removed_now(blocks):
        summary["removed_entries"] += 1
        summary["removed_allocated_bytes"] += blocks

    def leave(whole):
        frame = stack.pop()
        os.close(frame["fd"])
        checkpoint(entries=1)
        stays = frame["held"] or not whole or frame["stays"]
        if not stays:
            current = os.stat(frame["name"], dir_fd=frame["parent"], follow_symlinks=False)
            require(stat.S_ISDIR(current.st_mode) and same_inode(current, frame["opened"]),
                    "maintenance_directory_changed")
            try:
                os.rmdir(frame["name"], dir_fd=frame["parent"])
            except OSError as error:
                # A moved directory may hold what made it move.
                if not frame["moved"] or error.errno not in (errno.ENOTEMPTY, errno.EEXIST):
                    raise
                stays = True
            else:
                removed_now(current.st_blocks * 512)
            checkpoint()
        if stays and whole and not frame["held"]:
            summary["deferred_directories"] += 1
        if stays and stack:
            stack[-1]["stays"] = True

    try:
        parent_fd = os.open(directory.parent, flags)
        checkpoint(entries=1)
        root = enter(parent_fd, directory.name, parse_directory_identity(tokens[1]), (),
                     tokens[0] == b"k", 2)
        require(root is not None, "task_lane_inventory_changed_keep")
        # §32.5 (P1-A): a Task lane's root is held here; only the tail
        # removes it (through its tombstone), never a name checked and then
        # removed by name.
        require(not skeleton or root["held"], "task_lane_identity_listed_for_removal")
        index = 2
        while stack:
            frame = stack[-1]
            token = tokens[index]
            index += 1
            kind, name = token[:1], token[1:]
            if kind in (b"e", b"p"):
                leave(kind == b"e")
                continue
            path = frame["path"] + (name,)
            require(kind in (b"h", b"k") or path not in skeleton,
                    "task_lane_identity_listed_for_removal")
            if kind == b"h":
                frame["stays"] = True
            elif kind == b"g":
                recorded = parse_directory_identity(tokens[index])
                index += 1
                checkpoint(entries=1)
                try:
                    current = os.stat(name, dir_fd=frame["fd"], follow_symlinks=False)
                except FileNotFoundError:
                    current = None
                if (frame["moved"] or current is None or stat.S_ISDIR(current.st_mode)
                        or (current.st_dev, current.st_ino) != recorded[:2]):
                    # Not the recorded file (or gone): never this apply's.
                    frame["stays"] = frame["stays"] or current is not None
                    continue
                os.unlink(name, dir_fd=frame["fd"])
                removed_now(current.st_blocks * 512 if current.st_nlink == 1 else 0)
                checkpoint()
            elif kind == b"f":
                if frame["moved"]:
                    frame["stays"] = True
                    continue
                checkpoint(entries=1)
                current = os.stat(name, dir_fd=frame["fd"], follow_symlinks=False)
                try:
                    os.unlink(name, dir_fd=frame["fd"])
                except OSError as error:
                    error.lane_path = "/".join(os.fsdecode(part) for part in path)
                    raise
                removed_now(current.st_blocks * 512 if current.st_nlink == 1 else 0)
                checkpoint()
            else:
                planned = parse_directory_identity(tokens[index])
                index += 1
                checkpoint(entries=1)
                try:
                    child = enter(frame["fd"], os.fsdecode(name), planned, path, kind == b"k",
                                  index)
                except (FileNotFoundError, NotADirectoryError):
                    if not frame["moved"]:
                        raise
                    child = None
                if child is None:
                    # Another directory (or none) under the listed name.
                    require(frame["moved"], "task_lane_inventory_changed_keep")
                    frame["stays"] = True
                    index = skip_subtree(index)
        require(index == len(tokens), "task_lane_inventory_invalid_replan")
    except (LifecycleError, OSError) as error:
        if summary["removed_entries"]:
            raise PartialDeletion(error, summary["removed_entries"], summary) from error
        raise
    finally:
        for frame in reversed(stack):
            os.close(frame["fd"])
        if parent_fd is not None:
            os.close(parent_fd)
    return summary


def open_lane_path(lane, relative, recorded):
    """A pinned descriptor of the directory holding `relative` (a path of
    names under `lane`, `()` for the lane itself), each directory on the way
    checked against its `recorded` identity (path -> (dev, ino))."""
    flags = DIRECTORY_FLAGS
    descriptors = [os.open(lane.parent, flags)]
    try:
        chain = [()] + [relative[:depth] for depth in range(1, len(relative))]
        names = [os.fsencode(lane.name)] + list(relative[:-1])
        for path, name in (zip(chain, names) if relative else ()):
            checkpoint(entries=1)
            descriptors.append(os.open(name, flags, dir_fd=descriptors[-1]))
            opened = os.fstat(descriptors[-1])
            require((opened.st_dev, opened.st_ino) == recorded.get(path),
                    "task_lane_tail_identity_changed")
    except BaseException:
        for descriptor in reversed(descriptors):
            os.close(descriptor)
        raise
    for descriptor in descriptors[:-1]:
        os.close(descriptor)
    return descriptors[-1]


def skeleton_state(lane):
    """The lane's identity skeleton as it is now, or None when the lane holds
    anything else: each present entry of `lane_skeleton()` with its path,
    kind and identity, leaf first (#160 E11a).  Bounded: no directory of the
    skeleton is listed past the names it may hold."""
    order = lane_skeleton()
    allowed = {path: {item[-1] for item in order if item and item[:-1] == path}
               for path in order}
    directories = {item[:-1] for item in order if item}
    flags, present = DIRECTORY_FLAGS, {}

    def visit(parent_fd, name, path, before):
        checkpoint(entries=1)
        descriptor = os.open(name, flags, dir_fd=parent_fd)
        try:
            if not same_inode(os.fstat(descriptor), before):
                return False
            present[path] = before
            count = 0
            with os.scandir(descriptor) as listing:
                for entry in listing:
                    checkpoint(entries=1)
                    count += 1
                    child_name = os.fsencode(entry.name)
                    if child_name not in allowed[path] or count > len(allowed[path]):
                        return False
                    current = os.stat(entry.name, dir_fd=descriptor, follow_symlinks=False)
                    child = path + (child_name,)
                    if current.st_dev != root.st_dev:
                        return False
                    if child in directories:
                        if not (stat.S_ISDIR(current.st_mode)
                                and visit(descriptor, entry.name, child, current)):
                            return False
                    elif stat.S_ISREG(current.st_mode):
                        present[child] = current
                    else:
                        return False
            return True
        finally:
            os.close(descriptor)

    root = os.lstat(lane)
    require(stat.S_ISDIR(root.st_mode), "task_lane_not_directory")
    parent_fd = os.open(lane.parent, flags)
    try:
        if not visit(parent_fd, lane.name, (), root):
            return None
    finally:
        os.close(parent_fd)
    return [{"path": "/".join(map(os.fsdecode, path)),
             "type": "directory" if stat.S_ISDIR(present[path].st_mode) else "file",
             "dev": present[path].st_dev, "ino": present[path].st_ino,
             "blocks": present[path].st_blocks}
            for path in order if path in present]


def entry_path(entry):
    return tuple(os.fsencode(part) for part in entry["path"].split("/")) if entry["path"] else ()


def tombstone_name(lane):
    """The name the lane's root is renamed to, under the same parent, before
    it is removed (#160 E11a §32.5, P1-A): hidden, never a lane's name, and
    not predictable (128 random bits)."""
    import secrets
    return ".%s.retire-%s" % (lane.name, secrets.token_hex(16))


def valid_tombstone(lane, name):
    return (isinstance(name, str) and name.startswith(".%s.retire-" % lane.name)
            and "/" not in name and "\0" not in name
            and len(os.fsencode(name)) <= 255)


def rename_noreplace(directory, source, destination):
    """Rename `source` to `destination` under the directory descriptor,
    failing when `destination` exists (`FileExistsError`): macOS
    `renameatx_np` with `RENAME_EXCL`, Linux `renameat2` with
    `RENAME_NOREPLACE`; elsewhere refused (§32.5)."""
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    if hasattr(libc, "renameatx_np"):
        operation, flag = libc.renameatx_np, 0x00000004
    elif hasattr(libc, "renameat2"):
        operation, flag = libc.renameat2, 0x00000001
    else:
        raise LifecycleError("task_lane_tail_rename_noreplace_unavailable")
    operation.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p,
                          ctypes.c_uint]
    operation.restype = ctypes.c_int
    if operation(directory, os.fsencode(source), directory, os.fsencode(destination), flag):
        value = ctypes.get_errno()
        raise OSError(value, os.strerror(value), source)


def root_unlinked(descriptor):
    """Whether the directory `descriptor` holds was itself unlinked (§32.5).
    Measured on macOS APFS (2026-11-16): `st_nlink` of a removed directory's
    descriptor stays 2, and `F_GETPATH` returns its last path; creating a
    name in it fails with `ENOENT` only once it is removed.  A probe that is
    created (the directory is still linked somewhere) is removed again and
    answers no.  Other platforms are not measured: no."""
    if sys.platform != "darwin":
        return False
    import secrets
    probe = ".probe-" + secrets.token_hex(8)
    try:
        os.mkdir(probe, 0o700, dir_fd=descriptor)
    except FileNotFoundError:
        return True
    except OSError:
        return False
    try:
        os.rmdir(probe, dir_fd=descriptor)
    except OSError:
        pass
    return False


def remove_root(parent, name, recorded, tombstone):
    """Remove the lane's root `name` under `parent` only as the directory
    recorded (#160 E11a §32.5, P1-A): never "checked, then removed by
    name".  It is renamed (no replace) to its `tombstone` under the same
    parent, the tombstone opened (`O_DIRECTORY|O_NOFOLLOW`) and its
    descriptor checked against the recorded identity, removed, and its
    removal confirmed on that descriptor (`root_unlinked`).  Short of a
    confirmed removal, a tombstone still there is put back under the lane's
    name (no replace); one that cannot be put back is named in the error.
    The parent is made durable last (§32.4)."""
    require(sys.platform == "darwin", "task_lane_tail_root_unlink_unverifiable_platform")
    try:
        rename_noreplace(parent, name, tombstone)
    except FileNotFoundError as error:
        raise LifecycleError("task_lane_tail_root_absent_unconfirmed") from error
    except FileExistsError as error:
        raise LifecycleError("task_lane_tail_tombstone_exists") from error
    removed = False
    try:
        descriptor = os.open(tombstone, DIRECTORY_FLAGS, dir_fd=parent)
        try:
            opened = os.fstat(descriptor)
            require((opened.st_dev, opened.st_ino) == recorded,
                    "task_lane_tail_root_identity_mismatch")
            os.rmdir(tombstone, dir_fd=parent)
            removed = True
            require(root_unlinked(descriptor), "task_lane_tail_root_unlink_unconfirmed")
        finally:
            os.close(descriptor)
    except BaseException as error:
        if not removed:
            try:
                rename_noreplace(parent, tombstone, name)
            except OSError as failure:
                # Gone from the tombstone (ENOENT): nothing of it to put back.
                if failure.errno != errno.ENOENT:
                    raise LifecycleError("task_lane_tail_tombstone_kept:" + tombstone) \
                        from error
            else:
                full_fsync(parent)
        raise
    full_fsync(parent)


def remove_skeleton(lane, entries, note=None):
    """Remove the recorded skeleton `entries` (`skeleton_state`) leaf first,
    each checked against its identity just before; what is already gone was
    removed by an earlier tail of this lane.  Each removal is followed by a
    durable `tail_step` record (`note`), and no bound is checked between a
    removal and its record (#160 E11a review 2, H3): a tail stopped after
    the lane itself went shows, step by step, that nothing of it is left.
    The root (`path: ""`, last) goes through its `tombstone` (`remove_root`,
    §32.5), named in its step.  Returns the entries removed."""
    recorded = {entry_path(entry): (entry["dev"], entry["ino"]) for entry in entries}
    removed = []
    try:
        for entry in entries:
            relative = entry_path(entry)
            parent = open_lane_path(lane, relative, recorded)
            try:
                name = relative[-1] if relative else os.fsencode(lane.name)
                checkpoint(entries=1)
                try:
                    current = os.stat(name, dir_fd=parent, follow_symlinks=False)
                except FileNotFoundError:
                    # #160 E11a §32.4 (P1-2): the lane itself not found is
                    # not its removal: a lane renamed away from outside
                    # looks the same, and an earlier tail that removed it
                    # never reaches here (no pass starts a helper for a lane
                    # gone). Not recorded; the tail stays unconfirmed.
                    require(relative, "task_lane_tail_root_absent_unconfirmed")
                    # #160 E11a review 4 (L3): gone already (an earlier tail
                    # removed it before its record): recorded too, so that
                    # the tail's records show every entry of it gone (only
                    # the root's own removal closes the tail, §32.4).
                    if note is not None:
                        note({"schema": JOURNAL_SCHEMA, "phase": "tail_step",
                              "path": entry["path"], "state": "absent"})
                    continue
                require((current.st_dev, current.st_ino) == recorded[relative],
                        "task_lane_tail_identity_changed")
                step = {"schema": JOURNAL_SCHEMA, "phase": "tail_step", "path": entry["path"]}
                if not relative:
                    # §32.5 (P1-A): the root through its tombstone, its
                    # removal confirmed on its own descriptor; §32.4: durable
                    # in its parent directory (F_FULLFSYNC on macOS, §32.1)
                    # before its record says so. Short of either, nothing is
                    # recorded and the tail stays unconfirmed.
                    tombstone = entry.get("tombstone")
                    require(valid_tombstone(lane, tombstone), "task_lane_tail_journal_invalid")
                    remove_root(parent, name, recorded[relative], tombstone)
                    step["tombstone"] = tombstone
                elif entry["type"] == "directory":
                    # Under the lane's own directory, pinned by descriptor:
                    # whatever is at the name is inside the lane (§32.5).
                    os.rmdir(name, dir_fd=parent)
                else:
                    os.unlink(name, dir_fd=parent)
                removed.append(entry)
                if note is not None:
                    note(step)
            finally:
                os.close(parent)
    except (LifecycleError, OSError) as error:
        blocks = sum(entry["blocks"] * 512 for entry in removed)
        raise PartialDeletion(error, len(removed), {
            "removed_entries": len(removed), "removed_allocated_bytes": blocks}) from error
    return removed


def tail_pending(path, expected_sha256, lane, owner):
    """The tail an earlier apply of this lane started and did not finish,
    from that apply's own journal (its saved copy outside the lane): its
    `tail_intent`, which must be the only one, with no `tail_done`."""
    data = task_evidence_bytes(Path(os.path.abspath(path)), lane)
    require(sha256_bytes(data) == expected_sha256, "task_lane_tail_journal_changed")
    try:
        lines = [input_json(line) for line in data.split(b"\n") if line]
    except ValueError as error:
        raise LifecycleError("task_lane_tail_journal_invalid") from error
    intents = [line for line in lines if isinstance(line, dict)
               and line.get("phase") == "tail_intent"]
    require(len(intents) == 1 and not any(isinstance(line, dict)
                                          and line.get("phase") == "tail_done"
                                          for line in lines), "task_lane_tail_not_pending")
    intent = intents[0]
    require(intent.get("schema") == JOURNAL_SCHEMA and intent.get("path") == str(lane)
            and intent.get("owner") == owner and isinstance(intent.get("entries"), list)
            and intent["entries"] and intent["entries"][-1].get("path") == ""
            # §32.5: a tail of this contract names its root's tombstone.
            and valid_tombstone(lane, intent["entries"][-1].get("tombstone")),
            "task_lane_tail_journal_invalid")
    return intent


def tail_remaining(lane, intent, cwds):
    """What is left of the recorded skeleton, each entry still the one the
    tail recorded; anything else under the lane, or another lane directory,
    holds the lane (`task_lane_tail_identity_changed`)."""
    if any(cwd == str(lane) or cwd.startswith(str(lane) + "/") for cwd in cwds):
        raise LifecycleError("process_cwd_inside_workspace")
    state = skeleton_state(lane)
    require(state is not None, "task_lane_tail_identity_changed")
    recorded = {entry["path"]: entry for entry in intent["entries"]}
    for entry in state:
        before = recorded.get(entry["path"])
        require(before is not None and (before["type"], before["dev"], before["ino"])
                == (entry["type"], entry["dev"], entry["ino"]), "task_lane_tail_identity_changed")
    return [recorded[entry["path"]] for entry in state]


def plan_task_lane(source, root, lane, owner, evidence, excluded, now, cwds, tail=None,
                   baseline=None):
    """One released Task lane: retire it once the Task's evidence and every
    lane path it names are recorded (#148).  Only this lane is examined.

    The plan records what its walk listed within its share of the scope's
    limits (#160 E11a): a lane larger than one plan is retired over several
    passes, each from a fresh plan, while its identity skeleton stays for
    the last.  With `tail` (an earlier apply's journal and its digest) the
    plan instead continues the removal of the skeleton that apply started.
    With `baseline` (the first plan of this retirement and its digest) a
    referenced file still the recorded one is not read again."""
    lane = Path(os.path.abspath(lane))

    def keep(reason, watch=None):
        record = {"path": str(lane), "reason": reason}
        if watch:
            record["watch"] = watch
        return [], [record]

    if root is None:
        return keep("task_lane_requires_workspace_root")
    if exclusion_conflict(lane, excluded):
        return keep("excluded_by_argv")
    if (lane.is_symlink() or not lane.is_dir() or lane.resolve() != lane
            or lane.parent != root or not lane_location_ok(source, root, lane)):
        return keep("task_lane_outside_root")
    baseline_record, prior = None, None
    if baseline is not None:
        baseline_record = {"plan": str(Path(os.path.abspath(baseline[0]))),
                           "sha256": baseline[1]}
        try:
            with charged_as("references"):
                prior = reference_baseline(baseline[0], baseline[1], lane)
        except (MaintenanceBudgetExceeded, MaintenanceDeadline):
            raise
        except LifecycleError as error:
            # #160 E11a review 2 (H1): a baseline that is no plan of this
            # lane is not used; every referenced file is measured now.
            baseline_record["rejected"] = str(error)
    if tail is not None:
        try:
            with charged_as("lane_metadata"):
                intent = tail_pending(tail[0], tail[1], lane, owner)
                identity = os.lstat(lane)
                require([identity.st_dev, identity.st_ino] == [intent["lane"]["dev"],
                                                               intent["lane"]["ino"]],
                        "task_lane_tail_identity_changed")
                remaining = tail_remaining(lane, intent, cwds)
            with charged_as("evidence"):
                records, strings = task_evidence(evidence, lane)
            with charged_as("references"):
                references = lane_references(lane, strings, prior)
        except (MaintenanceBudgetExceeded, MaintenanceDeadline):
            raise
        except (LifecycleError, OSError) as error:
            return keep(str(error))
        return [action("task_lane_retire", source, lane,
                       sum(entry["blocks"] * 512 for entry in remaining),
                       "task_lane_tail_continued", identity=file_identity(identity),
                       owner=owner, evidence=records, references=references,
                       size_measurement="complete", task_lane_retire_contract=TASK_LANE_CONTRACT,
                       reference_baseline=baseline_record,
                       tail={"journal": str(Path(os.path.abspath(tail[0]))),
                             "journal_sha256": tail[1], "intent": intent,
                             "remaining": remaining})], []
    with charged_as("lane_metadata"):
        decision, reasons, manifest_sha256, lease = evaluate_task_lane(
            source, lane, owner, now, cwds)
    if decision != "retire":
        return keep(";".join(reasons))
    try:
        with charged_as("evidence"):
            records, strings = task_evidence(evidence, lane)
    except (MaintenanceBudgetExceeded, MaintenanceDeadline):
        raise
    except LifecycleError as error:
        return keep(str(error))
    with charged_as("references"):
        references = lane_references(lane, strings, prior)
    budget = TASK_LANE_BUDGET.get()
    limit = (None if budget is None else
             (budget["max_directory_entries"] - budget["directory_entries"]) // LISTING_SHARE)
    if limit is not None and limit < LISTING_MIN_UNITS:
        raise MaintenanceBudgetExceeded("maintenance_listing_share_below_minimum")
    try:
        with charged_as("lane_walk"):
            size, listing, counts = lane_inventory(lane, limit, frozenset(lane_skeleton()),
                                                   GUARD_DIRECTORIES)
    except (MaintenanceBudgetExceeded, MaintenanceDeadline):
        raise
    except CrossesFilesystem as error:
        # Kept until that directory is no longer another filesystem.
        return keep(str(error), [watch_entry(lane, "/".join(map(os.fsdecode, error.path)))])
    except OSError as error:
        # #160 E11a review 3 (M-3): an entry the plan cannot list keeps the
        # lane, watched with its directory, until either changes.
        path = getattr(error, "lane_path", None)
        if path is None:
            raise
        relative = "/".join(map(os.fsdecode, path))
        return keep("task_lane_plan_os_error:" + errno.errorcode.get(error.errno or 0, "unknown"),
                    [watch_entry(lane, relative), watch_entry(lane, relative.rpartition("/")[0])])
    except LifecycleError as error:
        return keep(str(error))
    return [action("task_lane_retire", source, lane, size, ";".join(reasons),
                   identity=file_identity(os.lstat(lane)), manifest_sha256=manifest_sha256,
                   owner=owner, lease_generation=lease["generation"], evidence=records,
                   references=references, reference_baseline=baseline_record,
                   task_lane_retire_contract=TASK_LANE_CONTRACT,
                   size_measurement="complete" if counts["complete"] else "partial",
                   inventory=inventory_record(listing, counts))], []


# #239 P4: the Task runtime writes this pin (`gate_seed::LANE_PIN`) before a
# lane's gate target seed opt-in and removes it only after a claim close that
# keeps nothing; its keep reason is `gate_seed::RETENTION_REASON`.  The seed
# store itself is beside the lanes and never part of one.
GATE_SEED_CLAIM_PIN = ".git/kagiroi/gate-seed-claims.v1.json"
GATE_SEED_CLAIM_PINNED = "gate_seed_claim_pinned"


def seed_claim_present(lane):
    """Whether a gate seed's claim (#239, #259) pins the lane (#160 E11a
    §32.3, §32.4): the pin's presence alone holds it (an empty or corrupt pin
    too: its content is not read), and so does a pin that cannot be looked
    up; only its absence (`FileNotFoundError`) does not.  A path through
    something that is not a directory (`NotADirectoryError`) cannot be
    checked either: held, as the runtime holds it (`gate_seed::lane_pin_observed`,
    behind `lane_sweep::seed_claim_held` and the closeout's
    `gate_seed::lane_retention_hold`).  The helper's one judgement of it."""
    try:
        os.lstat(Path(lane) / GATE_SEED_CLAIM_PIN)
    except FileNotFoundError:
        return False
    except OSError:
        return True
    return True


def reuse_retention_present(lane):
    """A gate-reuse retention index or its lock (#195) holds the whole lane:
    a corrupt or half-published pin is still a hold, and no pass of the
    whole-lane retirement removes an entry of it (#160 E11a)."""
    return any(os.path.lexists(Path(lane) / name) for name in (
        ".git/kagiroi/gate-reuse-pins.v1.json", ".git/kagiroi/gate-reuse-pins.lock"))


def lane_scan_parents(source, root):
    """Directories whose children may be lanes: the workspace root, the source's
    parent, and lane containers (`parallel-<name>`) inside either of them."""
    parents = [p for p in (root, source.parent) if p is not None and p.is_dir()]
    containers = []
    for parent in parents:
        for entry in sorted(parent.iterdir()):
            remaining_seconds()
            if (entry.name.startswith(LANE_CONTAINER_PREFIX) and entry.is_dir()
                    and not entry.is_symlink() and not (entry / ".git").exists()
                    and entry != root and entry != source):
                containers.append(entry)
    return parents + containers


def lane_location_ok(source, root, entry):
    """A lane sits directly in a scan parent and outside the source tree."""
    entry = Path(entry)
    if entry == source or source in entry.parents or entry in source.parents:
        return False
    if root is not None and (entry.parent == root or entry.parent.parent == root):
        return entry.parent == root or entry.parent.name.startswith(LANE_CONTAINER_PREFIX)
    return (entry.parent == source.parent
            or (entry.parent.parent == source.parent
                and entry.parent.name.startswith(LANE_CONTAINER_PREFIX)))


def linked_worktrees(source):
    """The source's own worktrees as Git lists them.  A path that merely lies
    under the source (an unrelated nested repository) is not one of them; an
    unreadable list fails closed to the source alone."""
    try:
        listing = git_output(source, "worktree", "list", "--porcelain")
    except (MaintenanceBudgetExceeded, MaintenanceDeadline):
        raise  # A stop is not an unreadable list (#195).
    except (LifecycleError, OSError):
        return {os.path.realpath(source)}
    return {os.path.realpath(line[len("worktree "):]) for line in listing.splitlines()
            if line.startswith("worktree ")} | {os.path.realpath(source)}


def discover_lanes(source, root):
    """Lanes of this source: every self-identifying manifest directly under the
    workspace root, and elsewhere in a scan location a manifest whose source is
    this checkout, one of its linked worktrees (`git worktree list`), a lane
    under the workspace root, or another lane found here (lanes created from
    lanes)."""
    candidates = {}
    for parent in lane_scan_parents(source, root):
        for entry in sorted(parent.iterdir()):
            remaining_seconds()
            if entry in candidates or not lane_location_ok(source, root, entry):
                continue
            found = lane_manifest(entry)
            if found:
                candidates[entry] = found
    accepted, lanes, worktrees = {str(source)}, {}, None
    changed = True
    while changed:
        changed = False
        for entry, (manifest, digest) in candidates.items():
            if entry in lanes:
                continue
            origin = str(manifest.get("source_repository", ""))
            if os.path.isabs(origin):
                try:
                    origin = str(canonical_checkout(origin))
                except (OSError, ValueError, RuntimeError):
                    pass  # Unresolvable: it can only match as it is written.
            if not (entry.parent == root or origin in accepted
                    or (root is not None and Path(origin).parent == root)):
                if worktrees is None:
                    worktrees = linked_worktrees(source)
                if os.path.realpath(origin) not in worktrees:
                    continue
            lanes[entry] = digest
            accepted.add(str(entry))
            changed = True
    return dict(sorted(lanes.items()))


def workspace_outputs(entry):
    paths = []
    for relative in WORKSPACE_OUTPUTS:
        path = entry / relative
        if path.is_symlink() or not path.exists():
            continue
        paths.append(path)
    return paths


def workspace_bulk(entry):
    found = []
    for relative in WORKSPACE_BULK_ROOTS:
        tree = entry / relative
        if tree.is_dir() and not tree.is_symlink():
            found += bulk_candidates(tree)
    return found


def plan_workspaces(source, root, policy, excluded, now, cwds, cache_only=False, kinds=KINDS,
                    released_lane=None):
    actions, keeps = [], []
    if released_lane is None:
        lanes = discover_lanes(source, root)
    else:
        entry, manifest_digest = released_lane
        lanes = {entry: manifest_digest}
    for entry, manifest_digest in lanes.items():
        remaining_seconds()
        if excluded_path(entry, excluded):
            keeps.append({"path": str(entry), "reason": "excluded_by_argv"})
            continue
        outputs = []
        for path in (workspace_outputs(entry) if "workspace_output_drop" in kinds else []):
            if exclusion_conflict(path, excluded):
                keeps.append({"path": str(path), "reason": "excluded_by_argv"})
            else:
                outputs.append(path)
        if (cache_only and not (entry / "out/cargo").is_dir() and not outputs
                and "workspace_bulk_compress" not in kinds):
            continue
        decision, reasons = evaluate_workspace(source, entry, policy, now, cwds,
                                              cache_only=cache_only)
        identity = file_identity(os.lstat(entry))
        lane = {"workspace": str(entry), "workspace_identity": identity,
                "manifest_sha256": manifest_digest}
        if decision not in ("retire", "cargo_only"):
            keeps.append({"path": str(entry), "reason": ";".join(reasons)})
            continue
        if decision == "retire" and exclusion_conflict(entry, excluded):
            keeps.append({"path": str(entry), "reason": "excluded_path_inside_workspace"})
        elif decision == "retire":
            actions.append(action("workspace_retire", source, entry, allocated_bytes(entry),
                                  ";".join(reasons), identity=identity,
                                  manifest_sha256=manifest_digest))
        if (entry / "out/cargo").is_dir() and exclusion_conflict(entry / "out/cargo", excluded):
            keeps.append({"path": str(entry / "out/cargo"), "reason": "excluded_by_argv"})
        elif (entry / "out/cargo").is_dir():
            actions.append(action("workspace_cargo_drop", source, entry / "out/cargo",
                                  allocated_bytes(entry / "out/cargo"), ";".join(reasons),
                                  cargo_identity=file_identity(os.lstat(entry / "out/cargo")),
                                  **lane))
        if outputs:
            actions.append(action("workspace_output_drop", source, entry,
                                  sum(map(allocated_bytes, outputs)), ";".join(reasons),
                                  paths=[str(p) for p in outputs],
                                  path_identities={str(p): file_identity(os.lstat(p))
                                                   for p in outputs}, **lane))
        if "workspace_bulk_compress" in kinds:
            for path, st in workspace_bulk(entry):
                if exclusion_conflict(path, excluded):
                    keeps.append({"path": str(path), "reason": "excluded_by_argv"})
                    continue
                actions.append(action("workspace_bulk_compress", source, path,
                                      st.st_blocks * 512, "closed_lane_bulk_kept_lossless",
                                      identity=file_identity(st), **lane))
    return actions, keeps


def validate_policy(policy):
    for key in ("hot_days", "hot_sessions", "cargo_stale_days", "workspace_idle_days"):
        value = policy.get(key)
        require(isinstance(value, int) and not isinstance(value, bool)
                and 0 <= value <= MAX_POLICY_DAYS, "storage_lifecycle_policy_invalid:" + key)
    hours = policy.get("cache_idle_hours", CACHE_IDLE_HOURS)
    require(isinstance(hours, int) and not isinstance(hours, bool)
            and 0 <= hours <= MAX_CACHE_IDLE_HOURS, "storage_lifecycle_policy_invalid:cache_idle_hours")


# --- #195 PR2c: the xtask origin store of a lanes root and the placements ---
# The store is the lane brokers' (tools/kagiroi_broker/src/prebuilt/origin.rs,
# PrebuiltXtaskOriginV2): `.lock` (flock), `claims/<key>.json`,
# `<key>/origin.json` with the executable and evidence, `pins/<key>/*.json`,
# `.staging.<key>.<generation>.<nonce>/` and `.reclaim.<key>.<token>/`.  These
# kinds read it with the same exact forms and take the same lock; anything
# they cannot read exactly is kept.  A placement in a lane
# (placement.rs) is the placed executable, its pointer and the pin.
XTASK_OPT_IN = Path(".git/kagiroi/xtask-origin-store.json")
XTASK_OPT_IN_SCHEMA = "kagiroi.build_flight_broker.xtask_origin_store_config.v1"
XTASK_PIN_SCHEMA = "kagiroi.build_flight_broker.prebuilt_xtask_origin_pin.v1"
XTASK_CLAIM_SCHEMA = "kagiroi.build_flight_broker.prebuilt_xtask_origin_claim.v2"
XTASK_POINTER = Path("out/cargo/debug/xtask.kagiroi-origin-placement.json")
XTASK_POINTER_SCHEMA = "kagiroi.build_flight_broker.prebuilt_xtask_placement.v1"
XTASK_PLACED = Path("out/cargo/debug/xtask")
CONTROLLER_PLACED = Path("out/cargo/controller/kagiroi-dev-controller")
CONTROLLER_POINTER = Path(str(CONTROLLER_PLACED) + ".kagiroi-origin-placement.json")
PLACED_TOOLS = ((XTASK_PLACED, XTASK_POINTER), (CONTROLLER_PLACED, CONTROLLER_POINTER))
XTASK_LOCK_WAIT_SECONDS = 60
XTASK_RECORD_LIMIT = 1 << 20


def xtask_store(raw):
    """The store directory: canonical, a directory of this user, mode 0700."""
    store = Path(os.path.abspath(raw))
    try:
        st = os.lstat(store)
    except OSError as error:
        raise LifecycleError("xtask_origin_store_unavailable") from error
    require(stat.S_ISDIR(st.st_mode) and st.st_uid == os.geteuid()
            and stat.S_IMODE(st.st_mode) == 0o700 and store.resolve() == store,
            "xtask_origin_store_not_private")
    return store


@contextmanager
def xtask_store_lock(store):
    """The store's own flock (the broker's `Store::lock`), bounded wait."""
    descriptor = os.open(store / ".lock", os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC,
                         0o600)
    try:
        st = os.fstat(descriptor)
        require(stat.S_ISREG(st.st_mode) and st.st_uid == os.geteuid() and st.st_nlink == 1
                and st.st_mode & 0o077 == 0, "xtask_origin_store_lock_invalid")
        deadline = time.monotonic() + XTASK_LOCK_WAIT_SECONDS
        while True:
            try:
                fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                require(time.monotonic() < deadline, "xtask_origin_store_lock_timeout")
                time.sleep(0.005)
        yield
    finally:
        os.close(descriptor)


def xtask_read(path, limit=XTASK_RECORD_LIMIT):
    """A private regular file's bytes and JSON value; None when absent."""
    try:
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    except OSError as error:
        raise LifecycleError("xtask_record_unreadable") from error
    with os.fdopen(descriptor, "rb") as stream:
        st = os.fstat(stream.fileno())
        require(stat.S_ISREG(st.st_mode) and st.st_uid == os.geteuid() and st.st_nlink == 1
                and st.st_mode & 0o077 == 0 and st.st_size <= limit, "xtask_record_invalid")
        data = stream.read(limit + 1)
    try:
        return data, json.loads(data)
    except ValueError as error:
        raise LifecycleError("xtask_record_invalid") from error


def xtask_pin_state(value, key):
    """`live` while the pinned consumer checkout is the directory the pin names
    (path, device and inode): its cycle owner admission may still need the
    origin.  `stale` when that path is gone or is another inode: no admission
    can be served by the pin (it requires the consumer's own observed
    checkout).  Anything else is `invalid`, which keeps the origin."""
    consumer = value.get("consumer") if isinstance(value, dict) else None
    if (not isinstance(value, dict) or set(value) != {"schema", "key", "consumer",
                                                     "lease_epoch", "owner_nonce"}
            or value["schema"] != XTASK_PIN_SCHEMA or value["key"] != key
            or not isinstance(consumer, dict)
            or set(consumer) != {"checkout_root", "device", "inode"}
            or not isinstance(consumer["checkout_root"], str)
            or not os.path.isabs(consumer["checkout_root"])
            or not all(isinstance(consumer[name], int) and not isinstance(consumer[name], bool)
                       for name in ("device", "inode"))
            or not isinstance(value["lease_epoch"], int) or value["lease_epoch"] < 1
            or not isinstance(value["owner_nonce"], str)
            or not SHA256.match(value["owner_nonce"])):
        return "invalid"
    try:
        st = os.lstat(consumer["checkout_root"])
    except FileNotFoundError:
        return "stale"
    except OSError:
        return "invalid"
    if stat.S_ISDIR(st.st_mode) and (st.st_dev, st.st_ino) == (consumer["device"],
                                                                consumer["inode"]):
        return "live"
    return "stale"


def xtask_pins(store, key):
    """[(name, sha256, state)] of the key's pins (an unreadable one is invalid)."""
    directory = store / "pins" / key
    if not directory.exists():
        return []
    pins = []
    for name in sorted(os.listdir(directory)):
        checkpoint(entries=1)
        try:
            found = xtask_read(directory / name, 4096)
        except LifecycleError:
            found = None
        if found is None or not name.endswith(".json"):
            pins.append((name, None, "invalid"))
            continue
        pins.append((name, sha256_bytes(found[0]), xtask_pin_state(found[1], key)))
    return pins


def xtask_claim_generation(store, key):
    found = xtask_read(store / "claims" / (key + ".json"), 4096)
    if found is None:
        return None
    value = found[1]
    require(isinstance(value, dict) and set(value) == {"schema", "key", "generation", "nonce"}
            and value["schema"] == XTASK_CLAIM_SCHEMA and value["key"] == key
            and isinstance(value["generation"], int) and value["generation"] >= 1,
            "xtask_origin_claim_invalid")
    return value["generation"]


def xtask_last_use(store, key):
    """The newest of the origin record and of its pins directory (a pin added
    or released changes the directory)."""
    times = [os.lstat(store / key / "origin.json").st_mtime]
    pins = store / "pins" / key
    if pins.exists():
        times.append(os.lstat(pins).st_mtime)
    return int(max(times))


def plan_xtask_store(store, policy, now, kinds):
    """One store snapshot and lock for both deletion kinds."""
    with xtask_store_lock(store):
        try:
            staging, keeps = (_plan_xtask_staging(store) if "xtask_staging_collect" in kinds
                              else ([], []))
            origins, other = (_plan_xtask_origins(store, policy, now) if "xtask_origin_collect" in kinds
                              else ([], []))
            return staging + origins, keeps + other
        except (MaintenanceBudgetExceeded, MaintenanceDeadline):
            raise
        except (LifecycleError, OSError) as error:
            return [], [{"path": str(store), "reason": str(error)}]


def _plan_xtask_origins(store, policy, now):
    """Published origins no live consumer pins, unused for the idle days."""
    actions, keeps = [], []
    idle = policy["xtask_origin_idle_days"]
    for name in sorted(os.listdir(store)):
        remaining_seconds()
        entry = store / name
        if not SHA256.match(name) or entry.is_symlink() or not entry.is_dir():
            continue
        if not (entry / "origin.json").is_file():
            keeps.append({"path": str(entry), "reason": "xtask_origin_record_missing"})
            continue
        pins = xtask_pins(store, name)
        held = [pin for pin in pins if pin[2] != "stale"]
        if held:
            keeps.append({"path": str(entry), "reason": "xtask_origin_pinned",
                          "pins": [{"name": n, "state": s} for n, _, s in held]})
            continue
        last_use = xtask_last_use(store, name)
        if last_use > now - idle * 86400:
            keeps.append({"path": str(entry), "reason": "xtask_origin_used_recently",
                          "last_use_unix": last_use})
            continue
        actions.append(action("xtask_origin_collect", store, entry, allocated_bytes(entry),
                              "xtask_origin_unpinned_and_idle", store=str(store), key=name,
                              identity=file_identity(os.lstat(entry)), last_use_unix=last_use,
                              stale_pins=[{"name": n, "sha256": h} for n, h, _ in pins]))
    return actions, keeps


def _plan_xtask_staging(store):
    """Staging of claims a newer claim fenced (they can never publish) and the
    directories of an interrupted collection."""
    actions, keeps = [], []
    for name in sorted(os.listdir(store)):
        remaining_seconds()
        entry = store / name
        if entry.is_symlink() or not entry.is_dir():
            continue
        if name.startswith(".reclaim."):
            actions.append(action("xtask_staging_collect", store, entry, allocated_bytes(entry),
                                  "xtask_interrupted_collection", store=str(store),
                                  identity=file_identity(os.lstat(entry)), claim=None))
            continue
        if not name.startswith(".staging."):
            continue
        parts = name[len(".staging."):].split(".")
        if (len(parts) != 3 or not SHA256.match(parts[0]) or not parts[1].isdecimal()
                or not SHA256.match(parts[2])):
            keeps.append({"path": str(entry), "reason": "xtask_staging_name_invalid"})
            continue
        try:
            generation = xtask_claim_generation(store, parts[0])
        except LifecycleError as error:
            keeps.append({"path": str(entry), "reason": str(error)})
            continue
        if generation is None or int(parts[1]) >= generation:
            keeps.append({"path": str(entry), "reason": "xtask_staging_of_current_claim"})
            continue
        actions.append(action("xtask_staging_collect", store, entry, allocated_bytes(entry),
                              "xtask_superseded_claim_staging", store=str(store),
                              identity=file_identity(os.lstat(entry)),
                              claim={"key": parts[0], "generation": int(parts[1])}))
    return actions, keeps


def xtask_remove(store, entry, key):
    """Renames `entry` away under the lock, then removes it (the broker's
    collection: never a partial hit under the key's name)."""
    import secrets
    reclaim = store / (".reclaim.%s.%s" % (key, secrets.token_hex(16)))
    require(not reclaim.exists(), "xtask_reclaim_name_taken")
    os.rename(entry, reclaim)
    fsync_directory(store)
    remove_tree(reclaim, store)
    fsync_directory(store)


def apply_xtask_origin_collect(item, plan):
    store = xtask_store(item["store"])
    entry = Path(item["path"])
    key = item["key"]
    require(entry == store / key and SHA256.match(key), "xtask_origin_path_invalid")
    with xtask_store_lock(store):
        require(file_identity(os.lstat(entry)) == item["identity"], "identity_changed_keep")
        pins = xtask_pins(store, key)
        require(all(state == "stale" for _, _, state in pins), "xtask_origin_pinned_keep")
        recorded = {(pin["name"], pin["sha256"]) for pin in item["stale_pins"]}
        require({(name, digest) for name, digest, _ in pins} == recorded,
                "xtask_origin_pins_changed_keep")
        require(xtask_last_use(store, key) == item["last_use_unix"], "xtask_origin_used_keep")
        released = []
        for name, _, _ in pins:
            os.unlink(store / "pins" / key / name)
            released.append(name)
        if released:
            fsync_directory(store / "pins" / key)
        xtask_remove(store, entry, key)
        pins_dir = store / "pins" / key
        if pins_dir.exists():
            os.rmdir(pins_dir)
            fsync_directory(store / "pins")
    return {"key": key, "stale_pins_released": released}


def apply_xtask_staging_collect(item, plan):
    store = xtask_store(item["store"])
    entry = Path(item["path"])
    require(entry.parent == store and (entry.name.startswith(".staging.")
                                      or entry.name.startswith(".reclaim.")),
            "xtask_staging_path_invalid")
    with xtask_store_lock(store):
        require(file_identity(os.lstat(entry)) == item["identity"], "identity_changed_keep")
        claim = item["claim"]
        if claim is not None:
            generation = xtask_claim_generation(store, claim["key"])
            require(generation is not None and claim["generation"] < generation,
                    "xtask_staging_claim_current_keep")
        remove_tree(entry, store)
        fsync_directory(store)
    return {"removed": entry.name}


def xtask_placement(lane):
    """The lane's placement: its pointer and opt-in, the sealed record they
    name and the pin, each exact; None without a pointer."""
    found = [(binary, pointer, record) for binary, pointer in PLACED_TOOLS
             if (record := xtask_read(lane / pointer, 64 << 10)) is not None]
    if not found:
        return None
    require(len(found) == 1, "tool_placement_multiple_keep")
    binary_path, pointer_path, (raw, pointer) = found[0]
    require(isinstance(pointer, dict) and pointer.get("schema") == XTASK_POINTER_SCHEMA
            and isinstance(pointer.get("materialization"), dict)
            and isinstance(pointer.get("publication_owner"), dict)
            and isinstance(pointer.get("key"), str) and SHA256.match(pointer["key"])
            and all(pointer.get(flag) is False for flag in FALSE_FLAGS),
            "xtask_placement_pointer_invalid")
    store = xtask_store(pointer.get("store_root", ""))
    opt_in = xtask_read(lane / XTASK_OPT_IN, 4096)
    require(opt_in is not None and opt_in[1] == {"schema": XTASK_OPT_IN_SCHEMA,
                                                 "store_root": str(store)},
            "xtask_placement_opt_in_mismatch")
    record_path = Path(pointer["materialization"].get("path", ""))
    require(lane in record_path.parents, "xtask_placement_record_outside_lane")
    record = xtask_read(record_path)
    require(record is not None
            and "sha256:" + hashlib.sha256(record[0]).hexdigest()
            == pointer["materialization"].get("sha256"), "xtask_placement_record_changed")
    local = record[1].get("local_binary") if isinstance(record[1], dict) else None
    require(isinstance(local, dict) and isinstance(local.get("device"), int)
            and isinstance(local.get("inode"), int)
            and local.get("path") == str(binary_path), "xtask_placement_record_invalid")
    key = pointer["key"]
    consumer = hashlib.sha256(os.fsencode(str(lane))).hexdigest()
    pin_path = store / "pins" / key / (consumer + ".json")
    pin = xtask_read(pin_path, 4096)
    lane_st = os.lstat(lane)
    owner = pointer["publication_owner"]
    expected = {"schema": XTASK_PIN_SCHEMA, "key": key,
                "consumer": {"checkout_root": str(lane), "device": lane_st.st_dev,
                             "inode": lane_st.st_ino},
                "lease_epoch": owner.get("lease_epoch"), "owner_nonce": owner.get("owner_nonce")}
    return {"store": str(store), "key": key, "pointer_sha256": sha256_bytes(raw),
            "binary_path": str(binary_path), "pointer_path": str(pointer_path),
            "binary": {"device": local["device"], "inode": local["inode"]},
            "pin_path": str(pin_path),
            "pin_sha256": sha256_bytes(pin[0]) if pin is not None and pin[1] == expected else None}


def plan_xtask_placement(source, root, lane, owner, excluded, now, cwds):
    """A released Task lane's placement: retired without walking the lane, so
    that the origin is no longer pinned by it whether or not the lane itself
    can be retired."""
    lane = Path(os.path.abspath(lane))

    def keep(reason):
        return [], [{"path": str(lane), "reason": reason}]

    if root is None:
        return keep("task_lane_requires_workspace_root")
    if exclusion_conflict(lane, excluded):
        return keep("excluded_by_argv")
    if (lane.is_symlink() or not lane.is_dir() or lane.resolve() != lane
            or lane.parent != root or not lane_location_ok(source, root, lane)):
        return keep("task_lane_outside_root")
    decision, reasons, manifest_sha256, lease = evaluate_task_lane(
        source, lane, owner, now, cwds)
    if decision != "retire":
        return keep(";".join(reasons))
    try:
        placement = xtask_placement(lane)
    except LifecycleError as error:
        return keep(str(error))
    if placement is None:
        return keep("xtask_placement_absent")
    binary = lane / placement["binary_path"]
    size = os.lstat(binary).st_blocks * 512 if binary.exists() else 0
    return [action("xtask_placement_retire", source, lane, size, ";".join(reasons),
                   checkout=str(lane), identity=file_identity(os.lstat(lane)),
                   manifest_sha256=manifest_sha256, owner=owner,
                   lease_generation=lease["generation"], placement=placement)], []


def apply_xtask_placement_retire(source, plan, item, cwds):
    """The broker's `retire_placement`: the placed executable (only the
    record's own inode), the pointer, then the pin when it is still exactly
    this placement's.  The sealed record stays as owner history."""
    lane = Path(item["path"])
    root = Path(plan["workspace_root"]) if plan.get("workspace_root") else None
    require(root is not None and lane.parent == root and lane_location_ok(source, root, lane),
            "task_lane_outside_root")
    found = lane_manifest(lane)
    require(found is not None and found[1] == item["manifest_sha256"],
            "workspace_manifest_changed_keep")
    require(file_identity(os.lstat(lane)) == item["identity"], "identity_changed_keep")
    decision, reasons, _, lease = evaluate_task_lane(
        source, lane, item["owner"], int(time.time()), cwds, found)
    require(decision == "retire", "task_lane_no_longer_reclaimable:" + ";".join(reasons))
    require(lease["generation"] == item["lease_generation"],
            "task_lane_lease_changed_keep")
    require(xtask_placement(lane) == item["placement"], "xtask_placement_changed_keep")
    placement = item["placement"]
    binary = lane / placement["binary_path"]
    removed = False
    try:
        st = os.lstat(binary)
        if (st.st_dev, st.st_ino) == (placement["binary"]["device"], placement["binary"]["inode"]):
            os.unlink(binary)
            removed = True
    except FileNotFoundError:
        pass
    os.unlink(lane / placement["pointer_path"])
    fsync_directory((lane / placement["pointer_path"]).parent)
    released = False
    if placement["pin_sha256"] is not None:
        store = xtask_store(placement["store"])
        pin = Path(placement["pin_path"])
        require(pin.parent.parent == store / "pins", "xtask_pin_path_invalid")
        with xtask_store_lock(store):
            current = xtask_read(pin, 4096)
            if current is not None and sha256_bytes(current[0]) == placement["pin_sha256"]:
                os.unlink(pin)
                fsync_directory(pin.parent)
                released = True
    return {"binary_removed": removed, "pointer_removed": True, "pin_released": released,
            "key": placement["key"]}


def reuse_retention_backend():
    import importlib.util
    spec = importlib.util.spec_from_file_location("kagiroi_reuse_retention_lifecycle",
        Path(__file__).with_name("kagiroi_reuse_retention_lifecycle.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    names = ("require", "LifecycleError", "MaintenanceBudgetExceeded", "MaintenanceDeadline",
        "PartialDeletion", "action", "checkpoint", "file_sha256", "file_identity", "git_output",
        "lane_location_ok", "exclusion_conflict", "evaluate_task_lane", "task_evidence",
        "lane_inventory", "inventory_record", "inventory_tokens", "remove_task_lane", "time",
        # #160 E11a §22.1: the payload kind's plan names the contract it was made under.
        "TASK_LANE_CONTRACT")
    api = types.SimpleNamespace(**{name: globals()[name] for name in names})
    primary, primary_api = dependency_area_backend()
    api.read_storage_primary = lambda path: primary.read_primary(path, primary_api)
    return module, api


def dependency_area_backend():
    # Explicit kind only: ordinary flight-end maintenance does not import it.
    import importlib.util
    spec = importlib.util.spec_from_file_location(
        "kagiroi_dependency_area_lifecycle", Path(__file__).with_name("kagiroi_dependency_area_lifecycle.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    api = types.SimpleNamespace(require=require, LifecycleError=LifecycleError,
        action=action, allocated_bytes=allocated_bytes, exclusion_conflict=exclusion_conflict,
        remove_tree=remove_tree, fsync_directory=fsync_directory)
    return module, api

def plan_budget_kinds(kinds, task_lane):
    """The kinds a budgeted plan runs under: the requested ones, or the
    whole-lane kind for a Task lane that names none.  A plan that stops at its
    budget records exactly these, so the Task reader can bind the stop to the
    kind it asked for (#195)."""
    return sorted(set(kinds)) if kinds is not None else (["task_lane_retire"] if task_lane is not None else [])


def build_plan(source, policy, workspace_root=None, excluded=(), cargo_checkouts=None, now=None,
               cwds=None, kinds=None, task_lane=None, task_owner=None, task_evidence=(),
               max_hash_bytes=None, max_directory_entries=None, max_seconds=None,
               xtask_origin_store=None, dependency_area_root=None, task_tail=None,
               task_baseline=None, released_lane=None):
    selected = plan_budget_kinds(kinds, task_lane)
    with task_lane_budget(selected, max_hash_bytes, max_directory_entries, max_seconds):
        checkpoint()
        plan = _build_plan(source, policy, workspace_root, excluded, cargo_checkouts, now,
                           cwds, kinds, task_lane, task_owner, task_evidence, xtask_origin_store,
                           dependency_area_root, task_tail, task_baseline, released_lane)
        checkpoint()
        if TASK_LANE_BUDGET.get() is not None:
            plan["maintenance_budget"] = budget_snapshot()
        return plan


def _build_plan(source, policy, workspace_root=None, excluded=(), cargo_checkouts=None, now=None,
                cwds=None, kinds=None, task_lane=None, task_owner=None, task_evidence=(),
                xtask_origin_store=None, dependency_area_root=None, task_tail=None,
                task_baseline=None, released_lane=None):
    validate_policy(policy)
    source = Path(source).resolve()
    now = int(time.time()) if now is None else now
    excluded = {str(Path(path).resolve()) for path in excluded}
    # Exclusions, process cwds and every check at apply are resolved paths; a
    # root recorded through a symlinked parent would match none of them.
    workspace_root = Path(workspace_root).resolve() if workspace_root is not None else None
    # A Task lane is planned on its own, from the Task that owned it; a plan
    # that names no kinds examines every other kind.
    if kinds is None:
        kinds = ({"task_lane_retire"} if task_lane is not None
                 else set(KINDS) - EXPLICIT_ONLY_KINDS)
    kinds = set(kinds)
    require(kinds <= set(KINDS), "plan_kinds_invalid")
    days = policy.get("evidence_expire_days")
    require(("evidence_bulk_expire" in kinds) == (days is not None)
            and (days is None or (isinstance(days, int) and not isinstance(days, bool)
                                  and 1 <= days <= MAX_POLICY_DAYS)),
            "evidence_expire_needs_its_own_retention_days")
    require(("task_lane_retire" in kinds) == (task_lane is not None
                                              and "xtask_placement_retire" not in kinds
                                              and "task_lane_payload_retire" not in kinds)
            and ("task_lane_retire" not in kinds or kinds == {"task_lane_retire"}),
            "task_lane_retire_plans_alone_with_its_lane")
    require(("xtask_placement_retire" in kinds) == (task_lane is not None
                                                    and "task_lane_retire" not in kinds
                                                    and "task_lane_payload_retire" not in kinds)
            and ("xtask_placement_retire" not in kinds or kinds == {"xtask_placement_retire"}),
            "xtask_placement_retire_plans_alone_with_its_lane")
    require(task_tail is None or (kinds == {"task_lane_retire"} and len(task_tail) == 2
                                  and task_tail[0] is not None
                                  and isinstance(task_tail[1], str)
                                  and SHA256.match(task_tail[1])), "task_lane_tail_arguments_invalid")
    require(task_baseline is None or (kinds == {"task_lane_retire"} and len(task_baseline) == 2
                                      and task_baseline[0] is not None
                                      and isinstance(task_baseline[1], str)
                                      and SHA256.match(task_baseline[1])),
            "task_lane_reference_baseline_arguments_invalid")
    require(("task_lane_payload_retire" in kinds) == (task_lane is not None
            and "task_lane_retire" not in kinds and "xtask_placement_retire" not in kinds)
            and ("task_lane_payload_retire" not in kinds or kinds == {"task_lane_payload_retire"}),
            "task_lane_payload_retire_plans_alone_with_its_lane")
    idle = policy.get("xtask_origin_idle_days")
    require(bool(kinds & XTASK_STORE_KINDS) == (xtask_origin_store is not None)
            and ("xtask_origin_collect" in kinds) == (idle is not None)
            and (idle is None or (isinstance(idle, int) and not isinstance(idle, bool)
                                  and 0 <= idle <= MAX_POLICY_DAYS)),
            "xtask_origin_kinds_need_the_store_and_idle_days")
    require(("dependency_area_collect" in kinds) == (dependency_area_root is not None)
            and ("dependency_area_collect" not in kinds or kinds == {"dependency_area_collect"}),
            "dependency_area_collect_plans_alone_with_its_root")
    if kinds & {"review_bulk_compress", "review_session_retire"}:
        references = collect_references(source)
    elif "run_bulk_compress" in kinds:
        references = {"repository": repository_references(source), "artifact": []}
    else:
        references = {"repository": [], "artifact": []}
    cwds = process_cwds() if cwds is None else cwds
    sections = []
    if kinds & {"review_bulk_compress", "review_session_retire"}:
        sections.append(plan_review(source, policy, references, excluded, now))
    if "run_bulk_compress" in kinds:
        sections.append(plan_run(source, policy, references, excluded, now))
    if "cargo_stale_variant" in kinds:
        sections.append(plan_cargo([source] + [Path(c).resolve() for c in (cargo_checkouts or [])],
                                   policy, now, excluded))
    if kinds & {"workspace_retire", "workspace_cargo_drop", "workspace_output_drop",
                "workspace_bulk_compress"}:
        sections.append(plan_workspaces(source, workspace_root, policy, excluded, now, cwds,
                                        cache_only="workspace_retire" not in kinds, kinds=kinds,
                                        released_lane=released_lane))
    if "task_lane_retire" in kinds:
        sections.append(plan_task_lane(source, workspace_root, task_lane, task_owner,
                                       task_evidence, excluded, now, cwds, task_tail,
                                       task_baseline))
    if "task_lane_payload_retire" in kinds:
        backend, api = reuse_retention_backend()
        sections.append(backend.plan(source, workspace_root, task_lane, task_owner,
                                     task_evidence, excluded, now, cwds, api))
    if "evidence_bulk_expire" in kinds:
        sections.append(plan_evidence_expire(source, policy, excluded, now, workspace_root))
    if "xtask_placement_retire" in kinds:
        sections.append(plan_xtask_placement(source, workspace_root, task_lane, task_owner,
                                             excluded, now, cwds))
    if kinds & XTASK_STORE_KINDS:
        store = xtask_store(xtask_origin_store)
        sections.append(plan_xtask_store(store, policy, now, kinds))
    if "dependency_area_collect" in kinds:
        backend, api = dependency_area_backend()
        sections.append(backend.plan(source, dependency_area_root, excluded, api))
    actions = [a for section in sections for a in section[0] if a["kind"] in kinds]
    keeps = [k for section in sections for k in section[1]]
    summary = {}
    for item in actions:
        entry = summary.setdefault(item["kind"], {"count": 0, "bytes": 0})
        entry["count"] += 1
        entry["bytes"] += item["bytes"]
        if item.get("size_measurement") == "partial":
            # A listing cut short measured part of the lane (#160 E11a).
            entry["lower_bound"] = True
    return {"schema": PLAN_SCHEMA, "contract": "StorageLifecycleV1",
            "role": "local_storage_maintenance", "effect_class": "read_only_storage_plan",
            "authorization_mode": "apply_requires_plan_sha256_and_explicit_kinds",
            "source": str(source), "workspace_root": str(workspace_root) if workspace_root else None,
            "created_at_unix": now, "policy": policy, "excluded": sorted(excluded),
            "evaluated_kinds": sorted(kinds),
            "reference_counts": {k: len(v) for k, v in references.items()},
            "summary": summary, "actions": actions, "keeps": keeps,
            "cold_root": str(source / COLD_ROOT), "deletion_performed": False,
            "rollback_posture": "restore_lossless_from_cold_stub_or_rebuild_regenerable_cache",
            **FALSE_FLAGS}


def fresh_artifact_dir(source, raw):
    destination = Path(os.path.abspath(raw))
    roots = {source / "out", Path.cwd().resolve() / "out"}
    require(any(root in destination.parents for root in roots) and not destination.exists(),
            "storage_lifecycle_artifact_dir_must_be_fresh_under_out")
    destination.mkdir(mode=0o700, parents=True)
    return destination


def write_json(path, value):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(descriptor, "wb") as stream:
        stream.write(json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2).encode() + b"\n")
        stream.flush()
        os.fsync(stream.fileno())


def fsync_directory(path):
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(descriptor)
    finally:
        os.close(descriptor)


def full_fsync(descriptor):
    """Make a file's data, or a directory's entries, durable through the
    drive's cache (#160 E11a §32.1): on macOS `F_FULLFSYNC`, as the Rust
    runtime's `sync_all` does; `fsync` where the call does not exist or the
    file system does not take it."""
    command = getattr(fcntl, "F_FULLFSYNC", None)
    if command is not None:
        try:
            fcntl.fcntl(descriptor, command)
            return
        except OSError as error:
            if error.errno not in (errno.EINVAL, errno.ENOTSUP, errno.ENOTTY):
                raise
    os.fsync(descriptor)


def full_fsync_directory(path):
    descriptor = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
    try:
        full_fsync(descriptor)
    finally:
        os.close(descriptor)


def verify_object(path, sha, size):
    digest, total = hashlib.sha256(), 0
    with gzip.open(path, "rb") as stream:
        while chunk := stream.read(CHUNK_BYTES):
            remaining_seconds()
            digest.update(chunk)
            total += len(chunk)
    require(digest.hexdigest() == sha and total == size, "cold_object_roundtrip_mismatch")


def store_object(cold, chunks):
    """Store byte chunks once as a gzip object named by their SHA-256."""
    import secrets
    (cold / "tmp").mkdir(mode=0o700, parents=True, exist_ok=True)
    temporary = cold / "tmp" / (secrets.token_hex(16) + ".gz")
    digest, size = hashlib.sha256(), 0
    try:
        with open(temporary, "xb") as raw:
            with gzip.GzipFile(fileobj=raw, mode="wb", compresslevel=6, mtime=0) as packed:
                for chunk in chunks:
                    remaining_seconds()
                    digest.update(chunk)
                    size += len(chunk)
                    packed.write(chunk)
            raw.flush()
            os.fsync(raw.fileno())
    except BaseException:
        temporary.unlink(missing_ok=True)
        raise
    sha = digest.hexdigest()
    obj = cold / "objects" / sha[:2] / (sha + ".gz")
    obj.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    try:
        os.link(temporary, obj)
        fsync_directory(obj.parent)
        deduplicated = False
    except FileExistsError:
        deduplicated = True
    finally:
        temporary.unlink()
    if not deduplicated:
        # An object without this line is taken to be from before the registry
        # and is never removed.
        note_cold_registry(cold, {"event": "create", "object": obj.name})
    verify_object(obj, sha, size)
    return {"sha256": sha, "bytes": size, "object": obj, "deduplicated": deduplicated}


def object_chunks(path):
    with gzip.open(path, "rb") as stream:
        while chunk := stream.read(CHUNK_BYTES):
            remaining_seconds()
            yield chunk


def view_chunks(view, start, end):
    for offset in range(start, end, CHUNK_BYTES):
        remaining_seconds()
        yield view[offset:min(end, offset + CHUNK_BYTES)]


def producer_rootfs(source, cold, path):
    """The build producer beside a kernel image records the rootfs it embedded.
    `source` is the checkout that owns `path`."""
    try:
        value = json.loads(read_text(path.parent / "build-producer.json") or "null")
    except ValueError:
        return []
    rootfs = value.get("gtk_rootfs") if isinstance(value, dict) else None
    if not isinstance(rootfs, dict):
        return []
    found = []
    sha = str(rootfs.get("sha256", "")).removeprefix("sha256:")
    size = (rootfs.get("identity") or {}).get("size")
    obj = cold / "objects" / sha[:2] / (sha + ".gz")
    if SHA256.fullmatch(sha) and isinstance(size, int) and obj.is_file():
        found.append({"sha256": sha, "bytes": size, "object": obj})
    recorded = rootfs.get("path")
    if isinstance(recorded, str) and source / "out" in Path(recorded).parents:
        found += [Path(recorded), Path(recorded + STUB_SUFFIX)]
    return found


def base_candidates(source, cold, path):
    """Kernel images embed a rootfs: same-session .cpio files first, then the
    rootfs named by the image's build producer, then the checkout's compat
    rootfs input.  `source` is the checkout that owns `path`.  Every match is
    byte-verified."""
    if path.name.endswith(".cpio"):
        return []
    root = source.joinpath(*path.relative_to(source).parts[:3])
    found = []
    for parent, _, names in os.walk(root, followlinks=False):
        for name in names:
            if name.endswith(".cpio") or name.endswith(".cpio" + STUB_SUFFIX):
                found.append(Path(parent) / name)
    compat = source / "dist/compat/rootfs.cpio"
    found = (sorted(found) + producer_rootfs(source, cold, path)
             + [candidate for candidate in (compat, Path(str(compat) + STUB_SUFFIX))
                if candidate.parent != root])
    unique, seen = [], set()
    for candidate in found:
        key = candidate["sha256"] if isinstance(candidate, dict) else str(candidate)
        if key not in seen and (isinstance(candidate, dict) or candidate.exists()):
            seen.add(key)
            unique.append(candidate)
    return unique


def load_base(source, cold, candidate, limit):
    """Return the CAS object of a raw or already compacted base, or None."""
    if candidate.name.endswith(STUB_SUFFIX):
        stub = json.loads(candidate.read_text())
        segments = stub.get("segments", [])
        if stub.get("schema") != STUB_SCHEMA or len(segments) != 1:
            return None
        segment = segments[0]
        stub_cold = stub_cold_source(stub, source)
        obj = stub_cold / segment["object"]
        require(stub_cold / COLD_ROOT in obj.parents, "stub_object_outside_cold_root")
        if cold not in obj.parents:
            # A base kept in another checkout's store cannot be referenced from
            # this store; the image is then compressed whole instead.
            return None
        if not BULK_MIN_BYTES <= segment["bytes"] < limit:
            return None
        return {"sha256": segment["sha256"], "bytes": segment["bytes"], "object": obj}
    before = os.lstat(candidate)
    if (not stat.S_ISREG(before.st_mode) or before.st_nlink != 1
            or not BULK_MIN_BYTES <= before.st_size < limit):
        return None
    with open(candidate, "rb") as stream:
        stored = store_object(cold, iter(lambda: stream.read(CHUNK_BYTES), b""))
    if file_identity(os.lstat(candidate)) != file_identity(before):
        return None
    return stored


def embedded_offset(view, base):
    with gzip.open(base["object"], "rb") as stream:
        head = stream.read(SEARCH_PREFIX_BYTES)
    offset = view.find(head) if head else -1
    if offset < 0 or offset + base["bytes"] > len(view):
        return None
    position = offset
    for chunk in object_chunks(base["object"]):
        if view[position:position + len(chunk)] != chunk:
            return None
        position += len(chunk)
    return offset


def stub_cold_source(stub, checkout):
    """Objects are relative to the checkout that holds the cold store; a lane's
    stub names the source checkout whose store it shares."""
    recorded = stub.get("cold_source")
    if not recorded:
        return Path(checkout)
    return canonical_checkout(recorded) if os.path.isabs(recorded) else Path(recorded)


def existing_object(cold, sha, size):
    obj = cold / "objects" / sha[:2] / (sha + ".gz")
    if not obj.is_file():
        return None
    verify_object(obj, sha, size)
    return {"sha256": sha, "bytes": size, "object": obj, "deduplicated": True}


def compress_file(source, item, plan_sha, checkout=None):
    """Lossless content-addressed compaction into `source`'s cold store.  An
    embedded rootfs is stored once as a reference segment instead of once per
    kernel image, and identical files from every lane share one object.

    The store lock is held shared from before the first look at the store
    until the stub is written, so no object this file comes to depend on is
    removed in between (`expire_cold_object` holds it exclusively)."""
    with cold_store_lock(source, exclusive=False):
        return compress_file_locked(source, item, plan_sha, checkout)


def compress_file_locked(source, item, plan_sha, checkout=None):
    path = Path(item["path"])
    checkout = Path(checkout or source)
    cold = source / COLD_ROOT
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(descriptor, "rb") as original:
        before = os.fstat(original.fileno())
        identity = file_identity(before)
        require(stat.S_ISREG(before.st_mode) and before.st_nlink == 1 and before.st_size > 0
                and identity == item["identity"], "identity_changed_keep")
        with mmap.mmap(original.fileno(), 0, access=mmap.ACCESS_READ) as view:
            digest = hashlib.sha256()
            for chunk in view_chunks(view, 0, len(view)):
                digest.update(chunk)
            sha = digest.hexdigest()
            match = None
            for candidate in base_candidates(checkout, cold, path):
                base = (candidate if isinstance(candidate, dict)
                        else load_base(checkout, cold, candidate, before.st_size))
                offset = embedded_offset(view, base) if base else None
                if offset is not None:
                    match = (offset, base, None if isinstance(candidate, dict) else candidate)
                    break
            ranges = ([(0, match[0]), None, (match[0] + match[1]["bytes"], len(view))]
                      if match else [(0, len(view))])
            segments, deduplicated = [], True
            for span in ranges:
                if span is None:
                    base = match[1]
                    segments.append({"role": "embedded_base", "sha256": base["sha256"],
                                     "bytes": base["bytes"],
                                     "object": os.path.relpath(base["object"], source),
                                     "base_path": match[2] and os.path.relpath(match[2], checkout)})
                elif span[1] > span[0]:
                    stored = ((span == (0, len(view)) and existing_object(cold, sha, len(view)))
                              or store_object(cold, view_chunks(view, *span)))
                    deduplicated = deduplicated and stored["deduplicated"]
                    segments.append({"role": "content", "sha256": stored["sha256"],
                                     "bytes": stored["bytes"],
                                     "object": os.path.relpath(stored["object"], source)})
        reconstructed, total = hashlib.sha256(), 0
        for segment in segments:
            for chunk in object_chunks(source / segment["object"]):
                reconstructed.update(chunk)
                total += len(chunk)
        require(reconstructed.hexdigest() == sha and total == before.st_size,
                "cold_reconstruction_mismatch")
        after = os.fstat(original.fileno())
        require(file_identity(after) == identity and after.st_ctime_ns == before.st_ctime_ns,
                "identity_changed_during_compress_keep")
        stub_path = path.with_name(path.name + STUB_SUFFIX)
        stub = {"schema": STUB_SCHEMA, "original_path": os.path.relpath(path, checkout),
                "cold_source": str(source),
                "original_sha256": sha, "original_bytes": before.st_size,
                "mode": stat.S_IMODE(before.st_mode), "mtime_ns": before.st_mtime_ns,
                "segments": segments, "plan_sha256": plan_sha,
                "created_at_unix": int(time.time()),
                "restore": "python3 -I -S scripts/kagiroi_storage_lifecycle.py restore --source "
                           + str(checkout) + " --stub " + os.path.relpath(stub_path, checkout),
                "role": "lossless_cold_stub", **FALSE_FLAGS}
        # Recorded before the stub exists, and again for a stub that is
        # already there (it may be from before the registry).
        note_cold_reference(source, checkout, stub_path, segments)
        if stub_path.exists():
            # A stub left by an interrupted run stands in for the file only if
            # it names the very objects just stored and checked.
            previous = json.loads(stub_path.read_text())
            require(previous.get("original_sha256") == sha
                    and [segment.get("object") for segment in previous.get("segments", [])]
                    == [segment["object"] for segment in segments], "stub_conflict_keep")
        else:
            write_json(stub_path, stub)
            # The stub inherits the original content time so that compaction
            # never makes a cold session look recently written.
            os.utime(stub_path, ns=(before.st_mtime_ns, before.st_mtime_ns))
        require(file_identity(os.lstat(path)) == identity, "identity_changed_before_unlink_keep")
        os.unlink(path)
        fsync_directory(path.parent)
    return {"sha256": sha, "segments": len(segments), "embedded_base": bool(match),
            "deduplicated": deduplicated, "reclaimed_estimate_bytes": item["bytes"]}


def remove_tree(path, allowed_root):
    import shutil
    path = Path(path)
    require(allowed_root in path.parents and path.resolve() == path
            and not path.is_symlink(), "remove_path_outside_scope")
    if path.is_dir():
        shutil.rmtree(path)
    elif path.exists():
        path.unlink()


def apply_action(source, plan, item, plan_sha, cwds, note=None):
    """`note` appends one durable record to the apply's journal (#160 E11a:
    a Task lane's tail intent and its end)."""
    checkout = Path(item.get("checkout", item.get("workspace", source)))
    if item["kind"] in ("workspace_retire", "task_lane_retire", "task_lane_payload_retire"):
        checkout = Path(item["path"])
    require(not excluded_path(item["path"], plan.get("excluded", [])), "excluded_by_argv")
    if item["kind"] == "dependency_area_collect":
        backend, api = dependency_area_backend()
        return backend.apply(item, api)
    if item["kind"] in XTASK_STORE_KINDS:
        # The store is no checkout: its own lock fences the lane brokers.
        if item["kind"] == "xtask_origin_collect":
            return apply_xtask_origin_collect(item, plan)
        return apply_xtask_staging_collect(item, plan)
    if item["kind"] == "task_lane_retire" and item.get("tail") is not None:
        # Only the recorded skeleton is left: a guard would add to it, and
        # any other name in it (an active broker's) holds the lane.
        return apply_task_lane_tail(source, plan, item, cwds, note)
    with checkout_mutation_guard(checkout) as created:
        return apply_action_locked(source, plan, item, plan_sha, cwds, created, note)


def task_lane_location(source, plan, item):
    entry = Path(item["path"])
    root = Path(plan["workspace_root"]) if plan.get("workspace_root") else None
    require(root is not None and entry.parent == root
            and lane_location_ok(source, root, entry), "task_lane_outside_root")
    require(not exclusion_conflict(entry, plan.get("excluded", [])), "excluded_by_argv")
    return entry


def step_note(note, item):
    """The journal note of one tail removal, bound to the action."""
    if note is None:
        return None
    return lambda record: note({**record, "action_id": item["action_id"]})


def task_lane_tail(source, entry, item, state, note):
    """The last step of a Task lane's retirement (#160 E11a): only its
    identity skeleton is left.  The skeleton's identities are made durable
    in the journal (`tail_intent`) before the first of them is removed, so
    that a tail stopped part way is continued from that record alone (a
    fresh plan no longer recognises the lane), then each is removed leaf
    first and `tail_done` recorded.  The cold store reference is released
    only then."""
    lane = state[-1]
    # §32.5 (P1-A): the root's tombstone is chosen and made durable with the
    # skeleton, before anything of it goes; a continuation uses the same.
    require(lane["path"] == "", "task_lane_tail_journal_invalid")
    lane["tombstone"] = tombstone_name(entry)
    with charged_as("journal"):
        note({"schema": JOURNAL_SCHEMA, "phase": "tail_intent", "action_id": item["action_id"],
              "kind": item["kind"], "path": str(entry), "owner": item["owner"],
              "lane": {"dev": lane["dev"], "ino": lane["ino"]},
              "manifest_sha256": item["manifest_sha256"],
              "lease_generation": item["lease_generation"], "entries": state})
    with charged_as("lane_removal"):
        removed = remove_skeleton(entry, state, step_note(note, item))
    with charged_as("journal"):
        note({"schema": JOURNAL_SCHEMA, "phase": "tail_done", "action_id": item["action_id"],
              "removed_entries": len(removed)})
    with charged_as("cold_registry"):
        released = note_cold_release(source, entry)
    return {"removed_entries": len(removed),
            "removed_allocated_bytes": sum(entry["blocks"] * 512 for entry in removed),
            "cold_release_recorded": released}


def apply_task_lane_tail(source, plan, item, cwds, note):
    """Continue the tail an earlier apply of this lane started (`tail` of a
    plan made from that apply's journal), after checking again that the
    lane holds nothing but what is left of the recorded skeleton."""
    entry = task_lane_location(source, plan, item)
    require(item.get("task_lane_retire_contract") == TASK_LANE_CONTRACT,
            "task_lane_helper_contract_unsupported")
    tail = item["tail"]
    with charged_as("lane_metadata"):
        require(file_identity(os.lstat(entry)) == item["identity"], "identity_changed_keep")
        intent = tail_pending(tail["journal"], tail["journal_sha256"], entry, item["owner"])
        require(intent == tail["intent"], "task_lane_tail_journal_changed")
        remaining = tail_remaining(entry, intent, cwds)
        require(remaining == tail["remaining"], "task_lane_tail_identity_changed")
    with charged_as("evidence"):
        records, strings = task_evidence([record["path"] for record in item["evidence"]], entry)
    require(records == item["evidence"], "task_evidence_changed_keep")
    with charged_as("references"):
        require(references_unchanged(entry, strings, item["references"]),
                "task_lane_reference_changed_replan")
    # #160 E11a review 5 (orphan): like an apply under its guard, a
    # continuation holds the lane's scheduler lock while it removes (when
    # it is still there; it is one of the entries it removes), so that a
    # later attempt can tell that it is running.
    lock = existing_lane_lock(entry)
    try:
        return continue_task_lane_tail(source, entry, item, tail, remaining, records, note)
    finally:
        if lock is not None:
            os.close(lock)


def existing_lane_lock(entry):
    """An exclusive lock on the lane's scheduler lock file, if it is there
    (never created here); held by another process: kept."""
    try:
        lock = os.open(entry / os.fsdecode(os.path.join(*SCHEDULER_LOCK)),
                       os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    except FileNotFoundError:
        return None
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError as error:
        os.close(lock)
        raise LifecycleError("scheduler_busy_keep") from error
    return lock


def continue_task_lane_tail(source, entry, item, tail, remaining, records, note):
    # #160 E11a review 2 (H4): a continuation also records its intent before
    # its first removal, so a kill part way is continued again.
    with charged_as("journal"):
        note({"schema": JOURNAL_SCHEMA, "phase": "tail_resume_intent",
              "action_id": item["action_id"], "continued_from": tail["journal_sha256"],
              "entries": remaining})
        # §32.5 (P1-B): each entry of the recorded skeleton already gone (an
        # earlier tail removed it, its record perhaps lost to a stop) is
        # recorded found gone, so that the tail's journals show every entry
        # (only the root's own confirmed removal closes the tail).
        left = {recorded["path"] for recorded in remaining}
        for recorded in tail["intent"]["entries"]:
            if recorded["path"] and recorded["path"] not in left:
                note({"schema": JOURNAL_SCHEMA, "phase": "tail_step", "path": recorded["path"],
                      "state": "absent", "action_id": item["action_id"]})
    try:
        with charged_as("lane_removal"):
            removed = remove_skeleton(entry, remaining, step_note(note, item))
    except PartialDeletion as error:
        raise PartialDeletion(error.cause, error.removed,
                              {**error.summary, "tail": "pending"}) from error
    with charged_as("journal"):
        note({"schema": JOURNAL_SCHEMA, "phase": "tail_done", "action_id": item["action_id"],
              "continued_from": tail["journal_sha256"], "removed_entries": len(removed)})
    with charged_as("cold_registry"):
        released = note_cold_release(source, entry)
    return {"evidence": len(records), "references": len(item["references"]),
            "removed_entries": len(removed),
            "removed_allocated_bytes": sum(entry["blocks"] * 512 for entry in removed),
            "deferred_directories": 0, "listed_directories": 0, "lane_remaining": False,
            "tail": "done", "cold_release_recorded": released}


def apply_action_locked(source, plan, item, plan_sha, cwds, created=frozenset(), note=None):
    kind = item["kind"]
    now = int(time.time())
    if kind == "task_lane_payload_retire":
        backend, api = reuse_retention_backend()
        return backend.apply(source, item, cwds, api)
    if kind in ("review_bulk_compress", "run_bulk_compress"):
        path = Path(item["path"])
        require(path.resolve() == path and source / "out" in path.parents,
                "compress_path_outside_scope")
        require(os.path.relpath(path, source) not in repository_references(source),
                "exact_repository_reference_raw")
        session = source.joinpath(*path.relative_to(source).parts[:3])
        require(newest_mtime(session) < now - plan["policy"]["hot_days"] * 86400,
                "session_used_since_plan_keep")
        return compress_file(source, item, plan_sha)
    if kind == "cargo_stale_variant":
        checkout = Path(item["checkout"])
        require(not broker_active(checkout), "broker_active_keep")
        # The first path is the unit fingerprint or incremental session; a
        # rebuild since the plan makes the variant current again.
        anchor = Path(item["paths"][0]) if item["unit_hash"] is None else Path(item["path"])
        require(anchor.exists() and newest_mtime(anchor) < item["cutoff_unix"],
                "variant_used_since_plan_keep")
        identities = item.get("path_identities", {})
        require(set(identities) == set(item["paths"]), "cache_identity_missing_replan")
        for raw in item["paths"]:
            require(file_identity(os.lstat(raw)) == identities[raw], "cache_identity_changed_keep")
        for raw in item["paths"]:
            remove_tree(raw, checkout / "out/cargo")
        return {"removed_paths": len(item["paths"])}
    if kind.startswith("workspace_"):
        entry = Path(item.get("workspace", item["path"]))
        root = Path(plan["workspace_root"]) if plan.get("workspace_root") else None
        require(lane_location_ok(source, root, entry), "workspace_outside_lane_locations")
        found = lane_manifest(entry)
        require(found is not None and found[1] == item["manifest_sha256"],
                "workspace_manifest_changed_keep")
        if "released_lease" in plan:
            binding = plan["released_lease"]
            lease = workspace().read_lease(entry, entry.name)
            require(kind == "workspace_cargo_drop" and binding["workspace"] == str(entry)
                    and names_checkout(found[0].get("source_repository"), source)
                    and lease and lease["state"] == "released" and lease["owner"] == binding["owner"]
                    and lease["generation"] == binding["generation"], "released_cargo_lease_mismatch")
        excluded = plan.get("excluded", [])
        targets = (item["paths"] if kind == "workspace_output_drop"
                   else [entry] if kind == "workspace_retire" else [item["path"]])
        require(not any(exclusion_conflict(target, excluded) for target in targets),
                "excluded_by_argv")
        lane_identity = item["identity"] if kind == "workspace_retire" else item["workspace_identity"]
        require(file_identity(os.lstat(entry)) == lane_identity, "identity_changed_keep")
        decision, reasons = evaluate_workspace(source, entry, plan["policy"], now, cwds,
                                              cache_only=kind != "workspace_retire")
        if kind == "workspace_retire":
            require(decision == "retire", "workspace_no_longer_reclaimable:" + ";".join(reasons))
            remove_tree(entry, entry.parent)
            return {"reasons": reasons, "cold_release_recorded": note_cold_release(source, entry)}
        require(decision in ("retire", "cargo_only"), "workspace_lease_reactivated_keep")
        if kind == "workspace_cargo_drop":
            require(file_identity(os.lstat(entry / "out/cargo")) == item.get("cargo_identity"),
                    "cache_identity_changed_replan")
            remove_tree(entry / "out/cargo", entry)
        elif kind == "workspace_output_drop":
            identities = item.get("path_identities", {})
            require(set(identities) == set(item["paths"])
                    and all(Path(raw).relative_to(entry).as_posix() in WORKSPACE_OUTPUTS
                            for raw in item["paths"]), "cache_identity_missing_replan")
            for raw in item["paths"]:
                require(file_identity(os.lstat(raw)) == identities[raw],
                        "cache_identity_changed_keep")
            for raw in item["paths"]:
                remove_tree(raw, entry)
        else:
            path = Path(item["path"])
            require(path.resolve() == path and any(
                entry / relative in path.parents for relative in WORKSPACE_BULK_ROOTS),
                "compress_path_outside_scope")
            return compress_file(source, item, plan_sha, checkout=entry)
        return {"reasons": reasons}
    if kind == "task_lane_retire":
        entry = task_lane_location(source, plan, item)
        require(item.get("task_lane_retire_contract") == TASK_LANE_CONTRACT,
                "task_lane_helper_contract_unsupported")
        with charged_as("lane_metadata"):
            found = lane_manifest(entry)
            require(found is not None and found[1] == item["manifest_sha256"],
                    "workspace_manifest_changed_keep")
            require(file_identity(os.lstat(entry)) == item["identity"], "identity_changed_keep")
            decision, reasons, _, lease = evaluate_task_lane(source, entry, item["owner"], now,
                                                             cwds, found)
        require(decision == "retire", "task_lane_no_longer_reclaimable:" + ";".join(reasons))
        require(lease["generation"] == item["lease_generation"], "task_lane_lease_changed_keep")
        with charged_as("plan"):
            tokens = inventory_tokens(item.get("inventory"))
        with charged_as("evidence"):
            records, strings = task_evidence([record["path"] for record in item["evidence"]],
                                             entry)
        require(records == item["evidence"], "task_evidence_changed_keep")
        with charged_as("references"):
            require(references_unchanged(entry, strings, item["references"]),
                    "task_lane_reference_changed_replan")
        require(entry.resolve() == entry and not entry.is_symlink(), "remove_path_outside_scope")
        with charged_as("lane_removal"):
            removal = remove_task_lane(entry, tokens, created, lane_skeleton())
        outcome = {"evidence": len(records), "references": len(item["references"]), **removal,
                   "lane_remaining": True, "tail": "not_started", "cold_release_recorded": False,
                   "listing_complete": item["inventory"]["complete"],
                   "lane_watch": lane_watch(entry, tokens)}
        # Only a listing that was whole and removed whole can leave nothing
        # but the skeleton; anything else is for a fresh plan.
        if not item["inventory"]["complete"] or removal["deferred_directories"]:
            return outcome
        with charged_as("lane_removal"):
            state = skeleton_state(entry)
        if state is None:
            return outcome
        try:
            tail = task_lane_tail(source, entry, item, state, note)
        except PartialDeletion as error:
            raise PartialDeletion(error.cause, removal["removed_entries"] + error.removed, {
                **removal, "removed_entries": removal["removed_entries"] + error.removed,
                "removed_allocated_bytes": removal["removed_allocated_bytes"]
                + error.summary.get("removed_allocated_bytes", 0), "tail": "pending"}) from error
        except (LifecycleError, OSError) as error:
            # Before the first skeleton entry went: the intent may be durable.
            raise PartialDeletion(error, removal["removed_entries"],
                                  {**removal, "tail": "pending"}) from error
        return {**outcome, "removed_entries": removal["removed_entries"] + tail["removed_entries"],
                "removed_allocated_bytes": removal["removed_allocated_bytes"]
                + tail["removed_allocated_bytes"], "lane_remaining": False, "tail": "done",
                "cold_release_recorded": tail["cold_release_recorded"]}
    if kind == "xtask_placement_retire":
        return apply_xtask_placement_retire(source, plan, item, cwds)
    if kind == "evidence_bulk_expire":
        if item.get("cold_object"):
            return expire_cold_object(source, plan, item, plan_sha, now)
        return expire_evidence(source, item, plan_sha, now)
    if kind == "review_session_retire":
        entry = Path(item["path"])
        require(file_identity(os.lstat(entry)) == item["identity"]
                and int(newest_mtime(entry)) <= item["newest_mtime"], "session_changed_keep")
        references = collect_references(source)
        require(entry.name not in top_names(references["repository"], "review")
                | top_names(references["artifact"], "review"), "session_now_referenced_keep")
        remove_tree(entry, source / "out/review")
        return {}
    raise LifecycleError("unknown_kind")


def apply_plan(source, plan_path, plan_sha, kinds, artifact_dir, max_actions=None, now=None,
               cwds=None, deadline=None, stop_when_available_bytes=None,
               max_hash_bytes=None, max_directory_entries=None, max_seconds=None):
    import subprocess
    with task_lane_budget(kinds, max_hash_bytes, max_directory_entries, max_seconds):
        try:
            return _apply_plan(source, plan_path, plan_sha, kinds, artifact_dir, max_actions,
                               now, cwds, deadline, stop_when_available_bytes)
        except (MaintenanceBudgetExceeded, MaintenanceDeadline, subprocess.TimeoutExpired) as error:
            # Exhaustion can happen while reading the plan, before an intent or
            # child effect. Still leave a durable outcome, without claiming it
            # authorizes retry of any previously interrupted attempt.
            destination = Path(artifact_dir)
            if destination.exists():
                raise  # The executing attempt owns its evidence; never replace it.
            return save_budget_blocked(source, artifact_dir, plan_sha, kinds, error,
                                       budget_snapshot() or {})


def task_lane_progress(record):
    """What one Task-lane apply did (#160 E11a), for its result: the entries
    and bytes it removed, the directories it left for a later plan, whether
    the lane is still there and where its tail stands.  An apply that
    removed nothing and left the lane names why
    (`task_lane_retire_no_progress:<class>`)."""
    done = record["phase"] == "done"
    progress = {"task_lane_retire_contract": TASK_LANE_CONTRACT,
                "removed_entries": record.get("removed_entries", 0),
                "removed_allocated_bytes": record.get("removed_allocated_bytes", 0),
                "deferred_directories": record.get("deferred_directories", 0),
                "lane_remaining": record.get("lane_remaining", True) if done else True,
                "tail": record.get("tail", "not_started")}
    # What a held lane is tried again on (#160 E11a review 2, M1): the entry
    # an OS error stopped at, or the lane's directories.
    for key in ("stop_watch", "lane_watch"):
        if record.get(key):
            progress[key] = record[key]
    if progress["lane_remaining"] and not progress["removed_entries"]:
        # A listing its share left empty is no lasting cause (review 2, M3).
        cause = (record.get("stop_class") if not done
                 else "deferred" if progress["deferred_directories"]
                 else "nothing_listed" if record.get("listing_complete")
                 else "listing_share_exhausted")
        progress["no_progress"] = "task_lane_retire_no_progress:" + (cause or "unknown")
    return progress


# Entries a held lane watches (#160 E11a review 2, M1); a bounded list.
MAX_WATCH = 64


def watch_entry(lane, relative):
    """What the runtime compares to decide that a held lane changed."""
    path = lane / relative if relative else lane
    try:
        st = os.lstat(path)
    except OSError:
        return {"path": relative, "state": "absent"}
    return {"path": relative, "dev": st.st_dev, "ino": st.st_ino, "mode": st.st_mode,
            "uid": st.st_uid, "ctime_ns": st.st_ctime_ns, "mtime_ns": st.st_mtime_ns}


def lane_watch(lane, tokens):
    """The lane root and the first directories its listing recorded, as they
    are after this apply."""
    paths, stack, index = [""], [], 0
    while index < len(tokens) and len(paths) < MAX_WATCH:
        token = tokens[index]
        kind, name = token[:1], token[1:]
        if kind in (b"d", b"k"):
            stack.append(name)
            relative = "/".join(os.fsdecode(part) for part in stack[1:])
            if relative:
                paths.append(relative)
            index += 2
        elif kind == b"g":
            index += 2
        elif kind in (b"e", b"p"):
            stack.pop()
            index += 1
        else:
            index += 1
    return [watch_entry(lane, relative) for relative in paths]


def save_budget_blocked(source, artifact_dir, plan_sha, kinds, error, budget):
    import subprocess
    destination = fresh_artifact_dir(Path(source).resolve(), artifact_dir)
    result = {"schema": RESULT_SCHEMA, "plan_sha256": plan_sha, "kinds": sorted(kinds),
              "selected": 0, "applied": 0, "kept": 0, "blocked": True,
              "blocking_reason": str(error), "partial_effect_possible": False,
              "deadline_reached": isinstance(error, (MaintenanceDeadline, subprocess.TimeoutExpired)),
              "budget_exhausted": isinstance(error, MaintenanceBudgetExceeded),
              "maintenance_budget": budget,
              "scope": str(Path(source).resolve()), "evidence_root": str(destination),
              "effect_class": "local_storage_maintenance",
              "authorization_mode": "explicit_plan_sha256_and_kinds", **FALSE_FLAGS}
    try:
        descriptor = os.open(destination / "journal.jsonl",
                             os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        with os.fdopen(descriptor, "wb") as stream:
            stream.write(canonical({"schema": JOURNAL_SCHEMA, "phase": "blocked",
                                    "reason": str(error)}) + b"\n")
            stream.flush()
            os.fsync(stream.fileno())
    finally:
        write_json(destination / "result.json", result)
    return result


def _apply_plan(source, plan_path, plan_sha, kinds, artifact_dir, max_actions=None, now=None,
                cwds=None, deadline=None, stop_when_available_bytes=None):
    import subprocess
    source = Path(source).resolve()
    with charged_as("plan"):
        raw = (input_bytes(plan_path) if TASK_LANE_BUDGET.get() is not None
               else Path(plan_path).read_bytes())
        require(sha256_bytes(raw) == plan_sha, "plan_sha256_mismatch")
        plan = input_json(raw) if TASK_LANE_BUDGET.get() is not None else json.loads(raw)
    require(plan.get("schema") == PLAN_SCHEMA and plan.get("source") == str(source),
            "plan_identity_invalid")
    require(all(plan.get(flag) is False for flag in FALSE_FLAGS), "plan_proof_flag_invalid")
    now = int(time.time()) if now is None else now
    require(0 <= now - plan["created_at_unix"] <= MAX_PLAN_AGE_SECONDS, "plan_stale_replan")
    require(kinds and set(kinds) <= set(KINDS), "apply_kinds_required")
    if TASK_LANE_BUDGET.get() is not None:
        require(plan.get("evaluated_kinds") in (["task_lane_retire"], ["task_lane_payload_retire"])
                and all(item.get("kind") in plan["evaluated_kinds"] for item in plan["actions"]),
                "task_lane_budget_kind_required")
    destination = fresh_artifact_dir(source, artifact_dir)
    # Largest first, so that a bounded run reclaims the most bytes.
    selected = sorted((item for item in plan["actions"] if item["kind"] in kinds),
                      key=lambda item: -item["bytes"])
    if max_actions is not None:
        selected = selected[:max_actions]
    # A plan-time inventory cannot protect a process that started afterwards.
    supplied_cwds = cwds
    journal = os.open(destination / "journal.jsonl",
                      os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_APPEND, 0o600)
    # §32.1: the journal's file, the artifact directory made for it and that
    # directory's own entry are durable before any line is relied on.
    full_fsync(journal)
    full_fsync_directory(destination)
    full_fsync_directory(destination.parent)
    results = {"applied": 0, "kept": 0, "reclaimed_estimate_bytes": 0, "deadline_reached": False,
               "free_space_target_reached": False, "budget_exhausted": False,
               "partial_effect_possible": False}
    result = None
    lane_records = []

    def note(record):
        with charged_as("journal"):
            write_all(journal, canonical(record) + b"\n")
            full_fsync(journal)

    try:
        for item in selected:
            if stop_when_available_bytes is not None:
                fs = os.statvfs(source)
                if fs.f_bavail * fs.f_frsize >= stop_when_available_bytes:
                    results["free_space_target_reached"] = True
                    break
            if deadline is not None and time.monotonic() >= deadline:
                results["deadline_reached"] = True
                break
            try:
                checkpoint()
            except (MaintenanceBudgetExceeded, MaintenanceDeadline) as error:
                results["deadline_reached"] = isinstance(error, MaintenanceDeadline)
                results["budget_exhausted"] = isinstance(error, MaintenanceBudgetExceeded)
                results["blocking_reason"] = str(error)
                break
            with charged_as("journal"):
                write_all(journal, canonical({"schema": JOURNAL_SCHEMA, "phase": "intent",
                                              "action_id": item["action_id"],
                                              "kind": item["kind"], "path": item["path"]}) + b"\n")
                full_fsync(journal)
            try:
                current_cwds = (process_cwds() if supplied_cwds is None
                                and (item["kind"].startswith("workspace_")
                                     or item["kind"] in TASK_LANE_KINDS)
                                else supplied_cwds or set())
                outcome = apply_action(source, plan, item, plan_sha, current_cwds, note)
                record = {"phase": "done", "action_id": item["action_id"], **outcome}
                results["applied"] += 1
                results["reclaimed_estimate_bytes"] += item["bytes"]
            except (LifecycleError, OSError, subprocess.TimeoutExpired) as error:
                partial = isinstance(error, PartialDeletion)
                cause = error.cause if partial else error
                record = {"phase": "partial" if partial else "kept", "action_id": item["action_id"],
                          "reason": str(error) if isinstance(error, LifecycleError)
                          else type(error).__name__ + ":" + str(getattr(error, "errno", None))}
                if partial:
                    record.update(error.summary)
                    record["removed_entries"] = error.removed
                    results["partial_effect_possible"] = True
                if item["kind"] in ("task_lane_retire", "task_lane_payload_retire"):
                    record["stop_class"] = stop_class(error)
                    failed = getattr(cause, "lane_path", None)
                    if isinstance(cause, OSError) and failed is not None:
                        lane = Path(item["path"])
                        parent = failed.rpartition("/")[0]
                        record["stop_watch"] = [watch_entry(lane, failed),
                                                watch_entry(lane, parent)]
                results["deadline_reached"] |= isinstance(cause, (MaintenanceDeadline,
                                                                  subprocess.TimeoutExpired))
                results["budget_exhausted"] |= isinstance(cause, MaintenanceBudgetExceeded)
                results["kept"] += 1
            note(record)
            # #160 E11a §21: both Task-lane kinds report their progress.
            if item["kind"] in ("task_lane_retire", "task_lane_payload_retire"):
                lane_records.append(record)
            if results["deadline_reached"] or results["budget_exhausted"]:
                break
    finally:
        if lane_records:
            results.update(task_lane_progress(lane_records[-1]))
        result = {"schema": RESULT_SCHEMA, "plan_sha256": plan_sha, "kinds": sorted(kinds),
                  "selected": len(selected), **results, "effect_class": "local_storage_maintenance",
                  "authorization_mode": "explicit_plan_sha256_and_kinds", "scope": str(source),
                  "evidence_root": str(destination),
                  "rollback_posture": plan["rollback_posture"], **FALSE_FLAGS}
        if TASK_LANE_BUDGET.get() is not None:
            result["maintenance_budget"] = budget_snapshot()
        try:
            os.close(journal)
        finally:
            # Not charged: after a partial delete even an exhausted scope must
            # attempt this save. A save failure propagates and preserves work.
            write_json(destination / "result.json", result)
    return result


def restore(source, stub_path):
    import secrets
    source = Path(source).resolve()
    stub_path = Path(os.path.abspath(stub_path))
    require((source / "out" in stub_path.parents or stub_path.parent == source / "dist/compat")
            and stub_path.name.endswith(STUB_SUFFIX), "stub_path_invalid")
    stub = json.loads(stub_path.read_text())
    require(stub.get("schema") == STUB_SCHEMA and stub.get("segments"), "stub_schema_invalid")
    target = source / stub["original_path"]
    require(target == stub_path.with_name(stub_path.name[:-len(STUB_SUFFIX)])
            and not target.exists(), "restore_target_invalid_or_present")
    cold_source = stub_cold_source(stub, source)
    require(cold_source.is_absolute(), "stub_cold_source_invalid")
    objects = [cold_source / segment["object"] for segment in stub["segments"]]
    require(all(cold_source / COLD_ROOT in obj.parents for obj in objects),
            "stub_object_outside_cold_root")
    # The bytes of evidence past its retention are gone for good; the stub and
    # the store's expiry record say what they were.
    require(all(obj.is_file() for obj in objects), "cold_object_expired_or_missing")
    temporary = target.with_name("." + target.name + "." + secrets.token_hex(8) + ".restore")
    digest, total = hashlib.sha256(), 0
    # Shared with compaction, exclusive of removal: the objects are either all
    # read and the stub dropped, or found gone, never removed halfway through.
    with cold_store_lock(cold_source, exclusive=False):
        require(all(obj.is_file() for obj in objects), "cold_object_expired_or_missing")
        try:
            with open(temporary, "xb") as output:
                for obj in objects:
                    for chunk in object_chunks(obj):
                        digest.update(chunk)
                        total += len(chunk)
                        output.write(chunk)
                output.flush()
                os.fsync(output.fileno())
            require(digest.hexdigest() == stub["original_sha256"]
                    and total == stub["original_bytes"], "restore_digest_mismatch")
            os.chmod(temporary, stub["mode"])
            os.utime(temporary, ns=(stub["mtime_ns"], stub["mtime_ns"]))
            os.link(temporary, target)
        finally:
            temporary.unlink(missing_ok=True)
        stub_path.unlink()
        fsync_directory(target.parent)
    # A restored inode is a fresh materialization; old producer authority is not revived.
    return {"restored": str(target), "sha256": stub["original_sha256"], "bytes": total,
            "role": "fresh_materialization", **FALSE_FLAGS}


def validate_auto_config(config):
    require(isinstance(config, dict) and config.get("schema") == AUTO_SCHEMA
            and config.get("enabled") is True, "auto_config_invalid")
    validate_policy(config.get("policy", {}))
    minimum = config.get("min_free_bytes")
    require(isinstance(minimum, int) and not isinstance(minimum, bool)
            and 0 < minimum <= (1 << 63) - 1, "auto_config_invalid:min_free_bytes")
    for key, upper in (("flight_end_interval_secs", MAX_AUTO_INTERVAL_SECONDS),
                       ("flight_end_max_seconds", MAX_AUTO_SECONDS),
                       ("budget_unmet_max_seconds", MAX_AUTO_SECONDS)):
        value = config.get(key)
        require(isinstance(value, int) and not isinstance(value, bool)
                and 1 <= value <= upper, "auto_config_invalid:" + key)
    require(isinstance(config.get("excluded"), list)
            and all(isinstance(path, str) and os.path.isabs(path) for path in config["excluded"]),
            "auto_config_invalid:excluded")
    require(config.get("workspace_root") is None or os.path.isabs(config["workspace_root"]),
            "auto_config_invalid:workspace_root")
    # A config opts into reversible kinds only; one enabled before a kind
    # existed keeps running the kinds it named until `enable` is rerun.
    kinds = config.get("kinds")
    require(isinstance(kinds, list) and kinds and len(set(kinds)) == len(kinds)
            and set(kinds) <= set(REVERSIBLE_KINDS), "auto_config_kinds_must_be_reversible")
    on_release = config.get("reclaim_cargo_on_release", False)
    require(type(on_release) is bool and (not on_release or "workspace_cargo_drop" in kinds),
            "auto_config_invalid:reclaim_cargo_on_release")
    return config


def enable_auto(source, policy, workspace_root, excluded, interval, flight_end_max, budget_max,
                min_free_bytes, kinds=None, reclaim_cargo_on_release=False):
    """Machine-local opt-in.  Only reversible kinds can ever run automatically;
    `kinds` narrows them (all reversible kinds when omitted)."""
    import secrets
    source = Path(source).resolve()
    require((source / ".git").is_dir() and not (source / ".git").is_symlink(),
            "auto_requires_independent_git_directory")
    workspace_root = (Path(workspace_root).resolve() if workspace_root else
                      source.parent / ("parallel-" + source.name.lower()))
    config = {"schema": AUTO_SCHEMA, "enabled": True, "policy": policy,
              "workspace_root": str(workspace_root) if workspace_root else None,
              "excluded": sorted(str(Path(path).resolve()) for path in excluded),
              "flight_end_interval_secs": interval, "flight_end_max_seconds": flight_end_max,
              "budget_unmet_max_seconds": budget_max,
              "kinds": list(REVERSIBLE_KINDS) if kinds is None else list(kinds),
              "min_free_bytes": min_free_bytes,
              "enabled_at_unix": int(time.time()),
              "effect_class": "local_storage_maintenance",
              "authorization_mode": "machine_local_opt_in_reversible_kinds_only", **FALSE_FLAGS}
    if reclaim_cargo_on_release:
        config["reclaim_cargo_on_release"] = True
    validate_auto_config(config)
    directory = source / AUTO_DIR
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    temporary = directory / ("auto.json." + secrets.token_hex(8))
    write_json(temporary, config)
    os.replace(temporary, directory / "auto.json")
    fsync_directory(directory)
    return config


def disable_auto(source):
    path = Path(source).resolve() / AUTO_DIR / "auto.json"
    existed = path.exists()
    if existed:
        path.unlink()
    return {"disabled": True, "config_removed": existed, **FALSE_FLAGS}


def prune_auto_runs(source):
    """Bound our own maintenance records; never touches anything else."""
    import shutil
    root = source / AUTO_RUNS
    runs = sorted((entry for entry in root.iterdir()
                   if entry.is_dir() and not entry.is_symlink()), key=lambda entry: entry.name)
    for entry in runs[:-AUTO_RUNS_KEPT]:
        shutil.rmtree(entry)


def maintain(source, trigger, now=None, cwds=None):
    """Bounded automatic reclaim of reversible kinds; irreversible kinds stay
    behind an explicit `apply --kind` the user approved."""
    require(trigger in TRIGGERS, "auto_trigger_invalid")
    source = Path(source).resolve()
    config_path = source / AUTO_DIR / "auto.json"
    skipped = {"schema": RESULT_SCHEMA, "trigger": trigger, "performed": False, **FALSE_FLAGS}
    if not config_path.is_file() or config_path.is_symlink():
        return {**skipped, "skip_reason": "auto_disabled"}
    config = validate_auto_config(json.loads(config_path.read_text()))
    fs = os.statvfs(source)
    available = fs.f_bavail * fs.f_frsize
    if trigger == "flight-end" and available >= config["min_free_bytes"]:
        return {**skipped, "skip_reason": "free_space_healthy",
                "filesystem_available_bytes": available, "min_free_bytes": config["min_free_bytes"]}
    import secrets
    import subprocess
    now = int(time.time()) if now is None else now
    lock = os.open(source / AUTO_DIR / "maintain.lock", os.O_WRONLY | os.O_CREAT, 0o600)
    deadline_token = None
    try:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return {**skipped, "skip_reason": "maintenance_in_progress"}
        stamp = source / AUTO_DIR / "last-maintain.json"
        if trigger == "flight-end" and stamp.is_file():
            last = json.loads(stamp.read_text()).get("finished_at_unix", 0)
            if now - last < config["flight_end_interval_secs"]:
                return {**skipped, "skip_reason": "interval_not_elapsed"}
        kinds = tuple(kind for kind in (FLIGHT_END_KINDS if trigger == "flight-end"
                                        else REVERSIBLE_KINDS) if kind in config["kinds"])
        if not kinds:
            return {**skipped, "skip_reason": "no_configured_kind_for_trigger"}
        budget = config["flight_end_max_seconds" if trigger == "flight-end"
                        else "budget_unmet_max_seconds"]
        deadline = time.monotonic() + budget
        deadline_token = MAINTENANCE_DEADLINE.set(deadline)
        run = source / AUTO_RUNS / ("%s-%s-%s" % (time.strftime("%Y%m%dT%H%M%SZ", time.gmtime(now)),
                                                 trigger, secrets.token_hex(4)))
        run.mkdir(mode=0o700, parents=True)
        workspace_root = Path(config["workspace_root"]) if config["workspace_root"] else None
        plan = None
        try:
            plan = build_plan(source, config["policy"],
                              workspace_root if workspace_root and workspace_root.is_dir() else None,
                              config["excluded"], now=now, cwds=cwds,
                              kinds=kinds if trigger == "flight-end" else None)
            (run / "plan").mkdir(mode=0o700, parents=True)
            write_json(run / "plan/plan.json", plan)
            plan_sha = sha256_bytes((run / "plan/plan.json").read_bytes())
            result = apply_plan(source, run / "plan/plan.json", plan_sha, list(kinds),
                                run / "apply", now=now, cwds=cwds, deadline=deadline,
                                stop_when_available_bytes=(config["min_free_bytes"]
                                                           if trigger == "flight-end" else None))
        except (MaintenanceDeadline, subprocess.TimeoutExpired):
            result = {**skipped, "deadline_reached": True,
                      "skip_reason": "maintenance_deadline_reached", "run": str(run)}
        MAINTENANCE_DEADLINE.reset(deadline_token)
        deadline_token = None
        record = {**result, "trigger": trigger, "performed": True, "run": str(run),
                  "deferred_irreversible": {kind: plan["summary"][kind] for kind in KINDS
                                            if kind not in REVERSIBLE_KINDS
                                            and plan and kind in plan["summary"]},
                  "finished_at_unix": int(time.time())}
        write_json(run / "maintenance.json", record)
        temporary = stamp.with_name(stamp.name + "." + secrets.token_hex(8))
        write_json(temporary, record)
        os.replace(temporary, stamp)
        prune_auto_runs(source)
        return record
    finally:
        if deadline_token is not None:
            MAINTENANCE_DEADLINE.reset(deadline_token)
        os.close(lock)


def maintain_origin(source, trigger):
    """A lane's flight end also gives the checkout it was made from its turn.

    Automatic reclaim of the lanes under a workspace root belongs to the
    checkout that owns the root and its `auto.json`.  It used to start only at
    the end of a flight in that checkout, so once all work moved into lanes it
    never started.  A lane (a checkout whose own manifest names itself and its
    origin) therefore runs the origin's own helper with the origin's own
    configuration, lock, interval and time bound, by the exact argv a broker
    passes.  Nothing of the lane's helper or policy is applied to the origin,
    and nothing is run when the origin did not opt in.  `None`: not a lane.
    """
    skipped = {"performed": False}
    try:
        manifest = json.loads((source / ".git/kagiroi/parallel-workspace.json").read_text())
    except (OSError, ValueError):
        return None
    text = manifest.get("source_repository") if isinstance(manifest, dict) else None
    if not isinstance(text, str) or not names_checkout(manifest.get("workspace"), source):
        return {**skipped, "skip_reason": "origin_manifest_invalid"}
    origin = Path(text)
    record = {**skipped, "origin": text}
    if (not origin.is_absolute() or origin == source or origin.is_symlink()
            or not origin.is_dir()):
        return {**record, "skip_reason": "origin_unavailable"}
    helper = origin / "scripts/kagiroi_storage_lifecycle.py"
    config = origin / AUTO_DIR / "auto.json"
    if any(path.is_symlink() or not path.is_file() for path in (helper, config)):
        return {**record, "skip_reason": "origin_auto_disabled"}
    try:
        bound = json.loads(config.read_text()).get("flight_end_max_seconds")
    except (OSError, ValueError):
        bound = None
    # The same bound the origin's own `validate_auto_config` accepts: a
    # configuration that is valid there must get its turn from here.
    if not isinstance(bound, int) or isinstance(bound, bool) or not 1 <= bound <= MAX_AUTO_SECONDS:
        return {**record, "skip_reason": "origin_auto_config_invalid"}
    import subprocess  # Only a lane with an opted-in origin pays for the import.
    try:
        completed = subprocess.run(
            [sys.executable, "-I", "-S", str(helper), "maintain", "--source", str(origin),
             "--trigger", trigger],
            cwd=origin, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, timeout=bound + 30, check=False,
            env={"PATH": "/usr/bin:/bin", "LC_ALL": "C"})
        result = json.loads(completed.stdout.decode().strip().splitlines()[-1])
    except subprocess.TimeoutExpired:
        return {**record, "skip_reason": "origin_maintenance_timeout"}
    except (OSError, ValueError, IndexError):
        return {**record, "skip_reason": "origin_maintenance_unreadable"}
    keys = ("performed", "skip_reason", "applied", "kept", "reclaimed_estimate_bytes",
            "deadline_reached", "run", "blocked", "blocking_reason")
    return {**record, "exit_code": completed.returncode,
            **{key: result[key] for key in keys if key in result}}


def reclaim_released_cargo(source, lane, owner, artifact_dir, *, from_policy=False):
    """An explicit owner closeout plans just this checkout's regenerable Cargo output."""
    source = Path(source).resolve()
    lane = Path(lane).absolute()
    require(lane == lane.resolve() and lane_location_ok(source, lane.parent, lane),
            "released_cargo_workspace_invalid")
    found = lane_manifest(lane)
    require(found and names_checkout(found[0].get("source_repository"), source)
            and found[0].get("name") == lane.name and found[0].get("complete") is True
            and not owner.startswith(TASK_OWNER_PREFIX),
            "released_cargo_source_or_owner_invalid")
    config_path = source / AUTO_DIR / "auto.json"
    excluded = []
    # Eligibility here is an explicit release, never an age-based decision.
    policy = dict.fromkeys(("hot_days", "hot_sessions", "cargo_stale_days", "workspace_idle_days"), 0)
    if from_policy or os.path.lexists(config_path):
        require(config_path.is_file() and not config_path.is_symlink(), "auto_config_invalid")
        config = validate_auto_config(json.loads(config_path.read_bytes()))
        require(not from_policy or config.get("reclaim_cargo_on_release") is True,
                "released_cargo_policy_disabled")
        require("workspace_cargo_drop" in config["kinds"], "released_cargo_kind_disabled")
        excluded, policy = config["excluded"], config["policy"]
    cargo = lane / "out/cargo"
    require(not exclusion_conflict(cargo, excluded), "excluded_by_argv")
    require(source / "out" in Path(artifact_dir).resolve().parents, "released_cargo_evidence_root_invalid")
    # Serialize owner updates through the lease check and the plan/apply pair.
    # apply_plan additionally acquires the scheduler guard and rechecks pins,
    # process cwd, active broker and cache identity at the effect.
    with workspace().lane_lock(lane) as directory:
        lease = workspace()._locked_lease(directory, lane.name)
        require(lease and lease["state"] == "released" and lease["owner"] == owner
                and found[0].get("owner") in (None, owner), "released_cargo_lease_mismatch")
        require(not os.path.lexists(cargo) or
                (cargo.is_dir() and cargo.resolve() == cargo), "released_cargo_target_invalid")
        dest = fresh_artifact_dir(source, artifact_dir)
        kind = "workspace_cargo_drop"
        plan = build_plan(source, policy, lane.parent, excluded, kinds=[kind],
                          released_lane=(lane, found[1]))
        plan["released_lease"] = {"workspace": str(lane), "owner": owner, "generation": lease["generation"]}
        plan_path = dest / "plan.json"
        write_json(plan_path, plan)
        plan_sha = sha256_bytes(plan_path.read_bytes())
        require(all(a["kind"] == kind and a["path"] == str(cargo) for a in plan["actions"])
                and len(plan["actions"]) <= 1, "released_cargo_scope_changed")
        result = apply_plan(source, plan_path, plan_sha, [kind], dest / "apply")
        present = os.path.lexists(cargo)
        record = {**result, "lease_state": "released", "workspace": str(lane),
                  "cargo_present": present, "blocked": present or result["partial_effect_possible"],
                  "plan_keeps": plan["keeps"]}
        write_json(dest / "release-cargo.json", record)
        return record


def render_text(plan):
    lines = []
    for kind in KINDS:
        entry = plan["summary"].get(kind)
        if entry:
            # A partial measurement is a lower bound, never the total.
            size = ("\u2265%7.2f GB" if entry.get("lower_bound") else "%8.2f GB") % (
                entry["bytes"] / 1e9)
            lines.append("%-22s %5d  %s  (%s)" % (kind, entry["count"], size, EFFECTS[kind]))
    return "\n".join(lines)


def non_negative(value):
    import argparse
    if not value.isdecimal() or (len(value) > 1 and value[0] == "0"):
        raise argparse.ArgumentTypeError("canonical non-negative integer required")
    return int(value)


def flight_end_arguments(argv):
    """The exact argv both brokers pass at flight end, without argparse.

    Any other argv, including another spelling of the same request, goes
    through argparse, so the accepted command language does not change."""
    if (len(argv) == 5 and argv[0] == "maintain" and argv[1] == "--source"
            and argv[2] and not argv[2].startswith("-")
            and argv[3] == "--trigger" and argv[4] in TRIGGERS):
        return types.SimpleNamespace(operation="maintain", source=Path(argv[2]), trigger=argv[4])
    return None


def parse_arguments(argv):
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    plan = commands.add_parser("plan")
    plan.add_argument("--source", type=Path, default=Path.cwd())
    plan.add_argument("--workspace-root", type=Path)
    plan.add_argument("--cargo-checkout", type=Path, action="append", default=[])
    plan.add_argument("--exclude", type=Path, action="append", default=[])
    for name in ("--hot-days", "--hot-sessions", "--cargo-stale-days", "--workspace-idle-days"):
        plan.add_argument(name, type=non_negative, required=True)
    plan.add_argument("--cache-idle-hours", type=non_negative,
                      help="Rest before a lane's regenerable outputs may go (default %d)" % CACHE_IDLE_HOURS)
    plan.add_argument("--artifact-dir", type=Path, required=True)
    plan.add_argument("--kind", choices=KINDS, action="append",
                      help="Inspect only these kinds; cache-only plans never scan evidence")
    plan.add_argument("--evidence-expire-days", type=non_negative,
                      help="Retention of large evidence files; required by, and only with, "
                           "--kind evidence_bulk_expire")
    plan.add_argument("--task-lane", type=Path,
                      help="The one Task lane a task_lane_retire plan examines")
    plan.add_argument("--task-owner", help="That lane's lease owner (kagiroi-task:<id>)")
    plan.add_argument("--task-evidence", type=Path, action="append", default=[],
                      help="The Task's own copy of its cycle evidence (repeatable)")
    plan.add_argument("--task-tail-journal", type=Path,
                      help="The journal of an apply that started this lane's tail: plan only "
                           "the continuation of that tail")
    plan.add_argument("--task-reference-baseline", type=Path,
                      help="The first plan of this lane's retirement: a referenced file still "
                           "the recorded one keeps its recorded digest")
    plan.add_argument("--task-reference-baseline-sha256",
                      help="That plan's SHA-256; required by, and only with, "
                           "--task-reference-baseline")
    plan.add_argument("--task-tail-journal-sha256",
                      help="That journal's SHA-256; required by, and only with, "
                           "--task-tail-journal")
    plan.add_argument("--dependency-area-root", type=Path,
                      help="Shared dependency areas root; explicit dependency_area_collect only")
    plan.add_argument("--xtask-origin-store", type=Path,
                      help="A lanes root's xtask origin store; required by, and only with, "
                           "--kind xtask_origin_collect / xtask_staging_collect")
    plan.add_argument("--xtask-origin-idle-days", type=non_negative,
                      help="Days an unpinned origin stays unused before collection; required "
                           "by, and only with, --kind xtask_origin_collect")
    apply = commands.add_parser("apply")
    apply.add_argument("--source", type=Path, default=Path.cwd())
    apply.add_argument("--plan", type=Path, required=True)
    apply.add_argument("--plan-sha256", required=True)
    apply.add_argument("--kind", choices=KINDS, action="append", required=True)
    apply.add_argument("--max-actions", type=non_negative)
    apply.add_argument("--artifact-dir", type=Path, required=True)
    for command in (plan, apply):
        for name in ("--max-hash-bytes", "--max-directory-entries", "--max-seconds"):
            command.add_argument(name, type=non_negative,
                                 help="Task-lane cooperative budget; supply all three limits")
    enable = commands.add_parser("enable")
    enable.add_argument("--source", type=Path, default=Path.cwd())
    enable.add_argument("--workspace-root", type=Path)
    enable.add_argument("--reclaim-cargo-on-release", action="store_true",
                        help="On owner release of this source checkout's normal lanes, plan and reclaim Cargo outputs")
    enable.add_argument("--exclude", type=Path, action="append", default=[])
    enable.add_argument("--kind", choices=REVERSIBLE_KINDS, action="append",
                        help="Opt into only these reversible kinds (all when omitted)")
    for name in ("--hot-days", "--hot-sessions", "--cargo-stale-days", "--workspace-idle-days",
                 "--flight-end-interval-secs", "--flight-end-max-seconds",
                 "--budget-unmet-max-seconds", "--min-free-bytes"):
        enable.add_argument(name, type=non_negative, required=True)
    enable.add_argument("--cache-idle-hours", type=non_negative,
                        help="Rest before a lane's regenerable outputs may go (default %d)" % CACHE_IDLE_HOURS)
    close = commands.add_parser("reclaim-released-cargo", help="Plan and reclaim only a named owner's released lane cache")
    close.add_argument("--source", type=Path, default=Path.cwd())
    close.add_argument("--workspace", type=Path, required=True)
    close.add_argument("--owner", required=True)
    close.add_argument("--from-policy", action="store_true", help="Require the source's on-release policy")
    close.add_argument("--artifact-dir", type=Path, required=True)
    disable = commands.add_parser("disable")
    disable.add_argument("--source", type=Path, default=Path.cwd())
    auto = commands.add_parser("maintain")
    auto.add_argument("--source", type=Path, default=Path.cwd())
    auto.add_argument("--trigger", choices=TRIGGERS, required=True)
    restore_parser = commands.add_parser("restore")
    restore_parser.add_argument("--source", type=Path, default=Path.cwd())
    restore_parser.add_argument("--stub", type=Path, required=True)
    arguments = parser.parse_args(argv)
    if arguments.operation in ("plan", "apply"):
        limits = (arguments.max_hash_bytes, arguments.max_directory_entries, arguments.max_seconds)
        if any(value is not None for value in limits) and not all(value is not None for value in limits):
            parser.error("--max-hash-bytes, --max-directory-entries and --max-seconds must be supplied together")
    return arguments


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    arguments = flight_end_arguments(argv) or parse_arguments(argv)
    try:
        source = Path(os.path.abspath(arguments.source))
        if arguments.operation == "plan":
            workspace_root = arguments.workspace_root or (
                source.parent / ("parallel-" + source.name.lower()))
            policy = {"hot_days": arguments.hot_days, "hot_sessions": arguments.hot_sessions,
                      "cargo_stale_days": arguments.cargo_stale_days,
                      "workspace_idle_days": arguments.workspace_idle_days}
            if arguments.cache_idle_hours is not None:
                policy["cache_idle_hours"] = arguments.cache_idle_hours
            if arguments.evidence_expire_days is not None:
                policy["evidence_expire_days"] = arguments.evidence_expire_days
            if arguments.xtask_origin_idle_days is not None:
                policy["xtask_origin_idle_days"] = arguments.xtask_origin_idle_days
            record = build_plan(source, policy,
                workspace_root.resolve() if workspace_root.exists() else None,
                arguments.exclude, arguments.cargo_checkout, kinds=arguments.kind,
                task_lane=arguments.task_lane, task_owner=arguments.task_owner,
                task_evidence=arguments.task_evidence, max_hash_bytes=arguments.max_hash_bytes,
                max_directory_entries=arguments.max_directory_entries, max_seconds=arguments.max_seconds,
                xtask_origin_store=arguments.xtask_origin_store,
                dependency_area_root=arguments.dependency_area_root,
                task_tail=(None if arguments.task_tail_journal is None
                           and arguments.task_tail_journal_sha256 is None
                           else (arguments.task_tail_journal, arguments.task_tail_journal_sha256)),
                task_baseline=(None if arguments.task_reference_baseline is None
                               and arguments.task_reference_baseline_sha256 is None
                               else (arguments.task_reference_baseline,
                                     arguments.task_reference_baseline_sha256)))
            destination = fresh_artifact_dir(source.resolve(), arguments.artifact_dir)
            write_json(destination / "plan.json", record)
            digest = sha256_bytes((destination / "plan.json").read_bytes())
            sys.stdout.write(render_text(record) + "\nplan: %s\nplan_sha256: %s\n" % (
                destination / "plan.json", digest))
            return 0
        if arguments.operation == "enable":
            record = enable_auto(source, {
                "hot_days": arguments.hot_days, "hot_sessions": arguments.hot_sessions,
                "cargo_stale_days": arguments.cargo_stale_days,
                "workspace_idle_days": arguments.workspace_idle_days,
                **({} if arguments.cache_idle_hours is None
                   else {"cache_idle_hours": arguments.cache_idle_hours})},
                arguments.workspace_root and Path(os.path.abspath(arguments.workspace_root)),
                arguments.exclude, arguments.flight_end_interval_secs,
                arguments.flight_end_max_seconds, arguments.budget_unmet_max_seconds,
                arguments.min_free_bytes,
                [kind for kind in REVERSIBLE_KINDS if kind in arguments.kind]
                if arguments.kind else None, arguments.reclaim_cargo_on_release)
        elif arguments.operation == "reclaim-released-cargo":
            try:
                record = reclaim_released_cargo(source, arguments.workspace, arguments.owner,
                                                arguments.artifact_dir, from_policy=arguments.from_policy)
            except workspace().WorkspaceError as error:
                raise LifecycleError(str(error)) from error
            print(json.dumps(record, ensure_ascii=False, sort_keys=True))
            return 78 if record["blocked"] else 0
        elif arguments.operation == "disable":
            record = disable_auto(source)
        elif arguments.operation == "maintain":
            record = maintain(source, arguments.trigger)
            if arguments.trigger == "flight-end":
                origin = maintain_origin(source, arguments.trigger)
                if origin is not None:
                    record = {**record, "origin_maintenance": origin}
        elif arguments.operation == "apply":
            record = apply_plan(source, arguments.plan, arguments.plan_sha256, arguments.kind,
                                arguments.artifact_dir, arguments.max_actions,
                                max_hash_bytes=arguments.max_hash_bytes,
                                max_directory_entries=arguments.max_directory_entries,
                                max_seconds=arguments.max_seconds)
        else:
            record = restore(source, arguments.stub)
        print(json.dumps(record, ensure_ascii=False, sort_keys=True))
        return 0
    except (LifecycleError, OSError, ValueError) as error:
        if (arguments.operation == "plan" and arguments.max_hash_bytes is not None
                and isinstance(error, (MaintenanceBudgetExceeded, MaintenanceDeadline))):
            try:
                save_budget_blocked(source, arguments.artifact_dir, None,
                                    plan_budget_kinds(arguments.kind, arguments.task_lane),
                                    error, getattr(error, "maintenance_budget", {}))
            except (LifecycleError, OSError) as save_error:
                # Report the failure without deleting the original evidence.
                print(json.dumps({"schema": "kagiroi.storage_lifecycle.rejection.v1", "blocked": True,
                                  "blocking_reason": str(error), "evidence_save_error": str(save_error),
                                  **FALSE_FLAGS}))
                return 78
        print(json.dumps({"schema": "kagiroi.storage_lifecycle.rejection.v1", "blocked": True,
                          "blocking_reason": str(error), **FALSE_FLAGS}))
        return 78


if __name__ == "__main__":
    raise SystemExit(main())
