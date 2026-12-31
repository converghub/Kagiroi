//! Owner presence for owner-only entrances (SPEC-EXTERNAL-RESIDENT-V1 §8, §9;
//! Issue #445): WebAuthn passkeys that the owner's page on
//! `http://localhost:<port>` registers and asserts with user verification.
//!
//! An assertion answers one challenge this server issued (32 bytes from the
//! OS, valid 120 s, consumed by the first verification attempt whether it
//! succeeds or not) for one purpose and the exact values of one owner action
//! (`binding_sha256`). A verified assertion yields a `kagiroi.owner_presence.v1`
//! record; neither secrets nor raw assertions are kept. Reaching the loopback
//! port, a matching Host or Origin, a readable file, an environment variable,
//! an argument, a cookie, a token or a button click is never presence.
//!
//! Residual limit (contract §9): a process running as the same user can
//! rewrite this state directory, registered public keys included, and work
//! that does not go through Kagiroi (for example `git` itself) is outside
//! these entrances. What this closes is calling an owner entrance with the
//! right values.
//!
//! The host API (`apps/codex_app_server`) owns the HTTP entrances and passes
//! their bodies here; this module owns every check and the credential store.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub use crate::store::OWNER_PRESENCE_DIR;
use crate::{TaskEventV1, TaskSnapshotV1};
/// The P-256 implementation the checks use, for clients and tests that build
/// or check the same values with the same version.
pub use kagiroi_pqc;
pub use p256;

/// The record an approval (or another owner action) keeps of the check.
pub const OWNER_PRESENCE_SCHEMA: &str = "kagiroi.owner_presence.v1";
/// WebAuthn cannot use an IP address as RP ID: presence pages run on localhost.
pub const RP_ID: &str = "localhost";
/// Existing credential stores may contain ES256. New enrollments use RFC 9964.
pub const ES256: i64 = -7;
pub const ML_DSA_87: i64 = -50;
/// The contract's lifetime of a challenge; a server may only shorten it.
pub const CHALLENGE_LIFETIME: Duration = Duration::from_secs(120);
/// The largest body an owner presence endpoint reads.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Beside a Task record: the owner's later confirmation, with a passkey, of
/// an approval that was granted without one (#445 review).
pub const CONFIRMATION_FILE: &str = "owner-presence-confirmation.json";
/// The confirmation file: what it confirms, when, and the verified record.
pub const CONFIRMATION_SCHEMA: &str = "kagiroi.owner_presence.confirmation.v1";
/// Beside a Task record: a server that requires presence held this Task's
/// reflection (its approval was granted without presence), so a later server
/// that does not require it can say so (#445 review).
pub const HOLD_FILE: &str = "owner-presence-hold.json";
pub const HOLD_SCHEMA: &str = "kagiroi.owner_presence.hold.v1";

const STORE_SCHEMA: &str = "kagiroi.owner_presence.credentials.v1";
const CREDENTIALS_FILE: &str = "credentials.json";
const CHALLENGE_BYTES: usize = 32;
/// Registrations and assertions wait in separate small pools, so neither can
/// crowd out the other; expired entries leave before any refusal.
const MAX_PENDING_REGISTRATIONS: usize = 4;
const MAX_PENDING_ASSERTIONS: usize = 16;
/// The first registration's one-time code: 8 characters of an alphabet
/// without look-alikes (40 bits). Wrong codes are rate limited, not counted
/// down: one per second and 600 per hour keep 40 bits out of reach, and a
/// loopback client cannot lock the owner out (#445 review).
const BOOTSTRAP_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const BOOTSTRAP_LENGTH: usize = 8;
const BOOTSTRAP_FAILURE_SPACING: Duration = Duration::from_secs(1);
const BOOTSTRAP_FAILURE_WINDOW: Duration = Duration::from_secs(3600);
const BOOTSTRAP_FAILURES_PER_WINDOW: usize = 600;
const MAX_CONFIRMATION_BYTES: u64 = 4096;
/// The members of a `kagiroi.owner_presence.v1` record, in contract order.
const RECORD_KEYS: [&str; 8] = [
    "schema",
    "kind",
    "user_verified",
    "credential_id_sha256",
    "challenge_sha256",
    "purpose",
    "binding_sha256",
    "authenticator_attachment",
];
const MAX_CREDENTIALS: usize = 16;
const MAX_STORE_BYTES: u64 = 128 * 1024;
const MAX_CREDENTIAL_ID_BYTES: usize = 1023;
const MAX_CLIENT_DATA_BYTES: usize = 4096;
const MAX_AUTHENTICATOR_DATA_BYTES: usize = 4096;
const MAX_PUBLIC_KEY_BYTES: usize = 4096;
const MAX_SIGNATURE_BYTES: usize = kagiroi_pqc::SIGNATURE_BYTES;
const MAX_USER_HANDLE_BYTES: usize = 64;
const MAX_LABEL_CHARS: usize = 64;
const FLAG_USER_PRESENT: u8 = 0x01;
const FLAG_USER_VERIFIED: u8 = 0x04;
const FLAG_ATTESTED_CREDENTIAL: u8 = 0x40;
/// The ten resident operations of contract §6 (bindings name a subset).
const OPERATIONS: [&str; 13] = [
    "describe",
    "observe",
    "read",
    "write",
    "execute",
    "validate",
    "interact",
    "consult",
    "consult_codex",
    "report_measurement",
    "handoff",
    "cancel",
    "leave",
];

/// A refusal: an HTTP status, a stable code and a reason code. Neither ever
/// carries request content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenceError {
    pub status: u16,
    pub code: &'static str,
    pub reason: &'static str,
}

impl PresenceError {
    const fn new(status: u16, code: &'static str, reason: &'static str) -> Self {
        Self {
            status,
            code,
            reason,
        }
    }
    /// The owner action needs a verified assertion and none was given.
    pub const fn required(reason: &'static str) -> Self {
        Self::new(409, "presence_required", reason)
    }
    /// The assertion given was not verified; nothing changed.
    pub const fn invalid(reason: &'static str) -> Self {
        Self::new(409, "presence_invalid", reason)
    }
    const fn request(reason: &'static str) -> Self {
        Self::new(400, "presence_request_invalid", reason)
    }
    const fn registration(reason: &'static str) -> Self {
        Self::new(409, "presence_registration_invalid", reason)
    }
    const fn store(reason: &'static str) -> Self {
        Self::new(500, "presence_store_unavailable", reason)
    }
}

// ------------------------------------------------------------------ encoding

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// base64url without padding, the encoding WebAuthn uses for binary values.
pub fn base64url_encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = (u32::from(chunk[0]) << 16)
            | (u32::from(chunk.get(1).copied().unwrap_or(0)) << 8)
            | u32::from(chunk.get(2).copied().unwrap_or(0));
        for index in 0..=chunk.len() {
            text.push(char::from(
                ALPHABET[((group >> (18 - 6 * index)) & 63) as usize],
            ));
        }
    }
    text
}

/// Strict base64url: the URL-safe alphabet only, no padding or whitespace,
/// and the unused bits of a final partial group must be zero, so every value
/// has exactly one accepted spelling.
pub fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| -> Option<u32> {
        Some(u32::from(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        }))
    };
    let bytes = text.as_bytes();
    if bytes.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3 + 2);
    for chunk in bytes.chunks(4) {
        let mut group = 0u32;
        for (index, byte) in chunk.iter().enumerate() {
            group |= digit(*byte)? << (18 - 6 * index);
        }
        let unused = match chunk.len() {
            2 => 0xffff,
            3 => 0xff,
            _ => 0,
        };
        if group & unused != 0 {
            return None;
        }
        out.extend_from_slice(
            &[(group >> 16) as u8, (group >> 8) as u8, group as u8][..chunk.len() - 1],
        );
    }
    Some(out)
}

