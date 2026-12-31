//! Display projection of the Task store for read-mostly clients.
//!
//! The index verifies every record once when it is first seen and afterwards
//! replays only records appended to a log it has already verified. It is never
//! an authorization input: approval, reflection and every effect read the
//! store strictly and re-verify artifacts themselves.

use crate::model::*;
use crate::store::{FileTaskStore, TaskFileStamp};

#[cfg(test)]
#[path = "index_tests.rs"]
mod tests;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const TASK_SUMMARY_SCHEMA: &str = "kagiroi.task.summary.v1";

/// Whether the projection matches the current record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordIntegrity {
    Verified,
    /// The current record failed verification. The snapshot, if any, is the
    /// last one that verified and must be presented as such.
    Unverifiable {
        error: &'static str,
        /// A newer writer's record, or one no recognized writer produces
        /// (#138 PR2-reader). A failure to read counts as corrupt.
        class: UnreadableClass,
        /// A fixed code, never record content.
        reason: String,
        last_verified_sequence: Option<u64>,
        /// The verified prefix of an unsupported record, if any.
        readable_sequence: Option<u64>,
    },
}

impl RecordIntegrity {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Verified => json!({"status": "verified"}),
            Self::Unverifiable {
                error,
                class,
                reason,
                last_verified_sequence,
                readable_sequence,
            } => json!({
                "status": "unverifiable", "error": error,
                "class": class.as_str(), "reason": reason,
                "last_verified_sequence": last_verified_sequence,
                "readable_sequence": readable_sequence,
                "snapshot_role": "last_verified_record",
            }),
        }
    }

    /// The class of a record that did not verify; `None` when it did.
    pub fn class(&self) -> Option<UnreadableClass> {
        match self {
            Self::Verified => None,
            Self::Unverifiable { class, .. } => Some(*class),
        }
    }
}

#[derive(Clone, Debug)]
pub struct IndexedTask {
    stamp: Option<TaskFileStamp>,
    bytes: Arc<Vec<u8>>,
    revision: Arc<()>,
    pub snapshot: Option<Arc<TaskSnapshotV1>>,
    pub integrity: RecordIntegrity,
}

impl IndexedTask {
    /// When the record last changed, by its log file; 0 when that is unknown.
    pub fn changed_at_unix_ms(&self) -> u64 {
        self.stamp.map_or(0, |stamp| stamp.log_changed_at_unix_ms())
    }
}

pub struct TaskIndex {
    store: FileTaskStore,
    entries: Arc<BTreeMap<String, IndexedTask>>,
    generation: u64,
    records_replayed: u64,
    identity: Arc<()>,
}

/// Cheap, owned cache references. Verification must run outside the caller's
/// index mutex; neither preparation nor publication reads or hashes records.
pub struct PreparedIndexRefresh {
    store: FileTaskStore,
    entries: Arc<BTreeMap<String, IndexedTask>>,
    generation: u64,
    identity: Arc<()>,
    only: Option<String>,
}

pub struct VerifiedIndexRefresh {
    updates: Vec<RefreshUpdate>,
    generation: u64,
    identity: Arc<()>,
}

struct RefreshUpdate {
    id: String,
    expected: Option<Arc<()>>,
    outcome: RefreshOutcome,
}

enum RefreshOutcome {
    Deferred,
    Unchanged,
    Remove,
    Unverifiable(TaskError, Option<TaskFileStamp>),
    Verified(crate::store::ProjectedRead),
}

impl PreparedIndexRefresh {
    pub fn verify(self) -> Result<VerifiedIndexRefresh, TaskError> {
        let ids = match &self.only {
            Some(id) => vec![id.clone()],
            None => self.store.task_ids()?,
        };
        let mut updates = Vec::new();
        if self.only.is_none() {
            for (id, previous) in self.entries.iter() {
                if ids.binary_search(id).is_err() {
                    updates.push(RefreshUpdate {
                        id: id.clone(),
                        expected: Some(previous.revision.clone()),
                        outcome: RefreshOutcome::Remove,
                    });
                }
            }
        }
        for id in ids {
            let previous = self.entries.get(&id);
            let outcome = self.verify_task(&id, previous);
            updates.push(RefreshUpdate {
                id,
                expected: previous.map(|entry| entry.revision.clone()),
                outcome,
            });
        }
        Ok(VerifiedIndexRefresh {
            updates,
            generation: self.generation,
            identity: self.identity,
        })
    }

