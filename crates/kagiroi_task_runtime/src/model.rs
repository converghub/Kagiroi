//! Shared host-first Task contract from issue #91. This model grants no execution authority.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Component, Path};

use crate::guest_build::{self, GuestBuildInputV1, GuestBuildOutcomeV1, GuestBuildReceiptV1};
use crate::resident::{
    ExternalResidentStateV1, ResidentAdmittedV1, ResidentBootCheckProgressedV1,
    ResidentCandidateFixedV1, ResidentGrantChangedV1, ResidentHandoffProgressedV1,
    ResidentOperationAcceptedV1, ResidentOperationFinishedV1, ResidentOperationStartedV1,
    ResidentVerificationFinishedV1, ResidentWriterAssignedV1,
};

// Format contract for Task records (#138 PR2-reader).
//
// A Task record is `events.log` (one event envelope per line) and `head.json`.
// Each carries a schema of a family `<family>.v<N>`. This reader verifies
// exactly `TASK_EVENT_SCHEMA` envelopes whose payload `type` is one of
// `TaskEventV1::KINDS`, a `task_submitted` request of a supported create schema,
// and a `TASK_HEAD_SCHEMA` head; everything is decoded strictly.
//
// A writer that gives a record any new required meaning makes it visible to a
// reader that predates it, in one of three ways only: a new envelope schema
// version, a new event kind, or a new create-request schema version. Such a
// record reads back here as unsupported: listed, never run, changed or
// reclaimed, its bytes kept. A writer never adds fields under a known schema:
// a reader would have to drop them silently, so this reader classifies a
// record with unknown fields under a known schema as corrupt, never as
// unsupported. Every version stays within `MAX_EVENT_BYTES` per record and the
// store's log-size and event-count limits; a record beyond them is corrupt.
pub const TASK_CREATE_SCHEMA: &str = "kagiroi.task.create.v2";
/// External resident Tasks (`docs/specs/external_resident_v1.md`): `work` is
/// `external_resident` and nothing else, and only the owner creates one.
pub const TASK_CREATE_SCHEMA_V4: &str = "kagiroi.task.create.v4";
/// Reserved: never assigned to any format. Only tests use it, as the create
/// schema of a format this reader does not know (kept, listed, never run,
/// changed or reclaimed). No real format will ever take a version this
/// large, so such a test stays one of an unknown format.
pub const RESERVED_UNKNOWN_CREATE_SCHEMA: &str = "kagiroi.task.create.v999999999";
pub const TASK_CREATE_SCHEMA_FAMILY: &str = "kagiroi.task.create";
pub const TASK_EVENT_SCHEMA: &str = "kagiroi.task.event.v1";
pub const TASK_EVENT_SCHEMA_FAMILY: &str = "kagiroi.task.event";
pub const TASK_HEAD_SCHEMA: &str = "kagiroi.task.head.v1";
pub const TASK_HEAD_SCHEMA_FAMILY: &str = "kagiroi.task.head";
pub const MAX_REQUEST_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PROPOSAL_DIFF_BYTES: usize = 1024 * 1024;
pub const MAX_EVENT_BYTES: usize = MAX_REQUEST_BYTES + 4096;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceIdentityV1 {
    pub repository: String,
    pub commit: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandSpecV1 {
    pub program: String,
    pub args: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskBudgetV1 {
    pub max_wall_time_ms: u64,
    pub max_output_bytes: u64,
    pub max_steps: u32,
    pub max_attempts: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CreateTaskRequestV1 {
    pub schema: String,
    pub request_id: String,
    pub intent: String,
    pub service: String,
    pub source: SourceIdentityV1,
    pub work: TaskWorkV1,
    pub budget: TaskBudgetV1,
}

/// How the change is produced. One request contract covers a patch the
/// requester supplies and a change an agent makes from the intent; both end in
/// the same verified review, exact approval and create-only reflection.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskWorkV1 {
    /// The requester supplies the diff. The runtime reproduces the expected
    /// failure, applies the diff to an isolated copy and runs the verifier.
    ExplicitPatch {
        /// Exact files the diff may touch.
        allowed_paths: Vec<String>,
        proposal_diff: String,
        verification: CommandSpecV1,
        expected_failure_exit: i32,
    },
    /// An agent changes an isolated copy from the intent. The runtime verifies
    /// the resulting diff on a second copy with a fixed profile.
    Agent {
        adapter: AgentAdapterV1,
        profile: VerificationProfileV1,
        /// Files or directories (path prefixes) the change may touch.
        path_scope: Vec<String>,
        /// The model and reasoning effort the agent runs with. The host
        /// refuses a new agent request without them and the runtime refuses
        /// to run one. Absent only in records made before requests pinned the
        /// model; those still read back with unchanged digests, and none of
        /// them can run again. The read path goes when no such record is kept.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<AgentModelV1>,
    },
    /// One fixed, local Kagiroi guest build. This profile has no patch,
    /// approval, publication, or caller-selected command.
    GuestBuild { input: GuestBuildInputV1 },
    /// A Task external residents work in through typed operations (create
    /// v4). The owner fixes the verification profile, the scopes, what may
    /// be executed, the candidate limit and the deadline; a resident
    /// chooses none of them.
    ExternalResident {
        profile: VerificationProfileV1,
        /// Files or directories (path prefixes) residents may write.
        path_scope: Vec<String>,
        /// Files or directories residents may read. Covers `path_scope`.
        read_scope: Vec<String>,
        /// Empty, or `rust_cargo_test` alone.
        execute_profiles: Vec<ExecuteProfileV1>,
        /// The owner accepts that an `execute` sees the whole base tree at
        /// the source commit (materialized with the candidate), not only
        /// `read_scope`. `true` exactly when `execute_profiles` is non-empty.
        base_tree_visible_to_execute: bool,
        /// Candidates that may be fixed for verification, 1..=3.
        max_candidates: u8,
        /// The Task's wall-clock deadline, within 30 days of its creation.
        /// A server generation never extends it.
        expires_at_unix_ms: u64,
        /// The earlier Task this one continues, if any.
        follows: Option<TaskFollowsV1>,
    },
}

/// What a resident's `execute` may run.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ExecuteProfileV1 {
    /// `cargo test` in a Seatbelt domain without network.
    RustCargoTest,
}

/// The earlier Task a Task follows. An ended Task is never reopened: more
/// work is a new Task that names it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskFollowsV1 {
    pub task_id: String,
}

