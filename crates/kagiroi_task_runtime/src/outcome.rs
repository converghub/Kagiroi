//! One answer per Task to "what did its run leave behind, and why"
//! (#160 E11, #148 W5).
//!
//! A run's storage outcome is written in several places, by whoever closed it
//! out: a reviewed agent Task carries its closeout in `review.storage.closeout`
//! and an explicit-patch Task in `review.closeout`; a run that ended without a
//! review, and every later sweep, writes `closeout.json` beside the events; a
//! lane is retired at verification (`review.verification.lane.retire`) or by a
//! sweep (`lane-sweep.json`); the run's reservation is in the store's ledger.
//! Each caller that wants to know whether a Task is closed used to pick one of
//! these and decide "unknown" for itself.
//!
//! This module derives one record from all of them and from what is on disk.
//! It stores nothing and adds no state: the records above stay the only
//! owners. It keeps three questions apart, because a Task can be finished and
//! still hold its areas: how the run ended (`execution`), whether what it must
//! keep is recorded (`evidence`), and what became of its large areas
//! (`reclaim`, per resource and as one aggregate).
//!
//! It walks nothing: sizes are the ones the closeout recorded, with their own
//! completeness, so it is cheap enough for a request handler. A record that
//! says an area is gone while the area is on disk is reported as a
//! disagreement, never resolved in favour of the record.

use crate::closeout;
use crate::runner::{self, RunnerConfig};
use crate::{
    FileTaskStore, TaskEventV1, TaskSnapshotV1, TaskState, TaskWorkV1, VerificationProfileV1,
};
use serde_json::{Value, json};

pub const SCHEMA: &str = "kagiroi.task.storage_outcome.v1";

/// The review of the Task's last approval request, if it has one.
fn review(task: &TaskSnapshotV1) -> Option<&Value> {
    task.events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => Some(review),
            _ => None,
        })
}

/// The closeout the review carries: agent Tasks keep it in their storage
/// record, explicit-patch Tasks beside it.
fn review_closeout(review: &Value) -> Option<&Value> {
    [&review["storage"]["closeout"], &review["closeout"]]
        .into_iter()
        .find(|record| record.is_object())
}

fn execution(task: &TaskSnapshotV1) -> Value {
    let result = match task.state {
        TaskState::Submitted => "not_started",
        TaskState::Admitted | TaskState::Planning | TaskState::Ready | TaskState::Executing => {
            "running"
        }
        TaskState::AwaitingApproval => "reviewed",
        TaskState::Applying => "applying",
        TaskState::Completed => "completed",
        TaskState::Cancelled => "cancelled",
        TaskState::RolledBack => "rolled_back",
        TaskState::Failed => "failed",
        TaskState::Quarantined => "quarantined",
    };
    json!({
        "result": result, "state": task.state, "terminal": task.state.is_terminal(),
        "terminal_reason": task.terminal_reason, "active_step": task.active_step,
        "verification_passed": task.verification_passed,
    })
}

fn evidence(task: &TaskSnapshotV1) -> Value {
    match runner::artifact_refs(task) {
        Ok(refs) => json!({
            "status": if refs.is_empty() { "none_recorded" } else { "recorded" },
            "artifacts": refs.len(),
            "recorded_bytes": refs.iter().fold(0u64, |sum, item| sum.saturating_add(item.bytes)),
            "digests": "checked on request by GET /artifacts/{task_id}, and before any reclaim",
        }),
        Err(error) => json!({"status": "references_unreadable", "reason": error.code()}),
    }
}

fn running(task: &TaskSnapshotV1) -> bool {
    !task.state.is_terminal()
        && !matches!(
            task.state,
            TaskState::Submitted | TaskState::AwaitingApproval | TaskState::Applying
        )
}

/// Whether something is at a path. An error other than "not found" is not an
/// answer: the caller reports it instead of taking the thing for absent.
enum Presence {
    Present,
    Absent,
    Unknown(String),
}

fn presence(path: &std::path::Path) -> Presence {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Presence::Present,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Presence::Absent,
        Err(error) => Presence::Unknown(format!("{:?}", error.kind())),
    }
}

/// A record beside the events: absent, read, or there but unreadable.
fn side_record(
    dir: &std::path::Path,
    name: &str,
    read: impl FnOnce(&std::path::Path) -> Option<Value>,
) -> Result<Option<Value>, String> {
    match presence(&dir.join(name)) {
        Presence::Absent => Ok(None),
        Presence::Unknown(kind) => Err(format!("{name}_unreadable:{kind}")),
        Presence::Present => read(dir)
            .map(Some)
            .ok_or_else(|| format!("{name}_unreadable")),
    }
}

