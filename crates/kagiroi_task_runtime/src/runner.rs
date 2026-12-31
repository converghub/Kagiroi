//! One runner for the shared Task log. All effects remain local diagnostics.
use crate::domain::{self, regular, rejected, write_new};
use crate::maintenance_budget::MaintenanceBudget;
use crate::{
    ArtifactRefV1, FileTaskStore, TaskError, TaskEventV1, TaskSnapshotV1, TaskState, TaskWorkV1,
    VerificationProfileV1, sha256,
};

#[path = "candidate_snapshot.rs"]
mod candidate_snapshot;
#[path = "canonical_verify.rs"]
mod canonical_verify;

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const MAX_ARTIFACT: u64 = 16 * 1024 * 1024;
/// How long a run waits for its own record while a reader holds its lock.
const OWN_RECORD_WAIT: Duration = Duration::from_secs(2);
/// Task-private file mirroring a running step's stdout (display only).
pub fn live_file(step: &str) -> String {
    format!("{step}.live")
}

/// The tail of the running step's mirrored stdout, for display. It is not a
/// recorded artifact and carries no verification; it disappears when the step
/// is recorded.
pub fn live_output(store: &FileTaskStore, snapshot: &TaskSnapshotV1, max: u64) -> Value {
    let Some(step) = snapshot.active_step.as_deref() else {
        return json!({"step": null});
    };
    let Ok(dir) = store.task_dir(&snapshot.task_id) else {
        return json!({"step": step, "available": false});
    };
    let path = dir.join(live_file(step));
    let read = || -> std::io::Result<(u64, Vec<u8>)> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let length = file.metadata()?.len();
        file.seek(SeekFrom::Start(length.saturating_sub(max)))?;
        let mut bytes = Vec::new();
        file.take(max).read_to_end(&mut bytes)?;
        Ok((length, bytes))
    };
    match read() {
        Ok((length, bytes)) => json!({
            "step": step, "available": true, "bytes_total": length,
            "tail": String::from_utf8_lossy(&bytes),
            "role": "unrecorded_live_output", "verification": "none",
        }),
        Err(_) => json!({"step": step, "available": false}),
    }
}

/// Git steps of one approved reflection (read-tree, apply, write-tree,
/// commit-tree, update-ref, verify). Approval requires this much step budget.
pub const REFLECTION_STEPS: u32 = 6;

fn append(
    store: &FileTaskStore,
    id: &str,
    event: TaskEventV1,
) -> Result<TaskSnapshotV1, TaskError> {
    // The runner's own events take the current sequence under the record
    // lock: no separate load, and no conflict to reread (#239 P8c-1).
    store.append_current(id, event)
}

pub(crate) fn save(dir: &Path, name: &str, bytes: &[u8]) -> Result<ArtifactRefV1, TaskError> {
    if bytes.len() as u64 > MAX_ARTIFACT {
        return Err(rejected("artifact_size_exceeded"));
    }
    write_new(&dir.join(name), bytes)?;
    Ok(ArtifactRefV1 {
        name: name.into(),
        sha256: sha256(bytes),
        bytes: bytes.len() as u64,
    })
}

struct Run<'a> {
    store: &'a FileTaskStore,
    id: &'a str,
    dir: PathBuf,
    deadline: Instant,
    output_remaining: u64,
    /// Last strict answer to "cancelled?" and the record stamp it was read at.
    /// A cancellation appends to the record, which changes the stamp.
    cancel_seen: std::cell::Cell<Option<(crate::store::TaskFileStamp, bool)>>,
    /// The admission this run started under and what its own roots held at
    /// each phase (#148); recorded in the review.
    storage: StorageLog,
    start_stop: Option<Arc<AtomicBool>>,
    start_stopped: bool,
    start_record_busy: bool,
    /// `RunnerConfig::lane_cargo_bin` of the dispatch (#195).
    lane_cargo_bin: Option<PathBuf>,
    gate_reuse: Option<crate::verification_reuse_request::GateReuseConfig>,
    /// `RunnerConfig::gate_target_seed` of the dispatch (#239 P4).
    gate_target_seed: Option<crate::gate_seed::GateSeedConfig>,
    /// A resident's verification (#452): its own events stay in this journal
    /// instead of the Task record, whose v4 reducer takes resident events
    /// only. None for every other run.
    local: Option<LocalJournal<'a>>,
    resident_lane_home: Option<PathBuf>,
}

/// What a resident's verification keeps of its own run (#452). Its steps
/// count against the Task's step budget per run, not across the Task; the
/// stop its record asks for (the Task's end, a cancel of the operation) ends
/// it like a cancellation; the change it prepared is fixed in the Task record
/// by `on_change` (with the proposal diff's digest) before anything verifies
/// it.
pub(crate) struct LocalJournal<'a> {
    entries: std::cell::RefCell<Vec<Value>>,
    steps: std::cell::Cell<u32>,
    max_steps: u32,
    stop: Box<dyn Fn() -> bool + 'a>,
    on_change: std::cell::RefCell<Option<Box<dyn FnOnce(&str) -> Result<(), TaskError> + 'a>>>,
    /// The canonical profile's run (#452): its lane is this run's own, and
    /// its home in the Task's directory.
    lane: Option<LaneRun>,
    /// What became of that lane: its home, its frozen record and its
    /// retirement, whatever the verification's result.
    lane_end: std::cell::RefCell<Option<Value>>,
}

pub(crate) use canonical_verify::resident_lane::LaneRun;

impl LocalJournal<'_> {
    fn record(
        &self,
        store: &FileTaskStore,
        id: &str,
        event: TaskEventV1,
    ) -> Result<TaskSnapshotV1, TaskError> {
        match &event {
            TaskEventV1::StepStarted { .. } => {
                let next = self.steps.get().saturating_add(1);
                if next > self.max_steps {
                    return Err(TaskError::BudgetExceeded("step count".into()));
                }
                self.steps.set(next);
            }
            TaskEventV1::FileMutationPrepared { patch_sha256 } => {
                if let Some(fix) = self.on_change.borrow_mut().take() {
                    fix(patch_sha256)?;
                }
            }
            _ => {}
        }
        self.entries
            .borrow_mut()
            .push(serde_json::to_value(&event).unwrap_or(Value::Null));
        store.load(id)
    }
}

/// The ledger's kind for a shared dependency area this run builds (#195).
const BUILT_AREA: &str = "dependency_area_build";

/// What a build of the shared dependency area `area` will write (its
/// projection), held as the run's area before anything is written (#195):
/// registered under the area's path, which does not exist yet, against the
/// filesystem of the areas root it will be made in (the builder's verified
/// root, `area`'s parent). The ledger extends the reservation by what the
/// run then outgrows, or answers `Exceeded`, which refuses the build; a root
/// whose filesystem cannot be looked up refuses it too
/// (`storage_projection_volume_unknown`). After the build the area's measured
/// size, recorded under the same kind and path, replaces the projection.
pub(crate) fn reserve_area_build(
    store: &FileTaskStore,
    lease: &crate::reservation::Lease,
    budget: &crate::storage::StorageBudget,
    area: &Path,
    projection: &crate::deps::Projection,
) -> Result<(), TaskError> {
    let root = area
        .parent()
        .ok_or_else(|| rejected("storage_projection_volume_unknown"))?;
    let projected = crate::storage::Usage {
        allocated_bytes: projection.allocated_bytes,
        logical_bytes: projection.logical_bytes,
        owned_bytes: 0,
        entries: projection.entries,
        // A projection, not a walk.
        complete: false,
        clone_aware: false,
    };
    match crate::reservation::record_projected_growth(
        store,
        lease,
        crate::reservation::Phase::Active,
        BUILT_AREA,
        area,
        root,
        &projected,
        budget,
    ) {
        Ok(crate::reservation::Growth::Exceeded(_)) => {
            Err(rejected("storage_reservation_exceeded"))
        }
        Ok(_) => Ok(()),
        Err(TaskError::Rejected(reason)) if reason == "storage_projection_volume_unknown" => {
            Err(rejected(reason))
        }
        Err(error) => Err(rejected(format!(
            "dependency_area_reservation_unrecorded:{}",
            error.code()
        ))),
    }
}

#[derive(Default)]
struct StorageLog {
    admission: Value,
    observations: Vec<Value>,
    /// The closeout made before the review (#148 stage 1).
    closeout: Value,
    /// This run's reservation in the store's ledger and what the ledger
    /// answered at each phase (#160 E10).
    lease: Option<crate::reservation::Lease>,
    budget: crate::storage::StorageBudget,
    reservation: Vec<Value>,
    /// Areas of the xtask origin store this run holds (#195 PR2c): the origin
    /// it published, the staging its failed publication left, the origin it
    /// pins while its placement exists, and the clone it placed in its lane.
    /// They are counted at their logical size: their blocks are shared with a
    /// clone, and the removal of either side makes them the other's own. A
    /// pinned origin is also the publishing run's area while both run: the
    /// ledger then holds it twice, which only makes admission stricter.
    areas: Vec<(&'static str, PathBuf)>,
    /// The shared dependency area this run built (#195), measured with its
    /// own roots so the ledger holds its bytes as this run's growth.
    built_area: Option<PathBuf>,
    /// How this run takes host RAM for its heavy stages, and how many
    /// entries it took in the host ledger (#195).
    host_ram: crate::host_ram::HostRamConfig,
    host_ram_stages: u32,
}

impl Run<'_> {
    /// Records what the Task's state directory and, once it exists, its lane
    /// hold at this phase, and tells the ledger, which registers an area the
    /// first time it sees it. A run that has outgrown its reservation where
    /// the difference cannot be added stops here.
    fn observe(&mut self, phase: &str, lane: Option<&Path>) -> Result<(), TaskError> {
        let dir = self.dir.clone();
        let areas = self.storage.areas.clone();
        let built_area = self.storage.built_area.clone();
        let mut roots: Vec<(&str, &Path)> = vec![("task_state", dir.as_path())];
        if let Some(lane) = lane {
            roots.push(("task_lane", lane));
        }
        if let Some(area) = &built_area {
            roots.push((BUILT_AREA, area));
        }
        for (kind, path) in &areas {
            roots.push((kind, path.as_path()));
        }
        let (observed, mut measured) = crate::storage::observe_measured(phase, &roots);
        for (kind, _, usage) in &mut measured {
            if areas.iter().any(|(area, _)| area == kind) {
                usage.owned_bytes = usage.logical_bytes;
                usage.clone_aware = true;
            }
        }
        self.storage.observations.push(observed);
        let Some(lease) = self.storage.lease.clone() else {
            return Ok(());
        };
        let ledger_phase = if phase == "review" {
            crate::reservation::Phase::Closing
        } else {
            crate::reservation::Phase::Active
        };
        match crate::reservation::record_growth(
            self.store,
            &lease,
            ledger_phase,
            &measured,
            &self.storage.budget,
        ) {
            Ok(crate::reservation::Growth::Exceeded(mut record)) => {
                record["phase_observed"] = json!(phase);
                self.storage.reservation.push(record);
                Err(rejected("storage_reservation_exceeded"))
            }
            Ok(growth) => {
                let mut record = growth.record().clone();
                record["phase_observed"] = json!(phase);
                record["extended"] =
                    json!(matches!(growth, crate::reservation::Growth::Extended(_)));
                self.storage.reservation.push(record);
                Ok(())
            }
            // No answer was reached (the ledger could not be locked or read),
            // or a run within its reservation could not record its numbers.
            // The ledger keeps the last recorded numbers, which leave more of
            // the reservation outstanding, never less. A run found past its
            // reservation never arrives here: `record_growth` answers
            // `Exceeded` whether or not it could write that down.
            Err(error) => {
                self.storage.reservation.push(json!({
                    "phase_observed": phase, "recorded": false, "reason": error.code(),
                }));
                Ok(())
            }
        }
    }

    /// Before a shared dependency area is built (#195): what the build will
    /// write is held as this run's area, by [`reserve_area_build`]. A run
    /// past its reservation, or whose ledger cannot record it, builds
    /// nothing.
    fn reserve_area_build(
        &self,
        area: &Path,
        projection: &crate::deps::Projection,
    ) -> Result<(), TaskError> {
        let Some(lease) = &self.storage.lease else {
            return Ok(());
        };
        reserve_area_build(self.store, lease, &self.storage.budget, area, projection)
    }

    /// The run's own read of its record. `load_bounded` never waits for the
    /// record lock, which suits the maintenance worker. Here the caller is the
    /// run itself: a reader projecting this Task for display holds that lock
    /// for a moment, and must not turn a verified run into a failed one. The
    /// read is tried again for a bounded time and is `Busy` only after it.
    pub(crate) fn load_own(&self, budget: &MaintenanceBudget) -> Result<TaskSnapshotV1, TaskError> {
        let until = Instant::now() + OWN_RECORD_WAIT;
        loop {
            match self.store.load_bounded(self.id, budget) {
                Err(TaskError::Busy) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => return other,
            }
        }
    }

    /// As [`Self::load_own`] for the closeout: a record that stays busy holds
    /// the scratch for the sweep (`None`) instead of failing the Task.
    fn load_for_closeout(
        &mut self,
        budget: &MaintenanceBudget,
    ) -> Result<Option<TaskSnapshotV1>, TaskError> {
        match self.load_own(budget) {
            Err(TaskError::Busy) => {
                self.storage.closeout = crate::closeout::held(&self.dir, "task_record_busy");
                Ok(None)
            }
            other => other.map(Some),
        }
    }

    /// Reclaims this run's scratch once its record is complete: every artifact
    /// the record refers to, and those the review is about to add, is checked
    /// first (#148 stage 1).
    fn close_out(&mut self, review_artifacts: &[Value]) -> Result<(), TaskError> {
        let budget = self.maintenance_budget();
        let Some(snapshot) = self.load_for_closeout(&budget)? else {
            return Ok(());
        };
        let mut kept = artifact_refs(&snapshot)?;
        for item in review_artifacts {
            match serde_json::from_value::<ArtifactRefV1>(item.clone()) {
                Ok(item) => kept.push(item),
                Err(_) => {
                    self.storage.closeout = json!({
                        "schema": crate::closeout::SCHEMA, "status": "held",
                        "reason": "artifact_reference_unreadable",
                        "held_areas": crate::closeout::present(&self.dir),
                    });
                    return Ok(());
                }
            }
        }
        self.storage.closeout = if let Some(reason) =
            canonical_verify::maintenance_hold_bounded(&self.dir, &snapshot, &budget)
        {
            crate::closeout::held(&self.dir, &reason)
        } else if let Some(reason) = canonical_verify::sweep_work_hold(&self.dir) {
            // #160 E11a §29.5 (L4): the run's own closeout checks the lane
            // retirement's work too, before any scratch goes; it does not rely
            // on the order of the run and its retirement.
            crate::closeout::held(&self.dir, reason)
        } else {
            let Some(latest) = self.load_for_closeout(&budget)? else {
                return Ok(());
            };
            if latest != snapshot {
                return Err(rejected("maintenance_snapshot_changed"));
            }
            crate::closeout::reclaim_task_bounded(&self.dir, &latest, &kept, &budget)
        };
        Ok(())
    }

    fn storage_record(&self, budget: &crate::storage::StorageBudget) -> Value {
        json!({
            "schema": crate::storage::SCHEMA, "budget": budget.record(),
            "admission": self.storage.admission, "observations": self.storage.observations,
            "reservation": self.storage.reservation,
            "closeout": self.storage.closeout,
            "accounting": "one walk per root per phase; allocated_bytes counts APFS clones' shared extents once per path, owned_bytes leaves them out; between-phase peaks are not observed",
        })
    }
}

impl Run<'_> {
    fn new<'a>(
        store: &'a FileTaskStore,
        id: &'a str,
        dir: PathBuf,
        deadline: Instant,
        output_remaining: u64,
    ) -> Run<'a> {
        Run {
            store,
            id,
            dir,
            deadline,
            output_remaining,
            cancel_seen: std::cell::Cell::new(None),
            storage: StorageLog::default(),
            start_stop: None,
            start_stopped: false,
            start_record_busy: false,
            lane_cargo_bin: None,
            gate_reuse: None,
            gate_target_seed: None,
            local: None,
            resident_lane_home: None,
        }
    }

    fn maintenance_budget(&self) -> MaintenanceBudget {
        MaintenanceBudget::new(
            Default::default(),
            self.start_stop
                .clone()
                .unwrap_or_else(|| Arc::new(AtomicBool::new(false))),
        )
    }

    fn check_start(&mut self) -> Result<(), TaskError> {
        if self
            .start_stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::SeqCst))
        {
            self.start_stopped = true;
            return Err(rejected("task_dispatch_shutdown"));
        }
        Ok(())
    }

    /// The first durable execution intent. Only Busy from this admission is
    /// provably unpublished: append returns it for lock contention or exhausted
    /// sequence conflicts, never after writing an event. All other errors may
    /// have published an intent, and must retain the normal failure closeout.
    fn admit(&mut self) -> Result<(), TaskError> {
        self.check_start()?;
        match self.record_event(TaskEventV1::TaskAdmitted) {
            Err(TaskError::Busy) => {
                self.start_record_busy = true;
                Err(TaskError::Busy)
            }
            result => result.map(|_| ()),
        }
    }

    /// Appends one of this run's own events at the current sequence. When the
    /// store bound the record's file stamp to the verified readback, the
    /// cancellation answer of that readback is remembered for that stamp
    /// (#239 P8c-1): the next [`Self::cancelled`] poll then needs no strict
    /// replay unless another writer changed the record since. Without a
    /// bound stamp the cached answer is left as it was, and an unchanged old
    /// stamp cannot match the changed record, so the poll stays strict.
    fn record_event(&self, event: TaskEventV1) -> Result<TaskSnapshotV1, TaskError> {
        if let Some(local) = &self.local {
            let observation = local.record(self.store, self.id, event)?;
            if let (Some(home), Some(lane)) = (&self.resident_lane_home, &local.lane) {
                canonical_verify::resident_lane::checkpoint(self, home, lane)?;
            }
            return Ok(observation);
        }
        let appended = self.store.append_current_observed(self.id, event)?;
        if let Some(stamp) = appended.stamp {
            let snapshot = &appended.snapshot;
            self.cancel_seen.set(Some((
                stamp,
                snapshot.cancel_requested || snapshot.state == TaskState::Cancelled,
            )));
        }
        Ok(appended.snapshot)
    }

    /// Polled while a child runs. Shutdown takes precedence over a cached record
    /// answer. The record is replayed strictly only when its files changed since
    /// the last answer; an unreadable record is cancelled.
    fn cancelled(&self) -> bool {
        if self
            .start_stop
            .as_ref()
            .is_some_and(|stop| stop.load(Ordering::SeqCst))
        {
            return true;
        }
        if let Some(local) = &self.local {
            return (local.stop)();
        }
        let stamp = self.store.task_stamp(self.id).ok();
        if let (Some(stamp), Some((seen, answer))) = (stamp, self.cancel_seen.get()) {
            if stamp == seen {
                return answer;
            }
        }
        let answer = self
            .store
            .load(self.id)
            .map(|s| s.cancel_requested || s.state == TaskState::Cancelled)
            .unwrap_or(true);
        if let Some(stamp) = stamp {
            self.cancel_seen.set(Some((stamp, answer)));
        }
        answer
    }

    fn check_active(&self) -> Result<(), TaskError> {
        if self.cancelled() {
            return Err(rejected("task_cancel_requested"));
        }
        if Instant::now() >= self.deadline {
            return Err(rejected("task_deadline_exceeded"));
        }
        Ok(())
    }

    fn step(
        &mut self,
        step: &str,
        command: Command,
        domain: &str,
    ) -> Result<domain::CommandReceipt, TaskError> {
        self.step_with_artifacts(step, command, domain, |_| Ok(Vec::new()))
    }

    /// Finish mandatory artifact capture within the existing step intent.
    /// ToolCompleted is allowed after cancellation; a new StepStarted is not.
    /// A capture/save/append failure deliberately leaves the intent pending so
    /// failure closeout and restart cannot discard its original output.
    fn step_with_artifacts(
        &mut self,
        step: &str,
        command: Command,
        domain: &str,
        collect: impl FnOnce(&domain::CommandReceipt) -> Result<Vec<ArtifactRefV1>, TaskError>,
    ) -> Result<domain::CommandReceipt, TaskError> {
        self.step_observe(step, command, domain, false, collect)
    }

    /// Only immutable, stable-read observations may be captured while cleanup
    /// is unknown. This does not close the child, change quarantine or allow
    /// retirement. Canonical broker admission uses it to retain held grants.
    fn step_with_unknown_observation(
        &mut self,
        step: &str,
        command: Command,
        domain: &str,
        collect: impl FnOnce(&domain::CommandReceipt) -> Result<Vec<ArtifactRefV1>, TaskError>,
    ) -> Result<domain::CommandReceipt, TaskError> {
        self.step_observe(step, command, domain, true, collect)
    }

    fn step_observe(
        &mut self,
        step: &str,
        command: Command,
        domain: &str,
        capture_unconfirmed: bool,
        collect: impl FnOnce(&domain::CommandReceipt) -> Result<Vec<ArtifactRefV1>, TaskError>,
    ) -> Result<domain::CommandReceipt, TaskError> {
        self.check_active()?;
        self.record_event(TaskEventV1::StepStarted { step: step.into() })?;
        // Long steps (the agent) mirror their stdout for a live view while
        // they run; the mirror is removed once the step is recorded.
        let live = (step == "agent").then(|| self.dir.join(live_file(step)));
        let result = domain::execute_with_live(
            command,
            self.deadline,
            self.output_remaining,
            || self.cancelled(),
            domain,
            live.as_deref(),
        );
        if let Some(path) = &live {
            let _ = fs::remove_file(path);
        }
        match result {
            Ok(receipt) => {
                self.output_remaining = self
                    .output_remaining
                    .saturating_sub(receipt.output_bytes_observed);
                let mut refs = vec![
                    save(&self.dir, &format!("{step}.stdout"), &receipt.stdout)?,
                    save(&self.dir, &format!("{step}.stderr"), &receipt.stderr)?,
                ];
                // Unknown children may still be writing. Keep their original
                // files and preserve the existing quarantine path unchanged.
                if receipt.child_reaped || capture_unconfirmed {
                    refs.extend(collect(&receipt)?);
                }
                let mut value =
                    serde_json::to_value(&receipt).map_err(|e| rejected(e.to_string()))?;
                value["artifacts"] = json!(refs);
                self.record_event(TaskEventV1::ToolCompleted {
                    step: step.into(),
                    receipt: value,
                })?;
                if !receipt.child_reaped {
                    self.record_event(TaskEventV1::TaskQuarantined {
                        reason: "supervisor_cleanup_unknown".into(),
                    })?;
                    return Err(rejected("supervisor_cleanup_unknown"));
                }
                if self.cancelled() {
                    return Err(rejected("task_cancel_requested"));
                }
                if receipt.outcome != "exited" {
                    return Err(rejected(match &receipt.output_failure {
                        Some(cause) => format!("{}:{cause}", receipt.outcome),
                        None => receipt.outcome,
                    }));
                }
                Ok(receipt)
            }
            Err(error) => {
                // Missing termination evidence retains the intent for quarantine.
                // A spawn/wait/supervisor error must not fabricate child cleanup.
                Err(error)
            }
        }
    }

    fn git(&mut self, step: &str, cwd: &Path, args: &[&str]) -> Result<Vec<u8>, TaskError> {
        self.git_env(step, cwd, args, &[])
    }

    fn git_env(
        &mut self,
        step: &str,
        cwd: &Path,
        args: &[&str],
        envs: &[(&str, &str)],
    ) -> Result<Vec<u8>, TaskError> {
        let mut command = domain::git_command(cwd, args);
        for (key, value) in envs {
            command.env(key, value);
        }
        let receipt = self.step(step, command, "host-trusted-git-diagnostic")?;
        if receipt.exit_code != Some(0) {
            return Err(rejected(format!("{step}_failed")));
        }
        Ok(receipt.stdout)
    }
}

