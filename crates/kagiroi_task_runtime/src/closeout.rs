//! Task closeout (#148 stage 1): the regenerable areas a run creates in its
//! state directory are reclaimed once the record no longer needs them.
//!
//! What a Task keeps is its record (events, receipts, artifacts such as the
//! review diff, the cycle record and gate verdicts). Approval and reflection
//! read only the stored review diff, the source repository and a private index
//! file, so the copies, dependency areas, build output and private
//! repositories below are not needed once the review is recorded. Before
//! anything is removed every artifact the record refers to is read back and
//! checked against its digest; if one does not match, nothing is removed and
//! the areas are held with the reason.
//!
//! Only these names directly under the Task's own state directory are
//! touched, only when they are real directories (a symbolic link is never
//! followed or removed), and only by a caller that holds the Task's run lock.

use crate::domain::rejected;
use crate::maintenance_budget::MaintenanceBudget;
#[cfg(test)]
use crate::maintenance_budget::MaintenanceLimits;
#[cfg(test)]
use crate::sha256;
use crate::storage;
use crate::{ArtifactRefV1, TaskError, TaskEventV1, TaskSnapshotV1, TaskState};
use serde_json::{Value, json};
use std::fs;
#[cfg(test)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub const SCHEMA: &str = "kagiroi.task.closeout.v1";

/// Regenerable areas of one run: the agent's and the verifier's copies, build
/// output, temporary directories, Cargo homes, the private repositories the
/// copies were made from, and `out` (the lane retirement's own plan and apply
/// records, saved as artifacts first). A run creates only the Cargo areas its
/// plan needs (#148 W2a: no verify Cargo area for the canonical profile);
/// every name stays listed, since the cargo-test profile still creates the
/// verify Cargo area and Tasks run by an earlier runtime created it for every
/// profile. `agent-vendor` and `verify-vendor` are the per-Task dependency
/// areas of runs made before the shared area (#195): new runs do not create
/// them (their plan records them as not created); they stay listed so the
/// closeout of a Task recorded before that change still reclaims them, and
/// can go once no store holds such a Task.
pub const SCRATCH_AREAS: &[&str] = &[
    "workspace",
    "verify-workspace",
    "agent-vendor",
    "verify-vendor",
    "agent-target",
    "verify-target",
    "agent-tmp",
    "verify-tmp",
    "agent-cargo-home",
    "verify-cargo-home",
    "agent.git",
    "verify.git",
    "archive.git",
    // #239 P3: the canonical profile's candidate snapshot (its private index
    // and the changed blobs it owns). `verify-workspace` / `verify.git` stay
    // for the Task's own `cargo test` and Tasks recorded before.
    "candidate.git",
    "out",
];

/// The record of a closeout written beside the events when it does not ride
/// in the review (failed, cancelled and recovered Tasks).
pub const SIDECAR: &str = "closeout.json";

/// Which scratch areas are still present.
pub fn present(dir: &Path) -> Vec<&'static str> {
    SCRATCH_AREAS
        .iter()
        .copied()
        .filter(|name| fs::symlink_metadata(dir.join(name)).is_ok())
        .collect()
}

/// A closeout that removes nothing, with the reason the areas are held.
pub(crate) fn held(dir: &Path, reason: &str) -> Value {
    json!({
        "schema": SCHEMA, "status": "held", "reason": reason, "held_areas": present(dir),
        "acceptance_eligible": false,
    })
}

/// How much of failed runs' scratch is kept for diagnosis, and for how long.
/// A successful run's scratch is always reclaimed before its review; a failed
/// run's is kept only within these bounds, then reclaimed by the sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailureRetention {
    pub max_tasks: usize,
    pub max_bytes: u64,
    pub max_age_secs: u64,
}

impl Default for FailureRetention {
    fn default() -> Self {
        Self {
            max_tasks: 1,
            max_bytes: 4 << 30,
            max_age_secs: 24 * 3600,
        }
    }
}

impl FailureRetention {
    pub const NONE: Self = Self {
        max_tasks: 0,
        max_bytes: 0,
        max_age_secs: 0,
    };

    pub fn record(&self) -> Value {
        json!({"max_tasks": self.max_tasks, "max_bytes": self.max_bytes, "max_age_secs": self.max_age_secs})
    }
}

pub(crate) fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// A failed run's scratch kept for diagnosis until `until_unix_ms`.
pub(crate) fn retained(dir: &Path, allocated_bytes: u64, until_unix_ms: u64) -> Value {
    json!({
        "schema": SCHEMA, "status": "retained_for_diagnosis", "held_areas": present(dir),
        "allocated_bytes": allocated_bytes, "retained_until_unix_ms": until_unix_ms,
        "at_unix_ms": now_unix_ms(), "acceptance_eligible": false,
    })
}

/// Whether a closeout record keeps the areas for diagnosis right now.
pub fn retained_now(record: &Value, now_unix_ms: u64) -> bool {
    record["status"] == "retained_for_diagnosis"
        && record["retained_until_unix_ms"]
            .as_u64()
            .is_some_and(|until| until > now_unix_ms)
}

/// What a scratch area holds now (allocated bytes of the present areas).
fn default_budget() -> MaintenanceBudget {
    MaintenanceBudget::default()
}