    fn verify_task(&self, id: &str, previous: Option<&IndexedTask>) -> RefreshOutcome {
        let stamp = match self.store.task_stamp(id) {
            Ok(stamp) => stamp,
            // The Task directory itself is gone. A record file that is
            // missing inside it has a stamp, and the store's read below
            // tells a publication in progress (`Busy`) from a missing record
            // (corrupt), never waiting for either (#138 PR2-reader).
            Err(TaskError::NotFound) => return RefreshOutcome::Remove,
            Err(TaskError::Busy) => return RefreshOutcome::Deferred,
            Err(error) => return RefreshOutcome::Unverifiable(error, None),
        };
        if previous.is_some_and(|entry| entry.stamp == Some(stamp)) {
            return RefreshOutcome::Unchanged;
        }
        let verified =
            previous.and_then(|entry| Some((entry.bytes.as_slice(), entry.snapshot.as_deref()?)));
        match self.store.read_task_after(id, verified) {
            Ok(read) => RefreshOutcome::Verified(read),
            // A writer owns this Task. Retain the last projection without
            // waiting for its publication or labelling contention corruption.
            Err(TaskError::Busy)
                if previous.is_some_and(|entry| {
                    entry.integrity == RecordIntegrity::Verified
                        && entry.stamp.is_some_and(|old| {
                            self.store
                                .same_projected_record(id, old, stamp, &entry.bytes)
                                .unwrap_or(false)
                        })
                }) =>
            {
                RefreshOutcome::Unchanged
            }
            Err(TaskError::Busy) | Err(TaskError::NotFound) => RefreshOutcome::Deferred,
            Err(error) => RefreshOutcome::Unverifiable(error, Some(stamp)),
        }
    }
}

impl TaskIndex {
    pub fn new(store: FileTaskStore) -> Self {
        Self {
            store,
            entries: Arc::default(),
            generation: 0,
            records_replayed: 0,
            identity: Arc::new(()),
        }
    }

    /// Event records replayed and digest-checked by this index so far. An idle
    /// store leaves it unchanged; an append adds only the new records.
    pub fn records_replayed(&self) -> u64 {
        self.records_replayed
    }

    /// Increases whenever any projected Task changes, appears or disappears.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether `id`'s projection holds its record as the record is now: the
    /// stamp of the record's files, read without the record lock, is the one
    /// the projection was read at. False while a write made since is not in
    /// it: the refresh that would read the write met the record lock held (by
    /// a writer, or by a reader: `FileTaskStore::load` takes it exclusively)
    /// and kept the projection. A record marked unverifiable whose files
    /// cannot be stamped stays as marked; a Task the store does not hold is
    /// current while it is not projected.
    pub fn is_current(&self, id: &str) -> bool {
        match (self.entries.get(id), self.store.task_stamp(id)) {
            (Some(entry), Ok(stamp)) => entry.stamp == Some(stamp),
            (Some(entry), Err(_)) => entry.integrity.class().is_some(),
            (None, Err(TaskError::NotFound)) => true,
            (None, _) => false,
        }
    }

    pub fn get(&self, id: &str) -> Option<&IndexedTask> {
        self.entries.get(id)
    }

    pub fn tasks(&self) -> impl Iterator<Item = &IndexedTask> {
        self.entries.values()
    }