/// Host configuration a run may need beyond its request.
#[derive(Clone, Debug, Default)]
pub struct RunnerConfig {
    /// Where the canonical profile creates its Task-owned lanes (the
    /// parallel workspace helper's `--root`). Unset: that profile stops
    /// before any effect.
    pub task_lanes_root: Option<PathBuf>,
    /// Host-selected fixed disk images for consultation and recovery.
    pub consult_storage_root: Option<PathBuf>,
    /// The finite budget a run is admitted against before it creates its
    /// large areas (#148).
    pub storage: crate::storage::StorageBudget,
    /// How much of failed runs' scratch is kept for diagnosis (#148).
    pub failed_retention: crate::closeout::FailureRetention,
    /// Where the Claude adapter's installation comes from: the pinned one,
    /// verified before every run, unless a fixed stand-in is configured (#180).
    pub claude: crate::claude::InstallSource,
    /// A host setting (#195), never derived from a Task request: the
    /// directory the canonical profile's lane commands find `cargo` in, put
    /// first on their `PATH`. Unset: `$HOME/.cargo/bin`, the account's Rustup
    /// proxies when `HOME` is the account's (the production runner). Set, it
    /// must be exactly the account's own `<account home>/.cargo/bin`, the home
    /// read from the user database (`canonical::account_cargo_bin`, checked
    /// before every lane command starts): the lane broker identifies the
    /// toolchain only through that proxy. A runner whose `HOME` is a state
    /// directory of its own (a measurement that keeps every Kagiroi state
    /// under its run root) sets it; its lane commands keep that `HOME`, so
    /// the cycle reads the same Kagiroi state as the runner.
    pub lane_cargo_bin: Option<PathBuf>,
    /// The host RAM the canonical profile's heavy stages take from the host
    /// ledger every runner and session on the host shares (#195).
    pub host_ram: crate::host_ram::HostRamConfig,
    /// How many heavy runs a host's dispatcher holds side by side. The host
    /// server sizes it to its Mac; the default is one at a time.
    pub run_limits: crate::host_ram::RunLimits,
    /// Explicit isolated diagnostic evaluation only. None keeps result reuse
    /// disabled; candidate data and ambient environment cannot enable it.
    pub gate_reuse: Option<crate::verification_reuse_request::GateReuseConfig>,
    /// #239 P4: explicit isolated evaluation only. None keeps every lane
    /// without a gate target seed (the canonical default); candidate data
    /// and ambient environment cannot enable it.
    pub gate_target_seed: Option<crate::gate_seed::GateSeedConfig>,
    /// A stand-in for a resident `execute`'s `cargo test` (#446): host tests
    /// of server generations run a controllable child instead. Only a host's
    /// own configuration sets it (the server binary has no option for it);
    /// a request, a resident or the environment never does. None: the real
    /// run.
    pub resident_execute_stand_in: Option<ResidentExecuteStandIn>,
    /// When the server generation these runs start in ends (#446, contract
    /// 10): a resident `execute` starts only when its allowance and the 60 s
    /// margin fit before it; one carried over from an earlier generation
    /// otherwise waits, unrecorded, for a generation with enough time. None:
    /// no generation bounds the runs (runtime-only callers and tests).
    pub generation_ends_at_unix_ms: Option<u64>,
}

/// What a resident `execute` runs instead of `cargo test` when a host sets
/// [`RunnerConfig::resident_execute_stand_in`]: `/bin/sh -c <script>` in the
/// materialized candidate, under the same process-tree supervisor, deadline,
/// stop observer and record as the real run. A validate and a boot check
/// take their verdict from it too: exit 0 passes, and exit 75 of a validate
/// says that only the boot check remains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidentExecuteStandIn {
    pub script: String,
}

/// The roots a run's large areas live on: the store (Task state, copies,
/// build output), for an agent Task the shared dependency areas root (the
/// run may build its area there, #195), and for the canonical profile the
/// lanes root its lane is created in. The ledger holds one share per
/// filesystem, so a root on the store's filesystem adds nothing. The areas
/// root may not exist yet: its filesystem is the one of its nearest existing
/// ancestor, which is where it will be created.
fn storage_roots(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    config: &RunnerConfig,
) -> Vec<(&'static str, PathBuf)> {
    let mut roots = vec![("task_state", store.root().to_path_buf())];
    if let TaskWorkV1::Agent { profile, .. } = &task.request.work {
        if let Ok(areas) = crate::deps::host_shared_root() {
            roots.push(("dependency_areas", crate::deps::existing_ancestor(&areas)));
        }
        if *profile == VerificationProfileV1::KagiroiDevelopmentCycle
            && let Some(lanes) = config.task_lanes_root.as_deref()
        {
            roots.push(("task_lanes", lanes.to_path_buf()));
        }
    }
    roots
}

fn root_refs<'a>(roots: &'a [(&'static str, PathBuf)]) -> Vec<(&'static str, &'a Path)> {
    roots
        .iter()
        .map(|(name, path)| (*name, path.as_path()))
        .collect()
}

/// Whether a submitted Task would be admitted now, for the caller to show. It
/// reserves nothing: a run is admitted only by the reservation its dispatch
/// makes under the Task's run lock.
pub fn admission(store: &FileTaskStore, task: &TaskSnapshotV1, config: &RunnerConfig) -> Value {
    // An external resident Task's admission reserves nothing (#444).
    if matches!(task.request.work, TaskWorkV1::ExternalResident { .. }) {
        return json!({
            "schema": crate::reservation::ADMISSION_SCHEMA, "admitted": true,
            "reason": "external_resident_reserves_nothing",
        });
    }
    let roots = storage_roots(store, task, config);
    crate::reservation::preview(store, &root_refs(&roots), &config.storage)
}

/// Admission and reservation in one step (#160 E10). The caller holds the
/// Task's run lock and has created nothing. A ledger that cannot be read or
/// written admits nothing.
fn reserve_storage(
    store: &FileTaskStore,
    dir: &Path,
    task: &TaskSnapshotV1,
    config: &RunnerConfig,
) -> (Value, Option<crate::reservation::Lease>) {
    let roots = storage_roots(store, task, config);
    let roots = root_refs(&roots);
    let request = crate::reservation::Request {
        task_id: &task.task_id,
        roots: &roots,
        resources: &[("task_state", dir)],
        budget: &config.storage,
        lifetime_ms: task.request.budget.max_wall_time_ms,
    };
    match crate::reservation::reserve(store, &request) {
        Ok(found) => found,
        Err(error) => (
            json!({
                "schema": crate::reservation::ADMISSION_SCHEMA, "admitted": false,
                "reason": "storage_ledger_unavailable", "error": error.code(),
            }),
            None,
        ),
    }
}

/// Ends this attempt's reservation from the Task's record as it is now: a
/// run whose effects all have a known end releases it, one with an unknown
/// end keeps it with the reason. A record that cannot be read leaves the
/// entry for `reservation::reconcile`.
fn settle_storage(store: &FileTaskStore, id: &str, lease: &crate::reservation::Lease) {
    if let Ok(task) = store.load(id) {
        let _ = crate::reservation::finish(store, lease, &task);
    }
}

/// Ends whatever host RAM entries this attempt still holds, from the Task's
/// record as it is now (an unknown end keeps them, with the reason). Only a
/// run that took an entry touches the host ledger. A record that cannot be
/// read leaves them for `host_ram::reconcile`.
fn settle_host_ram(
    store: &FileTaskStore,
    id: &str,
    lease: &crate::reservation::Lease,
    config: &RunnerConfig,
) {
    if let Ok(task) = store.load(id) {
        let _ = crate::host_ram::finish_task(&config.host_ram, store, lease.generation, &task);
    }
}

/// What a server reports about the canonical profile. It is available when
/// its lanes root is configured and valid; whether the source commit carries
/// the planner is checked per Task, before the agent.
pub fn canonical_profile(config: &RunnerConfig) -> Value {
    match crate::canonical::lanes_root(config.task_lanes_root.as_deref()) {
        Ok(root) => json!({
            "profile": "kagiroi_development_cycle", "available": true, "lanes_root": root,
            "cycle": "xtask dev --changed --isolated-candidate-execution seatbelt-cargo, by the xtask built and sealed from the base commit in a Task-owned lane (host, base code only)",
            "gates": "candidate-executing gates run in the cycle's isolated rust-cargo seatbelt lane; any other gate, a live requirement or a cycle that is not a local pass stops the Task with a typed reason",
            "scope": "development_cycle_v1_isolated_candidate_execution", "development_cycle_v1": true,
        }),
        Err(error) => json!({
            "profile": "kagiroi_development_cycle", "available": false, "reason": error.to_string(),
        }),
    }
}

/// Only these outcomes prove that this dispatch attempt never entered execution.
/// A later Busy, failed write or unknown effect must not become a retry signal.
#[derive(Debug)]
pub enum NotStarted {
    RunLockBusy,
    RecordLockBusy,
    Shutdown,
    StorageNotAdmitted(TaskSnapshotV1),
    /// What is left of the server generation is shorter than the run's
    /// allowance and the margin (#446): nothing was recorded.
    GenerationLifetime,
}

#[derive(Debug)]
pub enum DispatchOutcome {
    NotStarted(NotStarted),
    Finished(TaskSnapshotV1),
}

impl DispatchOutcome {
    // Snapshot callers still use the same execution path; dispatchers retain
    // the stronger NotStarted distinction instead of inferring it from state.
    fn into_snapshot(self) -> Result<TaskSnapshotV1, TaskError> {
        match self {
            Self::NotStarted(NotStarted::RunLockBusy | NotStarted::RecordLockBusy) => {
                Err(TaskError::Busy)
            }
            Self::NotStarted(NotStarted::Shutdown) => Err(rejected("task_dispatch_shutdown")),
            Self::NotStarted(NotStarted::GenerationLifetime) => {
                Err(rejected("generation_lifetime_insufficient"))
            }
            Self::NotStarted(NotStarted::StorageNotAdmitted(task)) | Self::Finished(task) => {
                Ok(task)
            }
        }
    }
}

static DISPATCH_RUNNING: LazyLock<Arc<AtomicBool>> =
    LazyLock::new(|| Arc::new(AtomicBool::new(false)));

#[cfg(test)]
fn dispatch_locked(
    store: &FileTaskStore,
    id: &str,
    run: impl FnOnce(PathBuf, TaskSnapshotV1) -> Result<DispatchOutcome, TaskError>,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_locked_with_stop(store, id, &DISPATCH_RUNNING, run)
}

fn dispatch_locked_with_stop(
    store: &FileTaskStore,
    id: &str,
    stop: &AtomicBool,
    run: impl FnOnce(PathBuf, TaskSnapshotV1) -> Result<DispatchOutcome, TaskError>,
) -> Result<DispatchOutcome, TaskError> {
    if stop.load(Ordering::SeqCst) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
    }
    let dir = store.task_dir(id)?;
    let _lease = match domain::run_lock(&dir) {
        Ok(lease) => lease,
        Err(TaskError::Busy) => return Ok(DispatchOutcome::NotStarted(NotStarted::RunLockBusy)),
        Err(error) => return Err(error),
    };
    if stop.load(Ordering::SeqCst) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
    }
    // Owning the run lease is not execution. This read precedes every durable
    // intent and effect in both dispatch paths, so contention here is retryable.
    let initial = match store.load(id) {
        Ok(initial) => initial,
        Err(TaskError::Busy) => {
            return Ok(DispatchOutcome::NotStarted(NotStarted::RecordLockBusy));
        }
        Err(error) => return Err(error),
    };
    // Never classify opaque errors from execution as NotStarted, even if the
    // latest snapshot still looks unstarted: a write/effect outcome may be unknown.
    run(dir, initial)
}

pub fn run_task(store: &FileTaskStore, id: &str) -> Result<TaskSnapshotV1, TaskError> {
    run_task_with(store, id, &RunnerConfig::default())
}

pub fn run_task_with(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
) -> Result<TaskSnapshotV1, TaskError> {
    dispatch_task_with(store, id, config)?.into_snapshot()
}

pub fn dispatch_task_with(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_task_with_stop(store, id, config, &DISPATCH_RUNNING)
}

pub fn dispatch_task_with_stop(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_locked_with_stop(store, id, stop, |dir, initial| {
        if initial.state != TaskState::Submitted {
            return Ok(DispatchOutcome::Finished(initial));
        }
        // An external resident Task is only admitted here: no reservation,
        // no child process, never `perform` (#444). Its residents act on it
        // through their operations.
        if matches!(&initial.request.work, TaskWorkV1::ExternalResident { .. }) {
            return crate::resident::admit_submitted(store, &dir, &initial)
                .map(DispatchOutcome::Finished);
        }
        if matches!(&initial.request.work, TaskWorkV1::GuestBuild { .. }) {
            return Err(rejected("guest_build_local_adapter_required"));
        }
        // Nothing large is created before admission; a Task that is not admitted
        // stays submitted and is tried again. Admission is the reservation.
        let (admitted, lease) = reserve_storage(store, &dir, &initial, config);
        let Some(lease) = lease else {
            return Ok(DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(
                initial,
            )));
        };
        let deadline =
            Instant::now() + Duration::from_millis(initial.request.budget.max_wall_time_ms);
        let outcome = (|| {
            if stop.load(Ordering::SeqCst) {
                return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
            }
            let mut run = Run::new(
                store,
                id,
                dir,
                deadline,
                initial.request.budget.max_output_bytes,
            );
            run.start_stop = Some(stop.clone());
            run.storage.admission = admitted;
            run.storage.lease = Some(lease.clone());
            run.storage.budget = config.storage;
            run.lane_cargo_bin = config.lane_cargo_bin.clone();
            run.storage.host_ram = config.host_ram.clone();
            run.gate_reuse = config.gate_reuse.clone();
            run.gate_target_seed = config.gate_target_seed.clone();
            let result = perform(&mut run, &initial, config);
            if run.storage.host_ram_stages > 0 {
                settle_host_ram(store, id, &lease, config);
            }
            if run.start_stopped {
                return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
            }
            if run.start_record_busy {
                return Ok(DispatchOutcome::NotStarted(NotStarted::RecordLockBusy));
            }
            if let Err(error) = result {
                if stop.load(Ordering::SeqCst) {
                    let current = store.load(id)?;
                    if !current.state.is_terminal() {
                        store.cancel(id)?;
                    }
                }
                return finish_failed_run_with_budget(
                    store,
                    id,
                    config,
                    error,
                    &run.maintenance_budget(),
                )
                .map(DispatchOutcome::Finished);
            }
            store.load(id).map(DispatchOutcome::Finished)
        })();
        // Still under the run lock: the reservation never outlives its owner
        // unless the run's end is unknown.
        settle_storage(store, id, &lease);
        // Optional isolated reuse was requested by a recorded trusted step.
        // Only after the original primary generation is settled may its
        // payload be retired. The lifecycle independently checks that exact
        // run_ended generation and preserves every original proof inode.
        finish_reuse_payload_after_dispatch(store, id, config, deadline, stop);
        outcome
    })
}

/// The dispatcher's entry for an accepted external resident operation
/// (`rop:<operation_id>`, #447): under the Task's run lease the operation is
/// checked again against the record and run once
/// ([`crate::resident::run::dispatch`]). `NotStarted` only when nothing was
/// recorded.
pub fn dispatch_resident_operation_with_stop(
    store: &FileTaskStore,
    id: &str,
    operation_id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_locked_with_stop(store, id, stop, |dir, initial| {
        crate::resident::run::dispatch(store, dir, initial, operation_id, config, stop)
    })
}

/// The dispatcher's entry for a boot check the owner allowed
/// (`boot:<fix_id>:<run>`), under the Task's run lease
/// ([`crate::resident::run::boot_check::dispatch`]). `NotStarted` only when
/// nothing was recorded.
pub fn dispatch_boot_check_with_stop(
    store: &FileTaskStore,
    id: &str,
    fix_id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_locked_with_stop(store, id, stop, |dir, initial| {
        crate::resident::run::boot_check::dispatch(store, &dir, initial, fix_id, config, stop)
    })
}

