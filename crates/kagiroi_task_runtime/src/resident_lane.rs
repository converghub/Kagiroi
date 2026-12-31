//! A resident Task's verification lanes (#452). Each run of a resident's
//! canonical verification has its own lane ([`c::resident_lane_name`]) and
//! its own home in the Task's directory, `resident-lanes/<lane name>`, made
//! before the lane is: its index (`lane.json`) names the lane, the run and
//! the verification, so a lane is found whatever becomes of its run. After
//! the cycle the run freezes there what the lane's retirement needs
//! (`record.json`: its lane steps as the run's journal recorded them, and the
//! files they registered), and the lane is retired by the Task-lane
//! maintenance every Task's lane has ([`lane_sweep`]), with the home as its
//! directory and the frozen record as its record: an intent before every
//! child, the plan bound by its digest, a completion only from what its
//! records establish. A lane a run left (a stop, a lease not yet released, a
//! retirement kept or left pending) is found and retired the same way by the
//! host's maintenance pass, whatever the Task's state.

use super::lane_sweep::{self, Home};
use super::{Run, c};
use crate::domain::{regular, rejected, write_new};
use crate::maintenance_budget::MaintenanceBudget;
use crate::{
    ArtifactRefV1, CreateTaskRequestV1, EventEnvelopeV1, TASK_EVENT_SCHEMA, TaskError, TaskEventV1,
    TaskSnapshotV1, TaskState,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The directory of a Task's resident verification lane homes.
pub(crate) const RESIDENT_LANES: &str = "resident-lanes";
/// A home's index, written before its lane exists.
const INDEX: &str = "lane.json";
/// A home's record, frozen after the cycle.
pub(crate) const RECORD: &str = "record.json";
const PENDING: &str = "record.pending.json";
const INDEX_SCHEMA: &str = "kagiroi.resident.verification_lane.v1";
const RECORD_SCHEMA: &str = "kagiroi.resident.verification_lane_record.v1";
const MAX_INDEX_BYTES: u64 = 64 * 1024;
/// A record holds the lane steps' receipts (not their files): bounded like
/// any Task artifact.
const MAX_RECORD_BYTES: u64 = 16 << 20;
/// Homes one pass looks at in one Task. A Task fixes at most three
/// candidates; each run of a verification after a generation end has a
/// home of its own.
const MAX_HOMES: usize = 64;

/// One run of a resident's canonical verification, as its lane needs it.
#[derive(Clone, Debug)]
pub(crate) struct LaneRun {
    pub(crate) operation_id: String,
    pub(crate) verification_id: String,
    /// Which run of the verification this is (1, then 2 and on after a
    /// generation end).
    pub(crate) run: u32,
    /// The Task's directory, where its lane homes are.
    pub(crate) task_dir: PathBuf,
    /// The Task's request, which its lane's record names.
    pub(crate) request: CreateTaskRequestV1,
    /// The server's stop: the lane's retirement in the run stops with it.
    pub(crate) stop: Arc<AtomicBool>,
    /// The run the owner allowed after reading the change: its lane runs the
    /// cycle on the host and boots the OS.
    pub(crate) outside_isolation: bool,
}

impl LaneRun {
    pub(crate) fn name(&self, task_id: &str) -> String {
        c::resident_lane_name(task_id, &self.verification_id, self.run)
    }
    fn home(&self, task_id: &str) -> PathBuf {
        self.task_dir.join(RESIDENT_LANES).join(self.name(task_id))
    }
}

/// Whether `name` is one of `task_id`'s resident verification lanes
/// (`t-<task>-<16 hex>`, or `…-a<run>` for a run after the first).
fn resident_name(name: &str, task_id: &str) -> bool {
    let Some(rest) = name.strip_prefix(&format!("{}-", c::lane_name(task_id))) else {
        return false;
    };
    let (hex, run) = match rest.split_once("-a") {
        Some((hex, run)) => (hex, Some(run)),
        None => (rest, None),
    };
    hex.len() == 16
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && run.is_none_or(|run| {
            !run.starts_with('0')
                && run.bytes().all(|b| b.is_ascii_digit())
                && run.parse::<u32>().is_ok_and(|run| run >= 2)
        })
}

/// The lane a lane home is for: `dir` is `<task dir>/resident-lanes/<name>`
/// of `task_id`, and `name` one of its resident lanes. None for any other
/// directory (a Task's own directory, whose lane is the Task's).
pub(super) fn home_lane_name(dir: &Path, task_id: &str) -> Option<String> {
    let name = dir.file_name()?.to_str()?;
    let parent = dir.parent()?;
    (parent.file_name()? == RESIDENT_LANES
        && parent.parent()?.file_name()? == task_id
        && resident_name(name, task_id))
    .then(|| name.to_string())
}

/// A private directory made here (0700), or the one this code made before:
/// a directory, not a link, of this user, that only it can open.
fn private_dir(path: &Path) -> Result<(), TaskError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {
            let parent = path.parent().ok_or_else(|| rejected("missing_parent"))?;
            crate::durable::sync(&std::fs::File::open(parent)?)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
        return Err(rejected("resident_lane_home_untrusted"));
    }
    Ok(())
}

