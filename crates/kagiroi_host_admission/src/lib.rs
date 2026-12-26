//! The host RAM admission ledger (#195): its policy, file format and lock,
//! entries, queue of waiters and the rules that release them.
//!
//! The host's RAM is shared by every runner, session and cycle on it, so a
//! grant must come from one arbiter that accounts the whole host. This is
//! that arbiter: a ledger under `$HOME/.kagiroi/host-ram` that every user of
//! it on the host reads and writes under one exclusive lock. Admission and
//! accounting are one step: under the lock the ledger is settled, what the
//! entries hold is summed, and the new entry is durably recorded before the
//! stage starts.
//!
//! ```text
//! budget     = hw.memsize × budget_permille / 1000
//! held       = sum of bytes over every entry in the ledger
//! admitted  iff  held + requested <= budget
//! ```
//!
//! An unknown `hw.memsize` admits nothing. An entry belongs to one Task (its
//! store, by identity), one dispatch generation and one stage
//! (`xtask_producer_build` or `development_cycle`). The diagnostic entry is
//! an entry of kind `diagnostic`, at most one, so a diagnostic gate and the
//! Tasks share one budget. Only the holder of the Task's run lock creates or
//! ends its entries, and only for its own generation: an entry of a newer
//! generation refuses an older one. The ledger is a set, not a counter:
//! releasing twice removes nothing the second time, and a crash at any point
//! leaves either the entry or no entry.
//!
//! This crate reads no Task record and does not link the Task runtime.
//! Whether the owner of an entry or a waiter is gone is asked of the caller
//! ([`Host`]); the caller's own run is described by what its record says
//! ([`RunEnd`]). Everything else (the policy, the file, the lock, tickets,
//! the order of admission, holds and releases) is decided here, the same
//! for every caller.
//!
//! Waiting is first come, first served. Every heavy-stage request gets a
//! ticket from the ledger (tickets only grow, never reused); its retries keep
//! it, and a Task's next stage is a new request with a new ticket at the
//! back. A request that does not get in waits in the ledger's queue with its
//! Task, stage, bytes, process and boot session. The queue is admitted from
//! its head as far as the budget goes: a request gets in only inside the
//! longest prefix of the queue that fits, that is when what is held, plus
//! the bytes of every older live waiter, plus its own, is within the budget.
//! Several waiters get in at once when the room for several frees, each
//! without waiting for the ones ahead to take theirs first. Admission stops
//! at the first waiter that does not fit, so nothing passes it: no backfill,
//! and the head cannot be starved, since every later request counts the
//! head's bytes before its own and is refused while the head does not fit.
//! The diagnostic entry, which never waits, is admitted only behind the room
//! of every live waiter. The head polls every 250 ms; a waiter behind it
//! backs off but wakes as soon as the ledger changes (it reads the ledger's
//! revision without the lock every 250 ms), so room that frees is taken
//! within about 250 ms by every waiter it fits. A waiter leaves the queue
//! when it is admitted, cancelled, timed out or refused for good, and when
//! its owner is provably gone: another boot session, a newer dispatch of its
//! Task, or what the caller's [`Host::probe_waiter_owner`] proves (its
//! process gone, its Task's run lock free). A waiter whose owner can be
//! proven neither live nor gone is kept with the reason and reported, but it
//! is not a live waiter: it blocks no one, so a dead waiter never holds the
//! queue. A live one is never removed by anyone but itself.
//!
//! Task entries, broker/bootstrap roots, internal child allocations and the
//! queue share `kagiroi.host_ram.ledger.v4`. Every heavy root uses one ticket
//! sequence; children subdivide their parent without adding host bytes.
//! Feedback has a finite carve-out inside the same budget (disabled by default).
//! [`managed`] verifies typed owner/parent relations at grant and spawn edges.
//! The queue is part of the ledger's contract (`kagiroi.host_ram.ledger.v4`).
//! The ledger keeps its place and file name across contracts, so a reader
//! of the earlier contract finds this ledger and refuses it
//! (`host_ram_contract_mismatch`) instead of admitting past the queue, and
//! this one refuses a ledger of the earlier contract the same way. There is
//! no converter between contracts, and [`replace_policy`] does not migrate one.
//!
//! Changing the policy is an operation, not a runtime decision. No entry in
//! the ledger does not mean that no Task is running: a Task between its
//! stages holds no entry. The operation is: stop new dispatch; let the
//! running Tasks finish; confirm that the ledger holds no entry and no
//! waiter and that the Tasks hold no storage reservation; replace the
//! policy ([`replace_policy`], which checks under the ledger's lock that the
//! ledger still holds the expected old policy and no entry or waiter); start
//! the runners of the new policy. Nothing here deletes an entry whose end is
//! unknown, and there is no force or reset that does.
//!
//! An entry whose owner is gone is settled like a storage reservation: the
//! caller's [`Host::settle_task_owner`] says whether every child of the run
//! is known to have ended (released), a child's end is unknown (kept, with
//! the reason, because that child may still use the memory) or the owner may
//! still act (kept). The diagnostic entry's owner holds a lock of its own and
//! has no record: a lost owner whose entry never started a child releases
//! it, one whose gate had started keeps it. Only a different boot session
//! proves that no process of the stage is left; a wall-clock time is never
//! taken for a restart.
//!
//! A broker root has one more end. A flight that is killed leaves its root
//! and child grants behind, and only the next flight of the same checkout
//! would retire them; in a checkout nobody uses again they would hold their
//! bytes until a restart while every later flight waits. So each admission
//! also asks the caller about every root of this boot
//! ([`Host::managed_family_lost`]): when the caller observes that the root's
//! owner and the process of each child grant are gone and that nothing the
//! flight started still runs, the family is removed in one ledger write
//! (`owner_lost_no_process_remains`). The default answer keeps the root, and
//! a broker number that merely disappeared is not that observation.
//!
//! One policy per host. The ledger records the policy it admits under
//! ([`Policy`]: contract version, budget share, per-stage bytes, controller
//! headroom, per-job estimate), bound by the first writer. A caller whose
//! policy differs is refused (`host_ram_policy_mismatch`), and a ledger
//! written under another contract is refused (`host_ram_contract_mismatch`);
//! neither shares the ledger. A new caller does not get a budget of its own:
//! it takes entries from this ledger under its policy. The policy changes
//! only by [`replace_policy`], and only while the ledger holds no entry and
//! no waiter (the operation is above). The wait for room
//! (`admission_wait_ms`) and the ledger's place are not part of it.
//!
//! The diagnostic entry ([`DiagnosticEntry`]) is in one of three states: not
//! started (no child was started under it: released when its owner ends it,
//! drops it or is lost), started and ended with a confirmed end (released),
//! or started with an end that is not known (kept and held with the reason:
//! neither its owner's `Drop` nor `reconcile` releases it, because a child
//! may still use the memory; only a different boot session ends it). `start`
//! records the start durably before the grant is handed out.
//!
//! Admission is between cooperating users of this ledger; a stage's use is
//! never measured against its entry. The stage sizes are estimates.
pub mod cargo_jobs;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub mod managed;
pub mod migration;
#[cfg(feature = "process-observation")]
pub mod process_observation;
pub mod termination;

/// The arbiter's identity in grant records.
pub const ARBITER: &str = "kagiroi.host_ram.ledger.v4";
/// The ledger contract: Task and broker roots, parent/child grants and one
/// FIFO. Older contracts are refused; admission never migrates them.
pub const SCHEMA: &str = "kagiroi.host_ram.ledger.v4";
pub const ADMISSION_SCHEMA: &str = "kagiroi.host_ram.admission.v2";
/// The contract of [`Policy`]: what its fields mean and how admission, the
/// stage stops and the gate grant derive from them. A different version is
/// a different contract, refused rather than mixed.
pub const POLICY_CONTRACT: &str = "kagiroi.host_ram.policy.v3";
/// The approved host concurrency ceiling. Feedback reserves part of these
/// same roots; reducing stage bytes never silently adds execution slots.
pub const DEFAULT_MAX_ROOT_GRANTS: u32 = 4;
/// A configured ceiling still shares the bounded ledger and byte budget.
pub const MAX_ROOT_GRANTS: u32 = MAX_ENTRIES as u32;
/// The ledger's lock, in the ledger directory.
pub const LOCK_FILE: &str = "ledger.lock";
/// The ledger's place, the same for every contract: a reader of another
/// contract must find it there and refuse it, never start a second ledger.
pub const LEDGER_FILE: &str = "ledger.v1.json";
const TEMP_PREFIX: &str = "ledger.v1.json.tmp.";
/// Held by the diagnostic entry's owner for as long as it holds the entry.
const DIAGNOSTIC_OWNER_LOCK: &str = "diagnostic-heavy-gate.lock";
const MAX_LEDGER_BYTES: u64 = 1 << 20;
/// Four concurrent Tasks hold one entry each; the rest is room for stale
/// generations being settled and the diagnostic entry.
const MAX_ENTRIES: usize = 64;
/// Releases kept for diagnosis. They are history, never an input to admission.
const MAX_RELEASED: usize = 32;
/// Replaced policies kept for diagnosis.
const MAX_REPLACED_POLICIES: usize = 8;
/// Stages waiting at once; one more is refused (retryable) without a ticket.
const MAX_WAITERS: usize = 64;
const LOCK_WAIT: Duration = Duration::from_secs(10);
const FIRST_PAUSE: Duration = Duration::from_millis(250);
const LONGEST_PAUSE: Duration = Duration::from_secs(15);
/// How often the head of the queue tries again, and how often a waiter
/// behind it looks whether the ledger changed.
const HEAD_POLL: Duration = Duration::from_millis(250);
static SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// The most one Task stage may hold: the observed-memory stop a whole Task
/// lane gets (32 GiB). A stage's entry becomes its tree's stop, so it never
/// exceeds the lane's.
pub const MAX_STAGE_BYTES: u64 = 32 << 30;
/// What a cycle keeps for its controller and its broker while one of its
/// gates runs (the policy's `controller_headroom_bytes`).
pub const CONTROLLER_HEADROOM_BYTES: u64 = 4 << 30;
/// The most the diagnostic entry may hold: one isolated gate's maximum, the
/// lane less the controller's headroom.
pub const MAX_DIAGNOSTIC_BYTES: u64 = MAX_STAGE_BYTES - CONTROLLER_HEADROOM_BYTES;
/// The memory budgeted per Cargo job of a granted gate (the policy's
/// `per_job_memory_bytes`, an estimate).
pub const PER_JOB_MEMORY_BYTES: u64 = 2 << 30;

/// The share of `hw.memsize` the ledger hands out by default. On the 64 GiB
/// development host this is 48 GiB: four concurrent Tasks (the parallelism
/// target) at [`DEFAULT_STAGE_BYTES`] each, with 16 GiB left to the OS, the
/// interactive sessions and every process the ledger does not account.
pub const DEFAULT_BUDGET_PERMILLE: u32 = 750;
/// What one Task holds in either heavy stage by default, an estimate: the
/// largest observed isolated gate (`cargo test --package xtask`, 14 jobs)
/// peaked at 7.39 GiB sampled tree residency, rounded up to an 8 GiB gate,
/// plus [`CONTROLLER_HEADROOM_BYTES`] for the cycle controller and its
/// broker. The producer build's own peak was not measured; it compiles the
/// same xtask graph without running its tests and is given the same size.
pub const DEFAULT_STAGE_BYTES: u64 = 12 << 30;
/// How long a stage waits for room before it is blocked by default: about
/// one other Task's cycle.
pub const DEFAULT_ADMISSION_WAIT_MS: u64 = 15 * 60 * 1000;

/// Why a ledger operation failed. Each variant has the meaning of the Task
/// runtime's error of the same name, so a caller can map it one to one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmissionError {
    /// A typed refusal: the reason.
    Rejected(String),
    /// The ledger, or what it names, does not hold together.
    Corrupt(String),
    /// The ledger's lock was not free within its wait, or a file was
    /// replaced while it was read.
    Busy,
    NotFound,
    Io(String),
    UnsafePath(String),
    BudgetExceeded(String),
}