    /// The projected Tasks with their IDs, in ID order.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &IndexedTask)> {
        self.entries.iter().map(|(id, entry)| (id.as_str(), entry))
    }

    /// The immutable view at the current generation. A list can render it
    /// after releasing its mutex, even if a writer publishes the next view.
    pub fn snapshot_entries(&self) -> Arc<BTreeMap<String, IndexedTask>> {
        Arc::clone(&self.entries)
    }

    pub fn prepare_refresh(&self) -> PreparedIndexRefresh {
        PreparedIndexRefresh {
            store: self.store.clone(),
            entries: self.snapshot_entries(),
            generation: self.generation,
            identity: self.identity.clone(),
            only: None,
        }
    }

    pub fn prepare_task_refresh(&self, id: &str) -> Result<PreparedIndexRefresh, TaskError> {
        validate_task_id(id)?;
        let mut entries = BTreeMap::new();
        if let Some(entry) = self.entries.get(id) {
            entries.insert(id.to_string(), entry.clone());
        }
        Ok(PreparedIndexRefresh {
            store: self.store.clone(),
            entries: Arc::new(entries),
            generation: self.generation,
            identity: self.identity.clone(),
            only: Some(id.to_string()),
        })
    }

    /// Publish only against the cache identity used to verify. A concurrent
    /// newer publication, corruption report or removal wins over stale work.
    pub fn publish_refresh(&mut self, verified: VerifiedIndexRefresh) -> bool {
        self.publish_batch(verified, false).0
    }

    /// True when every observation made by this refresh could be published.
    /// In particular a busy first read is distinct from an unchanged record.
    pub fn publish_current_refresh(&mut self, verified: VerifiedIndexRefresh) -> bool {
        self.publish_batch(verified, true).1
    }

    fn publish_batch(
        &mut self,
        verified: VerifiedIndexRefresh,
        require_current: bool,
    ) -> (bool, bool) {
        if !Arc::ptr_eq(&self.identity, &verified.identity) {
            return (false, false);
        }
        // An initially absent entry has no revision token. Conservatively
        // reject it if anything changed meanwhile, avoiding absent/present/
        // absent ABA without an unbounded tombstone map. Use the generation
        // before this batch so its independent new entries can all publish.
        let absence_current = self.generation == verified.generation;
        let mut changed = false;
        let mut complete = true;
        for update in verified.updates {
            let current = match (self.entries.get(&update.id), update.expected.as_ref()) {
                (Some(entry), Some(expected)) => Arc::ptr_eq(&entry.revision, expected),
                (None, None) => absence_current,
                _ => false,
            };
            if !current {
                complete &= require_current && self.is_current(&update.id);
                continue;
            }
            match update.outcome {
                RefreshOutcome::Unchanged => {}
                RefreshOutcome::Deferred => complete = false,
                RefreshOutcome::Remove => {
                    if update.expected.is_some() {
                        Arc::make_mut(&mut self.entries).remove(&update.id);
                        self.generation += 1;
                        changed = true;
                    }
                }
                RefreshOutcome::Unverifiable(error, stamp) => {
                    changed |= self.mark_unverifiable(&update.id, error, stamp);
                }
                RefreshOutcome::Verified(read) => {
                    self.records_replayed += read.records_replayed;
                    Arc::make_mut(&mut self.entries).insert(
                        update.id,
                        IndexedTask {
                            stamp: Some(read.stamp),
                            bytes: Arc::new(read.bytes),
                            revision: Arc::new(()),
                            snapshot: Some(Arc::new(read.snapshot)),
                            integrity: RecordIntegrity::Verified,
                        },
                    );
                    self.generation += 1;
                    changed = true;
                }
            }
        }
        (changed, complete)
    }

    /// Convenience for unshared callers. Owners of an external index mutex
    /// must prepare, unlock, verify, then publish under a new short guard.
    pub fn refresh(&mut self) -> Result<bool, TaskError> {
        let verified = self.prepare_refresh().verify()?;
        Ok(self.publish_refresh(verified))
    }

    #[cfg(test)]
    pub(crate) fn refresh_task(&mut self, id: &str) -> Result<bool, TaskError> {
        let verified = self.prepare_task_refresh(id)?.verify()?;
        Ok(self.publish_refresh(verified))
    }

    fn mark_unverifiable(
        &mut self,
        id: &str,
        error: TaskError,
        stamp: Option<TaskFileStamp>,
    ) -> bool {
        // Store read paths give a record fault a fixed reason (#138
        // PR2-reader); any other failure is named by its code.
        let (reason, readable_sequence) = match &error {
            TaskError::Unsupported {
                reason,
                readable_sequence,
            } => (reason.to_string(), *readable_sequence),
            TaskError::Corrupt(reason) => (reason.clone(), None),
            other => (other.code().to_string(), None),
        };
        let class = error.unreadable_class().unwrap_or(UnreadableClass::Corrupt);
        let integrity = |snapshot: &Option<Arc<TaskSnapshotV1>>| RecordIntegrity::Unverifiable {
            error: error.code(),
            class,
            reason: reason.clone(),
            last_verified_sequence: snapshot.as_ref().map(|s| s.sequence),
            readable_sequence,
        };
        if let Some(entry) = self.entries.get(id)
            && entry.stamp == stamp
            && entry.integrity == integrity(&entry.snapshot)
        {
            return false;
        }
        let entries = Arc::make_mut(&mut self.entries);
        match entries.get_mut(id) {
            Some(entry) => {
                entry.integrity = integrity(&entry.snapshot);
                // Retried only after the files change again.
                entry.stamp = stamp;
                entry.revision = Arc::new(());
            }
            None => {
                entries.insert(
                    id.to_string(),
                    IndexedTask {
                        stamp,
                        bytes: Arc::new(Vec::new()),
                        revision: Arc::new(()),
                        snapshot: None,
                        integrity: integrity(&None),
                    },
                );
            }
        }
        self.generation += 1;
        true
    }
}