/// Makes the run's lane home and its index, durably, before the lane is
/// created; returns the home. A home already there is never reused: each
/// run has its own lane.
pub(super) fn prepare(
    lane_run: &LaneRun,
    task_id: &str,
    lane: &Path,
    lanes_root: &Path,
    owner: &str,
) -> Result<PathBuf, TaskError> {
    let homes = lane_run.task_dir.join(RESIDENT_LANES);
    private_dir(&homes)?;
    let home = lane_run.home(task_id);
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&home)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::AlreadyExists => rejected("resident_lane_home_exists"),
                _ => error.into(),
            })?;
        crate::durable::sync(&std::fs::File::open(&homes)?)?;
    }
    let index = json!({
        "schema": INDEX_SCHEMA, "task_id": task_id,
        "operation_id": lane_run.operation_id, "verification_id": lane_run.verification_id,
        "run": lane_run.run,
        "lane": {"name": lane_run.name(task_id), "path": lane, "lanes_root": lanes_root,
                 "owner": owner},
        "source": lane_run.request.source,
        "acceptance_eligible": false, "release_proof": false,
    });
    let bytes = serde_json::to_vec(&index).map_err(|e| rejected(e.to_string()))?;
    write_new(&home.join(INDEX), &bytes)?;
    Ok(home)
}

/// Whether an artifact of the run may be kept under its own name in a lane
/// home: never one of the home's own records.
fn home_file_name(name: &str) -> bool {
    crate::patch::path_is_safe(name)
        && ![INDEX, RECORD, PENDING, "run.lock"].contains(&name)
        && !name.starts_with("lane-sweep")
        && !name.contains('/')
}