/// The Task's scratch areas: the latest closeout record against the disk.
fn scratch(task: &TaskSnapshotV1, dir: Option<&std::path::Path>, review: Option<&Value>) -> Value {
    let unknown = |reason: String| {
        json!({"kind": "task_scratch", "owner": {"task_id": task.task_id},
               "state": "unknown", "reason": reason})
    };
    let Some(dir) = dir else {
        return unknown("task_directory_unavailable".into());
    };
    let mut present = Vec::new();
    for area in closeout::SCRATCH_AREAS {
        match presence(&dir.join(area)) {
            Presence::Present => present.push(*area),
            Presence::Absent => {}
            Presence::Unknown(kind) => {
                return unknown(format!("scratch_presence_unreadable:{area}:{kind}"));
            }
        }
    }
    let sidecar = match side_record(dir, closeout::SIDECAR, closeout::read_sidecar) {
        Ok(sidecar) => sidecar,
        Err(reason) => return unknown(reason),
    };
    let reviewed = review.and_then(review_closeout);
    // The sidecar is written after the review's closeout (by a failed end or
    // a sweep), so it is the later word. A record without a time is not an
    // old record: the review is preferred only when both carry a time and the
    // review's is later, and never over a hold, which stands until resolved.
    let at = |record: &Value| record["at_unix_ms"].as_u64();
    let (record, source) = match (sidecar.as_ref(), reviewed) {
        (Some(side), Some(seen))
            if side["status"] != "held"
                && matches!((at(side), at(seen)), (Some(side_at), Some(seen_at)) if seen_at > side_at) =>
        {
            (Some(seen), "review")
        }
        (Some(side), _) => (Some(side), "closeout_sidecar"),
        (None, Some(seen)) => (Some(seen), "review"),
        (None, None) => (None, "none"),
    };
    let status = record.and_then(|record| record["status"].as_str());
    let (state, reason): (&str, Value) = if running(task) {
        ("in_use", Value::Null)
    } else {
        match (status, present.is_empty()) {
            (None, true) if task.state == TaskState::Submitted => ("not_created", Value::Null),
            (None, true) => ("none_present", Value::Null),
            (None, false) => ("present_without_record", json!("no_closeout_recorded")),
            (Some("reclaimed" | "no_scratch"), true) => ("reclaimed", Value::Null),
            (Some("reclaimed" | "no_scratch"), false) => (
                "record_disagrees_with_disk",
                json!("closeout_says_reclaimed_but_areas_are_present"),
            ),
            (Some("partly_reclaimed"), _) => {
                ("partly_reclaimed", record.unwrap()["failed"].clone())
            }
            (Some("held"), _) => ("held", record.unwrap()["reason"].clone()),
            (Some("retained_for_diagnosis"), _)
                if closeout::retained_now(record.unwrap(), closeout::now_unix_ms()) =>
            {
                ("retained_for_diagnosis", Value::Null)
            }
            (Some("retained_for_diagnosis"), true) => ("reclaimed", Value::Null),
            (Some("retained_for_diagnosis"), false) => {
                ("retention_ended_awaiting_sweep", Value::Null)
            }
            (Some(_), _) => ("unknown", json!("closeout_status_not_recognised")),
        }
    };
    let record = record.cloned().unwrap_or(Value::Null);
    json!({
        "kind": "task_scratch", "owner": {"task_id": task.task_id}, "path": dir,
        "state": state, "reason": reason, "areas_present": present,
        "record_source": source, "record_status": status, "record_at_unix_ms": record["at_unix_ms"],
        "reclaimed_allocated_bytes": record["reclaimed_allocated_bytes"],
        "retained": record["retained"], "retained_allocated_bytes": record["allocated_bytes"],
        "retained_until_unix_ms": record["retained_until_unix_ms"],
    })
}