/// Accounting must finish within the same pass budget; an incomplete walk
/// never becomes a zero-byte estimate eligible for diagnosis retention.
pub(crate) fn scratch_bytes_bounded(
    dir: &Path,
    budget: &MaintenanceBudget,
) -> Result<u64, TaskError> {
    let mut bytes = 0u64;
    for name in SCRATCH_AREAS {
        budget.entries(1)?;
        let path = dir.join(name);
        match fs::symlink_metadata(&path) {
            Ok(_) => bytes = bytes.saturating_add(tree_bytes_bounded(&path, budget)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        }
    }
    Ok(bytes)
}

fn verify_refs_bounded(
    dir: &Path,
    refs: &[ArtifactRefV1],
    budget: &MaintenanceBudget,
) -> Result<usize, String> {
    for item in refs {
        budget.check().map_err(|e| e.to_string())?;
        if item.name.contains('/') || !crate::patch::path_is_safe(&item.name) {
            return Err(format!("artifact_name_forbidden:{}", item.name));
        }
        budget.entries(1).map_err(|e| e.to_string())?;
        if let Err(error) = fs::symlink_metadata(dir.join(&item.name)) {
            return Err(if error.kind() == std::io::ErrorKind::NotFound {
                format!("artifact_missing:{}", item.name)
            } else {
                error.to_string()
            });
        }
        budget.verify_ref(dir, item).map_err(|error| match &error {
            TaskError::Rejected(reason) if reason == "maintenance_artifact_digest_mismatch" => {
                format!("artifact_digest_mismatch:{}", item.name)
            }
            _ => error.to_string(),
        })?;
    }
    Ok(refs.len())
}

/// Derives retirement eligibility from the strictly replayed log, not the
/// business outcome or a sidecar. Do not change V1 reducer/digest semantics:
/// completing a step clears active_step even when its child was not reaped.
/// A later successful attempt cannot erase an earlier unknown termination.
/// This preserves the producer's existing observation scope; it does not
/// strengthen a host diagnostic into descendant-containment evidence.
pub(crate) fn retirement_hold(snapshot: &TaskSnapshotV1) -> Option<String> {
    if snapshot.active_step.is_some() {
        return Some("effect_outcome_unknown".into());
    }
    // An external resident Task (#447): a run recorded as started without an
    // end, or any operation whose outcome is unknown, keeps everything.
    if let Some(state) = snapshot.external.as_ref()
        && (!state.blocked_by_unknown.is_empty()
            || state
                .operations
                .iter()
                .any(|entry| entry.state == crate::resident::OperationStateV1::Started))
    {
        return Some("resident_operation_outcome_unknown".into());
    }
    for event in &snapshot.events {
        let TaskEventV1::ToolCompleted { step, receipt } = &event.payload else {
            continue;
        };
        // These are the known synchronous recorded_step callers. A missing
        // child_reaped field is safe only for their exact receipt families.
        let synchronous = match step.as_str() {
            "toolchain" => {
                receipt["schema"] == "kagiroi.task.toolchain.v1"
                    && matches!(receipt["outcome"].as_str(), Some("resolved" | "stopped"))
            }
            "dependencies" => {
                receipt["schema"] == crate::deps::SCHEMA
                    && matches!(receipt["outcome"].as_str(), Some("prepared" | "stopped"))
            }
            "agent-dependencies" => {
                receipt["schema"] == crate::deps::SCHEMA
                    && matches!(receipt["outcome"].as_str(), Some("matched" | "stopped"))
            }
            // `blocked`: the canonical profile could not register the
            // original reuse evidence after its gate lane matched (#195).
            "verify-dependencies" => {
                receipt["schema"] == crate::deps::SCHEMA
                    && matches!(
                        receipt["outcome"].as_str(),
                        Some("matched" | "stopped" | "blocked")
                    )
            }
            "cycle-record" => {
                receipt["schema"] == crate::canonical::RECORD_SCHEMA
                    && matches!(receipt["outcome"].as_str(), Some("passed" | "blocked"))
            }
            "lane-retire-record" => {
                receipt["schema"] == crate::canonical::RETIRE_RECORD_SCHEMA
                    && matches!(
                        receipt["outcome"].as_str(),
                        Some("kept" | "retired" | "unconfirmed" | "pending")
                    )
            }
            _ => false,
        };
        let no_child = no_child_step(step, receipt);
        let known = if no_child {
            true
        } else if receipt.get("child_reaped").is_none() {
            synchronous
        } else {
            receipt["child_reaped"] == true
                && receipt["child_started"].is_boolean()
                && receipt["execution_domain"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                && receipt["argv"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty() && a.iter().all(Value::is_string))
                && matches!(
                    receipt["outcome"].as_str(),
                    Some(
                        "exited"
                            | "cancelled"
                            | "timed_out"
                            | "output_budget_exceeded"
                            | "output_read_failed"
                            | "cpu_budget_exceeded"
                            | "memory_budget_exceeded"
                            | "memory_observation_failed"
                            | "parent_disconnected"
                    )
                )
                && (receipt["child_started"] == true
                    || matches!(receipt["outcome"].as_str(), Some("cancelled" | "timed_out")))
        };
        let reason = if !known {
            Some("termination_unknown")
        } else if no_child {
            None
        } else if receipt.get("child_reaped").is_some() {
            supervisor_unproven(receipt)
        } else {
            None
        };
        if let Some(reason) = reason {
            return Some(format!("{reason}:sequence={}:step={step}", event.sequence));
        }
    }
    (snapshot.state == TaskState::Quarantined).then(|| "task_quarantined".into())
}

/// #239 P4 (review R259-2): the hold of a terminal Task's lane while its
/// gate target seed claims or pins are unresolved. The step log alone cannot
/// say so (the claim close's `kept` can only be resolved later, by a formal
/// close once the broker's marker can be written), so the lane is checked
/// here: a Task that opted the lane in closes its claims again from their
/// original receipts, and the lane is kept (with every original receipt in
/// it) while anything stays or the lane's retention pin is present. Called
/// only after [`retirement_hold`] found nothing. `None`: the lane may be
/// retired.
pub(crate) fn seed_lane_hold(snapshot: &TaskSnapshotV1, lane: &Path) -> Option<String> {
    crate::gate_seed::lane_retention_hold(snapshot, lane)
}

/// The canonical profile's recorded steps that never start a child (#195):
/// the BrokerEntry placement (`lane-broker-placement`), the broker install's
/// admission (`lane-broker-admission`), the install join's end
/// (`lane-broker-install-join-end`), the reuse request
/// (`gate-reuse-request`) and the gate target seed's opt-in and claim close
/// (`gate-seed-opt-in`, `gate-seed-claim-close`, #239 P4). The runtime records each with
/// `child_started: false` and `child_reaped: true`; only their exact receipt
/// families count, and a receipt naming an execution domain or a supervisor
/// is a command's and is judged as one.
fn no_child_step(step: &str, receipt: &Value) -> bool {
    let family = match step {
        "lane-broker-placement" => {
            matches!(
                receipt["outcome"].as_str(),
                Some("placed" | "miss" | "stopped")
            )
        }
        "lane-broker-admission" => receipt["artifacts"].is_array() || receipt["error"].is_string(),
        "lane-broker-install-join-end" => receipt["published"].is_boolean(),
        "gate-reuse-request" => {
            receipt["schema"] == "kagiroi.task.gate_reuse_request_publication.v1"
                || receipt["outcome"] == "stopped"
        }
        // #239 P4: the gate target seed opt-in and the claim close after the
        // cycle start no child either.
        "gate-seed-opt-in" => {
            receipt["schema"] == crate::gate_seed::OPT_IN_RECEIPT_SCHEMA
                || receipt["outcome"] == "stopped"
        }
        // Its `held` outcome starts no child either; what it kept holds the
        // lane through `seed_lane_hold`, not through this log.
        "gate-seed-claim-close" => {
            receipt["schema"] == crate::gate_seed::CLOSE_SCHEMA || receipt["outcome"] == "stopped"
        }
        _ => false,
    };
    family
        && receipt["child_started"] == false
        && receipt["child_reaped"] == true
        && receipt.get("execution_domain").is_none()
        && receipt.get("supervisor").is_none()
        && receipt.get("argv").is_none()
}

/// Reads a stored command receipt's supervisor record with the validator
/// the run itself applies before it reports `child_reaped` (#159). A stored
/// outer `child_reaped: true` is only as good as the producer that wrote it:
/// tree supervisors before the observation fields reported an unreadable
/// descendant as stopped. Such a record cannot be re-observed, so it holds
/// the Task's areas; nothing in the event log is rewritten.
fn supervisor_unproven(receipt: &Value) -> Option<&'static str> {
    let domain = receipt["execution_domain"].as_str().unwrap_or("");
    if receipt["outcome"] == "cpu_budget_exceeded"
        && (domain != crate::cargo_domain::TREE_DOMAIN
            || receipt["supervisor"]["outcome"] != receipt["outcome"])
    {
        return Some("termination_unknown");
    }
    let schema = if crate::cargo_domain::tree_supervised_domain(domain) {
        Some(crate::cargo_domain::TREE_SUPERVISOR_SCHEMA)
    } else if domain == crate::domain::SEATBELT_DOMAIN {
        Some(crate::domain::SUPERVISOR_SCHEMA)
    } else {
        None
    };
    let supervisor = receipt.get("supervisor").filter(|value| !value.is_null());
    match (schema, supervisor) {
        // Trusted direct children (git and the like) are waited on in-process.
        (None, None) => None,
        // A supervised domain without a record is the before-spawn stop only.
        (Some(_), None) => (receipt["child_started"] != false).then_some("termination_unknown"),
        (None, Some(_)) => Some("termination_unknown"),
        (Some(schema), Some(supervisor)) => {
            if receipt["child_started"] == true
                && crate::domain::supervisor_termination_confirmed(
                    supervisor,
                    schema,
                    &receipt["argv"],
                )
            {
                None
            } else if supervisor["schema"] == crate::cargo_domain::TREE_SUPERVISOR_SCHEMA
                && supervisor.get("observation_complete").is_none()
            {
                Some("legacy_termination_unproven")
            } else {
                Some("termination_unknown")
            }
        }
    }
}

/// All runner retirement entries use this guard while holding the run lock
/// and after reloading the log. The raw filesystem operation stays private.
#[cfg(test)]
pub(crate) fn reclaim_task(dir: &Path, snapshot: &TaskSnapshotV1, refs: &[ArtifactRefV1]) -> Value {
    reclaim_task_bounded(dir, snapshot, refs, &default_budget())
}

pub(crate) fn reclaim_task_bounded(
    dir: &Path,
    snapshot: &TaskSnapshotV1,
    refs: &[ArtifactRefV1],
    budget: &MaintenanceBudget,
) -> Value {
    if let Err(error) = budget.check() {
        return held(dir, &error.to_string());
    }
    if let Some(reason) = retirement_hold(snapshot) {
        return held(dir, &reason);
    }
    // Read before anything is removed: an area this pass removes was created.
    let not_created = not_created(dir, snapshot);
    let mut record = reclaim_bounded(dir, refs, budget);
    if !not_created.is_empty() {
        record["not_created"] = json!(not_created);
    }
    record
}

/// The scratch areas the Task's own record says its run never created (the
/// area plan its dependency preparation recorded, #148 W2a) and that are
/// indeed absent. They are neither a failure nor reclaimed bytes. A record
/// without a plan (an older runtime, or a run that stopped before preparing
/// dependencies) claims nothing; whatever such a run left is present and
/// reclaimed like any other area.
fn not_created(dir: &Path, snapshot: &TaskSnapshotV1) -> Vec<&'static str> {
    let plan = snapshot
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ToolCompleted { step, receipt }
                if step == "dependencies"
                    && receipt["areas"]["schema"] == crate::deps::AREA_PLAN_SCHEMA =>
            {
                receipt["areas"]["not_created"].as_array()
            }
            _ => None,
        });
    let Some(plan) = plan else {
        return Vec::new();
    };
    SCRATCH_AREAS
        .iter()
        .copied()
        .filter(|name| plan.iter().any(|entry| entry.as_str() == Some(*name)))
        .filter(|name| {
            matches!(
                fs::symlink_metadata(dir.join(name)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            )
        })
        .collect()
}