/// Freezes in the lane's home what its retirement needs: the run's lane
/// steps as its journal recorded them (from `lane-create` on), each file
/// they registered copied from the run's directory and checked against its
/// reference, then `record.json` naming them. Returns the record's
/// reference (the run publishes the same bytes as a Task artifact).
fn save_record(
    run: &Run<'_>,
    home: &Path,
    lane_run: &LaneRun,
    pending: bool,
) -> Result<ArtifactRefV1, TaskError> {
    let local = run
        .local
        .as_ref()
        .ok_or_else(|| rejected("resident_lane_journal_missing"))?;
    let entries = local.entries.borrow();
    // A run that stopped before its lane's first step froze no step: its
    // record says so, and its home has no lane to retire.
    let first = entries
        .iter()
        .position(|entry| entry["type"] == "step_started" && entry["step"] == "lane-create")
        .unwrap_or(entries.len());
    let events = &entries[first..];
    // Earlier events already had their artifacts copied before the next
    // effect could start. Final freeze checks every reference once more.
    let copy_from = if pending {
        events.len().saturating_sub(1)
    } else {
        0
    };
    for entry in &events[copy_from..] {
        let event: TaskEventV1 = serde_json::from_value(entry.clone())
            .map_err(|_| rejected("resident_lane_journal_unreadable"))?;
        for item in crate::model::event_evidence_refs(&event)? {
            if !home_file_name(&item.name) {
                return Err(rejected(format!("resident_lane_file_name:{}", item.name)));
            }
            let bytes = regular(&run.dir.join(&item.name), item.bytes)?;
            if bytes.len() as u64 != item.bytes || crate::sha256(&bytes) != item.sha256 {
                return Err(rejected(format!(
                    "resident_lane_file_changed:{}",
                    item.name
                )));
            }
            // A file two steps registered (the same reference) is kept once.
            match regular(&home.join(&item.name), item.bytes) {
                Ok(kept) if kept == bytes => {}
                Ok(_) => {
                    return Err(rejected(format!(
                        "resident_lane_file_conflict:{}",
                        item.name
                    )));
                }
                Err(_) => write_new(&home.join(&item.name), &bytes)?,
            }
        }
    }
    let index = read_index(home, run.id)?;
    let record = json!({
        "schema": RECORD_SCHEMA, "task_id": run.id,
        "operation_id": lane_run.operation_id, "verification_id": lane_run.verification_id,
        "run": lane_run.run, "lane": index["lane"], "request": lane_run.request,
        "events": events, "acceptance_eligible": false, "release_proof": false,
    });
    let bytes = serde_json::to_vec(&record).map_err(|e| rejected(e.to_string()))?;
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Err(rejected("resident_lane_record_too_large"));
    }
    let directory = crate::durable_fs::existing_dir(home)?;
    crate::durable_fs::replace(&directory, PENDING, &bytes)?;
    if !pending {
        crate::durable_fs::publish_rename(&home.join(PENDING), &home.join(RECORD))?;
    }
    Ok(ArtifactRefV1 {
        name: RECORD.into(),
        sha256: crate::sha256(&bytes),
        bytes: bytes.len() as u64,
    })
}

/// Persist the next effect's intent before launch, or its receipt before
/// continuing. A stopped owner leaves the last complete generation.
pub(crate) fn checkpoint(run: &Run<'_>, home: &Path, lane: &LaneRun) -> Result<(), TaskError> {
    save_record(run, home, lane, true).map(|_| ())
}

/// A home's index, checked to be this Task's and this home's.
fn read_index(home: &Path, task_id: &str) -> Result<Value, TaskError> {
    let index: Value = serde_json::from_slice(&regular(&home.join(INDEX), MAX_INDEX_BYTES)?)
        .map_err(|_| rejected("resident_lane_index_unreadable"))?;
    let name = home_lane_name(home, task_id);
    if index["schema"] != INDEX_SCHEMA
        || index["task_id"] != task_id
        || name.is_none()
        || index["lane"]["name"].as_str() != name.as_deref()
        || index["lane"]["owner"] != c::lane_owner(task_id)
    {
        return Err(rejected("resident_lane_index_mismatch"));
    }
    Ok(index)
}

/// A resident verification's lane as its maintenance reads it: the home,
/// and the record its run froze there.
pub(crate) struct ResidentLane {
    home: PathBuf,
    task_id: String,
    name: String,
    request: CreateTaskRequestV1,
}

impl ResidentLane {
    pub(super) fn dir(&self) -> &Path {
        &self.home
    }