fn decode_bounded(text: &str, min: usize, max: usize) -> Option<Vec<u8>> {
    if text.len() > max.div_ceil(3) * 4 {
        return None;
    }
    base64url_decode(text).filter(|bytes| (min..=max).contains(&bytes.len()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn lower_hex(text: &str, lengths: &[usize]) -> bool {
    lengths.contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn prefixed_hex(text: &str, prefix: &str, length: usize) -> bool {
    text.strip_prefix(prefix)
        .is_some_and(|rest| lower_hex(rest, &[length]))
}

fn token(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':'))
}

fn display_text(text: &str, max_chars: usize) -> bool {
    let count = text.chars().count();
    (1..=max_chars).contains(&count) && text.trim() == text && !text.chars().any(char::is_control)
}

fn role(text: &str) -> bool {
    matches!(text, "writer" | "reader")
}

fn operations(list: &[String]) -> bool {
    list.len() <= OPERATIONS.len()
        && list.iter().all(|op| OPERATIONS.contains(&op.as_str()))
        && list
            .iter()
            .enumerate()
            .all(|(index, op)| !list[..index].contains(op))
}

fn os_random<const N: usize>() -> Result<[u8; N], PresenceError> {
    let mut bytes = [0u8; N];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| PresenceError::store("os_random_unavailable"))?;
    Ok(bytes)
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

// ------------------------------------------------------------------ bindings

/// What an assertion is for (contract §9). Each purpose has one binding type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresencePurpose {
    ApproveReflection,
    AdmitResident,
    AssignWriter,
    ExpandGrant,
    RunBootCheck,
    RememberConnection,
    RegisterPresenceCredential,
}

impl PresencePurpose {
    pub const ALL: [Self; 7] = [
        Self::ApproveReflection,
        Self::AdmitResident,
        Self::AssignWriter,
        Self::ExpandGrant,
        Self::RunBootCheck,
        Self::RememberConnection,
        Self::RegisterPresenceCredential,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApproveReflection => "approve_reflection",
            Self::AdmitResident => "admit_resident",
            Self::AssignWriter => "assign_writer",
            Self::ExpandGrant => "expand_grant",
            Self::RunBootCheck => "run_boot_check",
            Self::RememberConnection => "remember_connection",
            Self::RegisterPresenceCredential => "register_presence_credential",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|purpose| purpose.as_str() == text)
    }
}

/// `approve_reflection`: the four exact approval values and the Task.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApproveReflectionBinding {
    pub task_id: String,
    pub approved_sequence: u64,
    pub review_diff_sha256: String,
    pub source_commit: String,
    pub target_branch: String,
}

/// `admit_resident`: one admission request of one connection, as approved,
/// at the Task's `grant_epoch` before the admission, so its record never
/// admits again after a revoke or a leave (#445 review).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmitResidentBinding {
    pub task_id: String,
    pub grant_epoch: u64,
    pub admission_request_id: String,
    pub connection_id: String,
    pub role: String,
    pub operations: Vec<String>,
    pub expires_at_unix_ms: u64,
    /// An application made through OAuth (#448 part 2): the client the owner
    /// admits and the host its authorization code goes back to, both or
    /// neither. An invitation-flow admission has neither, and then neither
    /// is in the digest: its binding is the one it always was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_redirect_host: Option<String>,
}

/// A host a redirect URI names: a DNS name, `localhost`, or a bracketed
/// IPv6 literal.
pub(crate) fn redirect_host_valid(host: &str) -> bool {
    (1..=255).contains(&host.len())
        && host.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'[' | b']' | b':')
        })
}

/// One subject's permission on a Task: its role and the operations it may use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrantV1 {
    pub role: String,
    pub operations: Vec<String>,
}

/// `assign_writer`: the subject's permission before and after, at the Task's
/// `writer_epoch` before the change, so the record of one assignment never
/// matches a later one of the same subject (#445 review).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssignWriterBinding {
    pub task_id: String,
    pub subject_id: String,
    pub writer_epoch: u64,
    pub before: GrantV1,
    pub after: GrantV1,
}

/// `expand_grant`: the subject's permission before and after, at the Task's
/// `grant_epoch` before the change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpandGrantBinding {
    pub task_id: String,
    pub subject_id: String,
    pub grant_epoch: u64,
    pub before: GrantV1,
    pub after: GrantV1,
}

/// `run_boot_check`: the one fixed candidate whose code the owner read and
/// lets this Mac build and boot, outside the sandbox, and which run of that
/// check it is, so a record never starts a second one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBootCheckBinding {
    pub task_id: String,
    pub fix_id: String,
    pub verification_id: String,
    pub diff_sha256: String,
    pub source_commit: String,
    pub run: u32,
}

/// `remember_connection`: the connection to remember, as the owner saw it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberConnectionBinding {
    pub connection_id: String,
    pub client_id: String,
    pub display_name: String,
}

/// `register_presence_credential`: the credential to add, its ID and its
/// public key (sha256 of each), so an assertion authorizes a key, not an ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegisterCredentialBinding {
    pub credential_id_sha256: String,
    pub public_key_spki_sha256: String,
}

/// A purpose with its typed binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresenceBinding {
    ApproveReflection(ApproveReflectionBinding),
    AdmitResident(AdmitResidentBinding),
    AssignWriter(AssignWriterBinding),
    ExpandGrant(ExpandGrantBinding),
    RunBootCheck(RunBootCheckBinding),
    RememberConnection(RememberConnectionBinding),
    RegisterPresenceCredential(RegisterCredentialBinding),
}

/// The digest input: `{"purpose", "binding"}` in this fixed field order, the
/// binding's own fields in their declared order (contract §9).
#[derive(Serialize)]
struct DigestInput<'a, B: Serialize> {
    purpose: &'static str,
    binding: &'a B,
}

impl PresenceBinding {
    pub fn purpose(&self) -> PresencePurpose {
        match self {
            Self::ApproveReflection(_) => PresencePurpose::ApproveReflection,
            Self::AdmitResident(_) => PresencePurpose::AdmitResident,
            Self::AssignWriter(_) => PresencePurpose::AssignWriter,
            Self::ExpandGrant(_) => PresencePurpose::ExpandGrant,
            Self::RunBootCheck(_) => PresencePurpose::RunBootCheck,
            Self::RememberConnection(_) => PresencePurpose::RememberConnection,
            Self::RegisterPresenceCredential(_) => PresencePurpose::RegisterPresenceCredential,
        }
    }

    /// The exact bytes hashed into `binding_sha256`.
    pub fn digest_input(&self) -> Vec<u8> {
        fn encode<B: Serialize>(purpose: PresencePurpose, binding: &B) -> Vec<u8> {
            serde_json::to_vec(&DigestInput {
                purpose: purpose.as_str(),
                binding,
            })
            .expect("a typed binding always serializes")
        }
        let purpose = self.purpose();
        match self {
            Self::ApproveReflection(binding) => encode(purpose, binding),
            Self::AdmitResident(binding) => encode(purpose, binding),
            Self::AssignWriter(binding) => encode(purpose, binding),
            Self::ExpandGrant(binding) => encode(purpose, binding),
            Self::RunBootCheck(binding) => encode(purpose, binding),
            Self::RememberConnection(binding) => encode(purpose, binding),
            Self::RegisterPresenceCredential(binding) => encode(purpose, binding),
        }
    }

    /// `binding_digest = sha256(serialize {"purpose", "binding"})`.
    pub fn digest(&self) -> [u8; 32] {
        sha256(&self.digest_input())
    }

    /// The digest as a record's `binding_sha256` writes it.
    pub fn digest_hex(&self) -> String {
        hex(&self.digest())
    }

    /// The `{purpose, binding}` request a client sends for a challenge.
    pub fn request(&self) -> Value {
        serde_json::from_slice(&self.digest_input()).expect("a typed binding is JSON")
    }