/// The model and reasoning effort an agent request pins, in the CLI's own
/// identifiers. The host checks them against the models the CLI offers the
/// signed-in account when it accepts the request; the runtime passes them to
/// the CLI explicitly, so neither the CLI's defaults nor the user's own
/// configuration decide them later.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentModelV1 {
    pub id: String,
    pub reasoning_effort: String,
    pub origin: AgentModelOriginV1,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentModelOriginV1 {
    /// The CLI's default for the signed-in account when the request was made.
    CliDefault,
    /// Chosen by the requester.
    Picked,
}

/// A CLI identifier: lower-case letters, digits, `.`, `-` and `_`, starting
/// with a letter or digit so it can never read as an option.
pub fn cli_identifier(value: &str, bound: usize) -> bool {
    value.len() <= bound
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentAdapterV1 {
    /// The installed Codex CLI, using its own login.
    CodexCli,
    /// The installed Claude Code binary through the Claude Agent SDK, started
    /// by the fixed sidecar and with the user's own API key (#180).
    ClaudeAgentSdk,
    /// An adapter this build does not have (#180). A record written by a
    /// build that has it reads back here with its bytes and digests, so a
    /// store that holds one still opens and the Task stays as recorded: it can
    /// be listed, shown, approved or stopped like any other. This build never
    /// runs such a Task and never accepts a new request for one.
    Unknown(AdapterName),
}

impl AgentAdapterV1 {
    /// The adapter's name as requests and records carry it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::CodexCli => "codex_cli",
            Self::ClaudeAgentSdk => "claude_agent_sdk",
            Self::Unknown(name) => name.as_str(),
        }
    }
}

impl Serialize for AgentAdapterV1 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AgentAdapterV1 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        match name.as_str() {
            "codex_cli" => Ok(Self::CodexCli),
            "claude_agent_sdk" => Ok(Self::ClaudeAgentSdk),
            other => AdapterName::new(other)
                .map(Self::Unknown)
                .ok_or_else(|| serde::de::Error::custom("invalid agent adapter name")),
        }
    }
}

/// The name of an adapter this build does not have, kept exactly as written:
/// a plain identifier of at most 64 bytes, held inline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AdapterName {
    bytes: [u8; 64],
    len: u8,
}

impl AdapterName {
    pub fn new(name: &str) -> Option<Self> {
        if !cli_identifier(name, 64) {
            return None;
        }
        let mut bytes = [0u8; 64];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        Some(Self {
            bytes,
            len: name.len() as u8,
        })
    }

    pub fn as_str(&self) -> &str {
        // Only `new` builds one, from an ASCII identifier.
        std::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or_default()
    }
}

impl fmt::Debug for AdapterName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerificationProfileV1 {
    /// `cargo test --offline --locked` in a Seatbelt domain without network.
    RustCargoTest,
    /// The source repository's own DevelopmentCycleV1 on the change, run in
    /// a Task-owned lane by the xtask built from the base commit
    /// (`dev --isolated-candidate-execution seatbelt-cargo`): gates that
    /// execute candidate code run in its isolated Seatbelt lane; any other
    /// gate, a live requirement or a cycle that is not a local pass stops the
    /// Task with a typed reason.
    KagiroiDevelopmentCycle,
}