impl AdmissionError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Rejected(_) => "host_admission_rejected",
            Self::Corrupt(_) => "host_admission_corrupt",
            Self::Busy => "host_admission_busy",
            Self::NotFound => "host_admission_not_found",
            Self::Io(_) => "host_admission_io",
            Self::UnsafePath(_) => "host_admission_unsafe_path",
            Self::BudgetExceeded(_) => "host_admission_budget_exceeded",
        }
    }
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.code())?;
        match self {
            Self::Rejected(message)
            | Self::Corrupt(message)
            | Self::Io(message)
            | Self::UnsafePath(message)
            | Self::BudgetExceeded(message) => write!(f, ": {message}"),
            Self::Busy | Self::NotFound => Ok(()),
        }
    }
}

impl std::error::Error for AdmissionError {}

impl From<std::io::Error> for AdmissionError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn rejected(reason: impl Into<String>) -> AdmissionError {
    AdmissionError::Rejected(reason.into())
}

/// The host policy a caller admits under, with the place of its ledger and
/// how long it waits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostRamConfig {
    /// The ledger directory. `None` is `$HOME/.kagiroi/host-ram`, the one
    /// every runner, session and cycle on the host shares; a cycle verifies
    /// its grant only against that one. Another directory is for tests.
    pub ledger_dir: Option<PathBuf>,
    /// The share of `hw.memsize` the ledger hands out, per mille.
    pub budget_permille: u32,
    /// What the producer build (`cargo build --package xtask --bin xtask`)
    /// holds; its tree's observed-memory stop.
    pub xtask_producer_build_bytes: u64,
    /// What the DevelopmentCycleV1 holds; its tree's observed-memory stop.
    /// Its isolated gates get this less [`CONTROLLER_HEADROOM_BYTES`].
    pub development_cycle_bytes: u64,
    /// How long a stage waits for room before `host_ram_admission_timeout`.
    pub admission_wait_ms: u64,
    /// Bounded room inside the same host budget; disabled until an explicit policy switch.
    pub feedback: managed::FeedbackPolicy,
    /// Total legacy + managed roots, including the reserved feedback roots.
    pub max_root_grants: u32,
}

impl Default for HostRamConfig {
    fn default() -> Self {
        Self {
            ledger_dir: None,
            budget_permille: DEFAULT_BUDGET_PERMILLE,
            xtask_producer_build_bytes: DEFAULT_STAGE_BYTES,
            development_cycle_bytes: DEFAULT_STAGE_BYTES,
            admission_wait_ms: DEFAULT_ADMISSION_WAIT_MS,
            feedback: managed::FeedbackPolicy::disabled(),
            max_root_grants: DEFAULT_MAX_ROOT_GRANTS,
        }
    }
}

impl HostRamConfig {
    /// Refuses a policy outside the lane budget (`host_ram_config_invalid`).
    pub fn validate(&self) -> Result<(), AdmissionError> {
        if !self.policy().valid() {
            return Err(rejected("host_ram_config_invalid"));
        }
        Ok(())
    }

    /// The ledger directory this caller uses.
    pub fn dir(&self) -> Result<PathBuf, AdmissionError> {
        match &self.ledger_dir {
            Some(dir) => Ok(dir.clone()),
            None => default_dir(),
        }
    }

    /// What `stage` holds.
    pub fn stage_bytes(&self, stage: Stage) -> u64 {
        self.policy().stage_bytes(stage)
    }

    /// The host policy this caller admits under: its own budget share and
    /// stage sizes, with the headroom and per-job estimate it was built with.
    pub fn policy(&self) -> Policy {
        Policy {
            contract: POLICY_CONTRACT.into(),
            budget_permille: self.budget_permille,
            xtask_producer_build_bytes: self.xtask_producer_build_bytes,
            development_cycle_bytes: self.development_cycle_bytes,
            controller_headroom_bytes: CONTROLLER_HEADROOM_BYTES,
            per_job_memory_bytes: PER_JOB_MEMORY_BYTES,
            feedback: self.feedback.clone(),
            max_root_grants: self.max_root_grants,
        }
    }

    /// The configuration as admission records name it.
    pub fn record(&self) -> Value {
        json!({
            "policy": self.policy(),
            "admission_wait_ms": self.admission_wait_ms,
            "stage_bytes_basis": "estimate: observed sampled peaks plus controller headroom, not an upper bound",
        })
    }
}

/// The one budget policy of a host's ledger. Every runner, session and cycle
/// that uses the ledger must hold the same one: the ledger records it, and a
/// different one is refused, never mixed in.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// [`POLICY_CONTRACT`].
    pub contract: String,
    /// The share of `hw.memsize` the ledger hands out, per mille.
    pub budget_permille: u32,
    /// What the producer build holds.
    pub xtask_producer_build_bytes: u64,
    /// What the DevelopmentCycleV1 holds.
    pub development_cycle_bytes: u64,
    /// What the cycle keeps for its controller: its gates get the cycle's
    /// entry less this.
    pub controller_headroom_bytes: u64,
    /// The memory budgeted per Cargo job of a granted gate (an estimate).
    pub per_job_memory_bytes: u64,
    pub feedback: managed::FeedbackPolicy,
    pub max_root_grants: u32,
}

impl Policy {
    fn valid(&self) -> bool {
        let stage = |bytes: u64| (1..=MAX_STAGE_BYTES).contains(&bytes);
        self.contract == POLICY_CONTRACT
            && (1..=1000).contains(&self.budget_permille)
            && stage(self.xtask_producer_build_bytes)
            && stage(self.development_cycle_bytes)
            && self.development_cycle_bytes > self.controller_headroom_bytes
            && self.per_job_memory_bytes > 0
            && self.feedback.valid()
            && (1..=MAX_ROOT_GRANTS).contains(&self.max_root_grants)
            && self.feedback.max_roots < self.max_root_grants
    }

    pub fn heavy_root_limit(&self) -> usize {
        self.max_root_grants.saturating_sub(self.feedback.max_roots) as usize
    }

    /// What a Task entry of `stage` holds under this policy.
    pub fn stage_bytes(&self, stage: Stage) -> u64 {
        match stage {
            Stage::XtaskProducerBuild => self.xtask_producer_build_bytes,
            Stage::DevelopmentCycle => self.development_cycle_bytes,
            Stage::Diagnostic => 0,
        }
    }
}

/// A policy the ledger was bound to before [`replace_policy`] (diagnosis).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReplacedPolicy {
    #[serde(with = "migration::historical_policy")]
    pub policy: Policy,
    /// The ledger revision that replaced it.
    pub replaced_at_revision: u64,
    pub at_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// `cargo build --package xtask --bin xtask` by the lane's broker.
    XtaskProducerBuild,
    /// The canonical DevelopmentCycleV1 with its isolated gates.
    DevelopmentCycle,
    /// The host's one diagnostic heavy gate ([`diagnostic_entry`]).
    Diagnostic,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Self::XtaskProducerBuild => "xtask_producer_build",
            Self::DevelopmentCycle => "development_cycle",
            Self::Diagnostic => "diagnostic",
        }
    }
}

/// The Task that holds an entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskOwner {
    pub store_root: String,
    /// Device and inode of the store root: a store put in its place later is
    /// not this one.
    pub store_identity: (u64, u64),
    pub task_id: String,
    pub dispatch_generation: u64,
    /// The canonical lane checkout the stage runs in.
    pub lane: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    /// Names the entry: a lease, a handoff and a release refer to it.
    pub grant_id: String,
    pub stage: Stage,
    pub bytes: u64,
    /// `None` only for the diagnostic entry.
    pub task: Option<TaskOwner>,
    pub owner_pid: u32,
    /// Only a different session proves a restart; an absent one proves nothing.
    pub boot_session: Option<String>,
    /// Informational only: no decision reads it.
    pub created_unix_ms: u64,
    /// The budget it was admitted against (diagnosis).
    pub budget_bytes: u64,
    /// Why an entry whose owner is gone is still counted.
    pub hold: Option<String>,
    /// Only for the diagnostic entry: whether its gate was started.
    pub diagnostic_child: Option<DiagnosticChild>,
    /// The ticket a Task entry was admitted with (diagnosis); `None` only
    /// for the diagnostic entry, which never waits.
    pub ticket: Option<u64>,
}

impl Entry {
    /// Whether the host restarted since the entry was made: only a different
    /// boot session proves it.
    pub fn restarted(&self, host: &dyn Host) -> bool {
        restarted_since(&self.boot_session, host)
    }
}

/// A Task stage waiting for room, in the ledger's queue.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Waiter {
    /// Its place: given from the ledger's `next_ticket`, never reused.
    pub ticket: u64,
    pub stage: Stage,
    /// What it asks for: its stage's bytes under the ledger's policy.
    pub bytes: u64,
    pub task: TaskOwner,
    /// The runner process that waits, holding its Task's run lock.
    pub owner_pid: u32,
    /// Only a different session proves a restart; an absent one proves nothing.
    pub boot_session: Option<String>,
    /// Informational only: no decision reads it.
    pub enqueued_unix_ms: u64,
    /// Why a waiter whose owner is neither provably live nor provably gone
    /// is kept. Such a waiter keeps its ticket and is reported, but it is not
    /// a live waiter: it blocks no one.
    pub hold: Option<String>,
}

/// A waiter that left the queue (diagnosis; never an input to admission).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RemovedWaiter {
    pub ticket: u64,
    pub stage: Stage,
    pub task_id: String,
    pub dispatch_generation: u64,
    /// `admitted`, or why it left without an entry.
    pub reason: String,
    pub at_unix_ms: u64,
}

/// Where the diagnostic entry's gate is. Only an entry that never started a
/// child, or whose child's end was confirmed, may end.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticChild {
    /// No child was started under the entry: no process can use its memory.
    NotStarted,
    /// A child was, or may have been, started under the entry.
    Started,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Released {
    pub grant_id: String,
    pub stage: Stage,
    pub bytes: u64,
    pub task_id: Option<String>,
    pub dispatch_generation: Option<u64>,
    pub reason: String,
    pub at_unix_ms: u64,
}

/// The ledger file (`kagiroi.host_ram.ledger.v4`). Read it with
/// [`read_stored`]; it is written only under its lock, by this crate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Ledger {
    pub schema: String,
    /// Grows with every durable change.
    pub revision: u64,
    /// The policy every entry was admitted under.
    pub policy: Policy,
    pub replaced_policies: Vec<ReplacedPolicy>,
    /// The ticket the next request is given. It only grows.
    pub next_ticket: u64,
    pub entries: Vec<Entry>,
    /// Stages waiting for room, oldest ticket first.
    pub waiters: Vec<Waiter>,
    pub released: Vec<Released>,
    /// Waiters that left the queue, kept for diagnosis.
    pub removed_waiters: Vec<RemovedWaiter>,
    /// Broker/bootstrap roots use this same budget and ticket counter.
    pub managed_roots: Vec<managed::RootGrant>,
    pub managed_waiters: Vec<managed::RootWaiter>,
    /// Internal subdivisions, never added to host held_bytes.
    pub child_grants: Vec<managed::ChildGrant>,
    pub managed_history: Vec<managed::History>,
}