    /// The typed binding of a challenge request. Unknown purposes, unknown or
    /// missing fields and malformed values are refused.
    pub fn parse(purpose: &str, binding: Value) -> Result<Self, PresenceError> {
        fn typed<B: for<'de> Deserialize<'de>>(binding: Value) -> Result<B, PresenceError> {
            serde_json::from_value(binding)
                .map_err(|_| PresenceError::request("binding_fields_invalid"))
        }
        let parsed = match PresencePurpose::parse(purpose)
            .ok_or(PresenceError::request("purpose_unknown"))?
        {
            PresencePurpose::ApproveReflection => Self::ApproveReflection(typed(binding)?),
            PresencePurpose::AdmitResident => Self::AdmitResident(typed(binding)?),
            PresencePurpose::AssignWriter => Self::AssignWriter(typed(binding)?),
            PresencePurpose::ExpandGrant => Self::ExpandGrant(typed(binding)?),
            PresencePurpose::RunBootCheck => Self::RunBootCheck(typed(binding)?),
            PresencePurpose::RememberConnection => Self::RememberConnection(typed(binding)?),
            PresencePurpose::RegisterPresenceCredential => {
                Self::RegisterPresenceCredential(typed(binding)?)
            }
        };
        if !parsed.valid() {
            return Err(PresenceError::request("binding_values_invalid"));
        }
        Ok(parsed)
    }

    fn valid(&self) -> bool {
        let task = |id: &str| prefixed_hex(id, "task-", 64);
        let grant = |grant: &GrantV1| role(&grant.role) && operations(&grant.operations);
        let change = |task_id: &str, subject_id: &str, before: &GrantV1, after: &GrantV1| {
            task(task_id)
                && prefixed_hex(subject_id, "subj-", 32)
                && grant(before)
                && grant(after)
                && before != after
        };
        match self {
            Self::ApproveReflection(b) => {
                task(&b.task_id)
                    && b.approved_sequence > 0
                    && lower_hex(&b.review_diff_sha256, &[64])
                    && lower_hex(&b.source_commit, &[40, 64])
                    && crate::runner::designated_branch_is_valid(&b.target_branch)
            }
            Self::AdmitResident(b) => {
                task(&b.task_id)
                    && token(&b.admission_request_id, 128)
                    && prefixed_hex(&b.connection_id, "conn-", 32)
                    && role(&b.role)
                    && operations(&b.operations)
                    && b.expires_at_unix_ms > 0
                    && match (&b.oauth_client_id, &b.oauth_redirect_host) {
                        (None, None) => true,
                        (Some(client), Some(host)) => {
                            token(client, 128) && redirect_host_valid(host)
                        }
                        _ => false,
                    }
            }
            Self::AssignWriter(b) => change(&b.task_id, &b.subject_id, &b.before, &b.after),
            Self::ExpandGrant(b) => change(&b.task_id, &b.subject_id, &b.before, &b.after),
            Self::RunBootCheck(b) => {
                task(&b.task_id)
                    && prefixed_hex(&b.fix_id, "fix-", 32)
                    && prefixed_hex(&b.verification_id, "ver-", 32)
                    && lower_hex(&b.diff_sha256, &[64])
                    && lower_hex(&b.source_commit, &[40, 64])
                    && b.run > 0
            }
            Self::RememberConnection(b) => {
                prefixed_hex(&b.connection_id, "conn-", 32)
                    && token(&b.client_id, 256)
                    && display_text(&b.display_name, MAX_LABEL_CHARS)
            }
            Self::RegisterPresenceCredential(b) => {
                lower_hex(&b.credential_id_sha256, &[64])
                    && lower_hex(&b.public_key_spki_sha256, &[64])
            }
        }
    }

    /// The binding of an approval: the Task and the exact four values the
    /// runtime will check. None when the values cannot be one (a missing,
    /// extra or mistyped field); such an approval then matches no assertion.
    pub fn approval(task_id: &str, approval: &Value) -> Option<Self> {
        let object = approval.as_object()?;
        if object.len() != 4 {
            return None;
        }
        let text = |key: &str| object.get(key)?.as_str().map(str::to_string);
        Some(Self::ApproveReflection(ApproveReflectionBinding {
            task_id: task_id.to_string(),
            approved_sequence: object.get("approved_sequence")?.as_u64()?,
            review_diff_sha256: text("review_diff_sha256")?,
            source_commit: text("source_commit")?,
            target_branch: text("target_branch")?,
        }))
    }
}

// ------------------------------------------------------------------ record

/// `kagiroi.owner_presence.v1` (contract §9). `authenticator_attachment` is
/// what the client reported and is informational only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OwnerPresenceRecordV1 {
    pub schema: &'static str,
    pub kind: &'static str,
    pub user_verified: bool,
    pub credential_id_sha256: String,
    pub challenge_sha256: String,
    pub purpose: &'static str,
    pub binding_sha256: String,
    pub authenticator_attachment: Option<String>,
}

impl OwnerPresenceRecordV1 {
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("the record is JSON")
    }
}

// ------------------------------------------------------------------ store

/// One registered credential: its public key only, never a secret.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredCredential {
    credential_id: String,
    credential_id_sha256: String,
    public_key_spki: String,
    algorithm: i64,
    sign_count: u32,
    created_at_unix_ms: u64,
    label: String,
}

impl StoredCredential {
    fn raw_id(&self) -> Option<Vec<u8>> {
        decode_bounded(&self.credential_id, 1, MAX_CREDENTIAL_ID_BYTES)
    }

    fn verifying_key(&self) -> Option<CredentialKey> {
        let spki = decode_bounded(&self.public_key_spki, 1, MAX_PUBLIC_KEY_BYTES)?;
        public_key(self.algorithm, &spki)
    }

    fn summary(&self) -> Value {
        json!({"credential_id_sha256": self.credential_id_sha256, "label": self.label,
               "sign_count": self.sign_count, "created_at_unix_ms": self.created_at_unix_ms,
               "algorithm": self.algorithm})
    }

    fn descriptor(&self) -> Value {
        json!({"type": "public-key", "id": self.credential_id})
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialFile {
    #[serde(default)]
    pq_required: bool,
    schema: String,
    credentials: Vec<StoredCredential>,
}

impl CredentialFile {
    fn valid(&self) -> bool {
        self.schema == STORE_SCHEMA
            && self.credentials.len()
                <= MAX_CREDENTIALS
                    + usize::from(
                        self.credentials.iter().any(|key| key.algorithm == ES256)
                            && self
                                .credentials
                                .iter()
                                .any(|key| key.algorithm == ML_DSA_87),
                    )
            && (!self.pq_required
                || self
                    .credentials
                    .iter()
                    .any(|key| key.algorithm == ML_DSA_87))
            && self
                .credentials
                .iter()
                .enumerate()
                .all(|(index, credential)| {
                    credential.raw_id().is_some_and(|id| {
                        hex(&sha256(&id)) == credential.credential_id_sha256
                            && base64url_encode(&id) == credential.credential_id
                    }) && credential.verifying_key().is_some()
                        && display_text(&credential.label, MAX_LABEL_CHARS)
                        && !self.credentials[..index]
                            .iter()
                            .any(|other| other.credential_id == credential.credential_id)
                })
    }
}

enum CredentialKey {
    Legacy(p256::ecdsa::VerifyingKey),
    MlDsa(kagiroi_pqc::VerifyingKey),
}

fn public_key(algorithm: i64, spki: &[u8]) -> Option<CredentialKey> {
    match algorithm {
        ES256 => {
            use p256::pkcs8::DecodePublicKey;
            p256::PublicKey::from_public_key_der(spki)
                .ok()
                .map(|key| CredentialKey::Legacy(p256::ecdsa::VerifyingKey::from(&key)))
        }
        ML_DSA_87 => {
            use kagiroi_pqc::pkcs8::DecodePublicKey;
            kagiroi_pqc::VerifyingKey::from_public_key_der(spki)
                .ok()
                .map(CredentialKey::MlDsa)
        }
        _ => None,
    }
}

// WebAuthn requires CTAP2 canonical CBOR with no optional COSE_Key parameters.
// RFC 9964: {1: 7 (AKP), 3: -50 (ML-DSA-87), -1: bstr(2592)}.
const ML_DSA_87_COSE_HEADER: &[u8] = &[0xa3, 1, 7, 3, 0x38, 49, 0x20, 0x59, 0x0a, 0x20];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChallengeUse {
    Register,
    Assert {
        purpose: PresencePurpose,
        binding: [u8; 32],
    },
}

#[derive(Clone, Copy, Debug)]
struct Pending {
    challenge: [u8; CHALLENGE_BYTES],
    used_for: ChallengeUse,
    /// The monotonic clock stops while the Mac sleeps and the wall clock can
    /// be set back: an age past the lifetime on either ends the challenge.
    issued: Instant,
    issued_wall: SystemTime,
}

impl Pending {
    fn expired(&self, lifetime: Duration) -> bool {
        self.issued.elapsed() >= lifetime
            || SystemTime::now()
                .duration_since(self.issued_wall)
                .map_or(true, |age| age >= lifetime)
    }
}

/// The first registration's one-time code (#445 review). The server prints
/// it once on its standard error at start; it is never answered over HTTP,
/// logged or recorded, and `Debug` never shows it.
enum Bootstrap {
    /// No code was issued in this server generation.
    NotIssued,
    /// Issued; `failures` are the times of wrong codes in the last hour.
    Active {
        code: String,
        failures: VecDeque<Instant>,
    },
    /// The first passkey was registered with it.
    Used,
}

impl fmt::Debug for Bootstrap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotIssued => formatter.write_str("NotIssued"),
            Self::Active { failures, .. } => formatter
                .debug_struct("Active")
                .field("code", &"<redacted>")
                .field("failures", &failures.len())
                .finish(),
            Self::Used => formatter.write_str("Used"),
        }
    }
}