fn finish_reuse_payload_after_dispatch(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
    deadline: Instant,
    stop: &Arc<AtomicBool>,
) {
    let started = Instant::now();
    let result = (|| -> Result<Option<Value>, TaskError> {
        let snapshot = store.load(id)?;
        if snapshot.state != TaskState::AwaitingApproval || snapshot.cancel_requested {
            return Ok(None);
        }
        let Some(request) = artifact_refs(&snapshot)?
            .into_iter()
            .find(|r| r.name == "gate-reuse-request.json")
        else {
            return Ok(None);
        };
        let dir = store.task_dir(id)?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mut limits = crate::maintenance_budget::MaintenanceLimits::default();
        limits.max_duration = limits.max_duration.min(remaining);
        let budget = MaintenanceBudget::new(limits, stop.clone());
        let bytes = budget.verify_ref(&dir, &request)?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("reuse_payload_request_unreadable"))?;
        if value["mode"] != "isolated_diagnostic" {
            return Err(rejected("reuse_payload_request_mode_unsupported"));
        }
        let root =
            task_lanes_root(config).ok_or_else(|| rejected("reuse_payload_root_unavailable"))?;
        let Some(lane) = canonical_verify::leftover_lane_bounded(store, &snapshot, &root, &budget)?
        else {
            return Ok(Some(
                json!({"status":"not_required","reason":"consumer_lane_already_retired"}),
            ));
        };
        // This is only dispatch selection. A malformed/pending pin is kept by
        // the existing lifecycle; existence does not authorize deletion.
        match fs::symlink_metadata(lane.join(crate::verification_reuse_retention::INDEX)) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Some(
                    json!({"status":"not_required","reason":"no_original_evidence_pin"}),
                ));
            }
            Err(error) => return Err(error.into()),
        }
        budget.check_effect()?;
        Ok(Some(canonical_verify::retire_payload_bounded(
            store, &snapshot, &root, &lane, &budget,
        )))
    })();
    let record = match result {
        Ok(None) => return,
        Ok(Some(record)) => record,
        Err(error) => json!({"status":"held","reason":error.to_string()}),
    };
    // Same diagnostic sidecar pattern as existing post-run maintenance. The
    // original Task event protocol and cycle receipt are not rewritten.
    if let Ok(dir) = store.task_dir(id)
        && let Ok(bytes) = serde_json::to_vec(&json!({
            "schema":"kagiroi.task.reuse_payload_closeout.v1", "task_id":id,
            "elapsed_ms":started.elapsed().as_millis() as u64, "result":record,
            "acceptance_eligible":false,"release_proof":false,
        }))
    {
        let _ = save(&dir, "gate-reuse-payload-closeout.json", &bytes);
    }
}

/// The normal runner's error closeout. The caller retains the Task run lock.
/// Keeping this path shared also lets interrupted-retirement regressions test
/// the real zero-retention, terminal-state and quarantine decisions.
#[cfg(test)]
fn finish_failed_run(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
    error: TaskError,
) -> Result<TaskSnapshotV1, TaskError> {
    finish_failed_run_with_budget(store, id, config, error, &MaintenanceBudget::default())
}

fn finish_failed_run_with_budget(
    store: &FileTaskStore,
    id: &str,
    config: &RunnerConfig,
    error: TaskError,
    budget: &MaintenanceBudget,
) -> Result<TaskSnapshotV1, TaskError> {
    let latest = store.load(id)?;
    // A run that ended without its review reclaims its scratch as well,
    // before its end is recorded; an effect whose outcome is unknown
    // holds it (#148 stage 1).
    let dir = store.task_dir(id)?;
    let record = closeout_locked(store, &dir, &latest, config, budget)?;
    let _ = crate::closeout::write_sidecar(&dir, &record);
    if latest.state.is_terminal() {
        return Ok(latest);
    }
    let event = if latest.active_step.is_some() {
        TaskEventV1::TaskQuarantined {
            reason: format!("effect_outcome_unknown:{error}"),
        }
    } else if latest.cancel_requested {
        TaskEventV1::TaskCancelled
    } else {
        TaskEventV1::TaskFailed {
            reason: error.to_string(),
        }
    };
    append(store, id, event)
}

/// The configured lanes root, when it is one Tasks may use.
fn task_lanes_root(config: &RunnerConfig) -> Option<PathBuf> {
    config
        .task_lanes_root
        .as_deref()
        .and_then(|root| crate::canonical::lanes_root(Some(root)).ok())
}

const RESIDENT_LANES_SCHEMA: &str = "kagiroi.resident.lane_maintenance.v1";

/// One pass over a resident Task's verification lanes (#452): every lane
/// home in its directory, through the Task-lane maintenance with the home as
/// its directory and its run's frozen record as its record
/// (`resident_lane::maintain`). The lanes this pass changed, and those still
/// there or held, are reported; None when there are none.
fn resident_lanes_bounded(
    dir: &Path,
    task: &TaskSnapshotV1,
    config: &RunnerConfig,
    budget: &MaintenanceBudget,
) -> Result<Option<Value>, TaskError> {
    let report = |status: &str, lanes: Value, reason: Option<String>| {
        json!({"schema": RESIDENT_LANES_SCHEMA, "status": status, "reason": reason,
               "lanes": lanes, "acceptance_eligible": false, "release_proof": false})
    };
    let names = match canonical_verify::resident_lane::homes(dir, &task.task_id, budget) {
        Ok(names) => names,
        Err(TaskError::BudgetExceeded(reason)) => return Err(TaskError::BudgetExceeded(reason)),
        Err(error) => return Ok(Some(report("held", json!([]), Some(error.to_string())))),
    };
    let root = task_lanes_root(config);
    let mut open = Vec::new();
    for name in names {
        budget.check()?;
        let lane = canonical_verify::resident_lane::maintain(
            &task.task_id,
            &task.request,
            dir,
            &name,
            root.as_deref(),
            budget,
        );
        if lane["pass"] != "unchanged"
            || !matches!(lane["status"].as_str(), Some("retired" | "absent"))
        {
            open.push(lane);
        }
    }
    Ok((!open.is_empty()).then(|| report("maintained", json!(open), None)))
}

/// Immediate failure and restart retirement use the same latest-history and
/// maintenance-intent gates. The caller holds this Task's run lock.
#[cfg(test)]
pub(crate) fn failure_closeout(
    store: &FileTaskStore,
    dir: &Path,
    snapshot: &TaskSnapshotV1,
    config: &RunnerConfig,
) -> Result<Value, TaskError> {
    // The normal runner already owns the lease: never acquire it recursively.
    closeout_locked(store, dir, snapshot, config, &MaintenanceBudget::default())
}

fn closeout_locked(
    store: &FileTaskStore,
    dir: &Path,
    snapshot: &TaskSnapshotV1,
    config: &RunnerConfig,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let result = (|| -> Result<Value, TaskError> {
        budget.check_effect()?;
        let latest = store.load_bounded(&snapshot.task_id, budget)?;
        if latest != *snapshot {
            return Err(rejected("maintenance_snapshot_changed"));
        }
        // #160 E11a review 5 (L3): temporary files a crash left are removed.
        let _ = canonical_verify::tidy_pending_bounded(dir, budget);
        // #160 E11a (F): rebuild a completion whose publication failed.
        // #239 #320: its failure is kept for the hold it leaves.
        let republished = canonical_verify::republish_unfinished_bounded(dir, &latest, budget);
        // #160 E11a review 4: an operator's release is carried out.
        let _ = canonical_verify::release_pending_bounded(dir, &latest, budget);
        // §32.5 (P2-B): a completion this runtime does not take becomes a
        // hold an operator releases.
        let _ = canonical_verify::invalidate_unadoptable_bounded(dir, &latest, budget);
        if let Some(reason) = crate::closeout::retirement_hold(&latest).or_else(|| {
            canonical_verify::maintenance_hold_bounded(dir, &latest, budget)
                .map(|hold| canonical_verify::unresolved_reason(&republished, hold))
        }) {
            return Ok(crate::closeout::held(dir, &reason));
        }
        let refs = artifact_refs(&latest)?;
        for item in &refs {
            budget.verify_ref(dir, item)?;
        }
        let root = task_lanes_root(config);
        let lane = match root.as_deref() {
            Some(root) => canonical_verify::leftover_lane_bounded(store, &latest, root, budget)?,
            None => None,
        };
        let lane_bytes = if config.failed_retention.max_tasks > 0 {
            lane.as_deref()
                .map(|path| crate::closeout::tree_bytes_bounded(path, budget))
                .transpose()?
                .unwrap_or(0)
        } else {
            0
        };
        if let Some((bytes, until)) =
            retention_room(store, dir, lane_bytes, &config.failed_retention, budget)?
        {
            let mut record = crate::closeout::retained(dir, bytes, until);
            // The lane is kept with the scratch, for the same time, and its
            // bytes are in the total: say so, or the lane on disk reads as
            // one that nobody recorded (#179 L07).
            if let Some(lane) = lane.as_deref() {
                record["lane_retire"] = json!({
                    "status": "retained_for_diagnosis", "path": lane,
                    "allocated_bytes": lane_bytes, "retained_until_unix_ms": until,
                });
            }
            return Ok(record);
        }
        // #239 P4 (review R259-2): a lane whose gate target seed claims or
        // pins are unresolved keeps every original receipt in it, whatever
        // the retention; a formal close that resolves them releases it.
        if let Some(lane) = lane.as_deref()
            && let Some(reason) = crate::closeout::seed_lane_hold(&latest, lane)
        {
            let mut held = crate::closeout::held(dir, &reason);
            held["lane_retire"] = json!({"status": "kept", "reason": reason, "path": lane});
            return Ok(held);
        }
        let had_scratch = !crate::closeout::present(dir).is_empty();
        let lane_result = match (root.as_deref(), lane.as_deref()) {
            (Some(root), Some(lane)) => Some(canonical_verify::retire_leftover_bounded(
                store, &latest, root, lane, budget,
            )),
            // #160 E11a review 3 (M-2): a lane gone with an attempt of its
            // retirement open is settled from that attempt's records.
            (Some(root), None) => {
                canonical_verify::settle_absent_lane_bounded(store, &latest, root, budget)
            }
            _ => None,
        };
        // Even after partial removal, an unresolved maintenance attempt retains
        // all remaining originals. A stop also prevents scratch/work deletion.
        budget.check_effect()?;
        if let Some(reason) = canonical_verify::maintenance_hold_bounded(dir, &latest, budget) {
            let mut held = crate::closeout::held(dir, &reason);
            if let Some(result) = lane_result {
                held["lane_retire"] = result;
            }
            return Ok(held);
        }
        if lane_result.as_ref().is_some_and(|r| r["status"] == "held") {
            let mut held = crate::closeout::held(dir, "lane_maintenance_failed");
            held["lane_retire"] = lane_result.unwrap();
            return Ok(held);
        }
        // #160 E11a review 5 (orphan): the work of a lane child not known to
        // have ended stays with the Task's scratch until it is. §29.3: a work
        // no record names stays too, under its own reason.
        let work_hold = if lane_result
            .as_ref()
            .is_some_and(|r| r["reason"] == "deferred_child_unconfirmed")
        {
            Some(canonical_verify::WORK_CHILD_UNCONFIRMED)
        } else {
            canonical_verify::sweep_work_hold(dir)
        };
        if let Some(reason) = work_hold {
            let mut held = crate::closeout::held(dir, reason);
            if let Some(result) = lane_result {
                held["lane_retire"] = result;
            }
            return Ok(held);
        }
        let fresh = store.load_bounded(&snapshot.task_id, budget)?;
        if fresh != latest {
            return Err(rejected("maintenance_snapshot_changed"));
        }
        budget.check_effect()?;
        let mut result = crate::closeout::reclaim_task_bounded(dir, &fresh, &refs, budget);
        if !had_scratch && result["status"] == "reclaimed" {
            result["status"] = json!("no_scratch");
        }
        if let Some(lane) = lane_result {
            result["lane_retire"] = lane;
        }
        Ok(result)
    })();
    Ok(result.unwrap_or_else(|error| crate::closeout::held(dir, &error.to_string())))
}

pub struct MaintenancePass {
    pub closed: Vec<(String, Value)>,
    /// Resume strictly after this Task ID. None means the candidate set ended.
    pub next_cursor: Option<String>,
    pub usage: Value,
    /// A failed pass still returns its completed work and resume cursor. This
    /// is diagnostic failure, never permission to retire the unreadable Task.
    pub failure: Option<TaskError>,
}

/// One bounded pass over the store. A Task whose lane retirement is kept
/// with `retry: fresh_plan` or `tail` (a lane larger than one plan, a stop at
/// a bound) goes on from a fresh plan here, pass after pass, until it is
/// retired or held (#160 E11a; the read-only observer that held such lanes
/// across restarts was removed with its census).
pub fn reclaim_leftovers_bounded(
    store: &FileTaskStore,
    config: &RunnerConfig,
    budget: &MaintenanceBudget,
    after: Option<&str>,
) -> Result<MaintenancePass, TaskError> {
    budget.check()?;
    let ids = store.task_ids_bounded(budget)?;
    let ids: Vec<_> = ids
        .into_iter()
        .filter(|id| after.is_none_or(|after| id.as_str() > after))
        .collect();
    let mut closed = Vec::new();
    let mut next_cursor = None;
    let mut stop_reason = None;
    let mut failure = None;
    for (position, id) in ids.iter().enumerate() {
        let before_cursor = position
            .checked_sub(1)
            .map(|i| ids[i].clone())
            .or_else(|| after.map(str::to_owned));
        if let Err(error) = budget.task() {
            stop_reason = Some(error.to_string());
            next_cursor = before_cursor;
            break;
        }
        next_cursor = (position + 1 < ids.len()).then(|| id.clone());
        let result = (|| -> Result<(), TaskError> {
            let dir = store.task_dir(id)?;
            // Acquire entry is separate from closeout_locked, which never relocks.
            let _guard = domain::run_lock(&dir)?;
            #[cfg(test)]
            dispatch_recovery_tests::maintenance_boundary("before_load", id, budget);
            let latest = match store.load_bounded(id, budget) {
                Ok(latest) => latest,
                // A record this reader does not verify keeps its scratch,
                // lane and areas: no closeout, retirement or sidecar, and the
                // pass goes on to the next Task (#138 PR2-reader).
                Err(error) => {
                    let class = error.unreadable_class().ok_or(error)?;
                    closed.push((
                        id.clone(),
                        json!({
                            "schema": crate::closeout::SCHEMA, "status": "held",
                            "reason": class.refusal(), "record_class": class.as_str(),
                            "retry": "next_cycle", "acceptance_eligible": false,
                        }),
                    ));
                    return Ok(());
                }
            };
            budget.check()?;
            // #452: a resident Task's verification lanes, each from its own
            // home, whatever the Task's state (a Ready Task's residents go on
            // working while the lanes of their earlier verifications go).
            if latest.external.is_some()
                && let Some(lanes) = resident_lanes_bounded(&dir, &latest, config, budget)?
            {
                closed.push((id.clone(), lanes));
            }
            // #160 E11a review 5 (L3): temporary files a crash left are removed.
            let _ = canonical_verify::tidy_pending_bounded(&dir, budget);
            // #160 E11a (F): a completion whose publication failed is
            // rebuilt from its saved records before anything is decided.
            // #239 #320: its failure is kept for the hold it leaves.
            let republished = canonical_verify::republish_unfinished_bounded(&dir, &latest, budget);
            // #160 E11a review 4: an operator's release is carried out.
            let _ = canonical_verify::release_pending_bounded(&dir, &latest, budget);
            // §32.5 (P2-B): a completion this runtime does not take.
            let _ = canonical_verify::invalidate_unadoptable_bounded(&dir, &latest, budget);
            let unresolved = canonical_verify::maintenance_hold_bounded(&dir, &latest, budget)
                .map(|hold| canonical_verify::unresolved_reason(&republished, hold));
            let result = if let Some(reason) = unresolved {
                Some(crate::closeout::held(&dir, &reason))
            } else if !matches!(
                latest.state,
                TaskState::AwaitingApproval
                    | TaskState::Applying
                    | TaskState::Completed
                    | TaskState::Failed
                    | TaskState::Cancelled
                    | TaskState::RolledBack
                    | TaskState::Quarantined
            ) {
                None
            } else if let Some(reason) = crate::closeout::retirement_hold(&latest) {
                Some(crate::closeout::held(&dir, &reason))
            } else {
                let retained = if config.failed_retention.max_tasks > 0 {
                    crate::closeout::read_sidecar_bounded(&dir, budget)?.is_some_and(|r| {
                        crate::closeout::retained_now(&r, crate::closeout::now_unix_ms())
                    })
                } else {
                    false
                };
                if retained {
                    None
                } else {
                    let sweep_config = RunnerConfig {
                        failed_retention: crate::closeout::FailureRetention::NONE,
                        ..config.clone()
                    };
                    let closed = closeout_locked(store, &dir, &latest, &sweep_config, budget)?;
                    if closed["status"] == "no_scratch" && closed.get("lane_retire").is_none() {
                        None
                    } else {
                        Some(closed)
                    }
                }
            };
            if let Some(result) = result {
                // Preserve the actual closeout even if its sidecar cannot be
                // published. Bookkeeping after stop permits no new effect.
                closed.push((id.clone(), result));
                crate::closeout::write_sidecar(&dir, &closed.last().unwrap().1)?;
            }
            Ok(())
        })()
        // A closeout can preserve its actual partial/held result while the
        // shared budget has stopped. Classify that boundary like a failed
        // bounded read, without replacing an existing evidence/IO error.
        .and_then(|()| budget.check());
        if let Err(error) = result {
            if matches!(error, TaskError::Busy) {
                continue;
            }
            #[cfg(test)]
            dispatch_recovery_tests::maintenance_boundary("pass_error", id, budget);
            let stopped = budget.record()["stop_requested"] == true;
            let exhausted = (matches!(&error, TaskError::BudgetExceeded(_))
                && budget.check().is_err())
                || matches!(&error, TaskError::Rejected(reason) if reason == "maintenance_stop_requested");
            stop_reason = Some(error.to_string());
            // A shared remainder may be too small for this Task: retry it once
            // with a fresh pass. If the first Task cannot fit a fresh pass,
            // defer it until the next cycle rather than starving every later
            // Task. Shutdown never advances an uncompleted Task's cursor.
            let retry_fresh = exhausted && (stopped || position > 0);
            if retry_fresh {
                next_cursor = before_cursor;
            }
            closed.push((id.clone(), json!({
                "schema": crate::closeout::SCHEMA, "status": "held",
                "reason": error.to_string(), "error": error.code(),
                "retry": if stopped { "after_restart" } else if retry_fresh { "fresh_pass" } else { "next_cycle" },
                "acceptance_eligible": false,
            })));
            if !exhausted {
                // Do not silently turn corruption, an unsafe path or a failed
                // evidence publication into a successful bounded yield.
                failure = Some(error);
            }
            break;
        }
    }
    let mut usage = budget.record();
    usage["stop_reason"] = json!(stop_reason);
    usage["status"] = json!(if failure.is_some() {
        "failed"
    } else if stop_reason.is_some() {
        "yielded"
    } else {
        "finished"
    });
    if let Some(error) = &failure {
        usage["error"] = json!({"code": error.code(), "reason": error.to_string()});
    }
    Ok(MaintenancePass {
        closed,
        next_cursor,
        usage,
        failure,
    })
}

/// A bounded pass for existing direct callers. Hosts retain next_cursor and
/// schedule further passes; no caller silently loops past the per-pass bounds.
pub fn reclaim_leftovers(
    store: &FileTaskStore,
    config: &RunnerConfig,
) -> Result<Vec<(String, Value)>, TaskError> {
    let pass = reclaim_leftovers_bounded(store, config, &MaintenanceBudget::default(), None)?;
    match pass.failure {
        Some(error) => Err(error),
        None => Ok(pass.closed),
    }
}