impl Ledger {
    /// The ledger a first writer binds to `policy`.
    pub fn empty(policy: Policy) -> Self {
        Self {
            schema: SCHEMA.into(),
            revision: 0,
            policy,
            replaced_policies: Vec::new(),
            next_ticket: 1,
            entries: Vec::new(),
            waiters: Vec::new(),
            released: Vec::new(),
            removed_waiters: Vec::new(),
            managed_roots: Vec::new(),
            managed_waiters: Vec::new(),
            child_grants: Vec::new(),
            managed_history: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), AdmissionError> {
        let mut ids = std::collections::BTreeSet::new();
        let mut keys = std::collections::BTreeSet::new();
        let mut tickets = std::collections::BTreeSet::new();
        let mut waiting = std::collections::BTreeSet::new();
        let issued = |ticket: u64| (1..self.next_ticket).contains(&ticket);
        let sound = self.schema == SCHEMA
            && self.policy.valid()
            && self.entries.len() + self.managed_roots.len() <= MAX_ENTRIES
            && self.root_count() <= self.policy.max_root_grants as usize
            && self.heavy_root_count() <= self.policy.heavy_root_limit()
            && self.waiters.len() + self.managed_waiters.len() <= MAX_WAITERS
            && self.released.len() <= MAX_RELEASED
            && self.removed_waiters.len() <= MAX_RELEASED
            && self.replaced_policies.len() <= MAX_REPLACED_POLICIES
            // The queue is in ticket order; every ticket was issued and names
            // one waiter or one entry; a stage of a Task's run waits once.
            && self
                .waiters
                .windows(2)
                .all(|pair| pair[0].ticket < pair[1].ticket)
            && self.waiters.iter().all(|waiter| {
                issued(waiter.ticket)
                    && tickets.insert(waiter.ticket)
                    && waiter.stage != Stage::Diagnostic
                    && waiter.bytes == self.policy.stage_bytes(waiter.stage)
                    && waiter.owner_pid >= 1
                    && waiter.task.dispatch_generation >= 1
                    && waiting.insert((
                        waiter.task.store_identity,
                        waiter.task.task_id.as_str(),
                        waiter.task.dispatch_generation,
                        waiter.stage.name(),
                    ))
            })
            && self.entries.iter().all(|entry| {
                (entry.stage == Stage::Diagnostic) == entry.ticket.is_none()
                    && entry
                        .ticket
                        .is_none_or(|ticket| issued(ticket) && tickets.insert(ticket))
            })
            && self
                .entries
                .iter()
                .filter(|entry| entry.task.is_none())
                .count()
                <= 1
            && self.entries.iter().all(|entry| {
                ids.insert(entry.grant_id.as_str())
                    && !entry.grant_id.is_empty()
                    && (1..=MAX_STAGE_BYTES).contains(&entry.bytes)
                    && (entry.stage == Stage::Diagnostic) == entry.task.is_none()
                    && (entry.stage == Stage::Diagnostic) == entry.diagnostic_child.is_some()
                    // Every Task entry holds what its stage holds under the
                    // ledger's policy; the diagnostic one at most a gate's maximum.
                    && match entry.task {
                        None => entry.bytes <= MAX_DIAGNOSTIC_BYTES,
                        Some(_) => entry.bytes == self.policy.stage_bytes(entry.stage),
                    }
                    && entry.task.as_ref().is_none_or(|owner| {
                        owner.dispatch_generation >= 1
                            && keys.insert((
                                owner.store_identity,
                                owner.task_id.as_str(),
                                owner.dispatch_generation,
                                entry.stage.name(),
                            ))
                    })
            });
        if sound && managed::validate_ledger(self, &mut ids, &mut tickets) {
            Ok(())
        } else {
            Err(AdmissionError::Corrupt("host ram ledger".into()))
        }
    }

    /// What every entry holds.
    pub fn held_bytes(&self) -> u64 {
        self.entries
            .iter()
            .fold(0u64, |sum, entry| sum.saturating_add(entry.bytes))
            .saturating_add(
                self.managed_roots
                    .iter()
                    .fold(0u64, |sum, root| sum.saturating_add(root.bytes)),
            )
    }

    fn records(&self) -> Vec<Value> {
        self.entries.iter().map(entry_record).collect()
    }

    fn waiter_records(&self) -> Vec<Value> {
        self.waiters.iter().map(waiter_record).collect()
    }

    /// Bytes held by heavy roots and legacy Task/diagnostic entries.
    pub fn heavy_held_bytes(&self) -> u64 {
        self.held_bytes()
            .saturating_sub(managed::feedback_held(self))
    }

    pub fn root_count(&self) -> usize {
        self.entries.len() + self.managed_roots.len()
    }

    pub fn heavy_root_count(&self) -> usize {
        self.entries.len()
            + self
                .managed_roots
                .iter()
                .filter(|root| root.work == managed::Work::Heavy)
                .count()
    }

    /// Takes the next ticket.
    fn issue_ticket(&mut self) -> Result<u64, AdmissionError> {
        let ticket = self.next_ticket;
        self.next_ticket = ticket
            .checked_add(1)
            .ok_or_else(|| AdmissionError::Corrupt("host ram ledger ticket".into()))?;
        Ok(ticket)
    }

    /// The newest dispatch generation the ledger holds or queues for a Task.
    fn newest_generation(&self, store_identity: (u64, u64), task_id: &str) -> Option<u64> {
        let entries = self.entries.iter().filter_map(|entry| entry.task.as_ref());
        let waiters = self.waiters.iter().map(|waiter| &waiter.task);
        entries
            .chain(waiters)
            .filter(|owner| owner.store_identity == store_identity && owner.task_id == task_id)
            .map(|owner| owner.dispatch_generation)
            .max()
    }
}

fn entry_record(entry: &Entry) -> Value {
    json!({
        "grant_id": entry.grant_id, "stage": entry.stage, "bytes": entry.bytes,
        "task_id": entry.task.as_ref().map(|owner| owner.task_id.clone()),
        "dispatch_generation": entry.task.as_ref().map(|owner| owner.dispatch_generation),
        "lane": entry.task.as_ref().map(|owner| owner.lane.clone()),
        "owner_pid": entry.owner_pid, "hold": entry.hold,
        "diagnostic_child": entry.diagnostic_child, "ticket": entry.ticket,
    })
}

fn waiter_record(waiter: &Waiter) -> Value {
    json!({
        "ticket": waiter.ticket, "stage": waiter.stage, "bytes": waiter.bytes,
        "task_id": waiter.task.task_id, "dispatch_generation": waiter.task.dispatch_generation,
        "owner_pid": waiter.owner_pid, "hold": waiter.hold,
    })
}

/// The whole decision: what every entry holds and what is asked for fit in
/// the budget.
pub fn admits(held: u64, requested: u64, budget: u64) -> bool {
    held.checked_add(requested)
        .is_some_and(|total| total <= budget)
}

/// The budget of a host with `memory` bytes.
pub fn budget_bytes(memory: u64, permille: u32) -> u64 {
    (u128::from(memory) * u128::from(permille) / 1000) as u64
}

/// The host's physical memory, `None` where the system does not say.
pub fn host_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut value: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        // SAFETY: the name is a C string and `value` has room for `size` bytes.
        let read = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut value).cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        (read == 0 && size == std::mem::size_of::<u64>() && value > 0).then_some(value)
    }
    #[cfg(not(target_os = "macos"))]
    {
        // SAFETY: sysconf reads system constants.
        let (pages, page) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        (pages > 0 && page > 0).then(|| (pages as u64).saturating_mul(page as u64))
    }
}

/// Read free pages on macOS, and the kernel's MemAvailable estimate on Linux.
fn available_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut pages = 0u32;
        let mut len = std::mem::size_of_val(&pages);
        // SAFETY: sysctl writes at most len bytes to the correctly sized value.
        let result = unsafe {
            libc::sysctlbyname(
                c"vm.page_free_count".as_ptr(),
                (&raw mut pages).cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        (result == 0 && len == std::mem::size_of_val(&pages) && page_size > 0)
            .then(|| u64::from(pages) * page_size as u64)
    }
    #[cfg(target_os = "linux")]
    {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let mut words = info
            .lines()
            .find_map(|line| line.strip_prefix("MemAvailable:"))?
            .split_whitespace();
        let kib: u64 = words.next()?.parse().ok()?;
        (words.next() == Some("kB"))
            .then(|| kib.checked_mul(1024))
            .flatten()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

fn extra_root_fits(roots_ahead: usize, bytes: u64, host: &(impl Host + ?Sized)) -> bool {
    roots_ahead < DEFAULT_MAX_ROOT_GRANTS as usize
        || host
            .available_memory_bytes()
            .is_some_and(|available| bytes <= available)
}

/// The identifier the system gives the current boot. It does not move with
/// the wall clock (`kern.boottime` does). `None` where it cannot be read: no
/// restart is then inferred. The storage reservation ledger reads the same
/// session.
pub fn boot_session() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let mut bytes = [0u8; 64];
        let mut size = bytes.len();
        // SAFETY: the name is a C string and `bytes` has room for `size` bytes.
        let read = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                bytes.as_mut_ptr().cast(),
                &raw mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 || size == 0 || size > bytes.len() {
            return None;
        }
        let text = std::str::from_utf8(&bytes[..size]).ok()?;
        let text = text.trim_end_matches('\0').trim();
        (text.len() >= 16).then(|| text.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let text = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let text = text.trim();
        (text.len() >= 16).then(|| text.to_string())
    }
}

/// What the ledger's rules ask outside the ledger file. The ledger never
/// reads a Task's records: its caller answers for the owners it knows.
pub trait Host {
    /// The host's physical memory (normally [`host_memory_bytes`]); `None`
    /// admits nothing.
    fn memory_bytes(&self) -> Option<u64>;
    /// Immediately available physical memory; an unknown value keeps an extra root queued.
    fn available_memory_bytes(&self) -> Option<u64> {
        available_memory_bytes()
    }
    /// The current boot session (normally [`boot_session`]).
    fn boot_session(&self) -> Option<String>;
    /// An entry of a Task owner that is not the caller's run. The probes
    /// never wait: an owner that may still act keeps its entry.
    fn settle_task_owner(&self, owner: &TaskOwner) -> Verdict;
    /// A waiter that is not the caller's. Its owner waits only while it
    /// holds its Task's run lock, in its own process; where that cannot be
    /// probed the waiter is kept and not live. The probes never wait.
    fn probe_waiter_owner(&self, waiter: &Waiter) -> WaiterVerdict;
    /// Only after an OS-proven reboot, a broker may identify its original
    /// checkout on a renumbered device from the original signed handoff.
    fn prior_boot_handoff_matches(&self, _root: &managed::RootGrant, _device: u64) -> bool {
        false
    }
    /// Whether the flight of a broker root of this boot is gone for good:
    /// the caller observed, now, that the root's owner and the process of
    /// each of `children` no longer exist and that nothing the flight started
    /// still runs. A broker number disappearing is not that observation; a
    /// host that cannot make it keeps the root (the default).
    fn managed_family_lost(
        &self,
        _root: &managed::RootGrant,
        _children: &[&managed::ChildGrant],
    ) -> bool {
        false
    }
    /// Unrecognized managed owners stay queued. Never infer child termination
    /// from a broker PID disappearing. A waiter has not started a child.
    fn probe_managed_waiter(&self, _waiter: &managed::RootWaiter) -> WaiterVerdict {
        WaiterVerdict::Live
    }
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn private_dir(path: &Path) -> Result<(), AdmissionError> {
    match fs::create_dir(path) {
        Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o700))?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(rejected(format!("host_ram_arbiter_unavailable:{error}"))),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(rejected("host_ram_arbiter_identity_invalid"));
    }
    Ok(())
}

/// The ledger directory and its parent, private to this user.
fn ledger_dir(dir: &Path) -> Result<(), AdmissionError> {
    if let Some(parent) = dir.parent() {
        private_dir(parent)?;
    }
    private_dir(dir)
}

/// The ledger every session on the host shares: `$HOME/.kagiroi/host-ram`.
pub fn default_dir() -> Result<PathBuf, AdmissionError> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .ok_or_else(|| rejected("host_ram_arbiter_home_unavailable"))?;
    Ok(home.join(".kagiroi/host-ram"))
}

fn private_file(path: &Path, create: bool) -> Result<File, AdmissionError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                AdmissionError::NotFound
            } else {
                AdmissionError::Io(error.to_string())
            }
        })?;
    let metadata = file.metadata()?;
    if metadata.is_file() && metadata.nlink() == 0 {
        // Its name was taken by a newer file after it was opened: a reader
        // without the lock opened the revision a writer just replaced.
        return Err(AdmissionError::Busy);
    }
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(AdmissionError::UnsafePath(
            "host ram ledger identity".into(),
        ));
    }
    Ok(file)
}