/// Equal without an early exit at the first differing byte.
fn same_code(given: &str, code: &str) -> bool {
    given.len() == code.len()
        && given
            .bytes()
            .zip(code.bytes())
            .fold(0u8, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// An assertion whose challenge has been taken (consumed) and is now checked.
struct Attempt {
    envelope: Value,
    pending: Option<Pending>,
}

/// `clientDataJSON` (WebAuthn §5.8.1). Members it does not name are ignored,
/// as the specification asks (Chrome adds one); a named member given twice
/// is refused by the typed reader.
#[derive(Deserialize)]
struct ClientData {
    #[serde(rename = "type")]
    kind: String,
    challenge: String,
    origin: String,
    #[serde(rename = "crossOrigin", default)]
    cross_origin: Option<bool>,
    #[serde(rename = "topOrigin", default)]
    top_origin: Option<Value>,
}

/// The assertion a client sends beside an owner action.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssertionEnvelope {
    challenge: String,
    credential_id: String,
    client_data_json: String,
    authenticator_data: String,
    signature: String,
    #[serde(default)]
    user_handle: Option<String>,
    #[serde(default)]
    authenticator_attachment: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistrationCredential {
    id: String,
    client_data_json: String,
    authenticator_data: String,
    public_key_spki: String,
    public_key_algorithm: i64,
    #[serde(default)]
    authenticator_attachment: Option<String>,
}

/// A registration; its optional `owner_presence` assertion is taken out of
/// the body before this is parsed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterRequest {
    challenge: String,
    credential: RegistrationCredential,
    label: String,
    /// The first registration's one-time code; absent for any later one.
    #[serde(default)]
    bootstrap_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsRequest {
    #[serde(default)]
    bootstrap_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeRequest {
    purpose: String,
    binding: Value,
}

fn attachment(value: Option<String>) -> Result<Option<String>, &'static str> {
    match value.as_deref() {
        None => Ok(None),
        Some("platform" | "cross-platform") => Ok(value),
        Some(_) => Err("authenticator_attachment_invalid"),
    }
}

/// Owner presence state of one server: the credential store under the host
/// state directory and the challenges of this server generation (memory).
pub struct OwnerPresence {
    directory: PathBuf,
    origin: String,
    required_for_all_approvals: bool,
    lifetime: Duration,
    challenges: Mutex<Vec<Pending>>,
    /// Serializes every read-modify-write of the credential file.
    credentials: Mutex<()>,
    bootstrap: Mutex<Bootstrap>,
    /// Why no passkey may be registered now, when the server found a reason
    /// at start (another process holds `[::1]:<port>`).
    registration_closed: Mutex<Option<&'static str>>,
}

impl OwnerPresence {
    /// The presence state of the server whose state directory is `state_dir`
    /// and that listens on loopback `port`; its pages use
    /// `http://localhost:<port>`.
    pub fn new(state_dir: &Path, port: u16) -> Self {
        Self {
            directory: state_dir.join(OWNER_PRESENCE_DIR),
            origin: format!("http://{RP_ID}:{port}"),
            required_for_all_approvals: false,
            lifetime: CHALLENGE_LIFETIME,
            challenges: Mutex::new(Vec::new()),
            credentials: Mutex::new(()),
            bootstrap: Mutex::new(Bootstrap::NotIssued),
            registration_closed: Mutex::new(None),
        }
    }

    /// Every approval must carry a verified assertion.
    pub fn with_required_for_all_approvals(mut self, required: bool) -> Self {
        self.required_for_all_approvals = required;
        self
    }

    /// A shorter challenge lifetime (tests). Never longer than the contract's.
    pub fn with_challenge_lifetime(mut self, lifetime: Duration) -> Self {
        self.lifetime = lifetime.min(CHALLENGE_LIFETIME);
        self
    }

    pub fn required_for_all_approvals(&self) -> bool {
        self.required_for_all_approvals
    }

    /// The only origin presence ceremonies are accepted from.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    fn lock_credentials(&self) -> MutexGuard<'_, ()> {
        self.credentials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_challenges(&self) -> MutexGuard<'_, Vec<Pending>> {
        self.challenges
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_bootstrap(&self) -> MutexGuard<'_, Bootstrap> {
        self.bootstrap
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn closed_reason(&self) -> Option<&'static str> {
        *self
            .registration_closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a passkey is registered (an unreadable store is an error).
    pub fn has_credentials(&self) -> Result<bool, PresenceError> {
        let _guard = self.lock_credentials();
        Ok(!self
            .read_store()?
            .unwrap_or_default()
            .credentials
            .is_empty())
    }

    /// Closes registration for this server generation with `reason`, e.g.
    /// when another process holds the IPv6 loopback name of this port.
    pub fn close_registration(&self, reason: &'static str) {
        *self
            .registration_closed
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason);
    }

    /// The first registration's one-time code. Issued once per server
    /// generation and only while no passkey is registered and registration is
    /// open; the server shows it on its standard error when that is a
    /// terminal, for the owner, who reads it from the terminal that started
    /// it (never in a log, a record or an HTTP answer).
    pub fn issue_bootstrap_code(&self) -> Result<Option<String>, PresenceError> {
        if self.has_credentials()? || self.closed_reason().is_some() {
            return Ok(None);
        }
        let mut state = self.lock_bootstrap();
        if !matches!(*state, Bootstrap::NotIssued) {
            return Ok(None);
        }
        let code: String = os_random::<BOOTSTRAP_LENGTH>()?
            .iter()
            .map(|byte| char::from(BOOTSTRAP_ALPHABET[usize::from(byte % 32)]))
            .collect();
        *state = Bootstrap::Active {
            code: code.clone(),
            failures: VecDeque::new(),
        };
        Ok(Some(code))
    }

    /// Checks a first-registration code. Wrong codes are rate limited: within
    /// a second of the last wrong one, or after 600 in the last hour, no code
    /// is compared (429). A missing code is no attempt.
    fn check_bootstrap(&self, given: Option<&str>) -> Result<(), PresenceError> {
        let limited = |reason| PresenceError::new(429, "presence_bootstrap_rate_limited", reason);
        let mut state = self.lock_bootstrap();
        let Bootstrap::Active { code, failures } = &mut *state else {
            return Err(PresenceError::new(
                409,
                "presence_bootstrap_unavailable",
                "bootstrap_code_not_issued_in_this_server_start",
            ));
        };
        let Some(given) = given else {
            return Err(PresenceError::new(
                409,
                "presence_bootstrap_required",
                "bootstrap_code_required",
            ));
        };
        let now = Instant::now();
        while failures
            .front()
            .is_some_and(|at| now.duration_since(*at) >= BOOTSTRAP_FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        if failures
            .back()
            .is_some_and(|at| now.duration_since(*at) < BOOTSTRAP_FAILURE_SPACING)
        {
            return Err(limited("bootstrap_attempt_within_one_second"));
        }
        if failures.len() >= BOOTSTRAP_FAILURES_PER_WINDOW {
            return Err(limited("bootstrap_attempts_per_hour_reached"));
        }
        if same_code(given, code) {
            return Ok(());
        }
        failures.push_back(now);
        Err(PresenceError::new(
            409,
            "presence_bootstrap_invalid",
            "bootstrap_code_mismatch",
        ))
    }

    /// Whether `credential_id_sha256` names a registered credential (an
    /// unreadable store is an error).
    pub fn registered(&self, credential_id_sha256: &str) -> Result<bool, PresenceError> {
        let _guard = self.lock_credentials();
        Ok(self
            .read_store()?
            .unwrap_or_default()
            .credentials
            .iter()
            .any(|credential| credential.credential_id_sha256 == credential_id_sha256))
    }

    // -------------------------------------------------------------- answers

    /// `GET /owner/presence`: hashed credential IDs, labels and counts, and
    /// whether the first registration is still open.
    pub fn status(&self) -> Value {
        let read = {
            let _guard = self.lock_credentials();
            self.read_store()
        };
        let (store, credentials, empty) = match read {
            Ok(file) => {
                let file = file.unwrap_or_default();
                let empty = file.credentials.is_empty();
                (
                    json!({"available": true}),
                    file.credentials
                        .iter()
                        .map(StoredCredential::summary)
                        .collect(),
                    empty,
                )
            }
            // An unreadable store is never an empty one: registration stays closed.
            Err(error) => (
                json!({"available": false, "reason": error.reason}),
                Vec::new(),
                false,
            ),
        };
        // Whether a first-registration code is pending is not said: the
        // owner's screen needs only whether the first registration is open.
        let closed = self.closed_reason();
        let open = empty && closed.is_none();
        json!({
            "ok": true, "schema": "kagiroi.owner_presence.status.v1", "method": "webauthn",
            "rp_id": RP_ID, "origin": self.origin, "user_verification": "required",
            "algorithms": [ML_DSA_87], "attestation": "none",
            "required_for_all_approvals": self.required_for_all_approvals,
            "store": store, "initial_registration_open": open, "credentials": credentials,
            "registration_closed": closed,
            "challenge_lifetime_ms": self.lifetime.as_millis() as u64,
            "purposes": PresencePurpose::ALL.map(PresencePurpose::as_str),
            "not_presence": "loopback reachability, Host/Origin, readable files, environment, arguments, cookies, tokens and button clicks",
            "residual_limit": "a process running as the same user can rewrite this state directory (registered public keys included); work outside Kagiroi such as direct git is outside these entrances",
            "acceptance_eligible": false, "release_proof": false,
        })
    }

    /// The short form `/context` shows.
    pub fn summary(&self) -> Value {
        let status = self.status();
        json!({
            "method": "webauthn", "rp_id": RP_ID, "origin": self.origin,
            "required_for_all_approvals": self.required_for_all_approvals,
            "store_available": status["store"]["available"],
            "registered_credentials": status["credentials"].as_array().map_or(0, Vec::len),
            "initial_registration_open": status["initial_registration_open"],
            "registration_closed": status["registration_closed"],
        })
    }

    /// `POST /owner/presence/register/options`: a registration challenge and
    /// the creation options the page passes to the browser. While no passkey
    /// is registered the body is `{"bootstrap_code"}` (the server's one-time
    /// code); afterwards it is `{}` and the registration itself needs an
    /// assertion of a registered passkey.
    pub fn registration_options(&self, body: &Value) -> Result<Value, PresenceError> {
        let request: OptionsRequest = serde_json::from_value(body.clone())
            .map_err(|_| PresenceError::request("registration_options_invalid"))?;
        if let Some(reason) = self.closed_reason() {
            return Err(PresenceError::new(
                409,
                "presence_registration_closed",
                reason,
            ));
        }
        let credentials = {
            let _guard = self.lock_credentials();
            self.read_store()?.unwrap_or_default().credentials
        };
        if credentials.is_empty() {
            self.check_bootstrap(request.bootstrap_code.as_deref())?;
        } else if request.bootstrap_code.is_some() {
            return Err(PresenceError::request("bootstrap_code_not_expected"));
        }
        let challenge = self.issue(ChallengeUse::Register)?;
        let user = os_random::<16>()?;
        Ok(json!({
            "ok": true, "challenge": base64url_encode(&challenge),
            "rp": {"id": RP_ID, "name": "Kagiroi"},
            "user": {"id": base64url_encode(&user), "name": "kagiroi-owner", "display_name": "Kagiroi owner"},
            "pub_key_cred_params": [{"type": "public-key", "alg": ML_DSA_87}],
            "authenticator_selection": {"user_verification": "required", "resident_key": "preferred"},
            "attestation": "none", "timeout_ms": self.lifetime.as_millis() as u64,
            "exclude_credentials": credentials.iter().map(StoredCredential::descriptor).collect::<Vec<_>>(),
            "requires_owner_presence": !credentials.is_empty(), "origin": self.origin,
        }))
    }

    /// `POST /owner/presence/challenge` with `{purpose, binding}`: a one-time
    /// challenge bound to that purpose and the digest of that binding.
    pub fn challenge(&self, body: Value) -> Result<Value, PresenceError> {
        let request: ChallengeRequest = serde_json::from_value(body)
            .map_err(|_| PresenceError::request("challenge_request_invalid"))?;
        let binding = PresenceBinding::parse(&request.purpose, request.binding)?;
        let credentials: Vec<_> = {
            let _guard = self.lock_credentials();
            let file = self.read_store()?.unwrap_or_default();
            file.credentials
                .into_iter()
                .filter(|credential| !file.pq_required || credential.algorithm == ML_DSA_87)
                .collect()
        };
        if credentials.is_empty() {
            return Err(PresenceError::new(
                409,
                "presence_not_registered",
                "no_credential_registered",
            ));
        }
        let digest = binding.digest();
        let challenge = self.issue(ChallengeUse::Assert {
            purpose: binding.purpose(),
            binding: digest,
        })?;
        Ok(json!({
            "ok": true, "challenge": base64url_encode(&challenge), "rp_id": RP_ID,
            "allow_credentials": credentials.iter().map(StoredCredential::descriptor).collect::<Vec<_>>(),
            "timeout_ms": self.lifetime.as_millis() as u64, "user_verification": "required",
            "purpose": binding.purpose().as_str(), "binding_sha256": hex(&digest),
        }))
    }

    /// `POST /owner/presence/register`. The first credential needs the
    /// server's one-time bootstrap code and is accepted only while none is
    /// registered; any further one needs an assertion of a registered
    /// credential for `register_presence_credential` and the new credential's
    /// ID and public key digests.
    pub fn register(&self, mut body: Value) -> Result<Value, PresenceError> {
        // Every named challenge is consumed before anything else is checked.
        let registration = self.take_named(body.get("challenge"));
        let attempt = body
            .as_object_mut()
            .and_then(|object| object.remove("owner_presence"))
            .filter(|envelope| !envelope.is_null())
            .map(|envelope| self.begin(&envelope));
        let request: RegisterRequest = serde_json::from_value(body)
            .map_err(|_| PresenceError::request("registration_request_invalid"))?;
        if let Some(reason) = self.closed_reason() {
            return Err(PresenceError::new(
                409,
                "presence_registration_closed",
                reason,
            ));
        }
        match registration {
            None => return Err(PresenceError::registration("challenge_unknown_or_used")),
            Some(pending) if pending.expired(self.lifetime) => {
                return Err(PresenceError::registration("challenge_expired"));
            }
            Some(pending) if pending.used_for != ChallengeUse::Register => {
                return Err(PresenceError::registration("challenge_purpose_mismatch"));
            }
            Some(_) => {}
        }
        let challenge = decode_bounded(&request.challenge, CHALLENGE_BYTES, CHALLENGE_BYTES)
            .ok_or(PresenceError::registration("challenge_invalid"))?;
        if !display_text(&request.label, MAX_LABEL_CHARS) {
            return Err(PresenceError::request("label_invalid"));
        }
        let credential = request.credential;
        let id = decode_bounded(&credential.id, 1, MAX_CREDENTIAL_ID_BYTES)
            .ok_or(PresenceError::registration("credential_id_invalid"))?;
        if credential.public_key_algorithm != ML_DSA_87 {
            return Err(PresenceError::registration(
                "public_key_algorithm_unsupported",
            ));
        }
        let spki = decode_bounded(&credential.public_key_spki, 1, MAX_PUBLIC_KEY_BYTES)
            .ok_or(PresenceError::registration("public_key_invalid"))?;
        let client_data = decode_bounded(&credential.client_data_json, 1, MAX_CLIENT_DATA_BYTES)
            .ok_or(PresenceError::registration("client_data_invalid"))?;
        self.client_data("webauthn.create", &client_data, &challenge)
            .map_err(PresenceError::registration)?;
        let authenticator_data = decode_bounded(
            &credential.authenticator_data,
            37,
            MAX_AUTHENTICATOR_DATA_BYTES,
        )
        .ok_or(PresenceError::registration("authenticator_data_invalid"))?;
        let sign_count = authenticator(&authenticator_data).map_err(PresenceError::registration)?;
        if authenticator_data[32] & FLAG_ATTESTED_CREDENTIAL == 0 {
            return Err(PresenceError::registration(
                "attested_credential_data_missing",
            ));
        }
        // aaguid (16) | credentialIdLength (2) | credentialId | public key (COSE).
        let length = authenticator_data
            .get(53..55)
            .map(|bytes| usize::from(u16::from_be_bytes([bytes[0], bytes[1]])))
            .ok_or(PresenceError::registration(
                "attested_credential_data_invalid",
            ))?;
        if authenticator_data.get(55..55 + length) != Some(id.as_slice())
            || authenticator_data.len() <= 55 + length
        {
            return Err(PresenceError::registration(
                "attested_credential_id_mismatch",
            ));
        }
        let Some(CredentialKey::MlDsa(key)) = public_key(ML_DSA_87, &spki) else {
            return Err(PresenceError::registration("public_key_invalid"));
        };
        let raw_key = key.encode();
        let Some(extensions) = authenticator_data[55 + length..]
            .strip_prefix(ML_DSA_87_COSE_HEADER)
            .and_then(|bytes| bytes.strip_prefix(raw_key.as_slice()))
        else {
            return Err(PresenceError::registration(
                "attested_credential_key_mismatch",
            ));
        };
        if (authenticator_data[32] & 0x80 != 0) == extensions.is_empty() {
            return Err(PresenceError::registration(
                "attested_credential_extensions_invalid",
            ));
        }
        let reported =
            attachment(credential.authenticator_attachment).map_err(PresenceError::registration)?;
        let id_sha256 = hex(&sha256(&id));
        let _guard = self.lock_credentials();
        let mut file = self.read_store()?.unwrap_or_else(|| CredentialFile {
            schema: STORE_SCHEMA.into(),
            pq_required: false,
            credentials: Vec::new(),
        });
        let before = (file.pq_required, file.credentials.clone());
        let first = file.credentials.is_empty();
        let record = match attempt {
            Some(_) if first => {
                return Err(PresenceError::invalid("no_registered_credential_to_verify"));
            }
            None if first => {
                self.check_bootstrap(request.bootstrap_code.as_deref())?;
                None
            }
            _ if request.bootstrap_code.is_some() => {
                return Err(PresenceError::request("bootstrap_code_not_expected"));
            }
            None => {
                return Err(PresenceError::required(
                    "registered_credential_presence_required",
                ));
            }
            Some(attempt) => {
                let binding =
                    PresenceBinding::RegisterPresenceCredential(RegisterCredentialBinding {
                        credential_id_sha256: id_sha256.clone(),
                        public_key_spki_sha256: hex(&sha256(&spki)),
                    });
                Some(self.finish(attempt, Some(&binding), &mut file)?)
            }
        };
        let refusal = if file
            .credentials
            .iter()
            .any(|known| known.credential_id_sha256 == id_sha256)
        {
            Some(PresenceError::new(
                409,
                "presence_credential_exists",
                "credential_already_registered",
            ))
        } else if file.credentials.len() >= MAX_CREDENTIALS
            && file
                .credentials
                .iter()
                .any(|key| key.algorithm == ML_DSA_87)
        {
            Some(PresenceError::new(
                409,
                "presence_credential_limit",
                "credential_limit_reached",
            ))
        } else {
            None
        };
        if let Some(refusal) = refusal {
            // A verified assertion moved its credential's counter: keep it.
            if file.pq_required != before.0 || file.credentials != before.1 {
                self.write_store(&file)?;
            }
            return Err(refusal);
        }
        let stored = StoredCredential {
            credential_id: base64url_encode(&id),
            credential_id_sha256: id_sha256,
            public_key_spki: base64url_encode(&spki),
            algorithm: ML_DSA_87,
            sign_count,
            created_at_unix_ms: now_unix_ms(),
            label: request.label,
        };
        let summary = stored.summary();
        file.credentials.push(stored);
        self.write_store(&file)?;
        if first {
            *self.lock_bootstrap() = Bootstrap::Used;
        }
        Ok(json!({
            "ok": true, "registered": summary, "credentials": file.credentials.len(),
            "authenticator_attachment": reported,
            "owner_presence": record.map(|record| record.to_value()),
        }))
    }

    /// Verifies an assertion for `expected` (purpose and binding) and returns
    /// its record. `expected` is None when the owner action's values cannot
    /// form a binding: the attempt then fails, its challenge consumed.
    pub fn verify(
        &self,
        envelope: &Value,
        expected: Option<&PresenceBinding>,
    ) -> Result<OwnerPresenceRecordV1, PresenceError> {
        let attempt = self.begin(envelope);
        let _guard = self.lock_credentials();
        let mut file = self.read_store()?.unwrap_or_default();
        let before = (file.pq_required, file.credentials.clone());
        let record = self.finish(attempt, expected, &mut file)?;
        if file.pq_required != before.0 || file.credentials != before.1 {
            self.write_store(&file)?;
        }
        Ok(record)
    }

    // -------------------------------------------------------------- checks

    fn issue(&self, used_for: ChallengeUse) -> Result<[u8; CHALLENGE_BYTES], PresenceError> {
        let challenge = os_random::<CHALLENGE_BYTES>()?;
        let registration = matches!(used_for, ChallengeUse::Register);
        let (limit, reason) = if registration {
            (MAX_PENDING_REGISTRATIONS, "too_many_pending_registrations")
        } else {
            (MAX_PENDING_ASSERTIONS, "too_many_pending_assertions")
        };
        let mut pending = self.lock_challenges();
        pending.retain(|entry| !entry.expired(self.lifetime));
        let held = pending
            .iter()
            .filter(|entry| matches!(entry.used_for, ChallengeUse::Register) == registration)
            .count();
        if held >= limit {
            return Err(PresenceError::new(503, "presence_challenges_busy", reason));
        }
        pending.push(Pending {
            challenge,
            used_for,
            issued: Instant::now(),
            issued_wall: SystemTime::now(),
        });
        Ok(challenge)
    }

    /// Removes the challenge a request names, if it is pending: whatever the
    /// outcome of the check that follows, it cannot be answered again.
    fn take_named(&self, named: Option<&Value>) -> Option<Pending> {
        let challenge = named
            .and_then(Value::as_str)
            .and_then(|text| decode_bounded(text, CHALLENGE_BYTES, CHALLENGE_BYTES))?;
        let mut pending = self.lock_challenges();
        let index = pending
            .iter()
            .position(|entry| entry.challenge.as_slice() == challenge.as_slice())?;
        Some(pending.swap_remove(index))
    }

    fn begin(&self, envelope: &Value) -> Attempt {
        Attempt {
            pending: self.take_named(envelope.get("challenge")),
            envelope: envelope.clone(),
        }
    }

    /// The checks of contract §9 on a consumed challenge, against the
    /// credentials in `file`; the asserting credential's sign count is
    /// updated in `file` (the caller persists it).
    fn finish(
        &self,
        attempt: Attempt,
        expected: Option<&PresenceBinding>,
        file: &mut CredentialFile,
    ) -> Result<OwnerPresenceRecordV1, PresenceError> {
        let envelope: AssertionEnvelope = serde_json::from_value(attempt.envelope)
            .map_err(|_| PresenceError::invalid("assertion_envelope_invalid"))?;
        let pending = attempt
            .pending
            .filter(|pending| envelope.challenge == base64url_encode(&pending.challenge))
            .ok_or(PresenceError::invalid("challenge_unknown_or_used"))?;
        if pending.expired(self.lifetime) {
            return Err(PresenceError::invalid("challenge_expired"));
        }
        let ChallengeUse::Assert { purpose, binding } = pending.used_for else {
            return Err(PresenceError::invalid("challenge_purpose_mismatch"));
        };
        let expected = expected.ok_or(PresenceError::invalid("binding_mismatch"))?;
        if expected.purpose() != purpose {
            return Err(PresenceError::invalid("purpose_mismatch"));
        }
        if expected.digest() != binding {
            return Err(PresenceError::invalid("binding_mismatch"));
        }
        let invalid = PresenceError::invalid;
        let id = decode_bounded(&envelope.credential_id, 1, MAX_CREDENTIAL_ID_BYTES)
            .ok_or(invalid("credential_id_invalid"))?;
        let client_data = decode_bounded(&envelope.client_data_json, 1, MAX_CLIENT_DATA_BYTES)
            .ok_or(invalid("client_data_invalid"))?;
        let authenticator_data = decode_bounded(
            &envelope.authenticator_data,
            37,
            MAX_AUTHENTICATOR_DATA_BYTES,
        )
        .ok_or(invalid("authenticator_data_invalid"))?;
        let signature = decode_bounded(&envelope.signature, 8, MAX_SIGNATURE_BYTES)
            .ok_or(invalid("signature_invalid"))?;
        if let Some(handle) = &envelope.user_handle {
            decode_bounded(handle, 1, MAX_USER_HANDLE_BYTES)
                .ok_or(invalid("user_handle_invalid"))?;
        }
        let reported = attachment(envelope.authenticator_attachment).map_err(invalid)?;
        self.client_data("webauthn.get", &client_data, &pending.challenge)
            .map_err(invalid)?;
        let sign_count = authenticator(&authenticator_data).map_err(invalid)?;
        let credential = file
            .credentials
            .iter_mut()
            .find(|known| known.raw_id().as_deref() == Some(id.as_slice()))
            .ok_or(invalid("credential_unknown"))?;
        let key = credential
            .verifying_key()
            .ok_or(PresenceError::store("credential_public_key_unreadable"))?;
        let signed = [authenticator_data.as_slice(), &sha256(&client_data)].concat();
        match key {
            CredentialKey::MlDsa(key) => {
                use kagiroi_pqc::Verifier;
                let sig = kagiroi_pqc::Signature::try_from(signature.as_slice())
                    .map_err(|_| invalid("signature_invalid"))?;
                key.verify(&signed, &sig)
                    .map_err(|_| invalid("signature_invalid"))?;
            }
            CredentialKey::Legacy(key) => {
                use p256::ecdsa::signature::Verifier;
                if file.pq_required {
                    return Err(invalid("legacy_credential_retired"));
                }
                let sig = p256::ecdsa::Signature::from_der(&signature)
                    .map_err(|_| invalid("signature_invalid"))?;
                key.verify(&signed, &sig)
                    .map_err(|_| invalid("signature_invalid"))?;
            }
        }
        if (credential.sign_count != 0 || sign_count != 0) && sign_count <= credential.sign_count {
            return Err(invalid("sign_count_not_increasing"));
        }
        credential.sign_count = sign_count;
        file.pq_required |= credential.algorithm == ML_DSA_87;
        Ok(OwnerPresenceRecordV1 {
            schema: OWNER_PRESENCE_SCHEMA,
            kind: "webauthn",
            user_verified: true,
            credential_id_sha256: credential.credential_id_sha256.clone(),
            challenge_sha256: hex(&sha256(&pending.challenge)),
            purpose: purpose.as_str(),
            binding_sha256: hex(&binding),
            authenticator_attachment: reported,
        })
    }

    /// `clientDataJSON` as the browser wrote it: the ceremony type, the
    /// issued challenge and exactly this server's localhost origin, never a
    /// cross-origin frame.
    fn client_data(&self, kind: &str, bytes: &[u8], challenge: &[u8]) -> Result<(), &'static str> {
        let data: ClientData = serde_json::from_slice(bytes).map_err(|_| "client_data_invalid")?;
        if data.kind != kind {
            return Err("client_data_type_mismatch");
        }
        let echoed = base64url_decode(&data.challenge).ok_or("client_data_challenge_invalid")?;
        if echoed != challenge {
            return Err("client_data_challenge_mismatch");
        }
        if data.origin != self.origin {
            return Err("client_data_origin_mismatch");
        }
        if data.cross_origin == Some(true) || data.top_origin.is_some() {
            return Err("client_data_cross_origin");
        }
        Ok(())
    }

    // -------------------------------------------------------------- files

    /// The credential file, None when there is none yet. Private (0700
    /// directory, 0600 single-link regular file of this user), bounded and
    /// strictly parsed; anything else is an unavailable store, never an
    /// empty one.
    fn read_store(&self) -> Result<Option<CredentialFile>, PresenceError> {
        match fs::symlink_metadata(&self.directory) {
            Ok(metadata) if private(&metadata, true) => {}
            Ok(_) => return Err(PresenceError::store("credential_directory_unsafe")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(PresenceError::store("credential_directory_unreadable")),
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(self.directory.join(CREDENTIALS_FILE))
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(PresenceError::store("credential_file_unreadable")),
        };
        let metadata = file
            .metadata()
            .map_err(|_| PresenceError::store("credential_file_unreadable"))?;
        if !private(&metadata, false) || metadata.len() > MAX_STORE_BYTES {
            return Err(PresenceError::store("credential_file_unsafe"));
        }
        let mut bytes = Vec::new();
        file.take(MAX_STORE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PresenceError::store("credential_file_unreadable"))?;
        // Typed and closed: an unknown member or one named twice is refused.
        let parsed: CredentialFile = serde_json::from_slice(&bytes)
            .ok()
            .filter(CredentialFile::valid)
            .ok_or(PresenceError::store("credential_file_invalid"))?;
        Ok(Some(parsed))
    }

    /// Atomic replace: a new private file, synced, renamed over the old one,
    /// then the directory synced.
    fn write_store(&self, file: &CredentialFile) -> Result<(), PresenceError> {
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|_| PresenceError::store("credential_file_encode"))?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err(PresenceError::store("credential_file_too_large"));
        }
        match fs::DirBuilder::new().mode(0o700).create(&self.directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(PresenceError::store("credential_directory_create")),
        }
        let metadata = fs::symlink_metadata(&self.directory)
            .map_err(|_| PresenceError::store("credential_directory_unreadable"))?;
        if !private(&metadata, true) {
            return Err(PresenceError::store("credential_directory_unsafe"));
        }
        let temporary = self.directory.join(format!(
            "{CREDENTIALS_FILE}.{}.{}.tmp",
            std::process::id(),
            hex(&os_random::<8>()?)
        ));
        let written = (|| -> std::io::Result<()> {
            let mut out = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&temporary)?;
            out.write_all(&bytes)?;
            out.sync_all()?;
            fs::rename(&temporary, self.directory.join(CREDENTIALS_FILE))?;
            File::open(&self.directory)?.sync_all()
        })();
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
            return Err(PresenceError::store("credential_file_write"));
        }
        Ok(())
    }
}