/// The last sweep retirement of a Task's lane, kept beside its events (#148
/// stage 1b), if any.
pub fn lane_sweep_record(dir: &Path) -> Option<Value> {
    let bytes = regular(&dir.join(canonical_verify::SWEEP_SIDECAR), 1 << 20).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Whether a failed run's scratch fits in what is kept for diagnosis: the
/// number and bytes of failed runs already kept, with this one, stay within
/// the policy. Returns its bytes and the time it is kept until.
fn retention_room(
    store: &FileTaskStore,
    dir: &Path,
    lane_bytes: u64,
    retention: &crate::closeout::FailureRetention,
    budget: &MaintenanceBudget,
) -> Result<Option<(u64, u64)>, TaskError> {
    if retention.max_tasks == 0
        || retention.max_age_secs == 0
        || (crate::closeout::present(dir).is_empty() && lane_bytes == 0)
    {
        return Ok(None);
    }
    let now = crate::closeout::now_unix_ms();
    let (mut kept, mut kept_bytes) = (0usize, 0u64);
    for id in store.task_ids_bounded(budget)? {
        if let Some(record) = crate::closeout::read_sidecar_bounded(&store.task_dir(&id)?, budget)?
            && crate::closeout::retained_now(&record, now)
        {
            kept += 1;
            kept_bytes = kept_bytes.saturating_add(record["allocated_bytes"].as_u64().unwrap_or(0));
        }
    }
    let bytes = crate::closeout::scratch_bytes_bounded(dir, budget)?.saturating_add(lane_bytes);
    let fits =
        kept < retention.max_tasks && kept_bytes.saturating_add(bytes) <= retention.max_bytes;
    Ok(fits.then(|| {
        (
            bytes,
            now.saturating_add(retention.max_age_secs.saturating_mul(1000)),
        )
    }))
}

/// Steps of an agent Task up to its review.
pub const AGENT_STEPS: u32 = 31;

/// Runs a step that is not a command (preparing or checking a dependency
/// area) with the same started/completed records as a command step; its
/// receipt is recorded whether it succeeded or stopped.
fn recorded_step<T>(
    run: &Run<'_>,
    step: &str,
    work: impl FnOnce() -> (Value, Result<T, TaskError>),
) -> Result<T, TaskError> {
    run.record_event(TaskEventV1::StepStarted { step: step.into() })?;
    let (receipt, result) = work();
    run.record_event(TaskEventV1::ToolCompleted {
        step: step.into(),
        receipt,
    })?;
    result
}

/// Git over a copy that code outside the runtime can write (the agent's
/// copy, the copy cargo verifies): the repository lives in a Task-private
/// directory that neither the agent nor the verified code can write or read,
/// so its config, hooks, attributes and filters cannot be planted. The copy
/// itself never has a `.git`; git also never adds a path named `.git`.
struct CopyGit {
    git_dir: String,
    work_tree: String,
}

impl CopyGit {
    fn new(run: &Run<'_>, name: &str, copy: &Path) -> Result<Self, TaskError> {
        let utf8 = |path: &Path| {
            path.to_str()
                .map(str::to_string)
                .ok_or_else(|| rejected("copy_path_non_utf8"))
        };
        Ok(Self {
            git_dir: utf8(&run.dir.join(name))?,
            work_tree: utf8(copy)?,
        })
    }

    fn run(&self, run: &mut Run<'_>, step: &str, args: &[&str]) -> Result<Vec<u8>, TaskError> {
        let mut all = vec![
            "--git-dir",
            self.git_dir.as_str(),
            "--work-tree",
            self.work_tree.as_str(),
        ];
        all.extend_from_slice(args);
        let cwd = PathBuf::from(&self.work_tree);
        run.git(step, &cwd, &all)
    }

    /// Initializes the private repository and indexes exactly the copy's files
    /// (forced: an unpacked archive holds only tracked files).
    fn index(&self, run: &mut Run<'_>, prefix: &str, format: &str) -> Result<(), TaskError> {
        self.run(
            run,
            &format!("{prefix}-init"),
            &["init", "--quiet", &format!("--object-format={format}")],
        )?;
        write_raw_attributes(Path::new(&self.git_dir))?;
        self.run(run, &format!("{prefix}-stage"), STAGE_COPY)?;
        Ok(())
    }
}

/// Stages every file of a fresh copy into its Task-private repository, to
/// which every blob of the copy is new (#195).
///
/// Staged one blob at a time, git writes one loose object file per tracked
/// file: a 4,200-file tree costs 4,200 file creations here and as many
/// unlinks when the closeout reclaims the repository, and under other builds'
/// disk load these metadata operations were most of a large Task's time.
/// Above `core.bigFileThreshold`, `git add` streams blobs into a single pack
/// instead; a one-byte threshold puts the whole copy into one pack. The
/// objects, the index and every tree id stay the same. The setting applies to
/// this one command (git would also treat such files as binary in a diff, and
/// no diff runs with it).
///
/// The pack is temporary Task data. Compression level 3 balances staging
/// time and temporary disk allocation.
const STAGE_COPY: &[&str] = &[
    "-c",
    "core.bigFileThreshold=1",
    "-c",
    "core.compression=3",
    "add",
    "--all",
    "--force",
    "--",
    ".",
];

/// A path is in scope when it equals a scope entry or lies below one.
fn in_scope(path: &str, scope: &[String]) -> bool {
    scope.iter().any(|entry| {
        path == entry
            || path
                .strip_prefix(entry.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Parses `git diff-index --raw -z --no-renames`: every change must be an
/// added, modified or deleted regular file inside the scope.
fn checked_changes(raw: &[u8], scope: &[String]) -> Result<Vec<String>, TaskError> {
    let invalid = || rejected("agent_change_record_invalid");
    let mut fields = raw.split(|byte| *byte == 0);
    let mut paths = Vec::new();
    while let Some(meta) = fields.next() {
        if meta.is_empty() {
            break;
        }
        let path = fields.next().ok_or_else(invalid)?;
        let meta = std::str::from_utf8(meta).map_err(|_| invalid())?;
        let path = std::str::from_utf8(path).map_err(|_| invalid())?;
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        if parts.len() != 5 {
            return Err(invalid());
        }
        let (old_mode, new_mode, status) = (parts[0], parts[1], parts[4]);
        let regular = |mode: &str| matches!(mode, "100644" | "100755");
        let allowed = match status {
            "A" => old_mode == "000000" && regular(new_mode),
            "D" => regular(old_mode) && new_mode == "000000",
            "M" => regular(old_mode) && regular(new_mode),
            _ => false,
        };
        if !allowed {
            return Err(rejected("agent_change_kind_not_permitted"));
        }
        if !crate::patch::snapshot_path_is_safe(path)
            || path == ".git"
            || path.starts_with(".git/")
            || !in_scope(path, scope)
        {
            return Err(rejected("agent_change_outside_scope"));
        }
        paths.push(path.to_string());
        if paths.len() > 256 {
            return Err(rejected("agent_change_too_many_files"));
        }
    }
    if paths.is_empty() {
        return Err(rejected("agent_produced_no_change"));
    }
    Ok(paths)
}

/// An agent Task: the agent changes one isolated copy; the resulting diff is
/// applied to a second copy whose tree must equal the agent's tree; that copy
/// is verified with the profile; the review binds the verified tree.
/// The steps one verification of `profile` needs (the agent path's, the
/// canonical lane's replacing its one verification step).
pub fn verification_steps(profile: &VerificationProfileV1) -> u32 {
    if *profile == VerificationProfileV1::KagiroiDevelopmentCycle {
        AGENT_STEPS - 1 + crate::canonical::LANE_STEPS
    } else {
        AGENT_STEPS
    }
}

/// What produces the change a verification verifies.
pub(crate) enum ChangeSource<'a> {
    /// The agent edits the copy (agent Tasks).
    Agent,
    /// A resident Task's fixed candidate (#452): no agent runs; this writes
    /// the fixed manifest's files over the base copy.
    Manifest(&'a dyn Fn(&Path) -> Result<(), TaskError>),
}

/// How a verification ended, for a resident's `validate` (#452): its verdict
/// and the facts of what it verified (trees, paths, the profile's record,
/// which of the evaluator's inputs the change touched). The files it made
/// (`proposal.diff`, `review.diff`, each step's output) are in the run's
/// directory.
pub(crate) struct VerifiedEnd {
    pub passed: bool,
    pub outcome: crate::resident::VerificationOutcomeV1,
    pub record: Value,
}

const MANIFEST_NAMES: &[&str] = &["Cargo.toml", "Cargo.lock"];
const BUILD_SCRIPT: &str = "build.rs";
const CARGO_CONFIG_DIR: &str = ".cargo";
const TOOLCHAIN_PREFIX: &str = "rust-toolchain";

/// Composer hints only. No effect on the request, its scope or the verdict:
/// the runner checks the actual changed files, never this projection.
pub fn verification_scope() -> Value {
    json!({
        "planner_prefixes": crate::canonical::PLANNER_PREFIXES,
        "impact_manifest": crate::canonical::IMPACT_MANIFEST,
        "scripts_prefix": crate::canonical::SCRIPT_PREFIX,
        "cycle_script": crate::canonical::OWN_CYCLE,
        "kernel_source": "kernel/src",
        "kernel_build": "kernel/build.rs",
        "manifests": MANIFEST_NAMES,
        "build_script": BUILD_SCRIPT,
        "cargo_config_dir": CARGO_CONFIG_DIR,
        "toolchain_prefix": TOOLCHAIN_PREFIX,
    })
}

/// A resident candidate's paths the evaluator reads (A25): for the canonical
/// profile the base commit's xtask and what it plans from; for
/// `rust_cargo_test` the manifests, build scripts, Cargo configuration and
/// toolchain pins `cargo test` follows.
pub(crate) fn evaluator_inputs(changed: &[String], canonical: bool) -> Vec<String> {
    changed
        .iter()
        .filter(|path| {
            let path = path.as_str();
            if canonical {
                crate::canonical::planner_input(path)
                    || path == crate::canonical::OWN_CYCLE
                    || MANIFEST_NAMES.contains(&path)
                    || path
                        .split_once('/')
                        .is_some_and(|(root, _)| root == CARGO_CONFIG_DIR)
                    || path.starts_with(TOOLCHAIN_PREFIX)
            } else {
                let mut parts = path.rsplit('/');
                let name = parts.next().unwrap_or(path);
                MANIFEST_NAMES.contains(&name)
                    || name == BUILD_SCRIPT
                    || parts.any(|part| part == CARGO_CONFIG_DIR)
                    || name.starts_with(TOOLCHAIN_PREFIX)
            }
        })
        .cloned()
        .collect()
}

fn perform_agent(
    run: &mut Run<'_>,
    initial: &TaskSnapshotV1,
    config: &RunnerConfig,
    change: ChangeSource<'_>,
) -> Result<VerifiedEnd, TaskError> {
    let req = &initial.request;
    // The change comes from the agent (agent Tasks) or from a resident
    // Task's fixed manifest (#452); everything after it is the same.
    let (path_scope, profile, agent) = match (&req.work, &change) {
        (
            TaskWorkV1::Agent {
                adapter,
                path_scope,
                profile,
                model,
            },
            ChangeSource::Agent,
        ) => {
            // A Task for an adapter this build does not have is never run, by
            // this adapter or any other: it stops here, before any effect.
            if matches!(adapter, crate::AgentAdapterV1::Unknown(_)) {
                return Err(rejected("agent_adapter_unknown"));
            }
            // A request that does not pin its model never starts the agent.
            let model = crate::agent::pinned_model(*adapter, model.as_ref())?;
            (path_scope, profile, Some((*adapter, model)))
        }
        (
            TaskWorkV1::ExternalResident {
                path_scope,
                profile,
                ..
            },
            ChangeSource::Manifest(_),
        ) => (path_scope, profile, None),
        _ => return Err(rejected("agent_work_required")),
    };
    // #148 W2a: which Task-private areas this run creates, and for whom, is
    // fixed by its profile before anything is prepared.
    let plan = crate::deps::AreaPlan::for_profile(profile);
    let canonical = *profile == VerificationProfileV1::KagiroiDevelopmentCycle;
    // The canonical profile replaces the one verification step with its lane
    // steps and at least one gate.
    let needed = if canonical {
        AGENT_STEPS - 1 + crate::canonical::LANE_STEPS
    } else {
        AGENT_STEPS
    };
    if req.budget.max_steps < needed {
        return Err(rejected("task_requires_agent_steps"));
    }
    let lanes_root = if canonical {
        Some(crate::canonical::lanes_root(
            config.task_lanes_root.as_deref(),
        )?)
    } else {
        None
    };
    // Fail before any effect when the adapter is missing. The toolchain is
    // the one the source commit pins, resolved once the copy exists.
    let agent_adapter = agent
        .as_ref()
        .map(|(adapter, _)| crate::agent::prepare(*adapter, &config.claude))
        .transpose()?;
    let source = fs::canonicalize(&req.source.repository)?;
    if source != Path::new(&req.source.repository) {
        return Err(rejected("source_path_not_canonical"));
    }
    run.admit()?;
    run.observe("admitted", None)?;
    let objects = source_root(run, &source)?;
    let head = run.git("source-head", &source, &["rev-parse", "--verify", "HEAD"])?;
    // An agent works on the source as it is; a resident's candidate is the
    // recorded commit read from the object store, whatever HEAD or the
    // working tree are now (#452).
    if agent.is_some() {
        if head != format!("{}\n", req.source.commit).as_bytes() {
            return Err(rejected("source_commit_stale"));
        }
        let status = run.git(
            "source-status",
            &source,
            &["status", "--porcelain=v1", "--untracked-files=normal"],
        )?;
        if !status.is_empty() {
            return Err(rejected("source_working_tree_dirty"));
        }
    }
    let format = object_format(run, &source)?;
    let tree_spec = format!("{}^{{tree}}", req.source.commit);
    let base_tree = git_oid(
        &run.git(
            "source-tree",
            &source,
            &["rev-parse", "--verify", &tree_spec],
        )?,
        &format,
    )?;
    let source_files = source_tree(run, &objects, &format, &tree_spec)?;
    // The planner and its helper come from the source commit itself; a tree
    // without them cannot use the canonical profile.
    if canonical && !crate::canonical::planner_available(&source_files.names) {
        return Err(rejected("canonical_planner_unavailable"));
    }
    let private = |name: &str| -> Result<PathBuf, TaskError> {
        let path = run.dir.join(name);
        fs::create_dir(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        Ok(path)
    };
    let workspace = run.dir.join("workspace");
    // Cargo areas (cargo home, build output, temporary directory), outside
    // the reviewed tree: the agent's always; the verification's only when the
    // Task's own `cargo test` uses it. The canonical cycle's gates use their
    // own lane's cargo home, so no verify Cargo area exists for them. The
    // dependencies themselves are the shared area (#195), not a Task area.
    let agent_cargo = crate::deps::CargoArea::create(&crate::deps::AGENT_CARGO, &private)?;
    let verify_cargo = plan
        .verify_cargo()
        .map(|names| crate::deps::CargoArea::create(names, &private))
        .transpose()?;
    materialize(run, &source_files, "materialize", &workspace, Some(&source))?;
    let snapshot_names = &source_files.names;
    run.check_active()?;
    run.record_event(TaskEventV1::WorkspaceCreated {
        path: workspace.to_string_lossy().into_owned(),
    })?;
    if workspace.join(".git").exists() {
        return Err(rejected("isolated_copy_has_git_directory"));
    }
    let agent_git = CopyGit::new(run, "agent.git", &workspace)?;
    agent_git.index(run, "workspace", &format)?;
    let copied = git_oid(
        &agent_git.run(run, "workspace-tree", &["write-tree"])?,
        &format,
    )?;
    if copied != base_tree {
        return Err(rejected("isolated_copy_tree_mismatch"));
    }

    // Toolchain: the channel the commit pins (rust-toolchain / .toml, as
    // rustup reads them), installed and trusted, else the Task stops here.
    // The copy's tree was just found equal to the commit's tree, so these
    // files are the commit's.
    let pinned_file = |name: &str| -> Result<Option<Vec<u8>>, TaskError> {
        if snapshot_names.contains(name) {
            Ok(Some(regular(&workspace.join(name), 64 * 1024)?))
        } else {
            Ok(None)
        }
    };
    let legacy = pinned_file("rust-toolchain")?;
    let toml_file = pinned_file("rust-toolchain.toml")?;
    let toolchain = recorded_step(run, "toolchain", || {
        let resolved = crate::cargo_domain::pinned_channel(legacy.as_deref(), toml_file.as_deref())
            .and_then(|channel| {
                crate::cargo_domain::rust_toolchain_for(&channel).map(|path| (channel, path))
            });
        let source = if legacy.is_some() {
            "rust-toolchain"
        } else if toml_file.is_some() {
            "rust-toolchain.toml"
        } else {
            "default"
        };
        let mut receipt = json!({
            "schema": "kagiroi.task.toolchain.v1", "pinned_by": source,
            "network": "not_used", "acceptance_eligible": false, "release_proof": false,
        });
        match &resolved {
            Ok((channel, path)) => {
                receipt["outcome"] = json!("resolved");
                receipt["channel"] = json!(channel);
                receipt["toolchain"] = json!(path);
            }
            Err(error) => {
                receipt["outcome"] = json!("stopped");
                receipt["reason"] = json!(error.to_string());
            }
        }
        (receipt, resolved.map(|(_, path)| path))
    })?;

    // Dependencies: the shared, read-only area of the crates the commit's
    // Cargo.lock pins (built once from the host registry cache,
    // checksum-verified, outside the reviewed tree; #195). Each cargo home the
    // plan created reaches it through its own configuration. Anything missing
    // or unsupported stops here, before the agent, with the reason recorded.
    // The receipt carries the plan.
    let lock = if snapshot_names.contains("Cargo.lock") {
        Some(regular(
            &workspace.join("Cargo.lock"),
            crate::deps::MAX_LOCK_BYTES,
        )?)
    } else {
        None
    };
    let cargo_homes: Vec<&Path> = std::iter::once(agent_cargo.cargo_home.as_path())
        .chain(verify_cargo.as_ref().map(|area| area.cargo_home.as_path()))
        .collect();
    let host_cargo_home = crate::deps::host_cargo_home()?;
    let shared_root = crate::deps::host_shared_root()?;
    let dependencies = recorded_step(run, "dependencies", || {
        let consumer = match &run.storage.lease {
            Some(lease) => crate::dependency_references::Consumer::Reserved {
                store: run.store,
                lease,
            },
            None => crate::dependency_references::Consumer::Unregistered,
        };
        let (mut receipt, result) = crate::deps::prepare_for_consumer(
            lock.as_deref(),
            &host_cargo_home,
            &shared_root,
            &cargo_homes,
            &|| run.check_active(),
            &|area, projection| run.reserve_area_build(area, projection),
            consumer,
        );
        receipt["areas"] = plan.record();
        if let Err(error) = &result {
            receipt["outcome"] = json!("stopped");
            receipt["reason"] = json!(error.to_string());
        }
        (receipt, result)
    })?;
    if dependencies.built {
        run.storage.built_area = dependencies.vendor.parent().map(Path::to_path_buf);
    }
    let vendor = dependencies.vendor.clone();
    let agent_area = agent_cargo.dependencies(&vendor);
    // The lockfile alone does not show that cargo resolves: `cargo metadata`
    // resolves every package in the agent's area and configuration, in the
    // Rust/Cargo sandbox with no network, before the agent starts. It must not
    // change the copy.
    // The copy is the base tree here (git found it so, nothing has run in
    // it since): the canonical candidate snapshot keeps these entries.
    let base_entries = tree_entries(&workspace)?;
    let before_check = entries_digest(&base_entries)?;
    let check_sandbox = crate::cargo_domain::CargoSandbox {
        workspace: workspace.clone(),
        target_dir: agent_cargo.target.clone(),
        tmp_dir: agent_cargo.tmp.clone(),
        cargo_home: agent_cargo.cargo_home.clone(),
        toolchain: toolchain.clone(),
        read_only: vec![vendor.clone()],
    };
    let check_cmd = crate::cargo_domain::cargo_command(
        &check_sandbox,
        &["metadata", "--offline", "--locked", "--format-version", "1"],
        crate::cargo_domain::Artifacts::AsConfigured,
        &crate::cargo_domain::Resources::generic(),
        &run.dir.join("dependencies-check.sb"),
        &run.dir.join("dependencies-check.supervisor.json"),
        run.deadline,
    )?;
    let checked = run.step(
        "dependencies-check",
        check_cmd,
        crate::cargo_domain::CARGO_DOMAIN,
    )?;
    if checked.exit_code != Some(0) {
        return Err(rejected("dependency_resolution_failed"));
    }
    let resolved = crate::deps::check_resolution(&checked.stdout, &dependencies.lock)?;
    if tree_digest(&workspace)? != before_check {
        return Err(rejected("dependency_check_mutated_workspace"));
    }
    run.observe("dependencies", None)?;

    // The agent changes the copy, each adapter inside its own boundary: the
    // Codex CLI sandboxes the commands it starts; the Claude sidecar gives the
    // model file tools scoped to the copy and no command at all. For a
    // resident's verification the fixed manifest is written over the copy
    // instead, and no agent runs (#452).
    let agent_done = match (&agent_adapter, &change) {
        (Some(agent_adapter), _) => {
            let last_message = run.dir.join("agent-last-message.out");
            // The copy is still the commit's tree here, so what is read is
            // the commit's.
            let instructions =
                agent_adapter.instructions(snapshot_names, &workspace, path_scope)?;
            let agent = agent_adapter.command(
                initial,
                &crate::agent::AgentDirs {
                    workspace: &workspace,
                    target_dir: &agent_cargo.target,
                    tmp_dir: &agent_cargo.tmp,
                    cargo_home: &agent_cargo.cargo_home,
                    vendor: &vendor,
                    toolchain: &toolchain,
                    last_message: &last_message,
                    instructions: &instructions,
                },
                &run.dir,
                run.deadline,
            )?;
            let agent_receipt = run.step("agent", agent, agent_adapter.domain())?;
            let agent_events = agent_adapter.events(&agent_receipt.stdout);
            agent_adapter.failure(agent_receipt.exit_code, &agent_events)?;
            run.observe("agent", None)?;
            // The area is read-only to the agent's commands; a change there
            // means the agent reached beyond its profile, and nothing it saw
            // is carried on.
            recorded_step(run, "agent-dependencies", || {
                crate::deps::check_area(&agent_area, &dependencies.digest, false, "agent")
            })?;
            let summary = domain::regular(&last_message, 256 * 1024).unwrap_or_default();
            let summary_ref = save(&run.dir, "agent-summary.txt", &summary)?;
            Some((agent_events, instructions, summary_ref))
        }
        (None, ChangeSource::Manifest(apply)) => {
            recorded_step(run, "candidate-apply", || {
                let applied = apply(&workspace);
                let outcome = if applied.is_ok() {
                    "applied"
                } else {
                    "stopped"
                };
                (
                    json!({"schema": "kagiroi.resident.candidate_apply.v1", "outcome": outcome,
                           "acceptance_eligible": false, "release_proof": false}),
                    applied,
                )
            })?;
            None
        }
        (None, ChangeSource::Agent) => return Err(rejected("agent_work_required")),
    };

    // Record the change: scope and kind are checked before anything uses it.
    agent_git.run(run, "change-stage", &["add", "--all", "--", "."])?;
    let changed_tree = git_oid(
        &agent_git.run(run, "change-tree", &["write-tree"])?,
        &format,
    )?;
    let raw = agent_git.run(
        run,
        "change-raw",
        &[
            "diff-index",
            "--cached",
            "--raw",
            "-z",
            "--no-renames",
            "--no-abbrev",
            &base_tree,
            "--",
        ],
    )?;
    let changed = checked_changes(&raw, path_scope)?;
    // The planner must not judge a change to its own rules or code. A
    // resident's candidate is judged by what is outside it (the base
    // commit's xtask, this runtime's `cargo test`); which of the evaluator's
    // inputs it touched is recorded (A25).
    let evaluator_touched = match &change {
        ChangeSource::Agent => {
            if canonical {
                if let Some(path) = crate::canonical::planner_input_changed(&changed) {
                    return Err(rejected(format!("canonical_planner_input_changed:{path}")));
                }
            }
            Vec::new()
        }
        ChangeSource::Manifest(_) => evaluator_inputs(&changed, canonical),
    };
    let mut aliases = crate::patch::CaseAliasGuard::default();
    for path in snapshot_names.iter().chain(changed.iter()) {
        if !aliases.admit(path) {
            return Err(rejected("agent_change_case_alias"));
        }
    }
    let diff_args = [
        "diff-index",
        "--cached",
        "-p",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        &base_tree,
        "--",
    ];
    let diff = agent_git.run(run, "change-diff", &diff_args)?;
    let text = std::str::from_utf8(&diff).map_err(|_| rejected("diff_not_utf8"))?;
    if diff.is_empty()
        || diff.len() > crate::MAX_PROPOSAL_DIFF_BYTES
        || crate::patch::diff_contains_binary_patch(text)
        || crate::patch::diff_contains_symlink(text)
    {
        return Err(rejected("agent_diff_not_reviewable"));
    }
    let patch_ref = save(&run.dir, "proposal.diff", &diff)?;
    run.record_event(TaskEventV1::FileMutationPrepared {
        patch_sha256: patch_ref.sha256.clone(),
    })?;
    let facts = json!({
        "object_format": format, "base_git_tree": base_tree, "changed_paths": changed,
        "path_scope": path_scope, "patch_sha256": patch_ref.sha256,
        "evaluator_inputs_touched": evaluator_touched,
    });
    // A candidate that changes what judges it cannot pass, for either
    // profile (the agent path refuses such a change too).
    if !evaluator_touched.is_empty() {
        let mut record = facts;
        record["verification"] = json!({"profile": "rust_cargo_test", "run": false,
            "reason": "candidate_changes_its_evaluation"});
        return Ok(VerifiedEnd {
            passed: false,
            outcome: crate::resident::VerificationOutcomeV1::EvaluatorChanged,
            record,
        });
    }

    let patch_path = run.dir.join("proposal.diff");
    let patch_path = patch_path
        .to_str()
        .ok_or_else(|| rejected("patch_path_non_utf8"))?
        .to_string();
    // The recorded diff is applied independently of the agent's index and
    // the resulting tree must equal the agent's tree, so what is verified is
    // what was recorded. The canonical cycle runs in its own lane, never in
    // a Task-side copy: a Task-private index (#239 P3) does what a second
    // copy did for it. The Task's own `cargo test` runs in a second copy.
    let verified = if canonical {
        Verified::Snapshot(candidate_snapshot::CandidateSnapshot::build(
            run,
            &candidate_snapshot::Inputs {
                objects: &objects,
                format: &format,
                base_tree: &base_tree,
                changed_tree: &changed_tree,
                patch: &patch_path,
                raw: &raw,
                base_entries: &base_entries,
                names: &source_files.names,
                executable: &source_files.executable,
            },
        )?)
    } else {
        let verify_copy = run.dir.join("verify-workspace");
        materialize(
            run,
            &source_files,
            "materialize-verify",
            &verify_copy,
            Some(&source),
        )?;
        run.check_active()?;
        let verify_git = CopyGit::new(run, "verify.git", &verify_copy)?;
        verify_git.index(run, "verify", &format)?;
        // The base tree must exist in this repository too: the review diff is
        // taken against it, and it must equal the source commit's tree.
        let verify_base = git_oid(
            &verify_git.run(run, "verify-base", &["write-tree"])?,
            &format,
        )?;
        if verify_base != base_tree {
            return Err(rejected("verify_copy_tree_mismatch"));
        }
        verify_git.run(
            run,
            "verify-apply",
            &["apply", "--index", "--", &patch_path],
        )?;
        let verified_tree = git_oid(
            &verify_git.run(run, "verify-tree", &["write-tree"])?,
            &format,
        )?;
        if verified_tree != changed_tree {
            return Err(rejected("verified_tree_differs_from_agent_tree"));
        }
        Verified::Copy {
            copy: verify_copy,
            git: verify_git,
            tree: verified_tree,
        }
    };
    let verified_tree = verified.tree().to_string();
    // The Task's own `cargo test` uses the area only with the prepared
    // content and its own cargo home's configuration. The canonical cycle's
    // gates use their lane's cargo home on the same shared area, checked once
    // the cycle has recorded it (canonical_verify, the same step name).
    if let Some(area) = &verify_cargo {
        recorded_step(run, "verify-dependencies", || {
            crate::deps::check_area(
                &area.dependencies(&vendor),
                &dependencies.digest,
                true,
                "verify",
            )
        })?;
    }
    let before_verify = match &verified {
        Verified::Copy { copy, .. } => tree_digest(copy)?,
        Verified::Snapshot(snapshot) => snapshot.tree_sha256().to_string(),
    };
    let mut outside_isolation = false;
    let (verification, passed, boot_check_remaining) = if let Some(lanes_root) = &lanes_root {
        // The repository's own DevelopmentCycleV1, in a Task-owned lane; its
        // candidate-executing gates run in its isolated Seatbelt lane.
        let outcome = canonical_verify::verify(
            run,
            &canonical_verify::Subject {
                source: &source,
                lanes_root,
                commit: &req.source.commit,
                format: &format,
                patch: &patch_path,
                verified_tree: &verified_tree,
                dependencies: &dependencies.digest,
            },
        )?;
        outside_isolation = outcome.outside_isolation;
        (outcome.record, outcome.passed, outcome.boot_check_remaining)
    } else {
        // The plan made this area for exactly this profile.
        let area = verify_cargo
            .as_ref()
            .ok_or_else(|| rejected("verification_area_plan_mismatch"))?;
        let Verified::Copy { copy, .. } = &verified else {
            return Err(rejected("verification_area_plan_mismatch"));
        };
        let sandbox = crate::cargo_domain::CargoSandbox {
            workspace: copy.clone(),
            target_dir: area.target.clone(),
            tmp_dir: area.tmp.clone(),
            cargo_home: area.cargo_home.clone(),
            toolchain,
            read_only: vec![vendor.clone()],
        };
        let verify_cmd = crate::cargo_domain::cargo_command(
            &sandbox,
            &["test", "--offline", "--locked"],
            crate::cargo_domain::Artifacts::AsConfigured,
            &crate::cargo_domain::Resources::generic(),
            &run.dir.join("verify.sb"),
            &run.dir.join("verify.supervisor.json"),
            run.deadline,
        )?;
        let verified = run.step("verify", verify_cmd, crate::cargo_domain::CARGO_DOMAIN)?;
        (
            json!({"profile":"rust_cargo_test","argv":["cargo","test","--offline","--locked"],"exit_code":verified.exit_code}),
            verified.exit_code == Some(0),
            false,
        )
    };
    // The canonical profile's lane stays on disk after its lease is released.
    let lane_dir = verification["lane"]["workspace"]
        .as_str()
        .map(PathBuf::from);
    run.observe("verified", lane_dir.as_deref())?;
    // The verified code could write the copy, never the private repository;
    // the canonical gates never reach the snapshot at all, and the lane's own
    // tree was checked after the cycle (`lane-after-tree`).
    let tree_kept = match &verified {
        Verified::Snapshot(snapshot) => snapshot.sealed(run, &format)?,
        Verified::Copy { copy, .. } => before_verify == tree_digest(copy)?,
    };
    // The dependencies the verification used are still the prepared ones:
    // the shared area as it is now for the Task's own `cargo test`, or the
    // digest of the area the gate lane bound after the cycle (every accepted
    // gate left that area as it was prepared).
    let dependencies_kept = match &verify_cargo {
        Some(_) => {
            crate::deps::vendor_digest(&vendor).ok().as_deref()
                == Some(dependencies.digest.as_str())
        }
        // The owner's run used the account's own crate cache, never the
        // prepared area.
        None if outside_isolation => true,
        None => {
            verification["dependencies"]["vendor_sha256"].as_str()
                == Some(dependencies.digest.as_str())
        }
    };
    let same_tree = tree_kept && dependencies_kept;
    if boot_check_remaining && same_tree && agent_done.is_some() {
        // An agent Task stops for the cycle's own reason; the event below
        // would end it with a general one.
        return Err(crate::canonical::boot_check_refusal());
    }
    if !passed || !same_tree {
        run.record_event(TaskEventV1::VerificationCompleted { passed: false })?;
        if agent_done.is_none() {
            let mut record = facts;
            record["verification"] = verification;
            record["verified_git_tree"] = json!(verified_tree);
            record["tree_kept"] = json!(tree_kept);
            record["dependencies_kept"] = json!(dependencies_kept);
            return Ok(VerifiedEnd {
                passed: false,
                outcome: if boot_check_remaining && same_tree {
                    crate::resident::VerificationOutcomeV1::BootCheckRemaining
                } else {
                    crate::resident::VerificationOutcomeV1::Failed
                },
                record,
            });
        }
        return Err(rejected("verification_failed_or_mutated"));
    }
    let review = match &verified {
        Verified::Copy { git, .. } => git.run(run, "review-diff", &diff_args)?,
        Verified::Snapshot(snapshot) => snapshot.review_diff(run, &diff_args)?,
    };
    if review != diff {
        return Err(rejected("review_diff_differs_from_recorded_change"));
    }
    let diff_ref = save(&run.dir, "review.diff", &review)?;
    if agent_done.is_some() {
        let final_head = run.git("source-final", &source, &["rev-parse", "--verify", "HEAD"])?;
        if final_head != head {
            return Err(rejected("source_commit_drift"));
        }
        let final_status = run.git(
            "source-final-status",
            &source,
            &["status", "--porcelain=v1", "--untracked-files=normal"],
        )?;
        if !final_status.is_empty() {
            return Err(rejected("source_working_tree_drift"));
        }
    }
    run.record_event(TaskEventV1::VerificationCompleted { passed: true })?;
    // A resident's verification ends here: its run keeps the diffs, the
    // caller publishes them with its own names (#452).
    let Some((agent_events, instructions, summary_ref)) = agent_done else {
        let mut record = facts;
        record["verification"] = verification;
        record["verified_git_tree"] = json!(verified_tree);
        record["verified_tree_sha256"] = json!(before_verify);
        record["review_diff_sha256"] = json!(diff_ref.sha256);
        record["dependencies"] = json!({"schema": crate::deps::SCHEMA,
            "vendor_sha256": dependencies.digest, "resolved_packages": resolved,
            "network": "not_used"});
        return Ok(VerifiedEnd {
            passed: true,
            outcome: crate::resident::VerificationOutcomeV1::Completed,
            record,
        });
    };
    let agent_adapter = agent_adapter.ok_or_else(|| rejected("agent_work_required"))?;
    let model = agent
        .as_ref()
        .map(|(_, model)| *model)
        .ok_or_else(|| rejected("agent_work_required"))?;
    let mut artifacts = vec![json!(patch_ref), json!(diff_ref), json!(summary_ref)];
    let mut limits = vec![
        "host_diagnostic_only",
        "mcp_events_not_connected",
        "guest_not_executed",
        "human_review_required",
    ];
    if canonical {
        // The cycle's record, its timing report and its gate verdicts are
        // part of what the reviewer approves.
        artifacts.push(verification["cycle"]["artifact"].clone());
        if !verification["cycle"]["gate_timing_report"].is_null() {
            artifacts.push(verification["cycle"]["gate_timing_report"].clone());
        }
        if let Some(gates) = verification["gates"].as_array() {
            artifacts.extend(gates.iter().map(|gate| gate["verdict"].clone()));
        }
        limits.extend([
            "development_cycle_v1_native_host_diagnostic",
            "base_xtask_runs_on_host_in_trusted_lane",
        ]);
    }
    // The record is complete: reclaim the run's scratch before the review,
    // which approval and reflection read without it (#148 stage 1).
    run.close_out(&artifacts)?;
    run.observe("review", lane_dir.as_deref())?;
    let storage = run.storage_record(&config.storage);
    let verification_area = match plan.verify {
        crate::deps::VerifyConsumer::TaskCargoTest => "shared_read_only",
        crate::deps::VerifyConsumer::CanonicalGateLane => "canonical_gate_lane_read_only",
    };
    let mut review = json!({
                "schema":"kagiroi.task.review.v1", "task_id":run.id, "source":req.source,
                "storage":storage,
                "work_kind":"agent", "agent":agent_adapter.review(model, agent_events, &instructions),
                "execution_domain":crate::cargo_domain::CARGO_DOMAIN, "effect_class":"workspace_local_reversible",
                "authorization_mode":"explicit_local_task_scope", "rollback_anchor":req.source.commit,
                "patch_sha256":patch_ref.sha256, "verified_tree_sha256":before_verify,
                "object_format":format, "base_git_tree":base_tree, "verified_git_tree":verified_tree,
                "changed_paths":changed, "path_scope":path_scope,
                "dependencies":{"schema":crate::deps::SCHEMA,"source":"host_registry_cache","integrity":"sha256_equals_cargo_lock_checksum",
                    "registry_packages":dependencies.lock.registry.len(),"resolved_packages":resolved,
                    "vendor_sha256":dependencies.digest,"network":"not_used","agent_area":"shared_read_only","verification_area":verification_area,
                    "area":dependencies.vendor.parent(),"areas":plan.record()},
                "verification":verification,
                "artifacts":artifacts, "failure_reproduced":false,
                "verification_passed":true, "approval":"not_granted", "external_submission":"not_requested",
                "remaining_limits":limits,
                "guest_actual":false, "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    });
    // A verify copy is named where it was; the snapshot is reclaimed by the
    // closeout and is recorded, never offered as a workspace to read.
    match &verified {
        Verified::Copy { copy, .. } => review["workspace"] = json!(copy),
        Verified::Snapshot(snapshot) => review["candidate_snapshot"] = snapshot.record(),
    }
    run.record_event(TaskEventV1::ApprovalRequested { review })?;
    Ok(VerifiedEnd {
        passed: true,
        outcome: crate::resident::VerificationOutcomeV1::Completed,
        record: Value::Null,
    })
}

/// How a resident's verification ended (#452): its result, the run's
/// journal, and for the canonical profile what became of its lane.
pub(crate) struct ResidentVerification {
    pub result: Result<VerifiedEnd, TaskError>,
    pub journal: Vec<Value>,
    pub lane: Option<Value>,
}

/// A resident's `validate` (#452): its fixed candidate verified by the agent
/// path's verification ([`perform_agent`]), the change produced by `apply`
/// (the fixed manifest written over the base copy), in `run_dir`, with its
/// own journal. `on_change` fixes the candidate in the Task record once its
/// proposal diff exists. The canonical profile's run (`lane`) has a lane of
/// its own, retired in its home in the Task's directory.
#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_resident_candidate(
    store: &FileTaskStore,
    initial: &TaskSnapshotV1,
    run_dir: PathBuf,
    deadline: Instant,
    config: &RunnerConfig,
    lease: crate::reservation::Lease,
    apply: &dyn Fn(&Path) -> Result<(), TaskError>,
    stop: &dyn Fn() -> bool,
    on_change: Box<dyn FnOnce(&str) -> Result<(), TaskError> + '_>,
    lane: Option<LaneRun>,
) -> ResidentVerification {
    let mut run = Run::new(
        store,
        &initial.task_id,
        run_dir,
        deadline,
        initial.request.budget.max_output_bytes,
    );
    run.local = Some(LocalJournal {
        entries: std::cell::RefCell::new(Vec::new()),
        steps: std::cell::Cell::new(0),
        max_steps: initial.request.budget.max_steps,
        stop: Box::new(stop),
        on_change: std::cell::RefCell::new(Some(on_change)),
        lane,
        lane_end: std::cell::RefCell::new(None),
    });
    run.storage.lease = Some(lease.clone());
    run.storage.budget = config.storage;
    run.storage.host_ram = config.host_ram.clone();
    run.lane_cargo_bin = config.lane_cargo_bin.clone();
    let result = perform_agent(&mut run, initial, config, ChangeSource::Manifest(apply));
    if run.storage.host_ram_stages > 0 {
        settle_host_ram(store, &initial.task_id, &lease, config);
    }
    let (journal, lane) = run
        .local
        .take()
        .map(|local| (local.entries.into_inner(), local.lane_end.into_inner()))
        .unwrap_or_default();
    ResidentVerification {
        result,
        journal,
        lane,
    }
}

/// Where an agent Task's recorded diff was applied for verification.
enum Verified {
    /// A second copy (the Task's own `cargo test` runs in it).
    Copy {
        copy: PathBuf,
        git: CopyGit,
        tree: String,
    },
    /// The canonical profile's Task-private index (#239 P3).
    Snapshot(candidate_snapshot::CandidateSnapshot),
}

impl Verified {
    fn tree(&self) -> &str {
        match self {
            Self::Copy { tree, .. } => tree,
            Self::Snapshot(snapshot) => snapshot.verified_tree(),
        }
    }
}

/// Steps of an explicit-patch Task up to its review.
pub const EXPLICIT_PATCH_STEPS: u32 = 19;

fn perform(
    run: &mut Run<'_>,
    initial: &TaskSnapshotV1,
    config: &RunnerConfig,
) -> Result<(), TaskError> {
    let req = &initial.request;
    let TaskWorkV1::ExplicitPatch {
        allowed_paths,
        proposal_diff,
        verification,
        expected_failure_exit,
    } = &req.work
    else {
        return perform_agent(run, initial, config, ChangeSource::Agent).map(|_| ());
    };
    domain::interpreter(&verification.program)?;
    if verification.args.len() != 4 || verification.args[..3] != ["-I", "-S", "-B"] {
        return Err(rejected("verification_argv_not_permitted"));
    }
    let verifier = &verification.args[3];
    if !crate::patch::host_path_is_safe(verifier) {
        return Err(rejected("verifier_path_invalid"));
    }
    let changed = crate::patch::validate_candidate(proposal_diff, allowed_paths, verifier)
        .map_err(rejected)?;
    if req.budget.max_steps < EXPLICIT_PATCH_STEPS {
        return Err(rejected("task_requires_explicit_patch_steps"));
    }
    let source = fs::canonicalize(&req.source.repository)?;
    if source != Path::new(&req.source.repository) {
        return Err(rejected("source_path_not_canonical"));
    }
    run.admit()?;
    let objects = source_root(run, &source)?;
    let head = run.git("source-head", &source, &["rev-parse", "--verify", "HEAD"])?;
    if head != format!("{}\n", req.source.commit).as_bytes() {
        return Err(rejected("source_commit_stale"));
    }
    let status = run.git(
        "source-status",
        &source,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
    )?;
    if !status.is_empty() {
        return Err(rejected("source_working_tree_dirty"));
    }
    let format = object_format(run, &source)?;
    // Archive the exact commit's tree. A commit archive emits a global PAX
    // comment record; snapshots accept only ordinary directories/files.
    let tree = format!("{}^{{tree}}", req.source.commit);
    let source_files = source_tree(run, &objects, &format, &tree)?;
    let workspace = run.dir.join("workspace");
    materialize(run, &source_files, "materialize", &workspace, Some(&source))?;
    let names = &source_files.names;
    run.check_active()?;
    for path in changed.iter().chain(std::iter::once(verifier)) {
        if !names.contains(path) {
            return Err(rejected("source_file_missing_or_alias"));
        }
    }
    let vmeta = fs::metadata(workspace.join(verifier))?;
    for path in &changed {
        let meta = fs::metadata(workspace.join(path))?;
        if (meta.dev(), meta.ino()) == (vmeta.dev(), vmeta.ino()) {
            return Err(rejected("verifier_mutation_forbidden"));
        }
    }
    run.record_event(TaskEventV1::WorkspaceCreated {
        path: workspace.to_string_lossy().into_owned(),
    })?;
    run.git(
        "workspace-init",
        &workspace,
        &["init", "--quiet", &format!("--object-format={format}")],
    )?;
    write_raw_attributes(&workspace.join(".git"))?;
    // The extracted archive holds exactly the original's tracked files. Force
    // staging keeps a tracked file that the snapshot's own .gitignore matches
    // in the comparison index instead of silently dropping it. The blobs go
    // into one pack, not one loose object per file (see `STAGE_COPY`).
    run.git("workspace-stage", &workspace, STAGE_COPY)?;
    let before = source_view(&workspace, &changed, verifier)?;
    let before_ref = save(
        &run.dir,
        "source-before.json",
        &serde_json::to_vec_pretty(&before).map_err(|e| rejected(e.to_string()))?,
    )?;
    let before_cmd = domain::verifier_command(
        initial,
        &workspace,
        &run.dir.join("reproduce.sb"),
        run.deadline,
    )?;
    let reproduced = run.step("reproduce", before_cmd, "host-sandbox-seatbelt-diagnostic")?;
    if reproduced.exit_code != Some(*expected_failure_exit) {
        return Err(rejected("expected_failure_not_reproduced"));
    }
    let head = run.git(
        "source-recheck",
        &source,
        &["rev-parse", "--verify", "HEAD"],
    )?;
    if head != format!("{}\n", req.source.commit).as_bytes() {
        return Err(rejected("source_commit_drift"));
    }
    let patch_ref = save(&run.dir, "proposal.diff", proposal_diff.as_bytes())?;
    run.record_event(TaskEventV1::FileMutationPrepared {
        patch_sha256: patch_ref.sha256.clone(),
    })?;
    let patch = run.dir.join("proposal.diff");
    let patch_path = patch
        .to_str()
        .ok_or_else(|| rejected("patch_path_non_utf8"))?;
    let parsed = run.git(
        "patch-check",
        &workspace,
        &["apply", "--check", "--numstat", "-z", "--", patch_path],
    )?;
    // Git's actual parser can accept a second unified diff without another
    // `diff --git` header. Fence every parsed path before the mutating apply.
    let parsed_paths = git_numstat_paths(&parsed)?;
    if parsed_paths != changed {
        return Err(rejected("git_patch_scope_mismatch"));
    }
    run.git("patch-apply", &workspace, &["apply", "--", patch_path])?;
    let after = source_view(&workspace, &changed, verifier)?;
    let after_ref = save(
        &run.dir,
        "source-after.json",
        &serde_json::to_vec_pretty(&after).map_err(|e| rejected(e.to_string()))?,
    )?;
    let before_verify = tree_digest(&workspace)?;
    let verify_cmd = domain::verifier_command(
        initial,
        &workspace,
        &run.dir.join("verify.sb"),
        run.deadline,
    )?;
    let verified = run.step("verify", verify_cmd, "host-sandbox-seatbelt-diagnostic")?;
    let same_tree = before_verify == tree_digest(&workspace)?;
    let passed = verified.exit_code == Some(0) && same_tree;
    if !passed {
        run.record_event(TaskEventV1::VerificationCompleted { passed: false })?;
        return Err(rejected("verification_failed_or_mutated"));
    }
    let diff = run.git(
        "review-diff",
        &workspace,
        &["diff", "--no-ext-diff", "--no-textconv", "--no-color", "--"],
    )?;
    let actual = std::str::from_utf8(&diff).map_err(|_| rejected("diff_not_utf8"))?;
    let mut actual_paths =
        crate::patch::validate_candidate(actual, allowed_paths, verifier).map_err(rejected)?;
    // validate_candidate rejects duplicate paths, so the scope check compares
    // the sets; git orders the review diff by path, not by proposal order.
    actual_paths.sort();
    let mut proposed_paths = changed.clone();
    proposed_paths.sort();
    if actual_paths != proposed_paths {
        return Err(rejected("patch_result_scope_mismatch"));
    }
    let diff_ref = save(&run.dir, "review.diff", &diff)?;
    // The tree of exactly what was verified. Reflection must reproduce it.
    run.git(
        "workspace-final-stage",
        &workspace,
        &["add", "--all", "--", "."],
    )?;
    let verified_tree = git_oid(
        &run.git("workspace-tree", &workspace, &["write-tree"])?,
        &format,
    )?;
    let final_head = run.git("source-final", &source, &["rev-parse", "--verify", "HEAD"])?;
    if final_head != head {
        return Err(rejected("source_commit_drift"));
    }
    let final_status = run.git(
        "source-final-status",
        &source,
        &["status", "--porcelain=v1", "--untracked-files=normal"],
    )?;
    if !final_status.is_empty() {
        return Err(rejected("source_working_tree_drift"));
    }
    run.record_event(TaskEventV1::VerificationCompleted { passed: true })?;
    // The record is complete: reclaim the copies before the review (#148).
    run.close_out(&[
        json!(&before_ref),
        json!(&after_ref),
        json!(&patch_ref),
        json!(&diff_ref),
    ])?;
    run.record_event(
                TaskEventV1::ApprovalRequested {
            review: json!({
                "schema":"kagiroi.task.review.v1", "task_id":run.id, "source":req.source,
                "closeout":run.storage.closeout,
                "execution_domain":"host-sandbox-seatbelt-diagnostic", "effect_class":"workspace_local_reversible",
                "authorization_mode":"explicit_local_task_scope", "rollback_anchor":req.source.commit,
                "workspace":workspace, "patch_sha256":patch_ref.sha256, "verified_tree_sha256":before_verify,
                "work_kind":"explicit_patch", "object_format":format, "verified_git_tree":verified_tree,
                "changed_paths":actual_paths,
                "artifacts":[before_ref,after_ref,patch_ref,diff_ref], "failure_reproduced":true,
                "verification_passed":true, "approval":"not_granted", "external_submission":"not_requested",
                "remaining_limits":["host_diagnostic_only","mcp_events_not_connected","guest_not_executed","human_review_required"],
                "guest_actual":false, "acceptance_eligible":false,"release_proof":false,"direct_merge":false
            }),
        },
    )?;
    Ok(())
}

/// The source repository's object format; isolated copies use the same one
/// so that tree ids of identical content are identical.
/// Checks that `source` is its repository's top level and returns the
/// repository's object directory (absolute, canonical).
fn source_root(run: &mut Run<'_>, source: &Path) -> Result<PathBuf, TaskError> {
    let out = run.git(
        "source-root",
        source,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-path",
            "objects",
        ],
    )?;
    let text =
        std::str::from_utf8(&out).map_err(|_| rejected("source_repository_root_mismatch"))?;
    let mut lines = text.split_terminator('\n');
    if lines.next() != source.to_str() {
        return Err(rejected("source_repository_root_mismatch"));
    }
    let objects = lines
        .next()
        .filter(|path| path.starts_with('/') && !path.contains('\r'))
        .ok_or_else(|| rejected("source_object_directory_unresolved"))?;
    if lines.next().is_some() || !text.ends_with('\n') {
        return Err(rejected("source_object_directory_unresolved"));
    }
    let objects =
        fs::canonicalize(objects).map_err(|_| rejected("source_object_directory_unresolved"))?;
    if !objects.is_dir() {
        return Err(rejected("source_object_directory_unresolved"));
    }
    Ok(objects)
}

/// Attributes that make git's view of a file differ from its blob: files left
/// out of archives (`export-ignore`), placeholders expanded (`export-subst`)
/// and conversions of content between the blob and the working tree (`text`,
/// `eol`, `ident`, `filter`, `working-tree-encoding`).
const RAW_TREE_ATTRIBUTES: &str =
    "* -export-ignore -export-subst -text -eol -ident -filter -working-tree-encoding\n";

/// Makes a Task-private repository read and write blobs byte for byte: its
/// `info/attributes` unsets every converting attribute and takes precedence
/// over the `.gitattributes` of the tree. The copies hold the commit's exact
/// blob bytes, so staging and applying in them must not convert either.
pub(crate) fn write_raw_attributes(git_dir: &Path) -> Result<(), TaskError> {
    fs::create_dir_all(git_dir.join("info"))?;
    write_new(
        &git_dir.join("info/attributes"),
        RAW_TREE_ATTRIBUTES.as_bytes(),
    )
}

/// Most files and bytes a source tree may hold.
const MAX_SOURCE_FILES: usize = 100_000;
const MAX_SOURCE_BYTES: u64 = 2 << 30;

/// The commit's tree in a Task-private bare repository, listed and checked
/// before any file is written.
///
/// The repository reads the source's objects through an alternates entry
/// (read only; nothing is written to the source) and unsets in its own
/// `info/attributes` every attribute that would omit or convert a file
/// (`export-ignore`, `export-subst`, `text`, `eol`, `ident`, `filter`,
/// `working-tree-encoding`); that file takes precedence over every
/// `.gitattributes`. The listing admits regular files only (100644 / 100755),
/// safe ASCII names without case aliases, bounded in number and size. The
/// copies are written from it and their tree is still compared with the
/// commit's tree before anything uses them.
struct SourceTree {
    git_dir: String,
    tree: String,
    names: std::collections::BTreeSet<String>,
    /// The names the tree records executable (100755).
    executable: std::collections::BTreeSet<String>,
}

const SOURCE_ARCHIVE: &str = "archive.git";

fn source_tree(
    run: &mut Run<'_>,
    objects: &Path,
    format: &str,
    tree: &str,
) -> Result<SourceTree, TaskError> {
    let dir = run.dir.clone();
    let repository = dir.join(SOURCE_ARCHIVE);
    let git_dir = repository
        .to_str()
        .ok_or_else(|| rejected("archive_path_non_utf8"))?
        .to_string();
    let objects_text = objects
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or_else(|| rejected("source_object_directory_unresolved"))?;
    run.git(
        "archive-init",
        &dir,
        &[
            "init",
            "--bare",
            "--quiet",
            &format!("--object-format={format}"),
            &git_dir,
        ],
    )?;
    fs::create_dir_all(repository.join("objects/info"))?;
    write_new(
        &repository.join("objects/info/alternates"),
        format!("{objects_text}\n").as_bytes(),
    )?;
    write_raw_attributes(&repository)?;
    let listing = run.git(
        "source-list",
        &dir,
        &[
            "--git-dir",
            &git_dir,
            "ls-tree",
            "-r",
            "-z",
            "--format=%(objectmode) %(objectsize) %(path)",
            "--full-tree",
            tree,
        ],
    )?;
    let admitted = admit_source_listing(&listing)?;
    Ok(SourceTree {
        git_dir,
        tree: tree.to_string(),
        names: admitted.names,
        executable: admitted.executable,
    })
}

/// The files of a tree that a Task may use, checked by [`admit_source_listing`].
pub(crate) struct AdmittedLeaves {
    pub(crate) names: std::collections::BTreeSet<String>,
    pub(crate) executable: std::collections::BTreeSet<String>,
}

pub(crate) fn admit_source_listing(listing: &[u8]) -> Result<AdmittedLeaves, TaskError> {
    let mut names = std::collections::BTreeSet::new();
    let mut executable = std::collections::BTreeSet::new();
    let mut aliases = crate::patch::CaseAliasGuard::default();
    let mut total = 0u64;
    for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let record = std::str::from_utf8(record).map_err(|_| rejected("source_path_not_utf8"))?;
        // "<mode> <size> <path>"; the path may itself contain spaces.
        let mut fields = record.splitn(3, ' ');
        let (Some(mode), Some(size), Some(path)) = (fields.next(), fields.next(), fields.next())
        else {
            return Err(rejected("source_listing_unreadable"));
        };
        match mode {
            "100644" | "100755" => {}
            "120000" => return Err(rejected("source_symlink_unsupported")),
            "160000" => return Err(rejected("source_submodule_unsupported")),
            _ => return Err(rejected("source_entry_unsupported")),
        }
        // Upper case is ordinary in source trees (Cargo.toml); two names that
        // differ only in case would collide on this filesystem.
        if !crate::patch::snapshot_path_is_safe(path) {
            return Err(rejected("archive_path_forbidden"));
        }
        if !aliases.admit(path) {
            return Err(rejected("archive_case_alias"));
        }
        total = size
            .parse::<u64>()
            .ok()
            .and_then(|size| total.checked_add(size))
            .ok_or_else(|| rejected("source_listing_unreadable"))?;
        if total > MAX_SOURCE_BYTES || names.len() >= MAX_SOURCE_FILES {
            return Err(rejected("snapshot_budget_exceeded"));
        }
        if !names.insert(path.to_string()) {
            return Err(rejected("archive_duplicate_path"));
        }
        if mode == "100755" {
            executable.insert(path.to_string());
        }
    }
    Ok(AdmittedLeaves { names, executable })
}

/// A fresh directory owned by this invocation, never deserialized from a
/// path/JSON receipt. Existing paths (including old partials) are refused.
struct FreshTreeTarget {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl FreshTreeTarget {
    fn create(path: &Path) -> Result<Self, TaskError> {
        fs::create_dir(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        let metadata = fs::symlink_metadata(path)?;
        Ok(Self {
            path: path.into(),
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    fn check(&self) -> Result<(), TaskError> {
        let metadata = fs::symlink_metadata(&self.path)?;
        if !metadata.is_dir() || metadata.dev() != self.device || metadata.ino() != self.inode {
            return Err(rejected("materialize_fresh_identity_changed"));
        }
        Ok(())
    }
}

/// Writes the listed tree into `target` (created here, private and empty)
/// through the Task-private repository, so no attribute omits or converts a
/// file and the copy has no `.git`. Git records whether a file is executable
/// (100755) and the copy keeps that bit.
///
/// #195 R2: with `clone_from`, a checkout whose HEAD is the tree's commit and
/// whose working tree was found clean, the files are first made APFS clones
/// of the checkout's ([`crate::tree_clone`]); the step then has git check
/// every clone against the tree and rewrite from the objects any that
/// differs, so the copy is the tree either way. With no clone made (no
/// checkout, another volume, no clone support) the step writes the copy from
/// the objects as before. The step's `<step>.clone.json` artifact records
/// which and why.
fn materialize(
    run: &mut Run<'_>,
    source: &SourceTree,
    step: &str,
    target: &Path,
    clone_from: Option<&Path>,
) -> Result<(), TaskError> {
    run.check_active()?;
    let fresh = FreshTreeTarget::create(target)?;
    // Both copies' Git indexes and any interrupted .lock files belong to
    // the archive's scratch budget, retention and verified closeout.
    let index = run.dir.join(SOURCE_ARCHIVE).join(format!("{step}.index"));
    let cloned = match clone_from {
        Some(from) => crate::tree_clone::clone_listed(
            from,
            &fresh.path,
            source
                .names
                .iter()
                .map(|name| (name.as_str(), source.executable.contains(name))),
        ),
        None => crate::tree_clone::Cloned::not_requested("no_checkout"),
    };
    materialize_fresh(run, source, step, &fresh, &index, &cloned)
}

fn materialize_fresh(
    run: &mut Run<'_>,
    source: &SourceTree,
    step: &str,
    target: &FreshTreeTarget,
    index: &Path,
    cloned: &crate::tree_clone::Cloned,
) -> Result<(), TaskError> {
    run.check_active()?;
    target.check()?;
    let command = if cloned.files > 0 {
        check_clone_command(source, &run.dir, &target.path, index)?
    } else {
        raw_tree_command(source, &run.dir, &target.path, index)?
    };
    let dir = run.dir.clone();
    let receipt = run.step_with_artifacts(step, command, "host-trusted-git-diagnostic", |r| {
        let verified =
            (cloned.files > 0).then(|| std::str::from_utf8(&r.stdout).unwrap_or("").trim_end());
        let record = cloned.record(verified);
        Ok(vec![save(
            &dir,
            &format!("{step}.clone.json"),
            &serde_json::to_vec(&record).map_err(|e| rejected(e.to_string()))?,
        )?])
    })?;
    let checked = cloned.files == 0
        || matches!(
            receipt.stdout.as_slice(),
            b"verified_clone\n" | b"rewritten_by_git\n"
        );
    if receipt.exit_code != Some(0) || !checked {
        return Err(rejected(format!("{step}_failed")));
    }
    target.check()?;
    Ok(())
}

/// The command that checks a copy made of clones against the tree and
/// completes it ([`crate::tree_clone::CHECK_CLONE_SCRIPT`]), with the same
/// repository, index and environment as [`raw_tree_command`].
fn check_clone_command(
    source: &SourceTree,
    cwd: &Path,
    target: &Path,
    index: &Path,
) -> Result<Command, TaskError> {
    let text = |path: &Path| {
        path.to_str()
            .map(str::to_string)
            .ok_or_else(|| rejected("materialize_path_non_utf8"))
    };
    let mut command = domain::git_script_command(
        cwd,
        crate::tree_clone::CHECK_CLONE_SCRIPT,
        &[&source.git_dir, &text(target)?, &source.tree],
    );
    command.env("GIT_INDEX_FILE", text(index)?);
    Ok(command)
}

fn raw_tree_command(
    source: &SourceTree,
    cwd: &Path,
    target: &Path,
    index: &Path,
) -> Result<Command, TaskError> {
    let text = |path: &Path| {
        path.to_str()
            .map(str::to_string)
            .ok_or_else(|| rejected("materialize_path_non_utf8"))
    };
    let target_text = text(target)?;
    let index = text(index)?;
    let mut command = domain::git_command(
        cwd,
        &[
            "--git-dir",
            &source.git_dir,
            "--work-tree",
            &target_text,
            "read-tree",
            "--reset",
            "-u",
            &source.tree,
        ],
    );
    command.env("GIT_INDEX_FILE", &index);
    Ok(command)
}

fn object_format(run: &mut Run<'_>, source: &Path) -> Result<String, TaskError> {
    let format = run.git(
        "source-format",
        source,
        &["rev-parse", "--show-object-format"],
    )?;
    match format.as_slice() {
        b"sha1\n" => Ok("sha1".into()),
        b"sha256\n" => Ok("sha256".into()),
        _ => Err(rejected("source_object_format_unsupported")),
    }
}

/// One object id printed by git, checked against the object format.
pub(crate) fn git_oid(bytes: &[u8], format: &str) -> Result<String, TaskError> {
    let text = std::str::from_utf8(bytes).map_err(|_| rejected("git_oid_invalid"))?;
    let oid = text.strip_suffix('\n').unwrap_or(text);
    let length = if format == "sha256" { 64 } else { 40 };
    if oid.len() != length
        || !oid
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(rejected("git_oid_invalid"));
    }
    Ok(oid.to_string())
}

fn git_numstat_paths(bytes: &[u8]) -> Result<Vec<String>, TaskError> {
    if bytes.is_empty() || bytes.last() != Some(&0) {
        return Err(rejected("git_patch_numstat_invalid"));
    }
    let mut paths = Vec::new();
    for record in bytes[..bytes.len() - 1].split(|byte| *byte == 0) {
        let text =
            std::str::from_utf8(record).map_err(|_| rejected("git_patch_numstat_invalid"))?;
        let parts: Vec<_> = text.split('\t').collect();
        if parts.len() != 3
            || parts[..2]
                .iter()
                .any(|n| n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()))
            || !crate::patch::host_path_is_safe(parts[2])
            || paths.iter().any(|old| old == parts[2])
        {
            return Err(rejected("git_patch_numstat_invalid"));
        }
        paths.push(parts[2].to_string());
    }
    Ok(paths)
}

fn source_view(
    workspace: &Path,
    changed: &[String],
    verifier: &str,
) -> Result<BTreeMap<String, String>, TaskError> {
    let mut files = BTreeMap::new();
    for path in changed
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(verifier))
    {
        files.insert(
            path.into(),
            String::from_utf8(regular(&workspace.join(path), 1024 * 1024)?)
                .map_err(|_| rejected("source_not_utf8"))?,
        );
    }
    Ok(files)
}

/// The sha256 of a regular file, read in chunks (a copy may hold files of
/// several MiB). Never follows a symlink, never blocks on a FIFO, and refuses
/// hard links like [`regular`].
fn file_sha256(path: &Path) -> Result<String, TaskError> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| rejected(e.to_string()))?;
    let meta = file.metadata().map_err(|e| rejected(e.to_string()))?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(rejected("copy_entry_not_regular"));
    }
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| rejected(e.to_string()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// A digest of a copy as git records it: every file's path, content and git
/// mode. Git keeps only whether a regular file is executable (100755 when the
/// owner-execute bit is set, else 100644), so a `chmod` that git would record
/// changes the digest and one it ignores does not.
fn tree_digest(root: &Path) -> Result<String, TaskError> {
    entries_digest(&tree_entries(root)?)
}

/// The entries [`tree_digest`] hashes: `<git mode> <content sha256>` by
/// relative path. The canonical candidate snapshot keeps the base copy's
/// entries and applies the change to them (#239 P3).
fn tree_entries(root: &Path) -> Result<BTreeMap<String, String>, TaskError> {
    fn walk(
        root: &Path,
        dir: &Path,
        files: &mut BTreeMap<String, String>,
    ) -> Result<(), TaskError> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path == root.join(".git") {
                continue;
            }
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                walk(root, &path, files)?;
            } else if !meta.is_file() {
                // A FIFO, socket, device or symlink left by an agent or a
                // test is refused before anything opens it.
                return Err(rejected("copy_entry_not_regular"));
            } else {
                let content = file_sha256(&path)?;
                let mode = if meta.mode() & 0o100 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                files.insert(
                    path.strip_prefix(root)
                        .map_err(|e| rejected(e.to_string()))?
                        .to_string_lossy()
                        .into_owned(),
                    format!("{mode} {content}"),
                );
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files)?;
    Ok(files)
}

/// The SHA-256 of [`tree_entries`]' JSON: the `verified_tree_sha256` form.
fn entries_digest(entries: &BTreeMap<String, String>) -> Result<String, TaskError> {
    Ok(sha256(
        &serde_json::to_vec(entries).map_err(|e| rejected(e.to_string()))?,
    ))
}

/// A designated branch is a new local ref under `refs/heads/`. The name is
/// deliberately narrower than git's own rules: lowercase, no leading dash, no
/// `..`, no empty or dot components, no `.lock` component.
pub fn designated_branch_is_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-' | b'/')
        })
        && name.split('/').all(|part| {
            !part.is_empty()
                && !part.starts_with(['.', '-'])
                && !part.ends_with('.')
                && !part.ends_with(".lock")
        })
        && !name.contains("..")
}

fn approval_field<'a>(body: &'a Value, key: &str) -> Result<&'a Value, TaskError> {
    body.get(key)
        .ok_or_else(|| rejected(format!("approval_{key}_missing")))
}