/// Opens the ledger file to read it. Without the lock, the file opened can
/// be one a writer replaces at that moment; the name then holds the newer
/// revision, so it is opened again (a few times: a writer holds the lock for
/// one rename at a time).
fn open_ledger(path: &Path) -> Result<File, AdmissionError> {
    let mut tries = 0;
    loop {
        match private_file(path, false) {
            Err(AdmissionError::Busy) if tries < 16 => tries += 1,
            found => return found,
        }
    }
}

fn try_flock(file: &File) -> std::io::Result<bool> {
    // SAFETY: flock on a descriptor `file` owns; released when it closes.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(error)
    }
}

/// An exclusive flock this process took. Dropping it unlocks explicitly, in
/// the process that took it only: a child forked by another thread keeps a
/// copy of the descriptor until it execs, and closing ours alone would leave
/// the lock held by that copy (the Task runtime's run lease does the same).
struct HeldLock {
    file: File,
    pid: u32,
}

impl HeldLock {
    fn new(file: File) -> Self {
        Self {
            file,
            pid: std::process::id(),
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        if std::process::id() == self.pid {
            // SAFETY: flock on a descriptor this value owns.
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

struct Locked {
    dir: PathBuf,
    _lock: HeldLock,
}

#[cfg(test)]
thread_local! {
    /// Runs in `lock` right after the flock is taken (tests replace the lock
    /// file there).
    static AFTER_LEDGER_FLOCK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn after_ledger_flock(hook: Option<Box<dyn FnMut()>>) {
    AFTER_LEDGER_FLOCK.with(|slot| *slot.borrow_mut() = hook);
}

/// The ledger's lock. Nothing that waits for an owner's lock is done while
/// it is held; an owner's record is read only after its own lock was taken.
fn lock(dir: &Path) -> Result<Locked, AdmissionError> {
    ledger_dir(dir)?;
    let file = private_file(&dir.join(LOCK_FILE), true)?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match try_flock(&file) {
            Ok(true) => break,
            Ok(false) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Err(AdmissionError::Busy);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // The lock is this process's from here: every way out, the identity
    // check's errors included, unlocks it explicitly (a child forked by
    // another thread may hold a copy of the descriptor).
    let held = HeldLock::new(file);
    #[cfg(test)]
    AFTER_LEDGER_FLOCK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
    let named = fs::symlink_metadata(dir.join(LOCK_FILE))?;
    let opened = held.file.metadata()?;
    if named.dev() != opened.dev() || named.ino() != opened.ino() {
        return Err(AdmissionError::UnsafePath(
            "host ram ledger lock replaced".into(),
        ));
    }
    Ok(Locked {
        dir: dir.to_path_buf(),
        _lock: held,
    })
}

/// What the ledger file holds.
pub enum Stored {
    /// No ledger yet: nothing is held and no policy is bound.
    Absent,
    Ledger(Ledger),
    /// A ledger of another contract (its schema and policy contract, as found).
    OtherContract(Value),
}

/// Why a caller may not use the ledger.
pub struct Mismatch {
    pub reason: &'static str,
    pub detail: Value,
}

impl Stored {
    /// The ledger as a caller with `mine` may use it: an absent ledger is an
    /// empty one bound to `mine` once written; one bound to another policy,
    /// or of another contract, is refused with what it holds.
    fn bound(self, mine: &Policy) -> Result<Ledger, Mismatch> {
        match self {
            Self::Absent => Ok(Ledger::empty(mine.clone())),
            Self::Ledger(ledger) if ledger.policy == *mine => Ok(ledger),
            Self::Ledger(ledger) => Err(Mismatch {
                reason: "host_ram_policy_mismatch",
                detail: json!({"ledger_policy": ledger.policy, "requested_policy": mine}),
            }),
            Self::OtherContract(found) => Err(contract_mismatch(found)),
        }
    }

    /// The ledger for a caller that only ends entries it holds or settles
    /// lost ones (policy-independent): none when there is no ledger.
    fn existing(self) -> Result<Option<Ledger>, AdmissionError> {
        match self {
            Self::Absent => Ok(None),
            Self::Ledger(ledger) => Ok(Some(ledger)),
            Self::OtherContract(_) => Err(rejected("host_ram_contract_mismatch")),
        }
    }
}

/// The refusal of a ledger of another contract, with what was found.
pub fn contract_mismatch(found: Value) -> Mismatch {
    Mismatch {
        reason: "host_ram_contract_mismatch",
        detail: json!({
            "found": found,
            "expected": {"schema": SCHEMA, "policy_contract": POLICY_CONTRACT},
        }),
    }
}

/// An absent ledger is no ledger, never an error; one that cannot be read or
/// does not hold together is an error, never an empty one; one written under
/// another contract (schema or policy contract) is reported as such. It is
/// only ever replaced by a rename, so a reader without the lock sees one
/// whole revision.
pub fn read_stored(dir: &Path) -> Result<Stored, AdmissionError> {
    let mut file = match open_ledger(&dir.join(LEDGER_FILE)) {
        Ok(file) => file,
        Err(AdmissionError::NotFound) => return Ok(Stored::Absent),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_LEDGER_BYTES {
        return Err(AdmissionError::Corrupt("host ram ledger size".into()));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| AdmissionError::Corrupt("host ram ledger".into()))?;
    if value["schema"] != SCHEMA || value["policy"]["contract"] != POLICY_CONTRACT {
        return Ok(Stored::OtherContract(json!({
            "schema": value["schema"], "policy_contract": value["policy"]["contract"],
        })));
    }
    let ledger: Ledger = serde_json::from_value(value)
        .map_err(|_| AdmissionError::Corrupt("host ram ledger".into()))?;
    ledger.validate()?;
    Ok(Stored::Ledger(ledger))
}

impl Locked {
    fn read(&self) -> Result<Stored, AdmissionError> {
        read_stored(&self.dir)
    }

    /// Replaces the ledger in one rename; temporaries of a crashed writer are
    /// removed here, under the lock.
    fn write(&self, ledger: &mut Ledger) -> Result<(), AdmissionError> {
        ledger.revision = ledger
            .revision
            .checked_add(1)
            .ok_or_else(|| AdmissionError::Corrupt("host ram ledger revision".into()))?;
        while ledger.released.len() > MAX_RELEASED {
            ledger.released.remove(0);
        }
        while ledger.removed_waiters.len() > MAX_RELEASED {
            ledger.removed_waiters.remove(0);
        }
        while ledger.managed_history.len() > MAX_RELEASED {
            ledger.managed_history.remove(0);
        }
        while ledger.replaced_policies.len() > MAX_REPLACED_POLICIES {
            ledger.replaced_policies.remove(0);
        }
        ledger.validate()?;
        let bytes = serde_json::to_vec_pretty(ledger)
            .map_err(|_| AdmissionError::Corrupt("host ram ledger".into()))?;
        if bytes.len() as u64 > MAX_LEDGER_BYTES {
            return Err(AdmissionError::BudgetExceeded(
                "host ram ledger size".into(),
            ));
        }
        for entry in fs::read_dir(&self.dir)?.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let temp = self.dir.join(format!(
            "{TEMP_PREFIX}{}.{}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::SeqCst)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp)?;
        let published = (|| -> Result<(), AdmissionError> {
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temp, self.dir.join(LEDGER_FILE))?;
            File::open(&self.dir)?.sync_all()?;
            Ok(())
        })();
        if published.is_err() {
            let _ = fs::remove_file(&temp);
        }
        published
    }
}

fn release_entry(ledger: &mut Ledger, index: usize, reason: &str, now: u64) -> Released {
    let entry = ledger.entries.remove(index);
    let released = Released {
        grant_id: entry.grant_id,
        stage: entry.stage,
        bytes: entry.bytes,
        task_id: entry.task.as_ref().map(|owner| owner.task_id.clone()),
        dispatch_generation: entry.task.as_ref().map(|owner| owner.dispatch_generation),
        reason: reason.into(),
        at_unix_ms: now,
    };
    ledger.released.push(released.clone());
    released
}

fn hold(entry: &mut Entry, reason: &str) -> bool {
    if entry.hold.as_deref() == Some(reason) {
        return false;
    }
    entry.hold = Some(reason.into());
    true
}

fn remove_waiter(ledger: &mut Ledger, index: usize, reason: &str, now: u64) -> Waiter {
    let waiter = ledger.waiters.remove(index);
    ledger.removed_waiters.push(RemovedWaiter {
        ticket: waiter.ticket,
        stage: waiter.stage,
        task_id: waiter.task.task_id.clone(),
        dispatch_generation: waiter.task.dispatch_generation,
        reason: reason.into(),
        at_unix_ms: now,
    });
    waiter
}

/// What becomes of an entry whose owner is not the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Its owner may still act: left as it is.
    Keep,
    /// Its owner is gone but a child's end is unknown: kept and counted,
    /// with the reason.
    Hold(String),
    /// No process of it is left: released, with the reason.
    Release(String),
}

/// Whether a waiter's owner may still be waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaiterVerdict {
    /// Its owner is, or may be, waiting: a live waiter.
    Live,
    /// Neither provably live nor provably gone: kept, not live.
    Hold(String),
    /// Its owner is provably gone, or a newer request of its Task replaced it.
    Remove(String),
}

/// What a Task's record says about the processes its run started, by the
/// termination predicate of #159. The caller reads the record (under the
/// run lock); the ledger only reads this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEnd {
    /// The run never started: no process.
    NotStarted,
    /// A child's end is unknown: the reason.
    Unknown(String),
    /// Every child is known to have ended.
    Ended,
}

impl RunEnd {
    /// What becomes of an entry of a run in this state: a run that never
    /// started, or whose children all ended (released as `ended`), has no
    /// process left that could use the memory; an unknown end keeps it.
    pub fn verdict(&self, ended: &str) -> Verdict {
        match self {
            Self::NotStarted => Verdict::Release("owner_lost_before_start".into()),
            Self::Unknown(reason) => Verdict::Hold(reason.clone()),
            Self::Ended => Verdict::Release(ended.into()),
        }
    }
}

/// The caller's own run: it holds this Task's run lock at this generation,
/// and `end` is what the Task's record says now. `ticket` is the place in
/// the queue it holds, if any.
struct OwnRun<'a> {
    store_identity: (u64, u64),
    task_id: &'a str,
    generation: u64,
    end: &'a RunEnd,
    ticket: Option<u64>,
}

fn restarted_since(made_in: &Option<String>, host: &dyn Host) -> bool {
    matches!(
        (made_in, host.boot_session()),
        (Some(made_in), Some(now_in)) if *made_in != now_in
    )
}

/// Whether process `pid` is provably gone: no process has that number now.
/// A number that is in use may be another process; that proves nothing.
pub fn process_gone(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only asks whether the process exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return false;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// Settles the queue: removes every waiter whose owner is provably gone or
/// was replaced by a newer request of its Task, and marks which of the rest
/// are live. Returns whether the ledger changed.
fn settle_waiters(
    ledger: &mut Ledger,
    own: Option<&OwnRun<'_>>,
    now: u64,
    host: &dyn Host,
) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < ledger.waiters.len() {
        let waiter = &ledger.waiters[index];
        let owner = &waiter.task;
        let superseded = ledger
            .newest_generation(owner.store_identity, &owner.task_id)
            .is_some_and(|newest| newest > owner.dispatch_generation);
        let verdict = if restarted_since(&waiter.boot_session, host) {
            WaiterVerdict::Remove("waiter_owner_lost_before_restart".into())
        } else if superseded {
            WaiterVerdict::Remove("waiter_superseded_by_newer_generation".into())
        } else {
            match own {
                // The caller holds this Task's run lock: one of its waiters
                // is the caller's own place; any other of its generation or
                // an older one was left by an earlier request that is over.
                Some(own)
                    if owner.store_identity == own.store_identity
                        && owner.task_id == own.task_id =>
                {
                    if own.ticket == Some(waiter.ticket)
                        || owner.dispatch_generation > own.generation
                    {
                        WaiterVerdict::Live
                    } else {
                        WaiterVerdict::Remove("waiter_superseded_by_current_attempt".into())
                    }
                }
                _ => host.probe_waiter_owner(waiter),
            }
        };
        let waiter = &mut ledger.waiters[index];
        match verdict {
            WaiterVerdict::Live => {
                changed |= waiter.hold.take().is_some();
                index += 1;
            }
            WaiterVerdict::Hold(reason) => {
                if waiter.hold.as_deref() != Some(reason.as_str()) {
                    waiter.hold = Some(reason);
                    changed = true;
                }
                index += 1;
            }
            WaiterVerdict::Remove(reason) => {
                remove_waiter(ledger, index, &reason, now);
                changed = true;
            }
        }
    }
    changed
}

/// The device and inode of directory `path`: the identity of a Task store
/// root in the ledger.
pub fn dir_identity(path: &Path) -> Result<(u64, u64), AdmissionError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(AdmissionError::UnsafePath("host ram store identity".into()));
    }
    Ok((metadata.dev(), metadata.ino()))
}

/// What a lost diagnostic owner leaves: the entry ends only if it never
/// started a child (the start is recorded before any child starts, so a
/// `NotStarted` entry of a gone owner has none); a started one is kept, held,
/// because the owner has no record of its gate's children.
fn lost_diagnostic(child: Option<DiagnosticChild>) -> Verdict {
    match child {
        Some(DiagnosticChild::NotStarted) => {
            Verdict::Release("diagnostic_owner_lost_before_start".into())
        }
        _ => Verdict::Hold("diagnostic_owner_lost_end_unknown".into()),
    }
}

/// The diagnostic owner holds its lock for as long as it holds the entry.
/// While it does, its entry is its own to end.
fn settle_diagnostic_owner(dir: &Path, child: Option<DiagnosticChild>) -> Verdict {
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(DIAGNOSTIC_OWNER_LOCK))
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Verdict::Hold("diagnostic_owner_lock_missing".into());
        }
        Err(_) => return Verdict::Keep,
    };
    match try_flock(&file) {
        Ok(true) => {
            let _probe = HeldLock::new(file);
            lost_diagnostic(child)
        }
        _ => Verdict::Keep,
    }
}