/// Whether `record` is a `kagiroi.owner_presence.v1` record of a verified
/// passkey for exactly `binding`: its closed shape, its purpose and its
/// binding digest. The error names the part that does not hold.
pub fn record_matches(record: &Value, binding: &PresenceBinding) -> Result<(), &'static str> {
    let object = record.as_object().ok_or("owner_presence_record_invalid")?;
    let digest = |key: &str| {
        object
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|text| lower_hex(text, &[64]))
    };
    // Informational only: what the client reported, or nothing.
    let attachment = match object.get("authenticator_attachment") {
        Some(Value::Null) => true,
        Some(Value::String(text)) => matches!(text.as_str(), "platform" | "cross-platform"),
        _ => false,
    };
    if object.len() != RECORD_KEYS.len()
        || !RECORD_KEYS.iter().all(|key| object.contains_key(*key))
        || object["schema"] != OWNER_PRESENCE_SCHEMA
        || object["kind"] != "webauthn"
        || object["user_verified"] != true
        || !["credential_id_sha256", "challenge_sha256", "binding_sha256"]
            .iter()
            .all(|key| digest(key))
        || !attachment
    {
        return Err("owner_presence_record_invalid");
    }
    if object["purpose"] != binding.purpose().as_str()
        || object["binding_sha256"] != binding.digest_hex().as_str()
    {
        return Err("owner_presence_binding_mismatch");
    }
    Ok(())
}

