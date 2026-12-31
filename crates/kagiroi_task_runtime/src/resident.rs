//! External resident Tasks (create v4): the Task-side part of the common
//! contract `docs/specs/external_resident_v1.md` (#441/#444).
//!
//! The Task record stays the one source of truth. `ExternalResidentStateV1`
//! is a projection replayed from the record's events
//! (`TaskSnapshotV1::external`); only v4 Tasks have one, and only their state
//! digests include it, so every v2/v3 record keeps its bytes and digests.
//!
//! A resident operation is accepted in the contract's order (7.2): the
//! subject's participation, then the operation key, then the conditions of a
//! new request, all decided on one strict read whose sequence the append is
//! compared against. A grant, writer or revision that changes after the
//! check makes the append fail; the retry answers from the newer record.
//!
//! Nothing here authenticates a resident or verifies the owner's presence:
//! callers pass the principal their transport authenticated and the presence
//! record `crate::presence` verified. Here that record's shape is checked and
//! its binding recomputed, with `crate::presence`'s types, from the change it
//! authorizes. Errors are fixed codes; none carries request content, a path
//! or a token. Mac host only (`scope: mac_host_only`).

use crate::model::{
    ArtifactRefV1, ExecuteProfileV1, MAX_REQUEST_BYTES, TaskError, TaskEventV1, TaskSnapshotV1,
    TaskState, TaskWorkV1, VerificationProfileV1, absolute_path, cli_identifier, event_kind_name,
    safe_relative_path, sha256, validate_paths, validate_task_id,
};
pub use crate::presence::OWNER_PRESENCE_SCHEMA;
use crate::presence::{
    AdmitResidentBinding, AssignWriterBinding, GrantV1, PresenceBinding, RunBootCheckBinding,
};
use crate::store::{FileTaskStore, MAX_EVENTS};
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;
use std::path::{Path, PathBuf};

#[path = "resident_consult.rs"]
pub mod consult;

pub const OPERATION_SCHEMA: &str = "kagiroi.resident.operation.v1";
pub const RESPONSE_SCHEMA: &str = "kagiroi.resident.response.v1";
pub const DESCRIBE_SCHEMA: &str = "kagiroi.resident.describe.v1";
/// Where this implementation runs resident operations, and the scope every
/// answer names: the Mac host only (contract 0, 6.2).
pub const LOCATION: &str = "mac_host";
pub const SCOPE: &str = "mac_host_only";
const OP_KEY_DOMAIN: &[u8] = b"kagiroi.resident.op-key.v1";
/// A v4 Task's deadline lies at most this far after its creation (contract 4).
pub const MAX_TASK_LIFETIME_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// A recorded operation is accepted only with this much of the server
/// generation left beyond its own budget, and this many requests (contract 10).
pub const GENERATION_MARGIN_MS: u64 = 60_000;
pub const GENERATION_MIN_REQUESTS: u64 = 16;
/// The generation budget of write, interact, leave and cancel (contract 10).
pub const SHORT_OPERATION_BUDGET_MS: u64 = 5_000;
/// Provisional handoff budget (record plus the old writer's stop) until work
/// unit 4 defines the handoff.
const HANDOFF_BUDGET_MS: u64 = 10_000;
pub const MAX_INTERACT_TEXT_BYTES: usize = 2048;
/// The largest `content_utf8` a write carries.
pub const MAX_WRITE_CONTENT_BYTES: usize = 262_144;
pub const MAX_READ_BYTES: u32 = 262_144;
const MAX_HANDOFF_SUMMARY_BYTES: usize = 16_384;
const MAX_OPEN_ITEMS: usize = 64;
const MAX_OPEN_ITEM_BYTES: usize = 2048;
/// References one result or verification records: the store's limit for an
/// event. A canonical verification's evidence takes up to 57 of them (its
/// diffs, its record, the cycle's record and timing report, at most 48 gate
/// results, the gate lane's record and the lane's frozen record, #452).
pub(crate) const MAX_RESULT_REFS: usize = 64;
/// Distinct subjects one Task records, active or not.
pub const MAX_RESIDENTS: usize = 16;
/// Operations one Task records. Each takes two to four of the store's 1024
/// events, and the projection is hashed with every replayed event.
pub const MAX_OPERATIONS: usize = 480;
/// Compare-and-swap attempts before a request is answered `resources_busy`.
const ATTEMPTS: usize = 8;
/// The candidate area's directory in the Task's directory.
pub const CANDIDATE_AREA: &str = "candidate";
/// The reason code of the grant change a resident's own `leave` records.
pub const LEAVE_REASON: &str = "resident_left";
/// The quarantine reason of a Task whose candidate area name holds something
/// this code did not create.
pub const UNTRUSTED_CANDIDATE_AREA: &str = "candidate_area_untrusted";

/// The wall clock in Unix milliseconds: Task deadlines, grant expiries and
/// generation lifetimes are wall-clock times.
pub fn now_unix_ms() -> u64 {
    crate::closeout::now_unix_ms()
}

// ---- Identifiers (contract 3).

fn lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn prefixed_hex(value: &str, prefix: &str, digits: usize) -> bool {
    value
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == digits && lower_hex(rest))
}

fn sha256_hex(value: &str) -> bool {
    value.len() == 64 && lower_hex(value)
}

pub fn installation_id_valid(value: &str) -> bool {
    prefixed_hex(value, "inst-", 32)
}

/// The runtime ID of the Mac host for an installation.
pub fn runtime_id_for(installation_id: &str) -> String {
    format!("mac-host:{installation_id}")
}

/// `gen-` + the server's start time in ms + `-` + 16 hex.
pub fn generation_id_valid(value: &str) -> bool {
    let Some((started, nonce)) = value
        .strip_prefix("gen-")
        .and_then(|rest| rest.split_once('-'))
    else {
        return false;
    };
    !started.is_empty()
        && started.len() <= 20
        && !started.starts_with('0')
        && started.bytes().all(|byte| byte.is_ascii_digit())
        && nonce.len() == 16
        && lower_hex(nonce)
}

pub fn connection_id_valid(value: &str) -> bool {
    prefixed_hex(value, "conn-", 32)
}

pub fn subject_id_valid(value: &str) -> bool {
    prefixed_hex(value, "subj-", 32)
}

pub fn resident_session_id_valid(value: &str) -> bool {
    prefixed_hex(value, "rsess-", 32)
}

pub fn operation_id_valid(value: &str) -> bool {
    prefixed_hex(value, "rop-", 64)
}

/// An admission request's ID, as the `admit_resident` binding of
/// `crate::presence` takes it: 1 to 128 of `A-Z a-z 0-9 . _ - :`.
pub fn admission_request_id_valid(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
}

/// A client's stable request ID: one line, at most 128 bytes.
fn request_id_valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

/// A display name or a provider's name: one line, at most 128 bytes. The
/// host's entrance checks names with this before it asks for presence.
pub fn label_valid(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

/// Text a resident writes: lines and tabs, no other control character.
fn prose_valid(value: &str, bound: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= bound
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

/// IDs the runtime gives runs, fixed candidates, verifications and handoffs;
/// their exact forms come with the work units that create them.
fn opaque_id_valid(value: &str) -> bool {
    cli_identifier(value, 96)
}

/// A path of the base tree or the candidate: the source listing's policy
/// (relative, normal components, no `.git`, ASCII, no `:` or backslash),
/// bounded.
pub fn candidate_path_valid(path: &str) -> bool {
    path.len() <= 4096 && crate::patch::snapshot_path_is_safe(path)
}

fn artifact_ref_valid(item: &ArtifactRefV1) -> bool {
    safe_relative_path(&item.name)
        && !item.name.contains('/')
        && sha256_hex(&item.sha256)
        && item.bytes <= 16 * 1024 * 1024
}

fn unique<T: Ord + Clone>(items: &[T]) -> bool {
    let mut sorted = items.to_vec();
    sorted.sort();
    sorted.dedup();
    sorted.len() == items.len()
}

// ---- Operations (contract 6).

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "snake_case")]
pub enum OperationKindV1 {
    Describe,
    Observe,
    Read,
    Write,
    Execute,
    Validate,
    Interact,
    Consult,
    ConsultCodex,
    ReportMeasurement,
    Handoff,
    Cancel,
    Leave,
}