/// Records an exact approval. The operator must restate the reviewed task
/// sequence, the review diff digest, the source commit and the branch to
/// create; every value is checked against the replayed log and the
/// re-verified artifact bytes before the approval event is appended with a
/// compare-and-swap on that same sequence. No effect happens here.
pub fn approve(store: &FileTaskStore, id: &str, body: &Value) -> Result<TaskSnapshotV1, TaskError> {
    approve_with_presence(store, id, body, None)
}

/// An owner presence record for this approval: a `kagiroi.owner_presence.v1`
/// record for `approve_reflection` whose binding digest is the one of exactly
/// these four values and this Task. The host verified the WebAuthn assertion
/// before the call; the runtime recomputes the binding so a record made for
/// other values never enters an approval (#445 review).
fn owner_presence_record(id: &str, body: &Value, record: &Value) -> Result<(), TaskError> {
    let binding = crate::presence::PresenceBinding::approval(id, body)
        .ok_or_else(|| rejected("approval_owner_presence_binding_mismatch"))?;
    crate::presence::record_matches(record, &binding).map_err(|reason| {
        rejected(match reason {
            "owner_presence_binding_mismatch" => "approval_owner_presence_binding_mismatch",
            _ => "approval_owner_presence_invalid",
        })
    })
}

/// [`approve`] with the owner's presence (#445): with a record, the approval
/// keeps it as `owner_presence` and its authorization mode says so; without
/// one it is exactly [`approve`]. The four approval values and every check of
/// them are the same either way.
pub fn approve_with_presence(
    store: &FileTaskStore,
    id: &str,
    body: &Value,
    presence: Option<Value>,
) -> Result<TaskSnapshotV1, TaskError> {
    if let Some(record) = &presence {
        owner_presence_record(id, body, record)?;
    }
    const KEYS: [&str; 4] = [
        "approved_sequence",
        "review_diff_sha256",
        "source_commit",
        "target_branch",
    ];
    let object = body
        .as_object()
        .ok_or_else(|| rejected("approval_object_required"))?;
    if object.len() != KEYS.len() || !KEYS.iter().all(|key| object.contains_key(*key)) {
        return Err(rejected("approval_fields_exact_set_required"));
    }
    let sequence = approval_field(body, "approved_sequence")?
        .as_u64()
        .ok_or_else(|| rejected("approval_sequence_invalid"))?;
    let digest = approval_field(body, "review_diff_sha256")?
        .as_str()
        .ok_or_else(|| rejected("approval_digest_invalid"))?;
    let commit = approval_field(body, "source_commit")?
        .as_str()
        .ok_or_else(|| rejected("approval_commit_invalid"))?;
    let branch = approval_field(body, "target_branch")?
        .as_str()
        .ok_or_else(|| rejected("approval_branch_invalid"))?;
    if !designated_branch_is_valid(branch) {
        return Err(rejected("approval_branch_invalid"));
    }
    let snapshot = store.load(id)?;
    // Approving an external resident Task needs the owner's presence for
    // exactly these values (#452): without a record nothing is written.
    if matches!(snapshot.request.work, TaskWorkV1::ExternalResident { .. }) && presence.is_none() {
        return Err(rejected("presence_required"));
    }
    if snapshot.state != TaskState::AwaitingApproval || snapshot.cancel_requested {
        return Err(rejected("approval_requires_awaiting_approval"));
    }
    if snapshot.sequence != sequence {
        return Err(rejected("approval_sequence_stale"));
    }
    if snapshot.request.source.commit != commit {
        return Err(rejected("approval_source_commit_mismatch"));
    }
    let reviewed = review_diff_name(&snapshot);
    let review = artifacts_for_snapshot(store, &snapshot)?
        .into_iter()
        .find(|artifact| artifact.name == reviewed)
        .ok_or_else(|| rejected("approval_review_diff_missing"))?;
    if review.sha256 != digest {
        return Err(rejected("approval_review_diff_digest_mismatch"));
    }
    let tree_bound = snapshot.events.iter().rev().any(|event| {
        matches!(&event.payload, TaskEventV1::ApprovalRequested { review }
            if review.get("verified_git_tree").and_then(Value::as_str).is_some())
    });
    if !tree_bound {
        return Err(rejected("review_verified_tree_missing"));
    }
    if snapshot
        .request
        .budget
        .max_steps
        .saturating_sub(snapshot.steps_started)
        < REFLECTION_STEPS
    {
        return Err(rejected("approval_step_budget_insufficient"));
    }
    let mut approval = json!({
        "schema": "kagiroi.task.approval.v1", "task_id": id,
        "approved_sequence": sequence, "review_diff_sha256": digest,
        "source_commit": commit, "target_branch": branch,
        "target_ref": format!("refs/heads/{branch}"),
        "approver": "local_loopback_operator",
        "authorization_mode": "exact_local_operator_approval",
        "effect_class": "repository_ref_create_only",
        "working_tree_effect": false, "push": false, "pull_request": false,
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    });
    if let Some(record) = presence {
        approval["authorization_mode"] = json!("exact_local_operator_approval_with_owner_presence");
        approval["owner_presence"] = record;
    }
    store.append(id, sequence, TaskEventV1::ApprovalGranted { approval })
}