impl CreateTaskRequestV1 {
    /// The requester's diff, for explicit-patch work.
    pub fn proposal_diff(&self) -> Option<&str> {
        match &self.work {
            TaskWorkV1::ExplicitPatch { proposal_diff, .. } => Some(proposal_diff),
            TaskWorkV1::Agent { .. }
            | TaskWorkV1::GuestBuild { .. }
            | TaskWorkV1::ExternalResident { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ArtifactRefV1 {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Submitted,
    Admitted,
    Planning,
    Ready,
    Executing,
    AwaitingApproval,
    Applying,
    Completed,
    Cancelled,
    RolledBack,
    Failed,
    Quarantined,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::RolledBack | Self::Failed | Self::Quarantined
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum TaskEventV1 {
    TaskSubmitted {
        request: CreateTaskRequestV1,
    },
    TaskAdmitted,
    WorkspaceCreated {
        path: String,
    },
    StepStarted {
        step: String,
    },
    ToolCompleted {
        step: String,
        receipt: Value,
    },
    FileMutationPrepared {
        patch_sha256: String,
    },
    VerificationCompleted {
        passed: bool,
    },
    ApprovalRequested {
        review: Value,
    },
    /// Exact operator approval bound to one review sequence, diff digest,
    /// source commit and designated branch. It authorizes only that effect.
    ApprovalGranted {
        approval: Value,
    },
    CancellationRequested,
    TaskCancelled,
    /// Withdraw a verified proposal and retain the identity of a separately
    /// measured replacement. The link grants no rights in either Task.
    VerificationSuperseded {
        original_sha256: String,
        replacement_task: String,
        replacement_sequence: u64,
        replacement_sha256: String,
    },
    TaskFailed {
        reason: String,
    },
    TaskQuarantined {
        reason: String,
    },
    /// The approved change exists as the designated branch; the record names
    /// the created ref, commit and tree.
    TaskCompleted {
        reflection: Value,
    },
    GuestBuildFinished {
        receipt: GuestBuildReceiptV1,
    },
    // External resident Tasks only (create v4, contract 5): any other Task
    // refuses these kinds.
    ResidentAdmitted(ResidentAdmittedV1),
    ResidentGrantChanged(ResidentGrantChangedV1),
    ResidentWriterAssigned(ResidentWriterAssignedV1),
    ResidentOperationAccepted(ResidentOperationAcceptedV1),
    ResidentOperationStarted(ResidentOperationStartedV1),
    ResidentOperationFinished(ResidentOperationFinishedV1),
    ResidentCandidateFixed(ResidentCandidateFixedV1),
    ResidentVerificationFinished(ResidentVerificationFinishedV1),
    ResidentHandoffProgressed(ResidentHandoffProgressedV1),
    /// The owner's boot check of a fixed candidate moved on.
    ResidentBootCheckProgressed(ResidentBootCheckProgressedV1),
    /// The owner took the review request back; the Task is Ready again.
    ResidentReviewWithdrawn,
    /// The Task's deadline passed: no new effect, then it ends cancelled.
    ResidentTaskExpired,
}

impl TaskEventV1 {
    /// Every `type` tag this reader decodes. A well-formed envelope of
    /// `TASK_EVENT_SCHEMA` with another kind is a newer writer's event.
    pub const KINDS: [&'static str; 28] = [
        "task_submitted",
        "task_admitted",
        "workspace_created",
        "step_started",
        "tool_completed",
        "file_mutation_prepared",
        "verification_completed",
        "approval_requested",
        "approval_granted",
        "cancellation_requested",
        "task_cancelled",
        "verification_superseded",
        "task_failed",
        "task_quarantined",
        "task_completed",
        "guest_build_finished",
        "resident_admitted",
        "resident_grant_changed",
        "resident_writer_assigned",
        "resident_operation_accepted",
        "resident_operation_started",
        "resident_operation_finished",
        "resident_candidate_fixed",
        "resident_verification_finished",
        "resident_handoff_progressed",
        "resident_boot_check_progressed",
        "resident_review_withdrawn",
        "resident_task_expired",
    ];

    /// The serialized `type` tag, without serializing the payload.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::TaskSubmitted { .. } => "task_submitted",
            Self::TaskAdmitted => "task_admitted",
            Self::WorkspaceCreated { .. } => "workspace_created",
            Self::StepStarted { .. } => "step_started",
            Self::ToolCompleted { .. } => "tool_completed",
            Self::FileMutationPrepared { .. } => "file_mutation_prepared",
            Self::VerificationCompleted { .. } => "verification_completed",
            Self::ApprovalRequested { .. } => "approval_requested",
            Self::ApprovalGranted { .. } => "approval_granted",
            Self::CancellationRequested => "cancellation_requested",
            Self::TaskCancelled => "task_cancelled",
            Self::VerificationSuperseded { .. } => "verification_superseded",
            Self::TaskFailed { .. } => "task_failed",
            Self::TaskQuarantined { .. } => "task_quarantined",
            Self::TaskCompleted { .. } => "task_completed",
            Self::GuestBuildFinished { .. } => "guest_build_finished",
            Self::ResidentAdmitted(_) => "resident_admitted",
            Self::ResidentGrantChanged(_) => "resident_grant_changed",
            Self::ResidentWriterAssigned(_) => "resident_writer_assigned",
            Self::ResidentOperationAccepted(_) => "resident_operation_accepted",
            Self::ResidentOperationStarted(_) => "resident_operation_started",
            Self::ResidentOperationFinished(_) => "resident_operation_finished",
            Self::ResidentCandidateFixed(_) => "resident_candidate_fixed",
            Self::ResidentVerificationFinished(_) => "resident_verification_finished",
            Self::ResidentHandoffProgressed(_) => "resident_handoff_progressed",
            Self::ResidentBootCheckProgressed(_) => "resident_boot_check_progressed",
            Self::ResidentReviewWithdrawn => "resident_review_withdrawn",
            Self::ResidentTaskExpired => "resident_task_expired",
        }
    }

    /// The kinds only external resident (v4) Tasks record.
    pub fn is_external_resident(&self) -> bool {
        matches!(
            self,
            Self::ResidentAdmitted(_)
                | Self::ResidentGrantChanged(_)
                | Self::ResidentWriterAssigned(_)
                | Self::ResidentOperationAccepted(_)
                | Self::ResidentOperationStarted(_)
                | Self::ResidentOperationFinished(_)
                | Self::ResidentCandidateFixed(_)
                | Self::ResidentVerificationFinished(_)
                | Self::ResidentHandoffProgressed(_)
                | Self::ResidentBootCheckProgressed(_)
                | Self::ResidentReviewWithdrawn
                | Self::ResidentTaskExpired
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EventEnvelopeV1 {
    pub schema: String,
    pub event_id: String,
    pub task_id: String,
    pub sequence: u64,
    pub correlation_id: String,
    pub causation_id: String,
    pub source_service: String,
    pub prior_state_digest: String,
    pub next_state_digest: String,
    pub evidence_refs: Vec<ArtifactRefV1>,
    pub payload: TaskEventV1,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TaskSnapshotV1 {
    pub task_id: String,
    pub request: CreateTaskRequestV1,
    pub state: TaskState,
    pub sequence: u64,
    pub events: Vec<EventEnvelopeV1>,
    pub evidence: Vec<Value>,
    pub workspace: Option<String>,
    pub active_step: Option<String>,
    pub steps_started: u32,
    pub verification_passed: bool,
    pub cancel_requested: bool,
    pub terminal_reason: Option<String>,
    pub guest_actual: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    /// External resident (v4) Tasks only: their resident state, replayed
    /// from the record. Absent for every other Task, and then not part of
    /// its state digest either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external: Option<ExternalResidentStateV1>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskError {
    InvalidRequest(String),
    NotFound,
    Conflict,
    SequenceConflict {
        expected: u64,
        actual: u64,
    },
    InvalidTransition(String),
    UnsafePath(String),
    Corrupt(String),
    Io(String),
    Busy,
    BudgetExceeded(String),
    Rejected(String),
    /// A well-formed Task record in a recognized format family, at a version
    /// or with an event this reader does not know (see the format contract
    /// above). `reason` is a fixed code, never record content; the record is
    /// kept as it is. `readable_sequence` is the verified prefix, if any.
    Unsupported {
        reason: &'static str,
        readable_sequence: Option<u64>,
    },
}

/// Why a Task record is not verified by this reader (#138 PR2-reader).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnreadableClass {
    /// A newer writer's record: kept, listed, never run, changed or reclaimed.
    Unsupported,
    /// Not a well-formed record of any format this reader recognizes.
    Corrupt,
}

impl UnreadableClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unsupported => "unsupported",
            Self::Corrupt => "corrupt",
        }
    }

    /// The typed refusal of any effect on such a Task.
    pub fn refusal(self) -> &'static str {
        match self {
            Self::Unsupported => "task_record_unsupported",
            Self::Corrupt => "task_record_corrupt",
        }
    }
}

impl TaskError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(_) => "invalid_request",
            Self::NotFound => "task_not_found",
            Self::Conflict => "idempotency_conflict",
            Self::SequenceConflict { .. } => "sequence_conflict",
            Self::InvalidTransition(_) => "invalid_transition",
            Self::UnsafePath(_) => "unsafe_path",
            Self::Corrupt(_) => "task_store_corrupt",
            Self::Io(_) => "task_store_io",
            Self::Busy => "task_store_busy",
            Self::BudgetExceeded(_) => "task_budget_exceeded",
            Self::Rejected(_) => "task_rejected",
            Self::Unsupported { .. } => "task_record_unsupported",
        }
    }

    /// The class of an error from a strict read of a Task record: `Some`
    /// when the record's own bytes are unsupported or corrupt, `None` for a
    /// failure to read them (contention, I/O, an unsafe path, a budget).
    pub fn unreadable_class(&self) -> Option<UnreadableClass> {
        match self {
            Self::Unsupported { .. } => Some(UnreadableClass::Unsupported),
            Self::Corrupt(_) => Some(UnreadableClass::Corrupt),
            _ => None,
        }
    }
}