/// The approval a Task was granted (its last one).
fn granted(task: &TaskSnapshotV1) -> Option<&Value> {
    task.events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ApprovalGranted { approval } => Some(approval),
            _ => None,
        })
}

/// The owner presence record kept in the approval a Task was granted.
pub fn approval_record(task: &TaskSnapshotV1) -> Option<&Value> {
    granted(task)?
        .get("owner_presence")
        .filter(|record| !record.is_null())
}

/// The `approve_reflection` binding of the approval a Task was granted: its
/// four recorded values and the Task.
pub fn granted_approval_binding(task: &TaskSnapshotV1) -> Option<PresenceBinding> {
    let approval = granted(task)?;
    let values = json!({
        "approved_sequence": approval.get("approved_sequence")?,
        "review_diff_sha256": approval.get("review_diff_sha256")?,
        "source_commit": approval.get("source_commit")?,
        "target_branch": approval.get("target_branch")?,
    });
    PresenceBinding::approval(&task.task_id, &values)
}

/// Writes a small private file beside a Task record: a new 0600 file,
/// synced, renamed over the old one, then the directory synced.
fn write_private(task_dir: &Path, name: &str, value: &Value) -> Result<(), PresenceError> {
    let bytes = serde_json::to_vec(value).map_err(|_| PresenceError::store("task_file_encode"))?;
    if bytes.len() as u64 > MAX_CONFIRMATION_BYTES {
        return Err(PresenceError::store("task_file_too_large"));
    }
    let temporary = task_dir.join(format!("{name}.{}.tmp", hex(&os_random::<8>()?)));
    let written = (|| -> std::io::Result<()> {
        let mut out = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temporary)?;
        out.write_all(&bytes)?;
        out.sync_all()?;
        fs::rename(&temporary, task_dir.join(name))?;
        File::open(task_dir)?.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
        return Err(PresenceError::store("task_file_write"));
    }
    Ok(())
}