#[cfg(test)]
fn reclaim(dir: &Path, refs: &[ArtifactRefV1]) -> Value {
    reclaim_bounded(dir, refs, &default_budget())
}

/// Reclaims the scratch areas of a Task whose record is complete, after
/// checking every artifact it refers to. The caller holds the run lock and no
/// child of the run is alive.
fn reclaim_bounded(dir: &Path, refs: &[ArtifactRefV1], budget: &MaintenanceBudget) -> Value {
    let at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let free = || {
        storage::volume(dir)
            .ok()
            .map(|volume| volume.available_bytes)
    };
    let before = free();
    let entries_at_start = budget.entries_used();
    let checked = match verify_refs_bounded(dir, refs, budget) {
        Ok(checked) => checked,
        Err(reason) => {
            return json!({
                "schema": SCHEMA, "status": "held", "reason": reason, "held_areas": present(dir),
                "at_unix_ms": at_unix_ms, "acceptance_eligible": false,
            });
        }
    };
    let artifact_units = budget.entries_used() - entries_at_start;
    let mut areas = Vec::new();
    let mut failed = Vec::new();
    let mut reclaimed = 0u64;
    let mut area_lookups = 0u64;
    let mut removal = WalkTally::default();
    for name in SCRATCH_AREAS {
        if let Err(error) = budget.entries(1) {
            failed.push(json!({"area": name, "reason": error.to_string()}));
            break;
        }
        area_lookups += 1;
        let path = dir.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                failed.push(json!({"area": name, "reason": error.to_string()}));
                break;
            }
        };
        if !metadata.is_dir() {
            failed.push(json!({"area": name, "reason": "not_a_directory"}));
            continue;
        }
        // One walk removes and counts what it removed. A walk that only
        // measured first could spend a whole pass on a large area and remove
        // nothing, pass after pass; this one keeps what it removed when the
        // pass's budget runs out, and the next pass goes on with the rest.
        let mut removed = WalkTally::default();
        let outcome = remove_tree_counted(&path, budget, &mut removed);
        reclaimed = reclaimed.saturating_add(removed.removed_bytes);
        removal.add(&removed);
        match outcome {
            Ok(()) => {
                areas.push(json!({
                    "area": name, "allocated_bytes": removed.removed_bytes,
                    "entries": removed.removed_entries, "complete": true,
                }));
            }
            Err(error) => {
                failed.push(json!({
                    "area": name, "reason": error.to_string(),
                    "removed_allocated_bytes": removed.removed_bytes,
                    "removed_entries": removed.removed_entries,
                }));
                break;
            }
        }
    }
    let mut measure = WalkTally::default();
    let retained = match tree_usage_counted(dir, budget, &mut measure) {
        Ok((bytes, entries)) => {
            json!({"allocated_bytes": bytes, "entries": entries, "complete": true})
        }
        Err(error) => json!({"complete": false, "reason": error.to_string()}),
    };
    json!({
        "schema": SCHEMA,
        "status": if failed.is_empty() { "reclaimed" } else { "partly_reclaimed" },
        "artifacts_checked": checked,
        "areas": areas, "failed": failed,
        "reclaimed_allocated_bytes": reclaimed,
        "retained": retained, "budget": budget.record(),
        // Where this pass's entry units went (#195): the artifact checks, one
        // lookup per scratch area name, the removal walks by kind of work,
        // and the measurement of what is retained.
        "entry_units": {
            "before_closeout": entries_at_start, "artifact_checks": artifact_units,
            "area_lookups": area_lookups, "removal": removal.units(),
            "retained_measure": measure.units(),
        },
        "filesystem_available_bytes": {"before": before, "after": free()},
        "at_unix_ms": at_unix_ms, "acceptance_eligible": false,
    })
}

// Every directory, including ancestors, is pinned. Traversal never uses
// pathname recursion or follows a symlink introduced between stat and open.
//
// The fence is the pinned descriptor of the directory being walked: every
// stat, open, chmod and unlink below it names one entry relative to that
// descriptor, so an entry of that directory cannot be outside the tree that
// was pinned, whatever happens to the ancestors' names meanwhile. The
// ancestor chain (each pinned directory still named by its pinned parent) is
// therefore checked once per directory, when its pin is added and before any
// entry in it is visited or removed, and once more before an area itself is
// removed, not once or twice per entry (#195: at about 23 entry units per
// removed entry, a Task's scratch did not fit one pass). An ancestor renamed
// or replaced while a directory's entries are removed is caught when the next
// directory is pinned or before the area goes; until then only entries of
// already pinned directories of the area can be removed.
struct DirPin {
    file: fs::File,
    name: Option<std::ffi::CString>,
}

/// What one bounded walk did and charged (#195): entries visited (one stat
/// by name each), readdir calls (`.`, `..` and the end of each listing
/// included) and pinned-chain edges checked, and what it removed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct WalkTally {
    removed_bytes: u64,
    removed_entries: u64,
    visits: u64,
    readdir: u64,
    ancestor_checks: u64,
}