/// `Some(N)` when `schema` is `<family>.v<N>` with `N` a positive decimal
/// without leading zeros: a version of a format family this reader knows of.
pub fn schema_version(schema: &str, family: &str) -> Option<u32> {
    let digits = schema.strip_prefix(family)?.strip_prefix(".v")?;
    if digits.is_empty()
        || digits.len() > 9
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    digits.parse().ok()
}

/// A name a newer writer may give an event kind: a lower-case snake_case
/// identifier of at most 64 bytes.
pub fn event_kind_name(kind: &str) -> bool {
    kind.len() <= 64
        && kind.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl fmt::Display for TaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.code())?;
        match self {
            Self::InvalidRequest(message)
            | Self::InvalidTransition(message)
            | Self::UnsafePath(message)
            | Self::Corrupt(message)
            | Self::Io(message)
            | Self::BudgetExceeded(message)
            | Self::Rejected(message) => write!(f, ": {message}"),
            Self::SequenceConflict { expected, actual } => {
                write!(f, ": expected {expected}, current {actual}")
            }
            Self::Unsupported { reason, .. } => write!(f, ": {reason}"),
            _ => Ok(()),
        }
    }
}

impl std::error::Error for TaskError {}

impl From<std::io::Error> for TaskError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn task_id_for_request(request_id: &str) -> String {
    format!("task-{}", sha256(request_id.as_bytes()))
}

pub fn validate_task_id(id: &str) -> Result<(), TaskError> {
    if id.len() != 69 || !id.starts_with("task-") || !lower_hex(&id[5..]) {
        return Err(TaskError::UnsafePath("invalid task ID".into()));
    }
    Ok(())
}