/// The Task's lane, for the profile that makes one.
fn lane(
    task: &TaskSnapshotV1,
    dir: Option<&std::path::Path>,
    review: Option<&Value>,
    scratch_record_lane: &Value,
    config: &RunnerConfig,
) -> Option<Value> {
    if !matches!(
        &task.request.work,
        TaskWorkV1::Agent {
            profile: VerificationProfileV1::KagiroiDevelopmentCycle,
            ..
        }
    ) {
        return None;
    }
    let unknown = |reason: String| {
        Some(json!({
            "kind": "task_lane", "owner": {"task_id": task.task_id},
            "state": "unknown", "reason": reason,
        }))
    };
    let Ok(root) = crate::canonical::lanes_root(config.task_lanes_root.as_deref()) else {
        return unknown("lanes_root_not_configured_or_invalid".into());
    };
    let path = root.join(crate::canonical::lane_name(&task.task_id));
    // A lane that cannot be looked at is not a lane that is gone.
    let on_disk = match presence(&path) {
        Presence::Present => true,
        Presence::Absent => false,
        Presence::Unknown(kind) => return unknown(format!("lane_presence_unreadable:{kind}")),
    };
    let swept = match dir.map(|dir| side_record(dir, "lane-sweep.json", runner::lane_sweep_record))
    {
        Some(Err(reason)) => return unknown(reason),
        Some(Ok(swept)) => swept,
        None => None,
    };
    let verified = review.map(|review| &review["verification"]["lane"]);
    // A retirement that did not finish (held) is the word that counts until
    // it is resolved. Otherwise the later writer wins: a completed sweep, then
    // a closeout made with a lane retirement, then the one at verification.
    let unresolved = (scratch_record_lane["status"] == "held").then_some(scratch_record_lane);
    let candidates = [
        (unresolved, "closeout_lane_retire"),
        (swept.as_ref(), "lane_sweep"),
        (Some(scratch_record_lane), "closeout_lane_retire"),
        (
            verified.map(|lane| &lane["retire"]),
            "review_verification_lane",
        ),
    ];
    let (record, source) = candidates
        .into_iter()
        .find_map(|(record, source)| {
            record
                .filter(|record| record["status"].is_string())
                .map(|record| (record.clone(), source))
        })
        .unwrap_or((Value::Null, "none"));
    let status = record["status"].as_str();
    let (state, reason): (&str, Value) = if running(task) {
        (if on_disk { "in_use" } else { "not_created" }, Value::Null)
    } else {
        match (status, on_disk) {
            (None, false) => ("not_created", Value::Null),
            (None, true) => (
                "present_without_record",
                json!("no_lane_retirement_recorded"),
            ),
            (Some("retired"), false) => ("retired", Value::Null),
            (Some("retired"), true) => (
                "record_disagrees_with_disk",
                json!("retirement_recorded_but_lane_is_present"),
            ),
            // #160 E11a: a sweep that removed part of the lane, or stopped at
            // a bound, goes on from a fresh plan (or the tail it started) on a
            // later pass: in progress, not a lane kept for a reason.
            (Some("kept"), true)
                if matches!(record["retry"].as_str(), Some("fresh_plan" | "tail"))
                    && (record["apply_outcome"].is_string()
                        || record["plan_outcome"].is_string()) =>
            {
                ("cleanup_pending", record["reason"].clone())
            }
            (Some("kept"), true) => ("kept", record["reason"].clone()),
            // The last word recorded is that the lane was kept, and its path
            // is not there. A path that is gone is not a retirement: it may
            // have been moved, or removed half way by something that left no
            // record. A sweep that did retire it writes its own record, which
            // is read before this one.
            (Some("kept"), false) => (
                "record_disagrees_with_disk",
                json!("kept_record_but_lane_is_gone"),
            ),
            // The summary could not establish the outcome (#175): the lane
            // lookup failed, or the saved result was not read back.
            (Some("unconfirmed"), _) => ("unknown", record["reason"].clone()),
            // The retirement stopped at the maintenance deadline (#195); a
            // maintenance pass reclaims what is left from a fresh plan, and
            // writes its own record, which is read before this one.
            (Some("pending"), true) => ("cleanup_pending", record["reason"].clone()),
            (Some("pending"), false) => (
                "record_disagrees_with_disk",
                json!("pending_record_but_lane_is_gone"),
            ),
            (Some("held"), _) => ("held", record["reason"].clone()),
            // Kept with a failed run's scratch for diagnosis (the closeout's
            // retention covers both); the same reading as for the scratch.
            (Some("retained_for_diagnosis"), true)
                if closeout::retained_now(&record, closeout::now_unix_ms()) =>
            {
                ("retained_for_diagnosis", Value::Null)
            }
            (Some("retained_for_diagnosis"), true) => {
                ("retention_ended_awaiting_sweep", Value::Null)
            }
            // A retained lane that is gone left no retirement record: a
            // sweep that retired it writes its own, which is read first.
            (Some("retained_for_diagnosis"), false) => (
                "record_disagrees_with_disk",
                json!("retained_record_but_lane_is_gone"),
            ),
            (Some(_), _) => ("unknown", json!("lane_status_not_recognised")),
        }
    };
    Some(json!({
        "kind": "task_lane", "owner": {"task_id": task.task_id,
            "lease_owner": crate::canonical::lane_owner(&task.task_id)},
        "path": path, "on_disk": on_disk, "state": state, "reason": reason,
        "record_source": source, "record_status": status,
        "lease": verified.map(|lane| lane["lease"].clone()),
        "planned_allocated_bytes": record["planned_allocated_bytes"],
        "partial_effect_possible": record["partial_effect_possible"],
    }))
}