/// Settles every entry whose owner is gone, then the queue
/// ([`settle_waiters`]). Returns whether the ledger changed.
fn settle(
    dir: &Path,
    ledger: &mut Ledger,
    own: Option<&OwnRun<'_>>,
    now: u64,
    host: &dyn Host,
) -> bool {
    let changed = settle_entries(dir, ledger, own, now, host);
    let rebooted = managed::settle_previous_boot(
        ledger,
        boot_session().as_deref(),
        now,
        managed::local_prior_boot,
        process_gone,
        |root, device| host.prior_boot_handoff_matches(root, device),
    );
    let lost =
        managed::settle_lost_owners(ledger, boot_session().as_deref(), now, |root, children| {
            host.managed_family_lost(root, children)
        });
    let managed_changed = managed::settle_waiters(ledger, host);
    settle_waiters(ledger, own, now, host) || managed_changed || rebooted || lost || changed
}

fn settle_entries(
    dir: &Path,
    ledger: &mut Ledger,
    own: Option<&OwnRun<'_>>,
    now: u64,
    host: &dyn Host,
) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < ledger.entries.len() {
        let entry = &ledger.entries[index];
        let verdict = if entry.restarted(host) {
            // No process outlives a restart.
            Verdict::Release("owner_lost_before_restart".into())
        } else {
            match (&entry.task, own) {
                // A held diagnostic entry keeps its reason: only a restart
                // ends it.
                (None, _) if entry.hold.is_some() => Verdict::Keep,
                (None, _) => settle_diagnostic_owner(dir, entry.diagnostic_child),
                // The caller holds this Task's run lock: the owner of an
                // older generation is gone, and an earlier stage of its own
                // generation is over. Its record says whether every child
                // ended. A newer generation is refused before this.
                (Some(owner), Some(own))
                    if owner.store_identity == own.store_identity
                        && owner.task_id == own.task_id =>
                {
                    if owner.dispatch_generation > own.generation {
                        Verdict::Keep
                    } else {
                        own.end.verdict("superseded_by_current_attempt")
                    }
                }
                (Some(owner), _) => host.settle_task_owner(owner),
            }
        };
        match verdict {
            Verdict::Keep => index += 1,
            Verdict::Hold(reason) => {
                changed |= hold(&mut ledger.entries[index], &reason);
                index += 1;
            }
            Verdict::Release(reason) => {
                release_entry(ledger, index, &reason, now);
                changed = true;
            }
        }
    }
    changed
}

/// What a runner asks for: one heavy stage of its Task, under the Task's run
/// lock, at its dispatch generation.
pub struct StageRequest<'a> {
    /// The Task store's root: its identity is read on every attempt.
    pub store_root: &'a Path,
    pub task_id: &'a str,
    pub generation: u64,
    pub stage: Stage,
    /// The lane checkout the stage runs in.
    pub lane: &'a Path,
    /// What the Task's record says now (read under the run lock).
    pub run: RunEnd,
}

/// What the owner of an entry holds. It names the entry, which lives in the
/// ledger until it is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageLease {
    pub grant_id: String,
    pub stage: Stage,
    pub bytes: u64,
    pub task_id: String,
    pub generation: u64,
    store_root: String,
    store_identity: (u64, u64),
    /// The canonical lane.
    pub lane: String,
    dir: PathBuf,
}

impl StageLease {
    /// The Task store's root as the entry names it.
    pub fn store_root(&self) -> &str {
        &self.store_root
    }

    /// The Task store's identity as the entry names it.
    pub fn store_identity(&self) -> (u64, u64) {
        self.store_identity
    }
}

/// `path` as the ledger records it: a string without control characters.
pub fn path_text(path: &Path) -> Result<String, AdmissionError> {
    path.to_str()
        .filter(|text| !text.chars().any(char::is_control))
        .map(str::to_string)
        .ok_or_else(|| rejected("host_ram_path_not_representable"))
}

fn refusal(reason: &str, retryable: bool, extra: Value) -> Value {
    let mut record = json!({
        "schema": ADMISSION_SCHEMA, "admitted": false, "reason": reason,
        "retryable": retryable, "arbiter": ARBITER,
        "kind": "host_admission_between_cooperating_runners_not_an_os_limit",
        "acceptance_eligible": false, "release_proof": false,
    });
    if let (Some(record), Some(extra)) = (record.as_object_mut(), extra.as_object()) {
        record.extend(extra.clone());
    }
    record
}

fn budget_record(memory: Option<u64>, permille: u32, budget: Option<u64>, held: u64) -> Value {
    json!({
        "host_memory_bytes": memory, "source": "hw.memsize", "budget_permille": permille,
        "budget_bytes": budget, "held_bytes": held,
    })
}

/// What one admission attempt came to.
pub enum Attempt {
    /// The entry is durable.
    Admitted(StageLease),
    /// Not admitted now: the request waits in the queue with `ticket`, with
    /// `position` live waiters ahead of it. `revision` is the ledger's after
    /// this attempt; a later one means the ledger changed since.
    Waiting {
        ticket: u64,
        position: usize,
        revision: u64,
    },
    /// Neither admitted nor queued; `retryable` says whether waiting can
    /// change that.
    Refused { retryable: bool },
}