impl OperationKindV1 {
    pub const ALL: [Self; 13] = [
        Self::Describe,
        Self::Observe,
        Self::Read,
        Self::Write,
        Self::Execute,
        Self::Validate,
        Self::Interact,
        Self::Consult,
        Self::ConsultCodex,
        Self::ReportMeasurement,
        Self::Handoff,
        Self::Cancel,
        Self::Leave,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Describe => "describe",
            Self::Observe => "observe",
            Self::Read => "read",
            Self::Write => "write",
            Self::Execute => "execute",
            Self::Validate => "validate",
            Self::Interact => "interact",
            Self::Consult => "consult",
            Self::ConsultCodex => "consult_codex",
            Self::ReportMeasurement => "report_measurement",
            Self::Handoff => "handoff",
            Self::Cancel => "cancel",
            Self::Leave => "leave",
        }
    }

    /// Recorded in the Task record: accepted, then finished. `describe`,
    /// `observe` and `read` never write.
    pub fn records(self) -> bool {
        !matches!(self, Self::Describe | Self::Observe | Self::Read)
    }

    /// Checked against the current writer and its epoch.
    pub fn needs_writer(self) -> bool {
        matches!(
            self,
            Self::Write
                | Self::Execute
                | Self::Validate
                | Self::Handoff
                | Self::Consult
                | Self::ConsultCodex
                | Self::ReportMeasurement
        )
    }

    /// Checked against the expected workspace revision.
    pub fn needs_revision(self) -> bool {
        matches!(
            self,
            Self::Write
                | Self::Validate
                | Self::Handoff
                | Self::Consult
                | Self::ConsultCodex
                | Self::ReportMeasurement
        )
    }

    /// Acts on the candidate: stopped while an outcome is unknown (7.3).
    pub fn changes_candidate(self) -> bool {
        self.needs_writer()
    }

    /// Completed by the runtime right after its acceptance: it has no effect
    /// outside the Task record.
    pub fn record_only(self) -> bool {
        matches!(
            self,
            Self::Interact | Self::Leave | Self::Cancel | Self::ReportMeasurement
        )
    }

    /// Run by this build: every operation (work unit 4 added `validate` and
    /// `handoff`).
    pub fn available(self) -> bool {
        true
    }

    /// Only reduces authority or stops work: accepted while a review waits or
    /// a reflection runs (7.2: revocation and cancellation do not wait).
    fn reduces(self) -> bool {
        matches!(self, Self::Leave | Self::Cancel)
    }

    /// Events an open operation of this kind may still need to end: a leave
    /// may release the writer role and end the participation before its own
    /// end; any other ends with one event (a cancel's target ends on its own
    /// account). A write, a run and a verification may end unknown, and the
    /// Task ends only after the owner resolved that (7.3): one more.
    fn closing_events(self) -> u64 {
        let own = match self {
            Self::Leave => 3,
            // A started validate ends its fix's verification, then itself; a
            // handoff aborts its stage, then ends.
            Self::Validate | Self::Handoff => 2,
            _ => 1,
        };
        own + u64::from(matches!(
            self,
            Self::Write | Self::Execute | Self::Validate | Self::Consult | Self::ConsultCodex
        ))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct EmptyInputV1 {}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObserveViewV1 {
    Task,
    Operation,
    Events,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ObserveInputV1 {
    pub view: ObserveViewV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReadWorkspaceV1 {
    Base,
    Candidate,
    Artifact,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadInputV1 {
    pub workspace: ReadWorkspaceV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    pub offset: u64,
    pub max_bytes: u32,
    pub list: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WriteWorkspaceV1 {
    Candidate,
}

/// Exactly one of `content_utf8`, `content_artifact` and `delete: true`.
///
/// `content_blob` is never sent: it is how an accepted write records the
/// `content_utf8` it was sent, once that content is saved as the
/// content-addressed blob `cand-blob-<sha256>`. The record, and the input
/// digest a resend is matched by, then name the blob, not the content.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WriteInputV1 {
    pub workspace: WriteWorkspaceV1,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_utf8: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_artifact: Option<ArtifactRefV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_blob: Option<ArtifactRefV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExecuteInputV1 {
    pub profile: ExecuteProfileV1,
    pub max_wall_time_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractPanelV1 {
    Progress,
    /// What the resident thinks should be done next: the owner reads it and
    /// may make a Task of it.
    NextWork,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InteractActionV1 {
    Message,
    Propose,
}

/// A message on a shared panel, at most 2 KiB: progress, or a proposal of the
/// next work with the places it would change. It is shown, never read as an
/// instruction or a grant (A28): a proposal makes no Task, and nothing of the
/// repository is looked up for it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InteractInputV1 {
    pub panel: InteractPanelV1,
    pub action: InteractActionV1,
    pub text: String,
    /// `next_work` only: paths a create v4 would take as its `path_scope`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path_scope: Option<Vec<String>>,
}

impl InteractInputV1 {
    fn valid(&self) -> bool {
        prose_valid(&self.text, MAX_INTERACT_TEXT_BYTES)
            && match (self.panel, self.action) {
                (InteractPanelV1::Progress, InteractActionV1::Message) => self.path_scope.is_none(),
                (InteractPanelV1::NextWork, InteractActionV1::Propose) => self
                    .path_scope
                    .as_deref()
                    .is_some_and(|paths| validate_paths(paths, 32).is_ok()),
                _ => false,
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HandoffInputV1 {
    pub to_subject: String,
    pub summary_utf8: String,
    pub open_items: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CancelInputV1 {
    pub operation_id: String,
}

/// An operation's input, typed by its operation. Serialized as the typed
/// struct alone: that canonical form is what `input_sha256` hashes and what
/// an accepted operation records.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum OperationInputV1 {
    Describe(EmptyInputV1),
    Observe(ObserveInputV1),
    Read(ReadInputV1),
    Write(WriteInputV1),
    Execute(ExecuteInputV1),
    Validate(EmptyInputV1),
    Interact(InteractInputV1),
    Consult(consult::ConsultInput),
    ConsultCodex(consult::ConsultInput),
    ReportMeasurement(consult::MeasurementReport),
    Handoff(HandoffInputV1),
    Cancel(CancelInputV1),
    Leave(EmptyInputV1),
}

impl OperationInputV1 {
    pub fn kind(&self) -> OperationKindV1 {
        match self {
            Self::Describe(_) => OperationKindV1::Describe,
            Self::Observe(_) => OperationKindV1::Observe,
            Self::Read(_) => OperationKindV1::Read,
            Self::Write(_) => OperationKindV1::Write,
            Self::Execute(_) => OperationKindV1::Execute,
            Self::Validate(_) => OperationKindV1::Validate,
            Self::Consult(_) => OperationKindV1::Consult,
            Self::ConsultCodex(_) => OperationKindV1::ConsultCodex,
            Self::ReportMeasurement(_) => OperationKindV1::ReportMeasurement,
            Self::Interact(_) => OperationKindV1::Interact,
            Self::Handoff(_) => OperationKindV1::Handoff,
            Self::Cancel(_) => OperationKindV1::Cancel,
            Self::Leave(_) => OperationKindV1::Leave,
        }
    }

    /// Reads `value` as `kind`'s input: unknown fields, wrong types and
    /// values beyond their bounds are `invalid_input`.
    pub fn parse(kind: OperationKindV1, value: &Value) -> Result<Self, ResidentError> {
        fn typed<T: serde::de::DeserializeOwned>(value: &Value) -> Result<T, ResidentError> {
            T::deserialize(value).map_err(|_| fail(Code::InvalidInput))
        }
        let input = match kind {
            OperationKindV1::Describe => Self::Describe(typed(value)?),
            OperationKindV1::Observe => Self::Observe(typed(value)?),
            OperationKindV1::Read => Self::Read(typed(value)?),
            OperationKindV1::Write => Self::Write(typed(value)?),
            OperationKindV1::Execute => Self::Execute(typed(value)?),
            OperationKindV1::Validate => Self::Validate(typed(value)?),
            OperationKindV1::Consult => Self::Consult(typed(value)?),
            OperationKindV1::ConsultCodex => Self::ConsultCodex(typed(value)?),
            OperationKindV1::ReportMeasurement => Self::ReportMeasurement(typed(value)?),
            OperationKindV1::Interact => Self::Interact(typed(value)?),
            OperationKindV1::Handoff => Self::Handoff(typed(value)?),
            OperationKindV1::Cancel => Self::Cancel(typed(value)?),
            OperationKindV1::Leave => Self::Leave(typed(value)?),
        };
        input.validate()?;
        Ok(input)
    }

    fn validate(&self) -> Result<(), ResidentError> {
        let valid = match self {
            Self::Describe(_) | Self::Validate(_) | Self::Leave(_) => true,
            Self::Observe(input) => {
                input.limit.is_none_or(|limit| (1..=128).contains(&limit))
                    && input.operation_id.as_deref().is_none_or(operation_id_valid)
                    && match input.view {
                        ObserveViewV1::Task => {
                            input.operation_id.is_none()
                                && input.after.is_none()
                                && input.limit.is_none()
                        }
                        ObserveViewV1::Operation => {
                            input.operation_id.is_some()
                                && input.after.is_none()
                                && input.limit.is_none()
                        }
                        ObserveViewV1::Events => input.operation_id.is_none(),
                    }
            }
            Self::Read(input) => {
                (1..=MAX_READ_BYTES).contains(&input.max_bytes)
                    && input.path.as_deref().is_none_or(candidate_path_valid)
                    && match input.workspace {
                        ReadWorkspaceV1::Artifact => {
                            input.path.is_none()
                                && input.artifact.as_deref().is_some_and(|name| {
                                    safe_relative_path(name) && !name.contains('/')
                                })
                        }
                        ReadWorkspaceV1::Base | ReadWorkspaceV1::Candidate => {
                            input.artifact.is_none()
                        }
                    }
            }
            Self::Write(input) => {
                let bodies = [
                    input.content_utf8.is_some(),
                    input.content_artifact.is_some(),
                    input.content_blob.is_some(),
                    input.delete.is_some(),
                ];
                candidate_path_valid(&input.path)
                    && bodies.iter().filter(|present| **present).count() == 1
                    && input.delete.is_none_or(|delete| delete)
                    && input
                        .content_utf8
                        .as_ref()
                        .is_none_or(|text| text.len() <= MAX_WRITE_CONTENT_BYTES)
                    && input
                        .content_artifact
                        .as_ref()
                        .is_none_or(artifact_ref_valid)
                    && input.content_blob.as_ref().is_none_or(|blob| {
                        artifact_ref_valid(blob) && blob.name == candidate::blob_name(&blob.sha256)
                    })
            }
            Self::Execute(input) => (1..=3_600_000).contains(&input.max_wall_time_ms),
            Self::Consult(input) | Self::ConsultCodex(input) => input.valid(),
            Self::ReportMeasurement(input) => input.valid(),
            Self::Interact(input) => input.valid(),
            Self::Handoff(input) => {
                subject_id_valid(&input.to_subject)
                    && prose_valid(&input.summary_utf8, MAX_HANDOFF_SUMMARY_BYTES)
                    && input.open_items.len() <= MAX_OPEN_ITEMS
                    && input
                        .open_items
                        .iter()
                        .all(|item| prose_valid(item, MAX_OPEN_ITEM_BYTES))
            }
            Self::Cancel(input) => operation_id_valid(&input.operation_id),
        };
        if valid {
            Ok(())
        } else {
            Err(fail(Code::InvalidInput))
        }
    }
}

/// A resident's operation request (6.1). The subject never comes from the
/// body: the transport authenticates the connection (`ResidentPrincipal`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationRequestV1 {
    pub request_id: String,
    pub installation_id: String,
    pub runtime_id: String,
    pub task_id: String,
    pub boot_id: Option<String>,
    pub grant_epoch: Option<u64>,
    pub writer_epoch: Option<u64>,
    pub expected_workspace_revision: Option<u64>,
    pub input: OperationInputV1,
}

impl OperationRequestV1 {
    pub fn operation(&self) -> OperationKindV1 {
        self.input.kind()
    }

    pub fn input_sha256(&self) -> String {
        input_sha256(&self.input, self.expected_workspace_revision)
    }

    /// Every field's form, and which epochs the operation carries:
    /// `grant_epoch` for all but `describe`, `writer_epoch` exactly for
    /// write, execute, validate and handoff, `expected_workspace_revision`
    /// exactly for write, validate and handoff.
    pub fn validate(&self) -> Result<(), ResidentError> {
        let operation = self.operation();
        let valid = request_id_valid(&self.request_id)
            && installation_id_valid(&self.installation_id)
            && self.runtime_id == runtime_id_for(&self.installation_id)
            && validate_task_id(&self.task_id).is_ok()
            && self
                .boot_id
                .as_deref()
                .is_none_or(|boot| cli_identifier(boot, 96))
            && (operation == OperationKindV1::Describe || self.grant_epoch.is_some())
            && self.writer_epoch.is_some() == operation.needs_writer()
            && self.expected_workspace_revision.is_some() == operation.needs_revision();
        if !valid {
            return Err(fail(Code::InvalidInput));
        }
        self.input.validate()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOperationRequestV1 {
    schema: String,
    request_id: String,
    installation_id: String,
    runtime_id: String,
    task_id: String,
    #[serde(default)]
    boot_id: Option<String>,
    operation: OperationKindV1,
    #[serde(default)]
    grant_epoch: Option<u64>,
    #[serde(default)]
    writer_epoch: Option<u64>,
    #[serde(default)]
    expected_workspace_revision: Option<u64>,
    input: Value,
}

/// Reads an operation request strictly: duplicate keys at any depth, unknown
/// fields, wrong types and values beyond their bounds are `invalid_input`,
/// and nothing has been done.
pub fn parse_operation(bytes: &[u8]) -> Result<OperationRequestV1, ResidentError> {
    let value = strict_json(bytes, MAX_REQUEST_BYTES).map_err(|()| fail(Code::InvalidInput))?;
    let raw = RawOperationRequestV1::deserialize(&value).map_err(|_| fail(Code::InvalidInput))?;
    if raw.schema != OPERATION_SCHEMA {
        return Err(fail(Code::InvalidInput));
    }
    let input = OperationInputV1::parse(raw.operation, &raw.input)?;
    if matches!(&input, OperationInputV1::Write(write) if write.content_blob.is_some()) {
        return Err(fail(Code::InvalidInput));
    }
    let request = OperationRequestV1 {
        input,
        request_id: raw.request_id,
        installation_id: raw.installation_id,
        runtime_id: raw.runtime_id,
        task_id: raw.task_id,
        boot_id: raw.boot_id,
        grant_epoch: raw.grant_epoch,
        writer_epoch: raw.writer_epoch,
        expected_workspace_revision: raw.expected_workspace_revision,
    };
    request.validate()?;
    Ok(request)
}

/// The connection and subject the transport authenticated (contract 3, 7.2
/// step 1). Built only from well-formed IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidentPrincipal {
    connection_id: String,
    subject_id: String,
}

impl ResidentPrincipal {
    pub fn new(connection_id: &str, subject_id: &str) -> Result<Self, ResidentError> {
        if !connection_id_valid(connection_id) || !subject_id_valid(subject_id) {
            return Err(fail(Code::InvalidInput));
        }
        Ok(Self {
            connection_id: connection_id.into(),
            subject_id: subject_id.into(),
        })
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn subject_id(&self) -> &str {
        &self.subject_id
    }
}

// ---- Identity of an operation (contract 7.1).

fn op_key_input(connection_id: &str, subject_id: &str, task_id: &str, request_id: &str) -> Vec<u8> {
    let mut bytes = OP_KEY_DOMAIN.to_vec();
    for part in [connection_id, subject_id, task_id, request_id] {
        bytes.push(0);
        bytes.extend_from_slice(part.as_bytes());
    }
    bytes
}

/// `sha256("kagiroi.resident.op-key.v1\0" + connection_id + "\0" + subject_id
/// + "\0" + task_id + "\0" + request_id)`.
pub fn op_key(connection_id: &str, subject_id: &str, task_id: &str, request_id: &str) -> String {
    sha256(&op_key_input(
        connection_id,
        subject_id,
        task_id,
        request_id,
    ))
}

pub fn operation_id_for(op_key: &str) -> String {
    format!("rop-{op_key}")
}

#[derive(Serialize)]
struct InputDigestV1<'a> {
    operation: OperationKindV1,
    input: &'a OperationInputV1,
    expected_workspace_revision: Option<u64>,
}

fn input_digest_input(
    input: &OperationInputV1,
    expected_workspace_revision: Option<u64>,
) -> Result<Vec<u8>, TaskError> {
    serde_json::to_vec(&InputDigestV1 {
        operation: input.kind(),
        input,
        expected_workspace_revision,
    })
    .map_err(|_| TaskError::InvalidRequest("operation input".into()))
}

/// The sha256 of `{"operation", "input", "expected_workspace_revision"}` as
/// the typed input reads back, in that order. No token, delivery time, retry
/// count or connection detail is part of it.
pub fn input_sha256(input: &OperationInputV1, expected_workspace_revision: Option<u64>) -> String {
    input_digest_input(input, expected_workspace_revision)
        .map(|bytes| sha256(&bytes))
        .unwrap_or_default()
}

// ---- Errors (contract 6.3).

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResidentErrorCode {
    InvalidInput,
    Unauthenticated,
    NotFoundOrForbidden,
    StaleGrant,
    StaleWriter,
    StaleRevision,
    StaleBoot,
    RequestConflict,
    UnknownResultBlocks,
    BudgetExhausted,
    CandidateLimitReached,
    ResourcesBusy,
    PersistenceFailed,
    CapabilityUnavailable,
    GenerationLifetimeInsufficient,
    TaskTerminal,
    TaskNotReady,
    PresenceRequired,
    PresenceInvalid,
}

use ResidentErrorCode as Code;

impl ResidentErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidInput => "invalid_input",
            Self::Unauthenticated => "unauthenticated",
            Self::NotFoundOrForbidden => "not_found_or_forbidden",
            Self::StaleGrant => "stale_grant",
            Self::StaleWriter => "stale_writer",
            Self::StaleRevision => "stale_revision",
            Self::StaleBoot => "stale_boot",
            Self::RequestConflict => "request_conflict",
            Self::UnknownResultBlocks => "unknown_result_blocks",
            Self::BudgetExhausted => "budget_exhausted",
            Self::CandidateLimitReached => "candidate_limit_reached",
            Self::ResourcesBusy => "resources_busy",
            Self::PersistenceFailed => "persistence_failed",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::GenerationLifetimeInsufficient => "generation_lifetime_insufficient",
            Self::TaskTerminal => "task_terminal",
            Self::TaskNotReady => "task_not_ready",
            Self::PresenceRequired => "presence_required",
            Self::PresenceInvalid => "presence_invalid",
        }
    }

    /// The table's retry class. `presence_required` and `presence_invalid`
    /// are answered only at the owner's entries, for which the table names
    /// no resident retry: `none`.
    pub fn retry(self) -> RetryClassV1 {
        match self {
            Self::InvalidInput => RetryClassV1::FixInput,
            Self::Unauthenticated => RetryClassV1::Reauthenticate,
            Self::StaleGrant
            | Self::StaleWriter
            | Self::StaleRevision
            | Self::StaleBoot
            | Self::UnknownResultBlocks
            | Self::TaskNotReady => RetryClassV1::ObserveFirst,
            Self::ResourcesBusy => RetryClassV1::AfterWait,
            Self::PersistenceFailed => RetryClassV1::SameRequest,
            Self::GenerationLifetimeInsufficient => RetryClassV1::NextGenerationSameRequest,
            Self::NotFoundOrForbidden
            | Self::RequestConflict
            | Self::BudgetExhausted
            | Self::CandidateLimitReached
            | Self::CapabilityUnavailable
            | Self::TaskTerminal
            | Self::PresenceRequired
            | Self::PresenceInvalid => RetryClassV1::None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RetryClassV1 {
    FixInput,
    Reauthenticate,
    None,
    ObserveFirst,
    AfterWait,
    SameRequest,
    NextGenerationSameRequest,
}

/// A refusal: nothing was recorded, except that `persistence_failed` does
/// not say whether a durable write happened (retry the same request).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResidentError {
    pub code: ResidentErrorCode,
    pub retry: RetryClassV1,
}

impl ResidentError {
    pub fn new(code: ResidentErrorCode) -> Self {
        Self {
            code,
            retry: code.retry(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({"code": self.code, "retry": self.retry})
    }
}

fn fail(code: ResidentErrorCode) -> ResidentError {
    ResidentError::new(code)
}

impl fmt::Display for ResidentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code.as_str())
    }
}

impl std::error::Error for ResidentError {}

impl From<TaskError> for ResidentError {
    fn from(error: TaskError) -> Self {
        Self::new(match error {
            TaskError::Io(_)
            | TaskError::Corrupt(_)
            | TaskError::UnsafePath(_)
            | TaskError::InvalidTransition(_)
            | TaskError::Rejected(_) => Code::PersistenceFailed,
            TaskError::Busy | TaskError::SequenceConflict { .. } => Code::ResourcesBusy,
            TaskError::NotFound | TaskError::Unsupported { .. } => Code::NotFoundOrForbidden,
            TaskError::InvalidRequest(_) => Code::InvalidInput,
            TaskError::Conflict => Code::RequestConflict,
            TaskError::BudgetExceeded(_) => Code::BudgetExhausted,
        })
    }
}

// ---- Owner presence (contract 9). The record and its binding are those of
// `crate::presence`, which verifies the assertion behind a record; here the
// record's shape is checked and its binding recomputed from the change.

/// The purposes of `crate::presence::PresencePurpose`, by the same names.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresencePurposeV1 {
    ApproveReflection,
    AdmitResident,
    AssignWriter,
    ExpandGrant,
    RunBootCheck,
    RememberConnection,
    RegisterPresenceCredential,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresenceKindV1 {
    Webauthn,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AuthenticatorAttachmentV1 {
    #[serde(rename = "platform")]
    Platform,
    #[serde(rename = "cross-platform")]
    CrossPlatform,
}

/// The record a verified owner presence leaves on what it authorized:
/// `kagiroi.owner_presence.v1` exactly as `crate::presence` writes it, the
/// same keys in the same order, every one of them required. Its digests are
/// 64 lower-case hex characters; `authenticator_attachment` is what the
/// client reported, or null, and is informational only. It holds digests
/// only: no secret, no raw assertion.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OwnerPresenceRecordV1 {
    pub schema: String,
    pub kind: PresenceKindV1,
    pub user_verified: bool,
    pub credential_id_sha256: String,
    pub challenge_sha256: String,
    pub purpose: PresencePurposeV1,
    pub binding_sha256: String,
    /// Present in every record (null when nothing was reported).
    #[serde(deserialize_with = "Option::deserialize")]
    pub authenticator_attachment: Option<AuthenticatorAttachmentV1>,
}

impl OwnerPresenceRecordV1 {
    /// The record's shape for `purpose`. Whether an assertion behind it was
    /// verified is its verifier's answer (`crate::presence`), never this
    /// check's.
    pub fn check(&self, purpose: PresencePurposeV1) -> Result<(), ResidentError> {
        if self.schema != OWNER_PRESENCE_SCHEMA
            || !self.user_verified
            || self.purpose != purpose
            || ![
                &self.credential_id_sha256,
                &self.challenge_sha256,
                &self.binding_sha256,
            ]
            .iter()
            .all(|digest| sha256_hex(digest))
        {
            return Err(fail(Code::PresenceInvalid));
        }
        Ok(())
    }

    /// `check`, and the record is bound to exactly this change: its
    /// `binding_sha256` is the digest recomputed from the change's own fields.
    pub fn check_bound(
        &self,
        purpose: PresencePurposeV1,
        binding_sha256: &str,
    ) -> Result<(), ResidentError> {
        self.check(purpose)?;
        if self.binding_sha256 != binding_sha256 {
            return Err(fail(Code::PresenceInvalid));
        }
        Ok(())
    }
}

fn operation_names(operations: &[OperationKindV1]) -> Vec<String> {
    operations
        .iter()
        .map(|operation| operation.as_str().into())
        .collect()
}

/// The binding of an admission (contract 9), in `crate::presence`'s type:
/// the Task and its grant epoch before the admission (so a record never
/// admits again after a revoke or a leave, #445 review), the admission
/// request, the connection, the role, the operations in their recorded order
/// and the expiry. The owner's entrance verifies an assertion against
/// exactly this binding (#448).
///
/// `oauth` names the OAuth client and the redirect host of an application
/// made through OAuth (#448 part 2); None for the invitation flow, whose
/// binding is then the one it always was.
#[allow(clippy::too_many_arguments)]
pub fn admission_binding(
    task_id: &str,
    grant_epoch: u64,
    admission_request_id: &str,
    connection_id: &str,
    role: ResidentRoleV1,
    operations: &[OperationKindV1],
    expires_at_unix_ms: u64,
    oauth: Option<&OAuthAdmissionV1>,
) -> PresenceBinding {
    PresenceBinding::AdmitResident(AdmitResidentBinding {
        task_id: task_id.into(),
        grant_epoch,
        admission_request_id: admission_request_id.into(),
        connection_id: connection_id.into(),
        role: role.as_str().into(),
        operations: operation_names(operations),
        expires_at_unix_ms,
        oauth_client_id: oauth.map(|oauth| oauth.client_id.clone()),
        oauth_redirect_host: oauth.map(|oauth| oauth.redirect_host.clone()),
    })
}

/// The OAuth side of an admission (#448 part 2): the client the owner
/// admitted and the host its authorization code goes back to. Recorded
/// with the admission and bound by the owner's presence; an
/// invitation-flow admission has none.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OAuthAdmissionV1 {
    pub client_id: String,
    pub redirect_host: String,
}

impl OAuthAdmissionV1 {
    fn well_formed(&self) -> bool {
        (1..=128).contains(&self.client_id.len())
            && self.client_id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':')
            })
            && crate::presence::redirect_host_valid(&self.redirect_host)
    }
}

/// The `binding_sha256` an owner presence record for this admission into a
/// Task at `grant_epoch` carries: the digest of its binding's serialization
/// (contract 9).
pub fn admission_binding_sha256(
    task_id: &str,
    grant_epoch: u64,
    admission: &ResidentAdmissionV1,
) -> String {
    sha256(
        &admission_binding(
            task_id,
            grant_epoch,
            &admission.admission_request_id,
            &admission.connection_id,
            admission.role,
            &admission.operations,
            admission.expires_at_unix_ms,
            admission.oauth.as_ref(),
        )
        .digest_input(),
    )
}

/// The binding of making `subject_id` the Task's writer (contract 9): the
/// subject's permission before and after, `crate::presence`'s grant change,
/// at the Task's `writer_epoch` before the change, so the record of one
/// assignment never matches a later one (#445 review).
/// The role is whether the subject is the writer: `reader` before (making the
/// writer the writer again is refused) and `writer` after. The operations
/// are those its admission granted, which the assignment does not change.
/// The owner's entrance verifies an assertion against exactly this binding.
pub fn writer_binding(
    task_id: &str,
    subject_id: &str,
    writer_epoch: u64,
    operations: &[OperationKindV1],
) -> PresenceBinding {
    let grant = |role: ResidentRoleV1| GrantV1 {
        role: role.as_str().into(),
        operations: operation_names(operations),
    };
    PresenceBinding::AssignWriter(AssignWriterBinding {
        task_id: task_id.into(),
        subject_id: subject_id.into(),
        writer_epoch,
        before: grant(ResidentRoleV1::Reader),
        after: grant(ResidentRoleV1::Writer),
    })
}

/// The `binding_sha256` an owner presence record for making `subject_id`,
/// admitted with `operations`, the writer of a Task at `writer_epoch` carries
/// (contract 9).
pub fn writer_binding_sha256(
    task_id: &str,
    subject_id: &str,
    writer_epoch: u64,
    operations: &[OperationKindV1],
) -> String {
    sha256(&writer_binding(task_id, subject_id, writer_epoch, operations).digest_input())
}

/// The binding of the owner's boot check of one fixed candidate: exactly the
/// diff the owner read, on the Task's base commit, and which run of the check
/// it is, so a record never starts another run.
pub fn boot_check_binding(
    task_id: &str,
    fixed: &FixedCandidateV1,
    source_commit: &str,
) -> PresenceBinding {
    PresenceBinding::RunBootCheck(RunBootCheckBinding {
        task_id: task_id.into(),
        fix_id: fixed.fix_id.clone(),
        verification_id: fixed.verification_id.clone(),
        diff_sha256: fixed.diff_sha256.clone(),
        source_commit: source_commit.into(),
        run: fixed.next_boot_run(),
    })
}

// ---- The Task's resident state (contract 4.1, 5).

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExternalStatusV1 {
    AwaitingInput,
    Operating,
    Verifying,
    AwaitingReview,
    AwaitingHandoff,
    Closed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResidentRoleV1 {
    Writer,
    Reader,
}

impl ResidentRoleV1 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Writer => "writer",
            Self::Reader => "reader",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResidentStateV1 {
    Active,
    Left,
    Revoked,
    Expired,
}

/// What a `resident_grant_changed` does. `role_changed` withdraws the
/// writer role (writer to reader): the event carries no owner presence, so
/// it only reduces authority; widening is a new admission with presence.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GrantChangeV1 {
    Revoked,
    Left,
    Expired,
    RoleChanged,
}

impl GrantChangeV1 {
    /// The fixed code the subject's accepted, unstarted operations are
    /// closed with before this change is recorded.
    pub fn expiry_reason(self) -> &'static str {
        match self {
            Self::Revoked => "grant_revoked",
            Self::Left => LEAVE_REASON,
            Self::Expired => "grant_expired",
            Self::RoleChanged => "role_changed",
        }
    }
}

/// An operation's place: `accepted` and `started` are open; the others are
/// its recorded outcome.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationStateV1 {
    Accepted,
    Started,
    Succeeded,
    Failed,
    Cancelled,
    Expired,
    Unknown,
}

impl OperationStateV1 {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Accepted | Self::Started)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationOutcomeV1 {
    Succeeded,
    Failed,
    Cancelled,
    Expired,
    Unknown,
}

impl From<OperationOutcomeV1> for OperationStateV1 {
    fn from(outcome: OperationOutcomeV1) -> Self {
        match outcome {
            OperationOutcomeV1::Succeeded => Self::Succeeded,
            OperationOutcomeV1::Failed => Self::Failed,
            OperationOutcomeV1::Cancelled => Self::Cancelled,
            OperationOutcomeV1::Expired => Self::Expired,
            OperationOutcomeV1::Unknown => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OperationEffectV1 {
    None,
    Committed,
    Partial,
    Unknown,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReclaimV1 {
    Pending,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcomeV1 {
    Completed,
    Failed,
    Cancelled,
    Unknown,
    /// The candidate changes what decides its verdict (A25): it cannot pass.
    EvaluatorChanged,
    /// Every check the server may run on its own passed, and the change also
    /// needs the OS booted: not passed. Only the owner starts that check
    /// (`resident_boot_check_progressed`), and its result replaces this one.
    BootCheckRemaining,
    /// The host gates passed, but the boot target could not be established.
    /// There is no verdict on the change and a fresh owner grant is needed.
    BootInconclusive,
    /// The server generation ended while it ran (contract 10): not passed,
    /// not verified. The next generation runs it again once, under the same
    /// fix and verification IDs; its result replaces this one.
    CancelledGenerationEnd,
}

/// Where the owner's boot check of a fixed candidate stands. Its result is
/// the fix's own (`resident_verification_finished`), which ends it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BootCheckStageV1 {
    /// The owner read the change and allowed one run, with presence.
    Granted,
    Started,
    /// The owner asked a started run to stop.
    StopRequested,
    /// It ended without a result: the fix is as it was, and the owner may
    /// allow another run.
    Stopped,
    /// It ended with a result, the fix's verification.
    Finished,
}

impl BootCheckStageV1 {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Granted | Self::Started | Self::StopRequested)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStageV1 {
    Closing,
    OldWriterStopped,
    CandidateFixed,
    Activated,
    Aborted,
}

impl HandoffStageV1 {
    pub fn is_final(self) -> bool {
        matches!(self, Self::Activated | Self::Aborted)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentEntryV1 {
    pub subject_id: String,
    pub connection_id: String,
    pub resident_session_id: String,
    pub display_name: String,
    pub provider: String,
    pub provider_verified: bool,
    pub role: ResidentRoleV1,
    pub operations: Vec<OperationKindV1>,
    pub expires_at_unix_ms: u64,
    pub state: ResidentStateV1,
    /// The Task's grant epoch when this subject's own grant last changed
    /// (its admission, or a change of it). An operation it accepted before
    /// starts only while this is unchanged; other residents' changes do not
    /// stop it (#452).
    pub grant_epoch: u64,
}

/// One recorded operation. Its op_key is the hex after `rop-` in
/// `operation_id`; its request ID, input and result stay in its events.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OperationEntryV1 {
    pub operation_id: String,
    pub subject_id: String,
    pub operation: OperationKindV1,
    pub input_sha256: String,
    pub state: OperationStateV1,
    pub effect: Option<OperationEffectV1>,
    pub reclaim: Option<ReclaimV1>,
    pub accepted_sequence: u64,
    pub finished_sequence: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateVerificationV1 {
    pub passed: bool,
    pub outcome: VerificationOutcomeV1,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FixedCandidateV1 {
    pub fix_id: String,
    pub workspace_revision: u64,
    pub manifest_sha256: String,
    pub diff_sha256: String,
    pub verification_id: String,
    pub verification: Option<CandidateVerificationV1>,
    /// Bounded public diagnostic for this result only, not the host logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_report: Option<ArtifactRefV1>,
    /// The owner's boot check of it, once one was allowed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_check: Option<BootCheckStateV1>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BootCheckStateV1 {
    /// Which allowed run this is, from 1.
    pub run: u32,
    pub stage: BootCheckStageV1,
}

impl FixedCandidateV1 {
    /// The number of the next run the owner may allow.
    pub fn next_boot_run(&self) -> u32 {
        self.boot_check
            .map_or(1, |check| check.run.saturating_add(1))
    }

    pub fn boot_check_open(&self) -> bool {
        self.boot_check.is_some_and(|check| check.stage.is_open())
    }

    /// Whether the owner may allow a run now: every check the server runs on
    /// its own passed, and the owner's run has not: never run, stopped, or
    /// run and failed (that run boots an OS on a shared Mac: the owner may
    /// see whether it fails again).
    pub fn boot_check_due(&self) -> bool {
        !self.boot_check_open()
            && self
                .verification
                .is_some_and(|result| self.boot_check_missing(result))
    }

    /// Whether `result`, this fix's standing one, lacks only a boot check
    /// that passes. A fix gets a boot check only when it was due.
    fn boot_check_missing(&self, result: CandidateVerificationV1) -> bool {
        match result.outcome {
            VerificationOutcomeV1::BootCheckRemaining => true,
            VerificationOutcomeV1::Failed | VerificationOutcomeV1::BootInconclusive => {
                self.boot_check.is_some()
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HandoffStateV1 {
    pub handoff_id: String,
    pub from_subject: String,
    pub to_subject: String,
    pub stage: HandoffStageV1,
}

/// What the Task's residents used of its budget, across residents, attempts
/// and connections (contract 4: never reset).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentUsageV1 {
    /// Wall time `execute` runs used: what a finished run took, and all of
    /// its allowance when its end is unknown. It only grows.
    pub wall_time_ms: u64,
    /// The allowances of runs that started and have not finished. A run
    /// starts only with an allowance that fits beside these and the time
    /// used; at its end its allowance leaves this and what it took is used.
    pub reserved_ms: u64,
}

impl ResidentUsageV1 {
    /// Wall time left for new runs.
    pub fn remaining_ms(&self, budget_ms: u64) -> u64 {
        budget_ms
            .saturating_sub(self.wall_time_ms)
            .saturating_sub(self.reserved_ms)
    }
}

/// A v4 Task's resident state, replayed from its record. It is hashed with
/// every replayed event, so it holds digests and counters, not bodies.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ExternalResidentStateV1 {
    pub status: ExternalStatusV1,
    pub grant_epoch: u64,
    pub writer_epoch: u64,
    pub writer: Option<String>,
    pub workspace_revision: u64,
    /// The saved candidate's manifest digest; none while only the base exists.
    pub candidate_head: Option<String>,
    pub residents: Vec<ResidentEntryV1>,
    pub operations: Vec<OperationEntryV1>,
    /// Operations whose outcome or effect is unknown. While any is listed, no
    /// write, execute, validate or handoff is accepted (7.3).
    pub blocked_by_unknown: Vec<String>,
    pub fixed: Vec<FixedCandidateV1>,
    pub handoff: Option<HandoffStateV1>,
    pub expired: bool,
    pub usage: ResidentUsageV1,
}

impl ExternalResidentStateV1 {
    pub fn initial() -> Self {
        Self {
            status: ExternalStatusV1::AwaitingInput,
            grant_epoch: 0,
            writer_epoch: 0,
            writer: None,
            workspace_revision: 0,
            candidate_head: None,
            residents: Vec::new(),
            operations: Vec::new(),
            blocked_by_unknown: Vec::new(),
            fixed: Vec::new(),
            handoff: None,
            expired: false,
            usage: ResidentUsageV1::default(),
        }
    }

    pub fn operation(&self, operation_id: &str) -> Option<&OperationEntryV1> {
        self.operations
            .iter()
            .find(|entry| entry.operation_id == operation_id)
    }

    fn open_handoff(&self) -> Option<&HandoffStateV1> {
        self.handoff
            .as_ref()
            .filter(|handoff| !handoff.stage.is_final())
    }

    fn has_open_operation(&self) -> bool {
        self.operations.iter().any(|entry| entry.state.is_open())
    }

    /// The fix whose boot check is allowed or runs, if any: one at a time.
    pub fn open_boot_check(&self) -> Option<&FixedCandidateV1> {
        self.fixed.iter().find(|fixed| fixed.boot_check_open())
    }
}

// ---- Event payloads (contract 5).

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentAdmittedV1 {
    pub resident_session_id: String,
    /// The admission request the owner approved: bound by the presence record.
    pub admission_request_id: String,
    pub subject_id: String,
    pub connection_id: String,
    pub display_name: String,
    pub provider: String,
    pub provider_verified: bool,
    pub role: ResidentRoleV1,
    pub operations: Vec<OperationKindV1>,
    pub expires_at_unix_ms: u64,
    pub grant_epoch: u64,
    pub presence: OwnerPresenceRecordV1,
    /// Admitted through OAuth: the client and its redirect host, which the
    /// presence record is bound to as well. Absent for the invitation flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthAdmissionV1>,
}

impl ResidentAdmittedV1 {
    fn entry(&self) -> ResidentEntryV1 {
        ResidentEntryV1 {
            subject_id: self.subject_id.clone(),
            connection_id: self.connection_id.clone(),
            resident_session_id: self.resident_session_id.clone(),
            display_name: self.display_name.clone(),
            provider: self.provider.clone(),
            provider_verified: self.provider_verified,
            role: self.role,
            operations: self.operations.clone(),
            expires_at_unix_ms: self.expires_at_unix_ms,
            state: ResidentStateV1::Active,
            grant_epoch: self.grant_epoch,
        }
    }

    fn well_formed(&self) -> bool {
        resident_session_id_valid(&self.resident_session_id)
            && admission_request_id_valid(&self.admission_request_id)
            && subject_id_valid(&self.subject_id)
            && connection_id_valid(&self.connection_id)
            && label_valid(&self.display_name)
            && label_valid(&self.provider)
            && !self.operations.is_empty()
            && unique(&self.operations)
            && self.expires_at_unix_ms > 0
            && self
                .oauth
                .as_ref()
                .is_none_or(OAuthAdmissionV1::well_formed)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentGrantChangedV1 {
    pub subject_id: String,
    pub change: GrantChangeV1,
    /// A fixed code (lower-case snake_case), never free text.
    pub reason: String,
    pub grant_epoch: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentWriterAssignedV1 {
    pub subject_id: Option<String>,
    pub writer_epoch: u64,
    /// Required when a subject is given the writer role, absent otherwise.
    pub presence: Option<OwnerPresenceRecordV1>,
}

/// What a started run holds (contract 7.2 step 7): the storage its ledger
/// entry reserved, the host RAM it took (none for `rust_cargo_test`), and the
/// wall time it may use. Recorded when the run starts; an acceptance holds
/// nothing.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OperationReservationV1 {
    pub storage_bytes: u64,
    pub host_ram_bytes: u64,
    pub wall_time_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ResidentOperationAcceptedV1 {
    pub operation_id: String,
    pub op_key: String,
    pub request_id: String,
    pub subject_id: String,
    pub connection_id: String,
    pub operation: OperationKindV1,
    /// The typed input in its canonical form. This build records every
    /// input inline; `input_ref` (an artifact holding it) stays absent.
    pub input: Option<Value>,
    pub input_ref: Option<ArtifactRefV1>,
    pub input_sha256: String,
    /// The epochs and revision the acceptance was checked against.
    pub grant_epoch: u64,
    pub writer_epoch: Option<u64>,
    pub workspace_revision: Option<u64>,
    pub reservation: Option<OperationReservationV1>,
    pub deadline_unix_ms: u64,
    pub generation_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentOperationStartedV1 {
    pub operation_id: String,
    pub run_id: String,
    pub reservation: Option<OperationReservationV1>,
}

/// Whether a requested stop was seen through (停止確認): `stopped` when the
/// run's process tree was confirmed gone within [`STOP_CONFIRM_BOUND_MS`] of
/// the request, `stop_unconfirmed` otherwise. Never `stopped` without that
/// confirmation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StopConfirmationV1 {
    Stopped,
    StopUnconfirmed,
}

/// A stop of a run, its request and its confirmation recorded apart.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StopV1 {
    /// 停止要求: why the run was asked to stop, a fixed code
    /// (`cancel_requested`, `resident_left`, `grant_revoked`, ...).
    pub requested_by: String,
    pub confirmation: StopConfirmationV1,
    /// From when the runner saw the request to the confirmed end of the
    /// tree; none when unconfirmed.
    pub stop_ms: Option<u64>,
}

/// How long a stop may take to be confirmed (contract 6.1 `cancel`, the
/// instructions' 5 s).
pub const STOP_CONFIRM_BOUND_MS: u64 = 5_000;

/// An operation's typed result.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OperationResultV1 {
    /// `write`: the restore point it saved: the candidate at `revision` is
    /// the base commit with `manifest` applied.
    Saved {
        revision: u64,
        manifest: ArtifactRefV1,
    },
    /// `execute`: how its run ended. `run_outcome` is the run's own fixed
    /// code (`exited`, `timed_out`, `cancelled`, `output_budget_exceeded`,
    /// `outcome_unknown`, ...), or the preparation step that stopped it
    /// before its command (`dependencies_unavailable`, `toolchain_unavailable`,
    /// ...); `workspace_revision` the candidate it ran.
    Executed {
        workspace_revision: u64,
        run_outcome: String,
        exit_code: Option<i32>,
        wall_time_ms: u64,
        stop: Option<StopV1>,
        /// The fixed code of the error underneath `run_outcome` when one
        /// stopped the run before or around its command
        /// (`dependency_reference_index_invalid`, `dependency_lock_missing`,
        /// ...): never the error's text, which can name a private path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<String>,
    },
    /// `interact`: the accepted message is shown on its panel.
    MessagePosted {
        panel: InteractPanelV1,
    },
    Advice {
        local_fixture: bool,
        request_sha256: String,
        advice: consult::Advice,
    },
    MeasurementReported,
    /// `leave`: the subject's participation ended at this grant epoch.
    Left {
        grant_epoch: u64,
    },
    /// `cancel`: the target and its recorded state when the request was
    /// answered. Stopping it is recorded on the target itself.
    Cancel {
        operation_id: String,
        state: OperationStateV1,
    },
    /// `validate`: the candidate it fixed (`resident_candidate_fixed`) and how
    /// that candidate's verification ended (`resident_verification_finished`).
    /// A verification that did not pass is a result, not an error.
    Validated {
        fix_id: String,
        verification_id: String,
        workspace_revision: u64,
        passed: bool,
        outcome: VerificationOutcomeV1,
        wall_time_ms: u64,
    },
    /// `handoff`: the writer role went to `to_subject` at `writer_epoch`
    /// (contract 11, `activated`).
    HandedOff {
        handoff_id: String,
        to_subject: String,
        writer_epoch: u64,
    },
    /// Ended by the runtime, not by the operation's own run: a fixed code.
    Closed {
        reason: String,
    },
    /// An unknown result the owner settled after checking the real state
    /// (7.3): the outcome and effect the owner stated, by whom and when.
    Resolved {
        resolved_by: String,
        resolved_at_unix_ms: u64,
    },
}

impl OperationResultV1 {
    fn fits(&self, operation: OperationKindV1) -> bool {
        match self {
            Self::Saved { manifest, .. } => {
                operation == OperationKindV1::Write && artifact_ref_valid(manifest)
            }
            Self::Executed {
                run_outcome,
                stop,
                cause,
                ..
            } => {
                operation == OperationKindV1::Execute
                    && event_kind_name(run_outcome)
                    && stop
                        .as_ref()
                        .is_none_or(|stop| event_kind_name(&stop.requested_by))
                    && cause.as_deref().is_none_or(event_kind_name)
            }
            Self::Advice {
                request_sha256,
                advice,
                ..
            } => {
                matches!(
                    operation,
                    OperationKindV1::Consult | OperationKindV1::ConsultCodex
                ) && sha256_hex(request_sha256)
                    && advice.valid()
            }
            Self::MeasurementReported => operation == OperationKindV1::ReportMeasurement,
            Self::MessagePosted { .. } => operation == OperationKindV1::Interact,
            Self::Left { .. } => operation == OperationKindV1::Leave,
            Self::Cancel { operation_id, .. } => {
                operation == OperationKindV1::Cancel && operation_id_valid(operation_id)
            }
            Self::Validated {
                fix_id,
                verification_id,
                passed,
                outcome,
                ..
            } => {
                operation == OperationKindV1::Validate
                    && opaque_id_valid(fix_id)
                    && opaque_id_valid(verification_id)
                    && (!passed || *outcome == VerificationOutcomeV1::Completed)
            }
            Self::HandedOff {
                handoff_id,
                to_subject,
                ..
            } => {
                operation == OperationKindV1::Handoff
                    && opaque_id_valid(handoff_id)
                    && subject_id_valid(to_subject)
            }
            Self::Closed { reason } => event_kind_name(reason),
            Self::Resolved { resolved_by, .. } => resolved_by == "owner",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentOperationFinishedV1 {
    pub operation_id: String,
    pub outcome: OperationOutcomeV1,
    pub effect: OperationEffectV1,
    pub reclaim: ReclaimV1,
    pub result: OperationResultV1,
    pub result_refs: Vec<ArtifactRefV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentCandidateFixedV1 {
    pub fix_id: String,
    pub workspace_revision: u64,
    pub manifest_sha256: String,
    pub diff_sha256: String,
    pub profile: VerificationProfileV1,
    /// What decides the verdict, outside the candidate (A25): the base
    /// commit's xtask for `kagiroi_development_cycle`
    /// (`base_xtask.<commit>`), this runtime's definition for
    /// `rust_cargo_test` ([`RUST_CARGO_TEST_VERIFIER`]).
    pub verifier: String,
    pub verification_id: String,
}

/// The `verifier` of a `rust_cargo_test` verification: this runtime's
/// `cargo test --offline --locked` in the Rust/Cargo Seatbelt domain.
pub const RUST_CARGO_TEST_VERIFIER: &str = "kagiroi_task_runtime.rust_cargo_test.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentVerificationFinishedV1 {
    pub verification_id: String,
    pub fix_id: String,
    pub passed: bool,
    pub outcome: VerificationOutcomeV1,
    pub evidence_refs: Vec<ArtifactRefV1>,
}

/// A step of the owner's boot check of one fixed candidate. `granted`
/// carries the owner's presence, bound to exactly that candidate's diff and
/// this run; `stopped` says why; nothing else carries either.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentBootCheckProgressedV1 {
    pub fix_id: String,
    pub verification_id: String,
    pub run: u32,
    pub stage: BootCheckStageV1,
    pub reason: Option<String>,
    pub presence: Option<OwnerPresenceRecordV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResidentHandoffProgressedV1 {
    pub handoff_id: String,
    pub from_subject: String,
    pub to_subject: String,
    pub stage: HandoffStageV1,
    pub record_ref: Option<ArtifactRefV1>,
}

/// The artifacts an external resident event commits to, for its envelope's
/// `evidence_refs`.
pub(crate) fn evidence_refs(event: &TaskEventV1) -> Vec<ArtifactRefV1> {
    match event {
        TaskEventV1::ResidentOperationAccepted(accepted) => {
            accepted.input_ref.iter().cloned().collect()
        }
        TaskEventV1::ResidentOperationFinished(finished) => finished.result_refs.clone(),
        TaskEventV1::ResidentVerificationFinished(finished) => finished.evidence_refs.clone(),
        TaskEventV1::ResidentHandoffProgressed(progressed) => {
            progressed.record_ref.iter().cloned().collect()
        }
        _ => Vec::new(),
    }
}

// ---- The v4 reducer.

fn refused(why: &str) -> TaskError {
    TaskError::InvalidTransition(format!("external_resident_{why}"))
}

/// The reducer of a v4 Task, for every event after its submission. Existing
/// kinds keep their meaning with v4 rules; `file_mutation_prepared`,
/// `verification_completed` and `guest_build_finished` are not used. Pure:
/// no clock, no file, no authorization outside the record.
pub(crate) fn apply_event(
    previous: &TaskSnapshotV1,
    event: &TaskEventV1,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<TaskSnapshotV1, TaskError> {
    let TaskWorkV1::ExternalResident {
        profile,
        execute_profiles,
        max_candidates,
        ..
    } = &previous.request.work
    else {
        return Err(refused("task_kind"));
    };
    let mut next = previous.clone();
    next.sequence = previous
        .sequence
        .checked_add(1)
        .ok_or_else(|| TaskError::BudgetExceeded("event sequence overflow".into()))?;
    let mut state = next
        .external
        .take()
        .ok_or_else(|| refused("state_missing"))?;
    let ending = previous.cancel_requested || state.expired;
    let approved = previous
        .events
        .iter()
        .any(|event| matches!(event.payload, TaskEventV1::ApprovalGranted { .. }));
    match event {
        TaskEventV1::TaskSubmitted { .. } => return Err(refused("submitted_twice")),
        TaskEventV1::TaskAdmitted => {
            if previous.state != TaskState::Submitted || ending {
                return Err(refused("admission"));
            }
            next.state = TaskState::Admitted;
        }
        TaskEventV1::WorkspaceCreated { path } => {
            if previous.state != TaskState::Admitted
                || ending
                || previous.workspace.is_some()
                || previous.active_step.is_some()
                || !absolute_path(path)
            {
                return Err(refused("candidate_area"));
            }
            next.workspace = Some(path.clone());
            next.state = TaskState::Ready;
        }
        // Steps are the reflection's, after an approval with owner presence.
        TaskEventV1::StepStarted { step } => {
            if !approved
                || previous.cancel_requested
                || previous.active_step.is_some()
                || !matches!(previous.state, TaskState::Applying | TaskState::Executing)
                || step.is_empty()
                || step.len() > 128
                || step.chars().any(char::is_control)
            {
                return Err(refused("step"));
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
                return Err(refused("step_receipt"));
            }
            next.active_step = None;
            next.evidence.push(receipt.clone());
        }
        // A review names the fixed candidate it shows; that candidate must
        // have passed its verification at the current revision.
        TaskEventV1::ApprovalRequested { review } => {
            let passed = review
                .get("fix_id")
                .and_then(Value::as_str)
                .and_then(|fix_id| state.fixed.iter().find(|fixed| fixed.fix_id == fix_id))
                .is_some_and(|fixed| {
                    fixed.workspace_revision == state.workspace_revision
                        && fixed.verification.is_some_and(|result| result.passed)
                });
            if previous.state != TaskState::Ready
                || ending
                || !review.is_object()
                || !passed
                || state.has_open_operation()
                || state.open_handoff().is_some()
                || !state.blocked_by_unknown.is_empty()
            {
                return Err(refused("review_request"));
            }
            next.evidence.push(review.clone());
            next.verification_passed = true;
            next.state = TaskState::AwaitingApproval;
        }
        // Approval of a v4 Task carries the owner's presence record, under
        // the same field as a v2 approval's (`owner_presence`), bound to
        // exactly this Task and the approval's four values: a record replayed
        // into another approval, or an approval edited after it, never
        // replays (#452).
        TaskEventV1::ApprovalGranted { approval } => {
            let values = json!({
                "approved_sequence": approval.get("approved_sequence"),
                "review_diff_sha256": approval.get("review_diff_sha256"),
                "source_commit": approval.get("source_commit"),
                "target_branch": approval.get("target_branch"),
            });
            let binding =
                match crate::presence::PresenceBinding::approval(&previous.task_id, &values) {
                    Some(binding) => Some(digest(&binding.digest_input())?),
                    None => None,
                };
            let present = approval
                .get("owner_presence")
                .and_then(|value| OwnerPresenceRecordV1::deserialize(value).ok())
                .zip(binding)
                .is_some_and(|(presence, binding)| {
                    presence
                        .check_bound(PresencePurposeV1::ApproveReflection, &binding)
                        .is_ok()
                });
            if previous.state != TaskState::AwaitingApproval
                || ending
                || previous.active_step.is_some()
                || !approval.is_object()
                || !present
            {
                return Err(refused("approval"));
            }
            next.evidence.push(approval.clone());
            next.state = TaskState::Applying;
        }
        TaskEventV1::CancellationRequested => next.cancel_requested = true,
        TaskEventV1::TaskCancelled => {
            if previous.active_step.is_some()
                || state.has_open_operation()
                || state.open_boot_check().is_some()
            {
                return Err(refused("cancel_with_open_effect"));
            }
            next.cancel_requested = true;
            next.state = TaskState::Cancelled;
            next.terminal_reason = Some(
                if state.expired {
                    "resident_task_expired"
                } else {
                    "cancel_requested"
                }
                .into(),
            );
        }
        TaskEventV1::TaskFailed { reason } | TaskEventV1::TaskQuarantined { reason } => {
            if reason.is_empty() || reason.len() > 4096 || reason.as_bytes().contains(&0) {
                return Err(refused("terminal_reason"));
            }
            next.state = if matches!(event, TaskEventV1::TaskQuarantined { .. }) {
                TaskState::Quarantined
            } else {
                TaskState::Failed
            };
            next.terminal_reason = Some(reason.clone());
        }
        TaskEventV1::TaskCompleted { reflection } => {
            if !approved
                || previous.cancel_requested
                || previous.active_step.is_some()
                || !matches!(previous.state, TaskState::Applying | TaskState::Executing)
                || !reflection.is_object()
            {
                return Err(refused("completion"));
            }
            next.evidence.push(reflection.clone());
            next.state = TaskState::Completed;
            next.terminal_reason = Some("reflected_to_designated_branch".into());
        }
        TaskEventV1::FileMutationPrepared { .. }
        | TaskEventV1::VerificationCompleted { .. }
        | TaskEventV1::VerificationSuperseded { .. }
        | TaskEventV1::GuestBuildFinished { .. } => return Err(refused("event_not_used")),
        TaskEventV1::ResidentAdmitted(admitted) => {
            admit_resident_state(previous, &mut state, admitted, ending, digest)?
        }
        TaskEventV1::ResidentGrantChanged(change) => change_grant_state(&mut state, change)?,
        TaskEventV1::ResidentWriterAssigned(assigned) => {
            assign_writer_state(previous, &mut state, assigned, ending, digest)?
        }
        TaskEventV1::ResidentOperationAccepted(accepted) => accept_state(
            previous,
            &mut state,
            accepted,
            (execute_profiles.as_slice(), *max_candidates),
            next.sequence,
            digest,
        )?,
        TaskEventV1::ResidentOperationStarted(started) => {
            start_state(previous, &mut state, started, ending)?
        }
        TaskEventV1::ResidentOperationFinished(finished) => {
            finish_state(previous, &mut state, finished, next.sequence)?
        }
        TaskEventV1::ResidentCandidateFixed(fixed) => {
            // Fixed by the run of a started validate, never while a write is
            // open (A16), and named for its own verifier (A25).
            let validating = state.operations.iter().any(|entry| {
                entry.operation == OperationKindV1::Validate
                    && entry.state == OperationStateV1::Started
                    && run::fix_ids(&entry.operation_id)
                        == (fixed.fix_id.clone(), fixed.verification_id.clone())
            });
            if ending
                || previous.state != TaskState::Ready
                || !validating
                || open_write(&state).is_some()
                || fixed.profile != *profile
                || !cli_identifier(&fixed.verifier, 160)
                || fixed.workspace_revision != state.workspace_revision
                || state.candidate_head.as_deref() != Some(fixed.manifest_sha256.as_str())
                || !opaque_id_valid(&fixed.fix_id)
                || !opaque_id_valid(&fixed.verification_id)
                || !sha256_hex(&fixed.manifest_sha256)
                || !sha256_hex(&fixed.diff_sha256)
                || !state.blocked_by_unknown.is_empty()
                || state.fixed.iter().any(|held| {
                    held.fix_id == fixed.fix_id || held.verification_id == fixed.verification_id
                })
            {
                return Err(refused("candidate_fix"));
            }
            if state.fixed.len() >= usize::from(*max_candidates) {
                return Err(TaskError::BudgetExceeded("candidate count".into()));
            }
            state.fixed.push(FixedCandidateV1 {
                fix_id: fixed.fix_id.clone(),
                workspace_revision: fixed.workspace_revision,
                manifest_sha256: fixed.manifest_sha256.clone(),
                diff_sha256: fixed.diff_sha256.clone(),
                verification_id: fixed.verification_id.clone(),
                verification: None,
                failure_report: None,
                boot_check: None,
            });
        }
        TaskEventV1::ResidentVerificationFinished(finished) => {
            // A result while the fix's validate runs: its first, or the one
            // of its run again after a generation end (contract 10). Later
            // only the result of the boot check the owner allowed, once it
            // started, where that check was all that was missing.
            let running = state.operations.iter().any(|entry| {
                entry.operation == OperationKindV1::Validate
                    && entry.state == OperationStateV1::Started
                    && run::fix_ids(&entry.operation_id)
                        == (finished.fix_id.clone(), finished.verification_id.clone())
            });
            let Some(fixed) = state.fixed.iter_mut().find(|fixed| {
                fixed.fix_id == finished.fix_id
                    && fixed.verification_id == finished.verification_id
                    && match fixed.verification {
                        None => true,
                        Some(result)
                            if result.outcome == VerificationOutcomeV1::CancelledGenerationEnd =>
                        {
                            running
                        }
                        Some(result) => {
                            fixed.boot_check_missing(result)
                                && fixed.boot_check.is_some_and(|check| {
                                    matches!(
                                        check.stage,
                                        BootCheckStageV1::Started | BootCheckStageV1::StopRequested
                                    )
                                })
                                && matches!(
                                    finished.outcome,
                                    VerificationOutcomeV1::Completed
                                        | VerificationOutcomeV1::Failed
                                        | VerificationOutcomeV1::BootInconclusive
                                )
                        }
                    }
            }) else {
                return Err(refused("verification_target"));
            };
            if (finished.passed && finished.outcome != VerificationOutcomeV1::Completed)
                || (finished.outcome == VerificationOutcomeV1::BootInconclusive
                    && !fixed.boot_check_open())
                || (finished.outcome == VerificationOutcomeV1::CancelledGenerationEnd && !running)
                || finished.evidence_refs.len() > MAX_RESULT_REFS
                || !finished.evidence_refs.iter().all(artifact_ref_valid)
            {
                return Err(refused("verification_result"));
            }
            fixed.failure_report = finished
                .evidence_refs
                .iter()
                .find(|item| !finished.passed && item.name.ends_with("-cycle-failure.json"))
                .cloned();
            fixed.verification = Some(CandidateVerificationV1 {
                passed: finished.passed,
                outcome: finished.outcome,
            });
            if let Some(check) = fixed.boot_check.as_mut() {
                check.stage = BootCheckStageV1::Finished;
            }
        }
        TaskEventV1::ResidentBootCheckProgressed(progressed) => {
            boot_check_state(previous, &mut state, progressed, ending, digest)?
        }
        TaskEventV1::ResidentHandoffProgressed(progressed) => {
            handoff_state(previous, &mut state, progressed, ending)?
        }
        TaskEventV1::ResidentReviewWithdrawn => {
            if previous.state != TaskState::AwaitingApproval || ending {
                return Err(refused("review_withdrawal"));
            }
            next.state = TaskState::Ready;
            next.verification_passed = false;
        }
        // From here on no new effect is accepted; the Task ends cancelled.
        TaskEventV1::ResidentTaskExpired => {
            if state.expired {
                return Err(refused("expired_twice"));
            }
            state.expired = true;
            next.cancel_requested = true;
        }
    }
    // Growth is recorded only while the Task's own end still fits: its
    // cancellation, its expiry, closing every open operation and its last
    // event. Events that close something are never held back by this.
    if grows(event) && next.sequence.saturating_add(closing_events(&next, &state)) > MAX_EVENTS {
        return Err(TaskError::BudgetExceeded("event reserve".into()));
    }
    state.status = status_of(&next, &state);
    next.external = Some(state);
    Ok(next)
}

/// Events that add to a Task rather than close something of it.
fn grows(event: &TaskEventV1) -> bool {
    match event {
        TaskEventV1::ResidentAdmitted(_)
        | TaskEventV1::ResidentOperationAccepted(_)
        | TaskEventV1::ResidentOperationStarted(_)
        | TaskEventV1::ResidentCandidateFixed(_)
        | TaskEventV1::ResidentReviewWithdrawn
        | TaskEventV1::ApprovalRequested { .. }
        | TaskEventV1::ApprovalGranted { .. } => true,
        TaskEventV1::ResidentBootCheckProgressed(progressed) => matches!(
            progressed.stage,
            BootCheckStageV1::Granted | BootCheckStageV1::Started | BootCheckStageV1::StopRequested
        ),
        TaskEventV1::ResidentWriterAssigned(assigned) => assigned.subject_id.is_some(),
        TaskEventV1::ResidentHandoffProgressed(progressed) => {
            progressed.stage != HandoffStageV1::Aborted
        }
        _ => false,
    }
}

/// Events a v4 Task may still need to end from where it is: its
/// cancellation request, its expiry, the end of each open operation and of an
/// open boot check, the owner's resolution of each unknown result (7.3) and `task_cancelled` (or
/// `task_quarantined`). Owner changes, new operations and other growth are
/// taken only while these still fit under the store's event limit, so a
/// cancellation, an expiry, closing what is open and resolving what is
/// unknown always do.
fn closing_events(task: &TaskSnapshotV1, state: &ExternalResidentStateV1) -> u64 {
    if task.state.is_terminal() {
        return 0;
    }
    let requests = u64::from(!task.cancel_requested) + u64::from(!state.expired);
    let open: u64 = state
        .operations
        .iter()
        .filter(|entry| entry.state.is_open())
        .map(|entry| entry.operation.closing_events())
        .sum();
    let unknown = state.blocked_by_unknown.len() as u64;
    let boot_check = u64::from(state.open_boot_check().is_some());
    requests + open + unknown + boot_check + 1
}

/// Whether `extra` events of growth still leave room for the Task's end.
fn growth_fits(task: &TaskSnapshotV1, state: &ExternalResidentStateV1, extra: u64) -> bool {
    task.sequence
        .saturating_add(extra)
        .saturating_add(closing_events(task, state))
        <= MAX_EVENTS
}

fn status_of(task: &TaskSnapshotV1, state: &ExternalResidentStateV1) -> ExternalStatusV1 {
    if task.state.is_terminal() || task.cancel_requested || state.expired {
        ExternalStatusV1::Closed
    } else if state.open_handoff().is_some() {
        ExternalStatusV1::AwaitingHandoff
    } else if matches!(
        task.state,
        TaskState::AwaitingApproval | TaskState::Applying | TaskState::Executing
    ) {
        ExternalStatusV1::AwaitingReview
    } else if state
        .fixed
        .iter()
        .any(|fixed| fixed.verification.is_none() || fixed.boot_check_open())
    {
        ExternalStatusV1::Verifying
    } else if state.has_open_operation() {
        ExternalStatusV1::Operating
    } else {
        ExternalStatusV1::AwaitingInput
    }
}

fn admit_resident_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    admitted: &ResidentAdmittedV1,
    ending: bool,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<(), TaskError> {
    let entry = admitted.entry();
    // The owner's presence is bound to exactly this admission, at the grant
    // epoch before it; an admission request is decided once.
    let binding = digest(
        &admission_binding(
            &previous.task_id,
            state.grant_epoch,
            &admitted.admission_request_id,
            &admitted.connection_id,
            admitted.role,
            &admitted.operations,
            admitted.expires_at_unix_ms,
            admitted.oauth.as_ref(),
        )
        .digest_input(),
    )?;
    if ending
        || !matches!(
            previous.state,
            TaskState::Ready | TaskState::AwaitingApproval
        )
        || !admitted.well_formed()
        || admitted
            .presence
            .check_bound(PresencePurposeV1::AdmitResident, &binding)
            .is_err()
        || Some(admitted.grant_epoch) != state.grant_epoch.checked_add(1)
        || admission_request_decided(previous, &admitted.admission_request_id)
        || state.residents.iter().any(|resident| {
            resident.connection_id == entry.connection_id && resident.subject_id != entry.subject_id
        })
    {
        return Err(refused("resident_admission"));
    }
    // A subject comes back over its own connection only, once it left or
    // was revoked or expired.
    match state
        .residents
        .iter()
        .position(|resident| resident.subject_id == entry.subject_id)
    {
        Some(index)
            if state.residents[index].state != ResidentStateV1::Active
                && state.residents[index].connection_id == entry.connection_id =>
        {
            state.residents[index] = entry
        }
        Some(_) => return Err(refused("resident_already_admitted")),
        None if state.residents.len() < MAX_RESIDENTS => state.residents.push(entry),
        None => return Err(TaskError::BudgetExceeded("resident count".into())),
    }
    state.grant_epoch = admitted.grant_epoch;
    Ok(())
}

/// Whether this Task already recorded an admission of this request.
fn admission_request_decided(task: &TaskSnapshotV1, admission_request_id: &str) -> bool {
    task.events.iter().any(|event| {
        matches!(&event.payload, TaskEventV1::ResidentAdmitted(earlier)
            if earlier.admission_request_id == admission_request_id)
    })
}

fn change_grant_state(
    state: &mut ExternalResidentStateV1,
    change: &ResidentGrantChangedV1,
) -> Result<(), TaskError> {
    // The writer role is withdrawn by its own event first.
    if !subject_id_valid(&change.subject_id)
        || !event_kind_name(&change.reason)
        || Some(change.grant_epoch) != state.grant_epoch.checked_add(1)
        || state.writer.as_deref() == Some(change.subject_id.as_str())
    {
        return Err(refused("grant_change"));
    }
    let Some(resident) = state.residents.iter_mut().find(|resident| {
        resident.subject_id == change.subject_id && resident.state == ResidentStateV1::Active
    }) else {
        return Err(refused("grant_change_subject"));
    };
    match change.change {
        GrantChangeV1::Revoked => resident.state = ResidentStateV1::Revoked,
        GrantChangeV1::Left => resident.state = ResidentStateV1::Left,
        GrantChangeV1::Expired => resident.state = ResidentStateV1::Expired,
        GrantChangeV1::RoleChanged if resident.role == ResidentRoleV1::Writer => {
            resident.role = ResidentRoleV1::Reader
        }
        GrantChangeV1::RoleChanged => return Err(refused("role_change")),
    }
    resident.grant_epoch = change.grant_epoch;
    state.grant_epoch = change.grant_epoch;
    Ok(())
}

/// One step of a boot check. Only the owner's presence allows a run, of the
/// one fixed candidate it is bound to, while that check is all its
/// verification lacks and the candidate is still at that revision; each
/// further step follows the one before it in the same run.
fn boot_check_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    progressed: &ResidentBootCheckProgressedV1,
    ending: bool,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<(), TaskError> {
    use BootCheckStageV1::{Finished, Granted, Started, StopRequested, Stopped};
    let one_open = state.open_boot_check().is_some();
    let revision = state.workspace_revision;
    let Some(fixed) = state.fixed.iter_mut().find(|fixed| {
        fixed.fix_id == progressed.fix_id && fixed.verification_id == progressed.verification_id
    }) else {
        return Err(refused("boot_check_target"));
    };
    let at = fixed
        .boot_check
        .filter(|check| check.run == progressed.run)
        .map(|check| check.stage);
    let allowed = match progressed.stage {
        Granted => {
            let binding = digest(
                &boot_check_binding(&previous.task_id, fixed, &previous.request.source.commit)
                    .digest_input(),
            )?;
            !ending
                && previous.state == TaskState::Ready
                && !one_open
                && fixed.boot_check_due()
                && fixed.workspace_revision == revision
                && progressed.run == fixed.next_boot_run()
                && progressed.presence.as_ref().is_some_and(|presence| {
                    presence
                        .check_bound(PresencePurposeV1::RunBootCheck, &binding)
                        .is_ok()
                })
        }
        Started => !ending && previous.state == TaskState::Ready && at == Some(Granted),
        StopRequested => at == Some(Started),
        Stopped => at.is_some_and(BootCheckStageV1::is_open),
        Finished => false,
    };
    if !allowed
        || progressed.presence.is_some() != (progressed.stage == Granted)
        || progressed.reason.is_some() != (progressed.stage == Stopped)
        || progressed
            .reason
            .as_deref()
            .is_some_and(|reason| !event_kind_name(reason))
    {
        return Err(refused("boot_check"));
    }
    fixed.boot_check = Some(BootCheckStateV1 {
        run: progressed.run,
        stage: progressed.stage,
    });
    Ok(())
}

fn assign_writer_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    assigned: &ResidentWriterAssignedV1,
    ending: bool,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<(), TaskError> {
    if Some(assigned.writer_epoch) != state.writer_epoch.checked_add(1) {
        return Err(refused("writer_epoch"));
    }
    match &assigned.subject_id {
        Some(subject) => {
            let eligible = state.residents.iter().find(|resident| {
                &resident.subject_id == subject
                    && resident.state == ResidentStateV1::Active
                    && resident.role == ResidentRoleV1::Writer
            });
            // The owner's presence is bound to this subject becoming the
            // writer with the operations its admission granted, at the
            // writer epoch before this change. A handoff whose candidate is
            // fixed hands the role to the writer-role subject the owner
            // admitted, without a new presence (contract 11).
            let handing_over = state.open_handoff().is_some_and(|handoff| {
                handoff.stage == HandoffStageV1::CandidateFixed && &handoff.to_subject == subject
            });
            let present = match eligible {
                Some(_) if handing_over => assigned.presence.is_none(),
                Some(resident) => {
                    let binding = digest(
                        &writer_binding(
                            &previous.task_id,
                            subject,
                            state.writer_epoch,
                            &resident.operations,
                        )
                        .digest_input(),
                    )?;
                    assigned.presence.as_ref().is_some_and(|presence| {
                        presence
                            .check_bound(PresencePurposeV1::AssignWriter, &binding)
                            .is_ok()
                    })
                }
                None => false,
            };
            if ending
                || !matches!(
                    previous.state,
                    TaskState::Ready | TaskState::AwaitingApproval
                )
                || !present
                || state.writer.as_ref() == Some(subject)
            {
                return Err(refused("writer_assignment"));
            }
            state.writer = Some(subject.clone());
        }
        None => {
            if state.writer.is_none() || assigned.presence.is_some() {
                return Err(refused("writer_release"));
            }
            state.writer = None;
        }
    }
    state.writer_epoch = assigned.writer_epoch;
    Ok(())
}

/// The record of an acceptance must hold everything the acceptance checked:
/// its key derives from the subject, connection, Task and request ID; its
/// input is typed and canonical and its digest matches; its epochs and
/// revision are the current ones. A record that does not is never state.
fn accept_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    accepted: &ResidentOperationAcceptedV1,
    (execute_profiles, max_candidates): (&[ExecuteProfileV1], u8),
    sequence: u64,
    digest: &mut impl FnMut(&[u8]) -> Result<String, TaskError>,
) -> Result<(), TaskError> {
    let operation = accepted.operation;
    let open = previous.state == TaskState::Ready
        || (operation.reduces()
            && matches!(
                previous.state,
                TaskState::AwaitingApproval | TaskState::Applying | TaskState::Executing
            ));
    if previous.cancel_requested
        || state.expired
        || !operation.records()
        || !open
        || !operation_id_valid(&accepted.operation_id)
        || !sha256_hex(&accepted.op_key)
        || !request_id_valid(&accepted.request_id)
        || !generation_id_valid(&accepted.generation_id)
        || accepted.deadline_unix_ms == 0
        || accepted.input_ref.is_some()
        || accepted.reservation.is_some()
    {
        return Err(refused("operation_acceptance"));
    }
    let key = digest(&op_key_input(
        &accepted.connection_id,
        &accepted.subject_id,
        &previous.task_id,
        &accepted.request_id,
    ))?;
    if accepted.op_key != key
        || accepted.operation_id != operation_id_for(&key)
        || state.operation(&accepted.operation_id).is_some()
    {
        return Err(refused("operation_identity"));
    }
    if state.operations.len() >= MAX_OPERATIONS {
        return Err(TaskError::BudgetExceeded("operation count".into()));
    }
    let permitted = state.residents.iter().any(|resident| {
        resident.subject_id == accepted.subject_id
            && resident.connection_id == accepted.connection_id
            && resident.state == ResidentStateV1::Active
            && (operation == OperationKindV1::Leave || resident.operations.contains(&operation))
    });
    if !permitted
        || (operation == OperationKindV1::Leave && has_open_leave(state, &accepted.subject_id))
    {
        return Err(refused("operation_subject"));
    }
    let raw = accepted
        .input
        .as_ref()
        .ok_or_else(|| refused("operation_input"))?;
    let input = OperationInputV1::parse(operation, raw).map_err(|_| refused("operation_input"))?;
    if !consult::admits(previous, state, &input) {
        return Err(refused("consultation_binding"));
    }
    if serde_json::to_value(&input).ok().as_ref() != Some(raw) {
        return Err(refused("operation_input_not_canonical"));
    }
    let checked = digest(&input_digest_input(&input, accepted.workspace_revision)?)?;
    let writer_ok = if operation.needs_writer() {
        accepted.writer_epoch == Some(state.writer_epoch)
            && state.writer.as_deref() == Some(accepted.subject_id.as_str())
    } else {
        accepted.writer_epoch.is_none()
    };
    let revision_ok = if operation.needs_revision() {
        accepted.workspace_revision == Some(state.workspace_revision)
    } else {
        accepted.workspace_revision.is_none()
    };
    if accepted.input_sha256 != checked
        || accepted.grant_epoch != state.grant_epoch
        || !writer_ok
        || !revision_ok
        || (operation.changes_candidate() && !state.blocked_by_unknown.is_empty())
        || (operation.needs_writer()
            && operation != OperationKindV1::Handoff
            && handing_off(state, &accepted.subject_id))
    {
        return Err(refused("operation_conditions"));
    }
    match &input {
        // A run is charged what it uses when it starts and ends; one is
        // accepted only while some of the Task's wall time is left.
        OperationInputV1::Execute(execute) => {
            if !execute_profiles.contains(&execute.profile) {
                return Err(refused("execute_profile"));
            }
            if state
                .usage
                .remaining_ms(previous.request.budget.max_wall_time_ms)
                == 0
            {
                return Err(TaskError::BudgetExceeded("wall time".into()));
            }
        }
        // A write's record names its content's blob, never the content; and
        // writes are taken one at a time, in the record's order: one is
        // accepted only while no other is open (7.2).
        OperationInputV1::Write(write) if write.content_utf8.is_some() => {
            return Err(refused("write_content_inline"));
        }
        OperationInputV1::Write(_) if open_write(state).is_some() || fixing(state) => {
            return Err(refused("write_in_progress"));
        }
        OperationInputV1::Validate(_)
            if state.fixed.len() + unfixed_validates(state) >= usize::from(max_candidates) =>
        {
            return Err(TaskError::BudgetExceeded("candidate count".into()));
        }
        OperationInputV1::Validate(_)
            if open_write(state).is_some() || state.candidate_head.is_none() =>
        {
            return Err(refused("validate_conditions"));
        }
        OperationInputV1::Handoff(handoff)
            if !handoff_target(state, &accepted.subject_id, &handoff.to_subject)
                || open_handoff_operation(state).is_some()
                || state.open_handoff().is_some_and(|open| {
                    open.from_subject != accepted.subject_id
                        || open.to_subject != handoff.to_subject
                }) =>
        {
            return Err(refused("handoff_conditions"));
        }
        OperationInputV1::Cancel(cancel) => {
            let own = state
                .operation(&cancel.operation_id)
                .is_some_and(|target| target.subject_id == accepted.subject_id);
            if !own {
                return Err(refused("cancel_target"));
            }
        }
        _ => {}
    }
    state.operations.push(OperationEntryV1 {
        operation_id: accepted.operation_id.clone(),
        subject_id: accepted.subject_id.clone(),
        operation,
        input_sha256: accepted.input_sha256.clone(),
        state: OperationStateV1::Accepted,
        effect: None,
        reclaim: None,
        accepted_sequence: sequence,
        finished_sequence: None,
    });
    Ok(())
}

/// A subject has one open `leave` at most: a second one, while the first is
/// completed, would take the first one's effect for its own.
fn has_open_leave(state: &ExternalResidentStateV1, subject_id: &str) -> bool {
    state.operations.iter().any(|entry| {
        entry.subject_id == subject_id
            && entry.operation == OperationKindV1::Leave
            && entry.state.is_open()
    })
}

/// Whether `to_subject` may take over the writer role from `from_subject`:
/// another subject the owner admitted with the writer role, taking part now.
pub(crate) fn handoff_target(
    state: &ExternalResidentStateV1,
    from_subject: &str,
    to_subject: &str,
) -> bool {
    to_subject != from_subject
        && state.residents.iter().any(|resident| {
            resident.subject_id == to_subject
                && resident.state == ResidentStateV1::Active
                && resident.role == ResidentRoleV1::Writer
        })
}

/// Whether a started validate has not fixed its candidate yet: until it has,
/// no write is taken, so the revision it fixes is the one it started on.
pub(crate) fn fixing(state: &ExternalResidentStateV1) -> bool {
    state.operations.iter().any(|entry| {
        entry.operation == OperationKindV1::Validate
            && entry.state == OperationStateV1::Started
            && !state
                .fixed
                .iter()
                .any(|fixed| fixed.fix_id == run::fix_ids(&entry.operation_id).0)
    })
}

/// Validates accepted or started whose candidate is not fixed: each takes a
/// candidate slot once it fixes, so each counts toward the limit already.
pub(crate) fn unfixed_validates(state: &ExternalResidentStateV1) -> usize {
    state
        .operations
        .iter()
        .filter(|entry| {
            entry.operation == OperationKindV1::Validate
                && entry.state.is_open()
                && !state
                    .fixed
                    .iter()
                    .any(|fixed| fixed.fix_id == run::fix_ids(&entry.operation_id).0)
        })
        .count()
}

/// The open handoff operation, if any: one at a time per Task.
pub(crate) fn open_handoff_operation(state: &ExternalResidentStateV1) -> Option<&OperationEntryV1> {
    state
        .operations
        .iter()
        .find(|entry| entry.operation == OperationKindV1::Handoff && entry.state.is_open())
}

/// Whether `subject_id`'s handoff has begun and not ended: from `closing`
/// on, its new changes to the candidate are refused (contract 11).
pub(crate) fn handing_off(state: &ExternalResidentStateV1, subject_id: &str) -> bool {
    state
        .open_handoff()
        .is_some_and(|handoff| handoff.from_subject == subject_id)
}

/// Before a change of `subject_id`'s participation (every operation) or of
/// the writer (writer-bound operations only) is recorded, its operations
/// that were accepted and have not started (a run not begun, a write not yet
/// saved) end `expired` with `reason`, one event each, in the record's order
/// (contract 6.1 `leave`: 新規操作を失効). So nothing accepted before the change
/// starts or commits after it. Interact, leave and cancel complete on their
/// own; a run that started is stopped by its runner, which sees the change.
pub(crate) fn expiry_before_change(
    state: &ExternalResidentStateV1,
    subject_id: &str,
    writer_bound_only: bool,
    reason: &str,
) -> Option<TaskEventV1> {
    state
        .operations
        .iter()
        .find(|entry| {
            entry.subject_id == subject_id
                && entry.state == OperationStateV1::Accepted
                && !entry.operation.record_only()
                && (!writer_bound_only || entry.operation.needs_writer())
        })
        .map(|entry| {
            finished(
                entry,
                OperationOutcomeV1::Expired,
                OperationEffectV1::None,
                ReclaimV1::Done,
                closed(reason),
            )
        })
}

/// [`expiry_before_change`] for the writer when the writer becomes
/// `next` (another subject, or none).
fn writer_change_expiry(
    state: &ExternalResidentStateV1,
    next: Option<&str>,
) -> Option<TaskEventV1> {
    let current = state.writer.as_deref()?;
    if Some(current) == next {
        return None;
    }
    expiry_before_change(state, current, true, "writer_changed")
}

/// Why an accepted operation may not start now, from the record alone: the
/// conditions it was accepted under no longer hold (the carried-over rule of
/// work unit 2's review). The Task must be Ready and not ending; its subject
/// must still take part over the same connection with the operation granted;
/// the grant epoch must be the accepted one; a writer-bound operation's
/// subject must still be the writer at the accepted writer epoch; a
/// revision-bound one's revision must be unchanged; no outcome may be
/// unknown. Each answer is a fixed code the operation is closed with.
pub(crate) fn start_hold(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
    accepted: &ResidentOperationAcceptedV1,
) -> Option<&'static str> {
    if task.state.is_terminal() || task.cancel_requested || state.expired {
        return Some("task_ended_before_start");
    }
    if task.state != TaskState::Ready {
        return Some("task_not_ready_before_start");
    }
    let active = state.residents.iter().any(|resident| {
        resident.subject_id == entry.subject_id
            && resident.connection_id == accepted.connection_id
            && resident.state == ResidentStateV1::Active
            && resident.operations.contains(&entry.operation)
    });
    if !active {
        return Some("subject_inactive_before_start");
    }
    // Only a change of this subject's own grant since the acceptance stops
    // it: other residents' admissions and changes leave it (#452).
    let changed = state.residents.iter().any(|resident| {
        resident.subject_id == entry.subject_id && resident.grant_epoch > accepted.grant_epoch
    });
    if changed {
        return Some("grant_changed_before_start");
    }
    if entry.operation.needs_writer()
        && (state.writer.as_deref() != Some(entry.subject_id.as_str())
            || Some(state.writer_epoch) != accepted.writer_epoch)
    {
        return Some("writer_changed_before_start");
    }
    // The old writer's own handoff runs while its other changes stop.
    if entry.operation.needs_writer()
        && entry.operation != OperationKindV1::Handoff
        && handing_off(state, &entry.subject_id)
    {
        return Some("handoff_before_start");
    }
    if entry.operation.needs_revision()
        && Some(state.workspace_revision) != accepted.workspace_revision
    {
        return Some("revision_changed_before_start");
    }
    if entry.operation.changes_candidate() && !state.blocked_by_unknown.is_empty() {
        return Some("unknown_result_blocks_start");
    }
    None
}

/// The open write, if any: writes are taken one at a time.
pub(crate) fn open_write(state: &ExternalResidentStateV1) -> Option<&OperationEntryV1> {
    state
        .operations
        .iter()
        .find(|entry| entry.operation == OperationKindV1::Write && entry.state.is_open())
}

/// An operation with a run of its own (execute now; validate and handoff with
/// work unit 4) starts once, under the conditions it was accepted under
/// ([`start_hold`]), on the record it is appended to. An execute's run holds
/// an allowance of wall time that fits both what it asked for and what is
/// left of the Task's; the allowance is reserved until the run ends.
fn start_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    started: &ResidentOperationStartedV1,
    ending: bool,
) -> Result<(), TaskError> {
    let index = state
        .operations
        .iter()
        .position(|entry| entry.operation_id == started.operation_id)
        .ok_or_else(|| refused("start_target"))?;
    let entry = &state.operations[index];
    let accepted = accepted_event(previous, entry).ok_or_else(|| refused("start_target"))?;
    let runs = matches!(
        entry.operation,
        OperationKindV1::Execute
            | OperationKindV1::Validate
            | OperationKindV1::Consult
            | OperationKindV1::ConsultCodex
            | OperationKindV1::Handoff
    );
    if ending
        || !runs
        || entry.state != OperationStateV1::Accepted
        || !opaque_id_valid(&started.run_id)
        || start_hold(previous, state, entry, accepted).is_some()
    {
        return Err(refused("start"));
    }
    if matches!(
        entry.operation,
        OperationKindV1::Execute
            | OperationKindV1::Validate
            | OperationKindV1::Consult
            | OperationKindV1::ConsultCodex
    ) {
        // An execute asks for its own time; a validate may use what is left.
        let asked = match accepted_input(previous, entry)? {
            OperationInputV1::Execute(execute) => execute.max_wall_time_ms,
            OperationInputV1::Validate(_) => u64::MAX,
            OperationInputV1::Consult(_) | OperationInputV1::ConsultCodex(_) => {
                consult::MAX_WALL_MS
            }
            _ => return Err(refused("start_target")),
        };
        let remaining = state
            .usage
            .remaining_ms(previous.request.budget.max_wall_time_ms);
        let reservation = started
            .reservation
            .filter(|reservation| {
                reservation.host_ram_bytes == 0
                    && reservation.wall_time_ms > 0
                    && reservation.wall_time_ms <= asked.min(remaining)
            })
            .ok_or_else(|| refused("start_reservation"))?;
        state.usage.reserved_ms = state
            .usage
            .reserved_ms
            .checked_add(reservation.wall_time_ms)
            .ok_or_else(|| refused("start_reservation"))?;
    } else if started.reservation.is_some() {
        return Err(refused("start_reservation"));
    }
    state.operations[index].state = OperationStateV1::Started;
    Ok(())
}

/// The allowance a started run of `operation_id` holds, from its
/// `resident_operation_started`.
fn run_allowance_ms(task: &TaskSnapshotV1, operation_id: &str) -> u64 {
    task.events
        .iter()
        .rev()
        .find_map(|envelope| match &envelope.payload {
            TaskEventV1::ResidentOperationStarted(started)
                if started.operation_id == operation_id =>
            {
                started
                    .reservation
                    .map(|reservation| reservation.wall_time_ms)
            }
            _ => None,
        })
        .unwrap_or(0)
}

/// Whether a write's restore point may be recorded: the write was accepted
/// at the current revision and still holds what it was accepted under (its
/// subject takes part, is the writer at the accepted epoch, the grant epoch
/// is unchanged, the Task is Ready and not ending); the revision is the next
/// one; the manifest is named for it and is among the finish's artifacts.
fn restore_point_fits(
    previous: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
    revision: u64,
    manifest: &ArtifactRefV1,
    result_refs: &[ArtifactRefV1],
) -> bool {
    let Some(accepted) = accepted_event(previous, entry) else {
        return false;
    };
    let authority = state.residents.iter().any(|resident| {
        resident.subject_id == entry.subject_id
            && resident.connection_id == accepted.connection_id
            && resident.state == ResidentStateV1::Active
    }) && state.writer.as_deref() == Some(entry.subject_id.as_str())
        && accepted.writer_epoch == Some(state.writer_epoch)
        // Only this subject's own grant changing stops it (#452).
        && !state.residents.iter().any(|resident| {
            resident.subject_id == entry.subject_id && resident.grant_epoch > accepted.grant_epoch
        });
    previous.state == TaskState::Ready
        && !previous.cancel_requested
        && !state.expired
        && authority
        && accepted.workspace_revision == Some(state.workspace_revision)
        && state.workspace_revision.checked_add(1) == Some(revision)
        && manifest.name == candidate::manifest_name(revision, &manifest.sha256)
        && sha256_hex(&manifest.sha256)
        && result_refs.contains(manifest)
}

fn finish_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    finished: &ResidentOperationFinishedV1,
    sequence: u64,
) -> Result<(), TaskError> {
    let index = state
        .operations
        .iter()
        .position(|entry| entry.operation_id == finished.operation_id)
        .ok_or_else(|| refused("finish_target"))?;
    let entry = &state.operations[index];
    // The owner settles an unknown result with what it found (7.3): a known
    // outcome and effect, never a write committed without its restore point.
    if let OperationResultV1::Resolved { .. } = &finished.result {
        let operation = entry.operation;
        if entry.state != OperationStateV1::Unknown
            || finished.outcome == OperationOutcomeV1::Unknown
            || finished.effect == OperationEffectV1::Unknown
            || (operation == OperationKindV1::Write
                && finished.effect == OperationEffectV1::Committed)
            || !finished.result.fits(operation)
            || !finished.result_refs.is_empty()
        {
            return Err(refused("resolution"));
        }
        let entry = &mut state.operations[index];
        entry.state = finished.outcome.into();
        entry.effect = Some(finished.effect);
        entry.reclaim = Some(finished.reclaim);
        entry.finished_sequence = Some(sequence);
        state
            .blocked_by_unknown
            .retain(|operation_id| operation_id != &finished.operation_id);
        return Ok(());
    }
    // An operation with a run of its own that never started has had no
    // effect; an execute never changes the candidate; an unknown outcome
    // has an unknown effect; only a write's restore point commits.
    let operation = entry.operation;
    let started = entry.state == OperationStateV1::Started;
    let never_ran = entry.state == OperationStateV1::Accepted
        && operation.changes_candidate()
        && !operation.record_only()
        && operation != OperationKindV1::Write;
    let consistent = match (finished.outcome, finished.effect) {
        (OperationOutcomeV1::Unknown, effect) => effect == OperationEffectV1::Unknown,
        (OperationOutcomeV1::Succeeded, effect) => {
            matches!(
                effect,
                OperationEffectV1::None | OperationEffectV1::Committed
            )
        }
        _ => true,
    } && (!never_ran || finished.effect == OperationEffectV1::None);
    let kind_fits = match (&finished.result, operation) {
        (
            OperationResultV1::Advice { request_sha256, .. },
            OperationKindV1::Consult | OperationKindV1::ConsultCodex,
        ) => {
            started
                && finished.outcome == OperationOutcomeV1::Succeeded
                && finished.effect == OperationEffectV1::None
                && request_sha256 == &entry.input_sha256
                && accepted_event(previous, entry)
                    .is_some_and(|accepted| start_hold(previous, state, entry, accepted).is_none())
        }
        (_, OperationKindV1::Consult | OperationKindV1::ConsultCodex) => {
            finished.outcome != OperationOutcomeV1::Succeeded
        }
        (OperationResultV1::Saved { revision, manifest }, OperationKindV1::Write) => {
            finished.outcome == OperationOutcomeV1::Succeeded
                && finished.effect == OperationEffectV1::Committed
                && restore_point_fits(
                    previous,
                    state,
                    entry,
                    *revision,
                    manifest,
                    &finished.result_refs,
                )
        }
        (_, OperationKindV1::Write) => finished.effect != OperationEffectV1::Committed,
        (OperationResultV1::Executed { .. }, OperationKindV1::Execute) => {
            started && finished.effect != OperationEffectV1::Committed
        }
        (_, OperationKindV1::Execute) => finished.effect != OperationEffectV1::Committed,
        // A validate's result names the fix its run made and that fix's
        // recorded verification; it changes nothing in the candidate.
        (
            OperationResultV1::Validated {
                fix_id,
                verification_id,
                workspace_revision,
                passed,
                outcome,
                ..
            },
            OperationKindV1::Validate,
        ) => {
            started
                && finished.effect == OperationEffectV1::None
                && state.fixed.iter().any(|fixed| {
                    &fixed.fix_id == fix_id
                        && &fixed.verification_id == verification_id
                        && fixed.workspace_revision == *workspace_revision
                        && fixed.verification
                            == Some(CandidateVerificationV1 {
                                passed: *passed,
                                outcome: *outcome,
                            })
                })
        }
        (_, OperationKindV1::Validate) => finished.effect != OperationEffectV1::Committed,
        // A handoff ends handed off only once its activation is recorded.
        (
            OperationResultV1::HandedOff {
                handoff_id,
                to_subject,
                writer_epoch,
            },
            OperationKindV1::Handoff,
        ) => {
            started
                && finished.effect == OperationEffectV1::Committed
                && state.handoff.as_ref().is_some_and(|handoff| {
                    &handoff.handoff_id == handoff_id
                        && &handoff.to_subject == to_subject
                        && handoff.stage == HandoffStageV1::Activated
                })
                && state.writer.as_ref() == Some(to_subject)
                && state.writer_epoch == *writer_epoch
        }
        _ => true,
    };
    if !entry.state.is_open()
        || !consistent
        || !kind_fits
        || !finished.result.fits(operation)
        || finished.result_refs.len() > MAX_RESULT_REFS
        || !finished.result_refs.iter().all(artifact_ref_valid)
    {
        return Err(refused("finish"));
    }
    // A run's allowance leaves the reserve; what it took, or all of it when
    // its end is unknown, is used. Nothing of it is ever given back twice.
    if matches!(
        operation,
        OperationKindV1::Execute
            | OperationKindV1::Validate
            | OperationKindV1::Consult
            | OperationKindV1::ConsultCodex
    ) && started
    {
        let allowance = run_allowance_ms(previous, &finished.operation_id);
        let used = match &finished.result {
            OperationResultV1::Executed { wall_time_ms, .. }
            | OperationResultV1::Validated { wall_time_ms, .. }
                if finished.outcome != OperationOutcomeV1::Unknown
                    && finished.effect != OperationEffectV1::Unknown =>
            {
                (*wall_time_ms).min(allowance)
            }
            // Started, refused its fix at once: nothing ran after the start.
            OperationResultV1::Closed { reason } if reason == "candidate_not_fixed" => 0,
            _ => allowance,
        };
        state.usage.reserved_ms = state.usage.reserved_ms.saturating_sub(allowance);
        state.usage.wall_time_ms = state.usage.wall_time_ms.saturating_add(used);
    }
    if let OperationResultV1::Saved { revision, manifest } = &finished.result {
        state.workspace_revision = *revision;
        state.candidate_head = Some(manifest.sha256.clone());
    }
    let entry = &mut state.operations[index];
    entry.state = finished.outcome.into();
    entry.effect = Some(finished.effect);
    entry.reclaim = Some(finished.reclaim);
    entry.finished_sequence = Some(sequence);
    if finished.outcome == OperationOutcomeV1::Unknown
        || finished.effect == OperationEffectV1::Unknown
    {
        state.blocked_by_unknown.push(finished.operation_id.clone());
    }
    Ok(())
}

/// Handoff stages in order (contract 11): closing, old_writer_stopped,
/// candidate_fixed, activated; aborted from any open stage. Work unit 4 runs
/// them; this keeps their order and parties.
fn handoff_state(
    previous: &TaskSnapshotV1,
    state: &mut ExternalResidentStateV1,
    progressed: &ResidentHandoffProgressedV1,
    ending: bool,
) -> Result<(), TaskError> {
    if !opaque_id_valid(&progressed.handoff_id)
        || !subject_id_valid(&progressed.from_subject)
        || !subject_id_valid(&progressed.to_subject)
        || progressed.from_subject == progressed.to_subject
        || progressed
            .record_ref
            .as_ref()
            .is_some_and(|item| !artifact_ref_valid(item))
    {
        return Err(refused("handoff"));
    }
    let allowed = match (state.open_handoff(), progressed.stage) {
        (None, HandoffStageV1::Closing) => {
            !ending
                && previous.state == TaskState::Ready
                && state.writer.as_deref() == Some(progressed.from_subject.as_str())
                && state.residents.iter().any(|resident| {
                    resident.subject_id == progressed.to_subject
                        && resident.state == ResidentStateV1::Active
                        && resident.role == ResidentRoleV1::Writer
                })
        }
        (None, _) => false,
        (Some(open), stage) => {
            open.handoff_id == progressed.handoff_id
                && open.from_subject == progressed.from_subject
                && open.to_subject == progressed.to_subject
                && match stage {
                    HandoffStageV1::Aborted => true,
                    _ if ending => false,
                    HandoffStageV1::Closing => false,
                    HandoffStageV1::OldWriterStopped => open.stage == HandoffStageV1::Closing,
                    HandoffStageV1::CandidateFixed => {
                        open.stage == HandoffStageV1::OldWriterStopped
                    }
                    HandoffStageV1::Activated => {
                        open.stage == HandoffStageV1::CandidateFixed
                            && state.writer.as_deref() == Some(progressed.to_subject.as_str())
                    }
                }
        }
    };
    if !allowed {
        return Err(refused("handoff_stage"));
    }
    state.handoff = Some(HandoffStateV1 {
        handoff_id: progressed.handoff_id.clone(),
        from_subject: progressed.from_subject.clone(),
        to_subject: progressed.to_subject.clone(),
        stage: progressed.stage,
    });
    Ok(())
}

// ---- Server generations (contract 10).

/// The server generation a request arrives in, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationView {
    pub generation_id: String,
    pub ends_at_unix_ms: u64,
    pub requests_remaining: u64,
}

impl GenerationView {
    pub fn remaining_ms(&self, now_unix_ms: u64) -> u64 {
        self.ends_at_unix_ms.saturating_sub(now_unix_ms)
    }

    pub fn to_json(&self, now_unix_ms: u64) -> Value {
        json!({
            "generation_id": self.generation_id, "ends_at_unix_ms": self.ends_at_unix_ms,
            "remaining_ms": self.remaining_ms(now_unix_ms), "requests_remaining": self.requests_remaining,
        })
    }
}

/// Whether this generation still accepts a recorded operation of `budget_ms`:
/// `budget_ms + 60_000 <= remaining_ms` and `requests_remaining >= 16`. A
/// refusal records nothing and reserves nothing: the same request ID is
/// accepted once in a later generation. Reads are always admitted.
pub fn generation_admits(
    operation: OperationKindV1,
    budget_ms: u64,
    view: &GenerationView,
    now_unix_ms: u64,
) -> Result<(), ResidentError> {
    if !operation.records() {
        return Ok(());
    }
    let lifetime = budget_ms
        .checked_add(GENERATION_MARGIN_MS)
        .is_some_and(|needed| needed <= view.remaining_ms(now_unix_ms));
    if !generation_id_valid(&view.generation_id)
        || !lifetime
        || view.requests_remaining < GENERATION_MIN_REQUESTS
    {
        return Err(fail(Code::GenerationLifetimeInsufficient));
    }
    Ok(())
}

/// How long one verification of a profile may run (contract 10, "validate
/// がプロファイルの上限"): `cargo test` of the Task's crate, or the
/// repository's development cycle.
pub fn validate_budget_ms(profile: VerificationProfileV1) -> u64 {
    match profile {
        VerificationProfileV1::RustCargoTest => 600_000,
        VerificationProfileV1::KagiroiDevelopmentCycle => 1_800_000,
    }
}

/// How long an accepted run may wait for its start beside its own budget
/// (contract 10): one whole generation. Its deadline is its acceptance, this
/// and its budget, so waiting behind other Tasks' runs costs it none of the
/// time it asked for, and it still never waits without an end.
pub const RUN_WAIT_MS: u64 = 3_600_000;

/// The budget of an operation the host's dispatcher runs; `None` for the
/// ones that are settled without a run.
fn run_budget_ms(task: &TaskSnapshotV1, input: &OperationInputV1) -> Option<u64> {
    match input {
        OperationInputV1::Execute(execute) => Some(execute.max_wall_time_ms),
        OperationInputV1::Validate(_) => Some(validate_budget_ms(match &task.request.work {
            TaskWorkV1::ExternalResident { profile, .. } => *profile,
            _ => VerificationProfileV1::RustCargoTest,
        })),
        OperationInputV1::Consult(_) | OperationInputV1::ConsultCodex(_) => {
            Some(consult::MAX_WALL_MS)
        }
        _ => None,
    }
}

/// When the run `operation_id` was accepted, from the deadline its
/// acceptance recorded: the order the host's dispatcher starts runs in. One
/// recorded before runs had a wait of their own reads as earlier than it
/// was, never as later.
pub fn run_accepted_at_unix_ms(task: &TaskSnapshotV1, operation_id: &str) -> Option<u64> {
    let entry = task.external.as_ref()?.operation(operation_id)?;
    let budget = run_budget_ms(task, &accepted_input(task, entry).ok()?)?;
    let deadline = accepted_event(task, entry)?.deadline_unix_ms;
    Some(deadline.saturating_sub(budget.saturating_add(RUN_WAIT_MS)))
}

/// The budget contract 10 gives an operation: 5 s for write, interact, leave
/// and cancel; the requested time for execute; for validate its profile's
/// bound ([`validate_budget_ms`]) within what is left of the Task's wall
/// budget; for handoff a fixed bound covering the old writer's stop.
fn operation_budget_ms(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    input: &OperationInputV1,
) -> u64 {
    match (run_budget_ms(task, input), input) {
        (Some(budget), OperationInputV1::Validate(_)) => budget.min(
            state
                .usage
                .remaining_ms(task.request.budget.max_wall_time_ms),
        ),
        (Some(budget), _) => budget,
        (None, OperationInputV1::Handoff(_)) => HANDOFF_BUDGET_MS,
        (None, _) => SHORT_OPERATION_BUDGET_MS,
    }
}

// ---- Operations against the store.

/// An operation as its record shows it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct OperationViewV1 {
    pub operation_id: String,
    pub request_id: String,
    pub subject_id: String,
    pub operation: OperationKindV1,
    pub input_sha256: String,
    pub state: OperationStateV1,
    pub effect: Option<OperationEffectV1>,
    pub reclaim: Option<ReclaimV1>,
    pub accepted_sequence: u64,
    pub finished_sequence: Option<u64>,
    pub result: Option<OperationResultV1>,
    pub result_refs: Vec<ArtifactRefV1>,
}

/// How long a client waits before it observes a long operation again
/// (contract 6.2 `poll_after_ms`).
pub const POLL_AFTER_MS: u64 = 2_000;

impl OperationViewV1 {
    /// `poll_after_ms` for an answer about this operation: a long operation
    /// (execute, validate, handoff) still open is answered `accepted`, and
    /// its result is taken with `observe` after this long. None otherwise.
    pub fn poll_after_ms(&self) -> Option<u64> {
        let long = matches!(
            self.operation,
            OperationKindV1::Execute
                | OperationKindV1::Validate
                | OperationKindV1::Consult
                | OperationKindV1::ConsultCodex
                | OperationKindV1::Handoff
        );
        (long && self.state.is_open()).then_some(POLL_AFTER_MS)
    }
}

/// What `accept_operation` did with a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcceptOutcome {
    /// Recorded by this call.
    Accepted(OperationViewV1),
    /// The same request was recorded before: its record, unchanged.
    Existing(OperationViewV1),
}

impl AcceptOutcome {
    pub fn view(&self) -> &OperationViewV1 {
        match self {
            Self::Accepted(view) | Self::Existing(view) => view,
        }
    }
}

/// The answer to `operate`.
#[derive(Clone, Debug, PartialEq)]
pub enum OperationReplyV1 {
    /// `describe` or `observe`: read from the record, nothing written.
    Read(Value),
    /// A recorded operation; `new` when this request recorded it.
    Recorded {
        new: bool,
        operation: OperationViewV1,
    },
}

fn event_at(task: &TaskSnapshotV1, sequence: u64) -> Option<&TaskEventV1> {
    let index = usize::try_from(sequence.checked_sub(1)?).ok()?;
    task.events
        .get(index)
        .filter(|envelope| envelope.sequence == sequence)
        .map(|envelope| &envelope.payload)
}

fn accepted_event<'a>(
    task: &'a TaskSnapshotV1,
    entry: &OperationEntryV1,
) -> Option<&'a ResidentOperationAcceptedV1> {
    match event_at(task, entry.accepted_sequence)? {
        TaskEventV1::ResidentOperationAccepted(accepted)
            if accepted.operation_id == entry.operation_id =>
        {
            Some(accepted)
        }
        _ => None,
    }
}

fn accepted_input(
    task: &TaskSnapshotV1,
    entry: &OperationEntryV1,
) -> Result<OperationInputV1, TaskError> {
    let inconsistent = || TaskError::Corrupt("resident_operation_record_inconsistent".into());
    let raw = accepted_event(task, entry)
        .and_then(|accepted| accepted.input.as_ref())
        .ok_or_else(inconsistent)?;
    OperationInputV1::parse(entry.operation, raw).map_err(|_| inconsistent())
}

pub fn operation_view(task: &TaskSnapshotV1, entry: &OperationEntryV1) -> OperationViewV1 {
    let finished = entry
        .finished_sequence
        .and_then(|sequence| event_at(task, sequence))
        .and_then(|event| match event {
            TaskEventV1::ResidentOperationFinished(finished)
                if finished.operation_id == entry.operation_id =>
            {
                Some(finished)
            }
            _ => None,
        });
    OperationViewV1 {
        operation_id: entry.operation_id.clone(),
        request_id: accepted_event(task, entry)
            .map(|accepted| accepted.request_id.clone())
            .unwrap_or_default(),
        subject_id: entry.subject_id.clone(),
        operation: entry.operation,
        input_sha256: entry.input_sha256.clone(),
        state: entry.state,
        effect: entry.effect,
        reclaim: entry.reclaim,
        accepted_sequence: entry.accepted_sequence,
        finished_sequence: entry.finished_sequence,
        result: finished.map(|finished| finished.result.clone()),
        result_refs: finished
            .map(|finished| finished.result_refs.clone())
            .unwrap_or_default(),
    }
}

/// A strict read of a v4 Task, made before anyone's participation in it is
/// known. An absent Task, another kind of Task and a record this reader does
/// not verify (unsupported, corrupt, or at an unsafe path) are all
/// `not_found_or_forbidden`, so none of them shows that the ID exists. Only
/// contention (`resources_busy`) and an I/O failure (`persistence_failed`)
/// are told apart, since a client must retry those: they can show that an ID
/// exists while its record is being written or cannot be read.
fn load_resident_task(
    store: &FileTaskStore,
    task_id: &str,
) -> Result<(TaskSnapshotV1, ExternalResidentStateV1), ResidentError> {
    if validate_task_id(task_id).is_err() {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    let mut task = store.load(task_id).map_err(|error| match error {
        TaskError::Busy => fail(Code::ResourcesBusy),
        TaskError::Io(_) => fail(Code::PersistenceFailed),
        _ => fail(Code::NotFoundOrForbidden),
    })?;
    let state = task
        .external
        .take()
        .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
    Ok((task, state))
}

/// The resident the principal is, if it takes part in the Task now: admitted
/// over this connection, not left, revoked or expired.
fn participant<'a>(
    state: &'a ExternalResidentStateV1,
    principal: &ResidentPrincipal,
    now_unix_ms: u64,
) -> Option<&'a ResidentEntryV1> {
    state.residents.iter().find(|resident| {
        resident.subject_id == principal.subject_id
            && resident.connection_id == principal.connection_id
            && resident.state == ResidentStateV1::Active
            && now_unix_ms < resident.expires_at_unix_ms
    })
}

/// `participant`, allowed `operation`. `describe` and `leave` need no grant.
fn permitted<'a>(
    state: &'a ExternalResidentStateV1,
    principal: &ResidentPrincipal,
    operation: OperationKindV1,
    now_unix_ms: u64,
) -> Result<&'a ResidentEntryV1, ResidentError> {
    participant(state, principal, now_unix_ms)
        .filter(|resident| {
            matches!(
                operation,
                OperationKindV1::Describe | OperationKindV1::Leave
            ) || resident.operations.contains(&operation)
        })
        .ok_or_else(|| fail(Code::NotFoundOrForbidden))
}

#[cfg(test)]
type BeforeAcceptAppend = Box<dyn FnOnce()>;
// A test hook between the checks of a new request and its append, on the
// installing thread only: A07 changes the grant exactly there.
#[cfg(test)]
thread_local! {
    static BEFORE_ACCEPT_APPEND: std::cell::RefCell<Option<BeforeAcceptAppend>> =
        const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(crate) fn before_accept_append(hook: impl FnOnce() + 'static) {
    BEFORE_ACCEPT_APPEND.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Records a resident's operation (7.2 steps 3 to 6). In order: the subject
/// takes part in the Task (otherwise `not_found_or_forbidden`, even for a
/// request recorded before); the operation key (the same input returns the
/// record, another input is `request_conflict`); the conditions of a new
/// request; then `resident_operation_accepted` appended at the sequence of
/// the read those checks were made on. When the record moved meanwhile the
/// append fails and everything is decided again on the newer record, so a
/// grant changed after the check is never bypassed (A07).
pub fn accept_operation(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    request: &OperationRequestV1,
    generation: &GenerationView,
    now_unix_ms: u64,
) -> Result<AcceptOutcome, ResidentError> {
    request.validate()?;
    let operation = request.operation();
    if request.task_id != task_id || !operation.records() {
        return Err(fail(Code::InvalidInput));
    }
    let key = op_key(
        principal.connection_id(),
        principal.subject_id(),
        task_id,
        &request.request_id,
    );
    let operation_id = operation_id_for(&key);
    let input_sha256 = request.input_sha256();
    let input = serde_json::to_value(&request.input).map_err(|_| fail(Code::InvalidInput))?;
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        permitted(&state, principal, operation, now_unix_ms)?;
        if let Some(entry) = state.operation(&operation_id) {
            // Re-delivering advice can lead to a measurement. Recheck this
            // caller's current grant, writer and revision on a retry as well.
            if matches!(
                operation,
                OperationKindV1::Consult
                    | OperationKindV1::ConsultCodex
                    | OperationKindV1::ReportMeasurement
            ) {
                if request.grant_epoch != Some(state.grant_epoch) {
                    return Err(fail(Code::StaleGrant));
                }
                if state.writer.as_deref() != Some(principal.subject_id())
                    || request.writer_epoch != Some(state.writer_epoch)
                {
                    return Err(fail(Code::StaleWriter));
                }
                if request.expected_workspace_revision != Some(state.workspace_revision) {
                    return Err(fail(Code::StaleRevision));
                }
            }
            return if entry.input_sha256 == input_sha256 {
                Ok(AcceptOutcome::Existing(operation_view(&task, entry)))
            } else {
                Err(fail(Code::RequestConflict))
            };
        }
        check_new_request(&task, &state, principal, request, generation, now_unix_ms)?;
        let event = TaskEventV1::ResidentOperationAccepted(ResidentOperationAcceptedV1 {
            operation_id: operation_id.clone(),
            op_key: key.clone(),
            request_id: request.request_id.clone(),
            subject_id: principal.subject_id.clone(),
            connection_id: principal.connection_id.clone(),
            operation,
            input: Some(input.clone()),
            input_ref: None,
            input_sha256: input_sha256.clone(),
            grant_epoch: state.grant_epoch,
            writer_epoch: operation.needs_writer().then_some(state.writer_epoch),
            workspace_revision: operation
                .needs_revision()
                .then_some(state.workspace_revision),
            reservation: None,
            deadline_unix_ms: now_unix_ms.saturating_add(
                run_budget_ms(&task, &request.input).map_or_else(
                    || operation_budget_ms(&task, &state, &request.input),
                    |budget| budget.saturating_add(RUN_WAIT_MS),
                ),
            ),
            generation_id: generation.generation_id.clone(),
        });
        #[cfg(test)]
        if let Some(hook) = BEFORE_ACCEPT_APPEND.with(|slot| slot.borrow_mut().take()) {
            hook();
        }
        match store.append(task_id, task.sequence, event) {
            Ok(mut accepted) => {
                let state = accepted
                    .external
                    .take()
                    .unwrap_or_else(ExternalResidentStateV1::initial);
                let entry = state
                    .operation(&operation_id)
                    .ok_or_else(|| fail(Code::PersistenceFailed))?;
                return Ok(AcceptOutcome::Accepted(operation_view(&accepted, entry)));
            }
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// The conditions of a new request (7.2 step 5), on one read of the record.
fn check_new_request(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    principal: &ResidentPrincipal,
    request: &OperationRequestV1,
    generation: &GenerationView,
    now_unix_ms: u64,
) -> Result<(), ResidentError> {
    let operation = request.operation();
    let TaskWorkV1::ExternalResident {
        execute_profiles,
        max_candidates,
        expires_at_unix_ms,
        ..
    } = &task.request.work
    else {
        return Err(fail(Code::NotFoundOrForbidden));
    };
    // A Task that ended, is ending or is past its deadline takes no new
    // effect. One that is not Ready yet or any more (being admitted, waiting
    // for its review, being reflected) takes none either, except a leave or a
    // cancel while a review waits or a reflection runs.
    let open = task.state == TaskState::Ready
        || (operation.reduces()
            && matches!(
                task.state,
                TaskState::AwaitingApproval | TaskState::Applying | TaskState::Executing
            ));
    if task.state.is_terminal()
        || task.cancel_requested
        || state.expired
        || now_unix_ms >= *expires_at_unix_ms
    {
        return Err(fail(Code::TaskTerminal));
    }
    if !open {
        return Err(fail(Code::TaskNotReady));
    }
    // No guest takes part on the Mac host: a request naming a boot is stale.
    if request.boot_id.is_some() {
        return Err(fail(Code::StaleBoot));
    }
    // An unknown outcome stops every change to the candidate, whatever the
    // request's ID or epochs (7.3).
    if operation.changes_candidate() && !state.blocked_by_unknown.is_empty() {
        return Err(fail(Code::UnknownResultBlocks));
    }
    // What this build or this Task can never run is said before anything
    // that a retry, an observation or a later generation could change.
    let offered = match &request.input {
        OperationInputV1::Execute(execute) => execute_profiles.contains(&execute.profile),
        _ => true,
    };
    if !operation.available() || !offered {
        return Err(fail(Code::CapabilityUnavailable));
    }
    // Every recorded operation counts at least the shortest budget, so that
    // a generation that refuses the shortest one (what the owner's screen
    // calls closing) refuses every one (#446 review).
    generation_admits(
        operation,
        operation_budget_ms(task, state, &request.input).max(SHORT_OPERATION_BUDGET_MS),
        generation,
        now_unix_ms,
    )?;
    if request.grant_epoch != Some(state.grant_epoch) {
        return Err(fail(Code::StaleGrant));
    }
    if operation.needs_writer()
        && (state.writer.as_deref() != Some(principal.subject_id())
            || request.writer_epoch != Some(state.writer_epoch))
    {
        return Err(fail(Code::StaleWriter));
    }
    if operation.needs_revision()
        && request.expected_workspace_revision != Some(state.workspace_revision)
    {
        return Err(fail(Code::StaleRevision));
    }
    if let OperationInputV1::Cancel(cancel) = &request.input
        && !state
            .operation(&cancel.operation_id)
            .is_some_and(|target| target.subject_id == principal.subject_id)
    {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    if !consult::admits(task, state, &request.input) {
        return Err(fail(Code::RequestConflict));
    }
    if operation == OperationKindV1::Leave && has_open_leave(state, principal.subject_id()) {
        return Err(fail(Code::ResourcesBusy));
    }
    // From the handoff's `closing` on, the old writer changes nothing but
    // that handoff.
    if operation.needs_writer()
        && operation != OperationKindV1::Handoff
        && handing_off(state, principal.subject_id())
    {
        return Err(fail(Code::StaleWriter));
    }
    // Writes are taken one at a time: the next one waits for the open one to
    // be saved or closed, then is decided on the revision it left. A
    // candidate being written is never fixed for verification (A16).
    if matches!(
        operation,
        OperationKindV1::Write | OperationKindV1::Validate
    ) && (open_write(state).is_some() || fixing(state))
    {
        return Err(fail(Code::ResourcesBusy));
    }
    // Only a candidate with a saved change is fixed.
    if operation == OperationKindV1::Validate && state.candidate_head.is_none() {
        return Err(fail(Code::InvalidInput));
    }
    if let OperationInputV1::Handoff(handoff) = &request.input {
        if !handoff_target(state, principal.subject_id(), &handoff.to_subject) {
            return Err(fail(Code::NotFoundOrForbidden));
        }
        let other = state.open_handoff().is_some_and(|open| {
            open.from_subject != principal.subject_id() || open.to_subject != handoff.to_subject
        });
        if open_handoff_operation(state).is_some() || other {
            return Err(fail(Code::ResourcesBusy));
        }
    }
    // Its acceptance and its own end, with room left for everything else the
    // Task may still need to end. A run needs some of the Task's wall time
    // left; what it may use is fixed when it starts.
    let events_left = growth_fits(task, state, 1 + operation.closing_events());
    let wall_left = match &request.input {
        OperationInputV1::Execute(_) => {
            state
                .usage
                .remaining_ms(task.request.budget.max_wall_time_ms)
                > 0
        }
        _ => true,
    };
    if !events_left || !wall_left || state.operations.len() >= MAX_OPERATIONS {
        return Err(fail(Code::BudgetExhausted));
    }
    if operation == OperationKindV1::Validate
        && state.fixed.len() + unfixed_validates(state) >= usize::from(*max_candidates)
    {
        return Err(fail(Code::CandidateLimitReached));
    }
    Ok(())
}

/// One request end to end at the runtime: reads are answered from the
/// record; a recorded operation is accepted and, when it has no external
/// effect (interact, leave, cancel), completed at once. A resend of an
/// operation that was accepted but not yet completed completes it, once.
pub fn operate(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    request: &OperationRequestV1,
    generation: &GenerationView,
    now_unix_ms: u64,
) -> Result<OperationReplyV1, ResidentError> {
    if !request.operation().records() {
        request.validate()?;
        if request.task_id != task_id {
            return Err(fail(Code::InvalidInput));
        }
    }
    match &request.input {
        OperationInputV1::Describe(_) => Ok(OperationReplyV1::Read(describe(
            store,
            task_id,
            principal,
            generation,
            now_unix_ms,
        ))),
        OperationInputV1::Observe(input) => {
            observe(store, task_id, principal, input, now_unix_ms).map(OperationReplyV1::Read)
        }
        OperationInputV1::Read(input) => {
            read(store, task_id, principal, input, now_unix_ms).map(OperationReplyV1::Read)
        }
        // A write is saved within its request: its blob, its acceptance, the
        // new manifest, then its restore point ([`candidate::write`]).
        OperationInputV1::Write(_) => {
            candidate::write(store, task_id, principal, request, generation, now_unix_ms)
        }
        // Anything else is accepted here; interact, leave and cancel are
        // completed at once, an execute is run by the host's dispatcher.
        _ => {
            let (new, view) = match accept_operation(
                store,
                task_id,
                principal,
                request,
                generation,
                now_unix_ms,
            )? {
                AcceptOutcome::Accepted(view) => (true, view),
                AcceptOutcome::Existing(view) => (false, view),
            };
            let operation = if view.operation.record_only() && view.state.is_open() {
                complete_record_only(store, task_id, &view.operation_id)?
            } else {
                view
            };
            Ok(OperationReplyV1::Recorded { new, operation })
        }
    }
}

/// Completes an accepted operation without external effect from the record
/// as it is now. Each step is appended at the sequence it was decided on: a
/// concurrent completion (a resend, a cancellation, recovery) makes it decide
/// again, and the operation finishes once.
fn complete_record_only(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
) -> Result<OperationViewV1, ResidentError> {
    for _ in 0..(MAX_OPERATIONS + ATTEMPTS * 2) {
        let (task, state) = load_resident_task(store, task_id)?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| fail(Code::PersistenceFailed))?;
        if !entry.state.is_open() {
            return Ok(operation_view(&task, entry));
        }
        let event = record_only_step(&task, &state, entry)?;
        match store.append(task_id, task.sequence, event) {
            Ok(_) | Err(TaskError::SequenceConflict { .. }) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

fn finished(
    entry: &OperationEntryV1,
    outcome: OperationOutcomeV1,
    effect: OperationEffectV1,
    reclaim: ReclaimV1,
    result: OperationResultV1,
) -> TaskEventV1 {
    TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
        operation_id: entry.operation_id.clone(),
        outcome,
        effect,
        reclaim,
        result,
        result_refs: Vec::new(),
    })
}

fn closed(reason: &str) -> OperationResultV1 {
    OperationResultV1::Closed {
        reason: reason.into(),
    }
}

/// The next event of an open interact, leave or cancel, decided from the
/// record alone: interact posts its message; leave withdraws the writer role
/// if the subject holds it, then ends the subject's participation, then
/// finishes; cancel closes a target that acts on the candidate and has not
/// started, then answers the target's recorded state.
fn record_only_step(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Result<TaskEventV1, TaskError> {
    let next_epoch = |epoch: u64| {
        epoch
            .checked_add(1)
            .ok_or_else(|| TaskError::BudgetExceeded("epoch overflow".into()))
    };
    Ok(match entry.operation {
        OperationKindV1::ReportMeasurement => finished(
            entry,
            OperationOutcomeV1::Succeeded,
            OperationEffectV1::Committed,
            ReclaimV1::Done,
            OperationResultV1::MeasurementReported,
        ),
        OperationKindV1::Interact => {
            let OperationInputV1::Interact(input) = accepted_input(task, entry)? else {
                return Err(TaskError::Corrupt(
                    "resident_operation_record_inconsistent".into(),
                ));
            };
            finished(
                entry,
                OperationOutcomeV1::Succeeded,
                OperationEffectV1::Committed,
                ReclaimV1::Done,
                OperationResultV1::MessagePosted { panel: input.panel },
            )
        }
        // The first change to the subject's participation after this leave
        // was accepted decides: its own `left` (a subject has one open leave
        // at most) means it is done; an owner's revocation, expiry or a new
        // admission means there is nothing left for it to end; no change yet
        // means it releases the writer role, then ends the participation.
        OperationKindV1::Leave => {
            let subject = &entry.subject_id;
            let first_change = task
                .events
                .iter()
                .filter(|envelope| envelope.sequence > entry.accepted_sequence)
                .find_map(|envelope| match &envelope.payload {
                    TaskEventV1::ResidentGrantChanged(change) if &change.subject_id == subject => {
                        Some(
                            (change.change == GrantChangeV1::Left && change.reason == LEAVE_REASON)
                                .then_some(change.grant_epoch),
                        )
                    }
                    TaskEventV1::ResidentAdmitted(admitted) if &admitted.subject_id == subject => {
                        Some(None)
                    }
                    _ => None,
                });
            match first_change {
                Some(Some(grant_epoch)) => finished(
                    entry,
                    OperationOutcomeV1::Succeeded,
                    OperationEffectV1::Committed,
                    ReclaimV1::Done,
                    OperationResultV1::Left { grant_epoch },
                ),
                Some(None) => finished(
                    entry,
                    OperationOutcomeV1::Succeeded,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    OperationResultV1::Left {
                        grant_epoch: state.grant_epoch,
                    },
                ),
                None => match expiry_before_change(state, subject, false, LEAVE_REASON) {
                    Some(expiry) => expiry,
                    None if state.writer.as_ref() == Some(subject) => {
                        TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
                            subject_id: None,
                            writer_epoch: next_epoch(state.writer_epoch)?,
                            presence: None,
                        })
                    }
                    None => TaskEventV1::ResidentGrantChanged(ResidentGrantChangedV1 {
                        subject_id: subject.clone(),
                        change: GrantChangeV1::Left,
                        reason: LEAVE_REASON.into(),
                        grant_epoch: next_epoch(state.grant_epoch)?,
                    }),
                },
            }
        }
        OperationKindV1::Cancel => {
            let OperationInputV1::Cancel(input) = accepted_input(task, entry)? else {
                return Err(TaskError::Corrupt(
                    "resident_operation_record_inconsistent".into(),
                ));
            };
            let target = state
                .operation(&input.operation_id)
                .ok_or_else(|| TaskError::Corrupt("resident_cancel_target_missing".into()))?;
            if target.state == OperationStateV1::Accepted && target.operation.changes_candidate() {
                finished(
                    target,
                    OperationOutcomeV1::Cancelled,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    closed("cancelled_before_start"),
                )
            } else {
                finished(
                    entry,
                    OperationOutcomeV1::Succeeded,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    OperationResultV1::Cancel {
                        operation_id: target.operation_id.clone(),
                        state: target.state,
                    },
                )
            }
        }
        _ => return Err(refused("not_record_only")),
    })
}

/// Completes the open record-only operations (interact, leave, cancel) and
/// settles the open writes of a v4 Task whose deadline has passed. Such an
/// operation is completed by the request that recorded it or by a resend of
/// it; when neither comes (its subject left or was revoked meanwhile, or the
/// completion failed), the runtime completes it here and tells no one its
/// result; a write is settled from its manifest
/// ([`candidate::settle_open_write`]). The host's dispatcher calls this.
pub fn close_overdue(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, ResidentError> {
    let mut changed = None;
    for _ in 0..(MAX_OPERATIONS * 4) {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() {
            break;
        }
        let overdue = state.operations.iter().find(|entry| {
            entry.state.is_open()
                && (entry.operation.record_only() || entry.operation == OperationKindV1::Write)
                && accepted_event(&task, entry)
                    .is_some_and(|accepted| accepted.deadline_unix_ms <= now_unix_ms)
        });
        let Some(entry) = overdue else {
            break;
        };
        let event = if entry.operation == OperationKindV1::Write {
            candidate::settle_open_write(store, &task, &state, entry)?
        } else {
            record_only_step(&task, &state, entry)?
        };
        match store.append(task_id, task.sequence, event) {
            Ok(next) => changed = Some(next),
            Err(TaskError::SequenceConflict { .. }) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(changed)
}

/// Records that an accepted operation's run started, without running it (the
/// host's dispatcher starts and runs executes, `run::dispatch`; work unit 4
/// adds validate and handoff).
pub fn start_operation(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
    run_id: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if entry.state != OperationStateV1::Accepted {
            return Err(fail(Code::RequestConflict));
        }
        if !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        // An execute's run holds what it asked for of the Task's wall time,
        // within what is left.
        let reservation = match accepted_input(&task, entry)? {
            OperationInputV1::Consult(_) | OperationInputV1::ConsultCodex(_) => {
                Some(OperationReservationV1 {
                    storage_bytes: 0,
                    host_ram_bytes: 0,
                    wall_time_ms: consult::MAX_WALL_MS.min(
                        state
                            .usage
                            .remaining_ms(task.request.budget.max_wall_time_ms),
                    ),
                })
            }
            OperationInputV1::Execute(execute) => Some(OperationReservationV1 {
                storage_bytes: 0,
                host_ram_bytes: 0,
                wall_time_ms: execute.max_wall_time_ms.min(
                    state
                        .usage
                        .remaining_ms(task.request.budget.max_wall_time_ms),
                ),
            }),
            _ => None,
        };
        let event = TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
            operation_id: operation_id.into(),
            run_id: run_id.into(),
            reservation,
        });
        match store.append(task_id, task.sequence, event) {
            Ok(started) => return Ok(started),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// Records how an operation ended. The same end recorded before is
/// answered with the record; another end is `request_conflict`.
#[allow(clippy::too_many_arguments)]
pub fn finish_operation(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
    outcome: OperationOutcomeV1,
    effect: OperationEffectV1,
    reclaim: ReclaimV1,
    result: OperationResultV1,
    result_refs: Vec<ArtifactRefV1>,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (mut task, state) = load_resident_task(store, task_id)?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if !entry.state.is_open() {
            let same = entry.state == OperationStateV1::from(outcome)
                && entry.effect == Some(effect)
                && entry.reclaim == Some(reclaim);
            task.external = Some(state);
            return if same {
                Ok(task)
            } else {
                Err(fail(Code::RequestConflict))
            };
        }
        let event = TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
            operation_id: operation_id.into(),
            outcome,
            effect,
            reclaim,
            result: result.clone(),
            result_refs: result_refs.clone(),
        });
        match store.append(task_id, task.sequence, event) {
            Ok(done) => return Ok(done),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// `describe`: the public part (contract and schema versions, where and how
/// operations run, the generation) for any authenticated principal, and the
/// Task's request, scope and this resident's capabilities only for a
/// participant: whoever joins reads there what the owner asked for. The
/// request is prose and grants nothing. Never writes, and never says whether
/// the Task exists.
pub fn describe(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    generation: &GenerationView,
    now_unix_ms: u64,
) -> Value {
    let mut answer = json!({
        "schema": DESCRIBE_SCHEMA, "operation_schema": OPERATION_SCHEMA,
        "response_schema": RESPONSE_SCHEMA, "location": LOCATION, "scope": SCOPE,
        "boot_id": null, "generation": generation.to_json(now_unix_ms),
        "operations": OperationKindV1::ALL, "participant": null,
    });
    let Ok((task, state)) = load_resident_task(store, task_id) else {
        return answer;
    };
    let Some(resident) = participant(&state, principal, now_unix_ms) else {
        return answer;
    };
    let TaskWorkV1::ExternalResident {
        profile,
        path_scope,
        read_scope,
        execute_profiles,
        base_tree_visible_to_execute,
        max_candidates,
        expires_at_unix_ms,
        follows,
    } = &task.request.work
    else {
        return answer;
    };
    let granted: Vec<OperationKindV1> = OperationKindV1::ALL
        .into_iter()
        .filter(|operation| permitted(&state, principal, *operation, now_unix_ms).is_ok())
        .collect();
    let (available, unavailable): (Vec<OperationKindV1>, Vec<OperationKindV1>) =
        granted.iter().copied().partition(|operation| {
            operation.available()
                && (*operation != OperationKindV1::Execute || !execute_profiles.is_empty())
        });
    answer["participant"] = json!({
        "subject_id": resident.subject_id, "role": resident.role,
        "expires_at_unix_ms": resident.expires_at_unix_ms,
        "operations": granted, "available": available, "unavailable": unavailable,
        "task": {
            "task_id": task.task_id, "intent": task.request.intent,
            "state": task.state, "sequence": task.sequence,
            "external_status": state.status, "grant_epoch": state.grant_epoch,
            "writer_epoch": state.writer_epoch, "writer": state.writer,
            "workspace_revision": state.workspace_revision, "profile": profile,
            "path_scope": path_scope, "read_scope": read_scope,
            "execute_profiles": execute_profiles,
            "base_tree_visible_to_execute": base_tree_visible_to_execute,
            "max_candidates": max_candidates,
            "expires_at_unix_ms": expires_at_unix_ms, "follows": follows,
        },
    });
    answer
}

/// The resident state as residents and the owner's list see it: no
/// connection or session IDs, no inputs, no presence records.
pub fn projection(state: &ExternalResidentStateV1) -> Value {
    // A fix is current while the candidate is still at its revision; a late
    // result of an older one is its own history and never verifies the
    // current revision (A26).
    let fixed: Vec<Value> = state
        .fixed
        .iter()
        .map(|fixed| {
            let mut value = json!(fixed);
            value["current"] = json!(fixed.workspace_revision == state.workspace_revision);
            value
        })
        .collect();
    let current_verification = state
        .fixed
        .iter()
        .rev()
        .find(|fixed| fixed.workspace_revision == state.workspace_revision)
        .map(|fixed| json!({"fix_id": fixed.fix_id, "verification": fixed.verification}));
    let residents: Vec<Value> = state
        .residents
        .iter()
        .map(|resident| {
            json!({
                "subject_id": resident.subject_id, "display_name": resident.display_name,
                "provider": resident.provider, "provider_verified": resident.provider_verified,
                "role": resident.role, "state": resident.state,
                "expires_at_unix_ms": resident.expires_at_unix_ms,
            })
        })
        .collect();
    json!({
        "location": LOCATION, "scope": SCOPE, "status": state.status,
        "grant_epoch": state.grant_epoch, "writer_epoch": state.writer_epoch,
        "writer": state.writer, "workspace_revision": state.workspace_revision,
        "candidate_head": state.candidate_head, "residents": residents,
        "operations": {
            "recorded": state.operations.len(),
            "open": state.operations.iter().filter(|entry| entry.state.is_open()).count(),
        },
        "blocked_by_unknown": state.blocked_by_unknown, "fixed": fixed,
        "current_verification": current_verification,
        "handoff": state.handoff, "expired": state.expired, "usage": state.usage,
    })
}

/// Proposals a list row shows of one Task.
pub const MAX_LISTED_PROPOSALS: usize = 8;

/// What this Task's residents proposed as the next work, newest first. For
/// the owner's list only: `observe` shows a resident no one else's words.
pub(crate) fn proposals(task: &TaskSnapshotV1) -> Vec<Value> {
    let name = |subject_id: &str| {
        let external = task.external.as_ref()?;
        let mut residents = external.residents.iter();
        let resident = residents.find(|resident| resident.subject_id == subject_id)?;
        Some(resident.display_name.as_str())
    };
    let proposed = task.events.iter().rev().filter_map(|event| {
        let TaskEventV1::ResidentOperationAccepted(accepted) = &event.payload else {
            return None;
        };
        let input = accepted.input.as_ref()?;
        (accepted.operation == OperationKindV1::Interact && input["panel"] == "next_work").then(
            || {
                json!({
                    "sequence": event.sequence, "operation_id": accepted.operation_id,
                    "display_name": name(&accepted.subject_id),
                    "text": input["text"], "path_scope": input["path_scope"],
                })
            },
        )
    });
    proposed.take(MAX_LISTED_PROPOSALS).collect()
}

/// The proposal the owner made a Task from, as the page names it in the
/// request ID (`next-<operation id>-u<unique>`). It links two records for
/// display and decides nothing.
pub(crate) fn proposal_of(request_id: &str) -> Option<&str> {
    let (operation_id, unique) = request_id.strip_prefix("next-")?.rsplit_once("-u")?;
    (operation_id_valid(operation_id) && !unique.is_empty()).then_some(operation_id)
}

/// A summary of one event that names no input, presence or connection.
fn event_summary(envelope: &crate::model::EventEnvelopeV1) -> Value {
    let mut summary = json!({"sequence": envelope.sequence, "type": envelope.payload.kind()});
    let (operation_id, subject_id) = match &envelope.payload {
        TaskEventV1::ResidentOperationAccepted(accepted) => {
            (Some(&accepted.operation_id), Some(&accepted.subject_id))
        }
        TaskEventV1::ResidentOperationStarted(started) => (Some(&started.operation_id), None),
        TaskEventV1::ResidentOperationFinished(finished) => (Some(&finished.operation_id), None),
        TaskEventV1::ResidentAdmitted(admitted) => (None, Some(&admitted.subject_id)),
        TaskEventV1::ResidentGrantChanged(change) => (None, Some(&change.subject_id)),
        TaskEventV1::ResidentWriterAssigned(assigned) => (None, assigned.subject_id.as_ref()),
        _ => (None, None),
    };
    if let Some(operation_id) = operation_id {
        summary["operation_id"] = json!(operation_id);
    }
    if let Some(subject_id) = subject_id {
        summary["subject_id"] = json!(subject_id);
    }
    summary
}

/// `observe`: the Task, one of the resident's own operations, or a page of
/// event summaries. Never writes. A participant keeps reading after the Task
/// ended (A31); anyone else is `not_found_or_forbidden`.
pub fn observe(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    input: &ObserveInputV1,
    now_unix_ms: u64,
) -> Result<Value, ResidentError> {
    OperationInputV1::Observe(input.clone()).validate()?;
    let (task, state) = load_resident_task(store, task_id)?;
    permitted(&state, principal, OperationKindV1::Observe, now_unix_ms)?;
    let own = |entry: &&OperationEntryV1| entry.subject_id == principal.subject_id;
    Ok(match input.view {
        ObserveViewV1::Task => {
            let mine: Vec<&OperationEntryV1> = state.operations.iter().filter(own).collect();
            let recent: Vec<OperationViewV1> = mine
                .iter()
                .skip(mine.len().saturating_sub(64))
                .map(|entry| operation_view(&task, entry))
                .collect();
            json!({
                "view": "task", "task_id": task.task_id, "state": task.state,
                "sequence": task.sequence, "external": projection(&state),
                "own_operations": recent, "own_operations_recorded": mine.len(),
            })
        }
        ObserveViewV1::Operation => {
            let entry = input
                .operation_id
                .as_deref()
                .and_then(|operation_id| state.operation(operation_id))
                .filter(own)
                .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
            json!({"view": "operation", "task_id": task.task_id,
                   "operation": operation_view(&task, entry)})
        }
        ObserveViewV1::Events => {
            let after = input.after.unwrap_or(0);
            if after > task.sequence {
                return Err(fail(Code::InvalidInput));
            }
            let limit = input.limit.unwrap_or(64) as usize;
            let events: Vec<Value> = task
                .events
                .iter()
                .filter(|envelope| envelope.sequence > after)
                .take(limit)
                .map(event_summary)
                .collect();
            json!({"view": "events", "task_id": task.task_id, "after": after,
                   "head_sequence": task.sequence, "events": events})
        }
    })
}

/// `read`: a file or a listing of the base commit or the saved candidate, or
/// one of the Task's artifacts the resident may see ([`candidate::read`]).
/// Never writes.
pub fn read(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    input: &ReadInputV1,
    now_unix_ms: u64,
) -> Result<Value, ResidentError> {
    candidate::read(store, task_id, principal, input, now_unix_ms)
}

// ---- The owner's Task functions (contract 8). These run behind the host's
// own loopback entries: a resident's credentials never reach them.

/// What the owner grants a resident (contract 8, `admit_resident`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResidentAdmissionV1 {
    pub resident_session_id: String,
    /// The resident's admission request this approves (work unit 7 issues
    /// it); the owner's presence record is bound to it.
    pub admission_request_id: String,
    pub subject_id: String,
    pub connection_id: String,
    pub display_name: String,
    pub provider: String,
    pub provider_verified: bool,
    pub role: ResidentRoleV1,
    pub operations: Vec<OperationKindV1>,
    pub expires_at_unix_ms: u64,
    /// Made through OAuth: the client and its redirect host (#448 part 2).
    pub oauth: Option<OAuthAdmissionV1>,
}

/// The state an owner function needs before it adds to a grant: the Task
/// takes effects (`task_terminal` once it ended or ends; `task_not_ready`
/// while it is not admitted yet or its reflection runs).
fn owner_open(task: &TaskSnapshotV1, state: &ExternalResidentStateV1) -> Result<(), ResidentError> {
    if task.state.is_terminal() || task.cancel_requested || state.expired {
        return Err(fail(Code::TaskTerminal));
    }
    if !matches!(task.state, TaskState::Ready | TaskState::AwaitingApproval) {
        return Err(fail(Code::TaskNotReady));
    }
    Ok(())
}

/// Admits a resident with the owner's presence (`resident_admitted`, a new
/// grant epoch). The presence record must be one for this very admission
/// (its `binding_sha256`, contract 9); verifying the assertion behind it is
/// the verifier's (work unit 5).
pub fn admit_resident(
    store: &FileTaskStore,
    task_id: &str,
    admission: &ResidentAdmissionV1,
    presence: &OwnerPresenceRecordV1,
    now_unix_ms: u64,
) -> Result<TaskSnapshotV1, ResidentError> {
    presence.check(PresencePurposeV1::AdmitResident)?;
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        owner_open(&task, &state)?;
        // Bound to this admission at the Task's grant epoch now, and an
        // admission request is decided once (#445 review).
        presence.check_bound(
            PresencePurposeV1::AdmitResident,
            &admission_binding_sha256(task_id, state.grant_epoch, admission),
        )?;
        if admission_request_decided(&task, &admission.admission_request_id) {
            return Err(fail(Code::InvalidInput));
        }
        let admitted = ResidentAdmittedV1 {
            resident_session_id: admission.resident_session_id.clone(),
            admission_request_id: admission.admission_request_id.clone(),
            subject_id: admission.subject_id.clone(),
            connection_id: admission.connection_id.clone(),
            display_name: admission.display_name.clone(),
            provider: admission.provider.clone(),
            provider_verified: admission.provider_verified,
            role: admission.role,
            operations: admission.operations.clone(),
            expires_at_unix_ms: admission.expires_at_unix_ms,
            grant_epoch: state
                .grant_epoch
                .checked_add(1)
                .ok_or_else(|| fail(Code::BudgetExhausted))?,
            presence: presence.clone(),
            oauth: admission.oauth.clone(),
        };
        let clash = state.residents.iter().any(|resident| {
            (resident.connection_id == admitted.connection_id
                && resident.subject_id != admitted.subject_id)
                || (resident.subject_id == admitted.subject_id
                    && (resident.state == ResidentStateV1::Active
                        || resident.connection_id != admitted.connection_id))
        });
        if !admitted.well_formed() || admitted.expires_at_unix_ms <= now_unix_ms || clash {
            return Err(fail(Code::InvalidInput));
        }
        let known = state
            .residents
            .iter()
            .any(|resident| resident.subject_id == admitted.subject_id);
        if (!known && state.residents.len() >= MAX_RESIDENTS) || !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        match store.append(
            task_id,
            task.sequence,
            TaskEventV1::ResidentAdmitted(admitted),
        ) {
            Ok(admitted) => return Ok(admitted),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// Reduces a resident's grant: revokes it, ends or expires it, or withdraws
/// its writer role. A subject that is the writer is released first
/// (`resident_writer_assigned` to none). No presence: authority only shrinks.
pub fn change_grant(
    store: &FileTaskStore,
    task_id: &str,
    subject_id: &str,
    change: GrantChangeV1,
    reason: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    if !subject_id_valid(subject_id) || !event_kind_name(reason) {
        return Err(fail(Code::InvalidInput));
    }
    for _ in 0..(MAX_OPERATIONS + ATTEMPTS * 2) {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() {
            return Err(fail(Code::TaskTerminal));
        }
        let resident = state
            .residents
            .iter()
            .find(|resident| {
                resident.subject_id == subject_id && resident.state == ResidentStateV1::Active
            })
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if change == GrantChangeV1::RoleChanged && resident.role != ResidentRoleV1::Writer {
            return Err(fail(Code::InvalidInput));
        }
        // What the subject had accepted and not started ends first.
        if let Some(expiry) = expiry_before_change(
            &state,
            subject_id,
            change == GrantChangeV1::RoleChanged,
            change.expiry_reason(),
        ) {
            match store.append(task_id, task.sequence, expiry) {
                Ok(_) | Err(TaskError::SequenceConflict { .. }) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let releases_writer = state.writer.as_deref() == Some(subject_id);
        if !growth_fits(&task, &state, 1 + u64::from(releases_writer)) {
            return Err(fail(Code::BudgetExhausted));
        }
        let (event, last) = if releases_writer {
            (
                TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
                    subject_id: None,
                    writer_epoch: state
                        .writer_epoch
                        .checked_add(1)
                        .ok_or_else(|| fail(Code::BudgetExhausted))?,
                    presence: None,
                }),
                false,
            )
        } else {
            (
                TaskEventV1::ResidentGrantChanged(ResidentGrantChangedV1 {
                    subject_id: subject_id.into(),
                    change,
                    reason: reason.into(),
                    grant_epoch: state
                        .grant_epoch
                        .checked_add(1)
                        .ok_or_else(|| fail(Code::BudgetExhausted))?,
                }),
                true,
            )
        };
        match store.append(task_id, task.sequence, event) {
            Ok(changed) if last => return Ok(changed),
            Ok(_) | Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// Gives the writer role to an admitted writer-role subject (with the
/// owner's presence, bound to the subject becoming the writer with the
/// operations its admission granted) or releases it (`None`, no presence).
/// Releasing when no one writes changes nothing.
pub fn assign_writer(
    store: &FileTaskStore,
    task_id: &str,
    subject_id: Option<&str>,
    presence: Option<&OwnerPresenceRecordV1>,
) -> Result<TaskSnapshotV1, ResidentError> {
    match (subject_id, presence) {
        (Some(subject), _) if !subject_id_valid(subject) => return Err(fail(Code::InvalidInput)),
        (Some(_), None) => return Err(fail(Code::PresenceRequired)),
        (Some(_), Some(presence)) => presence.check(PresencePurposeV1::AssignWriter)?,
        (None, Some(_)) => return Err(fail(Code::InvalidInput)),
        (None, None) => {}
    }
    for _ in 0..(MAX_OPERATIONS + ATTEMPTS) {
        let (mut task, state) = load_resident_task(store, task_id)?;
        match (subject_id, presence) {
            (Some(subject), Some(presence)) => {
                owner_open(&task, &state)?;
                let Some(resident) = state.residents.iter().find(|resident| {
                    resident.subject_id == subject
                        && resident.state == ResidentStateV1::Active
                        && resident.role == ResidentRoleV1::Writer
                }) else {
                    return Err(fail(Code::InvalidInput));
                };
                let binding = writer_binding_sha256(
                    task_id,
                    subject,
                    state.writer_epoch,
                    &resident.operations,
                );
                if state.writer.as_deref() == Some(subject) {
                    task.external = Some(state);
                    return Ok(task);
                }
                presence.check_bound(PresencePurposeV1::AssignWriter, &binding)?;
            }
            _ if state.writer.is_none() => {
                task.external = Some(state);
                return Ok(task);
            }
            _ if task.state.is_terminal() => return Err(fail(Code::TaskTerminal)),
            _ => {}
        }
        if let Some(expiry) = writer_change_expiry(&state, subject_id) {
            match store.append(task_id, task.sequence, expiry) {
                Ok(_) | Err(TaskError::SequenceConflict { .. }) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        let event = TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
            subject_id: subject_id.map(str::to_string),
            writer_epoch: state
                .writer_epoch
                .checked_add(1)
                .ok_or_else(|| fail(Code::BudgetExhausted))?,
            presence: subject_id.and(presence.cloned()),
        });
        match store.append(task_id, task.sequence, event) {
            Ok(assigned) => return Ok(assigned),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// The files of a fix's last recorded result: its standing one. A run again
/// after a generation end and a boot check each record another.
pub(crate) fn last_evidence(task: &TaskSnapshotV1, fix_id: &str) -> Option<Vec<ArtifactRefV1>> {
    task.events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ResidentVerificationFinished(finished) if finished.fix_id == fix_id => {
                Some(finished.evidence_refs.clone())
            }
            _ => None,
        })
}

/// Whether a fixed candidate changes what runs its boot check (the
/// repository's own scripts): its answer would be the candidate's own.
pub fn boot_check_judged_by_itself(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    fixed: &FixedCandidateV1,
) -> Result<bool, ResidentError> {
    let manifest = candidate::load_fixed_manifest(
        store,
        task,
        fixed.workspace_revision,
        &fixed.manifest_sha256,
    )
    .map_err(|_| fail(Code::PersistenceFailed))?;
    let changed: Vec<String> = manifest.files.into_iter().map(|file| file.path).collect();
    Ok(crate::canonical::own_cycle_input_changed(&changed))
}

/// Allows one run of the boot check of a fixed candidate, with the owner's
/// presence bound to its diff and this run ([`boot_check_binding`]). Only
/// where that check is all its verification lacks, for the candidate's
/// current revision, one at a time; the host's dispatcher starts it. No
/// resident operation reaches this.
pub fn allow_boot_check(
    store: &FileTaskStore,
    task_id: &str,
    fix_id: &str,
    presence: &OwnerPresenceRecordV1,
) -> Result<TaskSnapshotV1, ResidentError> {
    presence.check(PresencePurposeV1::RunBootCheck)?;
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        owner_open(&task, &state)?;
        if task.state != TaskState::Ready {
            return Err(fail(Code::TaskNotReady));
        }
        let fixed = state
            .fixed
            .iter()
            .find(|fixed| fixed.fix_id == fix_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if state.open_boot_check().is_some() {
            return Err(fail(Code::ResourcesBusy));
        }
        if !fixed.boot_check_due() {
            return Err(fail(Code::InvalidInput));
        }
        if fixed.workspace_revision != state.workspace_revision {
            return Err(fail(Code::StaleRevision));
        }
        if boot_check_judged_by_itself(store, &task, fixed)? {
            return Err(fail(Code::InvalidInput));
        }
        let binding = boot_check_binding(task_id, fixed, &task.request.source.commit);
        let binding = crate::sha256(&binding.digest_input());
        presence.check_bound(PresencePurposeV1::RunBootCheck, &binding)?;
        if !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        let event = boot_check_event(
            fixed,
            fixed.next_boot_run(),
            BootCheckStageV1::Granted,
            None,
            Some(presence.clone()),
        );
        match store.append(task_id, task.sequence, event) {
            Ok(allowed) => return Ok(allowed),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// The owner stops a boot check: one that waits ends now, a running one is
/// asked to stop and its runner records the end. Nothing else is asked for:
/// stopping grants nothing.
pub fn stop_boot_check(
    store: &FileTaskStore,
    task_id: &str,
    fix_id: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (mut task, state) = load_resident_task(store, task_id)?;
        let fixed = state
            .fixed
            .iter()
            .find(|fixed| fixed.fix_id == fix_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        let event = match fixed.boot_check {
            Some(BootCheckStateV1 {
                run,
                stage: BootCheckStageV1::Granted,
            }) => boot_check_event(
                fixed,
                run,
                BootCheckStageV1::Stopped,
                Some("owner_stopped"),
                None,
            ),
            Some(BootCheckStateV1 { run, stage })
                if matches!(
                    stage,
                    BootCheckStageV1::Started | BootCheckStageV1::StopRequested
                ) =>
            {
                // A run holds the Task's run lock to its end. With the lock
                // free none is left to answer the stop, so it ends here.
                let lost = crate::domain::run_lock(&store.task_dir(task_id)?);
                if lost.is_ok() {
                    let reason = Some("owner_stopped");
                    let event =
                        boot_check_event(fixed, run, BootCheckStageV1::Stopped, reason, None);
                    match store.append(task_id, task.sequence, event) {
                        Ok(stopped) => return Ok(stopped),
                        Err(TaskError::SequenceConflict { .. }) => continue,
                        Err(error) => return Err(error.into()),
                    }
                }
                if stage == BootCheckStageV1::StopRequested {
                    task.external = Some(state);
                    return Ok(task);
                }
                boot_check_event(fixed, run, BootCheckStageV1::StopRequested, None, None)
            }
            _ => return Err(fail(Code::InvalidInput)),
        };
        match store.append(task_id, task.sequence, event) {
            Ok(stopped) => return Ok(stopped),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

pub(crate) fn boot_check_event(
    fixed: &FixedCandidateV1,
    run: u32,
    stage: BootCheckStageV1,
    reason: Option<&str>,
    presence: Option<OwnerPresenceRecordV1>,
) -> TaskEventV1 {
    TaskEventV1::ResidentBootCheckProgressed(ResidentBootCheckProgressedV1 {
        fix_id: fixed.fix_id.clone(),
        verification_id: fixed.verification_id.clone(),
        run,
        stage,
        reason: reason.map(str::to_string),
        presence,
    })
}

/// The end of an open boot check that no longer runs (the caller holds the
/// Task's run lock), if there is one.
fn stopped_boot_check(state: &ExternalResidentStateV1, reason: &str) -> Option<TaskEventV1> {
    let fixed = state.open_boot_check()?;
    let run = fixed.boot_check?.run;
    Some(boot_check_event(
        fixed,
        run,
        BootCheckStageV1::Stopped,
        Some(reason),
        None,
    ))
}

/// The owner asks for review of a fixed candidate (contract 8; no presence:
/// it grants nothing). The fix's verification must have passed and the
/// candidate must still be at its revision (else `stale_revision`). The
/// review names the fix, its verification, its review diff and its verified
/// tree, which approval and reflection use as they do an agent Task's.
pub fn request_review(
    store: &FileTaskStore,
    task_id: &str,
    fix_id: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() || task.cancel_requested || state.expired {
            return Err(fail(Code::TaskTerminal));
        }
        if task.state != TaskState::Ready {
            return Err(fail(Code::TaskNotReady));
        }
        let fixed = state
            .fixed
            .iter()
            .find(|fixed| fixed.fix_id == fix_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if !fixed.verification.is_some_and(|result| result.passed) {
            return Err(fail(Code::InvalidInput));
        }
        if fixed.workspace_revision != state.workspace_revision {
            return Err(fail(Code::StaleRevision));
        }
        if !state.blocked_by_unknown.is_empty() {
            return Err(fail(Code::UnknownResultBlocks));
        }
        if state.has_open_operation() || state.open_handoff().is_some() {
            return Err(fail(Code::ResourcesBusy));
        }
        if !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        if state.open_boot_check().is_some() {
            return Err(fail(Code::ResourcesBusy));
        }
        let evidence =
            last_evidence(&task, &fixed.fix_id).ok_or_else(|| fail(Code::PersistenceFailed))?;
        let named = |suffix: &str| {
            evidence
                .iter()
                .find(|item| item.name.ends_with(suffix))
                .cloned()
                .ok_or_else(|| fail(Code::PersistenceFailed))
        };
        let review_diff = named("-review.diff")?;
        let record_ref = named("-verification.json")?;
        let bytes = crate::runner::read_artifact_for_snapshot(store, &task, &record_ref.name)
            .map_err(|_| fail(Code::PersistenceFailed))?;
        let record: Value =
            serde_json::from_slice(&bytes).map_err(|_| fail(Code::PersistenceFailed))?;
        let facts = &record["facts"];
        let verified_tree = facts["verified_git_tree"]
            .as_str()
            .ok_or_else(|| fail(Code::PersistenceFailed))?;
        let TaskWorkV1::ExternalResident {
            profile,
            path_scope,
            ..
        } = &task.request.work
        else {
            return Err(fail(Code::NotFoundOrForbidden));
        };
        let review = json!({
            "schema": "kagiroi.task.review.v1", "task_id": task.task_id, "source": task.request.source,
            "work_kind": "external_resident", "fix_id": fixed.fix_id,
            "verification_id": fixed.verification_id, "workspace_revision": fixed.workspace_revision,
            "manifest_sha256": fixed.manifest_sha256, "diff_sha256": fixed.diff_sha256,
            "profile": profile, "verifier": record["verifier"],
            "review_diff": review_diff, "verification_record": record_ref,
            "object_format": facts["object_format"], "base_git_tree": facts["base_git_tree"],
            "verified_git_tree": verified_tree, "verified_tree_sha256": facts["verified_tree_sha256"],
            "changed_paths": facts["changed_paths"], "path_scope": path_scope,
            "patch_sha256": facts["patch_sha256"], "verification": facts["verification"],
            "evaluator_inputs_touched": facts["evaluator_inputs_touched"],
            "effect_class": "workspace_local_reversible",
            "authorization_mode": "explicit_local_task_scope",
            "rollback_anchor": task.request.source.commit,
            "verification_passed": true, "approval": "not_granted",
            "external_submission": "not_requested",
            "remaining_limits": ["host_diagnostic_only", "human_review_required",
                                 "owner_presence_required_for_approval"],
            "location": LOCATION, "scope": SCOPE,
            "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
        });
        match store.append(
            task_id,
            task.sequence,
            TaskEventV1::ApprovalRequested { review },
        ) {
            Ok(requested) => return Ok(requested),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// The owner settles an operation whose result is unknown, after checking
/// the real state (7.3; no presence: it lifts a block and grants nothing):
/// the outcome and effect the owner states are recorded with who and when,
/// the run's directory is reclaimed, and the candidate is unblocked once no
/// other unknown result remains. The reservation the unknown end held is
/// settled from the record by the store's ledger.
pub fn resolve_unknown(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
    outcome: OperationOutcomeV1,
    effect: OperationEffectV1,
) -> Result<TaskSnapshotV1, ResidentError> {
    if outcome == OperationOutcomeV1::Unknown || effect == OperationEffectV1::Unknown {
        return Err(fail(Code::InvalidInput));
    }
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        if entry.state != OperationStateV1::Unknown {
            return Err(fail(Code::RequestConflict));
        }
        if entry.operation == OperationKindV1::Write && effect == OperationEffectV1::Committed {
            return Err(fail(Code::InvalidInput));
        }
        let dir = store.task_dir(task_id).map_err(ResidentError::from)?;
        let reclaim =
            match std::fs::remove_dir_all(dir.join(CANDIDATE_AREA).join(run::run_id(operation_id)))
            {
                Ok(()) => ReclaimV1::Done,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => ReclaimV1::Done,
                Err(_) => ReclaimV1::Failed,
            };
        let event = TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
            operation_id: operation_id.into(),
            outcome,
            effect,
            reclaim,
            result: OperationResultV1::Resolved {
                resolved_by: "owner".into(),
                resolved_at_unix_ms: now_unix_ms(),
            },
            result_refs: Vec::new(),
        });
        match store.append(task_id, task.sequence, event) {
            Ok(resolved) => {
                let _ = crate::reservation::reconcile(store);
                return Ok(resolved);
            }
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// One step of each open handoff of a v4 Task (contract 11), as the host's
/// dispatcher drives it on every scan ([`run::advance_handoff`]).
pub fn advance_handoffs(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, ResidentError> {
    run::advance_handoff(store, task_id, now_unix_ms).map_err(ResidentError::from)
}

/// The owner aborts an open handoff (contract 11; no presence: it grants
/// nothing): `aborted` is recorded, and the dispatcher then releases the old
/// writer's role (a writer is assigned again with presence) and ends the
/// handoff.
pub fn abort_handoff(
    store: &FileTaskStore,
    task_id: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() {
            return Err(fail(Code::TaskTerminal));
        }
        let Some(open) = state.open_handoff() else {
            return Err(fail(Code::InvalidInput));
        };
        let event = TaskEventV1::ResidentHandoffProgressed(ResidentHandoffProgressedV1 {
            handoff_id: open.handoff_id.clone(),
            from_subject: open.from_subject.clone(),
            to_subject: open.to_subject.clone(),
            stage: HandoffStageV1::Aborted,
            record_ref: None,
        });
        match store.append(task_id, task.sequence, event) {
            Ok(aborted) => return Ok(aborted),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// The owner takes a review request back: the Task is Ready again.
pub fn withdraw_review(
    store: &FileTaskStore,
    task_id: &str,
) -> Result<TaskSnapshotV1, ResidentError> {
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() || task.cancel_requested || state.expired {
            return Err(fail(Code::TaskTerminal));
        }
        if task.state != TaskState::AwaitingApproval {
            return Err(fail(Code::TaskNotReady));
        }
        if !growth_fits(&task, &state, 1) {
            return Err(fail(Code::BudgetExhausted));
        }
        match store.append(task_id, task.sequence, TaskEventV1::ResidentReviewWithdrawn) {
            Ok(withdrawn) => return Ok(withdrawn),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// Ends the grants of a v4 Task's residents whose grant expiry has passed:
/// for each, its accepted, unstarted operations expire, then
/// `resident_grant_changed` (`expired`, `grant_expired`) ([`change_grant`]).
/// The record then says so, a run of such a subject stops on it, and a
/// generation change never extends a grant. `None` when none was due.
pub fn expire_grants_if_due(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, ResidentError> {
    let mut changed = None;
    for _ in 0..=MAX_RESIDENTS {
        let (task, state) = load_resident_task(store, task_id)?;
        if task.state.is_terminal() {
            break;
        }
        let Some(due) = state.residents.iter().find(|resident| {
            resident.state == ResidentStateV1::Active && resident.expires_at_unix_ms <= now_unix_ms
        }) else {
            break;
        };
        changed = Some(change_grant(
            store,
            task_id,
            &due.subject_id,
            GrantChangeV1::Expired,
            GrantChangeV1::Expired.expiry_reason(),
        )?);
    }
    Ok(changed)
}

/// Ends a v4 Task whose deadline has passed: `resident_task_expired`, then
/// its open operations are closed and it is cancelled (`close_cancelled`).
/// The deadline is never extended by a generation change. `None` when the
/// Task is not due or has ended.
pub fn expire_task_if_due(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, ResidentError> {
    let expired = expire_due(store, task_id, now_unix_ms)?;
    // Closing needs the run lock: a run that still holds it reads the expiry,
    // stops what it started and records its own end first.
    let closed = crate::runner::finalize_cancelled(store, task_id)?;
    Ok(closed.or(expired))
}

/// Records the expiry of a Task past its deadline; closing it is the caller's.
fn expire_due(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    for _ in 0..ATTEMPTS {
        let task = store.load(task_id)?;
        let (
            TaskWorkV1::ExternalResident {
                expires_at_unix_ms, ..
            },
            Some(state),
        ) = (&task.request.work, task.external.as_ref())
        else {
            return Ok(None);
        };
        if task.state.is_terminal() || now_unix_ms < *expires_at_unix_ms || state.expired {
            return Ok(None);
        }
        match store.append(task_id, task.sequence, TaskEventV1::ResidentTaskExpired) {
            Ok(expired) => return Ok(Some(expired)),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

// ---- The runner's hooks.

/// What is at the candidate area's name in a Task directory.
enum CandidateArea {
    /// A private, empty directory: what this code creates there.
    Ready(PathBuf),
    /// Anything else. It is never used or repaired: the Task is quarantined.
    Untrusted,
}

/// The candidate area of a Task directory (work unit 3 keeps the candidate
/// in it), created private (0700) in one step, so a stop at any point leaves
/// either nothing or exactly that. An entry already at its name is taken only
/// when it is what this creates: a directory, not a link, of the Task
/// directory's owner, mode 0700 and empty.
fn candidate_area(dir: &Path) -> Result<CandidateArea, TaskError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let path = dir.join(CANDIDATE_AREA);
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => crate::durable::sync(&std::fs::File::open(dir)?)?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let area = std::fs::symlink_metadata(&path)?;
    let owner = std::fs::symlink_metadata(dir)?.uid();
    if !area.is_dir()
        || area.uid() != owner
        || area.mode() & 0o7777 != 0o700
        || std::fs::read_dir(&path)?.next().is_some()
    {
        return Ok(CandidateArea::Untrusted);
    }
    Ok(CandidateArea::Ready(path))
}

/// The event that finishes an admission: the candidate area as the Task's
/// workspace, or a quarantine when something this code did not create holds
/// its name.
fn admission_end(dir: &Path) -> Result<TaskEventV1, TaskError> {
    Ok(match candidate_area(dir)? {
        CandidateArea::Ready(path) => TaskEventV1::WorkspaceCreated {
            path: path.to_string_lossy().into_owned(),
        },
        CandidateArea::Untrusted => TaskEventV1::TaskQuarantined {
            reason: UNTRUSTED_CANDIDATE_AREA.into(),
        },
    })
}

/// Admits a submitted v4 Task: `task_admitted`, its candidate area, then
/// `workspace_created` naming the area, which makes it Ready. It reserves
/// nothing and starts no process: a resident Task waiting for input holds
/// only its record. The caller holds the Task's run lock.
pub(crate) fn admit_submitted(
    store: &FileTaskStore,
    dir: &Path,
    initial: &TaskSnapshotV1,
) -> Result<TaskSnapshotV1, TaskError> {
    let mut task = initial.clone();
    for _ in 0..ATTEMPTS {
        let event = match task.state {
            TaskState::Submitted if !task.cancel_requested => TaskEventV1::TaskAdmitted,
            TaskState::Admitted if !task.cancel_requested => admission_end(dir)?,
            _ => return Ok(task),
        };
        task = match store.append(&task.task_id, task.sequence, event) {
            Ok(next) => next,
            Err(TaskError::SequenceConflict { .. }) => store.load(&task.task_id)?,
            Err(error) => return Err(error),
        };
    }
    Ok(task)
}

/// Restart recovery of a v4 Task, under the run lock recovery holds. An
/// admission that stopped half way is finished. An open operation is
/// decided once from its record: interact, leave and cancel complete; one
/// that acts on the candidate and never started is closed as cancelled
/// before it started; one recorded as started without an end is unknown and
/// blocks the candidate (7.3). A Task past its deadline expires; a recorded
/// cancellation completes. Nothing is run again, and nothing else of the
/// Task changes: it keeps waiting for its residents.
pub(crate) fn recover_resident_task(
    store: &FileTaskStore,
    id: &str,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    // No write runs while a server starts: what publications stopped half
    // way left goes first. Housekeeping only: a failure of it keeps bytes
    // (within the candidate's cap), never the Task's recovery from going on.
    let _ = candidate::remove_publication_leftovers(&store.task_dir(id)?);
    let mut changed = None;
    for _ in 0..(MAX_OPERATIONS * 4) {
        let task = store.load(id)?;
        let Some(state) = task.external.as_ref() else {
            return Ok(changed);
        };
        if task.state.is_terminal() {
            return Ok(changed);
        }
        let event = if task.state == TaskState::Admitted && !task.cancel_requested {
            admission_end(&store.task_dir(id)?)?
        } else {
            let mut next = None;
            for entry in state
                .operations
                .iter()
                .filter(|entry| entry.state.is_open())
            {
                next = recovery_event(store, &task, state, entry)?;
                if next.is_some() {
                    break;
                }
            }
            // A boot check that ran when the server stopped has no result; the
            // owner may allow another. One only allowed waits for its start.
            let interrupted = next.or_else(|| {
                let stage = state.open_boot_check()?.boot_check?.stage;
                (stage != BootCheckStageV1::Granted)
                    .then(|| stopped_boot_check(state, "server_restarted"))?
            });
            match interrupted {
                Some(event) => event,
                None => break,
            }
        };
        match store.append(id, task.sequence, event) {
            Ok(next) => changed = Some(next),
            Err(TaskError::SequenceConflict { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    if let Some(expired) = expire_due(store, id, now_unix_ms())? {
        changed = Some(expired);
    }
    if let Some(cancelled) = close_cancelled(store, id)? {
        changed = Some(cancelled);
    }
    // A grant whose expiry passed while no server ran ends here too, before
    // any listener answers (contract 10: a generation change never extends
    // it), with what its subject had accepted and not started.
    match expire_grants_if_due(store, id, now_unix_ms()) {
        Ok(Some(expired)) => changed = Some(expired),
        Ok(None) => {}
        Err(error) => {
            return Err(crate::domain::rejected(format!(
                "resident_grant_expiry_failed:{}",
                error.code.as_str()
            )));
        }
    }
    // The writes settled, what no record refers to goes (housekeeping too).
    let _ = candidate::reclaim_unreferenced(store, &store.load(id)?);
    Ok(changed)
}

/// What restart recovery records for one open operation, if anything. A run
/// recorded as started without an end is settled from its receipt, else
/// unknown ([`run::recover_started`]); an execute accepted and not started
/// is left for the dispatcher to start once, under the same operation ID,
/// unless it may not start any more (A14); a write is settled from its
/// manifest ([`candidate::settle_open_write`]); interact, leave and cancel
/// complete; anything else that acts on the candidate and never started is
/// closed as cancelled before it started.
fn recovery_event(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Result<Option<TaskEventV1>, TaskError> {
    let before_start = |reason: &str| {
        finished(
            entry,
            OperationOutcomeV1::Cancelled,
            OperationEffectV1::None,
            ReclaimV1::Done,
            closed(reason),
        )
    };
    Ok(Some(match (entry.state, entry.operation) {
        (OperationStateV1::Started, OperationKindV1::Execute) => {
            run::recover_started(store, task, entry)?
        }
        // A handoff resumes from its last recorded stage (contract 11).
        (OperationStateV1::Started, OperationKindV1::Handoff) => return Ok(None),
        // A verification that stopped without its end: its fix's
        // verification is unknown first, then the operation.
        (OperationStateV1::Started, OperationKindV1::Validate)
            if run::stopped_by_generation_end(state, entry) =>
        {
            return Ok(None);
        }
        (OperationStateV1::Started, OperationKindV1::Validate)
            if run::verification_recorded_end(task, state, entry).is_some() =>
        {
            run::verification_recorded_end(task, state, entry).ok_or_else(|| {
                TaskError::Corrupt("resident_operation_record_inconsistent".into())
            })?
        }
        (OperationStateV1::Started, OperationKindV1::Validate) => {
            match run::unfinished_verification(task, state, entry) {
                Some(event) => event,
                None => finished(
                    entry,
                    OperationOutcomeV1::Unknown,
                    OperationEffectV1::Unknown,
                    ReclaimV1::Pending,
                    closed("started_without_finish"),
                ),
            }
        }
        (OperationStateV1::Started, _) => finished(
            entry,
            OperationOutcomeV1::Unknown,
            OperationEffectV1::Unknown,
            ReclaimV1::Pending,
            closed("started_without_finish"),
        ),
        (_, operation) if operation.record_only() => record_only_step(task, state, entry)?,
        (_, OperationKindV1::Write) => candidate::settle_open_write(store, task, state, entry)?,
        (
            _,
            OperationKindV1::Execute
            | OperationKindV1::Validate
            | OperationKindV1::Consult
            | OperationKindV1::ConsultCodex
            | OperationKindV1::Handoff,
        ) => {
            let accepted = accepted_event(task, entry).ok_or_else(|| {
                TaskError::Corrupt("resident_operation_record_inconsistent".into())
            })?;
            let hold = start_hold(task, state, entry, accepted).or_else(|| {
                (now_unix_ms() >= accepted.deadline_unix_ms)
                    .then_some("deadline_passed_before_start")
            });
            match hold {
                Some(reason) => before_start(reason),
                None => return Ok(None),
            }
        }
        _ => before_start("recovered_before_start"),
    }))
}

/// Ends a v4 Task whose cancellation or expiry is recorded. Open operations
/// that have no external effect complete; one that acts on the candidate
/// and has not started is closed as cancelled before it started; then
/// `task_cancelled`. One that started keeps the Task open until its own end
/// is recorded, by its runner or by restart recovery; one whose result is
/// unknown, until the owner resolved it (7.3: an ended Task's record takes
/// no resolution, and its reservation and run directory would stay held).
pub(crate) fn close_cancelled(
    store: &FileTaskStore,
    id: &str,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    let mut changed = None;
    for _ in 0..(MAX_OPERATIONS * 4) {
        let task = store.load(id)?;
        let Some(state) = task.external.as_ref() else {
            return Ok(changed);
        };
        if task.state.is_terminal() || !task.cancel_requested || task.active_step.is_some() {
            return Ok(changed);
        }
        // A handoff stops where it is (contract 11): aborted, then closed.
        let handoff = state.operations.iter().find(|entry| {
            entry.operation == OperationKindV1::Handoff && entry.state == OperationStateV1::Started
        });
        if let Some(entry) = handoff {
            let event = match state.open_handoff() {
                Some(open) => TaskEventV1::ResidentHandoffProgressed(ResidentHandoffProgressedV1 {
                    handoff_id: open.handoff_id.clone(),
                    from_subject: open.from_subject.clone(),
                    to_subject: open.to_subject.clone(),
                    stage: HandoffStageV1::Aborted,
                    record_ref: None,
                }),
                None => finished(
                    entry,
                    OperationOutcomeV1::Cancelled,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    closed("task_ended"),
                ),
            };
            match store.append(id, task.sequence, event) {
                Ok(next) => changed = Some(next),
                Err(TaskError::SequenceConflict { .. }) => {}
                Err(error) => return Err(error),
            }
            continue;
        }
        // A boot check has no run now either (its run holds the run lock).
        if let Some(event) = stopped_boot_check(state, "task_ended") {
            match store.append(id, task.sequence, event) {
                Ok(next) => changed = Some(next),
                Err(TaskError::SequenceConflict { .. }) => {}
                Err(error) => return Err(error),
            }
            continue;
        }
        // A validate a generation end stopped has no run now (this holds the
        // run lock): it ends with the Task.
        if let Some(entry) = state.operations.iter().find(|entry| {
            entry.operation == OperationKindV1::Validate
                && entry.state == OperationStateV1::Started
                && run::stopped_by_generation_end(state, entry)
        }) {
            let event = finished(
                entry,
                OperationOutcomeV1::Cancelled,
                OperationEffectV1::None,
                ReclaimV1::Done,
                closed("task_ended"),
            );
            match store.append(id, task.sequence, event) {
                Ok(next) => changed = Some(next),
                Err(TaskError::SequenceConflict { .. }) => {}
                Err(error) => return Err(error),
            }
            continue;
        }
        if state
            .operations
            .iter()
            .any(|entry| entry.state == OperationStateV1::Started)
        {
            return Ok(changed);
        }
        let event = match state.operations.iter().find(|entry| entry.state.is_open()) {
            Some(entry) if entry.operation.record_only() => record_only_step(&task, state, entry)?,
            Some(entry) => finished(
                entry,
                OperationOutcomeV1::Cancelled,
                OperationEffectV1::None,
                ReclaimV1::Done,
                closed("task_ended"),
            ),
            None if !state.blocked_by_unknown.is_empty() => return Ok(changed),
            None => TaskEventV1::TaskCancelled,
        };
        let last = matches!(event, TaskEventV1::TaskCancelled);
        match store.append(id, task.sequence, event) {
            Ok(next) if last => return Ok(Some(next)),
            Ok(next) => changed = Some(next),
            Err(TaskError::SequenceConflict { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(changed)
}

/// Parses JSON while refusing a duplicate key at any depth (decoding straight
/// to `Value` keeps the last one silently) and any input over `max_bytes`.
/// The host's request bodies and resident operation requests both use it.
pub fn strict_json(bytes: &[u8], max_bytes: usize) -> Result<Value, ()> {
    struct Unique(Value);
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct UniqueVisitor;
            impl<'de> Visitor<'de> for UniqueVisitor {
                type Value = Unique;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("JSON without duplicate keys")
                }
                fn visit_bool<E: de::Error>(self, value: bool) -> Result<Unique, E> {
                    Ok(Unique(Value::Bool(value)))
                }
                fn visit_i64<E: de::Error>(self, value: i64) -> Result<Unique, E> {
                    Ok(Unique(value.into()))
                }
                fn visit_u64<E: de::Error>(self, value: u64) -> Result<Unique, E> {
                    Ok(Unique(value.into()))
                }
                fn visit_f64<E: de::Error>(self, value: f64) -> Result<Unique, E> {
                    serde_json::Number::from_f64(value)
                        .map(|v| Unique(Value::Number(v)))
                        .ok_or_else(|| E::custom("nonfinite number"))
                }
                fn visit_str<E: de::Error>(self, value: &str) -> Result<Unique, E> {
                    Ok(Unique(value.into()))
                }
                fn visit_string<E: de::Error>(self, value: String) -> Result<Unique, E> {
                    Ok(Unique(value.into()))
                }
                fn visit_unit<E: de::Error>(self) -> Result<Unique, E> {
                    Ok(Unique(Value::Null))
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Unique, A::Error> {
                    let mut values = Vec::new();
                    while let Some(value) = sequence.next_element::<Unique>()? {
                        values.push(value.0);
                    }
                    Ok(Unique(Value::Array(values)))
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Unique, A::Error> {
                    let mut values = serde_json::Map::new();
                    while let Some((key, value)) = map.next_entry::<String, Unique>()? {
                        if values.insert(key, value.0).is_some() {
                            return Err(de::Error::custom("duplicate key"));
                        }
                    }
                    Ok(Unique(Value::Object(values)))
                }
            }
            deserializer.deserialize_any(UniqueVisitor)
        }
    }
    if bytes.len() > max_bytes {
        return Err(());
    }
    serde_json::from_slice::<Unique>(bytes)
        .map(|value| value.0)
        .map_err(|_| ())
}

// The candidate (base commit and manifest), its reads and its writes (#447).
#[path = "resident_candidate.rs"]
pub mod candidate;
// Runs of accepted operations by the host's dispatcher (#447).
#[path = "resident_run.rs"]
pub(crate) mod run;
pub use run::boot_check::{LIMIT_MS as BOOT_CHECK_LIMIT_MS, waiting as waiting_boot_check};
pub use run::{execute_allowance, generation_hold, run_allowance};

#[cfg(test)]
#[path = "resident_tests.rs"]
pub(crate) mod tests;