/// What the parts add up to. Nothing here is decided by one caller's own
/// reading of one record.
fn aggregate(parts: &[&Value]) -> (&'static str, Vec<Value>) {
    let states: Vec<&str> = parts
        .iter()
        .map(|part| part["state"].as_str().unwrap_or("unknown"))
        .collect();
    let has = |wanted: &[&str]| states.iter().any(|state| wanted.contains(state));
    let status = if has(&["in_use"]) {
        "pending_run"
    } else if has(&[
        "unknown",
        "record_disagrees_with_disk",
        "present_without_record",
    ]) {
        "unknown"
    } else if has(&["held"]) {
        "held"
    } else if has(&["retained_for_diagnosis"]) {
        "retained_for_diagnosis"
    } else if has(&[
        "partly_reclaimed",
        "kept",
        "retention_ended_awaiting_sweep",
        "cleanup_pending",
    ]) {
        "partial"
    } else {
        "complete"
    };
    let reasons = parts
        .iter()
        .filter(|part| !part["reason"].is_null())
        .map(|part| json!({"kind": part["kind"], "state": part["state"], "reason": part["reason"]}))
        .collect();
    (status, reasons)
}

/// What moves a Task that is not `complete`, as far as its records say.
fn next_step(status: &str) -> &'static str {
    match status {
        "complete" => "nothing",
        "pending_run" => "the run ends",
        "retained_for_diagnosis" => "the retention ends, then a maintenance pass reclaims",
        "partial" => "a maintenance pass with budget; a kept lane needs its keep reason resolved",
        "held" => "evidence that the run's effects ended (#159); a restart does not release areas",
        _ => "an operator compares the records with the disk; nothing is removed meanwhile",
    }
}

/// The storage outcome of one Task, derived from its record, its closeout and
/// lane records, the ledger and the disk. Read-only.
pub fn outcome(store: &FileTaskStore, task: &TaskSnapshotV1, config: &RunnerConfig) -> Value {
    let dir = store.task_dir(&task.task_id).ok();
    let review = review(task);
    let scratch = scratch(task, dir.as_deref(), review);
    // A closeout made with a lane retirement carries it; find it again here
    // rather than keep a copy in the scratch part.
    let sidecar = dir.as_deref().and_then(closeout::read_sidecar);
    let closeout_lane = sidecar
        .as_ref()
        .map(|record| record["lane_retire"].clone())
        .unwrap_or(Value::Null);
    let lane = lane(task, dir.as_deref(), review, &closeout_lane, config);
    let mut parts = vec![&scratch];
    if let Some(lane) = lane.as_ref() {
        parts.push(lane);
    }
    let (status, reasons) = aggregate(&parts);
    let reservation = crate::reservation::entry(store, &task.task_id);
    json!({
        "schema": SCHEMA, "task_id": task.task_id, "sequence": task.sequence,
        "execution": execution(task),
        "evidence": evidence(task),
        "reclaim": {"status": status, "reasons": reasons, "next": next_step(status)},
        "resources": parts,
        "reservation": reservation,
        "operations": {
            "approve": task.state == TaskState::AwaitingApproval,
            "cancel": !task.state.is_terminal() && !task.cancel_requested,
            "reclaim_runs_in": "maintenance_pass",
        },
        "measure": "sizes are those the closeout recorded (allocated blocks, with its own completeness); nothing is walked here",
        "acceptance_eligible": false, "release_proof": false,
    })
}

#[cfg(test)]
#[path = "outcome_tests.rs"]
mod tests;