    /// The frozen record as the record of the lane: the run's lane steps in
    /// their order, each with the references its receipt registered, on a
    /// chain of digests of the record's own bytes (the record never changes,
    /// so every read of it is the same). The Task's state is not part of it:
    /// a resident Task changes while its residents work, its lanes' records
    /// do not.
    pub(super) fn snapshot(&self, budget: &MaintenanceBudget) -> Result<TaskSnapshotV1, TaskError> {
        let bytes = budget.read(&self.home.join(RECORD), MAX_RECORD_BYTES)?;
        let record: Value = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("resident_lane_record_unreadable"))?;
        let request: CreateTaskRequestV1 = serde_json::from_value(record["request"].clone())
            .map_err(|_| rejected("resident_lane_record_unreadable"))?;
        if record["schema"] != RECORD_SCHEMA
            || record["task_id"] != self.task_id.as_str()
            || record["lane"]["name"] != self.name.as_str()
            || request != self.request
        {
            return Err(rejected("resident_lane_record_mismatch"));
        }
        let events: Vec<TaskEventV1> = serde_json::from_value(record["events"].clone())
            .map_err(|_| rejected("resident_lane_record_unreadable"))?;
        let record_sha256 = budget.digest(&bytes)?;
        snapshot_of(&self.task_id, request, events, &record_sha256)
    }
}

/// The record of a lane's steps as a Task record's maintenance reads one.
fn snapshot_of(
    task_id: &str,
    request: CreateTaskRequestV1,
    events: Vec<TaskEventV1>,
    record_sha256: &str,
) -> Result<TaskSnapshotV1, TaskError> {
    let mut envelopes = Vec::with_capacity(events.len());
    let mut prior = record_sha256.to_string();
    // A step started and not completed is the record's active step: its
    // child's end is unknown, which holds the lane.
    let mut open: Vec<String> = Vec::new();
    let mut started = 0u32;
    for (index, payload) in events.into_iter().enumerate() {
        let sequence = index as u64 + 1;
        match &payload {
            TaskEventV1::StepStarted { step } => {
                open.push(step.clone());
                started = started.saturating_add(1);
            }
            TaskEventV1::ToolCompleted { step, .. } => {
                if let Some(at) = open.iter().rposition(|name| name == step) {
                    open.remove(at);
                }
            }
            _ => {}
        }
        let next =
            crate::sha256(format!("{RECORD_SCHEMA}\0{record_sha256}\0{sequence}").as_bytes());
        envelopes.push(EventEnvelopeV1 {
            schema: TASK_EVENT_SCHEMA.into(),
            event_id: format!("{RECORD_SCHEMA}:{sequence}"),
            task_id: task_id.into(),
            sequence,
            correlation_id: task_id.into(),
            causation_id: record_sha256.into(),
            source_service: "kagiroi_task_runtime".into(),
            prior_state_digest: prior,
            next_state_digest: next.clone(),
            evidence_refs: crate::model::event_evidence_refs(&payload)?,
            payload,
        });
        prior = next;
    }
    Ok(TaskSnapshotV1 {
        task_id: task_id.into(),
        request,
        // Not read for a lane's record but for a quarantine, which it never
        // has: the resident Task's own record holds its state.
        state: TaskState::Ready,
        sequence: envelopes.len() as u64,
        events: envelopes,
        evidence: Vec::new(),
        workspace: None,
        active_step: open.into_iter().next(),
        steps_started: started,
        verification_passed: false,
        cancel_requested: false,
        terminal_reason: None,
        guest_actual: false,
        acceptance_eligible: false,
        release_proof: false,
        external: None,
    })
}

/// Whether the run's helper created its lane: its `lane-create` step
/// exited 0.
fn lane_created(record: &TaskSnapshotV1) -> bool {
    record.events.iter().any(|event| {
        matches!(&event.payload, TaskEventV1::ToolCompleted { step, receipt }
            if step == "lane-create" && receipt["exit_code"] == 0)
    })
}

fn held(reason: &str) -> Value {
    json!({"status": "held", "by": "resident_lane_maintenance", "reason": reason,
           "acceptance_eligible": false, "release_proof": false})
}