/// One admission attempt under the ledger's lock. `ticket` is the request's
/// place in the queue from an earlier attempt, `None` on its first (a new
/// request: its ticket goes to the back). A request is admitted only inside
/// the longest prefix of the queue that fits: what is held, plus the bytes of
/// every older live waiter, plus its own, within the budget. One that is not
/// admitted but may be later takes a ticket (once; its retries keep it) and
/// waits; one that can never be is refused and leaves the queue. The record
/// says why. An error means the ledger could not be read or written: nothing
/// was admitted or queued by this attempt.
pub fn try_acquire(
    dir: &Path,
    config: &HostRamConfig,
    request: &StageRequest<'_>,
    ticket: Option<u64>,
    host: &dyn Host,
) -> Result<(Value, Attempt), AdmissionError> {
    if request.stage == Stage::Diagnostic {
        return Err(rejected("host_ram_stage_not_a_task_stage"));
    }
    let bytes = config.stage_bytes(request.stage);
    let store_identity = dir_identity(request.store_root)?;
    let store_root = path_text(request.store_root)?;
    let lane = path_text(&fs::canonicalize(request.lane)?)?;
    let task_id = request.task_id;
    let locked = lock(dir)?;
    let now = now_unix_ms();
    let base = json!({
        "stage": request.stage, "requested_bytes": bytes, "task_id": task_id,
        "dispatch_generation": request.generation, "lane": lane, "config": config.record(),
        "ticket": ticket,
    });
    let refused = |reason: &str, extra: Value| {
        (
            refusal(reason, false, extra),
            Attempt::Refused { retryable: false },
        )
    };
    // A runner whose policy is not the ledger's is refused: waiting cannot
    // change that, and sharing the ledger would mix two budgets.
    let mut ledger = match locked.read()?.bound(&config.policy()) {
        Ok(ledger) => ledger,
        Err(mismatch) => {
            let mut extra = base;
            extra["mismatch"] = mismatch.detail;
            return Ok(refused(mismatch.reason, extra));
        }
    };
    if let Some(newer) = ledger
        .newest_generation(store_identity, task_id)
        .filter(|newest| *newest > request.generation)
    {
        let mut record = refusal("host_ram_generation_stale", false, base);
        record["newer_generation"] = json!(newer);
        return Ok((record, Attempt::Refused { retryable: false }));
    }
    let place_of = |ledger: &Ledger, ticket: u64| {
        ledger.waiters.iter().position(|waiter| {
            waiter.ticket == ticket
                && waiter.task.store_identity == store_identity
                && waiter.task.task_id == task_id
                && waiter.task.dispatch_generation == request.generation
                && waiter.stage == request.stage
        })
    };
    // Nobody but its owner removes a live waiter: a place that is gone was
    // not left by these rules, and nothing is admitted or settled on it.
    if ticket.is_some_and(|ticket| place_of(&ledger, ticket).is_none()) {
        return Ok(refused("host_ram_waiter_lost", base));
    }
    let own = OwnRun {
        store_identity,
        task_id,
        generation: request.generation,
        end: &request.run,
        ticket,
    };
    let mut changed = settle(dir, &mut ledger, Some(&own), now, host);
    let place = match ticket {
        None => None,
        Some(ticket) => match place_of(&ledger, ticket) {
            Some(index) => Some(index),
            // Only a restart removes the caller's own place in settling.
            None => {
                if changed {
                    locked.write(&mut ledger)?;
                }
                return Ok(refused("host_ram_waiter_lost", base));
            }
        },
    };
    let memory = host.memory_bytes();
    let budget = memory.map(|memory| {
        budget_bytes(memory, config.budget_permille)
            .saturating_sub(ledger.policy.feedback.reserved_bytes)
    });
    let held = ledger.heavy_held_bytes();
    // The older waiters: a live one is ahead of this request, and its room
    // comes first; a held one is reported, never waited for.
    let older = |waiter: &&Waiter| ticket.is_none_or(|ticket| waiter.ticket < ticket);
    let mut ahead: Vec<u64> = ledger
        .waiters
        .iter()
        .filter(older)
        .filter(|waiter| waiter.hold.is_none())
        .map(|waiter| waiter.ticket)
        .collect();
    let mut ahead_bytes = ledger
        .waiters
        .iter()
        .filter(older)
        .filter(|waiter| waiter.hold.is_none())
        .fold(0u64, |sum, waiter| sum.saturating_add(waiter.bytes));
    let (managed_ahead, managed_ahead_bytes) = managed::heavy_ahead(&ledger, ticket);
    ahead.extend(managed_ahead);
    ahead.sort_unstable();
    ahead_bytes = ahead_bytes.saturating_add(managed_ahead_bytes);
    let held_ahead: Vec<Value> = ledger
        .waiters
        .iter()
        .filter(older)
        .filter(|waiter| waiter.hold.is_some())
        .map(waiter_record)
        .collect();
    let mut extra = base;
    extra["budget"] = budget_record(memory, config.budget_permille, budget, held);
    extra["entries"] = json!(ledger.records());
    extra["managed_roots"] = json!(ledger.managed_roots);
    extra["managed_waiters"] = json!(ledger.managed_waiters);
    extra["feedback_reserved_bytes"] = json!(ledger.policy.feedback.reserved_bytes);
    extra["root_counts"] = json!({"held":ledger.root_count(),"total_limit":ledger.policy.max_root_grants,
        "heavy_held":ledger.heavy_root_count(),"heavy_limit":ledger.policy.heavy_root_limit(),
        "feedback_reserved":ledger.policy.feedback.max_roots});
    // Admitted only within the longest prefix of the queue that fits: what
    // is held, the room of every live waiter ahead, and this request.
    let decision = match budget {
        None => Some(("host_ram_memsize_unknown", false)),
        Some(budget) if bytes > budget => Some(("host_ram_request_exceeds_budget", false)),
        Some(_)
            if config.max_root_grants > DEFAULT_MAX_ROOT_GRANTS
                && !extra_root_fits(
                    ledger.root_count().saturating_add(ahead.len()),
                    bytes.saturating_add(ahead_bytes),
                    host,
                ) =>
        {
            Some(("host_ram_available_memory_insufficient", true))
        }
        Some(budget) if !admits(held.saturating_add(ahead_bytes), bytes, budget) => {
            if ahead.is_empty() || !admits(held, bytes, budget) {
                Some(("host_ram_budget_insufficient", true))
            } else {
                Some(("host_ram_queued_behind_older_waiters", true))
            }
        }
        Some(_)
            if ledger.heavy_root_count().saturating_add(ahead.len())
                >= ledger.policy.heavy_root_limit()
                || ledger.root_count().saturating_add(ahead.len())
                    >= ledger.policy.max_root_grants as usize =>
        {
            Some(("host_ram_root_limit_or_older_ticket", true))
        }
        Some(_)
            if ledger.entries.len() + ledger.managed_roots.len() + ahead.len() >= MAX_ENTRIES =>
        {
            Some(("host_ram_entries_full", true))
        }
        Some(_) => None,
    };
    if let Some((reason, retryable)) = decision {
        if !retryable {
            // Waiting cannot change it: the request leaves the queue.
            if let Some(index) = place {
                remove_waiter(&mut ledger, index, reason, now);
                changed = true;
            }
            if changed {
                locked.write(&mut ledger)?;
            }
            extra["waiters"] = json!(ledger.waiter_records());
            return Ok(refused(reason, extra));
        }
        let (ticket, enqueued_now) = match ticket {
            Some(ticket) => (ticket, false),
            None if ledger.waiters.len() + ledger.managed_waiters.len() >= MAX_WAITERS => {
                if changed {
                    locked.write(&mut ledger)?;
                }
                extra["waiters"] = json!(ledger.waiter_records());
                return Ok((
                    refusal("host_ram_waiters_full", true, extra),
                    Attempt::Refused { retryable: true },
                ));
            }
            None => {
                let ticket = ledger.issue_ticket()?;
                ledger.waiters.push(Waiter {
                    ticket,
                    stage: request.stage,
                    bytes,
                    task: TaskOwner {
                        store_root,
                        store_identity,
                        task_id: task_id.into(),
                        dispatch_generation: request.generation,
                        lane,
                    },
                    owner_pid: std::process::id(),
                    boot_session: host.boot_session(),
                    enqueued_unix_ms: now,
                    hold: None,
                });
                changed = true;
                (ticket, true)
            }
        };
        if changed {
            locked.write(&mut ledger)?;
        }
        let position = ahead.len();
        let mut record = refusal(reason, true, extra);
        record["ticket"] = json!(ticket);
        record["queue"] = json!({
            "position": position, "live_waiters_ahead": ahead, "bytes_ahead": ahead_bytes,
            "held_waiters_ahead": held_ahead, "enqueued_now": enqueued_now,
            "queue_length": ledger.waiters.len(),
        });
        record["waiters"] = json!(ledger.waiter_records());
        record["ledger_revision"] = json!(ledger.revision);
        return Ok((
            record,
            Attempt::Waiting {
                ticket,
                position,
                revision: ledger.revision,
            },
        ));
    }
    let (ticket, enqueued) = match place {
        Some(index) => (
            remove_waiter(&mut ledger, index, "admitted", now).ticket,
            true,
        ),
        None => (ledger.issue_ticket()?, false),
    };
    let grant_id = format!(
        "{}-{}-{}",
        std::process::id(),
        now,
        SEQUENCE.fetch_add(1, Ordering::SeqCst)
    );
    let entry = Entry {
        grant_id: grant_id.clone(),
        stage: request.stage,
        bytes,
        task: Some(TaskOwner {
            store_root: store_root.clone(),
            store_identity,
            task_id: task_id.into(),
            dispatch_generation: request.generation,
            lane: lane.clone(),
        }),
        owner_pid: std::process::id(),
        boot_session: host.boot_session(),
        created_unix_ms: now,
        budget_bytes: budget.unwrap_or(0),
        hold: None,
        diagnostic_child: None,
        ticket: Some(ticket),
    };
    ledger.entries.push(entry);
    locked.write(&mut ledger)?;
    let mut record = extra;
    record["schema"] = json!(ADMISSION_SCHEMA);
    record["ledger_policy"] = json!(ledger.policy);
    record["ledger_revision"] = json!(ledger.revision);
    record["admitted"] = json!(true);
    record["reason"] = Value::Null;
    record["arbiter"] = json!(ARBITER);
    record["grant_id"] = json!(grant_id);
    record["ticket"] = json!(ticket);
    record["queue"] = json!({
        "position": ahead.len(), "live_waiters_ahead": ahead, "bytes_ahead": ahead_bytes,
        "enqueued": enqueued, "held_waiters_ahead": held_ahead,
        "waiters_behind": ledger.waiters.iter().filter(|waiter| waiter.ticket > ticket).count(),
    });
    record["kind"] = json!("host_admission_between_cooperating_runners_not_an_os_limit");
    record["acceptance_eligible"] = json!(false);
    record["release_proof"] = json!(false);
    Ok((
        record,
        Attempt::Admitted(StageLease {
            grant_id,
            stage: request.stage,
            bytes,
            task_id: task_id.into(),
            generation: request.generation,
            store_root,
            store_identity,
            lane,
            dir: dir.to_path_buf(),
        }),
    ))
}

/// The ledger's revision as a reader without the lock sees it (the ledger
/// is only replaced by a rename); `None` when there is none to read.
pub fn ledger_revision(dir: &Path) -> Option<u64> {
    match read_stored(dir) {
        Ok(Stored::Ledger(ledger)) => Some(ledger.revision),
        _ => None,
    }
}

/// Takes `request`'s place `ticket` out of the queue, if it is still there.
pub fn withdraw(
    dir: &Path,
    request: &StageRequest<'_>,
    ticket: u64,
    reason: &str,
) -> Result<bool, AdmissionError> {
    let store_identity = dir_identity(request.store_root)?;
    let locked = lock(dir)?;
    let Some(mut ledger) = locked.read()?.existing()? else {
        return Ok(false);
    };
    let Some(index) = ledger.waiters.iter().position(|waiter| {
        waiter.ticket == ticket
            && waiter.task.store_identity == store_identity
            && waiter.task.task_id == request.task_id
            && waiter.task.dispatch_generation == request.generation
            && waiter.stage == request.stage
    }) else {
        return Ok(false);
    };
    remove_waiter(&mut ledger, index, reason, now_unix_ms());
    locked.write(&mut ledger)?;
    Ok(true)
}

/// Why a waiting caller stopped being active, as the ledger records the
/// place it leaves behind.
pub trait Inactive {
    /// The reason the caller's place leaves the queue with.
    fn withdrawal_reason(&self) -> String;
}

/// Why [`acquire`] gave no entry.
#[derive(Debug)]
pub enum AcquireError<E> {
    /// The configuration is invalid or its ledger has no place.
    Config(AdmissionError),
    /// The caller stopped being active: its own error.
    Inactive(E),
    /// The ledger could not be read or written.
    LedgerUnavailable(AdmissionError),
    /// Refused for good: the reason and how long the request waited.
    Refused { reason: String, waited_ms: u64 },
    /// No room within the wait: how long it waited, its ticket and place in
    /// the queue (when it had one) and the last attempt's reason.
    TimedOut {
        waited_ms: u64,
        place: Option<(u64, usize)>,
        last: String,
    },
}