/// A list entry: enough for boards, monitors and inboxes to render progress
/// without fetching each Task. Full events stay behind `/tasks/{id}`.
pub fn task_summary(task: &TaskSnapshotV1, integrity: &RecordIntegrity) -> Value {
    let mut steps: Vec<Value> = Vec::new();
    let mut position: BTreeMap<&str, usize> = BTreeMap::new();
    for event in &task.events {
        match &event.payload {
            TaskEventV1::StepStarted { step } => {
                let index = *position.entry(step.as_str()).or_insert_with(|| {
                    steps.push(json!({"step": step, "started_sequence": null, "receipts": []}));
                    steps.len() - 1
                });
                steps[index]["started_sequence"] = json!(event.sequence);
            }
            TaskEventV1::ToolCompleted { step, receipt } => {
                let index = *position.entry(step.as_str()).or_insert_with(|| {
                    steps.push(json!({"step": step, "started_sequence": null, "receipts": []}));
                    steps.len() - 1
                });
                if let Some(list) = steps[index]["receipts"].as_array_mut() {
                    list.push(json!({
                        "outcome": receipt.get("outcome"), "exit_code": receipt.get("exit_code"),
                        "elapsed_ms": receipt.get("elapsed_ms"), "child_reaped": receipt.get("child_reaped"),
                    }));
                }
            }
            _ => {}
        }
    }
    let last = task.events.last();
    let request = &task.request;
    let mut summary = json!({
        "projection": TASK_SUMMARY_SCHEMA,
        "task_id": task.task_id, "state": task.state, "sequence": task.sequence,
        "cancel_requested": task.cancel_requested, "active_step": task.active_step,
        "steps_started": task.steps_started, "verification_passed": task.verification_passed,
        "terminal_reason": task.terminal_reason,
        "request": {
            "intent": request.intent, "service": request.service, "source": request.source,
            "budget": request.budget, "work": work_summary(&request.work),
        },
        "changed_paths": reviewed_paths(task),
        "step_log": steps,
        "last_event": last.map(|e| json!({"sequence": e.sequence, "type": e.payload.kind()})),
        "record_integrity": integrity.to_json(),
        "acceptance_eligible": false, "release_proof": false,
    });
    // External resident Tasks (#444): their resident state, without inputs,
    // connection IDs or presence records. Other Tasks' summaries are as before.
    if let Some(external) = &task.external {
        summary["external"] = crate::resident::projection(external);
        // The one input a list shows: what residents proposed as the next
        // work, for the owner to read beside the Tasks it could become.
        summary["proposals"] = json!(crate::resident::proposals(task));
        summary["from_proposal"] = json!(crate::resident::proposal_of(&request.request_id));
    }
    summary
}

/// Paths a unified diff touches, in order, for display. Accepts both git
/// headers and plain `---`/`+++` headers; the runner's scope checks do not
/// depend on this.
fn changed_paths(diff: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for line in diff.lines() {
        let path = if let Some(rest) = line.strip_prefix("diff --git a/") {
            rest.split_once(" b/").map(|(_, path)| path)
        } else if let Some(path) = line.strip_prefix("+++ b/") {
            Some(path)
        } else {
            line.strip_prefix("--- a/")
        };
        if let Some(path) = path.map(str::trim_end) {
            if !path.is_empty() && !paths.iter().any(|seen| seen == path) {
                paths.push(path.to_string());
            }
        }
    }
    paths
}

/// The request's work without the supplied diff.
fn work_summary(work: &TaskWorkV1) -> Value {
    match work {
        TaskWorkV1::ExplicitPatch {
            allowed_paths,
            verification,
            expected_failure_exit,
            ..
        } => json!({
            "kind": "explicit_patch", "allowed_paths": allowed_paths,
            "verification": verification, "expected_failure_exit": expected_failure_exit,
        }),
        TaskWorkV1::Agent {
            adapter,
            profile,
            path_scope,
            model,
        } => json!({
            "kind": "agent", "adapter": adapter, "profile": profile, "path_scope": path_scope,
            "model": model,
        }),
        TaskWorkV1::GuestBuild { input } => json!({ "kind": "guest_build", "input": input }),
        TaskWorkV1::ExternalResident {
            profile,
            path_scope,
            read_scope,
            execute_profiles,
            base_tree_visible_to_execute,
            max_candidates,
            expires_at_unix_ms,
            follows,
        } => json!({
            "kind": "external_resident", "profile": profile, "path_scope": path_scope,
            "read_scope": read_scope, "execute_profiles": execute_profiles,
            "base_tree_visible_to_execute": base_tree_visible_to_execute,
            "max_candidates": max_candidates, "expires_at_unix_ms": expires_at_unix_ms,
            "follows": follows,
        }),
    }
}

/// Paths of the change: the reviewed paths once a review exists, otherwise
/// the supplied diff's paths (an agent's change has none before its review).
fn reviewed_paths(task: &TaskSnapshotV1) -> Vec<String> {
    let reviewed = task
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => {
                review.get("changed_paths").and_then(|paths| {
                    paths.as_array().map(|list| {
                        list.iter()
                            .filter_map(|p| p.as_str().map(str::to_string))
                            .collect()
                    })
                })
            }
            _ => None,
        });
    reviewed.unwrap_or_else(|| {
        task.request
            .proposal_diff()
            .map(changed_paths)
            .unwrap_or_default()
    })
}