/// One pass over one lane home of the resident Task `task`, as the reclaim
/// pass and a Task's closeout take a Task's own lane: what a crash left of a
/// save, a completion whose publication failed, an operator's release, a
/// completion this runtime does not take, then the lane's retirement (or,
/// when it is gone, the record of its absence). A home whose run never
/// froze its record (it stopped first) holds, for an operator, with its lane.
pub(crate) fn maintain(
    task_id: &str,
    request: &CreateTaskRequestV1,
    task_dir: &Path,
    name: &str,
    root: Option<&Path>,
    budget: &MaintenanceBudget,
) -> Value {
    let home = task_dir.join(RESIDENT_LANES).join(name);
    let result = (|| -> Result<Value, TaskError> {
        budget.check()?;
        let index = read_index(&home, task_id)?;
        let lane_path = index["lane"]["path"].as_str().map(PathBuf::from);
        let Some(root) = root else {
            return Ok(held("canonical_lanes_root_not_configured"));
        };
        if index["lane"]["lanes_root"].as_str() != root.to_str() {
            return Ok(held("resident_lane_root_changed"));
        }
        budget.entries(1)?;
        match std::fs::symlink_metadata(home.join(RECORD)) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let _owner = match crate::domain::run_lock(&home) {
                    Ok(owner) => owner,
                    Err(TaskError::Busy) => return Ok(held("resident_lane_run_active")),
                    Err(error) => return Err(error),
                };
                // Recheck under the writer lock: the owner can freeze between
                // our first stat and acquisition.
                if !home.join(RECORD).try_exists()? {
                    if !home.join(PENDING).try_exists()? {
                        let mut record = held("resident_lane_record_missing");
                        record["retry"] = json!("operator");
                        record["lane_present"] = json!(lane_path.as_deref().map(Path::exists));
                        return Ok(record);
                    }
                    let bytes = budget.read(&home.join(PENDING), MAX_RECORD_BYTES)?;
                    let pending: Value = serde_json::from_slice(&bytes)
                        .map_err(|_| rejected("resident_lane_record_unreadable"))?;
                    if pending["schema"] != RECORD_SCHEMA
                        || pending["task_id"] != task_id
                        || pending["lane"] != index["lane"]
                        || pending["operation_id"] != index["operation_id"]
                        || pending["verification_id"] != index["verification_id"]
                        || pending["run"] != index["run"]
                        || pending["request"] != json!(request)
                    {
                        return Err(rejected("resident_lane_record_mismatch"));
                    }
                    let events: Vec<TaskEventV1> =
                        serde_json::from_value(pending["events"].clone())
                            .map_err(|_| rejected("resident_lane_record_unreadable"))?;
                    for event in &events {
                        for item in crate::model::event_evidence_refs(event)? {
                            budget.verify_ref(&home, &item)?;
                        }
                    }
                    crate::durable_fs::publish_rename(&home.join(PENDING), &home.join(RECORD))?;
                }
            }
            Err(error) => return Err(error.into()),
        }
        let lane = ResidentLane {
            home: home.clone(),
            task_id: task_id.to_string(),
            name: name.to_string(),
            request: request.clone(),
        };
        let record = lane.snapshot(budget)?;
        let dir = home.as_path();
        let _ = lane_sweep::tidy_pending_bounded(dir, budget);
        let republished = lane_sweep::republish_unfinished_bounded(dir, &record, budget);
        let _ = lane_sweep::release_pending_bounded(dir, &record, budget);
        let _ = lane_sweep::invalidate_unadoptable_bounded(dir, &record, budget);
        if let Some(reason) = crate::closeout::retirement_hold(&record).or_else(|| {
            lane_sweep::maintenance_hold_bounded(dir, &record, budget)
                .map(|hold| lane_sweep::unresolved_reason(&republished, hold))
        }) {
            return Ok(held(&reason));
        }
        let home_of = Home::Resident(&lane);
        let found = match lane_sweep::leftover_lane_in(home_of, &record, root, budget) {
            Ok(found) => found,
            // A lane its run's helper refused to create has nothing to
            // retire; anything at its path then is not this run's.
            Err(_) if !lane_created(&record) => {
                return Ok(match lane_path.as_deref().map(Path::exists) {
                    Some(false) => json!({"status": "absent", "reason": "lane_not_created",
                        "pass": "unchanged", "acceptance_eligible": false, "release_proof": false}),
                    _ => held("resident_lane_not_created_by_run"),
                });
            }
            Err(error) => return Err(error),
        };
        let mut done = match found {
            Some(path) => {
                let mut done =
                    lane_sweep::retire_leftover_in(home_of, &record, root, &path, budget);
                done["pass"] = json!("attempted");
                done
            }
            None => match lane_sweep::settle_absent_lane_in(home_of, &record, root, budget) {
                Some(mut settled) => {
                    settled["pass"] = json!("settled");
                    settled
                }
                // Retired before (its completion validated above), or gone
                // without an attempt: what its sidecar says.
                None => {
                    let mut kept = match regular(&home.join(lane_sweep::SWEEP_SIDECAR), 1 << 20) {
                        Ok(bytes) => serde_json::from_slice(&bytes)
                            .unwrap_or_else(|_| held("resident_lane_sidecar_unreadable")),
                        Err(_) => json!({"status": "absent", "by": "resident_lane_maintenance",
                            "acceptance_eligible": false, "release_proof": false}),
                    };
                    kept["pass"] = json!("unchanged");
                    kept
                }
            },
        };
        if done.get("pass").is_none() {
            done["pass"] = json!("unchanged");
        }
        Ok(done)
    })();
    let mut record = result.unwrap_or_else(|error| held(&error.to_string()));
    record["lane_home"] = json!(name);
    record
}