/// The review diff a Task's latest review shows: `review.diff` for an agent
/// Task, the artifact its review names for a resident's fixed candidate
/// (each verification keeps its own, #452).
fn review_diff_name(snapshot: &TaskSnapshotV1) -> String {
    snapshot
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => Some(
                review["review_diff"]["name"]
                    .as_str()
                    .unwrap_or("review.diff")
                    .to_string(),
            ),
            _ => None,
        })
        .unwrap_or_else(|| "review.diff".into())
}

fn granted_approval(snapshot: &TaskSnapshotV1) -> Option<&Value> {
    snapshot
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalGranted { approval } => Some(approval),
            _ => None,
        })
}

/// Turns an approved review into the designated branch without touching the
/// original working tree, index or HEAD: a private index is built from the
/// source commit plus the re-verified review diff, committed with the source
/// commit as its only parent, and published with a create-only ref update.
pub fn reflect_task(store: &FileTaskStore, id: &str) -> Result<TaskSnapshotV1, TaskError> {
    dispatch_reflection(store, id)?.into_snapshot()
}

pub fn dispatch_reflection(store: &FileTaskStore, id: &str) -> Result<DispatchOutcome, TaskError> {
    dispatch_reflection_with_stop(store, id, &DISPATCH_RUNNING, false)
}