/// A small private file beside a Task record, strictly parsed, or None.
fn read_private(task_dir: &Path, name: &str) -> Option<serde_json::Map<String, Value>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(task_dir.join(name))
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !private(&metadata, false) || metadata.len() > MAX_CONFIRMATION_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIRMATION_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

/// Keeps the owner's later confirmation of the approval a Task was granted
/// beside the Task record (#445 review): the verified record for exactly
/// that approval, what it confirms and when. Private and replaced whole.
pub fn write_confirmation(
    task_dir: &Path,
    task: &TaskSnapshotV1,
    record: &OwnerPresenceRecordV1,
) -> Result<(), PresenceError> {
    let binding = granted_approval_binding(task)
        .ok_or(PresenceError::store("confirmation_without_approval"))?;
    let record = record.to_value();
    record_matches(&record, &binding).map_err(PresenceError::store)?;
    write_private(
        task_dir,
        CONFIRMATION_FILE,
        &json!({"schema": CONFIRMATION_SCHEMA, "task_id": task.task_id,
                "confirms": "approval_granted", "confirmed_at_unix_ms": now_unix_ms(),
                "owner_presence": record}),
    )
}

/// The confirmation kept for the approval this Task was granted, or None:
/// a private file of exactly that shape for this Task whose record is one for
/// exactly that approval, made with a passkey registered in the presence
/// store of `state_dir` (an unreadable store confirms nothing).
pub fn confirmation(task: &TaskSnapshotV1, task_dir: &Path, state_dir: &Path) -> Option<Value> {
    let binding = granted_approval_binding(task)?;
    let object = read_private(task_dir, CONFIRMATION_FILE)?;
    let keys = [
        "schema",
        "task_id",
        "confirms",
        "confirmed_at_unix_ms",
        "owner_presence",
    ];
    if object.len() != keys.len()
        || !keys.iter().all(|key| object.contains_key(*key))
        || object["schema"] != CONFIRMATION_SCHEMA
        || object["task_id"] != task.task_id.as_str()
        || object["confirms"] != "approval_granted"
        || !object["confirmed_at_unix_ms"].is_u64()
    {
        return None;
    }
    let record = &object["owner_presence"];
    record_matches(record, &binding).ok()?;
    let credential = record["credential_id_sha256"].as_str()?;
    OwnerPresence::new(state_dir, 0)
        .registered(credential)
        .ok()
        .filter(|registered| *registered)?;
    Some(Value::Object(object))
}