impl WalkTally {
    fn add(&mut self, other: &Self) {
        self.removed_bytes = self.removed_bytes.saturating_add(other.removed_bytes);
        self.removed_entries = self.removed_entries.saturating_add(other.removed_entries);
        self.visits = self.visits.saturating_add(other.visits);
        self.readdir = self.readdir.saturating_add(other.readdir);
        self.ancestor_checks = self.ancestor_checks.saturating_add(other.ancestor_checks);
    }

    fn units(&self) -> Value {
        json!({"visits": self.visits, "readdir": self.readdir,
            "ancestor_checks": self.ancestor_checks, "removed_entries": self.removed_entries})
    }
}

fn c_name(name: &std::ffi::OsStr) -> Result<std::ffi::CString, TaskError> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes()).map_err(|_| rejected("closeout_invalid_name"))
}

fn open_dir_at(parent: i32, name: &std::ffi::CStr) -> Result<fs::File, TaskError> {
    use std::os::fd::FromRawFd;
    // SAFETY: name is NUL terminated; ownership transfers only for a valid fd.
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

fn stat_at(parent: i32, name: &std::ffi::CStr) -> Result<libc::stat, TaskError> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: stat is initialized by successful fstatat; symlinks are not followed.
    if unsafe {
        libc::fstatat(
            parent,
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { stat.assume_init() })
}

fn check_pins(
    pins: &[DirPin],
    budget: &MaintenanceBudget,
    tally: &mut WalkTally,
) -> Result<(), TaskError> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    for pair in pins.windows(2) {
        budget.entries(1)?;
        tally.ancestor_checks += 1;
        let named = stat_at(pair[0].file.as_raw_fd(), pair[1].name.as_ref().unwrap())?;
        let opened = pair[1].file.metadata()?;
        if named.st_dev as u64 != opened.dev()
            || named.st_ino as u64 != opened.ino()
            || named.st_mode & libc::S_IFMT != libc::S_IFDIR
        {
            return Err(rejected("closeout_directory_changed"));
        }
    }
    budget.check()
}

fn pin_parent(
    path: &Path,
    budget: &MaintenanceBudget,
    tally: &mut WalkTally,
) -> Result<(Vec<DirPin>, std::ffi::CString), TaskError> {
    use std::os::fd::AsRawFd;
    budget.check()?;
    let name = c_name(
        path.file_name()
            .ok_or_else(|| rejected("closeout_root_forbidden"))?,
    )?;
    let parent = path
        .parent()
        .ok_or_else(|| rejected("closeout_parent_missing"))?;
    let parent = if parent.is_absolute() {
        parent.to_path_buf()
    } else {
        std::env::current_dir()?.join(parent)
    };
    // Only root-owned platform aliases are resolved. Resolving an arbitrary
    // task ancestor here could turn a concurrent symlink swap into authority
    // to delete an outside tree. All task ancestors remain O_NOFOLLOW opens.
    #[cfg(target_os = "macos")]
    let parent = {
        let mut parent = parent;
        for alias in ["/var", "/tmp", "/etc"] {
            if let Ok(suffix) = parent.strip_prefix(alias) {
                parent = fs::canonicalize(alias)?.join(suffix);
                break;
            }
        }
        parent
    };
    let mut pins = vec![DirPin {
        file: open_dir_at(libc::AT_FDCWD, c"/")?,
        name: None,
    }];
    for component in parent.components() {
        let component = match component {
            std::path::Component::Normal(component) => component,
            std::path::Component::RootDir | std::path::Component::CurDir => continue,
            _ => return Err(rejected("closeout_parent_component_forbidden")),
        };
        budget.entries(1)?;
        tally.ancestor_checks += 1;
        let name = c_name(component)?;
        let file = open_dir_at(pins.last().unwrap().file.as_raw_fd(), &name)?;
        pins.push(DirPin {
            file,
            name: Some(name),
        });
    }
    check_pins(&pins, budget, tally)?;
    Ok((pins, name))
}

struct Entries(*mut libc::DIR);
impl Drop for Entries {
    fn drop(&mut self) {
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn entries(file: &fs::File) -> Result<Entries, TaskError> {
    use std::os::fd::{AsRawFd, IntoRawFd};
    let fd = open_dir_at(file.as_raw_fd(), c".")?.into_raw_fd();
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = std::io::Error::last_os_error();
        unsafe {
            libc::close(fd);
        }
        return Err(error.into());
    }
    Ok(Entries(stream))
}

fn next_entry(
    stream: &Entries,
    budget: &MaintenanceBudget,
    tally: &mut WalkTally,
) -> Result<Option<std::ffi::CString>, TaskError> {
    loop {
        budget.entries(1)?;
        tally.readdir += 1;
        // readdir distinguishes EOF from error only through errno.
        unsafe {
            #[cfg(target_os = "macos")]
            {
                *libc::__error() = 0;
            }
            #[cfg(target_os = "linux")]
            {
                *libc::__errno_location() = 0;
            }
            let entry = libc::readdir(stream.0);
            if entry.is_null() {
                let error = std::io::Error::last_os_error();
                return if error.raw_os_error() == Some(0) {
                    Ok(None)
                } else {
                    Err(error.into())
                };
            }
            let name = std::ffi::CStr::from_ptr((*entry).d_name.as_ptr());
            if name.to_bytes() != b"." && name.to_bytes() != b".." {
                return Ok(Some(name.to_owned()));
            }
        }
    }
}

/// What a bounded walk may do to the tree it visits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Walk {
    /// Measure only: nothing in the tree is changed.
    Measure,
    /// Remove. A directory of ours that its owner cannot read, write or
    /// search gets the owner's access back first, so that the removal does
    /// not stop there.
    Remove,
}