/// The reflection of an approved Task. A server that requires the owner's
/// presence for every approval passes `presence_required`: an approval
/// granted without presence and not confirmed with a registered passkey
/// since is held under the run lock too, not only by the caller's check, and
/// nothing is written (#445 review).
pub fn dispatch_reflection_with_stop(
    store: &FileTaskStore,
    id: &str,
    stop: &Arc<AtomicBool>,
    presence_required: bool,
) -> Result<DispatchOutcome, TaskError> {
    dispatch_locked_with_stop(store, id, stop, |dir, initial| {
        if !reflection_ready(&initial) {
            return Ok(DispatchOutcome::Finished(initial));
        }
        if presence_required && crate::presence::reflection_held(&initial, &dir, store.root()) {
            return Err(rejected("reflection_held_approval_without_owner_presence"));
        }
        let deadline =
            Instant::now() + Duration::from_millis(initial.request.budget.max_wall_time_ms);
        let mut run = Run::new(
            store,
            id,
            dir,
            deadline,
            initial.request.budget.max_output_bytes,
        );
        run.start_stop = Some(stop.clone());
        let outcome = reflect(&mut run, &initial);
        if run.start_stopped {
            return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
        }
        complete_reflection(store, id, outcome).map(DispatchOutcome::Finished)
    })
}

/// Only an approval with no later event is a reflection that never started.
pub fn reflection_ready(task: &TaskSnapshotV1) -> bool {
    task.state == TaskState::Applying
        && task.active_step.is_none()
        && matches!(
            task.events.last().map(|event| &event.payload),
            Some(TaskEventV1::ApprovalGranted { .. })
        )
}

/// Records how a reflection ended. When it succeeded the designated ref
/// exists; if the completion cannot be recorded (a cancellation requested
/// after the last check, a failed write), the outcome is settled from the ref
/// like any reflection that stopped, so the created branch is never left
/// unrecorded.
pub fn complete_reflection(
    store: &FileTaskStore,
    id: &str,
    outcome: Result<Value, TaskError>,
) -> Result<TaskSnapshotV1, TaskError> {
    match outcome {
        Ok(reflection) => match append(store, id, TaskEventV1::TaskCompleted { reflection }) {
            Ok(done) => Ok(done),
            Err(error) => settle_reflection_error(store, id, &error),
        },
        Err(error) => settle_reflection_error(store, id, &error),
    }
}

/// The quarantine reason for a designated ref this Task created whose
/// reflection was not recorded as completed, with the way to remove it.
fn created_ref_reason(target_ref: &str, commit: &str, cancel_requested: bool, why: &str) -> String {
    let cancel = if cancel_requested {
        " after a cancellation was requested"
    } else {
        ""
    };
    format!(
        "reflection_ref_created_but_not_completed: {target_ref} exists at {commit} with this Task's verified tree, but the reflection stopped{cancel} ({why}). Keep the branch, or remove it with `git update-ref -d {target_ref} {commit}`."
    )
}

/// Ends a reflection that stopped with an error (a cancellation included). If
/// the designated ref already exists as this Task created it, that effect is
/// recorded with its rollback in a quarantine; it is never reported as a
/// cancellation or failure as if nothing had happened.
pub fn settle_reflection_error(
    store: &FileTaskStore,
    id: &str,
    error: &TaskError,
) -> Result<TaskSnapshotV1, TaskError> {
    let latest = store.load(id)?;
    if latest.state.is_terminal() {
        return Ok(latest);
    }
    let event = if latest.active_step.is_some() {
        TaskEventV1::TaskQuarantined {
            reason: format!("effect_outcome_unknown:{error}"),
        }
    } else {
        match observe_designated_ref(&latest) {
            Ok((target_ref, DesignatedRef::Ours { commit })) => TaskEventV1::TaskQuarantined {
                reason: created_ref_reason(
                    &target_ref,
                    &commit,
                    latest.cancel_requested,
                    &error.to_string(),
                ),
            },
            // Whether the branch was created is unknown: never a plain
            // failure or cancellation.
            Err(why) => TaskEventV1::TaskQuarantined {
                reason: format!("reflection_outcome_unknown: {why} ({error})"),
            },
            Ok(_) if latest.cancel_requested => TaskEventV1::TaskCancelled,
            Ok(_) => TaskEventV1::TaskFailed {
                reason: error.to_string(),
            },
        }
    };
    append(store, id, event)
}

/// What an approved Task's designated ref points at.
enum DesignatedRef {
    Absent,
    /// The commit this Task's reflection creates: the verified tree, the
    /// source commit as only parent, and a message naming this Task and its
    /// approved sequence.
    Ours {
        commit: String,
    },
    Foreign {
        commit: String,
    },
}

const DESIGNATED_REF_UNREADABLE: &str = "designated_ref_unreadable";

/// Reads the designated ref of an approved Task with the trusted git
/// invocation. Fails when the approval or the verified tree is missing, or
/// when git cannot tell whether the ref exists.
fn observe_designated_ref(task: &TaskSnapshotV1) -> Result<(String, DesignatedRef), &'static str> {
    let approval = granted_approval(task).ok_or("approval_missing")?;
    let branch = approval["target_branch"].as_str().unwrap_or("");
    if !designated_branch_is_valid(branch) {
        return Err("approval_branch_invalid");
    }
    let verified_tree = task
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => review
                .get("verified_git_tree")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .ok_or("review_verified_tree_missing")?;
    let target_ref = format!("refs/heads/{branch}");
    let source = Path::new(&task.request.source.repository);
    // A ref that does not exist is Absent (rev-parse --quiet exits 1); git
    // that cannot run or fails otherwise leaves the ref unread, never Absent.
    let git = |args: &[&str]| -> Result<std::process::Output, &'static str> {
        domain::git_command(source, args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|_| DESIGNATED_REF_UNREADABLE)
    };
    let text = |output: &std::process::Output| {
        String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_string()
    };
    let found = git(&[
        "rev-parse",
        "--verify",
        "--quiet",
        "--end-of-options",
        &format!("{target_ref}^{{commit}}"),
    ])?;
    let commit = match found.status.code() {
        Some(0) => text(&found),
        Some(1) => return Ok((target_ref, DesignatedRef::Absent)),
        _ => return Err(DESIGNATED_REF_UNREADABLE),
    };
    let read = |args: &[&str]| -> Result<String, &'static str> {
        let output = git(args)?;
        if !output.status.success() {
            return Err(DESIGNATED_REF_UNREADABLE);
        }
        Ok(text(&output))
    };
    let tree = read(&["rev-parse", "--verify", &format!("{commit}^{{tree}}")])?;
    let parents = read(&["rev-list", "--parents", "-n", "1", &commit])?;
    let message = read(&["log", "-1", "--format=%B", &commit])?;
    let expected_parents = format!("{commit} {}", task.request.source.commit);
    let ours = tree == verified_tree
        && parents == expected_parents
        && message.starts_with(&format!("kagiroi task {}:", task.task_id))
        && message.contains(&format!(
            "Approved sequence: {}",
            approval["approved_sequence"]
        ));
    Ok((
        target_ref,
        if ours {
            DesignatedRef::Ours { commit }
        } else {
            DesignatedRef::Foreign { commit }
        },
    ))
}

fn reflect(run: &mut Run<'_>, initial: &TaskSnapshotV1) -> Result<Value, TaskError> {
    let approval = granted_approval(initial)
        .cloned()
        .ok_or_else(|| rejected("approval_missing"))?;
    let text = |key: &str| {
        approval[key]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| rejected(format!("approval_{key}_missing")))
    };
    let branch = text("target_branch")?;
    let commit = text("source_commit")?;
    let digest = text("review_diff_sha256")?;
    if !designated_branch_is_valid(&branch) || commit != initial.request.source.commit {
        return Err(rejected("approval_record_invalid"));
    }
    // The verified tree recorded with the review: the commit must contain
    // exactly that content, whatever happens to files after verification.
    let verified_tree = initial
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => review
                .get("verified_git_tree")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .ok_or_else(|| rejected("review_verified_tree_missing"))?;
    // Read and re-verify the reviewed bytes once, then hand git a private copy
    // of exactly those bytes, never the artifact path itself.
    let reviewed = review_diff_name(initial);
    let review = artifacts_for_snapshot(run.store, initial)?
        .into_iter()
        .find(|artifact| artifact.name == reviewed && artifact.sha256 == digest)
        .ok_or_else(|| rejected("approval_review_diff_digest_mismatch"))?;
    let reviewed = verify_ref(&run.dir, &review)?;
    let private_diff = run.dir.join(format!("reflect-{}.diff", initial.sequence));
    run.check_start()?;
    // Reflection crosses its execution boundary at this first private write,
    // before StepStarted. Any later Busy or failed write must not trigger retry.
    write_new(&private_diff, &reviewed)?;
    let source = fs::canonicalize(&initial.request.source.repository)?;
    if source != Path::new(&initial.request.source.repository) {
        return Err(rejected("source_path_not_canonical"));
    }
    let index = run.dir.join("reflect.index");
    if fs::symlink_metadata(&index).is_ok() {
        return Err(rejected("reflect_index_exists"));
    }
    let index_path = index
        .to_str()
        .ok_or_else(|| rejected("reflect_index_path_non_utf8"))?
        .to_string();
    let diff_path = private_diff
        .to_str()
        .ok_or_else(|| rejected("review_diff_path_non_utf8"))?
        .to_string();
    let private_index = [("GIT_INDEX_FILE", index_path.as_str())];
    run.git_env(
        "reflect-read-tree",
        &source,
        &["read-tree", &commit],
        &private_index,
    )?;
    run.git_env(
        "reflect-apply",
        &source,
        &["apply", "--cached", "--", &diff_path],
        &private_index,
    )?;
    let tree = run.git_env(
        "reflect-write-tree",
        &source,
        &["write-tree"],
        &private_index,
    )?;
    let tree = String::from_utf8(tree)
        .map_err(|_| rejected("reflect_tree_not_utf8"))?
        .trim()
        .to_string();
    // Object ids follow the repository's hash (SHA-1: 40, SHA-256: 64 hex).
    let oid_ok =
        |oid: &str| oid.len() == commit.len() && oid.bytes().all(|b| b.is_ascii_hexdigit());
    if !oid_ok(&tree) {
        return Err(rejected("reflect_tree_invalid"));
    }
    if tree != verified_tree {
        return Err(rejected("reflect_tree_differs_from_verified_tree"));
    }
    let message = format!(
        "kagiroi task {}: {}\n\nReviewed diff sha256:{}\nApproved sequence: {}\n",
        initial.task_id,
        initial.request.intent.lines().next().unwrap_or(""),
        digest,
        approval["approved_sequence"],
    );
    let identity = [
        ("GIT_AUTHOR_NAME", "Kagiroi Task Runtime"),
        ("GIT_AUTHOR_EMAIL", "task-runtime@kagiroi.invalid"),
        ("GIT_COMMITTER_NAME", "Kagiroi Task Runtime"),
        ("GIT_COMMITTER_EMAIL", "task-runtime@kagiroi.invalid"),
    ];
    let created = run.git_env(
        "reflect-commit-tree",
        &source,
        &["commit-tree", &tree, "-p", &commit, "-m", &message],
        &identity,
    )?;
    let created = String::from_utf8(created)
        .map_err(|_| rejected("reflect_commit_not_utf8"))?
        .trim()
        .to_string();
    if !oid_ok(&created) {
        return Err(rejected("reflect_commit_invalid"));
    }
    let target_ref = format!("refs/heads/{branch}");
    // Create-only: an all-zero old value makes git refuse an existing branch.
    let zero = "0".repeat(commit.len());
    run.git(
        "reflect-update-ref",
        &source,
        &["update-ref", "--no-deref", &target_ref, &created, &zero],
    )?;
    let published = run.git(
        "reflect-verify",
        &source,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{target_ref}^{{commit}}"),
        ],
    )?;
    if published != format!("{created}\n").as_bytes() {
        return Err(rejected("reflect_ref_verification_failed"));
    }
    let _ = fs::remove_file(&index);
    let mut reflection = json!({
        "schema": "kagiroi.task.reflection.v1", "task_id": initial.task_id,
        "target_branch": branch, "target_ref": target_ref, "commit": created,
        "tree": tree, "parent": commit, "review_diff_sha256": digest,
        "approved_sequence": approval["approved_sequence"],
        "effect_class": "repository_ref_create_only", "working_tree_effect": false,
        "rollback": format!("git update-ref -d {target_ref} {created}"),
        "push": false, "pull_request": false,
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    });
    // An approval granted without the owner's passkey that the owner later
    // confirmed with one (#445 review): the confirmation enters the record.
    if let Some(confirmation) = crate::presence::confirmation(initial, &run.dir, run.store.root()) {
        reflection["owner_presence_confirmation"] = confirmation;
    }
    Ok(reflection)
}