/// Whether a server that requires presence for every approval holds this
/// Task's reflection: its approval was granted without presence and has not
/// been confirmed with a registered passkey since.
pub fn reflection_held(task: &TaskSnapshotV1, task_dir: &Path, state_dir: &Path) -> bool {
    approval_record(task).is_none() && confirmation(task, task_dir, state_dir).is_none()
}

/// Records that a server requiring presence held this Task's reflection
/// (once; an existing marker is kept).
pub fn write_hold(task_dir: &Path, task: &TaskSnapshotV1) -> Result<(), PresenceError> {
    if was_held(task, task_dir) {
        return Ok(());
    }
    let binding =
        granted_approval_binding(task).ok_or(PresenceError::store("hold_without_approval"))?;
    write_private(
        task_dir,
        HOLD_FILE,
        &json!({"schema": HOLD_SCHEMA, "task_id": task.task_id,
                "reason": "approval_without_owner_presence",
                "approval_binding_sha256": binding.digest_hex(),
                "held_at_unix_ms": now_unix_ms()}),
    )
}

/// Whether a server requiring presence held the reflection of the approval
/// this Task was granted.
pub fn was_held(task: &TaskSnapshotV1, task_dir: &Path) -> bool {
    let Some(binding) = granted_approval_binding(task) else {
        return false;
    };
    let keys = [
        "schema",
        "task_id",
        "reason",
        "approval_binding_sha256",
        "held_at_unix_ms",
    ];
    read_private(task_dir, HOLD_FILE).is_some_and(|object| {
        object.len() == keys.len()
            && keys.iter().all(|key| object.contains_key(*key))
            && object["schema"] == HOLD_SCHEMA
            && object["task_id"] == task.task_id.as_str()
            && object["reason"] == "approval_without_owner_presence"
            && object["approval_binding_sha256"] == binding.digest_hex().as_str()
            && object["held_at_unix_ms"].is_u64()
    })
}

fn private(metadata: &fs::Metadata, directory: bool) -> bool {
    let kind = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file() && metadata.nlink() == 1
    };
    kind && !metadata.file_type().is_symlink()
        && metadata.uid() == unsafe { libc::geteuid() }
        && metadata.mode() & 0o077 == 0
}

/// `authenticatorData` common part: the RP ID hash of `localhost`, user
/// presence and user verification. Returns the signature counter.
fn authenticator(data: &[u8]) -> Result<u32, &'static str> {
    if data.len() < 37 {
        return Err("authenticator_data_invalid");
    }
    if data[..32] != sha256(RP_ID.as_bytes()) {
        return Err("rp_id_hash_mismatch");
    }
    if data[32] & FLAG_USER_PRESENT == 0 {
        return Err("user_presence_missing");
    }
    if data[32] & FLAG_USER_VERIFIED == 0 {
        return Err("user_verification_missing");
    }
    Ok(u32::from_be_bytes([data[33], data[34], data[35], data[36]]))
}

#[cfg(test)]
#[path = "presence_tests.rs"]
mod tests;