/// The names of the lane homes of the Task whose directory is `task_dir`,
/// in order, at most [`MAX_HOMES`]: Err for an entry this code did not make.
pub(crate) fn homes(
    task_dir: &Path,
    task_id: &str,
    budget: &MaintenanceBudget,
) -> Result<Vec<String>, TaskError> {
    let dir = task_dir.join(RESIDENT_LANES);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut names = Vec::new();
    for entry in entries {
        budget.entries(1)?;
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| rejected("resident_lane_home_unknown"))?;
        if !resident_name(&name, task_id) || !entry.file_type()?.is_dir() {
            return Err(rejected(format!("resident_lane_home_unknown:{name}")));
        }
        names.push(name);
        if names.len() > MAX_HOMES {
            return Err(rejected("resident_lane_homes_exceeded"));
        }
    }
    names.sort();
    Ok(names)
}

/// The run's lane after its cycle: frozen in its home whatever the cycle
/// did, then, once its lease is released, retired there by the Task-lane
/// maintenance ([`maintain`]), within the run's maintenance budget and the
/// server's stop. A lane whose lease was not released is kept for a later
/// pass (the helper retires it once its lease has expired).
pub(super) fn freeze_and_retire(
    run: &Run<'_>,
    home: &Path,
    lane_run: &LaneRun,
    lanes_root: &Path,
    released: bool,
) -> Value {
    let frozen = match save_record(run, home, lane_run, false) {
        Ok(frozen) => frozen,
        Err(error) => {
            let mut record = held(&format!("resident_lane_record_unsaved:{error}"));
            record["retry"] = json!("operator");
            return json!({"home": home, "retire": record});
        }
    };
    let created = run.local.as_ref().is_some_and(|local| {
        local.entries.borrow().iter().any(|entry| {
            entry["type"] == "tool_completed"
                && entry["step"] == "lane-create"
                && entry["receipt"]["exit_code"] == 0
        })
    });
    let retire = if released {
        let budget = MaintenanceBudget::new(Default::default(), lane_run.stop.clone());
        maintain(
            run.id,
            &lane_run.request,
            &lane_run.task_dir,
            &lane_run.name(run.id),
            Some(lanes_root),
            &budget,
        )
    } else if !created {
        json!({"status": "absent", "reason": "lane_not_created", "pass": "unchanged",
               "acceptance_eligible": false, "release_proof": false})
    } else {
        json!({"status": "kept", "reason": "lease_not_released", "retry": "next_pass",
               "acceptance_eligible": false, "release_proof": false})
    };
    json!({"home": home, "record": frozen, "retire": retire})
}

#[cfg(test)]
#[path = "resident_lane_tests.rs"]
mod tests;