/// Admits `request` from the host ledger in its turn, waiting while the
/// ledger is full or older waiters are ahead, until the configured wait or
/// `deadline` (the Task's) ends: then the stage is blocked
/// ([`AcquireError::TimedOut`]), never run without an entry. The first
/// attempt that is not admitted takes a ticket, kept to the end; the request
/// leaves the queue when it is admitted, cancelled (`active` is asked before
/// every attempt and while waiting), timed out or refused for good. The head
/// of the queue tries again every `HEAD_POLL`; a waiter behind it backs off
/// but tries again as soon as the ledger changes. The record says how long
/// it waited, after how many attempts, its ticket and its place in the queue
/// over the wait; the Task's time includes the wait.
pub fn acquire<E: Inactive>(
    config: &HostRamConfig,
    request: &StageRequest<'_>,
    deadline: Instant,
    host: &dyn Host,
    mut active: impl FnMut() -> Result<(), E>,
) -> Result<(Value, StageLease), AcquireError<E>> {
    config.validate().map_err(AcquireError::Config)?;
    let dir = config.dir().map_err(AcquireError::Config)?;
    let started = Instant::now();
    let until = (started + Duration::from_millis(config.admission_wait_ms)).min(deadline);
    let mut pause = FIRST_PAUSE;
    let mut attempts = 0u64;
    let mut woken = 0u64;
    let mut ticket = None;
    let mut positions: Vec<Value> = Vec::new();
    // Best effort: a place left behind is settled once this run's lock is
    // free, or by the run's end (`finish_task`).
    let leave = |ticket: Option<u64>, reason: &str| {
        if let Some(ticket) = ticket {
            let _ = withdraw(&dir, request, ticket, reason);
        }
    };
    loop {
        if let Err(error) = active() {
            leave(ticket, &error.withdrawal_reason());
            return Err(AcquireError::Inactive(error));
        }
        attempts += 1;
        let (mut record, attempt) = match try_acquire(&dir, config, request, ticket, host) {
            Ok(found) => found,
            // Another runner holds the ledger's lock past its own wait.
            Err(AdmissionError::Busy) => (
                refusal(
                    "host_ram_ledger_busy",
                    true,
                    json!({"stage": request.stage, "ticket": ticket}),
                ),
                Attempt::Refused { retryable: true },
            ),
            Err(error) => {
                leave(ticket, "host_ram_ledger_unavailable");
                return Err(AcquireError::LedgerUnavailable(error));
            }
        };
        let waited_ms = started.elapsed().as_millis() as u64;
        record["waited_ms"] = json!(waited_ms);
        record["attempts"] = json!(attempts);
        let reason = record["reason"].as_str().unwrap_or("unknown").to_string();
        let waiting = match attempt {
            Attempt::Admitted(lease) => {
                record["queue"]["positions"] = json!(positions);
                record["queue"]["woken_by_ledger_change"] = json!(woken);
                return Ok((record, lease));
            }
            Attempt::Refused { retryable: false } => {
                leave(ticket, &reason);
                return Err(AcquireError::Refused { reason, waited_ms });
            }
            Attempt::Refused { retryable: true } => None,
            Attempt::Waiting {
                ticket: place,
                position,
                revision,
            } => {
                ticket = Some(place);
                if positions
                    .last()
                    .is_none_or(|last| last["position"] != position)
                {
                    positions.push(json!({"waited_ms": waited_ms, "position": position}));
                }
                Some((position, revision))
            }
        };
        let now = Instant::now();
        if now >= until {
            leave(ticket, "admission_timeout");
            let place = match (ticket, waiting) {
                (Some(ticket), Some((position, _))) => Some((ticket, position)),
                _ => None,
            };
            return Err(AcquireError::TimedOut {
                waited_ms,
                place,
                last: reason,
            });
        }
        match waiting {
            // The head: the room it waits for may come at any time.
            Some((0, _)) => std::thread::sleep(HEAD_POLL.min(until - now)),
            // Behind the head: back off, but try again as soon as the ledger
            // changes (an admission, a release, a waiter leaving).
            Some((_, revision)) => {
                let wake = now + pause.min(until - now);
                pause = (pause * 2).min(LONGEST_PAUSE);
                loop {
                    let left = wake.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    std::thread::sleep(HEAD_POLL.min(left));
                    if let Err(error) = active() {
                        leave(ticket, &error.withdrawal_reason());
                        return Err(AcquireError::Inactive(error));
                    }
                    if ledger_revision(&dir) != Some(revision) {
                        woken += 1;
                        break;
                    }
                }
            }
            None => {
                std::thread::sleep(pause.min(until - now));
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
        }
    }
}

fn owned(ledger: &Ledger, lease: &StageLease) -> Option<usize> {
    ledger.entries.iter().position(|entry| {
        entry.grant_id == lease.grant_id
            && entry.stage == lease.stage
            && entry.task.as_ref().is_some_and(|owner| {
                owner.task_id == lease.task_id
                    && owner.dispatch_generation == lease.generation
                    && owner.store_identity == lease.store_identity
            })
    })
}

fn newer_generation(ledger: &Ledger, lease: &StageLease) -> Option<u64> {
    ledger
        .entries
        .iter()
        .filter_map(|entry| entry.task.as_ref())
        .filter(|owner| {
            owner.store_identity == lease.store_identity
                && owner.task_id == lease.task_id
                && owner.dispatch_generation > lease.generation
        })
        .map(|owner| owner.dispatch_generation)
        .max()
}

/// Ends the owner's entry. An entry that is no longer there (released
/// before, or settled) changes nothing and says so; a lease of an older
/// generation than one the ledger holds for its Task changes nothing.
pub fn release(lease: &StageLease, reason: &str) -> Result<Value, AdmissionError> {
    let locked = lock(&lease.dir)?;
    let base = json!({
        "schema": ADMISSION_SCHEMA, "grant_id": lease.grant_id, "stage": lease.stage,
        "task_id": lease.task_id, "dispatch_generation": lease.generation,
    });
    let Some(mut ledger) = locked.read()?.existing()? else {
        let mut record = base;
        record["released"] = json!(false);
        record["reason"] = json!("host_ram_entry_not_present");
        return Ok(record);
    };
    if let Some(newer) = newer_generation(&ledger, lease) {
        let mut record = base;
        record["released"] = json!(false);
        record["reason"] = json!("host_ram_generation_stale");
        record["newer_generation"] = json!(newer);
        return Ok(record);
    }
    let Some(index) = owned(&ledger, lease) else {
        let mut record = base;
        record["released"] = json!(false);
        record["reason"] = json!("host_ram_entry_not_present");
        return Ok(record);
    };
    let now = now_unix_ms();
    let released = release_entry(&mut ledger, index, reason, now);
    locked.write(&mut ledger)?;
    let mut record = base;
    record["released"] = json!(true);
    record["reason"] = json!(released.reason);
    record["bytes"] = json!(released.bytes);
    record["at_unix_ms"] = json!(now);
    Ok(record)
}

/// Ends the owner's stage from its Task's record as it is now: `hold` is
/// the reason a child's end is unknown, `None` when every child is known to
/// have ended. Ended children release the entry; an unknown end keeps it,
/// with the reason, for [`reconcile`] to settle once the run lock is free.
pub fn finish(lease: &StageLease, hold_reason: Option<String>) -> Result<Value, AdmissionError> {
    let Some(reason) = hold_reason else {
        return release(lease, "stage_ended");
    };
    let locked = lock(&lease.dir)?;
    let mut record = json!({
        "schema": ADMISSION_SCHEMA, "released": false, "hold": reason,
        "grant_id": lease.grant_id, "stage": lease.stage, "bytes": lease.bytes,
    });
    let Some(mut ledger) = locked.read()?.existing()? else {
        record["reason"] = json!("host_ram_entry_not_present");
        return Ok(record);
    };
    if newer_generation(&ledger, lease).is_some() {
        record["reason"] = json!("host_ram_generation_stale");
        return Ok(record);
    }
    match owned(&ledger, lease) {
        Some(index) => {
            if hold(&mut ledger.entries[index], &reason) {
                locked.write(&mut ledger)?;
            }
        }
        None => record["reason"] = json!("host_ram_entry_not_present"),
    }
    Ok(record)
}

/// Ends whatever entries a run of `generation` of Task `task_id` in the
/// store at `store_root` still holds, and takes whatever places it still
/// has out of the queue, when the run is over. `hold_reason` is what the
/// Task's record says now: the reason a child's end is unknown, or `None`
/// when every child is known to have ended. The caller holds the Task's run
/// lock. A ledger that was never created is not created here.
pub fn finish_task(
    config: &HostRamConfig,
    store_root: &Path,
    task_id: &str,
    generation: u64,
    hold_reason: Option<String>,
) -> Result<Value, AdmissionError> {
    let dir = config.dir()?;
    let store_identity = dir_identity(store_root)?;
    let ours = |owner: &TaskOwner| {
        owner.store_identity == store_identity
            && owner.task_id == task_id
            && owner.dispatch_generation == generation
    };
    let mine = |entry: &Entry| entry.task.as_ref().is_some_and(ours);
    let queued = |waiter: &Waiter| ours(&waiter.task);
    let held = |stored: Stored| -> Result<Option<Ledger>, AdmissionError> {
        Ok(stored
            .existing()?
            .filter(|ledger| ledger.entries.iter().any(mine) || ledger.waiters.iter().any(queued)))
    };
    if held(read_stored(&dir)?)?.is_none() {
        return Ok(json!({"schema": ADMISSION_SCHEMA, "settled": [], "withdrawn": []}));
    }
    let locked = lock(&dir)?;
    let Some(mut ledger) = held(locked.read()?)? else {
        return Ok(json!({"schema": ADMISSION_SCHEMA, "settled": [], "withdrawn": []}));
    };
    let now = now_unix_ms();
    let mut settled = Vec::new();
    let mut changed = false;
    let mut index = 0;
    while index < ledger.entries.len() {
        if !mine(&ledger.entries[index]) {
            index += 1;
            continue;
        }
        let grant_id = ledger.entries[index].grant_id.clone();
        match &hold_reason {
            Some(reason) => {
                changed |= hold(&mut ledger.entries[index], reason);
                settled.push(json!({"grant_id": grant_id, "hold": reason}));
                index += 1;
            }
            None => {
                release_entry(&mut ledger, index, "run_ended", now);
                settled.push(json!({"grant_id": grant_id, "released": "run_ended"}));
                changed = true;
            }
        }
    }
    // A run that is over waits for nothing.
    let mut withdrawn = Vec::new();
    while let Some(index) = ledger.waiters.iter().position(queued) {
        withdrawn.push(remove_waiter(&mut ledger, index, "run_ended", now).ticket);
        changed = true;
    }
    if changed {
        locked.write(&mut ledger)?;
    }
    Ok(json!({"schema": ADMISSION_SCHEMA, "settled": settled, "withdrawn": withdrawn}))
}

/// Settles the entries and waiters of owners that are gone (after a crash or
/// a restart). Safe to call at any time and any number of times. A caller
/// whose policy is not the ledger's is refused (`host_ram_policy_mismatch`).
/// The waiters it keeps are reported, with the reason for each one that is
/// not live.
pub fn reconcile(config: &HostRamConfig, host: &dyn Host) -> Result<Value, AdmissionError> {
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let stored = locked.read()?;
    let absent = matches!(stored, Stored::Absent);
    let mut ledger = stored
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    let before: Vec<String> = ledger
        .entries
        .iter()
        .map(|entry| entry.grant_id.clone())
        .collect();
    let queued: Vec<u64> = ledger.waiters.iter().map(|waiter| waiter.ticket).collect();
    let now = now_unix_ms();
    // Nothing to settle in an absent ledger, and nothing is created for it.
    if !absent && settle(&dir, &mut ledger, None, now, host) {
        locked.write(&mut ledger)?;
    }
    Ok(json!({
        "schema": ADMISSION_SCHEMA, "reconciled": true, "policy": ledger.policy,
        "released": before.iter()
            .filter(|id| !ledger.entries.iter().any(|entry| entry.grant_id == **id))
            .collect::<Vec<_>>(),
        "held": ledger.entries.iter().filter(|entry| entry.hold.is_some())
            .map(entry_record).collect::<Vec<_>>(),
        "live": ledger.entries.iter().filter(|entry| entry.hold.is_none()).count(),
        "held_bytes": ledger.held_bytes(),
        "managed_roots": ledger.managed_roots,
        "managed_waiters": ledger.managed_waiters,
        "child_grants": ledger.child_grants,
        "removed_waiters": queued.iter()
            .filter(|ticket| !ledger.waiters.iter().any(|waiter| waiter.ticket == **ticket))
            .collect::<Vec<_>>(),
        "waiters": ledger.waiter_records(),
    }))
}

/// Replaces the host ledger's policy `expected` with `config`'s. The policy
/// every runner and session must hold changes only here, and only when,
/// under one hold of the ledger's lock, the ledger still holds `expected`
/// (`host_ram_policy_not_expected` otherwise), no entry
/// (`host_ram_policy_entries_held`) and no waiter
/// (`host_ram_policy_waiters_queued`): an entry stays accounted, and a waiter
/// waits, under the policy it was admitted or queued by. An empty ledger does
/// not mean that no Task is running; the operation around this call (stop
/// dispatch, let the Tasks finish, confirm, replace, restart) is in the
/// crate documentation. The replaced policy is kept in the ledger's
/// history. There is no ledger to replace in (`host_ram_ledger_absent`: the
/// first runner binds one), and a ledger of another contract is refused, not
/// converted. Nothing is forced: an entry whose end is unknown keeps the
/// policy as it is.
pub fn replace_policy(expected: &Policy, config: &HostRamConfig) -> Result<Value, AdmissionError> {
    config.validate()?;
    let dir = config.dir()?;
    let locked = lock(&dir)?;
    let policy = config.policy();
    let mut ledger = match locked.read()?.existing()? {
        None => return Err(rejected("host_ram_ledger_absent")),
        Some(ledger) if ledger.policy == policy => {
            return Ok(json!({
                "schema": ADMISSION_SCHEMA, "replaced": false, "reason": "host_ram_policy_unchanged",
                "policy": policy,
            }));
        }
        Some(ledger) if ledger.policy != *expected => {
            return Err(rejected("host_ram_policy_not_expected"));
        }
        Some(ledger)
            if !ledger.entries.is_empty()
                || !ledger.managed_roots.is_empty()
                || !ledger.child_grants.is_empty() =>
        {
            return Err(rejected("host_ram_policy_entries_held"));
        }
        Some(ledger) if !ledger.waiters.is_empty() || !ledger.managed_waiters.is_empty() => {
            return Err(rejected("host_ram_policy_waiters_queued"));
        }
        Some(mut ledger) => {
            let previous = std::mem::replace(&mut ledger.policy, policy.clone());
            ledger.replaced_policies.push(ReplacedPolicy {
                policy: previous,
                replaced_at_revision: ledger.revision + 1,
                at_unix_ms: now_unix_ms(),
            });
            ledger
        }
    };
    locked.write(&mut ledger)?;
    Ok(json!({
        "schema": ADMISSION_SCHEMA, "replaced": true, "policy": policy,
        "replaced_policies": ledger.replaced_policies, "ledger_revision": ledger.revision,
    }))
}

/// How a diagnostic gate ended, as far as its owner knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagnosticEnd {
    /// The child exited and the supervisor reaped it and confirmed that no
    /// process of its tree is left in its observation scope.
    Confirmed,
    /// Whether every process of the gate ended is not known (a stop, an
    /// error after the start, an unreaped child): the reason.
    Unknown(String),
}