fn lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub fn safe_relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && !value
            .bytes()
            .any(|byte| byte < 32 || byte == 127 || byte == b'\\')
        && !Path::new(value).is_absolute()
        && value
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git"))
        && Path::new(value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn absolute_path(value: &str) -> bool {
    value.len() <= 4096
        && !value.bytes().any(|byte| byte < 32 || byte == 127)
        && Path::new(value).is_absolute()
        && !Path::new(value)
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
}

pub fn validate_request(request: &CreateTaskRequestV1) -> Result<(), TaskError> {
    let invalid = |message: &str| TaskError::InvalidRequest(message.into());
    // One create schema per kind of work: v4 carries external resident work
    // and nothing else, and no other schema carries it.
    let expected_schema = match &request.work {
        TaskWorkV1::GuestBuild { .. } => guest_build::CREATE_SCHEMA,
        TaskWorkV1::ExternalResident { .. } => TASK_CREATE_SCHEMA_V4,
        _ => TASK_CREATE_SCHEMA,
    };
    if request.schema != expected_schema {
        return Err(invalid("unsupported schema"));
    }
    // Identifiers are single-line; the intent is prose and may span lines
    // (line feeds, carriage returns and tabs), but no other control character.
    for (name, value, bound, prose) in [
        ("request_id", request.request_id.as_str(), 128, false),
        ("intent", request.intent.as_str(), 16_384, true),
        ("service", request.service.as_str(), 128, false),
    ] {
        let forbidden = |c: char| c.is_control() && !(prose && matches!(c, '\n' | '\r' | '\t'));
        if value.trim().is_empty() || value.len() > bound || value.chars().any(forbidden) {
            return Err(invalid(&format!("invalid {name}")));
        }
    }
    if !absolute_path(&request.source.repository)
        || !matches!(request.source.commit.len(), 40 | 64)
        || !lower_hex(&request.source.commit)
    {
        return Err(invalid(
            "explicit repository path and exact commit required",
        ));
    }
    match &request.work {
        TaskWorkV1::ExplicitPatch {
            allowed_paths,
            proposal_diff,
            verification,
            expected_failure_exit,
        } => {
            validate_paths(allowed_paths, 128).map_err(|_| invalid("invalid allowed paths"))?;
            if proposal_diff.is_empty()
                || proposal_diff.len() > MAX_PROPOSAL_DIFF_BYTES
                || proposal_diff.as_bytes().contains(&0)
            {
                return Err(invalid("invalid proposal diff"));
            }
            if !absolute_path(&verification.program)
                || verification.args.len() > 64
                || verification
                    .args
                    .iter()
                    .any(|arg| arg.len() > 8192 || arg.as_bytes().contains(&0))
                || verification.args.iter().map(String::len).sum::<usize>() > 65_536
            {
                return Err(invalid("invalid verification command"));
            }
            if !(1..=255).contains(expected_failure_exit) {
                return Err(invalid("expected failure exit must be 1..255"));
            }
        }
        TaskWorkV1::Agent {
            path_scope, model, ..
        } => {
            validate_paths(path_scope, 32).map_err(|_| invalid("invalid path scope"))?;
            if let Some(model) = model
                && (!cli_identifier(&model.id, 64) || !cli_identifier(&model.reasoning_effort, 16))
            {
                return Err(invalid("invalid agent model"));
            }
        }
        TaskWorkV1::GuestBuild { input } => {
            if !input.valid()
                || request.request_id != input.request_id()
                || request.service != input.workload.service()
                || request.budget.max_steps != 1
            {
                return Err(invalid("invalid fixed guest build input"));
            }
        }
        // The deadline is checked against a clock only when the Task is
        // created (`validate_request_at`): replay never depends on the time.
        TaskWorkV1::ExternalResident {
            profile,
            path_scope,
            read_scope,
            execute_profiles,
            base_tree_visible_to_execute,
            max_candidates,
            expires_at_unix_ms,
            follows,
            ..
        } => {
            validate_paths(path_scope, 32).map_err(|_| invalid("invalid path scope"))?;
            validate_paths(read_scope, 64).map_err(|_| invalid("invalid read scope"))?;
            if !path_scope.iter().all(|path| {
                read_scope.iter().any(|scope| {
                    path == scope
                        || path
                            .strip_prefix(scope.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                })
            }) {
                return Err(invalid("read scope must cover the path scope"));
            }
            if !(execute_profiles.is_empty()
                || execute_profiles.as_slice() == [ExecuteProfileV1::RustCargoTest])
            {
                return Err(invalid("execute profiles must be empty or rust_cargo_test"));
            }
            // An execute runs on the whole base tree: the owner says so
            // explicitly whenever one may run, and only then.
            if *base_tree_visible_to_execute == execute_profiles.is_empty() {
                return Err(invalid(
                    "base tree visibility must be accepted exactly when execute profiles are given",
                ));
            }
            if !(1..=3).contains(max_candidates) || *expires_at_unix_ms == 0 {
                return Err(invalid("candidate limit 1..3 and a deadline required"));
            }
            // One verification of its profile must fit the step budget.
            if request.budget.max_steps < crate::runner::verification_steps(profile) {
                return Err(invalid("step budget below one verification of the profile"));
            }
            if let Some(follows) = follows
                && (validate_task_id(&follows.task_id).is_err()
                    || follows.task_id == task_id_for_request(&request.request_id))
            {
                return Err(invalid("invalid follows"));
            }
        }
    }
    let budget = &request.budget;
    let wall_time_valid = match &request.work {
        TaskWorkV1::GuestBuild { input }
            if input.workload == crate::guest_build::GuestBuildWorkload::KernelImage =>
        {
            (1..=7_200_000).contains(&budget.max_wall_time_ms)
                || budget.max_wall_time_ms == crate::guest_build::COLD_KERNEL_IMAGE_TASK_MS
        }
        _ => (1..=3_600_000).contains(&budget.max_wall_time_ms),
    };
    if !wall_time_valid
        || !(1..=8 * 1024 * 1024).contains(&budget.max_output_bytes)
        || !(1..=64).contains(&budget.max_steps)
        || budget.max_attempts != 1
    {
        return Err(invalid("finite execution budget and one attempt required"));
    }
    if serde_json::to_vec(request)
        .map_err(|error| invalid(&error.to_string()))?
        .len()
        > MAX_REQUEST_BYTES
    {
        return Err(invalid("request size limit"));
    }
    Ok(())
}

/// `validate_request` for a Task being created now: an external resident
/// Task's deadline must lie after `now_unix_ms` and within 30 days of it.
/// Only creation reads a clock; the reducer and replay never do.
pub fn validate_request_at(
    request: &CreateTaskRequestV1,
    now_unix_ms: u64,
) -> Result<(), TaskError> {
    validate_request(request)?;
    if let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = &request.work
        && (*expires_at_unix_ms <= now_unix_ms
            || *expires_at_unix_ms - now_unix_ms > crate::resident::MAX_TASK_LIFETIME_MS)
    {
        return Err(TaskError::InvalidRequest(
            "deadline must lie within 30 days".into(),
        ));
    }
    Ok(())
}

/// Non-empty, bounded, safe, relative and unique.
pub(crate) fn validate_paths(paths: &[String], limit: usize) -> Result<(), ()> {
    if paths.is_empty() || paths.len() > limit || paths.iter().any(|path| !safe_relative_path(path))
    {
        return Err(());
    }
    let mut sorted = paths.to_vec();
    sorted.sort();
    sorted.dedup();
    if sorted.len() != paths.len() {
        return Err(());
    }
    Ok(())
}

/// Pure state transition. File writes, child execution and authorization stay outside this function.
pub fn apply_event(
    previous: Option<&TaskSnapshotV1>,
    task_id: &str,
    event: &TaskEventV1,
) -> Result<TaskSnapshotV1, TaskError> {
    apply_event_with_digest(previous, task_id, event, &mut |bytes| Ok(sha256(bytes)))
}

/// The same V1 reducer with an explicit hashing operation. Maintenance supplies
/// a quota-checked digest; ordinary writers retain the identical byte contract.
pub(crate) fn apply_event_with_digest(
    previous: Option<&TaskSnapshotV1>,
    task_id: &str,
    event: &TaskEventV1,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<TaskSnapshotV1, TaskError> {
    validate_task_id(task_id)?;
    if let TaskEventV1::TaskSubmitted { request } = event {
        if previous.is_some() {
            return Err(TaskError::InvalidTransition(
                "task already submitted".into(),
            ));
        }
        validate_request(request)?;
        if task_id != format!("task-{}", digest(request.request_id.as_bytes())?) {
            return Err(TaskError::InvalidRequest(
                "task/request identity mismatch".into(),
            ));
        }
        return Ok(TaskSnapshotV1 {
            task_id: task_id.into(),
            request: request.clone(),
            state: TaskState::Submitted,
            sequence: 1,
            events: Vec::new(),
            evidence: Vec::new(),
            workspace: None,
            active_step: None,
            steps_started: 0,
            verification_passed: false,
            cancel_requested: false,
            terminal_reason: None,
            guest_actual: false,
            acceptance_eligible: false,
            release_proof: false,
            external: matches!(request.work, TaskWorkV1::ExternalResident { .. })
                .then(ExternalResidentStateV1::initial),
        });
    }
    let previous = previous.ok_or_else(|| TaskError::InvalidTransition("missing submit".into()))?;
    if previous.task_id != task_id || previous.state.is_terminal() {
        return Err(TaskError::InvalidTransition(
            "task identity or terminal state".into(),
        ));
    }
    // External resident Tasks have their own reducer; their kinds are
    // refused on any other Task, whose rules below stay as they were.
    if matches!(previous.request.work, TaskWorkV1::ExternalResident { .. }) {
        return crate::resident::apply_event(previous, event, digest);
    }
    if event.is_external_resident() {
        return Err(TaskError::InvalidTransition(
            "external resident event on another kind of task".into(),
        ));
    }
    if previous.cancel_requested
        && !matches!(
            event,
            TaskEventV1::ToolCompleted { .. }
                | TaskEventV1::TaskCancelled
                | TaskEventV1::TaskQuarantined { .. }
                | TaskEventV1::GuestBuildFinished { .. }
        )
    {
        return Err(TaskError::InvalidTransition(
            "cancellation prevents new effects".into(),
        ));
    }
    let mut next = previous.clone();
    next.sequence = previous
        .sequence
        .checked_add(1)
        .ok_or_else(|| TaskError::BudgetExceeded("event sequence overflow".into()))?;
    let invalid =
        || TaskError::InvalidTransition(format!("event not permitted in {:?}", previous.state));
    if matches!(&previous.request.work, TaskWorkV1::GuestBuild { .. })
        && !matches!(
            event,
            TaskEventV1::TaskAdmitted
                | TaskEventV1::StepStarted { .. }
                | TaskEventV1::CancellationRequested
                | TaskEventV1::TaskCancelled
                | TaskEventV1::TaskQuarantined { .. }
                | TaskEventV1::GuestBuildFinished { .. }
        )
    {
        return Err(invalid());
    }
    match event {
        TaskEventV1::TaskSubmitted { .. } => unreachable!(),
        // Refused above.
        TaskEventV1::ResidentAdmitted(_)
        | TaskEventV1::ResidentGrantChanged(_)
        | TaskEventV1::ResidentWriterAssigned(_)
        | TaskEventV1::ResidentOperationAccepted(_)
        | TaskEventV1::ResidentOperationStarted(_)
        | TaskEventV1::ResidentOperationFinished(_)
        | TaskEventV1::ResidentCandidateFixed(_)
        | TaskEventV1::ResidentVerificationFinished(_)
        | TaskEventV1::ResidentHandoffProgressed(_)
        | TaskEventV1::ResidentBootCheckProgressed(_)
        | TaskEventV1::ResidentReviewWithdrawn
        | TaskEventV1::ResidentTaskExpired => return Err(invalid()),
        TaskEventV1::TaskAdmitted => {
            if previous.state != TaskState::Submitted {
                return Err(invalid());
            }
            next.state = TaskState::Admitted;
        }
        TaskEventV1::WorkspaceCreated { path } => {
            if previous.state != TaskState::Admitted
                || previous.workspace.is_some()
                || previous.active_step.is_some()
                || !absolute_path(path)
            {
                return Err(invalid());
            }
            next.workspace = Some(path.clone());
            next.state = TaskState::Ready;
        }
        TaskEventV1::StepStarted { step } => {
            if !matches!(
                previous.state,
                TaskState::Admitted | TaskState::Ready | TaskState::Executing | TaskState::Applying
            ) || previous.active_step.is_some()
                || step.is_empty()
                || step.len() > 128
                || step.chars().any(char::is_control)
                || matches!(&previous.request.work, TaskWorkV1::GuestBuild { input } if step != input.workload.step())
            {
                return Err(invalid());
            }
            if previous.steps_started >= previous.request.budget.max_steps {
                return Err(TaskError::BudgetExceeded("step count".into()));
            }
            next.steps_started += 1;
            next.active_step = Some(step.clone());
            next.verification_passed = false;
            next.state = TaskState::Executing;
        }
        TaskEventV1::ToolCompleted { step, receipt } => {
            if previous.state != TaskState::Executing
                || previous.active_step.as_ref() != Some(step)
                || !receipt.is_object()
            {
                return Err(invalid());
            }
            next.active_step = None;
            next.evidence.push(receipt.clone());
            if previous.workspace.is_none() {
                next.state = TaskState::Admitted;
            }
        }
        TaskEventV1::FileMutationPrepared { patch_sha256 } => {
            let supplied = patch_sha256.strip_prefix("sha256:").unwrap_or(patch_sha256);
            // A supplied diff is bound to the request; an agent's diff is bound
            // by this record and re-checked against the verified tree later.
            let bound = match previous.request.proposal_diff() {
                Some(diff) => supplied == digest(diff.as_bytes())?,
                None => true,
            };
            if previous.state != TaskState::Executing
                || previous.active_step.is_some()
                || supplied.len() != 64
                || !lower_hex(supplied)
                || !bound
            {
                return Err(invalid());
            }
            next.verification_passed = false;
            next.state = TaskState::Applying;
        }
        TaskEventV1::VerificationCompleted { passed } => {
            if previous.state != TaskState::Executing || previous.active_step.is_some() {
                return Err(invalid());
            }
            next.verification_passed = *passed;
            next.state = if *passed {
                TaskState::Ready
            } else {
                TaskState::Failed
            };
            if !passed {
                next.terminal_reason = Some("verification_failed".into());
            }
        }
        TaskEventV1::ApprovalRequested { review } => {
            if previous.state != TaskState::Ready
                || !previous.verification_passed
                || !review.is_object()
            {
                return Err(invalid());
            }
            next.evidence.push(review.clone());
            next.state = TaskState::AwaitingApproval;
        }
        TaskEventV1::VerificationSuperseded {
            original_sha256,
            replacement_task,
            replacement_sequence,
            replacement_sha256,
        } => {
            // Replay is local to this record. Consumers revalidate the other
            // Task's live permission, generation and artifact before use.
            if previous.state != TaskState::AwaitingApproval
                || !matches!(previous.request.work, TaskWorkV1::ExplicitPatch { .. })
                || previous.active_step.is_some()
                || !previous.verification_passed
                || replacement_task == task_id
                || validate_task_id(replacement_task).is_err()
                || *replacement_sequence == 0
                || replacement_sha256.len() != 64
                || !lower_hex(replacement_sha256)
                || replacement_sha256 == original_sha256
                || !previous.events.iter().any(|entry| {
                    matches!(&entry.payload, TaskEventV1::ToolCompleted { step, .. } if step == "verify")
                        && entry.evidence_refs.iter().any(|item| {
                            item.name == "verify.stdout" && item.sha256 == *original_sha256
                        })
                })
            {
                return Err(invalid());
            }
            // The snapshot digest excludes event history. Bind the link in
            // evidence without adding the other Task's bytes to local artifacts.
            next.evidence
                .push(serde_json::to_value(event).map_err(|e| TaskError::Rejected(e.to_string()))?);
            next.cancel_requested = true;
            next.state = TaskState::Cancelled;
            next.terminal_reason = Some("verification_superseded".into());
        }
        TaskEventV1::TaskCancelled => {
            if previous.active_step.is_some() {
                return Err(TaskError::InvalidTransition(
                    "active effect requires a termination receipt".into(),
                ));
            }
            next.cancel_requested = true;
            next.state = TaskState::Cancelled;
            next.terminal_reason = Some("cancel_requested".into());
        }
        TaskEventV1::CancellationRequested => {
            next.cancel_requested = true;
        }
        TaskEventV1::TaskFailed { reason } | TaskEventV1::TaskQuarantined { reason } => {
            if reason.is_empty() || reason.len() > 4096 || reason.as_bytes().contains(&0) {
                return Err(invalid());
            }
            next.state = if matches!(event, TaskEventV1::TaskQuarantined { .. }) {
                TaskState::Quarantined
            } else {
                TaskState::Failed
            };
            next.terminal_reason = Some(reason.clone());
        }
        TaskEventV1::ApprovalGranted { approval } => {
            if previous.state != TaskState::AwaitingApproval
                || !previous.verification_passed
                || previous.active_step.is_some()
                || !approval.is_object()
            {
                return Err(invalid());
            }
            next.evidence.push(approval.clone());
            next.state = TaskState::Applying;
        }
        // Completion requires a granted approval in this task's own history;
        // review-ready alone (AwaitingApproval) can never complete a task.
        TaskEventV1::TaskCompleted { reflection } => {
            let approved = previous
                .events
                .iter()
                .any(|event| matches!(event.payload, TaskEventV1::ApprovalGranted { .. }));
            if !approved
                || !matches!(previous.state, TaskState::Applying | TaskState::Executing)
                || previous.active_step.is_some()
                || !reflection.is_object()
            {
                return Err(invalid());
            }
            next.evidence.push(reflection.clone());
            next.state = TaskState::Completed;
            next.terminal_reason = Some("reflected_to_designated_branch".into());
        }
        TaskEventV1::GuestBuildFinished { receipt } => {
            let TaskWorkV1::GuestBuild { input } = &previous.request.work else {
                return Err(invalid());
            };
            if previous.state != TaskState::Executing
                || previous.active_step.as_deref() != Some(input.workload.step())
                || !receipt.valid_for(input, previous.request.budget.max_output_bytes)
            {
                return Err(invalid());
            }
            next.evidence.push(
                serde_json::to_value(receipt)
                    .map_err(|error| TaskError::Corrupt(error.to_string()))?,
            );
            let reason = receipt.outcome.reason();
            if receipt.outcome == GuestBuildOutcomeV1::TerminationUnknown {
                next.state = TaskState::Quarantined;
                next.terminal_reason = Some(reason.into());
            } else {
                next.active_step = None;
                next.terminal_reason = Some(reason.into());
                next.state = if previous.cancel_requested {
                    next.terminal_reason = Some("cancel_requested".into());
                    TaskState::Cancelled
                } else if receipt.outcome.succeeded() {
                    next.guest_actual = true;
                    next.verification_passed = true;
                    TaskState::Completed
                } else {
                    TaskState::Failed
                };
            }
        }
    }
    Ok(next)
}

/// The snapshot as it is digested: every field in declaration order, with the
/// envelope history serialized as an empty list. Borrowing avoids cloning the
/// request and the history for every replayed record. `external` is left out
/// when absent, so the bytes of every Task without it (v2, v3) are unchanged.
#[derive(Serialize)]
struct DigestedState<'a> {
    task_id: &'a str,
    request: &'a CreateTaskRequestV1,
    state: TaskState,
    sequence: u64,
    events: [(); 0],
    evidence: &'a [Value],
    workspace: &'a Option<String>,
    active_step: &'a Option<String>,
    steps_started: u32,
    verification_passed: bool,
    cancel_requested: bool,
    terminal_reason: &'a Option<String>,
    guest_actual: bool,
    acceptance_eligible: bool,
    release_proof: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    external: Option<&'a ExternalResidentStateV1>,
}

pub fn state_digest(snapshot: Option<&TaskSnapshotV1>) -> Result<String, TaskError> {
    state_digest_with(snapshot, &mut |bytes| Ok(sha256(bytes)))
}

/// Serialize exactly the legacy V1 digested state, then admit its actual byte
/// length before hashing. A log-length estimate cannot bound repeated state
/// digests: each replayed event includes the full request and accrued evidence.
pub(crate) fn state_digest_with(
    snapshot: Option<&TaskSnapshotV1>,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<String, TaskError> {
    match snapshot {
        None => digest(b"kagiroi.task.initial.v1"),
        Some(s) => {
            // Envelope history is independently validated by replay. Excluding it avoids recursive digests.
            let state = DigestedState {
                task_id: &s.task_id,
                request: &s.request,
                state: s.state,
                sequence: s.sequence,
                events: [],
                evidence: &s.evidence,
                workspace: &s.workspace,
                active_step: &s.active_step,
                steps_started: s.steps_started,
                verification_passed: s.verification_passed,
                cancel_requested: s.cancel_requested,
                terminal_reason: &s.terminal_reason,
                guest_actual: s.guest_actual,
                acceptance_eligible: s.acceptance_eligible,
                release_proof: s.release_proof,
                external: s.external.as_ref(),
            };
            let bytes = serde_json::to_vec(&state)
                .map_err(|error| TaskError::Corrupt(error.to_string()))?;
            digest(&bytes)
        }
    }
}

/// Artifact references are derived from the committed receipt/review, never from a directory scan.
pub fn event_evidence_refs(event: &TaskEventV1) -> Result<Vec<ArtifactRefV1>, TaskError> {
    let refs: Vec<ArtifactRefV1> = match event {
        TaskEventV1::GuestBuildFinished { receipt } => std::iter::once(receipt.capture.clone())
            .chain(receipt.service_bundle.iter().cloned())
            .collect(),
        event if event.is_external_resident() => crate::resident::evidence_refs(event),
        TaskEventV1::ToolCompleted { receipt, .. }
        | TaskEventV1::ApprovalRequested { review: receipt } => {
            let Some(value) = receipt.get("artifacts") else {
                return Ok(Vec::new());
            };
            serde_json::from_value(value.clone()).map_err(|error| {
                TaskError::Rejected(format!("invalid artifact references: {error}"))
            })?
        }
        _ => return Ok(Vec::new()),
    };
    if refs.len() > 64 {
        return Err(TaskError::BudgetExceeded("artifact reference count".into()));
    }
    let mut names = std::collections::BTreeSet::new();
    for artifact in &refs {
        if !safe_relative_path(&artifact.name)
            || artifact.name.contains('/')
            || artifact.sha256.len() != 64
            || !lower_hex(&artifact.sha256)
            || artifact.bytes > 16 * 1024 * 1024
            || !names.insert(&artifact.name)
        {
            return Err(TaskError::Rejected(
                "invalid or duplicate artifact reference".into(),
            ));
        }
    }
    Ok(refs)
}