fn walk_at(
    pins: &mut Vec<DirPin>,
    name: &std::ffi::CStr,
    budget: &MaintenanceBudget,
    walk: Walk,
    depth: usize,
    tally: &mut WalkTally,
) -> Result<(u64, u64), TaskError> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let remove = walk == Walk::Remove;
    // The entry is visited by name under its pinned parent, whose chain was
    // checked when that parent was pinned (see DirPin).
    budget.entries(1)?;
    tally.visits += 1;
    if depth > 128 {
        return Err(rejected("closeout_depth_limit"));
    }
    let parent = pins.last().unwrap().file.as_raw_fd();
    let before = stat_at(parent, name)?;
    let directory = before.st_mode & libc::S_IFMT == libc::S_IFDIR;
    if remove && depth == 0 && !directory {
        return Err(rejected("closeout_not_a_directory"));
    }
    let mut usage = ((before.st_blocks.max(0) as u64).saturating_mul(512), 1u64);
    if directory {
        // A command may leave a directory its owner cannot even open (mode
        // 000). The owner's access is restored before the open, by name under
        // the pinned parent and never through a link: a name swapped for a
        // symlink is not followed, and the identity check after the open
        // rejects any other replacement. A directory of another owner is left
        // as it is; the open then fails and the area is held.
        if walk != Walk::Measure
            && before.st_mode & 0o700 != 0o700
            && before.st_uid == unsafe { libc::geteuid() }
        {
            check_pins(pins, budget, tally)?;
            budget.check_effect()?;
            if unsafe {
                libc::fchmodat(
                    parent,
                    name.as_ptr(),
                    ((before.st_mode & 0o7777) | 0o700) as libc::mode_t,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        let file = open_dir_at(parent, name)?;
        let metadata = file.metadata()?;
        if metadata.dev() != before.st_dev as u64 || metadata.ino() != before.st_ino as u64 {
            return Err(rejected("closeout_directory_changed"));
        }
        pins.push(DirPin {
            file,
            name: Some(name.to_owned()),
        });
        // The pin added: the whole chain, this directory included, before
        // anything in it is visited or removed.
        check_pins(pins, budget, tally)?;
        let stream = entries(&pins.last().unwrap().file)?;
        while let Some(child) = next_entry(&stream, budget, tally)? {
            let seen = walk_at(pins, &child, budget, walk, depth + 1, tally)?;
            usage.0 = usage.0.saturating_add(seen.0);
            usage.1 = usage.1.saturating_add(seen.1);
        }
        if depth == 0 {
            // The area itself is removed by name under the Task directory:
            // the chain is checked once more right before that.
            check_pins(pins, budget, tally)?;
        }
        pins.pop();
    }
    if remove {
        let current = stat_at(parent, name)?;
        if current.st_dev != before.st_dev
            || current.st_ino != before.st_ino
            || current.st_mode & libc::S_IFMT != before.st_mode & libc::S_IFMT
        {
            return Err(rejected("closeout_entry_changed"));
        }
        budget.check_effect()?;
        #[cfg(test)]
        tests::before_unlink(name);
        // unlinkat never traverses the final name, even if replaced by a link.
        if unsafe {
            libc::unlinkat(
                parent,
                name.as_ptr(),
                if directory { libc::AT_REMOVEDIR } else { 0 },
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        // Counted entry by entry, so a walk that stops later still says what
        // it removed.
        tally.removed_bytes = tally
            .removed_bytes
            .saturating_add((before.st_blocks.max(0) as u64).saturating_mul(512));
        tally.removed_entries = tally.removed_entries.saturating_add(1);
    }
    Ok(usage)
}

pub(crate) fn tree_bytes_bounded(
    path: &Path,
    budget: &MaintenanceBudget,
) -> Result<u64, TaskError> {
    tree_usage_counted(path, budget, &mut WalkTally::default()).map(|usage| usage.0)
}

fn tree_usage_counted(
    path: &Path,
    budget: &MaintenanceBudget,
    tally: &mut WalkTally,
) -> Result<(u64, u64), TaskError> {
    let (mut pins, name) = pin_parent(path, budget, tally)?;
    walk_at(&mut pins, &name, budget, Walk::Measure, 0, tally)
}

/// Bounded, descriptor-relative cleanup shared with maintenance work cleanup.
/// A symlink at the root is held; nested links are unlinked, never followed.
pub(crate) fn remove_tree_bounded(
    path: &Path,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    remove_tree_counted(path, budget, &mut WalkTally::default())
}

/// [`remove_tree_bounded`] that says what it removed (entries and allocated
/// bytes) whether or not it completed: a removal that stops part way (its
/// budget, a changed entry, an error) has still removed what it counted.
pub(crate) fn remove_tree_measured(
    path: &Path,
    budget: &MaintenanceBudget,
) -> (Result<(), TaskError>, u64, u64) {
    let mut tally = WalkTally::default();
    let result = remove_tree_counted(path, budget, &mut tally);
    (result, tally.removed_entries, tally.removed_bytes)
}

/// The same removal, adding the allocated bytes and the entries it removed
/// (and what it charged) to `tally` as it goes: what a walk that stops part
/// way removed is known.
fn remove_tree_counted(
    path: &Path,
    budget: &MaintenanceBudget,
    tally: &mut WalkTally,
) -> Result<(), TaskError> {
    budget.check_effect()?;
    use std::os::fd::AsRawFd;
    let (mut pins, name) = pin_parent(path, budget, tally)?;
    if stat_at(pins.last().unwrap().file.as_raw_fd(), &name)?.st_mode & libc::S_IFMT
        != libc::S_IFDIR
    {
        return Err(rejected("closeout_not_a_directory"));
    }
    walk_at(&mut pins, &name, budget, Walk::Remove, 0, tally)?;
    Ok(())
}

/// Writes the closeout record beside the events, replacing an earlier one.
pub(crate) fn write_sidecar(dir: &Path, record: &Value) -> Result<(), TaskError> {
    use std::io::Write;
    let bytes = serde_json::to_vec_pretty(record).map_err(|error| rejected(error.to_string()))?;
    let temporary = dir.join(format!("{SIDECAR}.tmp"));
    let _ = fs::remove_file(&temporary);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    crate::durable::sync(&file)?;
    fs::rename(&temporary, dir.join(SIDECAR))?;
    crate::durable::sync(&fs::File::open(dir)?)?;
    Ok(())
}

/// The closeout record beside the events, if any.
pub fn read_sidecar(dir: &Path) -> Option<Value> {
    read_sidecar_bounded(dir, &default_budget()).ok().flatten()
}

pub(crate) fn read_sidecar_bounded(
    dir: &Path,
    budget: &MaintenanceBudget,
) -> Result<Option<Value>, TaskError> {
    budget.entries(1)?;
    match fs::symlink_metadata(dir.join(SIDECAR)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(_) => (),
    }
    let bytes = budget.read(&dir.join(SIDECAR), 1 << 20)?;
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| rejected(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(dir: &Path, name: &str) {
        let nested = dir.join(name).join("pkg/src");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("lib.rs"), vec![b'x'; 20_000]).unwrap();
        // Dependency areas are read-only to everything that uses them.
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(
            dir.join(name).join("pkg"),
            fs::Permissions::from_mode(0o500),
        )
        .unwrap();
    }

    fn artifact(dir: &Path, name: &str, bytes: &[u8]) -> ArtifactRefV1 {
        fs::write(dir.join(name), bytes).unwrap();
        ArtifactRefV1 {
            name: name.into(),
            sha256: sha256(bytes),
            bytes: bytes.len() as u64,
        }
    }

    fn recorded(
        receipts: &[(&str, Value)],
        quarantined: bool,
    ) -> (tempfile::TempDir, crate::FileTaskStore, TaskSnapshotV1) {
        use crate::{
            CommandSpecV1, CreateTaskRequestV1, SourceIdentityV1, TASK_CREATE_SCHEMA, TaskBudgetV1,
            TaskWorkV1,
        };
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::FileTaskStore::open(fs::canonicalize(tmp.path()).unwrap().join("tasks"))
            .unwrap();
        let mut task = store.submit(CreateTaskRequestV1 {
            schema: TASK_CREATE_SCHEMA.into(), request_id: "retirement".into(),
            intent: "termination regression".into(), service: "sample".into(),
            source: SourceIdentityV1 { repository: "/source/repository".into(), commit: "a".repeat(40) },
            work: TaskWorkV1::ExplicitPatch {
                allowed_paths: vec!["value.py".into()],
                proposal_diff: "diff --git a/value.py b/value.py\n--- a/value.py\n+++ b/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n".into(),
                verification: CommandSpecV1 { program: "/usr/bin/python3".into(), args: vec!["test.py".into()] },
                expected_failure_exit: 1,
            },
            budget: TaskBudgetV1 { max_wall_time_ms: 1000, max_output_bytes: 4096, max_steps: 10, max_attempts: 1 },
        }).unwrap();
        task = store
            .append(&task.task_id, task.sequence, TaskEventV1::TaskAdmitted)
            .unwrap();
        for (step, receipt) in receipts {
            task = store
                .append(
                    &task.task_id,
                    task.sequence,
                    TaskEventV1::StepStarted {
                        step: (*step).into(),
                    },
                )
                .unwrap();
            task = store
                .append(
                    &task.task_id,
                    task.sequence,
                    TaskEventV1::ToolCompleted {
                        step: (*step).into(),
                        receipt: receipt.clone(),
                    },
                )
                .unwrap();
        }
        task = store
            .append(
                &task.task_id,
                task.sequence,
                if quarantined {
                    TaskEventV1::TaskQuarantined {
                        reason: "supervisor_cleanup_unknown".into(),
                    }
                } else {
                    TaskEventV1::TaskFailed {
                        reason: "test failure".into(),
                    }
                },
            )
            .unwrap();
        (tmp, store, task)
    }

    fn stopped_command(reaped: bool) -> Value {
        json!({"child_reaped": reaped, "child_started": true, "outcome": "exited",
            "execution_domain": "host-trusted-git-diagnostic", "argv": ["git", "status"],
            "supervisor": null})
    }

    /// A stored command receipt of a tree-supervised domain around `supervisor`.
    #[cfg(target_os = "macos")]
    fn tree_command(supervisor: Value) -> Value {
        json!({"child_reaped": true, "child_started": true, "outcome": "exited",
            "exit_code": 0, "execution_domain": crate::cargo_domain::CARGO_DOMAIN,
            "argv": supervisor["argv"].clone(), "supervisor": supervisor})
    }

    /// The exact field set the tree supervisor wrote before it recorded
    /// unresolved identities (45c195ef4): an identity whose lookup failed was
    /// neither a survivor nor reported, so `child_reaped` came out true.
    #[cfg(target_os = "macos")]
    fn legacy_tree_receipt() -> Value {
        let mut legacy = crate::domain::valid_tree_receipt();
        let fields = legacy.as_object_mut().unwrap();
        for key in [
            "observation_complete",
            "observation_errors",
            "unknown_after_stop",
            "unknown_after_stop_count",
            "survivors_after_stop_count",
        ] {
            fields.remove(key).unwrap();
        }
        legacy
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_confirmed_cpu_stop_can_be_retired_but_a_missing_sample_cannot() {
        let hold = |r| {
            let (_tmp, _store, task) = recorded(&[("cycle", r)], false);
            retirement_hold(&task)
        };
        let mut r = tree_command(crate::domain::valid_tree_receipt());
        r["execution_domain"] = json!(crate::cargo_domain::TREE_DOMAIN);
        r["outcome"] = json!("cpu_budget_exceeded");
        r["supervisor"]["outcome"] = r["outcome"].clone();
        assert!(hold(r.clone()).is_some());
        r["supervisor"]["cpu_watch"] = json!({"mode":"sampled_per_process", "hard_cpu_limit_claim":false,
            "threshold_seconds":1,"peak_observed_ns":1_000_000_000,"unobserved_descendants":0});
        assert_eq!(hold(r.clone()), None);
        r["supervisor"]["unknown_after_stop_count"] = json!(1);
        assert!(hold(r).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stored_supervisor_records_pass_only_the_run_time_validator() {
        let valid = crate::domain::valid_tree_receipt();
        let hold = |receipt: Value| {
            let (_tmp, _store, task) = recorded(&[("verify", receipt)], false);
            retirement_hold(&task)
        };
        assert_eq!(hold(tree_command(valid.clone())), None);
        let legacy = hold(tree_command(legacy_tree_receipt())).unwrap();
        assert!(
            legacy.starts_with("legacy_termination_unproven:sequence="),
            "{legacy}"
        );
        let mut unread = valid.clone();
        unread["observation_complete"] = json!(false);
        unread["unknown_after_stop_count"] = json!(1);
        let mut other_command = valid.clone();
        other_command["argv"] = json!(["/usr/bin/false"]);
        let mut wrong_family = valid.clone();
        wrong_family["schema"] = json!(crate::domain::SUPERVISOR_SCHEMA);
        let mut missing = tree_command(valid.clone());
        missing["supervisor"] = Value::Null;
        let mut unsupervised = tree_command(valid.clone());
        unsupervised["execution_domain"] = json!("host-trusted-git-diagnostic");
        let mut started = tree_command(valid.clone());
        started["child_started"] = json!(false);
        started["outcome"] = json!("cancelled");
        for receipt in [
            tree_command(unread),
            {
                let mut receipt = tree_command(valid.clone());
                receipt["supervisor"] = other_command;
                receipt
            },
            tree_command(wrong_family),
            tree_command(json!({"child_reaped": true})),
            missing.clone(),
            unsupervised,
            started,
        ] {
            let reason = hold(receipt.clone()).unwrap_or_default();
            assert!(
                reason.starts_with("termination_unknown:sequence="),
                "{reason}: {receipt}"
            );
        }
        // Stopped before the supervisor existed: nothing ran, nothing to prove.
        missing["child_started"] = json!(false);
        missing["outcome"] = json!("cancelled");
        assert_eq!(hold(missing), None);
    }

    /// #195: the canonical steps that start no child do not hold a Task's
    /// lane or areas (every real Task kept its lane with
    /// `termination_unknown:...:step=lane-broker-admission` or
    /// `...:step=lane-broker-placement`); a receipt outside their exact
    /// families, or one that claims a child, still holds.
    #[test]
    fn steps_that_start_no_child_do_not_hold_retirement() {
        let hold = |step: &str, receipt: Value| {
            let (_tmp, _store, task) = recorded(&[(step, receipt)], false);
            retirement_hold(&task)
        };
        let none = |mut receipt: Value| {
            receipt["child_started"] = json!(false);
            receipt["child_reaped"] = json!(true);
            receipt
        };
        for (step, receipt) in [
            (
                "lane-broker-placement",
                none(json!({"outcome": "miss", "placement": null, "install_join": null})),
            ),
            ("lane-broker-admission", none(json!({"artifacts": []}))),
            (
                "lane-broker-install-join-end",
                none(json!({"published": false, "reason": "broker_entry_producer_failed"})),
            ),
            (
                "gate-reuse-request",
                none(json!({"schema": "kagiroi.task.gate_reuse_request_publication.v1"})),
            ),
            // The records of the cycle and of the lane's retirement.
            (
                "cycle-record",
                json!({"schema": crate::canonical::RECORD_SCHEMA, "outcome": "passed"}),
            ),
            (
                "lane-retire-record",
                json!({"schema": crate::canonical::RETIRE_RECORD_SCHEMA, "outcome": "pending"}),
            ),
        ] {
            assert_eq!(hold(step, receipt.clone()), None, "{step}: {receipt}");
        }
        // The canonical gate lane matched but the reuse evidence was not
        // registered: a synchronous receipt, not a command's.
        let blocked = json!({"schema": crate::deps::SCHEMA, "outcome": "blocked", "reason": "r"});
        assert_eq!(hold("verify-dependencies", blocked.clone()), None);
        let reason = hold("agent-dependencies", blocked).unwrap_or_default();
        assert!(
            reason.starts_with("termination_unknown:sequence="),
            "{reason}"
        );
        let mut started = none(json!({"outcome": "miss"}));
        started["child_started"] = json!(true);
        let mut unreaped = none(json!({"published": true}));
        unreaped["child_reaped"] = json!(false);
        let mut command = none(json!({"outcome": "miss"}));
        command["execution_domain"] = json!("host-process-tree-supervised-diagnostic");
        for (step, receipt) in [
            ("lane-broker-placement", started),
            ("lane-broker-install-join-end", unreaped),
            ("lane-broker-placement", command),
            ("lane-broker-placement", none(json!({"outcome": "exited"}))),
            ("lane-broker-admission", none(json!({}))),
            ("gate-reuse-request", none(json!({"schema": "other"}))),
            ("cycle", none(json!({"outcome": "miss"}))),
            (
                "cycle-record",
                json!({"schema": "wrong", "outcome": "passed"}),
            ),
            (
                "lane-retire-record",
                json!({"schema": crate::canonical::RETIRE_RECORD_SCHEMA, "outcome": "retired",
                    "child_reaped": false}),
            ),
            (
                "reproduce",
                json!({"schema": crate::canonical::RECORD_SCHEMA, "outcome": "passed"}),
            ),
        ] {
            let reason = hold(step, receipt.clone()).unwrap_or_default();
            assert!(
                reason.starts_with("termination_unknown:sequence="),
                "{step}: {reason}: {receipt}"
            );
        }
    }

    #[test]
    fn unknown_termination_survives_immediate_failure_and_reopened_sweep() {
        #[allow(unused_mut)]
        let mut cases = vec![json!({"child_reaped": false, "outcome": "outcome_unknown"})];
        #[cfg(target_os = "macos")]
        cases.push(tree_command(legacy_tree_receipt()));
        for receipt in cases {
            let (_tmp, store, task) = recorded(
                &[
                    ("reproduce", receipt.clone()),
                    ("reproduce", stopped_command(true)),
                ],
                false,
            );
            assert!(task.active_step.is_none());
            let dir = store.task_dir(&task.task_id).unwrap();
            area(&dir, "workspace");
            {
                let _guard = crate::domain::run_lock(&dir).unwrap();
                let latest = store.load(&task.task_id).unwrap();
                let record = crate::runner::failure_closeout(
                    &store,
                    &dir,
                    &latest,
                    &crate::runner::RunnerConfig {
                        failed_retention: FailureRetention::NONE,
                        ..Default::default()
                    },
                )
                .unwrap();
                assert_eq!(record["status"], "held");
                let reason = record["reason"].as_str().unwrap();
                assert!(
                    reason.starts_with(if receipt["supervisor"].is_object() {
                        "legacy_termination_unproven:sequence="
                    } else {
                        "termination_unknown:sequence="
                    }),
                    "{reason}"
                );
                assert_eq!(reclaim_task(&dir, &latest, &[])["status"], "held");
            }
            let reopened = crate::FileTaskStore::open(store.root()).unwrap();
            assert_eq!(
                reopened.load(&task.task_id).unwrap(),
                task,
                "V1 replay unchanged"
            );
            crate::runner::reclaim_leftovers(
                &reopened,
                &crate::runner::RunnerConfig {
                    failed_retention: FailureRetention::NONE,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(dir.join("workspace/pkg/src/lib.rs").is_file());
        }
    }

    #[test]
    fn synchronous_and_reaped_steps_allow_retirement_but_not_quarantine() {
        let receipts = [
            (
                "dependencies",
                json!({"schema": crate::deps::SCHEMA, "outcome": "prepared"}),
            ),
            ("reproduce", stopped_command(true)),
        ];
        for quarantined in [false, true] {
            let (_tmp, store, task) = recorded(&receipts, quarantined);
            let dir = store.task_dir(&task.task_id).unwrap();
            area(&dir, "workspace");
            let _guard = crate::domain::run_lock(&dir).unwrap();
            let record = crate::runner::failure_closeout(
                &store,
                &dir,
                &task,
                &crate::runner::RunnerConfig {
                    failed_retention: FailureRetention::NONE,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(
                record["status"],
                if quarantined { "held" } else { "reclaimed" }
            );
            assert_eq!(dir.join("workspace").exists(), quarantined);
        }
    }

    #[test]
    fn scratch_areas_go_and_the_record_stays() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for name in ["workspace", "agent-vendor", "verify-vendor", "agent.git"] {
            area(dir, name);
        }
        fs::create_dir(dir.join("keep-me")).unwrap();
        fs::write(dir.join("events.log"), b"{}\n").unwrap();
        let refs = [artifact(dir, "review.diff", b"diff --git a b\n")];
        assert_eq!(
            present(dir),
            ["workspace", "agent-vendor", "verify-vendor", "agent.git"]
        );
        let record = reclaim(dir, &refs);
        assert_eq!(record["status"], "reclaimed", "{record:#}");
        assert_eq!(record["artifacts_checked"], 1);
        assert_eq!(record["areas"].as_array().unwrap().len(), 4);
        assert!(record["reclaimed_allocated_bytes"].as_u64().unwrap() >= 4 * 20_000);
        assert!(present(dir).is_empty());
        assert!(
            dir.join("keep-me").is_dir()
                && dir.join("events.log").is_file()
                && dir.join("review.diff").is_file()
        );
        // Nothing left: a second closeout changes nothing.
        assert_eq!(reclaim(dir, &refs)["areas"], json!([]));
    }

    #[test]
    fn an_artifact_that_does_not_match_holds_every_area() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        area(dir, "agent-target");
        let mut item = artifact(dir, "review.diff", b"diff\n");
        item.sha256 = sha256(b"something else");
        let record = reclaim(dir, &[item]);
        assert_eq!(record["status"], "held");
        assert_eq!(record["reason"], "artifact_digest_mismatch:review.diff");
        assert_eq!(record["held_areas"], json!(["agent-target"]));
        assert!(dir.join("agent-target/pkg/src/lib.rs").is_file());
        let missing = ArtifactRefV1 {
            name: "gone.json".into(),
            sha256: sha256(b""),
            bytes: 0,
        };
        assert_eq!(
            reclaim(dir, &[missing])["reason"],
            "artifact_missing:gone.json"
        );
    }

    #[test]
    fn a_symbolic_link_in_place_of_an_area_is_neither_followed_nor_removed() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("task");
        fs::create_dir(&dir).unwrap();
        let outside = temp.path().join("outside");
        area(temp.path(), "outside");
        std::os::unix::fs::symlink(&outside, dir.join("workspace")).unwrap();
        let record = reclaim(&dir, &[]);
        assert_eq!(record["status"], "partly_reclaimed");
        assert_eq!(
            record["failed"][0],
            json!({"area": "workspace", "reason": "not_a_directory"})
        );
        assert!(
            outside.join("pkg/src/lib.rs").is_file(),
            "the link's target is untouched"
        );
        assert!(
            fs::symlink_metadata(dir.join("workspace"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn maintenance_stop_and_hash_limit_preserve_scratch_and_artifacts() {
        use std::sync::{Arc, atomic::AtomicBool};
        let (_tmp, store, task) = recorded(&[], false);
        let dir = store.task_dir(&task.task_id).unwrap();
        area(&dir, "workspace");
        let refs = [artifact(&dir, "proof.json", b"preserve evidence")];
        let stopped = MaintenanceBudget::new(
            MaintenanceLimits::default(),
            Arc::new(AtomicBool::new(true)),
        );
        assert_eq!(
            reclaim_task_bounded(&dir, &task, &refs, &stopped)["status"],
            "held"
        );
        let limits = MaintenanceLimits {
            max_hash_bytes: 1,
            ..MaintenanceLimits::default()
        };
        let limited = MaintenanceBudget::new(limits, Arc::new(AtomicBool::new(false)));
        assert_eq!(
            reclaim_task_bounded(&dir, &task, &refs, &limited)["status"],
            "held"
        );
        assert!(dir.join("workspace/pkg/src/lib.rs").is_file());
        assert_eq!(
            fs::read(dir.join("proof.json")).unwrap(),
            b"preserve evidence"
        );
    }

    /// Review of #175 (P2): the walk removes as it goes. An area larger than
    /// one pass's budget shrinks in every bounded pass, the passes together
    /// reclaim the Task, and its artifacts stay as they were.
    #[test]
    fn a_large_area_is_reclaimed_over_bounded_passes_and_every_pass_removes_something() {
        use std::sync::{Arc, atomic::AtomicBool};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        for group in 0..6 {
            files(&dir.join(format!("workspace/crate{group}/src")), 20);
        }
        area(dir, "agent-target");
        let refs = [artifact(dir, "review.diff", b"diff --git a b\n")];
        fn count(path: &Path) -> u64 {
            fs::read_dir(path).map_or(0, |entries| {
                entries.map(|entry| 1 + count(&entry.unwrap().path())).sum()
            })
        }
        let scratch = || count(&dir.join("workspace")) + count(&dir.join("agent-target"));
        let mut left = scratch();
        assert!(left > 120);
        let mut passes = 0;
        loop {
            passes += 1;
            assert!(passes <= 80, "no end in sight: {left} entries left");
            // One pass may touch far fewer entries than the area holds.
            let limits = MaintenanceLimits {
                max_entries: 150,
                ..MaintenanceLimits::default()
            };
            let budget = MaintenanceBudget::new(limits, Arc::new(AtomicBool::new(false)));
            let record = reclaim_bounded(dir, &refs, &budget);
            if record["status"] == "reclaimed" {
                break;
            }
            assert_eq!(record["status"], "partly_reclaimed", "{record:#}");
            let now = scratch();
            assert!(now < left, "pass {passes} removed nothing: {record:#}");
            left = now;
        }
        assert!(
            passes > 2,
            "the area was meant to need several passes: {passes}"
        );
        assert!(present(dir).is_empty());
        assert_eq!(
            fs::read(dir.join("review.diff")).unwrap(),
            b"diff --git a b\n"
        );
    }

    /// A command can leave a directory its owner cannot open. The area is
    /// still reclaimed, and a plain measurement changes nothing.
    #[test]
    fn a_directory_the_owner_cannot_open_is_reclaimed_and_measuring_leaves_it_alone() {
        use std::os::unix::fs::MetadataExt;
        if unsafe { libc::geteuid() } == 0 {
            eprintln!("SKIP unreadable scratch directory: root bypasses the permission check");
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let locked = dir.join("workspace/locked");
        fs::create_dir_all(locked.join("deep")).unwrap();
        fs::write(locked.join("deep/file"), vec![b'x'; 20_000]).unwrap();
        fs::set_permissions(locked.join("deep"), fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        fs::write(dir.join("events.log"), b"{}\n").unwrap();
        let refs = [artifact(dir, "review.diff", b"diff --git a b\n")];
        // Measuring alone neither reads through the directory nor changes it.
        assert!(tree_bytes_bounded(&dir.join("workspace"), &default_budget()).is_err());
        assert_eq!(fs::symlink_metadata(&locked).unwrap().mode() & 0o777, 0o000);
        let record = reclaim(dir, &refs);
        assert_eq!(record["status"], "reclaimed", "{record:#}");
        assert!(present(dir).is_empty(), "{record:#}");
        assert!(record["reclaimed_allocated_bytes"].as_u64().unwrap() >= 20_000);
        assert!(dir.join("events.log").is_file() && dir.join("review.diff").is_file());
    }

    #[test]
    fn nested_symlink_is_unlinked_without_touching_target() {
        let temp = tempfile::tempdir().unwrap();
        area(temp.path(), "outside");
        fs::create_dir(temp.path().join("workspace")).unwrap();
        std::os::unix::fs::symlink(
            temp.path().join("outside"),
            temp.path().join("workspace/link"),
        )
        .unwrap();
        remove_tree_bounded(&temp.path().join("workspace"), &default_budget()).unwrap();
        assert!(temp.path().join("outside/pkg/src/lib.rs").is_file());
    }

    thread_local! {
        static BEFORE_UNLINK: std::cell::RefCell<Option<Box<dyn FnMut(&std::ffi::CStr)>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Called by the walk right before each removal (tests only).
    pub(super) fn before_unlink(name: &std::ffi::CStr) {
        BEFORE_UNLINK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook(name);
            }
        });
    }

    fn files(dir: &Path, count: usize) {
        fs::create_dir_all(dir).unwrap();
        for index in 0..count {
            fs::write(dir.join(format!("f{index}")), b"x").unwrap();
        }
    }

    /// #195: the ancestor chain is checked once per directory, not per
    /// entry. A Task directory moved away and replaced by another one in the
    /// middle of a directory's removal is still caught: before the next
    /// directory is entered, and before the area itself goes. Until then only
    /// entries of the directory already pinned (in the moved tree) go; the
    /// replacement, which now holds the path, is never touched.
    #[test]
    fn an_ancestor_replaced_mid_walk_stops_before_the_next_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        for name in ["a", "b"] {
            files(&root.join("task/workspace").join(name), 4);
            files(&root.join("replacement/workspace").join(name), 4);
        }
        let swapped = std::rc::Rc::new(std::cell::Cell::new(false));
        let (from, to, by) = (
            root.join("task"),
            root.join("moved"),
            root.join("replacement"),
        );
        let flag = swapped.clone();
        BEFORE_UNLINK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |_| {
                if !flag.replace(true) {
                    fs::rename(&from, &to).unwrap();
                    fs::rename(&by, &from).unwrap();
                }
            }))
        });
        let mut tally = WalkTally::default();
        let outcome =
            remove_tree_counted(&root.join("task/workspace"), &default_budget(), &mut tally);
        BEFORE_UNLINK.with(|hook| *hook.borrow_mut() = None);
        assert!(swapped.get());
        match outcome {
            Err(TaskError::Rejected(reason)) => assert_eq!(reason, "closeout_directory_changed"),
            other => panic!("{other:?}"),
        }
        let count = |dir: &Path| fs::read_dir(dir).map_or(0, |entries| entries.count());
        // One directory of the moved tree was emptied and removed (4 files
        // and the directory), the other was never entered.
        assert_eq!(tally.removed_entries, 5, "{tally:?}");
        let (a, b) = (
            count(&root.join("moved/workspace/a")),
            count(&root.join("moved/workspace/b")),
        );
        assert_eq!(a + b, 4, "{a} {b}");
        assert!(root.join("moved/workspace").is_dir());
        for name in ["a", "b"] {
            assert_eq!(count(&root.join("task/workspace").join(name)), 4);
        }
    }

    #[test]
    fn elapsed_and_proof_only_budgets_cannot_remove_scratch() {
        use std::sync::{Arc, atomic::AtomicBool};
        let temp = tempfile::tempdir().unwrap();
        area(temp.path(), "workspace");
        let limits = MaintenanceLimits {
            max_duration: std::time::Duration::ZERO,
            ..MaintenanceLimits::default()
        };
        let elapsed = MaintenanceBudget::new(limits, Arc::new(AtomicBool::new(false)));
        assert!(remove_tree_bounded(&temp.path().join("workspace"), &elapsed).is_err());
        assert!(
            remove_tree_bounded(
                &temp.path().join("workspace"),
                &default_budget().evidence_reserve()
            )
            .is_err()
        );
        assert!(temp.path().join("workspace/pkg/src/lib.rs").is_file());
    }

    #[test]
    fn arbitrary_parent_symlink_does_not_grant_cleanup_authority() {
        let temp = tempfile::tempdir().unwrap();
        area(temp.path(), "outside");
        std::os::unix::fs::symlink(temp.path().join("outside"), temp.path().join("alias")).unwrap();
        assert!(remove_tree_bounded(&temp.path().join("alias/pkg"), &default_budget()).is_err());
        assert!(temp.path().join("outside/pkg/src/lib.rs").is_file());
    }
}