/// The repository's HEAD commit and whether its working tree is clean, read
/// with the same trusted git invocation the runner uses. Informational: a
/// Task re-checks both before any effect.
pub fn source_head(repository: &Path) -> Value {
    let run = |args: &[&str]| -> Result<Vec<u8>, &'static str> {
        let output = domain::git_command(repository, args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|_| "git_unavailable")?;
        if !output.status.success() {
            return Err("git_failed");
        }
        Ok(output.stdout)
    };
    let head = run(&["rev-parse", "--verify", "HEAD"]).and_then(|bytes| {
        let text = String::from_utf8(bytes).map_err(|_| "git_failed")?;
        let oid = text.trim_end().to_string();
        if matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(oid)
        } else {
            Err("head_invalid")
        }
    });
    let status = run(&["status", "--porcelain=v1", "--untracked-files=normal"]);
    match (head, status) {
        (Ok(commit), Ok(status)) => json!({"commit": commit, "clean": status.is_empty()}),
        (Err(error), _) | (_, Err(error)) => {
            json!({"commit": null, "clean": false, "error": error})
        }
    }
}

/// Ends a Task whose cancellation was requested while no step was running and
/// no runner owns it (for example an approved Task whose reflection had not
/// started). Nothing is in flight, so the cancellation completes, unless the
/// Task is approved and its designated ref already exists as its reflection
/// creates it: that branch is recorded with its rollback in a quarantine. An
/// approved Task whose ref cannot be read is quarantined, never cancelled.
/// Returns `None` when another runner holds the Task or there is nothing to
/// end.
pub fn finalize_cancelled(
    store: &FileTaskStore,
    id: &str,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    let dir = store.task_dir(id)?;
    let Ok(_lease) = domain::run_lock(&dir) else {
        return Ok(None);
    };
    let task = store.load(id)?;
    if task.state.is_terminal() || !task.cancel_requested || task.active_step.is_some() {
        return Ok(None);
    }
    // An external resident Task closes its open operations first (#444).
    if matches!(task.request.work, TaskWorkV1::ExternalResident { .. })
        && granted_approval(&task).is_none()
    {
        return crate::resident::close_cancelled(store, id);
    }
    let event = if granted_approval(&task).is_some() {
        match observe_designated_ref(&task) {
            Ok((target_ref, DesignatedRef::Ours { commit })) => TaskEventV1::TaskQuarantined {
                reason: created_ref_reason(
                    &target_ref,
                    &commit,
                    true,
                    "the cancellation was completed while no runner held the Task",
                ),
            },
            Ok(_) => TaskEventV1::TaskCancelled,
            Err(why) => TaskEventV1::TaskQuarantined {
                reason: format!("reflection_outcome_unknown_after_cancel_request: {why}"),
            },
        }
    } else {
        TaskEventV1::TaskCancelled
    };
    // Compare-and-swap on the sequence just read: a step that starts in
    // between makes this append fail instead of ending a running effect.
    store.append(id, task.sequence, event).map(Some)
}

pub fn recover_interrupted(store: &FileTaskStore) -> Result<Vec<TaskSnapshotV1>, TaskError> {
    recover_interrupted_report(store).map(|report| report.recovered)
}

/// What restart recovery did: the Tasks it recorded an end or a step for,
/// and the external resident Tasks it held (#444). A held Task's own recovery
/// failed; it is left as it is, with a fixed code, and recovery goes on with
/// the other Tasks, so one such Task never stops a server from starting.
#[derive(Debug, Default)]
pub struct RecoveryReport {
    pub recovered: Vec<TaskSnapshotV1>,
    pub held: Vec<(String, &'static str)>,
}

pub fn recover_interrupted_report(store: &FileTaskStore) -> Result<RecoveryReport, TaskError> {
    // Enumeration carries identities only, never a state decision that can go
    // stale before the execution lease is acquired. Two verdicts cannot go
    // stale: a terminal record accepts no further event, and a record this
    // reader does not verify is kept as it is, with no recovery effect and
    // no run lock (#138 PR2-reader).
    let ids = store
        .inventory()?
        .into_iter()
        .filter_map(|(id, readability)| match readability {
            crate::store::TaskReadability::Verified(task) if !task.state.is_terminal() => Some(id),
            _ => None,
        })
        .collect();
    recover_candidates(store, ids)
}

fn recover_candidates(
    store: &FileTaskStore,
    ids: Vec<String>,
) -> Result<RecoveryReport, TaskError> {
    let mut report = RecoveryReport::default();
    for id in ids {
        let dir = store.task_dir(&id)?;
        // Never quarantine another live owner. No PID-based signal/retry on recovery.
        let _guard = match domain::run_lock(&dir) {
            Ok(guard) => guard,
            Err(TaskError::Busy) => continue,
            Err(error) => return Err(error),
        };
        // Cancellation does not take the run lock. A sequence conflict requires
        // a fresh classification, not re-appending the old decision to new history.
        let mut outcome = Err(TaskError::Busy);
        for _ in 0..4 {
            outcome = recover_locked(store, &id, &mut report.held);
            if !matches!(outcome, Err(TaskError::SequenceConflict { .. })) {
                break;
            }
        }
        match outcome {
            Ok(Some(task)) => report.recovered.push(task),
            Ok(None) => {}
            // Changed since it was listed into a record this reader does
            // not verify: nothing more is written to it.
            Err(error) if error.unreadable_class().is_some() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(report)
}

fn recover_locked(
    store: &FileTaskStore,
    id: &str,
    held: &mut Vec<(String, &'static str)>,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    let task = store.load(id)?;
    // An external resident Task waits for its residents: restart recovery
    // decides its open operations instead of quarantining it (#444). If that
    // fails, the Task is held as it is and recovery goes on. A reflection
    // after its approval is recovered like any other below.
    if matches!(task.request.work, TaskWorkV1::ExternalResident { .. })
        && granted_approval(&task).is_none()
    {
        return match crate::resident::recover_resident_task(store, id) {
            Ok(recovered) => Ok(recovered),
            Err(error) => {
                held.push((id.to_string(), error.code()));
                Ok(None)
            }
        };
    }
    if task.state.is_terminal()
        || matches!(
            task.state,
            TaskState::Submitted | TaskState::AwaitingApproval
        )
        || reflection_ready(&task)
    {
        return Ok(None);
    }
    if granted_approval(&task).is_some() {
        return reconcile_reflection(store, &task).map(Some);
    }
    store
        .append(
            id,
            task.sequence,
            TaskEventV1::TaskQuarantined {
                reason: "restart_interrupted_effect_outcome_unknown_no_retry".into(),
            },
        )
        .map(Some)
}

/// A reflection interrupted by a restart: the only external effect is the
/// designated ref. If it exists as this Task creates it (the verified tree,
/// the source commit as only parent, a message naming this Task and its
/// approved sequence), the reflection is recorded as complete; with a
/// cancellation requested meanwhile it is quarantined with its rollback
/// instead. No ref with a cancellation requested completes the cancellation.
/// Anything else is quarantined with the observed state and the recovery
/// procedure. Nothing is retried, and every outcome is a permitted terminal
/// record, so recovery never blocks the server from starting.
fn reconcile_reflection(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
) -> Result<TaskSnapshotV1, TaskError> {
    // An interrupted step is closed with an explicit unknown outcome first.
    let mut task = task.clone();
    if let Some(step) = task.active_step.clone() {
        task = store.append(
            &task.task_id,
            task.sequence,
            TaskEventV1::ToolCompleted {
                step,
                receipt: json!({"outcome": "outcome_unknown", "child_reaped": false,
                                "interrupted_by_restart": true, "exit_code": null,
                                "acceptance_eligible": false, "release_proof": false}),
            },
        )?;
    }
    let quarantine = |reason: String| {
        store.append(
            &task.task_id,
            task.sequence,
            TaskEventV1::TaskQuarantined { reason },
        )
    };
    let (target_ref, observed) = match observe_designated_ref(&task) {
        Ok(observed) => observed,
        Err(why) => {
            return quarantine(format!(
                "restart_reflection_record_incomplete: {why}; inspect the Task record and its designated ref"
            ));
        }
    };
    let commit = match observed {
        DesignatedRef::Absent if task.cancel_requested => {
            // Nothing was reflected. A requested cancellation simply completes.
            return store.append(&task.task_id, task.sequence, TaskEventV1::TaskCancelled);
        }
        DesignatedRef::Absent => {
            return quarantine(format!(
                "restart_reflection_interrupted_ref_absent: {target_ref} does not exist, so the reviewed change was not reflected. Submit a new Task to reflect it again. If {target_ref} appears later, check it with `git log -1 {target_ref}` and remove it with `git update-ref -d {target_ref} <commit>` if it is not wanted."
            ));
        }
        DesignatedRef::Foreign { commit } => {
            return quarantine(format!(
                "restart_reflection_ref_mismatch: {target_ref} exists at {commit} but its tree, parent or message does not match this Task's verified tree. It was not recorded as reflected. Inspect it with `git log -1 {commit}`; remove it with `git update-ref -d {target_ref} {commit}` if it is not wanted."
            ));
        }
        DesignatedRef::Ours { commit } => commit,
    };
    // A cancellation requested while the reflection ran cannot be followed by
    // a completion record, yet the branch exists with the verified tree. The
    // operator decides whether to keep it.
    if task.cancel_requested {
        return quarantine(format!(
            "restart_reflection_completed_after_cancel_request: {target_ref} exists at {commit} with this Task's verified tree, but a cancellation was requested while the reflection ran. It is not recorded as completed. Keep the branch, or remove it with `git update-ref -d {target_ref} {commit}`."
        ));
    }
    let approval = granted_approval(&task).cloned().unwrap_or(Value::Null);
    let tree = task
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalRequested { review } => review.get("verified_git_tree").cloned(),
            _ => None,
        })
        .unwrap_or(Value::Null);
    let mut reflection = json!({
        "schema": "kagiroi.task.reflection.v1", "task_id": task.task_id,
        "target_branch": approval["target_branch"], "target_ref": target_ref, "commit": commit,
        "tree": tree, "parent": task.request.source.commit,
        "review_diff_sha256": approval["review_diff_sha256"],
        "approved_sequence": approval["approved_sequence"],
        "effect_class": "repository_ref_create_only", "working_tree_effect": false,
        "rollback": format!("git update-ref -d {target_ref} {commit}"),
        "recovered_after_restart": true,
        "recovery_check": "ref_tree_parent_and_message_matched",
        "push": false, "pull_request": false,
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    });
    // The owner's later confirmation of an approval granted without presence
    // enters this record as it enters an uninterrupted one (#445 review).
    if let Some(confirmation) = store
        .task_dir(&task.task_id)
        .ok()
        .and_then(|dir| crate::presence::confirmation(&task, &dir, store.root()))
    {
        reflection["owner_presence_confirmation"] = confirmation;
    }
    let completed = store.append(
        &task.task_id,
        task.sequence,
        TaskEventV1::TaskCompleted { reflection },
    );
    // Recovery must end in a permitted terminal record, never block startup.
    match completed {
        Err(TaskError::InvalidTransition(reason)) => quarantine(format!(
            "restart_reflection_completion_not_recordable: {target_ref} exists at {commit} with the verified tree, but completion could not be recorded ({reason}). Keep the branch, or remove it with `git update-ref -d {target_ref} {commit}`."
        )),
        other => other,
    }
}

pub fn artifacts(store: &FileTaskStore, id: &str) -> Result<Vec<ArtifactRefV1>, TaskError> {
    artifacts_for_snapshot(store, &store.load(id)?)
}

/// The artifact references a record commits to, without reading the files.
pub fn artifact_refs(snapshot: &TaskSnapshotV1) -> Result<Vec<ArtifactRefV1>, TaskError> {
    let mut refs: BTreeMap<String, ArtifactRefV1> = BTreeMap::new();
    for event in &snapshot.events {
        for item in &event.evidence_refs {
            if let Some(old) = refs.insert(item.name.clone(), item.clone()) {
                if &old != item {
                    return Err(rejected("artifact_reference_conflict"));
                }
            }
        }
    }
    Ok(refs.into_values().collect())
}

pub fn artifacts_for_snapshot(
    store: &FileTaskStore,
    snapshot: &TaskSnapshotV1,
) -> Result<Vec<ArtifactRefV1>, TaskError> {
    let refs = artifact_refs(snapshot)?;
    let dir = store.task_dir(&snapshot.task_id)?;
    for item in &refs {
        verify_ref(&dir, item)?;
    }
    Ok(refs)
}

/// One artifact's bytes, verified against the reference in `snapshot`. Only
/// that file is read; the others are verified when they are requested.
pub fn read_artifact_for_snapshot(
    store: &FileTaskStore,
    snapshot: &TaskSnapshotV1,
    name: &str,
) -> Result<Vec<u8>, TaskError> {
    let item = artifact_refs(snapshot)?
        .into_iter()
        .find(|r| r.name == name)
        .ok_or(TaskError::NotFound)?;
    verify_ref(&store.task_dir(&snapshot.task_id)?, &item)
}

fn verify_ref(dir: &Path, item: &ArtifactRefV1) -> Result<Vec<u8>, TaskError> {
    if !crate::patch::path_is_safe(&item.name) || item.name.contains('/') {
        return Err(rejected("artifact_name_forbidden"));
    }
    let bytes = regular(&dir.join(&item.name), MAX_ARTIFACT)?;
    if bytes.len() as u64 != item.bytes || sha256(&bytes) != item.sha256 {
        return Err(rejected("artifact_digest_mismatch"));
    }
    Ok(bytes)
}

pub fn read_artifact(store: &FileTaskStore, id: &str, name: &str) -> Result<Vec<u8>, TaskError> {
    let refs = artifacts(store, id)?;
    let item = refs
        .iter()
        .find(|r| r.name == name)
        .ok_or(TaskError::NotFound)?;
    verify_ref(&store.task_dir(id)?, item)
}

#[cfg(test)]
#[path = "dispatch_recovery_tests.rs"]
mod dispatch_recovery_tests;

#[cfg(test)]
mod tree_digest_tests {
    use super::tree_digest;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    // #141 review: a build script or test that only changes the executable
    // bit of a file in the verified copy must change the digest, or the
    // branch would record a mode the verification never used.
    #[test]
    fn the_git_executable_bit_is_part_of_the_digest() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        let mode = |path: &str, mode: u32| {
            fs::set_permissions(root.join(path), fs::Permissions::from_mode(mode)).unwrap()
        };
        mode("Cargo.toml", 0o600);
        mode("src/lib.rs", 0o600);
        let base = tree_digest(root).unwrap();

        mode("Cargo.toml", 0o700);
        let executable = tree_digest(root).unwrap();
        assert_ne!(executable, base, "100644 -> 100755 with the same content");
        mode("Cargo.toml", 0o600);
        assert_eq!(tree_digest(root).unwrap(), base);

        // Bits git does not record leave the digest as it is.
        mode("src/lib.rs", 0o640);
        assert_eq!(tree_digest(root).unwrap(), base);
        mode("src/lib.rs", 0o610);
        assert_eq!(tree_digest(root).unwrap(), base);
    }

    // #141 review: a FIFO a test leaves in the verified copy must be refused
    // at once; opening it for reading would block the worker for ever.
    #[test]
    fn a_fifo_left_in_the_copy_is_refused_without_blocking() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();
        let fifo = std::ffi::CString::new(root.join("left.fifo").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(tree_digest(&root).map_err(|e| e.to_string()));
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("tree_digest must not block on a FIFO");
        assert!(
            result.unwrap_err().ends_with("copy_entry_not_regular"),
            "a FIFO is not part of a copy"
        );
    }
}

#[cfg(test)]
mod agent_change_tests {
    use super::checked_changes;

    fn raw(records: &[(&str, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (meta, path) in records {
            bytes.extend_from_slice(meta.as_bytes());
            bytes.push(0);
            bytes.extend_from_slice(path.as_bytes());
            bytes.push(0);
        }
        bytes
    }

    const Z: &str = "0000000000000000000000000000000000000000";
    const A: &str = "1111111111111111111111111111111111111111";

    #[test]
    fn verification_inputs_keep_their_root_and_component_boundaries() {
        for (path, cycle, cargo) in [
            ("xtask/src/lib.rs", true, false),
            ("xtaskish/src/lib.rs", false, false),
            ("scripts/kagiroi_dev_cycle.py", true, false),
            ("scripts/other.py", false, false),
            ("Cargo.toml", true, true),
            ("pkg/Cargo.lock", false, true),
            ("pkg/build.rs", false, true),
            (".cargo/config.toml", true, true),
            ("pkg/.cargo/config.toml", false, true),
            ("pkg/.cargo2/config.toml", false, false),
            ("rust-toolchain.toml", true, true),
            ("pkg/rust-toolchain", false, true),
        ] {
            let files = [path.to_owned()];
            let matched = |profile| !super::evaluator_inputs(&files, profile).is_empty();
            assert_eq!((matched(true), matched(false)), (cycle, cargo), "{path}");
        }
    }

    #[test]
    fn only_regular_file_changes_inside_the_scope_are_accepted() {
        let scope = vec!["src".to_string()];
        let ok = raw(&[
            (&format!(":100644 100644 {A} {A} M"), "src/lib.rs"),
            (&format!(":000000 100644 {Z} {A} A"), "src/new.rs"),
            (&format!(":100644 000000 {A} {Z} D"), "src/old.rs"),
        ]);
        assert_eq!(
            checked_changes(&ok, &scope).unwrap(),
            vec!["src/lib.rs", "src/new.rs", "src/old.rs"]
        );
        for (meta, path, reason) in [
            (
                format!(":000000 120000 {Z} {A} A"),
                "src/link",
                "agent_change_kind_not_permitted",
            ),
            (
                format!(":000000 160000 {Z} {A} A"),
                "src/sub",
                "agent_change_kind_not_permitted",
            ),
            (
                format!(":100644 100644 {A} {A} M"),
                "build.rs",
                "agent_change_outside_scope",
            ),
            // The scope is a path prefix on component boundaries.
            (
                format!(":100644 100644 {A} {A} M"),
                "srcx/lib.rs",
                "agent_change_outside_scope",
            ),
            (
                format!(":100644 100644 {A} {A} M"),
                "src/../x",
                "agent_change_outside_scope",
            ),
        ] {
            let error = checked_changes(&raw(&[(&meta, path)]), &scope).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("task_rejected: {reason}"),
                "{path}"
            );
        }
        assert_eq!(
            checked_changes(b"", &scope).unwrap_err().to_string(),
            "task_rejected: agent_produced_no_change"
        );
    }
}