/// The host's diagnostic entry, held with its owner lock. It is created not
/// started: [`DiagnosticEntry::start`] records the start in the ledger
/// before the caller hands out its grant, so a child can only run under a
/// started entry. [`DiagnosticEntry::finish`] ends it: not started or a
/// confirmed end releases it, an unknown end keeps it (held, with the
/// reason). Dropping it releases only an entry that never started; a started
/// one is held, never released, because its child's end is not known.
pub struct DiagnosticEntry {
    bytes: u64,
    record: Value,
    grant_id: String,
    dir: PathBuf,
    child: DiagnosticChild,
    /// The entry was ended, or left to reconciliation: `Drop` does nothing.
    settled: bool,
    _owner: HeldLock,
}

impl DiagnosticEntry {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The grant's record.
    pub fn record(&self) -> &Value {
        &self.record
    }

    pub fn child(&self) -> DiagnosticChild {
        self.child
    }

    /// Records durably that the entry's gate is starting. From here on only
    /// a confirmed end releases the entry. An error means nothing was
    /// recorded: start no child.
    pub fn start(&mut self) -> Result<(), AdmissionError> {
        if self.child == DiagnosticChild::NotStarted {
            mark_diagnostic(&self.dir, &self.grant_id, |entry| {
                entry.diagnostic_child = Some(DiagnosticChild::Started);
            })?;
            self.child = DiagnosticChild::Started;
        }
        Ok(())
    }

    /// Ends the entry: one that never started, or whose child's end is
    /// confirmed, is released; one whose end is unknown is kept and held
    /// with the reason (only a different boot session ends it). The owner
    /// lock goes with `self`.
    pub fn finish(mut self, end: DiagnosticEnd) -> Result<Value, AdmissionError> {
        self.settled = true;
        match (self.child, end) {
            (DiagnosticChild::NotStarted, _) => {
                release_diagnostic(&self.dir, &self.grant_id, "diagnostic_not_started")
            }
            (DiagnosticChild::Started, DiagnosticEnd::Confirmed) => {
                release_diagnostic(&self.dir, &self.grant_id, "diagnostic_child_ended")
            }
            (DiagnosticChild::Started, DiagnosticEnd::Unknown(reason)) => {
                hold_diagnostic(&self.dir, &self.grant_id, &reason)
            }
        }
    }

    /// Leaves the entry as a crash of its owner would: neither the entry nor
    /// its state is touched, only the owner lock goes. The entry is then
    /// settled by its recorded state (a started one is held).
    pub fn abandon(mut self) {
        self.settled = true;
    }
}

impl Drop for DiagnosticEntry {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        // A write that fails leaves the entry; with its owner lock gone it is
        // then settled by its recorded state (a started one is held).
        let _ = match self.child {
            DiagnosticChild::NotStarted => {
                release_diagnostic(&self.dir, &self.grant_id, "diagnostic_not_started")
            }
            DiagnosticChild::Started => {
                hold_diagnostic(&self.dir, &self.grant_id, "dropped_without_end")
            }
        };
    }
}

/// Changes the diagnostic entry `grant_id` under the ledger's lock.
fn mark_diagnostic(
    dir: &Path,
    grant_id: &str,
    change: impl FnOnce(&mut Entry),
) -> Result<(), AdmissionError> {
    let locked = lock(dir)?;
    let mut ledger = locked
        .read()?
        .existing()?
        .ok_or_else(|| rejected("host_ram_entry_not_present"))?;
    let entry = ledger
        .entries
        .iter_mut()
        .find(|entry| entry.grant_id == grant_id && entry.task.is_none())
        .ok_or_else(|| rejected("host_ram_entry_not_present"))?;
    change(entry);
    locked.write(&mut ledger)
}

fn hold_diagnostic(dir: &Path, grant_id: &str, reason: &str) -> Result<Value, AdmissionError> {
    let reason = format!("diagnostic_child_end_unknown:{reason}");
    mark_diagnostic(dir, grant_id, |entry| {
        hold(entry, &reason);
    })?;
    Ok(json!({"released": false, "grant_id": grant_id, "hold": reason}))
}

fn release_diagnostic(dir: &Path, grant_id: &str, reason: &str) -> Result<Value, AdmissionError> {
    let locked = lock(dir)?;
    let Some(mut ledger) = locked.read()?.existing()? else {
        return Ok(json!({"released": false, "reason": "host_ram_entry_not_present"}));
    };
    let Some(index) = ledger
        .entries
        .iter()
        .position(|entry| entry.grant_id == grant_id && entry.task.is_none())
    else {
        return Ok(json!({"released": false, "reason": "host_ram_entry_not_present"}));
    };
    release_entry(&mut ledger, index, reason, now_unix_ms());
    locked.write(&mut ledger)?;
    Ok(json!({"released": true, "grant_id": grant_id, "reason": reason}))
}

/// Takes the host's one diagnostic entry for `bytes` (at most
/// [`MAX_DIAGNOSTIC_BYTES`]) from the ledger under `config`'s policy,
/// against the same budget as the Tasks, without waiting: another
/// diagnostic holder makes this fail with `host_ram_diagnostic_slot_busy`,
/// no room behind the live waiters in the queue with `host_ram_waiters_queued`
/// (it never passes the queue), a full budget with
/// `host_ram_budget_insufficient`, a ledger under another policy with
/// `host_ram_policy_mismatch`.
pub fn diagnostic_entry(
    config: &HostRamConfig,
    bytes: u64,
    host: &dyn Host,
) -> Result<DiagnosticEntry, AdmissionError> {
    if bytes == 0 || bytes > MAX_DIAGNOSTIC_BYTES {
        return Err(rejected("ram_grant_outside_gate_budget"));
    }
    config.validate()?;
    let dir = config.dir()?;
    let dir = dir.as_path();
    ledger_dir(dir)?;
    let owner = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(DIAGNOSTIC_OWNER_LOCK))
        .map_err(|error| rejected(format!("host_ram_arbiter_unavailable:{error}")))?;
    let metadata = owner.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } || metadata.nlink() != 1
    {
        return Err(rejected("host_ram_arbiter_identity_invalid"));
    }
    if !try_flock(&owner)
        .map_err(|error| rejected(format!("host_ram_arbiter_unavailable:{error}")))?
    {
        return Err(rejected("host_ram_diagnostic_slot_busy"));
    }
    let owner = HeldLock::new(owner);
    let locked = lock(dir)?;
    let mut ledger = locked
        .read()?
        .bound(&config.policy())
        .map_err(|mismatch| rejected(mismatch.reason))?;
    let now = now_unix_ms();
    // This process holds the owner lock now, so a diagnostic entry left in
    // the ledger is a lost owner's: settled by its recorded state before
    // anything else probes it (a held one keeps its reason).
    let mut changed = false;
    if let Some(index) = ledger.entries.iter().position(|entry| entry.task.is_none()) {
        let lost = &ledger.entries[index];
        let verdict = if lost.restarted(host) {
            Verdict::Release("owner_lost_before_restart".into())
        } else if lost.hold.is_some() {
            Verdict::Keep
        } else {
            lost_diagnostic(lost.diagnostic_child)
        };
        match verdict {
            Verdict::Keep => {}
            Verdict::Hold(reason) => changed |= hold(&mut ledger.entries[index], &reason),
            Verdict::Release(reason) => {
                release_entry(&mut ledger, index, &reason, now);
                changed = true;
            }
        }
    }
    changed |= settle(dir, &mut ledger, None, now, host);
    let memory = host.memory_bytes();
    let budget = memory.map(|memory| {
        budget_bytes(memory, ledger.policy.budget_permille)
            .saturating_sub(ledger.policy.feedback.reserved_bytes)
    });
    let held = ledger.heavy_held_bytes();
    let waiting_bytes = ledger
        .waiters
        .iter()
        .filter(|waiter| waiter.hold.is_none())
        .fold(0u64, |sum, waiter| sum.saturating_add(waiter.bytes));
    let managed_ahead = managed::heavy_ahead(&ledger, None);
    let waiting_bytes = waiting_bytes.saturating_add(managed_ahead.1);
    let waiting_count = ledger
        .waiters
        .iter()
        .filter(|waiter| waiter.hold.is_none())
        .count()
        .saturating_add(managed_ahead.0.len());
    let refused = if ledger.entries.iter().any(|entry| entry.task.is_none()) {
        Some("host_ram_diagnostic_slot_held")
    } else {
        match budget {
            None => Some("host_ram_memsize_unknown"),
            // It does not wait, and it passes no live waiter either: it is
            // admitted only behind the room of every one of them.
            Some(budget)
                if !admits(held.saturating_add(waiting_bytes), bytes, budget)
                    && waiting_bytes > 0 =>
            {
                Some("host_ram_waiters_queued")
            }
            Some(budget) if !admits(held, bytes, budget) => Some("host_ram_budget_insufficient"),
            Some(_)
                if ledger.heavy_root_count().saturating_add(waiting_count)
                    >= ledger.policy.heavy_root_limit()
                    || ledger.root_count().saturating_add(waiting_count)
                        >= ledger.policy.max_root_grants as usize =>
            {
                Some("host_ram_root_limit_or_older_ticket")
            }
            Some(_)
                if ledger.policy.max_root_grants > DEFAULT_MAX_ROOT_GRANTS
                    && !extra_root_fits(
                        ledger.root_count().saturating_add(waiting_count),
                        bytes.saturating_add(waiting_bytes),
                        host,
                    ) =>
            {
                Some("host_ram_available_memory_insufficient")
            }
            Some(_) if ledger.entries.len() + ledger.managed_roots.len() >= MAX_ENTRIES => {
                Some("host_ram_entries_full")
            }
            Some(_) => None,
        }
    };
    if let Some(reason) = refused {
        if changed {
            locked.write(&mut ledger)?;
        }
        return Err(rejected(reason));
    }
    let grant_id = format!(
        "diagnostic-{}-{}-{}",
        std::process::id(),
        now,
        SEQUENCE.fetch_add(1, Ordering::SeqCst)
    );
    ledger.entries.push(Entry {
        grant_id: grant_id.clone(),
        stage: Stage::Diagnostic,
        bytes,
        task: None,
        owner_pid: std::process::id(),
        boot_session: host.boot_session(),
        created_unix_ms: now,
        budget_bytes: budget.unwrap_or(0),
        hold: None,
        diagnostic_child: Some(DiagnosticChild::NotStarted),
        ticket: None,
    });
    locked.write(&mut ledger)?;
    Ok(DiagnosticEntry {
        bytes,
        record: json!({
            "arbiter": ARBITER, "scope": "host", "kind": "diagnostic",
            "grant_id": grant_id, "owner_lock": dir.join(DIAGNOSTIC_OWNER_LOCK),
            "owner_lock_identity": {"dev": metadata.dev(), "ino": metadata.ino()},
            "holder_pid": std::process::id(), "bytes": bytes,
            "budget": budget_record(memory, ledger.policy.budget_permille, budget, held),
            "ledger_policy": ledger.policy,
            "task_admission": "shared_budget", "use": "diagnostic_only",
            "acceptance_eligible": false, "release_proof": false,
        }),
        grant_id,
        dir: dir.to_path_buf(),
        child: DiagnosticChild::NotStarted,
        settled: false,
        _owner: owner,
    })
}

#[cfg(test)]
mod tests;
