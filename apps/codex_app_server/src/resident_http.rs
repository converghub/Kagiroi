//! The resident entrance (SPEC-EXTERNAL-RESIDENT-V1 §12; Issue #448, part 1):
//! a second loopback listener on which an external resident applies with the
//! owner's invitation, receives opaque short-lived credentials once the owner
//! approves the application with WebAuthn presence, and uses the typed
//! resident operations of contract §6 over HTTP.
//!
//! The owner's side (invitations, admission decisions, revocations and the
//! writer) is served by the existing loopback host API with its Host/Origin
//! checks; a resident's credentials never reach it. The residents' listener
//! serves nothing else: no workbench, no owner entrance, no `/tasks`.
//!
//! Nothing here accepts, deduplicates, orders or authorizes an operation:
//! `kagiroi_task_runtime::resident` does, on the Task record, and
//! `kagiroi_task_runtime::presence` verifies the owner's presence. This module
//! keeps only what the record does not: this generation's invitations and
//! admission applications (memory; they grant nothing by themselves) and the
//! credentials it issued, as SHA-256 digests under `<state>/resident/`
//! (private files, atomic replace). A token or code is never logged and never
//! put in a URL. Mac host only (`scope: mac_host_only`).
//!
//! What this run itself saw (contacts, stages, acceptance times) is kept in
//! memory for the owner's roster and the desktop's copy, names no secret and
//! authorizes nothing. A state those show comes from a record or from such a
//! fact, never from elapsed time or from a token that merely exists.
//!
//! Part 2 (7b) adds, on the same listener with the same windows and budget,
//! OAuth 2.1 (`oauth`: the invitation flow through a browser and the
//! owner's presence) and MCP (`mcp`: the resident operation tools whose calls go through the
//! one operations handler here).

use super::{
    CONNECTION_QUEUE, HANDLER_THREADS, HostApi, HttpRequest, HttpResponse, MAX_BODY_BYTES,
    NON_DOCUMENT_CSP, TargetRule, presence_refusal, read_refusal, read_request_with, safe_segment,
    strict_json,
};

use kagiroi_task_runtime::index::{IndexedTask, RecordIntegrity};
use kagiroi_task_runtime::model::{
    TaskError, TaskEventV1, TaskSnapshotV1, TaskState, TaskWorkV1, validate_task_id,
};
use kagiroi_task_runtime::presence::{self, PresenceBinding, base64url_encode};
use kagiroi_task_runtime::resident::{
    self, AcceptOutcome, ExternalResidentStateV1, ExternalStatusV1, FixedCandidateV1,
    GenerationView, GrantChangeV1, OAuthAdmissionV1, ObserveInputV1, ObserveViewV1,
    OperationEntryV1, OperationInputV1, OperationKindV1, OperationReplyV1, OperationRequestV1,
    OperationResultV1, OperationStateV1, OperationViewV1, OwnerPresenceRecordV1,
    ResidentAdmissionV1, ResidentAdmittedV1, ResidentEntryV1, ResidentError,
    ResidentErrorCode as Code, ResidentPrincipal, ResidentRoleV1, ResidentStateV1,
    StopConfirmationV1, StopV1, VerificationOutcomeV1,
};
use kagiroi_task_runtime::store::RESIDENT_DIR;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// MCP (Streamable HTTP) on the residents' listener: the resident operation tools, each call
/// the handler behind `POST /resident/v1/operations`.
#[path = "resident_mcp.rs"]
mod mcp;
/// OAuth 2.1 on the residents' listener: metadata, DCR, the browser's
/// authorization through an invitation and the owner's approval, tokens.
#[path = "resident_oauth.rs"]
mod oauth;

pub use oauth::{public_url_valid, read_relay_secret};

/// The residents' request line: an OAuth authorization request carries
/// encoded URLs in its query and may be longer than the owner's 512 bytes.
const RESIDENT_TARGET: TargetRule = TargetRule {
    max_bytes: 4096,
    percent_in_query: true,
};

/// The public description of the entrance (`GET /.well-known/kagiroi-resident`).
pub const ENTRANCE_SCHEMA: &str = "kagiroi.resident.entrance.v1";
const ADMISSION_SCHEMA: &str = "kagiroi.resident.admission.v1";
const TOKEN_SCHEMA: &str = "kagiroi.resident.token.v1";
const INSTALLATION_SCHEMA: &str = "kagiroi.resident.installation.v1";
const CREDENTIALS_SCHEMA: &str = "kagiroi.resident.credentials.v1";
const INSTALLATION_FILE: &str = "installation.json";
const CREDENTIALS_FILE: &str = "credentials.json";
/// An access token lives at most 600 s and names this entrance (contract 12).
pub const ACCESS_TOKEN_TTL_MS: u64 = 600_000;
/// A refresh token is used once (rotation) and lives at most 30 days.
pub const REFRESH_TOKEN_TTL_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// An invitation lives at most 5 minutes, is used once and takes at most 5
/// wrong codes (contract 12).
pub const MAX_INVITATION_LIFETIME_S: u64 = 300;
pub const MAX_INVITATION_FAILURES: u8 = 5;
pub const DEFAULT_RATE_LIMIT_PER_MINUTE: u32 = 600;
const RATE_WINDOW_MS: u64 = 60_000;
const POLL_AFTER_MS: u64 = 2_000;
/// How long an admission application is held: pending, or decided and kept
/// for the applicant's next poll.
const ADMISSION_HOLD_MS: u64 = 30 * 60 * 1000;
/// An approved credential can be fetched again with the same poll secret for
/// this long after the approval, until its access token is first used (a
/// lost answer does not lose it). The access token's lifetime starts at its
/// first delivery.
const CREDENTIAL_DELIVERY_MS: u64 = 5 * 60 * 1000;
/// The refresh token a rotation replaced is taken once more within this
/// time while its successor is unused (a lost answer, a client stopped
/// before it saved): that retry rotates again. Any later or second use is a
/// replay and revokes the connection.
const REFRESH_GRACE_MS: u64 = 30_000;
const MAX_INVITATIONS: usize = 64;
const MAX_ADMISSIONS: usize = 64;
const MAX_CONNECTIONS: usize = 256;
const MAX_ACCESS_TOKENS: usize = 8;
const MAX_USED_REFRESH_TOKENS: usize = 32;
const MAX_STORE_BYTES: u64 = 1024 * 1024;
const MAX_OWNER_BODY_BYTES: usize = 64 * 1024;
const MAX_TOKEN_CHARS: usize = 128;
const MAX_CODE_CHARS: usize = 64;
/// A connection's works: the one it was admitted for and the attached ones.
const MAX_CONNECTION_TASKS: usize = 32;
/// What this run keeps for the owner's screen beside the record (memory
/// only): ended invitations, decisions, activity rows, acceptance times.
const MAX_ENDED_INVITATIONS: usize = 16;
const MAX_DECIDED: usize = 8;
const MAX_ACTIVITY_ROWS: usize = 64;
/// Activity rows that name a redirect host a client registered: past this
/// many, the host is left out and the rows are counted together.
const MAX_ACTIVITY_HOST_ROWS: usize = 32;
const MAX_OBSERVED_TASKS: usize = 256;
const MAX_OBSERVED_PER_TASK: usize = 1024;
/// A connection that keeps calling raises the revision at most this often.
const CONTACT_REVISION_MS: u64 = 10_000;
/// The desktop's copy (H10): its rows, its size and its texts' bytes.
const DESKTOP_ROWS: usize = 3;
pub const MAX_DESKTOP_VIEW_BYTES: usize = 16 * 1024;
const DESKTOP_INTENT_BYTES: usize = 95;
const DESKTOP_NAME_BYTES: usize = 47;
const DESKTOP_RUN_HEADER: &str = "kagiroi-desktop-run";
/// Fewer than this left of the generation is said to the owner.
const GENERATION_ENDING_MS: u64 = 10 * 60 * 1000;
/// Codes and the target nonce: no 0/O or 1/I/L, so they read off a screen.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const CODE_CHARS: usize = 8;
// The desktop V1 wire format has four fixed codes. A local application
// label belongs to the owner's record, and never identifies a cloud service.
const DESKTOP_PROVIDERS: [&str; 4] = ["openai_dots", "meta_muse", "local_test", "other"];
const MAC_CLIENTS: [&str; 3] = ["mac_muse", "mac_claude_code", "mac_codex"];

fn known_provider(provider: &str) -> bool {
    DESKTOP_PROVIDERS.contains(&provider) || MAC_CLIENTS.contains(&provider)
}

/// The generation of a host API that `serve` did not configure.
const DEFAULT_GENERATION_MS: u64 = 3_600_000;
const DEFAULT_GENERATION_REQUESTS: usize = 100_000;
const NO_TOKEN: &str = "Bearer realm=\"kagiroi-resident\"";
const INVALID_TOKEN: &str = "Bearer realm=\"kagiroi-resident\", error=\"invalid_token\"";

// ------------------------------------------------------------------ helpers

fn os_random<const N: usize>() -> Result<[u8; N], &'static str> {
    let mut bytes = [0u8; N];
    File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|_| "os_random_unavailable")?;
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn sha256_hex(text: &str) -> String {
    hex(&sha256(text.as_bytes()))
}

/// `prefix` and 32 lower-case hex characters (128 bits) from the OS.
fn random_id(prefix: &str) -> Result<String, &'static str> {
    Ok(format!("{prefix}{}", hex(&os_random::<16>()?)))
}

/// An opaque secret: `prefix` and 256 bits from the OS, base64url.
fn secret(prefix: &str) -> Result<String, &'static str> {
    Ok(format!("{prefix}{}", base64url_encode(&os_random::<32>()?)))
}

/// `length` characters of `CODE_ALPHABET`, each equally likely.
fn code(length: usize) -> Result<String, &'static str> {
    let limit = 256 - 256 % CODE_ALPHABET.len();
    let mut text = String::with_capacity(length);
    while text.len() < length {
        for byte in os_random::<32>()? {
            if usize::from(byte) < limit && text.len() < length {
                text.push(char::from(
                    CODE_ALPHABET[usize::from(byte) % CODE_ALPHABET.len()],
                ));
            }
        }
    }
    Ok(text)
}

/// Compares two digests in time independent of where they differ.
fn same(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0u8, |differs, (a, b)| differs | (a ^ b))
        == 0
}

/// Characters that reorder the text around them or read as nothing
/// (bidirectional controls, zero-width and other format characters).
fn invisible(character: char) -> bool {
    matches!(
        u32::from(character),
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0xE0000..=0xE007F
    )
}

/// A name a person reads (a client's name, a display name): the runtime's
/// label rule, which the admission record is checked against, checked
/// before any presence is asked for; no surrounding space and nothing
/// invisible or reordering.
fn label_valid(text: &str) -> bool {
    resident::label_valid(text) && text.trim() == text && !text.chars().any(invisible)
}

/// A text as another screen shows it: no control, reordering or zero-width
/// character, one line, at most `bytes` bytes, cut at a character with `…`.
fn plain_text(text: &str, bytes: usize) -> String {
    let zero_width = |character: char| {
        matches!(
            u32::from(character),
            0x034F
                | 0x115F..=0x1160
                | 0x17B4..=0x17B5
                | 0x2028..=0x2029
                | 0x3164
                | 0xFE00..=0xFE0F
                | 0xFFA0
                | 0xE0100..=0xE01EF
        )
    };
    let spaced: String = text
        .chars()
        .map(|character| {
            if character.is_whitespace() {
                ' '
            } else {
                character
            }
        })
        .filter(|character| {
            !character.is_control() && !invisible(*character) && !zero_width(*character)
        })
        .collect();
    let mut shown = spaced.trim().to_string();
    if shown.len() > bytes {
        let mut end = bytes.saturating_sub('…'.len_utf8());
        while !shown.is_char_boundary(end) {
            end -= 1;
        }
        shown.truncate(end);
        shown.push('…');
    }
    shown
}

/// `http(s)` hosts that name this Mac itself: where a local client listens.
fn loopback_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") || host.ends_with(".localhost")
}

fn lower_hex(text: &str, length: usize) -> bool {
    text.len() == length
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// A token or invitation ID as a client presents it: base64url characters.
fn token_shape(text: &str) -> bool {
    (1..=MAX_TOKEN_CHARS).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

// ------------------------------------------------------------------ files

/// The entrance's directory: created private (0700), then required to be a
/// directory of this user that nobody else can read or write.
fn private_directory(directory: &Path) -> Result<(), &'static str> {
    match fs::DirBuilder::new().mode(0o700).create(directory) {
        Ok(()) => {
            if let Some(parent) = directory.parent() {
                sync_directory(parent)?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err("resident_directory_create"),
    }
    let metadata = fs::symlink_metadata(directory).map_err(|_| "resident_directory_unreadable")?;
    if !metadata.is_dir() || metadata.uid() != euid() || metadata.mode() & 0o077 != 0 {
        return Err("resident_directory_unsafe");
    }
    Ok(())
}

fn sync_directory(directory: &Path) -> Result<(), &'static str> {
    File::open(directory)
        .and_then(|opened| opened.sync_all())
        .map_err(|_| "resident_directory_sync")
}

/// A private file of the entrance, None when there is none: opened without
/// following links, a regular file of this user nobody else can read,
/// bounded. Anything else is an unavailable store, never an empty one.
fn read_private(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("resident_file_unreadable"),
    };
    let metadata = file.metadata().map_err(|_| "resident_file_unreadable")?;
    if !metadata.is_file()
        || metadata.uid() != euid()
        || metadata.mode() & 0o077 != 0
        || metadata.len() > MAX_STORE_BYTES
    {
        return Err("resident_file_unsafe");
    }
    let mut bytes = Vec::new();
    file.take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "resident_file_unreadable")?;
    Ok(Some(bytes))
}

/// A new private file beside `name` holding `bytes`, synced.
fn write_temporary(directory: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, &'static str> {
    let temporary = directory.join(format!(
        "{name}.{}.{}.tmp",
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
        out.write_all(bytes)?;
        out.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("resident_file_write");
    }
    Ok(temporary)
}

/// Atomic replace: a new private file renamed over the old one, then the
/// directory synced.
fn replace_private(directory: &Path, name: &str, bytes: &[u8]) -> Result<(), &'static str> {
    let temporary = write_temporary(directory, name, bytes)?;
    if fs::rename(&temporary, directory.join(name)).is_err() {
        let _ = fs::remove_file(&temporary);
        return Err("resident_file_write");
    }
    sync_directory(directory)
}

/// Creates `name` once: the complete file is linked into place only while
/// nothing is there, so it is absent or whole and never replaced. False when
/// another start created it first.
fn create_private_once(directory: &Path, name: &str, bytes: &[u8]) -> Result<bool, &'static str> {
    let temporary = write_temporary(directory, name, bytes)?;
    let linked = fs::hard_link(&temporary, directory.join(name));
    let _ = fs::remove_file(&temporary);
    match linked {
        Ok(()) => sync_directory(directory).map(|()| true),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => Err("resident_file_write"),
    }
}

// ------------------------------------------------------------------ identity

/// This installation (contract 3): created on the first start, never changed.
#[derive(Clone)]
struct Identity {
    installation_id: String,
    runtime_id: String,
    /// What every token this entrance issues is for: this installation's
    /// resident entrance, wherever it listens.
    audience: String,
}

impl Identity {
    fn of(installation_id: String) -> Self {
        Self {
            runtime_id: resident::runtime_id_for(&installation_id),
            audience: format!("kagiroi-resident:{installation_id}"),
            installation_id,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstallationV1 {
    schema: String,
    installation_id: String,
    created_at_unix_ms: u64,
}

/// `<state>/resident/installation.json`, created once (`inst-` + 32 hex from
/// the OS). An unreadable or malformed one is never replaced by a new one:
/// the entrance is then unavailable.
fn installation(directory: &Path, now: u64) -> Result<Identity, &'static str> {
    private_directory(directory)?;
    let path = directory.join(INSTALLATION_FILE);
    for _ in 0..2 {
        if let Some(bytes) = read_private(&path)? {
            let file: InstallationV1 =
                serde_json::from_slice(&bytes).map_err(|_| "installation_invalid")?;
            if file.schema != INSTALLATION_SCHEMA
                || !resident::installation_id_valid(&file.installation_id)
            {
                return Err("installation_invalid");
            }
            return Ok(Identity::of(file.installation_id));
        }
        let created = InstallationV1 {
            schema: INSTALLATION_SCHEMA.into(),
            installation_id: random_id("inst-")?,
            created_at_unix_ms: now,
        };
        let bytes = serde_json::to_vec_pretty(&created).map_err(|_| "installation_encode")?;
        if create_private_once(directory, INSTALLATION_FILE, &bytes)? {
            return Ok(Identity::of(created.installation_id));
        }
    }
    Err("installation_unreadable")
}

// ------------------------------------------------------------------ clock and generation

/// Wall-clock milliseconds. A test may move it forward; a server never does.
#[derive(Clone, Default)]
struct Clock {
    offset_ms: Arc<AtomicU64>,
}

impl Clock {
    fn now(&self) -> u64 {
        resident::now_unix_ms().saturating_add(self.offset_ms.load(Ordering::SeqCst))
    }
}

/// This server generation (contract 10) as the residents see it: its ID,
/// its end and the residents' own request budget. The owner's listener keeps
/// its own budget (`--max-requests`): residents never spend it and never end
/// the generation; their budget used up closes only their listener.
struct Generation {
    generation_id: String,
    ends_at_unix_ms: u64,
    /// Requests the residents' listener serves in this generation, counted
    /// once each is authenticated and inside its window.
    max_requests: usize,
    served: AtomicUsize,
}

impl Generation {
    fn new(now: u64, nonce: &[u8; 8], max_wall_time_ms: u64, max_requests: usize) -> Self {
        Self {
            generation_id: format!("gen-{now}-{}", hex(nonce)),
            ends_at_unix_ms: now.saturating_add(max_wall_time_ms),
            max_requests,
            served: AtomicUsize::new(0),
        }
    }

    fn view(&self) -> GenerationView {
        let served = self.served.load(Ordering::SeqCst);
        GenerationView {
            generation_id: self.generation_id.clone(),
            ends_at_unix_ms: self.ends_at_unix_ms,
            requests_remaining: self.max_requests.saturating_sub(served) as u64,
        }
    }

    /// Takes one request of the residents' budget; false once it is used up.
    fn count(&self) -> bool {
        self.served
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |served| {
                (served < self.max_requests).then_some(served + 1)
            })
            .is_ok()
    }
}

// ------------------------------------------------------------------ credentials

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenDigestV1 {
    sha256: String,
    expires_at_unix_ms: u64,
}

/// A connection the owner approved: one subject (contract 3), its Tasks and
/// the digests of its live tokens. Never a token itself.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnectionV1 {
    connection_id: String,
    subject_id: String,
    client_name: String,
    display_name: String,
    provider: String,
    tasks: Vec<String>,
    created_at_unix_ms: u64,
    /// The fixed reason of its revocation; a revoked connection holds no token.
    revoked: Option<String>,
    access_tokens: Vec<TokenDigestV1>,
    refresh_token: Option<TokenDigestV1>,
    /// Refresh tokens already used: one presented again revokes the
    /// connection (rotation reuse detection), except the one below.
    used_refresh_tokens: Vec<String>,
    /// The refresh token the last rotation replaced, taken once more within
    /// `REFRESH_GRACE_MS` while its successor is unused.
    #[serde(default)]
    previous_refresh: Option<PreviousRefreshV1>,
    /// A connection made through OAuth (#448 part 2): its client and the
    /// resource its tokens are for. Its tokens answer only there, and a
    /// connection without it answers only on the resident HTTP operations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    oauth: Option<OAuthConnectionV1>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OAuthConnectionV1 {
    client_id: String,
    /// The audience of its tokens: this entrance's MCP resource URL when the
    /// authorization was made.
    resource: String,
    scope: String,
    /// A refresh token is issued only when the client asked `offline_access`.
    offline: bool,
}

/// Whether a connection's tokens are for `resource` (an OAuth connection of
/// that resource) or, with none, for the resident HTTP operations.
fn audience_matches(connection: &ConnectionV1, resource: Option<&str>) -> bool {
    match (&connection.oauth, resource) {
        (None, None) => true,
        (Some(oauth), Some(resource)) => oauth.resource == resource,
        _ => false,
    }
}

/// Whether a refresh token of `connection` may be rotated by `client`
/// (an OAuth client and resource) or, with none, by the resident token
/// endpoint.
fn client_matches(connection: &ConnectionV1, client: Option<(&str, &str)>) -> bool {
    match (&connection.oauth, client) {
        (None, None) => true,
        (Some(oauth), Some((client_id, resource))) => {
            oauth.client_id == client_id && oauth.resource == resource
        }
        _ => false,
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviousRefreshV1 {
    sha256: String,
    rotated_at_unix_ms: u64,
    retried: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialFileV1 {
    schema: String,
    audience: String,
    connections: Vec<ConnectionV1>,
}

impl CredentialFileV1 {
    fn empty(audience: &str) -> Self {
        Self {
            schema: CREDENTIALS_SCHEMA.into(),
            audience: audience.into(),
            connections: Vec::new(),
        }
    }

    fn valid(&self, audience: &str) -> bool {
        let digest = |token: &TokenDigestV1| lower_hex(&token.sha256, 64);
        self.schema == CREDENTIALS_SCHEMA
            && self.audience == audience
            && self.connections.len() <= MAX_CONNECTIONS
            && self
                .connections
                .iter()
                .enumerate()
                .all(|(index, connection)| {
                    resident::connection_id_valid(&connection.connection_id)
                        && resident::subject_id_valid(&connection.subject_id)
                        && connection
                            .tasks
                            .iter()
                            .all(|task| validate_task_id(task).is_ok())
                        && connection.access_tokens.len() <= MAX_ACCESS_TOKENS
                        && connection.access_tokens.iter().all(digest)
                        && connection.refresh_token.as_ref().is_none_or(digest)
                        && connection
                            .previous_refresh
                            .as_ref()
                            .is_none_or(|previous| lower_hex(&previous.sha256, 64))
                        && connection.oauth.as_ref().is_none_or(|oauth| {
                            oauth::client_id_valid(&oauth.client_id)
                                && oauth::resource_valid(&oauth.resource)
                                && (oauth.offline || connection.refresh_token.is_none())
                        })
                        && connection.used_refresh_tokens.len() <= MAX_USED_REFRESH_TOKENS
                        && connection
                            .used_refresh_tokens
                            .iter()
                            .all(|used| lower_hex(used, 64))
                        && (connection.revoked.is_none()
                            || (connection.access_tokens.is_empty()
                                && connection.refresh_token.is_none()))
                        && !self.connections[..index].iter().any(|other| {
                            other.connection_id == connection.connection_id
                                || other.subject_id == connection.subject_id
                        })
                })
    }
}

/// Remembers a used refresh token, the oldest forgotten past the bound.
fn push_used(connection: &mut ConnectionV1, digest: String) {
    connection.used_refresh_tokens.push(digest);
    if connection.used_refresh_tokens.len() > MAX_USED_REFRESH_TOKENS {
        connection.used_refresh_tokens.remove(0);
    }
}

fn load_credentials(directory: &Path, audience: &str) -> Result<CredentialFileV1, &'static str> {
    match read_private(&directory.join(CREDENTIALS_FILE))? {
        None => Ok(CredentialFileV1::empty(audience)),
        Some(bytes) => serde_json::from_slice::<CredentialFileV1>(&bytes)
            .ok()
            .filter(|file| file.valid(audience))
            .ok_or("credentials_invalid"),
    }
}

/// Secrets issued to a client: kept in memory only while they can still be
/// fetched; the store keeps their digests.
struct Issued {
    access_token: String,
    access_expires_at_unix_ms: u64,
    refresh_token: String,
    refresh_expires_at_unix_ms: u64,
}

impl Issued {
    /// New tokens whose access token lives until `access_expires_at_unix_ms`.
    fn new(now: u64, access_expires_at_unix_ms: u64) -> Result<Self, &'static str> {
        Ok(Self {
            access_token: secret("kra_")?,
            access_expires_at_unix_ms,
            refresh_token: secret("krr_")?,
            refresh_expires_at_unix_ms: now.saturating_add(REFRESH_TOKEN_TTL_MS),
        })
    }

    fn digests(&self) -> (TokenDigestV1, TokenDigestV1) {
        (
            TokenDigestV1 {
                sha256: sha256_hex(&self.access_token),
                expires_at_unix_ms: self.access_expires_at_unix_ms,
            },
            TokenDigestV1 {
                sha256: sha256_hex(&self.refresh_token),
                expires_at_unix_ms: self.refresh_expires_at_unix_ms,
            },
        )
    }

    fn to_json(&self, identity: &Identity, now: u64) -> Value {
        json!({
            "token_type": "Bearer", "access_token": self.access_token,
            "expires_in": self.access_expires_at_unix_ms.saturating_sub(now).div_ceil(1000),
            "expires_at_unix_ms": self.access_expires_at_unix_ms,
            "refresh_token": self.refresh_token,
            "refresh_expires_at_unix_ms": self.refresh_expires_at_unix_ms,
            "audience": identity.audience,
        })
    }
}

/// What revoking a connection found: its subject and Tasks, and the reason
/// it already stood revoked for, if it did (nothing is changed then).
struct Revocation {
    subject_id: String,
    tasks: Vec<String>,
    earlier: Option<String>,
}

impl Revocation {
    fn of(connection: &ConnectionV1) -> Self {
        Self {
            subject_id: connection.subject_id.clone(),
            tasks: connection.tasks.clone(),
            earlier: connection.revoked.clone(),
        }
    }
}

/// A connection's revocation as it now stands: each Task's grant outcome,
/// and the reason the connection was revoked for before, if it was.
pub(super) struct Revoked {
    tasks: Vec<Value>,
    earlier: Option<String>,
}

/// The log line of a credential presented again (`presented`:
/// `refresh_token_reused`, `authorization_code_reused`): the reason the
/// connection now stands revoked for, which is an earlier one when it was
/// already revoked (by its owner, or by an earlier replay; nothing is
/// revoked again then), and whether this revoked it.
fn replay_log(
    connection_id: &str,
    presented: &str,
    outcome: &Result<Option<Revoked>, Code>,
) -> Value {
    let (reason, revoked, error) = match outcome {
        Ok(Some(found)) => match &found.earlier {
            Some(earlier) => (earlier.as_str(), false, None),
            None => (presented, true, None),
        },
        Ok(None) => (presented, false, Some("connection_not_found")),
        Err(code) => (presented, false, Some(code.as_str())),
    };
    json!({"schema": "kagiroi.resident.connection_revoked.v1", "connection_id": connection_id,
           "presented": presented, "reason": reason, "revoked": revoked, "error": error,
           "release_proof": false})
}

enum Refreshed {
    Issued(Issued),
    /// A used refresh token came back: the connection it belongs to.
    Reused(String),
}

// ------------------------------------------------------------------ invitations and admissions

/// An owner's invitation (contract 12): one Task, one role and its
/// operations; at most 5 minutes, one use, 5 wrong codes (an application of
/// the direct flow names it; a wrong code on the OAuth page names none and
/// counts against its client instead). Memory only.
struct Invitation {
    invitation_id: String,
    code_sha256: [u8; 32],
    /// Which entrance takes its code: the invitation flow's applications,
    /// or OAuth's authorization page. A code never opens the other.
    flow: InvitationFlow,
    task_id: String,
    role: ResidentRoleV1,
    operations: Vec<OperationKindV1>,
    grant_expires_at_unix_ms: u64,
    expires_at_unix_ms: u64,
    created_at_unix_ms: u64,
    /// The name and provider the owner thought of when making it: initial
    /// values for the approval, binding and granting nothing.
    label: Option<LabelV1>,
    failures: u8,
    used: bool,
    cancelled: bool,
}

/// An invitation's label (H5): what the owner means to call the AI.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelV1 {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    provider: Option<String>,
}

impl LabelV1 {
    fn valid(&self) -> bool {
        self.display_name.as_deref().is_none_or(label_valid)
            && self.provider.as_deref().is_none_or(known_provider)
    }
}

/// The flow the owner issues an invitation for (#448 review): `direct`, an
/// application to `POST /resident/v1/admissions`, or `oauth`, the code a
/// person types into the OAuth authorization page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum InvitationFlow {
    #[default]
    Direct,
    Oauth,
}

impl Invitation {
    fn open(&self, now: u64) -> bool {
        self.state(now) == "open"
    }

    /// Where it stands, as the owner's roster says it.
    fn state(&self, now: u64) -> &'static str {
        if self.cancelled {
            "cancelled"
        } else if self.used {
            "used"
        } else if self.failures >= MAX_INVITATION_FAILURES {
            "exhausted"
        } else if now >= self.expires_at_unix_ms {
            "expired"
        } else {
            "open"
        }
    }

    /// What the owner's screen may know of it: never its code.
    fn to_json(&self, now: u64) -> Value {
        json!({
            "invitation_id": self.invitation_id, "state": self.state(now), "flow": self.flow,
            "task_id": self.task_id, "role": self.role, "operations": self.operations,
            "label": self.label, "created_at_unix_ms": self.created_at_unix_ms,
            "expires_at_unix_ms": self.expires_at_unix_ms,
            "grant_expires_at_unix_ms": self.grant_expires_at_unix_ms,
            "wrong_codes": self.failures,
        })
    }
}

/// How an application came: with the direct flow's invitation, through
/// OAuth's authorization page, or from the owner for a further work of a
/// connection that exists (H7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    Invitation,
    Oauth,
    Attach,
}

impl Via {
    fn as_str(self) -> &'static str {
        match self {
            Self::Invitation => "invitation",
            Self::Oauth => "oauth",
            Self::Attach => "attach",
        }
    }
}

/// What an application asks the owner to approve: everything the owner's
/// presence is bound to is fixed when it is made.
#[derive(Clone)]
struct Application {
    admission_id: String,
    via: Via,
    /// The invitation it used; an attached work (H7) has none.
    invitation_id: Option<String>,
    label: Option<LabelV1>,
    task_id: String,
    role: ResidentRoleV1,
    operations: Vec<OperationKindV1>,
    grant_expires_at_unix_ms: u64,
    client_name: String,
    applied_at_unix_ms: u64,
    connection_id: String,
    subject_id: String,
    /// Of an OAuth client: the client, and for an application made through
    /// the authorization page the authorization it answers. Approved, it
    /// gets no tokens of its own: the client redeems the authorization code
    /// its browser is sent to (an attached work needs none).
    oauth: Option<OAuthApplication>,
}

/// What an application made through OAuth (#448 part 2) is bound to.
#[derive(Clone)]
struct OAuthApplication {
    client_id: String,
    redirect_host: String,
    resource: String,
    scope: String,
    offline: bool,
    /// Shown on the browser's waiting page and typed by the owner into the
    /// approval, which compares it (H3, #448 review). Derived from the
    /// waiting session and the PKCE challenge; an attached work has none.
    confirmation: Option<String>,
}

impl Application {
    /// The OAuth side of the admission record and its presence binding.
    fn oauth_admission(&self) -> Option<OAuthAdmissionV1> {
        self.oauth.as_ref().map(|oauth| OAuthAdmissionV1 {
            client_id: oauth.client_id.clone(),
            redirect_host: oauth.redirect_host.clone(),
        })
    }

    fn redirect_host(&self) -> Option<&str> {
        self.oauth
            .as_ref()
            .map(|oauth| oauth.redirect_host.as_str())
    }

    /// When a pending application disappears.
    fn expires_unix_ms(&self) -> u64 {
        self.applied_at_unix_ms.saturating_add(ADMISSION_HOLD_MS)
    }

    /// Local client labels are the owner's choice for an OAuth loopback
    /// destination. A direct application cannot establish that destination.
    /// None of the labels attest to the caller or enlarge its grant.
    fn provider_refusal(&self, provider: &str) -> Option<&'static str> {
        let host = self.redirect_host();
        if MAC_CLIENTS.contains(&provider) {
            return (!host.is_some_and(loopback_host)).then_some("provider_requires_loopback");
        }
        (host.is_none_or(loopback_host) && !matches!(provider, "local_test" | "other"))
            .then_some("provider_not_allowed_for_loopback")
    }

    /// The application as the owner sees it, with the exact presence request
    /// its approval needs at `grant_epoch`. Never a secret, a code or the
    /// confirmation value.
    fn to_json(&self, grant_epoch: Option<u64>) -> Value {
        json!({
            "admission_id": self.admission_id, "state": "pending",
            // Typed by the applicant (or its OAuth registration) and never
            // checked: shown as such.
            "client_name_as_typed": self.client_name,
            "client_name_verified": false,
            "via": self.via.as_str(),
            "oauth_client_id": self.oauth.as_ref().map(|oauth| &oauth.client_id),
            "redirect_host": self.redirect_host(),
            // What the client asked for, and whether that includes
            // offline_access (a refresh token that outlives the access
            // token, #449 review).
            "oauth_scope": self.oauth.as_ref().map(|oauth| &oauth.scope),
            "oauth_offline": self.oauth.as_ref().map(|oauth| oauth.offline),
            "invitation_id": self.invitation_id, "invitation_label": self.label,
            "task_id": self.task_id,
            "role": self.role, "operations": self.operations,
            "applied_at_unix_ms": self.applied_at_unix_ms,
            "expires_unix_ms": self.expires_unix_ms(),
            "connection_id": self.connection_id,
            "subject_id": self.subject_id,
            "grant_expires_at_unix_ms": self.grant_expires_at_unix_ms,
            // It names the Task's grant epoch now; it no longer matches once
            // another change of the grants lands.
            "owner_presence_request": grant_epoch
                .map_or(Value::Null, |epoch| self.binding(epoch).request()),
        })
    }

    /// `admit_resident` (contract 9) for this application into its Task at
    /// `grant_epoch` (the Task's, before the admission), as the runtime
    /// builds it and checks the admission's record against: never assembled
    /// here. The admission ID is new for every application, and the runtime
    /// refuses one it recorded before.
    fn binding(&self, grant_epoch: u64) -> PresenceBinding {
        resident::admission_binding(
            &self.task_id,
            grant_epoch,
            &self.admission_id,
            &self.connection_id,
            self.role,
            &self.operations,
            self.grant_expires_at_unix_ms,
            self.oauth_admission().as_ref(),
        )
    }
}

enum Decision {
    Pending,
    /// The owner's approval is being recorded.
    Approving,
    /// The runtime's answer to the owner's approval was lost and the record
    /// could not be read: neither approved nor refused. The record decides
    /// once it can be read ([`HostApi::settle_unanswered`]).
    Unanswered(Box<Prepared>),
    Denied,
    Approved {
        /// Fetchable while `Some`: until the delivery window closes or the
        /// connection first uses a token.
        credential: Option<Issued>,
        grant_epoch: u64,
        writer_epoch: u64,
        approved_at_unix_ms: u64,
        delivered: bool,
        /// Why the credential can no longer be fetched.
        dropped: Option<&'static str>,
    },
}

/// What an approval had made before its record: the connection's first
/// credential, or the work added to a connection, and the names it gives.
struct Prepared {
    credential: Option<Issued>,
    /// The work was added to its connection by this approval (H7).
    added: bool,
    display_name: String,
    provider: String,
    approved_at_unix_ms: u64,
}

struct Admission {
    application: Application,
    poll_secret_sha256: [u8; 32],
    decision: Decision,
}

impl Admission {
    /// Pending and denied applications are held from their application, an
    /// approved one also for the whole delivery window of its approval.
    fn held(&self, now: u64) -> bool {
        let applied = self.application.expires_unix_ms();
        match &self.decision {
            Decision::Approving | Decision::Unanswered(_) => true,
            Decision::Approved {
                approved_at_unix_ms,
                ..
            } => now < applied.max(approved_at_unix_ms.saturating_add(CREDENTIAL_DELIVERY_MS)),
            Decision::Pending | Decision::Denied => now < applied,
        }
    }

    /// Drops a credential that can no longer be fetched: the delivery
    /// window closed.
    fn expire_delivery(&mut self, now: u64) {
        if let Decision::Approved {
            credential,
            approved_at_unix_ms,
            dropped,
            ..
        } = &mut self.decision
            && credential.is_some()
            && now >= approved_at_unix_ms.saturating_add(CREDENTIAL_DELIVERY_MS)
        {
            *credential = None;
            *dropped = Some("delivery_window_closed");
        }
    }
}

/// How an application ended in this run, for the owner's screen (H2).
struct Decided {
    application: Application,
    /// `approved`, `denied`, `expired`, or `revoked` (recorded and revoked
    /// at once, its connection having been revoked meanwhile).
    decision: &'static str,
    decided_unix_ms: u64,
    display_name: Option<String>,
    provider: Option<String>,
}

impl Decided {
    fn to_json(&self) -> Value {
        let application = &self.application;
        json!({
            "admission_id": application.admission_id, "decision": self.decision,
            "decided_unix_ms": self.decided_unix_ms, "via": application.via.as_str(),
            "task_id": application.task_id, "subject_id": application.subject_id,
            "connection_id": application.connection_id,
            "client_name_as_typed": application.client_name,
            "display_name": self.display_name, "provider": self.provider,
            "redirect_host": application.redirect_host(),
            "invitation_id": application.invitation_id,
        })
    }
}

#[derive(Default)]
struct Waiting {
    invitations: Vec<Invitation>,
    /// The last invitations of this run that ended, oldest first; their
    /// codes' digests are gone.
    ended: Vec<Invitation>,
    admissions: Vec<Admission>,
    /// The last decisions of this run, oldest first.
    decided: Vec<Decided>,
    /// Browsers waiting through OAuth for an approval (#448 part 2).
    authorizations: Vec<oauth::Authorization>,
}

impl Waiting {
    /// Moves what ended by now out of the way; whether anything the owner's
    /// screen shows changed.
    fn purge(&mut self, now: u64) -> bool {
        let (open, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut self.invitations)
            .into_iter()
            .partition(|invitation| invitation.open(now));
        self.invitations = open;
        let mut changed = !ended.is_empty();
        self.ended.extend(ended.into_iter().map(|mut invitation| {
            invitation.code_sha256 = [0; 32];
            invitation
        }));
        let past = self.ended.len().saturating_sub(MAX_ENDED_INVITATIONS);
        self.ended.drain(..past);
        let (held, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.admissions)
            .into_iter()
            .partition(|admission| admission.held(now));
        self.admissions = held;
        for admission in gone {
            if matches!(admission.decision, Decision::Pending) {
                changed = true;
                self.decide(admission.application, "expired", now, None);
            }
        }
        oauth::retain_live(&mut self.authorizations, now);
        for admission in &mut self.admissions {
            admission.expire_delivery(now);
        }
        changed
    }

    /// Remembers how an application ended (`named`: the name and provider
    /// the owner gave it).
    fn decide(
        &mut self,
        mut application: Application,
        decision: &'static str,
        now: u64,
        named: Option<(&str, &str)>,
    ) {
        // Decided, its confirmation value is compared with nothing any more.
        if let Some(oauth) = &mut application.oauth {
            oauth.confirmation = None;
        }
        self.decided.push(Decided {
            application,
            decision,
            decided_unix_ms: now,
            display_name: named.map(|(name, _)| name.to_string()),
            provider: named.map(|(_, provider)| provider.to_string()),
        });
        let past = self.decided.len().saturating_sub(MAX_DECIDED);
        self.decided.drain(..past);
    }

    /// The applications that wait for the owner's decision.
    fn pending(&self) -> impl Iterator<Item = &Admission> {
        self.admissions
            .iter()
            .filter(|admission| matches!(admission.decision, Decision::Pending))
    }

    /// The connection used a token (`used`) or the owner revoked it
    /// (`revoked`): its credential is not handed out again.
    fn drop_credential(&mut self, connection_id: &str, reason: &'static str) {
        for admission in &mut self.admissions {
            if admission.application.connection_id != connection_id {
                continue;
            }
            if let Decision::Approved {
                credential,
                dropped,
                ..
            } = &mut admission.decision
                && credential.take().is_some()
            {
                *dropped = Some(reason);
            }
        }
    }

    fn admission(&mut self, admission_id: &str) -> Option<&mut Admission> {
        self.admissions
            .iter_mut()
            .find(|admission| admission.application.admission_id == admission_id)
    }
}

// ------------------------------------------------------------------ what this run saw

/// A stage of what reached the entrance (H2). It names nobody: no address,
/// code, token, state or query; the redirect host only where a client
/// registered it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Description,
    UnauthorizedMcp,
    Metadata,
    Registered,
    RegistrationRefused,
    AuthorizeOpened,
    WrongCode,
    Limited,
    TokenIssued,
    Initialized,
    FirstCall,
}

impl Stage {
    fn as_str(self) -> &'static str {
        match self {
            Self::Description => "description",
            Self::UnauthorizedMcp => "unauthorized_mcp",
            Self::Metadata => "metadata",
            Self::Registered => "registered",
            Self::RegistrationRefused => "registration_refused",
            Self::AuthorizeOpened => "authorize_opened",
            Self::WrongCode => "wrong_code",
            Self::Limited => "limited",
            Self::TokenIssued => "token_issued",
            Self::Initialized => "initialized",
            Self::FirstCall => "first_call",
        }
    }
}

struct Activity {
    stage: Stage,
    /// The request carried the relay's proof of its source.
    via_relay_proof: bool,
    redirect_host: Option<String>,
    reason: Option<&'static str>,
    count: u64,
    first_unix_ms: u64,
    last_unix_ms: u64,
}

/// What this run saw of one connection. Nothing of it is stored.
#[derive(Clone, Copy, Default)]
struct Contact {
    /// Its first tokens were handed out in this run.
    first_token_unix_ms: Option<u64>,
    initialized_unix_ms: Option<u64>,
    first_contact_unix_ms: Option<u64>,
    last_contact_unix_ms: Option<u64>,
    /// The last contact the revision rose for.
    announced_unix_ms: u64,
}

#[derive(Default)]
struct RunFacts {
    activity: Vec<Activity>,
    contacts: HashMap<String, Contact>,
    /// When this run accepted an operation, by Task and event sequence (H8).
    observed: BTreeMap<String, BTreeMap<u64, u64>>,
    /// The changed files of a saved candidate, by Task: its head and count.
    changed_files: HashMap<String, (String, u64)>,
    /// The owner screen's last `closing` answer.
    closing: bool,
    /// The desktop feeder's last read (H10) and the run code it named.
    desktop_read: Option<(u64, Option<String>)>,
}

impl RunFacts {
    fn contact(&mut self, connection_id: &str) -> &mut Contact {
        // As many as there can be connections; the one longest silent goes.
        if self.contacts.len() >= MAX_CONNECTIONS
            && !self.contacts.contains_key(connection_id)
            && let Some(oldest) = self
                .contacts
                .iter()
                .min_by_key(|(_, contact)| {
                    contact.last_contact_unix_ms.or(contact.first_token_unix_ms)
                })
                .map(|(connection_id, _)| connection_id.clone())
        {
            self.contacts.remove(&oldest);
        }
        self.contacts.entry(connection_id.to_string()).or_default()
    }

    /// Counts one event of a stage; whether it is the first of its row.
    fn note(
        &mut self,
        stage: Stage,
        via_relay_proof: bool,
        redirect_host: Option<&str>,
        reason: Option<&'static str>,
        now: u64,
    ) -> bool {
        let same = |row: &Activity, host: Option<&str>| {
            row.stage == stage
                && row.via_relay_proof == via_relay_proof
                && row.redirect_host.as_deref() == host
                && row.reason == reason
        };
        let known =
            |rows: &[Activity], host: Option<&str>| rows.iter().position(|row| same(row, host));
        let named = self
            .activity
            .iter()
            .filter(|row| row.redirect_host.is_some())
            .count();
        // A host is any text a client registered: their rows are bounded.
        let host = redirect_host.filter(|host| {
            named < MAX_ACTIVITY_HOST_ROWS || known(&self.activity, Some(host)).is_some()
        });
        if let Some(index) = known(&self.activity, host) {
            let row = &mut self.activity[index];
            row.count = row.count.saturating_add(1);
            row.last_unix_ms = now;
            return false;
        }
        if self.activity.len() >= MAX_ACTIVITY_ROWS {
            return false;
        }
        self.activity.push(Activity {
            stage,
            via_relay_proof,
            redirect_host: host.map(str::to_string),
            reason,
            count: 1,
            first_unix_ms: now,
            last_unix_ms: now,
        });
        true
    }
}

// ------------------------------------------------------------------ the entrance

/// The resident entrance's state in one host API.
pub(super) struct ResidentEntrance {
    directory: PathBuf,
    identity: Result<Identity, &'static str>,
    target_nonce: String,
    generation_nonce: [u8; 8],
    generation: Generation,
    clock: Clock,
    listen: Option<SocketAddr>,
    rate_limit: u32,
    /// Test only: `interact` is answered `accepted` and completed later.
    synthetic: Option<Duration>,
    waiting: Mutex<Waiting>,
    credentials: Mutex<Result<CredentialFileV1, &'static str>>,
    windows: Mutex<HashMap<String, (u64, u32)>>,
    /// The entrance as the outside reaches it (`--resident-public-url`): the
    /// OAuth issuer. None: the loopback listener's own address.
    public_url: Option<String>,
    /// OAuth clients registered with DCR (`<state>/resident/oauth_clients.json`).
    clients: Mutex<Result<Vec<oauth::ClientV1>, &'static str>>,
    /// The MCP protocol version each connection's last `initialize` agreed.
    mcp_versions: Mutex<HashMap<String, &'static str>>,
    /// Wrong invitation codes typed into the OAuth authorization page, by
    /// client: (window start, count). A client with too many waits; an
    /// invitation is never used up by them (#448 review).
    oauth_wrong_codes: Mutex<HashMap<String, (u64, u32)>>,
    /// The key a relay proves its source header with
    /// (`--resident-relay-secret-file`). Without it, or without a valid
    /// proof, a request is the loopback's own.
    relay_proof_key: Option<[u8; 32]>,
    /// The owner closed the entrance for the rest of this run (H6). Every
    /// request that could record something holds it shared while it is
    /// answered: once a close answers, none is under way.
    closed: RwLock<bool>,
    /// What this run saw, for the owner's screen only. Memory only.
    facts: Mutex<RunFacts>,
    /// Rises with every change the owner's roster shows (H1); 1 at the start.
    revision: AtomicU64,
}

impl ResidentEntrance {
    /// The entrance of the server whose state directory is `state_dir`. A
    /// directory or file that cannot be trusted makes it unavailable (shown
    /// on /context); it never stops the owner's API.
    pub(super) fn open(state_dir: &Path) -> Result<Self, String> {
        let clock = Clock::default();
        let now = clock.now();
        let directory = state_dir.join(RESIDENT_DIR);
        let identity = installation(&directory, now);
        let credentials = match &identity {
            Ok(identity) => load_credentials(&directory, &identity.audience),
            Err(reason) => Err(*reason),
        };
        let clients = match &identity {
            Ok(_) => oauth::load_clients(&directory),
            Err(reason) => Err(*reason),
        };
        let generation_nonce = os_random::<8>()?;
        let nonce = code(CODE_CHARS)?;
        Ok(Self {
            directory,
            identity,
            target_nonce: format!("{}-{}", &nonce[..4], &nonce[4..]),
            generation_nonce,
            generation: Generation::new(
                now,
                &generation_nonce,
                DEFAULT_GENERATION_MS,
                DEFAULT_GENERATION_REQUESTS,
            ),
            clock,
            listen: None,
            rate_limit: DEFAULT_RATE_LIMIT_PER_MINUTE,
            synthetic: None,
            waiting: Mutex::default(),
            credentials: Mutex::new(credentials),
            windows: Mutex::default(),
            public_url: None,
            clients: Mutex::new(clients),
            mcp_versions: Mutex::default(),
            oauth_wrong_codes: Mutex::default(),
            relay_proof_key: None,
            closed: RwLock::new(false),
            facts: Mutex::default(),
            revision: AtomicU64::new(1),
        })
    }

    /// Something the owner's roster shows changed (H1).
    fn changed(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// The invitations and applications as of `now`.
    fn waiting_now(&self, now: u64) -> MutexGuard<'_, Waiting> {
        let mut waiting = lock(&self.waiting);
        if waiting.purge(now) {
            self.changed();
        }
        waiting
    }

    /// Whether the owner closed the entrance; held, it cannot change.
    fn gate(&self) -> RwLockReadGuard<'_, bool> {
        self.closed
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn note(
        &self,
        stage: Stage,
        via_relay_proof: bool,
        redirect_host: Option<&str>,
        reason: Option<&'static str>,
        now: u64,
    ) {
        let first = lock(&self.facts).note(stage, via_relay_proof, redirect_host, reason, now);
        if first {
            self.changed();
        }
    }

    /// An authenticated request of a connection (contract 12, every bearer
    /// request passes here): when it was first and last heard of in this run.
    fn note_contact(&self, connection_id: &str, via_relay_proof: bool, now: u64) {
        let (first, announce) = {
            let mut facts = lock(&self.facts);
            let contact = facts.contact(connection_id);
            let first = contact.first_contact_unix_ms.is_none();
            contact.first_contact_unix_ms.get_or_insert(now);
            contact.last_contact_unix_ms = Some(now);
            let announce = first
                || now
                    >= contact
                        .announced_unix_ms
                        .saturating_add(CONTACT_REVISION_MS);
            if announce {
                contact.announced_unix_ms = now;
            }
            (first, announce)
        };
        if first {
            self.note(Stage::FirstCall, via_relay_proof, None, None, now);
        }
        if announce {
            self.changed();
        }
    }

    /// A connection's first tokens were handed out.
    fn note_token(&self, connection_id: &str, via_relay_proof: bool, now: u64) {
        lock(&self.facts)
            .contact(connection_id)
            .first_token_unix_ms
            .get_or_insert(now);
        self.note(Stage::TokenIssued, via_relay_proof, None, None, now);
        self.changed();
    }

    /// When this run accepted the operation of event `sequence` (H8).
    fn note_accepted(&self, task_id: &str, sequence: u64, now: u64) {
        let mut facts = lock(&self.facts);
        if facts.observed.len() >= MAX_OBSERVED_TASKS
            && !facts.observed.contains_key(task_id)
            && let Some(oldest) = facts
                .observed
                .iter()
                .min_by_key(|(_, times)| times.values().last().copied())
                .map(|(task_id, _)| task_id.clone())
        {
            facts.observed.remove(&oldest);
        }
        let times = facts.observed.entry(task_id.to_string()).or_default();
        times.entry(sequence).or_insert(now);
        while times.len() > MAX_OBSERVED_PER_TASK {
            times.pop_first();
        }
    }

    fn describe_url(&self) -> Option<String> {
        self.listen
            .map(|address| format!("http://{address}/.well-known/kagiroi-resident"))
    }

    /// A request's window: fixed one-minute windows per connection, per
    /// application and per invitation, never one shared by every client.
    fn window(&self, key: &str, now: u64) -> Result<(), Answer> {
        self.rate(key, now).map_err(|wait| self.limited(now, wait))
    }

    /// One request of the residents' budget, taken once a request is
    /// authenticated and inside its window. Used up, it closes the
    /// residents' listener until the next generation; the owner's listener
    /// and the generation go on.
    fn spend(&self, now: u64) -> Result<(), Answer> {
        if self.generation.count() {
            Ok(())
        } else {
            Err(self.refusal(now, Code::GenerationLifetimeInsufficient, Reply::default()))
        }
    }

    /// Fixed one-minute windows by key. `Err` holds the seconds until the
    /// window ends.
    fn rate(&self, key: &str, now: u64) -> Result<(), u64> {
        self.rate_with(key, self.rate_limit, now)
    }

    /// `rate` with a limit of its own (OAuth registrations).
    fn rate_with(&self, key: &str, limit: u32, now: u64) -> Result<(), u64> {
        let mut windows = lock(&self.windows);
        if windows.len() > 1024 {
            windows.retain(|_, (start, _)| now < start.saturating_add(RATE_WINDOW_MS));
        }
        let window = windows.entry(key.to_string()).or_insert((now, 0));
        if now >= window.0.saturating_add(RATE_WINDOW_MS) || now < window.0 {
            *window = (now, 0);
        }
        if window.1 >= limit {
            let wait = window.0.saturating_add(RATE_WINDOW_MS).saturating_sub(now);
            return Err(wait.div_ceil(1000).max(1));
        }
        window.1 += 1;
        Ok(())
    }

    fn store(&self, file: &CredentialFileV1) -> Result<(), &'static str> {
        let bytes = serde_json::to_vec_pretty(file).map_err(|_| "credentials_encode")?;
        if bytes.len() as u64 > MAX_STORE_BYTES {
            return Err("credentials_too_large");
        }
        private_directory(&self.directory)?;
        replace_private(&self.directory, CREDENTIALS_FILE, &bytes)
    }

    /// Applies `change` to a copy of the credential file and keeps the copy
    /// only once it is stored; the owner's roster changes with it.
    fn update<T>(
        &self,
        change: impl FnOnce(&mut CredentialFileV1) -> Result<T, Code>,
    ) -> Result<T, Code> {
        let mut held = lock(&self.credentials);
        let file = held.as_mut().map_err(|_| Code::PersistenceFailed)?;
        let mut next = file.clone();
        let answer = change(&mut next)?;
        self.store(&next).map_err(|_| Code::PersistenceFailed)?;
        *file = next;
        self.changed();
        Ok(answer)
    }

    /// The connection and subject of a live access token whose connection
    /// is not revoked and whose tokens are for `resource` (an OAuth
    /// connection's MCP resource) or, with none, for the resident HTTP
    /// operations.
    fn authenticate(
        &self,
        token: &str,
        now: u64,
        resource: Option<&str>,
    ) -> Result<ResidentPrincipal, Code> {
        let digest = sha256_hex(token);
        let held = lock(&self.credentials);
        let file = held.as_ref().map_err(|_| Code::PersistenceFailed)?;
        file.connections
            .iter()
            .find(|connection| {
                connection.revoked.is_none()
                    && audience_matches(connection, resource)
                    && connection
                        .access_tokens
                        .iter()
                        .any(|token| token.sha256 == digest && now < token.expires_at_unix_ms)
            })
            .and_then(|connection| {
                ResidentPrincipal::new(&connection.connection_id, &connection.subject_id).ok()
            })
            .ok_or(Code::Unauthenticated)
    }

    /// A new connection for an approved application. One that applied with
    /// an invitation gets its first tokens now, fetched with its poll
    /// secret; one that came through OAuth gets none: the client redeems
    /// its authorization code for them.
    fn issue(
        &self,
        application: &Application,
        display_name: &str,
        provider: &str,
        now: u64,
    ) -> Result<Option<Issued>, Code> {
        let mut connection = ConnectionV1 {
            connection_id: application.connection_id.clone(),
            subject_id: application.subject_id.clone(),
            client_name: application.client_name.clone(),
            display_name: display_name.into(),
            provider: provider.into(),
            tasks: vec![application.task_id.clone()],
            created_at_unix_ms: now,
            revoked: None,
            access_tokens: Vec::new(),
            refresh_token: None,
            used_refresh_tokens: Vec::new(),
            previous_refresh: None,
            oauth: application.oauth.as_ref().map(|oauth| OAuthConnectionV1 {
                client_id: oauth.client_id.clone(),
                resource: oauth.resource.clone(),
                scope: oauth.scope.clone(),
                offline: oauth.offline,
            }),
        };
        let issued = if application.oauth.is_some() {
            None
        } else {
            // Until its first delivery the access token is held to the end
            // of the delivery window and its lifetime; delivery sets it
            // from then.
            let provisional = now.saturating_add(CREDENTIAL_DELIVERY_MS + ACCESS_TOKEN_TTL_MS);
            let issued = Issued::new(now, provisional).map_err(|_| Code::PersistenceFailed)?;
            let (access, refresh) = issued.digests();
            connection.access_tokens.push(access);
            connection.refresh_token = Some(refresh);
            Some(issued)
        };
        self.update(|file| {
            if file.connections.iter().any(|other| {
                other.connection_id == connection.connection_id
                    || other.subject_id == connection.subject_id
            }) {
                return Err(Code::RequestConflict);
            }
            if file.connections.len() >= MAX_CONNECTIONS {
                // The oldest revoked connection makes room; live ones never do.
                let oldest = file
                    .connections
                    .iter()
                    .position(|other| other.revoked.is_some())
                    .ok_or(Code::BudgetExhausted)?;
                file.connections.remove(oldest);
            }
            file.connections.push(connection);
            Ok(())
        })?;
        Ok(issued)
    }

    /// The first delivery of an access token starts its lifetime.
    fn start_access_lifetime(
        &self,
        connection_id: &str,
        access_sha256: &str,
        expires_at_unix_ms: u64,
    ) -> Result<(), Code> {
        self.update(|file| {
            let token = file
                .connections
                .iter_mut()
                .filter(|connection| {
                    connection.connection_id == connection_id && connection.revoked.is_none()
                })
                .flat_map(|connection| connection.access_tokens.iter_mut())
                .find(|token| token.sha256 == access_sha256)
                .ok_or(Code::Unauthenticated)?;
            token.expires_at_unix_ms = expires_at_unix_ms;
            Ok(())
        })
    }

    /// The live connection a refresh token would rotate (its current one, or
    /// the previous one within its grace) for `client` (an OAuth client and
    /// resource, or none for the resident token endpoint), before anything
    /// is changed.
    fn refresh_target(
        &self,
        token: &str,
        now: u64,
        client: Option<(&str, &str)>,
    ) -> Option<String> {
        let digest = sha256_hex(token);
        let held = lock(&self.credentials);
        held.as_ref()
            .ok()?
            .connections
            .iter()
            .find(|connection| {
                connection.revoked.is_none()
                    && client_matches(connection, client)
                    && (connection
                        .refresh_token
                        .as_ref()
                        .is_some_and(|current| current.sha256 == digest)
                        || connection
                            .previous_refresh
                            .as_ref()
                            .is_some_and(|previous| {
                                previous.sha256 == digest
                                    && !previous.retried
                                    && now
                                        < previous
                                            .rotated_at_unix_ms
                                            .saturating_add(REFRESH_GRACE_MS)
                            }))
            })
            .map(|connection| connection.connection_id.clone())
    }

    /// The owner's view of the connections: no token, no digest.
    /// `recorded` is the host a connection's recorded admission names.
    fn connections(
        &self,
        now: u64,
        recorded: impl Fn(&ConnectionV1) -> Option<String>,
    ) -> Result<Vec<Value>, Code> {
        let versions = lock(&self.mcp_versions).clone();
        let contacts = lock(&self.facts).contacts.clone();
        let resource = self.resource();
        let held = lock(&self.credentials);
        let file = held.as_ref().map_err(|_| Code::PersistenceFailed)?;
        Ok(file
            .connections
            .iter()
            .map(|connection| {
                let contact = contacts
                    .get(&connection.connection_id)
                    .copied()
                    .unwrap_or_default();
                json!({
                    "connection_id": connection.connection_id,
                    "subject_id": connection.subject_id,
                    "client_name_as_typed": connection.client_name,
                    "client_name_verified": false,
                    "display_name": connection.display_name,
                    "provider": connection.provider, "provider_verified": false,
                    "tasks": connection.tasks,
                    "created_at_unix_ms": connection.created_at_unix_ms,
                    "revoked": connection.revoked,
                    "live_access_tokens": connection.access_tokens.iter()
                        .filter(|token| now < token.expires_at_unix_ms).count(),
                    "refresh_expires_at_unix_ms": connection.refresh_token.as_ref()
                        .map(|token| token.expires_at_unix_ms),
                    // Approved and never given a token: an OAuth client that
                    // has not redeemed its authorization code yet. A token
                    // once issued stays listed until the next one replaces it.
                    "awaiting_first_token": connection.revoked.is_none()
                        && connection.access_tokens.is_empty()
                        && connection.refresh_token.is_none()
                        && connection.used_refresh_tokens.is_empty(),
                    "oauth": connection.oauth.as_ref().map(|oauth| json!({
                        "client_id": oauth.client_id, "resource": oauth.resource,
                        "scope": oauth.scope, "offline": oauth.offline,
                    })),
                    "mcp_protocol_version": versions.get(&connection.connection_id),
                    "flow": if connection.oauth.is_some() { "oauth" } else { "direct" },
                    "redirect_host": recorded(connection),
                    // Whether its tokens are for the base this entrance now
                    // names: a changed base makes them unusable.
                    "base_matches_current": connection.oauth.as_ref()
                        .zip(resource.as_ref())
                        .map(|(oauth, resource)| oauth.resource == *resource),
                    "refresh_used": !connection.used_refresh_tokens.is_empty(),
                    "first_task_id": connection.tasks.first(),
                    // Of this run only: nothing of it is stored.
                    "first_token_unix_ms": contact.first_token_unix_ms,
                    "delivered": contact.first_token_unix_ms.is_some(),
                    "initialized_unix_ms": contact.initialized_unix_ms,
                    "first_contact_unix_ms": contact.first_contact_unix_ms,
                    "last_contact_unix_ms": contact.last_contact_unix_ms,
                })
            })
            .collect())
    }

    /// A connection as stored; None when there is none of that ID.
    fn connection(&self, connection_id: &str) -> Result<Option<ConnectionV1>, Code> {
        let held = lock(&self.credentials);
        let file = held.as_ref().map_err(|_| Code::PersistenceFailed)?;
        Ok(file
            .connections
            .iter()
            .find(|connection| connection.connection_id == connection_id)
            .cloned())
    }

    /// Adds a work to a live connection before its admission is recorded
    /// (H7), so that a revoke from now on reaches it. Whether it was added
    /// now; `not_found_or_forbidden` when the connection is gone or revoked.
    fn add_task(&self, connection_id: &str, task_id: &str) -> Result<bool, Code> {
        self.update(|file| {
            let connection = file
                .connections
                .iter_mut()
                .find(|connection| {
                    connection.connection_id == connection_id && connection.revoked.is_none()
                })
                .ok_or(Code::NotFoundOrForbidden)?;
            if connection.tasks.iter().any(|known| known == task_id) {
                return Ok(false);
            }
            if connection.tasks.len() >= MAX_CONNECTION_TASKS {
                return Err(Code::BudgetExhausted);
            }
            connection.tasks.push(task_id.to_string());
            Ok(true)
        })
    }

    /// Takes back a work whose admission was not recorded.
    fn remove_task(&self, connection_id: &str, task_id: &str) {
        let _ = self.update(|file| {
            for connection in &mut file.connections {
                if connection.connection_id == connection_id {
                    connection.tasks.retain(|known| known != task_id);
                }
            }
            Ok(())
        });
    }

    /// Forgets a connection that never received a grant.
    fn forget(&self, connection_id: &str) {
        let _ = self.update(|file| {
            file.connections
                .retain(|connection| connection.connection_id != connection_id);
            Ok(())
        });
    }

    /// Rotates a refresh token: the old one dies, a new access and refresh
    /// token are issued. The token the last rotation replaced is taken once
    /// more within `REFRESH_GRACE_MS` while its successor is unused (a lost
    /// answer): the successor and the live access tokens die and new ones are
    /// issued. Grants and Task deadlines are never touched.
    ///
    /// `client` is the OAuth client and resource a token endpoint rotates
    /// for, or none for the resident token endpoint: a refresh token of
    /// another kind of connection is not rotated there.
    fn refresh(
        &self,
        token: &str,
        now: u64,
        client: Option<(&str, &str)>,
    ) -> Result<Refreshed, Code> {
        let digest = sha256_hex(token);
        let issued = Issued::new(now, now.saturating_add(ACCESS_TOKEN_TTL_MS))
            .map_err(|_| Code::PersistenceFailed)?;
        let (access, refresh) = issued.digests();
        let reused = self.update(|file| {
            let current = file.connections.iter().position(|connection| {
                connection.revoked.is_none()
                    && client_matches(connection, client)
                    && connection
                        .refresh_token
                        .as_ref()
                        .is_some_and(|current| current.sha256 == digest)
            });
            let retry = file.connections.iter().position(|connection| {
                connection.revoked.is_none()
                    && client_matches(connection, client)
                    && connection
                        .previous_refresh
                        .as_ref()
                        .is_some_and(|previous| {
                            previous.sha256 == digest
                                && !previous.retried
                                && now
                                    < previous.rotated_at_unix_ms.saturating_add(REFRESH_GRACE_MS)
                        })
            });
            let index = match (current, retry) {
                (Some(index), _) => {
                    let connection = &mut file.connections[index];
                    if connection
                        .refresh_token
                        .as_ref()
                        .is_some_and(|current| now >= current.expires_at_unix_ms)
                    {
                        return Err(Code::Unauthenticated);
                    }
                    push_used(connection, digest.clone());
                    connection.previous_refresh = Some(PreviousRefreshV1 {
                        sha256: digest.clone(),
                        rotated_at_unix_ms: now,
                        retried: false,
                    });
                    index
                }
                (None, Some(index)) => {
                    // The retry of a rotation whose answer was lost: what it
                    // issued dies, and only this one retry is taken.
                    let connection = &mut file.connections[index];
                    if let Some(successor) = connection.refresh_token.take() {
                        push_used(connection, successor.sha256);
                    }
                    connection.access_tokens.clear();
                    if let Some(previous) = connection.previous_refresh.as_mut() {
                        previous.retried = true;
                    }
                    index
                }
                (None, None) => {
                    return file
                        .connections
                        .iter()
                        .find(|connection| connection.used_refresh_tokens.contains(&digest))
                        .map(|connection| Some(connection.connection_id.clone()))
                        .ok_or(Code::Unauthenticated);
                }
            };
            let connection = &mut file.connections[index];
            connection
                .access_tokens
                .retain(|live| now < live.expires_at_unix_ms);
            connection.access_tokens.push(access);
            while connection.access_tokens.len() > MAX_ACCESS_TOKENS {
                connection.access_tokens.remove(0);
            }
            connection.refresh_token = Some(refresh);
            Ok(None)
        })?;
        Ok(match reused {
            Some(connection_id) => Refreshed::Reused(connection_id),
            None => Refreshed::Issued(issued),
        })
    }

    /// Kills every token of a connection at once; its subject and Tasks, or
    /// None when there is no such connection. A connection revoked before
    /// keeps the reason it was revoked for: it is reported, never replaced.
    fn revoke_tokens(&self, connection_id: &str, reason: &str) -> Result<Option<Revocation>, Code> {
        {
            let held = lock(&self.credentials);
            let file = held.as_ref().map_err(|_| Code::PersistenceFailed)?;
            match file
                .connections
                .iter()
                .find(|connection| connection.connection_id == connection_id)
            {
                None => return Ok(None),
                Some(connection) if connection.revoked.is_some() => {
                    return Ok(Some(Revocation::of(connection)));
                }
                Some(_) => {}
            }
        }
        self.update(|file| {
            let Some(connection) = file
                .connections
                .iter_mut()
                .find(|connection| connection.connection_id == connection_id)
            else {
                return Ok(None);
            };
            // Revoked meanwhile: as found, nothing replaced.
            let found = Revocation::of(connection);
            if found.earlier.is_none() {
                connection.revoked = Some(reason.into());
                connection.access_tokens.clear();
                connection.previous_refresh = None;
                if let Some(refresh) = connection.refresh_token.take() {
                    push_used(connection, refresh.sha256);
                }
            }
            Ok(Some(found))
        })
    }

    fn connection_tasks(&self, connection_id: &str) -> Vec<String> {
        let held = lock(&self.credentials);
        held.as_ref()
            .ok()
            .and_then(|file| {
                file.connections
                    .iter()
                    .find(|connection| connection.connection_id == connection_id)
            })
            .map(|connection| connection.tasks.clone())
            .unwrap_or_default()
    }

    /// The response of contract 6.2: every field present, the generation in
    /// every answer.
    fn reply(&self, now: u64, status: &str, reply: Reply, error: Option<ResidentError>) -> Value {
        let (task_state, external_status, event_sequence) = match reply.task {
            Some((state, external, sequence)) => (state, external, json!(sequence)),
            None => (Value::Null, Value::Null, Value::Null),
        };
        json!({
            "schema": resident::RESPONSE_SCHEMA, "status": status,
            "request_id": reply.request_id, "operation_id": reply.operation_id,
            "task_id": reply.task_id, "task_state": task_state,
            "external_status": external_status, "event_sequence": event_sequence,
            "location": resident::LOCATION, "scope": resident::SCOPE,
            "result": reply.result,
            "result_refs": if reply.result_refs.is_null() { json!([]) } else { reply.result_refs },
            "poll_after_ms": reply.poll_after_ms,
            "error": error.map(|error| error.to_json()),
            "generation": self.generation.view().to_json(now),
        })
    }

    /// A refusal: nothing was recorded (except that `persistence_failed`
    /// does not say whether a durable write happened).
    fn refusal(&self, now: u64, code: Code, reply: Reply) -> Answer {
        Answer {
            status: http_status(code),
            body: self.reply(now, "rejected", reply, Some(ResidentError::new(code))),
            retry_after_s: matches!(
                code,
                Code::ResourcesBusy | Code::GenerationLifetimeInsufficient
            )
            .then_some(1),
            challenge: (code == Code::Unauthenticated).then(|| INVALID_TOKEN.to_string()),
            headers: Vec::new(),
            raw: None,
        }
    }

    /// Too many requests in this window: `resources_busy`, retry after the wait.
    fn limited(&self, now: u64, wait_s: u64) -> Answer {
        let mut answer = self.refusal(now, Code::ResourcesBusy, Reply::default());
        answer.status = 429;
        answer.retry_after_s = Some(wait_s);
        answer
    }

    /// The well-known description: public, no Task data.
    fn public(&self, now: u64, identity: &Identity) -> Value {
        json!({
            "schema": ENTRANCE_SCHEMA, "contract": "SPEC-EXTERNAL-RESIDENT-V1",
            "operation_schema": resident::OPERATION_SCHEMA,
            "response_schema": resident::RESPONSE_SCHEMA,
            "describe_schema": resident::DESCRIBE_SCHEMA,
            "installation_id": identity.installation_id, "runtime_id": identity.runtime_id,
            "target_nonce": self.target_nonce, "generation": self.generation.view().to_json(now),
            "boot_id": null, "location": resident::LOCATION, "scope": resident::SCOPE,
            "auth": {
                "supported": ["invitation_admission", "oauth"],
                "oauth": self.oauth_description(),
                "token_type": "Bearer", "token_in": "authorization_header_only",
                "audience": identity.audience,
                "access_token_ttl_s": ACCESS_TOKEN_TTL_MS / 1000,
                "refresh_token": "rotating, single use; the one a rotation replaced is taken once more within 30 s while its successor is unused (a lost answer), any other used one presented revokes the whole connection",
                "credential_delivery_s": CREDENTIAL_DELIVERY_MS / 1000,
                "refresh_token_ttl_s": REFRESH_TOKEN_TTL_MS / 1000,
                "invitation": {"lifetime_s_max": MAX_INVITATION_LIFETIME_S, "uses": 1,
                               "code_chars": CODE_CHARS, "failures_max": MAX_INVITATION_FAILURES},
            },
            "operations": OperationKindV1::ALL,
            "mcp": self.mcp_description(),
            "endpoints": resident_endpoints(),
            "limits": {"max_request_body_bytes": MAX_BODY_BYTES, "requests_per_minute": self.rate_limit,
                       "windows": "one per connection (tokens), per application (its polls) and per invitation (its applications); the description has none",
                       "requests_per_generation": self.generation.max_requests,
                       "requests_counted": "requests that are authenticated and inside their window, on this listener only: a budget apart from the owner's, whose end closes this listener and never ends the server generation",
                       "max_events_page": 128, "duplicate_json_keys": "rejected",
                       "post_content_type": "application/json"},
            "acceptance_eligible": false, "release_proof": false,
        })
    }
}

/// The parts of a 6.2 response that differ from one answer to the next.
#[derive(Default)]
struct Reply {
    request_id: Option<String>,
    operation_id: Option<String>,
    task_id: Option<String>,
    /// The Task's state, external status and event sequence: only for a
    /// participant of that Task.
    task: Option<(Value, Value, u64)>,
    result: Value,
    result_refs: Value,
    poll_after_ms: Option<u64>,
}

fn http_status(code: Code) -> u16 {
    match code {
        Code::InvalidInput => 400,
        Code::Unauthenticated => 401,
        // Absent, another Task, revoked: one answer, no existence shown.
        Code::NotFoundOrForbidden => 404,
        Code::ResourcesBusy | Code::PersistenceFailed | Code::GenerationLifetimeInsufficient => 503,
        _ => 409,
    }
}

fn operation_status(state: OperationStateV1) -> &'static str {
    match state {
        OperationStateV1::Accepted | OperationStateV1::Started => "accepted",
        OperationStateV1::Unknown => "unknown",
        _ => "completed",
    }
}

/// A resident answer and the headers its status needs.
pub(super) struct Answer {
    status: u16,
    body: Value,
    retry_after_s: Option<u64>,
    challenge: Option<String>,
    /// More headers: a redirect's Location, a token answer's Pragma.
    headers: Vec<(&'static str, String)>,
    /// A body that is not this JSON value: a page of the authorization
    /// endpoint, or nothing at all.
    raw: Option<Raw>,
}

/// A body other than JSON, with what it is and the policy it is shown under.
struct Raw {
    content_type: Option<&'static str>,
    bytes: Vec<u8>,
    csp: &'static str,
}

impl Answer {
    fn ok(status: u16, body: Value) -> Self {
        Self {
            status,
            body,
            retry_after_s: None,
            challenge: None,
            headers: Vec::new(),
            raw: None,
        }
    }

    /// An answer with no body (an accepted notification, a redirect).
    fn empty(status: u16) -> Self {
        let mut answer = Self::ok(status, Value::Null);
        answer.raw = Some(Raw {
            content_type: None,
            bytes: Vec::new(),
            csp: NON_DOCUMENT_CSP,
        });
        answer
    }
}

fn write_answer(stream: &mut TcpStream, answer: &Answer) -> std::io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let (content_type, body, csp) = match &answer.raw {
        Some(raw) => (raw.content_type, raw.bytes.clone(), raw.csp),
        None => (
            Some("application/json; charset=utf-8"),
            serde_json::to_vec(&answer.body).expect("JSON value serialization"),
            NON_DOCUMENT_CSP,
        ),
    };
    let reason = match answer.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        302 => "Found",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Service Unavailable",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {csp}\r\n",
        answer.status,
        body.len()
    );
    if let Some(content_type) = content_type {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    for (name, value) in &answer.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(challenge) = &answer.challenge {
        head.push_str(&format!("WWW-Authenticate: {challenge}\r\n"));
    }
    if let Some(seconds) = answer.retry_after_s {
        head.push_str(&format!("Retry-After: {seconds}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)
}

enum Bearer<'a> {
    Missing,
    Malformed,
    Token(&'a str),
}

/// `Authorization: Bearer <token>`: the only place a token is read from.
fn bearer(request: &HttpRequest) -> Bearer<'_> {
    let Some(value) = request.headers.get("authorization") else {
        return Bearer::Missing;
    };
    match value.split_once(' ') {
        Some((scheme, token)) if scheme.eq_ignore_ascii_case("bearer") && token_shape(token) => {
            Bearer::Token(token)
        }
        _ => Bearer::Malformed,
    }
}

fn json_content(request: &HttpRequest) -> bool {
    matches!(
        request.headers.get("content-type").map(String::as_str),
        Some("application/json" | "application/json; charset=utf-8")
    )
}

/// `task_id=…&after=…&limit=…`: `task_id` once, the others at most once,
/// canonical decimal numbers, nothing else.
fn events_query(query: &str) -> Option<(String, Option<u64>, Option<u32>)> {
    let (mut task_id, mut after, mut limit) = (None, None, None);
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        let number = || -> Option<u64> {
            let canonical = !value.is_empty()
                && value.len() <= 20
                && (value == "0" || !value.starts_with('0'))
                && value.bytes().all(|byte| byte.is_ascii_digit());
            canonical.then(|| value.parse().ok()).flatten()
        };
        match key {
            "task_id" if task_id.is_none() && !value.is_empty() => {
                task_id = Some(value.to_string())
            }
            "after" if after.is_none() => after = Some(number()?),
            "limit" if limit.is_none() => limit = Some(u32::try_from(number()?).ok()?),
            _ => return None,
        }
    }
    Some((task_id?, after, limit))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApplicationRequestV1 {
    invitation_id: String,
    code: String,
    client_name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RefreshRequestV1 {
    grant_type: String,
    refresh_token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InvitationRequestV1 {
    task_id: String,
    role: ResidentRoleV1,
    operations: Vec<OperationKindV1>,
    #[serde(default)]
    expires_in_s: Option<u64>,
    /// `direct` (the default) or `oauth`.
    #[serde(default)]
    flow: InvitationFlow,
    /// Initial values for the approval (H5); they grant and bind nothing.
    #[serde(default)]
    label: Option<LabelV1>,
    /// When the grant ends: not after the Task's deadline, its default.
    #[serde(default)]
    grant_expires_at_unix_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachRequestV1 {
    task_id: String,
    role: ResidentRoleV1,
    operations: Vec<OperationKindV1>,
    #[serde(default)]
    grant_expires_at_unix_ms: Option<u64>,
}

/// An approval. An attached work (H7) keeps its connection's name and
/// provider: they may be left out, and nothing else is taken for them.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovalRequestV1 {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    /// The six characters of the browser's waiting page, as the owner typed
    /// them (H3).
    #[serde(default)]
    oauth_confirmation: Option<String>,
}

impl ApprovalRequestV1 {
    fn valid(&self) -> bool {
        self.display_name.as_deref().is_none_or(label_valid)
            && self.provider.as_deref().is_none_or(known_provider)
    }
}

/// Whether the owner typed the waiting page's value: without spaces and
/// hyphens, in either case, compared in constant time.
fn confirmation_matches(typed: &str, shown: &str) -> bool {
    let plain = |text: &str| {
        let letters: String = text
            .chars()
            .filter(|character| !matches!(character, ' ' | '-'))
            .collect();
        sha256(letters.to_ascii_uppercase().as_bytes())
    };
    same(&plain(typed), &plain(shown))
}

/// A resident's operations as the owner may grant them: unique, some, and a
/// reader is never the writer, so it is not invited to write.
fn operations_grantable(role: ResidentRoleV1, operations: &[OperationKindV1]) -> bool {
    let mut unique = operations.to_vec();
    unique.sort();
    unique.dedup();
    !operations.is_empty()
        && unique.len() == operations.len()
        && !(role == ResidentRoleV1::Reader
            && operations.iter().any(|operation| operation.needs_writer()))
}

/// The owner's refusal while the entrance is closed (H6).
fn entrance_closed() -> HttpResponse {
    HttpResponse::error(409, "entrance_closed")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BootCheckRequestV1 {
    fix_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriterRequestV1 {
    #[serde(deserialize_with = "Option::deserialize")]
    subject_id: Option<String>,
}

/// A refused owner request: the runtime's `{error, retry}` (contract 6.3)
/// and a fixed `detail` naming what was not done. Nothing was changed.
fn owner_refusal(error: ResidentError, detail: &'static str) -> HttpResponse {
    let status = match error.code {
        Code::InvalidInput => 400,
        Code::NotFoundOrForbidden => 404,
        Code::ResourcesBusy | Code::PersistenceFailed => 503,
        _ => 409,
    };
    HttpResponse::json(
        status,
        json!({"ok": false, "error": error.code, "retry": error.retry, "detail": detail,
               "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
    )
}

fn post(request: &HttpRequest, answer: impl FnOnce() -> HttpResponse) -> HttpResponse {
    if request.method == "POST" {
        answer()
    } else {
        HttpResponse::error(405, "method_not_allowed")
    }
}

/// Where the boot check of a fixed candidate stands in a Task's record.
fn boot_check_of(task: &TaskSnapshotV1, fix_id: &str) -> Value {
    json!(task.external.as_ref().and_then(|external| {
        external
            .fixed
            .iter()
            .find(|fixed| fixed.fix_id == fix_id)?
            .boot_check
    }))
}

fn empty_object(body: &[u8]) -> bool {
    strict_json(body).ok() == Some(json!({}))
}

/// The verified record converted to the runtime's typed record.
fn presence_record(record: &presence::OwnerPresenceRecordV1) -> Option<OwnerPresenceRecordV1> {
    serde_json::from_value(record.to_value()).ok()
}

// ------------------------------------------------------------------ the host API's side

impl HostApi {
    /// Where the residents' listener is: the description URL an invitation
    /// carries and /context shows.
    pub fn with_resident_listen(mut self, address: Option<SocketAddr>) -> Self {
        self.resident.listen = address;
        self
    }

    /// Where a relay or tunnel exposes the residents' listener (#448 part 2):
    /// the OAuth issuer and the base of the MCP resource. `serve` passes the
    /// validated `--resident-public-url`.
    pub fn with_resident_public_url(mut self, url: Option<String>) -> Self {
        self.resident.public_url = url.filter(|url| public_url_valid(url));
        self
    }

    /// The relay's backend secret (`--resident-relay-secret-file`, the file
    /// `relay_client.py` presents): a source header counts only with the
    /// proof the Mac-side relay client makes with it (#448 review). `serve`
    /// passes the secret [`read_relay_secret`] read.
    pub fn with_resident_relay_secret(mut self, secret: Option<&str>) -> Self {
        self.resident.relay_proof_key = secret.map(oauth::relay_proof_key);
        self
    }

    /// This server generation's limits (contract 10). `serve` sets them from
    /// its configuration: the residents' listener gets a request budget of
    /// the same size as the owner's, apart from it.
    pub fn with_resident_generation(mut self, max_wall_time_ms: u64, max_requests: usize) -> Self {
        self.resident.generation = Generation::new(
            self.resident.clock.now(),
            &self.resident.generation_nonce,
            max_wall_time_ms,
            max_requests,
        );
        // A resident run starts only when it fits this generation (#446).
        self.runner.generation_ends_at_unix_ms = Some(self.resident.generation.ends_at_unix_ms);
        self
    }

    /// Requests per minute and connection on the residents' listener.
    pub fn with_resident_rate_limit(mut self, per_minute: u32) -> Self {
        self.resident.rate_limit = per_minute.max(1);
        self
    }

    /// Test only (`serve` never sets it): the entrance's wall clock runs
    /// `offset` ms ahead, for token, invitation and grant expiry.
    pub fn with_resident_clock_offset(mut self, offset: Arc<AtomicU64>) -> Self {
        self.resident.clock = Clock { offset_ms: offset };
        self
    }

    /// Test only (`serve` never sets it): `interact` behaves like a long
    /// operation. It is accepted and answered `accepted` at once, and its
    /// completion is recorded after `delay` the way a resend completes it.
    pub fn with_resident_synthetic_long_operations(mut self, delay: Duration) -> Self {
        self.resident.synthetic = Some(delay);
        self
    }

    /// This server generation as the owner's screen shows it (#446): its ID,
    /// end and remaining time, the residents' remaining requests (their own
    /// budget, contract 10), and `closing` once a recorded resident
    /// operation sent now (which takes one of those requests once it is
    /// authenticated) is refused, even one of the shortest budget: the next
    /// generation, started by the owner, takes it. The owner's own requests
    /// (`--max-requests`) end the server and are not part of it.
    pub(super) fn server_generation(&self) -> Value {
        let now = self.resident.clock.now();
        let view = self.resident.generation.view();
        let mut shown = view.to_json(now);
        let next = resident::GenerationView {
            requests_remaining: view.requests_remaining.saturating_sub(1),
            ..view
        };
        shown["closing"] = json!(
            resident::generation_admits(
                OperationKindV1::Interact,
                resident::SHORT_OPERATION_BUDGET_MS,
                &next,
                now
            )
            .is_err()
        );
        shown
    }

    /// What the owner's screen shows (A01): the same installation, runtime,
    /// generation and target nonce as the residents' description.
    pub(super) fn resident_summary(&self) -> Value {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let pending = entrance.waiting_now(now).pending().count();
        let mut summary = json!({
            "target_nonce": entrance.target_nonce,
            "generation": entrance.generation.view().to_json(now),
            "listening": entrance.listen.map(|address| address.to_string()),
            "describe_url": entrance.describe_url(),
            "scope": resident::SCOPE, "auth": ["invitation_admission", "oauth"],
            "public_url": entrance.issuer(),
            "mcp_url": entrance.resource(),
            "reach": entrance.reach(), "closed": *entrance.gate(),
            "pending_admissions": pending,
        });
        match &entrance.identity {
            Ok(identity) => {
                summary["available"] = json!(true);
                summary["installation_id"] = json!(identity.installation_id);
                summary["runtime_id"] = json!(identity.runtime_id);
            }
            Err(reason) => {
                summary["available"] = json!(false);
                summary["reason"] = json!(reason);
            }
        }
        summary
    }

    /// The Task's state, external status and event sequence, read strictly.
    fn task_fields(&self, task_id: &str) -> Option<(Value, Value, u64)> {
        let task = self.store.load(task_id).ok()?;
        Some((
            json!(task.state),
            task.external
                .as_ref()
                .map_or(Value::Null, |external| json!(external.status)),
            task.sequence,
        ))
    }

    /// The Task's grant epoch now (contract 3): what an admission's presence
    /// binding names. None when the Task cannot be read or has no residents.
    fn task_grant_epoch(&self, task_id: &str) -> Option<u64> {
        let task = self.store.load(task_id).ok()?;
        task.external.map(|external| external.grant_epoch)
    }

    /// Revokes a connection: every token dies at once, then its subject's
    /// grant on each of its Tasks is revoked through the runtime.
    fn revoke_connection(
        &self,
        connection_id: &str,
        reason: &str,
    ) -> Result<Option<Revoked>, Code> {
        let Some(found) = self.resident.revoke_tokens(connection_id, reason)? else {
            return Ok(None);
        };
        // A credential still waiting for its applicant is not handed out.
        lock(&self.resident.waiting).drop_credential(connection_id, "revoked");
        // The grants end for the reason the connection stands revoked for.
        let reason = found.earlier.as_deref().unwrap_or(reason);
        let tasks = found
            .tasks
            .iter()
            .map(|task_id| {
                let outcome = self.end_grant(task_id, &found.subject_id, reason);
                json!({"task_id": task_id, "outcome": outcome})
            })
            .collect();
        Ok(Some(Revoked {
            tasks,
            earlier: found.earlier,
        }))
    }

    /// Ends a subject's grant on one Task through the runtime: `revoked`,
    /// `not_active` when there was none to end, else the runtime's refusal.
    fn end_grant(&self, task_id: &str, subject_id: &str, reason: &str) -> &'static str {
        match resident::change_grant(
            &self.store,
            task_id,
            subject_id,
            GrantChangeV1::Revoked,
            reason,
        ) {
            Ok(_) => "revoked",
            // Left, revoked or expired before: nothing to revoke.
            Err(error) if error.code == Code::NotFoundOrForbidden => "not_active",
            Err(error) => error.code.as_str(),
        }
    }

    /// A credential presented again revokes its connection; the log says the
    /// reason the connection now stands revoked for ([`replay_log`]).
    pub(super) fn revoke_replayed(&self, connection_id: &str, presented: &'static str) {
        let outcome = self.revoke_connection(connection_id, presented);
        super::record(&replay_log(connection_id, presented, &outcome));
    }

    // -------------------------------------------------------------- residents

    /// One request on the residents' listener. It never serves the
    /// workbench, the owner's entrances or `/tasks`; Origin and cookies
    /// authorize nothing, a Bearer token is the only credential.
    pub(super) fn resident_answer(&self, request: &HttpRequest) -> Answer {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let path = request
            .target
            .split_once('?')
            .map_or(request.target.as_str(), |(path, _)| path);
        // Held while the request is answered: once the owner's close (H6)
        // answers, no request is under way that could still record. The
        // descriptions stay public; nothing else is answered or kept.
        let closed = entrance.gate();
        if *closed && !path.starts_with("/.well-known/") {
            return match oauth::closed_answer(path) {
                Some(answer) => answer,
                None => entrance.refusal(now, Code::ResourcesBusy, Reply::default()),
            };
        }
        let answer = self.resident_route(request, now);
        // What reached the entrance, for the owner's screen (H2): stages and
        // times, nobody named.
        let stage = match (answer.status, path) {
            (429, _) => Some(Stage::Limited),
            (401, oauth::MCP_PATH) => Some(Stage::UnauthorizedMcp),
            (200, "/.well-known/kagiroi-resident") => Some(Stage::Description),
            (200, path) if path.starts_with("/.well-known/oauth-") => Some(Stage::Metadata),
            _ => None,
        };
        if let Some(stage) = stage
            && !*closed
        {
            entrance.note(stage, entrance.via_relay(request), None, None, now);
        }
        answer
    }

    /// The request on its route, the entrance open.
    fn resident_route(&self, request: &HttpRequest, now: u64) -> Answer {
        let entrance = &self.resident;
        let identity = match &entrance.identity {
            Ok(identity) => identity.clone(),
            Err(_) => return entrance.refusal(now, Code::PersistenceFailed, Reply::default()),
        };
        let (path, query) = request
            .target
            .split_once('?')
            .unwrap_or((&request.target, ""));
        // OAuth's endpoints take queries and forms; MCP has its own errors.
        if let Some(answer) = self.oauth_answer(request, path, query, now, &identity) {
            return answer;
        }
        let malformed = (request.method == "GET" && !request.body.is_empty())
            || (!query.is_empty() && path != "/resident/v1/events");
        if malformed {
            return entrance.refusal(now, Code::InvalidInput, Reply::default());
        }
        if request.method == "POST" && !json_content(request) {
            let mut answer = entrance.refusal(now, Code::InvalidInput, Reply::default());
            answer.status = 415;
            return answer;
        }
        match (request.method.as_str(), path) {
            ("POST", "/resident/v1/operations") => self.resident_operation(request, now, &identity),
            ("GET", "/resident/v1/events") => self.resident_events(request, query, now),
            ("GET", path) if path.starts_with("/resident/v1/operations/") => {
                self.resident_get_operation(request, &path["/resident/v1/operations/".len()..], now)
            }
            // Public and the same for everyone: neither windowed nor counted.
            ("GET", "/.well-known/kagiroi-resident") => {
                Answer::ok(200, entrance.public(now, &identity))
            }
            ("POST", "/resident/v1/admissions") => self.resident_apply(request, now),
            ("POST", "/resident/v1/token") => self.resident_refresh(request, now, &identity),
            ("GET", path) if path.starts_with("/resident/v1/admissions/") => self.resident_poll(
                request,
                &path["/resident/v1/admissions/".len()..],
                now,
                &identity,
            ),
            _ => entrance.refusal(now, Code::NotFoundOrForbidden, Reply::default()),
        }
    }

    /// A request its listener could not read (framing, size, time).
    pub(super) fn resident_unreadable(&self, code: &str) -> Answer {
        let now = self.resident.clock.now();
        let mut answer = self
            .resident
            .refusal(now, Code::InvalidInput, Reply::default());
        if code == "request_too_large" {
            answer.status = 413;
        }
        answer
    }

    /// Contract 7.2 step 1: the token, then the connection's window and one
    /// request of the residents' budget. A request whose token is refused
    /// takes neither. A used token ends the delivery of its credential.
    fn resident_principal(
        &self,
        request: &HttpRequest,
        now: u64,
    ) -> Result<ResidentPrincipal, Answer> {
        self.authenticated(request, now, None, (NO_TOKEN.into(), INVALID_TOKEN.into()))
    }

    /// The token of `request` for `resource` (an OAuth connection's MCP
    /// resource, or none for the resident HTTP operations), then the
    /// connection's window and one request of the residents' budget. The
    /// challenges answer a missing and a refused token.
    fn authenticated(
        &self,
        request: &HttpRequest,
        now: u64,
        resource: Option<&str>,
        (missing, refused): (String, String),
    ) -> Result<ResidentPrincipal, Answer> {
        let entrance = &self.resident;
        let refuse = |challenge: String| {
            let mut answer = entrance.refusal(now, Code::Unauthenticated, Reply::default());
            answer.challenge = Some(challenge);
            answer
        };
        let token = match bearer(request) {
            Bearer::Token(token) => token,
            Bearer::Missing => return Err(refuse(missing)),
            Bearer::Malformed => return Err(refuse(refused)),
        };
        let principal = match entrance.authenticate(token, now, resource) {
            Ok(principal) => principal,
            Err(Code::Unauthenticated) => return Err(refuse(refused)),
            Err(code) => return Err(entrance.refusal(now, code, Reply::default())),
        };
        entrance.window(&format!("connection:{}", principal.connection_id()), now)?;
        entrance.spend(now)?;
        lock(&entrance.waiting).drop_credential(principal.connection_id(), "used");
        entrance.note_contact(principal.connection_id(), entrance.via_relay(request), now);
        Ok(principal)
    }

    /// `POST /resident/v1/operations`: the 6.1 request, the principal from
    /// the token, the generation from this server.
    fn resident_operation(&self, request: &HttpRequest, now: u64, identity: &Identity) -> Answer {
        match self.resident_principal(request, now) {
            Ok(principal) => self.operation_answer(principal, &request.body, now, identity),
            Err(answer) => answer,
        }
    }

    /// One 6.1 request of an authenticated principal, from either entrance:
    /// the body of `POST /resident/v1/operations`, or the one an MCP
    /// `tools/call` stands for. The one path that accepts, deduplicates and
    /// answers resident operations.
    fn operation_answer(
        &self,
        principal: ResidentPrincipal,
        body: &[u8],
        now: u64,
        identity: &Identity,
    ) -> Answer {
        let entrance = &self.resident;
        let operation = match resident::parse_operation(body) {
            Ok(operation) => operation,
            Err(error) => return entrance.refusal(now, error.code, Reply::default()),
        };
        let echo = Reply {
            request_id: Some(operation.request_id.clone()),
            task_id: Some(operation.task_id.clone()),
            ..Reply::default()
        };
        // A request for another installation is refused before acceptance,
        // nothing recorded, and the answer names neither this installation
        // nor this runtime.
        if operation.installation_id != identity.installation_id
            || operation.runtime_id != identity.runtime_id
        {
            return entrance.refusal(now, Code::NotFoundOrForbidden, echo);
        }
        let generation = entrance.generation.view();
        let synthetic = matches!(operation.input, OperationInputV1::Interact(_))
            .then_some(entrance.synthetic)
            .flatten();
        if let Some(delay) = synthetic {
            return self.synthetic_interact(principal, operation, generation, now, delay, echo);
        }
        match resident::operate(
            &self.store,
            &operation.task_id,
            &principal,
            &operation,
            &generation,
            now,
        ) {
            Ok(OperationReplyV1::Read(value)) => {
                // `describe` answers anyone authenticated, a participant with more.
                let participant = operation.operation() != OperationKindV1::Describe
                    || !value["participant"].is_null();
                let reply = Reply {
                    task: participant
                        .then(|| self.task_fields(&operation.task_id))
                        .flatten(),
                    result: value,
                    ..echo
                };
                Answer::ok(200, entrance.reply(now, "completed", reply, None))
            }
            Ok(OperationReplyV1::Recorded {
                new,
                operation: view,
            }) => {
                // A resend is the operation it names, accepted before.
                if new {
                    entrance.note_accepted(&operation.task_id, view.accepted_sequence, now);
                }
                if view.state == resident::OperationStateV1::Succeeded {
                    let root = self.runner.consult_storage_root.as_deref();
                    let saved = match operation.operation() {
                        OperationKindV1::Consult | OperationKindV1::ConsultCodex => root
                            .is_some_and(|root| {
                                resident::consult::checkpoint_answer(
                                    root,
                                    &self.store,
                                    &operation.task_id,
                                    &view.operation_id,
                                )
                                .is_ok()
                            }),
                        OperationKindV1::ReportMeasurement => root.is_some_and(|root| {
                            resident::consult::checkpoint_measurement(
                                root,
                                &self.store,
                                &operation.task_id,
                                &view.operation_id,
                            )
                            .is_ok()
                        }),
                        _ => true,
                    };
                    if !saved {
                        return entrance.refusal(now, Code::PersistenceFailed, echo);
                    }
                }
                self.recorded(now, echo, &view, None)
            }
            Err(error) => entrance.refusal(now, error.code, echo),
        }
    }

    /// A recorded operation's answer: `accepted` (202) while it is open,
    /// `completed` or `unknown` once its end is recorded.
    fn recorded(
        &self,
        now: u64,
        echo: Reply,
        view: &OperationViewV1,
        poll_after_ms: Option<u64>,
    ) -> Answer {
        let status = operation_status(view.state);
        let task = echo
            .task_id
            .as_deref()
            .and_then(|task_id| self.task_fields(task_id));
        let reply = Reply {
            operation_id: Some(view.operation_id.clone()),
            task,
            result: json!({"operation": view}),
            result_refs: json!(view.result_refs),
            poll_after_ms: (status == "accepted").then(|| poll_after_ms.unwrap_or(POLL_AFTER_MS)),
            ..echo
        };
        let code = if status == "accepted" { 202 } else { 200 };
        Answer::ok(code, self.resident.reply(now, status, reply, None))
    }

    /// The test-only long operation: accepted by the runtime, answered at
    /// once, completed later by the runtime's own completion of a resend.
    fn synthetic_interact(
        &self,
        principal: ResidentPrincipal,
        operation: OperationRequestV1,
        generation: GenerationView,
        now: u64,
        delay: Duration,
        echo: Reply,
    ) -> Answer {
        match resident::accept_operation(
            &self.store,
            &operation.task_id,
            &principal,
            &operation,
            &generation,
            now,
        ) {
            Ok(outcome) => {
                let view = outcome.view().clone();
                if matches!(outcome, AcceptOutcome::Accepted(_)) {
                    self.resident
                        .note_accepted(&operation.task_id, view.accepted_sequence, now);
                    let store = self.store.clone();
                    let clock = self.resident.clock.clone();
                    thread::spawn(move || {
                        thread::sleep(delay);
                        let _ = resident::operate(
                            &store,
                            &operation.task_id,
                            &principal,
                            &operation,
                            &generation,
                            clock.now(),
                        );
                    });
                }
                self.recorded(now, echo, &view, Some(delay.as_millis() as u64))
            }
            Err(error) => self.resident.refusal(now, error.code, echo),
        }
    }

    /// `GET /resident/v1/operations/{operation_id}`: `observe` of that
    /// operation, in the Tasks of the token's connection.
    fn resident_get_operation(
        &self,
        request: &HttpRequest,
        operation_id: &str,
        now: u64,
    ) -> Answer {
        let entrance = &self.resident;
        let principal = match self.resident_principal(request, now) {
            Ok(principal) => principal,
            Err(answer) => return answer,
        };
        if !resident::operation_id_valid(operation_id) {
            return entrance.refusal(now, Code::InvalidInput, Reply::default());
        }
        let input = ObserveInputV1 {
            view: ObserveViewV1::Operation,
            operation_id: Some(operation_id.into()),
            after: None,
            limit: None,
        };
        for task_id in entrance.connection_tasks(principal.connection_id()) {
            match resident::observe(&self.store, &task_id, &principal, &input, now) {
                Ok(value) => {
                    let view = &value["operation"];
                    let status = serde_json::from_value::<OperationStateV1>(view["state"].clone())
                        .map_or("unknown", operation_status);
                    let reply = Reply {
                        request_id: view["request_id"].as_str().map(str::to_string),
                        operation_id: Some(operation_id.into()),
                        task: self.task_fields(&task_id),
                        task_id: Some(task_id),
                        result: json!({"operation": view}),
                        result_refs: view["result_refs"].clone(),
                        poll_after_ms: (status == "accepted").then_some(POLL_AFTER_MS),
                    };
                    return Answer::ok(200, entrance.reply(now, status, reply, None));
                }
                Err(error) if error.code == Code::NotFoundOrForbidden => continue,
                Err(error) => return entrance.refusal(now, error.code, Reply::default()),
            }
        }
        entrance.refusal(now, Code::NotFoundOrForbidden, Reply::default())
    }

    /// `GET /resident/v1/events?task_id=&after=&limit=`: a bounded page of
    /// the Task's events as residents see them (`observe` events).
    fn resident_events(&self, request: &HttpRequest, query: &str, now: u64) -> Answer {
        let entrance = &self.resident;
        let principal = match self.resident_principal(request, now) {
            Ok(principal) => principal,
            Err(answer) => return answer,
        };
        let Some((task_id, after, limit)) = events_query(query) else {
            return entrance.refusal(now, Code::InvalidInput, Reply::default());
        };
        let input = ObserveInputV1 {
            view: ObserveViewV1::Events,
            operation_id: None,
            after,
            limit,
        };
        let echo = Reply {
            task_id: Some(task_id.clone()),
            ..Reply::default()
        };
        match resident::observe(&self.store, &task_id, &principal, &input, now) {
            Ok(value) => {
                let reply = Reply {
                    task: self.task_fields(&task_id),
                    result: value,
                    ..echo
                };
                Answer::ok(200, entrance.reply(now, "completed", reply, None))
            }
            Err(error) => entrance.refusal(now, error.code, echo),
        }
    }

    /// `POST /resident/v1/admissions`: an application with an invitation.
    /// It is pending at once and discloses nothing of the Task. An absent,
    /// expired, used or exhausted invitation and a wrong code get one opaque
    /// refusal; a wrong code counts against the invitation (A03).
    fn resident_apply(&self, request: &HttpRequest, now: u64) -> Answer {
        let entrance = &self.resident;
        let refuse = |code| entrance.refusal(now, code, Reply::default());
        let Some(body) = strict_json(&request.body)
            .ok()
            .and_then(|value| serde_json::from_value::<ApplicationRequestV1>(value).ok())
            .filter(|body| {
                label_valid(&body.client_name)
                    && token_shape(&body.invitation_id)
                    && (1..=MAX_CODE_CHARS).contains(&body.code.len())
            })
        else {
            return refuse(Code::InvalidInput);
        };
        // Everything drawn before the invitation is looked at: a failure here
        // never uses it up.
        let drawn = (
            random_id("adm-"),
            secret("krp_"),
            random_id("conn-"),
            random_id("subj-"),
        );
        let (Ok(admission_id), Ok(poll_secret), Ok(connection_id), Ok(subject_id)) = drawn else {
            return refuse(Code::PersistenceFailed);
        };
        let relayed = entrance.via_relay(request);
        let mut waiting = entrance.waiting_now(now);
        if waiting.admissions.len() >= MAX_ADMISSIONS {
            return refuse(Code::ResourcesBusy);
        }
        let application = {
            let Some(invitation) = waiting.invitations.iter_mut().find(|invitation| {
                invitation.invitation_id == body.invitation_id
                    && invitation.flow == InvitationFlow::Direct
                    && invitation.open(now)
            }) else {
                return refuse(Code::NotFoundOrForbidden);
            };
            // Each invitation has its own window, and only an accepted code
            // takes a request of the residents' budget.
            if let Err(answer) = entrance.window(&format!("invitation:{}", body.invitation_id), now)
            {
                return answer;
            }
            if !same(&sha256(body.code.as_bytes()), &invitation.code_sha256) {
                invitation.failures = invitation.failures.saturating_add(1);
                entrance.note(Stage::WrongCode, relayed, None, None, now);
                return refuse(Code::NotFoundOrForbidden);
            }
            if let Err(answer) = entrance.spend(now) {
                return answer;
            }
            invitation.used = true;
            Application {
                admission_id: admission_id.clone(),
                via: Via::Invitation,
                invitation_id: Some(invitation.invitation_id.clone()),
                label: invitation.label.clone(),
                task_id: invitation.task_id.clone(),
                role: invitation.role,
                operations: invitation.operations.clone(),
                grant_expires_at_unix_ms: invitation.grant_expires_at_unix_ms,
                client_name: body.client_name,
                applied_at_unix_ms: now,
                connection_id,
                subject_id,
                oauth: None,
            }
        };
        waiting.admissions.push(Admission {
            application,
            poll_secret_sha256: sha256(poll_secret.as_bytes()),
            decision: Decision::Pending,
        });
        drop(waiting);
        entrance.changed();
        Answer::ok(
            202,
            json!({
                "schema": ADMISSION_SCHEMA, "admission_id": admission_id, "state": "pending",
                "poll_secret": poll_secret, "poll_after_ms": POLL_AFTER_MS,
                "generation": entrance.generation.view().to_json(now),
            }),
        )
    }

    /// `GET /resident/v1/admissions/{id}` with the poll secret as Bearer.
    /// An approved application hands out its credential, the same each time,
    /// for `CREDENTIAL_DELIVERY_MS` after the approval until the connection
    /// first uses a token; the access token's lifetime starts at the first
    /// delivery. Later polls say `approved` without secrets.
    fn resident_poll(
        &self,
        request: &HttpRequest,
        admission_id: &str,
        now: u64,
        identity: &Identity,
    ) -> Answer {
        let entrance = &self.resident;
        let Bearer::Token(poll_secret) = bearer(request) else {
            let mut answer = entrance.refusal(now, Code::Unauthenticated, Reply::default());
            if matches!(bearer(request), Bearer::Missing) {
                answer.challenge = Some(NO_TOKEN.to_string());
            }
            return answer;
        };
        let presented = sha256(poll_secret.as_bytes());
        let mut waiting = entrance.waiting_now(now);
        let Some(admission) = waiting
            .admission(admission_id)
            .filter(|admission| same(&presented, &admission.poll_secret_sha256))
        else {
            return entrance.refusal(now, Code::Unauthenticated, Reply::default());
        };
        // Each application has its own window.
        if let Err(answer) = entrance
            .window(&format!("application:{admission_id}"), now)
            .and_then(|()| entrance.spend(now))
        {
            return answer;
        }
        let application = &admission.application;
        let mut handed_out = None;
        let mut body = json!({"schema": ADMISSION_SCHEMA, "admission_id": admission_id});
        match &mut admission.decision {
            Decision::Pending | Decision::Approving | Decision::Unanswered(_) => {
                body["state"] = json!("pending");
                body["poll_after_ms"] = json!(POLL_AFTER_MS);
            }
            Decision::Denied => body["state"] = json!("denied"),
            Decision::Approved {
                credential,
                grant_epoch,
                writer_epoch,
                approved_at_unix_ms,
                delivered,
                dropped,
            } => {
                if let Some(issued) = credential.as_mut()
                    && !*delivered
                {
                    let expires_at = now.saturating_add(ACCESS_TOKEN_TTL_MS);
                    if let Err(code) = entrance.start_access_lifetime(
                        &application.connection_id,
                        &sha256_hex(&issued.access_token),
                        expires_at,
                    ) {
                        return entrance.refusal(now, code, Reply::default());
                    }
                    issued.access_expires_at_unix_ms = expires_at;
                    *delivered = true;
                    handed_out = Some(application.connection_id.clone());
                }
                body["state"] = json!("approved");
                body["credential"] = credential
                    .as_ref()
                    .map_or(Value::Null, |issued| issued.to_json(identity, now));
                body["credential_retrievable_until_unix_ms"] = json!(
                    credential
                        .as_ref()
                        .map(|_| approved_at_unix_ms.saturating_add(CREDENTIAL_DELIVERY_MS))
                );
                body["credential_dropped"] = json!(dropped);
                body["task_id"] = json!(application.task_id);
                body["subject_id"] = json!(application.subject_id);
                body["role"] = json!(application.role);
                body["operations"] = json!(application.operations);
                body["grant_epoch"] = json!(grant_epoch);
                body["writer_epoch"] = json!(writer_epoch);
                body["grant_expires_at_unix_ms"] = json!(application.grant_expires_at_unix_ms);
                body["installation_id"] = json!(identity.installation_id);
                body["runtime_id"] = json!(identity.runtime_id);
            }
        }
        drop(waiting);
        if let Some(connection_id) = handed_out {
            entrance.note_token(&connection_id, entrance.via_relay(request), now);
        }
        body["generation"] = entrance.generation.view().to_json(now);
        Answer::ok(200, body)
    }

    /// `POST /resident/v1/token`: rotate a refresh token. The one the last
    /// rotation replaced is taken once more within 30 s while its successor
    /// is unused; a used one coming back otherwise revokes its whole
    /// connection (rotation reuse detection).
    fn resident_refresh(&self, request: &HttpRequest, now: u64, identity: &Identity) -> Answer {
        let entrance = &self.resident;
        let Some(body) = strict_json(&request.body)
            .ok()
            .and_then(|value| serde_json::from_value::<RefreshRequestV1>(value).ok())
            .filter(|body| body.grant_type == "refresh_token" && token_shape(&body.refresh_token))
        else {
            return entrance.refusal(now, Code::InvalidInput, Reply::default());
        };
        // The connection's own window and one request of the budget, only
        // for a token that would rotate.
        if let Some(connection_id) = entrance.refresh_target(&body.refresh_token, now, None)
            && let Err(answer) = entrance
                .window(&format!("connection:{connection_id}"), now)
                .and_then(|()| entrance.spend(now))
        {
            return answer;
        }
        match entrance.refresh(&body.refresh_token, now, None) {
            Ok(Refreshed::Issued(issued)) => {
                if let Some(connection_id) =
                    entrance.refresh_target(&issued.refresh_token, now, None)
                {
                    lock(&entrance.waiting).drop_credential(&connection_id, "used");
                }
                let mut answer = issued.to_json(identity, now);
                answer["schema"] = json!(TOKEN_SCHEMA);
                answer["generation"] = entrance.generation.view().to_json(now);
                Answer::ok(200, answer)
            }
            Ok(Refreshed::Reused(connection_id)) => {
                self.revoke_replayed(&connection_id, "refresh_token_reused");
                entrance.refusal(now, Code::Unauthenticated, Reply::default())
            }
            Err(code) => entrance.refusal(now, code, Reply::default()),
        }
    }

    // -------------------------------------------------------------- the owner

    /// The owner's resident entrances on the loopback host API (contract 8).
    /// Admitting a resident and making it the writer need presence;
    /// invitations, denials and revocations do not.
    pub(super) fn resident_owner(
        &self,
        request: &HttpRequest,
        path: &str,
        query: &str,
    ) -> HttpResponse {
        if self.resident.identity.is_err() {
            return HttpResponse::error(503, "resident_entrance_unavailable");
        }
        if !query.is_empty() {
            return HttpResponse::error(400, "unexpected_query");
        }
        if request.body.len() > MAX_OWNER_BODY_BYTES {
            return HttpResponse::error(413, "request_too_large");
        }
        let parts: Vec<&str> = path.split('/').skip(2).collect();
        if parts.iter().any(|part| !safe_segment(part)) {
            return HttpResponse::error(404, "route_not_found");
        }
        let body = &request.body;
        match parts.as_slice() {
            ["roster"] if request.method == "GET" => self.owner_roster(),
            ["roster"] => HttpResponse::error(405, "method_not_allowed"),
            ["desktop-view"] if request.method == "GET" => self.owner_desktop_view(request),
            ["desktop-view"] => HttpResponse::error(405, "method_not_allowed"),
            ["entrance", "close"] => post(request, || self.owner_close(body)),
            ["entrance", "revoke-all"] => post(request, || self.owner_revoke_all(body)),
            ["invitations"] => post(request, || self.owner_invite(body)),
            ["invitations", id, "cancel"] => {
                post(request, || self.owner_cancel_invitation(id, body))
            }
            ["admissions"] if request.method == "GET" => self.owner_admissions(),
            ["admissions"] => HttpResponse::error(405, "method_not_allowed"),
            ["admissions", id, "approve"] => post(request, || self.owner_approve(id, body)),
            ["admissions", id, "deny"] => post(request, || self.owner_deny(id, body)),
            ["tasks", task_id, "residents", subject_id, "revoke"] => post(request, || {
                self.owner_revoke_resident(task_id, subject_id, body)
            }),
            ["tasks", task_id, "writer"] => post(request, || self.owner_writer(task_id, body)),
            ["tasks", task_id, "boot-check"] => {
                post(request, || self.owner_boot_check(task_id, body))
            }
            ["tasks", task_id, "boot-check", "stop"] => {
                post(request, || self.owner_stop_boot_check(task_id, body))
            }
            ["connections"] if request.method == "GET" => self.owner_connections(),
            ["connections"] => HttpResponse::error(405, "method_not_allowed"),
            ["connections", connection_id, "revoke"] => post(request, || {
                self.owner_revoke_connection(connection_id, body)
            }),
            ["connections", connection_id, "attach"] => {
                post(request, || self.owner_attach(connection_id, body))
            }
            _ => HttpResponse::error(404, "route_not_found"),
        }
    }

    /// A Task of this server's repository, read strictly.
    fn owner_task(&self, task_id: &str) -> Result<TaskSnapshotV1, HttpResponse> {
        if validate_task_id(task_id).is_err() {
            return Err(HttpResponse::error(404, "task_not_found"));
        }
        let task = match self.store.load(task_id) {
            Ok(task) => task,
            Err(TaskError::NotFound) => return Err(HttpResponse::error(404, "task_not_found")),
            Err(error) => return Err(read_refusal(&error)),
        };
        if Path::new(&task.request.source.repository) != self.repository {
            return Err(HttpResponse::error(403, "repository_scope_mismatch"));
        }
        Ok(task)
    }

    /// A v4 Task the owner may still invite someone to, with its deadline.
    fn owner_open_task(
        &self,
        task_id: &str,
        now: u64,
    ) -> Result<(TaskSnapshotV1, u64), HttpResponse> {
        let task = self.owner_task(task_id)?;
        let TaskWorkV1::ExternalResident {
            expires_at_unix_ms: deadline,
            ..
        } = &task.request.work
        else {
            return Err(HttpResponse::error(409, "task_not_external_resident"));
        };
        let deadline = *deadline;
        if task.state.is_terminal()
            || task.cancel_requested
            || task
                .external
                .as_ref()
                .is_some_and(|external| external.expired)
            || now >= deadline
        {
            return Err(HttpResponse::error(409, "task_terminal"));
        }
        Ok((task, deadline))
    }

    /// `POST /owner/invitations`: one Task, one role and its operations, at
    /// most 5 minutes. The code is shown to the owner once and kept only as
    /// its digest; the invitation grants nothing by itself.
    fn owner_invite(&self, body: &[u8]) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let Some(request) = strict_json(body)
            .ok()
            .and_then(|value| serde_json::from_value::<InvitationRequestV1>(value).ok())
        else {
            return HttpResponse::error(400, "invitation_request_invalid");
        };
        let lifetime_s = request.expires_in_s.unwrap_or(MAX_INVITATION_LIFETIME_S);
        if !(1..=MAX_INVITATION_LIFETIME_S).contains(&lifetime_s)
            || !operations_grantable(request.role, &request.operations)
            || request.label.as_ref().is_some_and(|label| !label.valid())
        {
            return HttpResponse::error(400, "invitation_request_invalid");
        }
        let closed = entrance.gate();
        if *closed {
            return entrance_closed();
        }
        let (task, deadline) = match self.owner_open_task(&request.task_id, now) {
            Ok(open) => open,
            Err(refused) => return refused,
        };
        // A grant ends with its Task: no later than the Task's deadline.
        let grant_expires_at_unix_ms = request.grant_expires_at_unix_ms.unwrap_or(deadline);
        if grant_expires_at_unix_ms <= now || grant_expires_at_unix_ms > deadline {
            return HttpResponse::error(400, "invitation_grant_expiry_invalid");
        }
        let (Ok(invitation_bytes), Ok(invitation_code)) = (os_random::<24>(), code(CODE_CHARS))
        else {
            return HttpResponse::error(503, "os_random_unavailable");
        };
        let invitation_id = base64url_encode(&invitation_bytes);
        let expires_at_unix_ms = now.saturating_add(lifetime_s * 1000);
        {
            let mut waiting = entrance.waiting_now(now);
            if waiting.invitations.len() >= MAX_INVITATIONS {
                return HttpResponse::error(409, "invitation_limit_reached");
            }
            waiting.invitations.push(Invitation {
                invitation_id: invitation_id.clone(),
                code_sha256: sha256(invitation_code.as_bytes()),
                flow: request.flow,
                task_id: task.task_id.clone(),
                role: request.role,
                operations: request.operations.clone(),
                grant_expires_at_unix_ms,
                expires_at_unix_ms,
                created_at_unix_ms: now,
                label: request.label.clone(),
                failures: 0,
                used: false,
                cancelled: false,
            });
        }
        entrance.changed();
        HttpResponse::json(
            200,
            json!({
                "ok": true, "invitation_id": invitation_id, "code": invitation_code,
                "flow": request.flow,
                "created_at_unix_ms": now, "expires_at_unix_ms": expires_at_unix_ms,
                "task_id": task.task_id,
                "role": request.role, "operations": request.operations,
                "label": request.label,
                "grant_expires_at_unix_ms": grant_expires_at_unix_ms,
                "describe_url": entrance.describe_url(), "target_nonce": entrance.target_nonce,
                "acceptance_eligible": false, "release_proof": false,
            }),
        )
    }

    /// `POST /owner/invitations/{id}/cancel` with `{}` (H5): its code opens
    /// nothing from now on. No presence: nothing is granted.
    fn owner_cancel_invitation(&self, invitation_id: &str, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let mut waiting = entrance.waiting_now(now);
        let Some(invitation) = waiting
            .invitations
            .iter_mut()
            .find(|invitation| invitation.invitation_id == invitation_id)
        else {
            return match waiting
                .ended
                .iter()
                .find(|invitation| invitation.invitation_id == invitation_id)
            {
                Some(ended) => HttpResponse::json(
                    409,
                    json!({"ok": false, "error": "invitation_not_open", "state": ended.state(now),
                           "invitation_id": invitation_id,
                           "acceptance_eligible": false, "release_proof": false,
                           "direct_merge": false}),
                ),
                None => HttpResponse::error(404, "invitation_not_found"),
            };
        };
        invitation.cancelled = true;
        waiting.purge(now);
        drop(waiting);
        entrance.changed();
        HttpResponse::json(
            200,
            json!({"ok": true, "invitation_id": invitation_id, "state": "cancelled",
                   "acceptance_eligible": false, "release_proof": false}),
        )
    }

    /// `GET /owner/admissions`: pending applications as typed, with the
    /// exact presence request their approval needs. Never a secret. The only
    /// answer that shows the confirmation value.
    fn owner_admissions(&self) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        self.settle_unanswered();
        let pending: Vec<Application> = entrance
            .waiting_now(now)
            .pending()
            .map(|admission| admission.application.clone())
            .collect();
        let admissions: Vec<Value> = pending
            .iter()
            .map(|application| {
                let mut shown = application.to_json(self.task_grant_epoch(&application.task_id));
                // Approve only when the browser's waiting page shows the
                // same value: a name and a redirect host prove nothing.
                shown["oauth_confirmation"] = json!(
                    application
                        .oauth
                        .as_ref()
                        .and_then(|oauth| oauth.confirmation.as_ref())
                );
                shown
            })
            .collect();
        HttpResponse::json(
            200,
            json!({"ok": true, "admissions": admissions, "target_nonce": entrance.target_nonce,
                   "acceptance_eligible": false, "release_proof": false}),
        )
    }

    /// The name and provider an approval records, with everything the server
    /// can tell by itself checked before the passkey's answer is looked at:
    /// the typed confirmation (H3), the provider a local client may be named
    /// (H4), and for an attached work (H7) its connection.
    fn approval_names(
        &self,
        application: &Application,
        approval: &ApprovalRequestV1,
    ) -> Result<(String, String), HttpResponse> {
        let invalid = || HttpResponse::error(400, "admission_approval_invalid");
        let (name, provider) = match application.via {
            Via::Attach => {
                let connection = match self.resident.connection(&application.connection_id) {
                    Ok(Some(connection)) if connection.revoked.is_none() => connection,
                    Ok(_) => return Err(HttpResponse::error(409, "connection_revoked")),
                    Err(code) => {
                        return Err(owner_refusal(
                            ResidentError::new(code),
                            "connections_unreadable",
                        ));
                    }
                };
                let kept = |given: &Option<String>, held: &str| {
                    given.as_deref().is_none_or(|given| given == held)
                };
                if !kept(&approval.display_name, &connection.display_name)
                    || !kept(&approval.provider, &connection.provider)
                {
                    return Err(invalid());
                }
                (connection.display_name, connection.provider)
            }
            Via::Invitation | Via::Oauth => match (&approval.display_name, &approval.provider) {
                (Some(name), Some(provider)) => (name.clone(), provider.clone()),
                _ => return Err(invalid()),
            },
        };
        let shown = application
            .oauth
            .as_ref()
            .and_then(|oauth| oauth.confirmation.as_deref());
        match (application.via, shown, &approval.oauth_confirmation) {
            (Via::Oauth, Some(shown), Some(typed)) if confirmation_matches(typed, shown) => {}
            (Via::Oauth, Some(_), Some(_)) => {
                return Err(HttpResponse::error(409, "oauth_confirmation_mismatch"));
            }
            (Via::Oauth, _, _) => {
                return Err(HttpResponse::error(409, "oauth_confirmation_required"));
            }
            (_, _, Some(_)) => return Err(invalid()),
            (_, _, None) => {}
        }
        if let Some(reason) = application.provider_refusal(&provider) {
            return Err(HttpResponse::error(409, reason));
        }
        Ok((name, provider))
    }

    /// `POST /owner/admissions/{id}/approve`: presence for `admit_resident`
    /// bound to this application, then the connection and its credential
    /// (or, for an attached work, the work in its connection), then
    /// `resident_admitted` through the runtime. The credential waits for the
    /// applicant's next poll.
    fn owner_approve(&self, admission_id: &str, body: &[u8]) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let Ok(mut body) = strict_json(body) else {
            return HttpResponse::error(400, "invalid_or_duplicate_json");
        };
        let assertion = body
            .as_object_mut()
            .and_then(|object| object.remove("owner_presence"))
            .filter(|assertion| !assertion.is_null());
        let Some(approval) = serde_json::from_value::<ApprovalRequestV1>(body)
            .ok()
            .filter(ApprovalRequestV1::valid)
        else {
            return HttpResponse::error(400, "admission_approval_invalid");
        };
        let Some(assertion) = assertion else {
            return presence_refusal(presence::PresenceError::required(
                "owner_presence_assertion_required",
            ));
        };
        let Ok(resident_session_id) = random_id("rsess-") else {
            return HttpResponse::error(503, "os_random_unavailable");
        };
        let closed = entrance.gate();
        if *closed {
            return entrance_closed();
        }
        self.settle_unanswered();
        // One approval at a time per application.
        let (application, display_name, provider) = {
            let mut waiting = entrance.waiting_now(now);
            let Some(admission) = waiting.admission(admission_id) else {
                return HttpResponse::error(404, "admission_not_found");
            };
            if !matches!(admission.decision, Decision::Pending) {
                return HttpResponse::error(409, "admission_not_pending");
            }
            let (name, provider) = match self.approval_names(&admission.application, &approval) {
                Ok(named) => named,
                Err(refused) => return refused,
            };
            admission.decision = Decision::Approving;
            (admission.application.clone(), name, provider)
        };
        let settle = |decision: Decision| {
            if let Some(admission) = lock(&entrance.waiting).admission(admission_id) {
                admission.decision = decision;
            }
            entrance.changed();
        };
        // The assertion must answer the binding at the Task's grant epoch
        // now; the runtime checks the same binding when it appends.
        let Some(grant_epoch) = self.task_grant_epoch(&application.task_id) else {
            settle(Decision::Pending);
            return owner_refusal(
                ResidentError::new(Code::NotFoundOrForbidden),
                "admission_task_unavailable",
            );
        };
        let record = match self
            .presence
            .verify(&assertion, Some(&application.binding(grant_epoch)))
        {
            Ok(record) => record,
            Err(error) => {
                settle(Decision::Pending);
                return presence_refusal(error);
            }
        };
        let Some(typed) = presence_record(&record) else {
            settle(Decision::Pending);
            return HttpResponse::error(500, "presence_record_unreadable");
        };
        // One that applied through OAuth gets its tokens from its code; an
        // attached work joins its connection, which has them.
        let attached = application.via == Via::Attach;
        let made = if attached {
            entrance
                .add_task(&application.connection_id, &application.task_id)
                .map(|added| (None, added))
        } else {
            entrance
                .issue(&application, &display_name, &provider, now)
                .map(|credential| (credential, false))
        };
        let prepared = match made {
            Ok((credential, added)) => Prepared {
                credential,
                added,
                display_name,
                provider,
                approved_at_unix_ms: now,
            },
            Err(code) => {
                settle(Decision::Pending);
                return owner_refusal(
                    ResidentError::new(code),
                    if attached {
                        "work_not_attached"
                    } else {
                        "credential_not_issued"
                    },
                );
            }
        };
        let admission = ResidentAdmissionV1 {
            resident_session_id: resident_session_id.clone(),
            admission_request_id: application.admission_id.clone(),
            subject_id: application.subject_id.clone(),
            connection_id: application.connection_id.clone(),
            display_name: prepared.display_name.clone(),
            provider: prepared.provider.clone(),
            provider_verified: false,
            role: application.role,
            operations: application.operations.clone(),
            expires_at_unix_ms: application.grant_expires_at_unix_ms,
            oauth: application.oauth_admission(),
        };
        let error = match resident::admit_resident(
            &self.store,
            &application.task_id,
            &admission,
            &typed,
            now,
        ) {
            Ok(task) => return self.admitted(&application, prepared, &task),
            Err(error) => error,
        };
        // The answer can be lost after the record was written: the record
        // decides, and while it cannot be read nothing is decided.
        match self.recorded_approval(error.code, &application) {
            Some(Some(task)) => self.admitted(&application, prepared, &task),
            Some(None) => {
                self.not_admitted(&application, &prepared);
                owner_refusal(error, "admission_not_recorded")
            }
            None => {
                settle(Decision::Unanswered(Box::new(prepared)));
                owner_refusal(error, "admission_unanswered")
            }
        }
    }

    /// What the record holds of an approval the runtime answered with
    /// `code`: the Task once it names this application's admission,
    /// `Some(None)` when it does not, None when it cannot be told.
    fn recorded_approval(
        &self,
        code: Code,
        application: &Application,
    ) -> Option<Option<TaskSnapshotV1>> {
        if code != Code::PersistenceFailed {
            return Some(None);
        }
        let task = self.store.load(&application.task_id).ok()?;
        let recorded = task.events.iter().any(|event| {
            matches!(&event.payload, TaskEventV1::ResidentAdmitted(admitted)
                if admitted.admission_request_id == application.admission_id)
        });
        Some(recorded.then_some(task))
    }

    /// An approval that was not recorded is taken back: a credential that
    /// was never granted anything is forgotten, a work it added is removed,
    /// and the application waits again.
    fn not_admitted(&self, application: &Application, prepared: &Prepared) {
        let entrance = &self.resident;
        if application.via != Via::Attach {
            entrance.forget(&application.connection_id);
        } else if prepared.added {
            entrance.remove_task(&application.connection_id, &application.task_id);
        }
        if let Some(admission) = lock(&entrance.waiting).admission(&application.admission_id) {
            admission.decision = Decision::Pending;
        }
        entrance.changed();
    }

    /// An approval the record holds (`task` is it): the application is
    /// approved, unless its connection was revoked meanwhile; then what was
    /// recorded ends at once.
    fn admitted(
        &self,
        application: &Application,
        prepared: Prepared,
        task: &TaskSnapshotV1,
    ) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let settle = |decision: Decision, as_decided: &'static str| {
            let mut waiting = lock(&entrance.waiting);
            if let Some(admission) = waiting.admission(&application.admission_id) {
                admission.decision = decision;
            }
            waiting.decide(
                application.clone(),
                as_decided,
                now,
                Some((&prepared.display_name, &prepared.provider)),
            );
            drop(waiting);
            entrance.changed();
        };
        let revoked = match entrance.connection(&application.connection_id) {
            Ok(Some(connection)) => connection.revoked,
            Ok(None) => Some("connection_revoked".to_string()),
            Err(_) => None,
        };
        if let Some(reason) = revoked {
            let outcome = self.end_grant(&application.task_id, &application.subject_id, &reason);
            settle(Decision::Denied, "revoked");
            return HttpResponse::json(
                409,
                json!({"ok": false, "error": "connection_revoked_meanwhile",
                       "grant_outcome": outcome, "admission_id": application.admission_id,
                       "task_id": application.task_id, "subject_id": application.subject_id,
                       "connection_id": application.connection_id,
                       "acceptance_eligible": false, "release_proof": false,
                       "direct_merge": false}),
            );
        }
        let (grant_epoch, writer_epoch) = task.external.as_ref().map_or((0, 0), |external| {
            (external.grant_epoch, external.writer_epoch)
        });
        let recorded = task.events.iter().find_map(|event| match &event.payload {
            TaskEventV1::ResidentAdmitted(admitted)
                if admitted.admission_request_id == application.admission_id =>
            {
                Some(admitted)
            }
            _ => None,
        });
        let answer = HttpResponse::json(
            200,
            json!({
                "ok": true, "admission_id": application.admission_id, "state": "approved",
                "via": application.via.as_str(),
                "task_id": application.task_id, "subject_id": application.subject_id,
                "connection_id": application.connection_id,
                "resident_session_id": recorded.map(|admitted| &admitted.resident_session_id),
                "display_name": prepared.display_name, "provider": prepared.provider,
                "provider_verified": false, "role": application.role,
                "operations": application.operations,
                "grant_expires_at_unix_ms": application.grant_expires_at_unix_ms,
                "grant_epoch": grant_epoch, "writer_epoch": writer_epoch,
                "owner_presence": recorded.map(|admitted| &admitted.presence),
                "acceptance_eligible": false, "release_proof": false,
            }),
        );
        settle(
            Decision::Approved {
                credential: prepared.credential,
                grant_epoch,
                writer_epoch,
                approved_at_unix_ms: prepared.approved_at_unix_ms,
                delivered: false,
                dropped: match application.via {
                    Via::Invitation => None,
                    Via::Oauth => Some("authorization_code"),
                    Via::Attach => Some("attached"),
                },
            },
            "approved",
        );
        answer
    }

    /// The approvals whose answer was lost, asked of the record again: the
    /// owner's screen reads before it shows or changes anything of them.
    fn settle_unanswered(&self) {
        let unanswered: Vec<Application> = lock(&self.resident.waiting)
            .admissions
            .iter()
            .filter(|admission| matches!(admission.decision, Decision::Unanswered(_)))
            .map(|admission| admission.application.clone())
            .collect();
        for application in unanswered {
            let Some(recorded) = self.recorded_approval(Code::PersistenceFailed, &application)
            else {
                continue;
            };
            // Only one caller settles it.
            let prepared = {
                let mut waiting = lock(&self.resident.waiting);
                let Some(admission) = waiting.admission(&application.admission_id) else {
                    continue;
                };
                match std::mem::replace(&mut admission.decision, Decision::Approving) {
                    Decision::Unanswered(prepared) => *prepared,
                    other => {
                        admission.decision = other;
                        continue;
                    }
                }
            };
            match recorded {
                Some(task) => {
                    self.admitted(&application, prepared, &task);
                }
                None => self.not_admitted(&application, &prepared),
            }
        }
    }

    /// The recorded admission of a connection, read strictly: what its
    /// client and redirect host were when the owner admitted it. None when
    /// no Task of it can be read, or the record names another client.
    fn recorded_admission(&self, connection: &ConnectionV1) -> Option<ResidentAdmittedV1> {
        connection.tasks.iter().find_map(|task_id| {
            let task = self.store.load(task_id).ok()?;
            task.events
                .into_iter()
                .find_map(|event| match event.payload {
                    TaskEventV1::ResidentAdmitted(admitted)
                        if admitted.connection_id == connection.connection_id
                            && admitted.subject_id == connection.subject_id
                            && admitted.oauth.as_ref().map(|oauth| &oauth.client_id)
                                == connection.oauth.as_ref().map(|oauth| &oauth.client_id) =>
                    {
                        Some(admitted)
                    }
                    _ => None,
                })
        })
    }

    /// `POST /owner/connections/{id}/attach` (H7): a pending application of
    /// an existing connection and its subject for a further work. It grants
    /// nothing: the owner approves it like any other, with presence.
    fn owner_attach(&self, connection_id: &str, body: &[u8]) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let Some(request) = strict_json(body)
            .ok()
            .and_then(|value| serde_json::from_value::<AttachRequestV1>(value).ok())
            .filter(|request| operations_grantable(request.role, &request.operations))
        else {
            return HttpResponse::error(400, "attach_request_invalid");
        };
        let closed = entrance.gate();
        if *closed {
            return entrance_closed();
        }
        let connection = match entrance.connection(connection_id) {
            Ok(Some(connection)) => connection,
            Ok(None) => return HttpResponse::error(404, "connection_not_found"),
            Err(code) => {
                return owner_refusal(ResidentError::new(code), "connections_unreadable");
            }
        };
        if connection.revoked.is_some() {
            return HttpResponse::error(409, "connection_revoked");
        }
        let (task, deadline) = match self.owner_open_task(&request.task_id, now) {
            Ok(open) => open,
            Err(refused) => return refused,
        };
        let grant_expires_at_unix_ms = request.grant_expires_at_unix_ms.unwrap_or(deadline);
        if grant_expires_at_unix_ms <= now || grant_expires_at_unix_ms > deadline {
            return HttpResponse::error(400, "invitation_grant_expiry_invalid");
        }
        let active = task.external.as_ref().is_some_and(|external| {
            external.residents.iter().any(|resident| {
                resident.subject_id == connection.subject_id
                    && resident.state == ResidentStateV1::Active
            })
        });
        if active {
            return HttpResponse::error(409, "already_participating");
        }
        if !connection.tasks.contains(&task.task_id)
            && connection.tasks.len() >= MAX_CONNECTION_TASKS
        {
            return HttpResponse::error(409, "connection_task_limit_reached");
        }
        let Some(admitted) = self.recorded_admission(&connection) else {
            return HttpResponse::error(409, "attach_admission_unreadable");
        };
        let (Ok(admission_id), Ok(unused_poll_secret)) = (random_id("adm-"), secret("krp_")) else {
            return HttpResponse::error(503, "os_random_unavailable");
        };
        let application = Application {
            admission_id,
            via: Via::Attach,
            invitation_id: None,
            label: None,
            task_id: task.task_id.clone(),
            role: request.role,
            operations: request.operations,
            grant_expires_at_unix_ms,
            client_name: connection.client_name.clone(),
            applied_at_unix_ms: now,
            connection_id: connection.connection_id.clone(),
            subject_id: connection.subject_id.clone(),
            oauth: connection
                .oauth
                .as_ref()
                .zip(admitted.oauth)
                .map(|(oauth, recorded)| OAuthApplication {
                    client_id: recorded.client_id,
                    redirect_host: recorded.redirect_host,
                    resource: oauth.resource.clone(),
                    scope: oauth.scope.clone(),
                    offline: oauth.offline,
                    confirmation: None,
                }),
        };
        if let Some(reason) = application.provider_refusal(&connection.provider) {
            return HttpResponse::error(409, reason);
        }
        {
            let mut waiting = entrance.waiting_now(now);
            if waiting.admissions.iter().any(|admission| {
                matches!(
                    admission.decision,
                    Decision::Pending | Decision::Approving | Decision::Unanswered(_)
                ) && admission.application.connection_id == application.connection_id
                    && admission.application.task_id == application.task_id
            }) {
                return HttpResponse::error(409, "attach_pending");
            }
            if waiting.admissions.len() >= MAX_ADMISSIONS {
                return HttpResponse::error(409, "admission_limit_reached");
            }
            waiting.admissions.push(Admission {
                application: application.clone(),
                // Nobody holds it: the connection has its tokens already.
                poll_secret_sha256: sha256(unused_poll_secret.as_bytes()),
                decision: Decision::Pending,
            });
        }
        entrance.changed();
        HttpResponse::json(
            200,
            json!({
                "ok": true, "admission_id": application.admission_id, "state": "pending",
                "via": application.via.as_str(), "task_id": application.task_id,
                "connection_id": application.connection_id,
                "subject_id": application.subject_id,
                "role": application.role, "operations": application.operations,
                "grant_expires_at_unix_ms": application.grant_expires_at_unix_ms,
                "expires_unix_ms": application.expires_unix_ms(),
                "acceptance_eligible": false, "release_proof": false,
            }),
        )
    }

    /// `POST /owner/admissions/{id}/deny` with `{}`.
    fn owner_deny(&self, admission_id: &str, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        let now = self.resident.clock.now();
        self.settle_unanswered();
        let mut waiting = self.resident.waiting_now(now);
        let Some(admission) = waiting.admission(admission_id) else {
            return HttpResponse::error(404, "admission_not_found");
        };
        if !matches!(admission.decision, Decision::Pending) {
            return HttpResponse::error(409, "admission_not_pending");
        }
        admission.decision = Decision::Denied;
        let denied = admission.application.clone();
        waiting.decide(denied, "denied", now, None);
        drop(waiting);
        self.resident.changed();
        HttpResponse::json(
            200,
            json!({"ok": true, "admission_id": admission_id, "state": "denied",
                   "acceptance_eligible": false, "release_proof": false}),
        )
    }

    /// `POST /owner/tasks/{id}/residents/{subject_id}/revoke` with `{}`: the
    /// grant is revoked through the runtime (no presence: authority shrinks).
    fn owner_revoke_resident(&self, task_id: &str, subject_id: &str, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        if let Err(refused) = self.owner_task(task_id) {
            return refused;
        }
        match resident::change_grant(
            &self.store,
            task_id,
            subject_id,
            GrantChangeV1::Revoked,
            "owner_revoked",
        ) {
            Ok(task) => HttpResponse::json(
                200,
                json!({"ok": true, "task_id": task_id, "subject_id": subject_id,
                       "external": task.external.as_ref().map(resident::projection),
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Err(error) => owner_refusal(error, "grant_not_changed"),
        }
    }

    /// `POST /owner/tasks/{id}/writer` with `{subject_id, owner_presence}`
    /// assigns the writer (presence for `assign_writer`), with
    /// `{subject_id: null}` releases it (no presence).
    fn owner_writer(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        let Ok(mut body) = strict_json(body) else {
            return HttpResponse::error(400, "invalid_or_duplicate_json");
        };
        let assertion = body
            .as_object_mut()
            .and_then(|object| object.remove("owner_presence"))
            .filter(|assertion| !assertion.is_null());
        let Ok(request) = serde_json::from_value::<WriterRequestV1>(body) else {
            return HttpResponse::error(400, "writer_request_invalid");
        };
        let task = match self.owner_task(task_id) {
            Ok(task) => task,
            Err(refused) => return refused,
        };
        let assigned = match (request.subject_id, assertion) {
            (None, None) => resident::assign_writer(&self.store, task_id, None, None)
                .map(|task| (task, Value::Null)),
            (None, Some(_)) => return HttpResponse::error(400, "writer_release_takes_no_presence"),
            (Some(_), None) => {
                return presence_refusal(presence::PresenceError::required(
                    "owner_presence_assertion_required",
                ));
            }
            (Some(subject_id), Some(assertion)) => {
                // `assign_writer` (contract 9) as the runtime builds it: the
                // subject's permission before and after at the Task's writer
                // epoch before the change. The runtime checks the record
                // against the same binding when it appends.
                let Some(binding) = task.external.as_ref().and_then(|external| {
                    external
                        .residents
                        .iter()
                        .find(|resident| {
                            resident.subject_id == subject_id
                                && resident.state == ResidentStateV1::Active
                                && resident.role == ResidentRoleV1::Writer
                        })
                        .map(|resident| {
                            resident::writer_binding(
                                task_id,
                                &subject_id,
                                external.writer_epoch,
                                &resident.operations,
                            )
                        })
                }) else {
                    // As the runtime answers it: only an active writer-role
                    // resident can be made the writer.
                    return owner_refusal(
                        ResidentError::new(Code::InvalidInput),
                        "writer_subject_not_eligible",
                    );
                };
                let record = match self.presence.verify(&assertion, Some(&binding)) {
                    Ok(record) => record,
                    Err(error) => return presence_refusal(error),
                };
                let Some(typed) = presence_record(&record) else {
                    return HttpResponse::error(500, "presence_record_unreadable");
                };
                resident::assign_writer(&self.store, task_id, Some(&subject_id), Some(&typed))
                    .map(|task| (task, record.to_value()))
            }
        };
        match assigned {
            Ok((task, record)) => HttpResponse::json(
                200,
                json!({"ok": true, "task_id": task_id,
                       "writer": task.external.as_ref().map(|external| external.writer.clone()),
                       "writer_epoch": task.external.as_ref().map(|external| external.writer_epoch),
                       "owner_presence": record,
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Err(error) => owner_refusal(error, "writer_not_changed"),
        }
    }

    /// `POST /owner/tasks/{id}/boot-check` with `{fix_id, owner_presence}`:
    /// one run of that fixed candidate's boot check, outside the isolation
    /// (presence for `run_boot_check`, bound to the diff the owner read and
    /// to this run). What the record refuses is refused before the assertion
    /// is consumed. The dispatcher starts it.
    fn owner_boot_check(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        let Ok(mut body) = strict_json(body) else {
            return HttpResponse::error(400, "invalid_or_duplicate_json");
        };
        let assertion = body
            .as_object_mut()
            .and_then(|object| object.remove("owner_presence"))
            .filter(|assertion| !assertion.is_null());
        let Ok(request) = serde_json::from_value::<BootCheckRequestV1>(body) else {
            return HttpResponse::error(400, "boot_check_request_invalid");
        };
        let task = match self.owner_task(task_id) {
            Ok(task) => task,
            Err(refused) => return refused,
        };
        let refused = |code, detail| owner_refusal(ResidentError::new(code), detail);
        let Some((external, fixed)) = task.external.as_ref().and_then(|external| {
            let fixed = external
                .fixed
                .iter()
                .find(|fixed| fixed.fix_id == request.fix_id)?;
            Some((external, fixed))
        }) else {
            return refused(Code::NotFoundOrForbidden, "boot_check_fix_not_found");
        };
        if external.open_boot_check().is_some() {
            return refused(Code::ResourcesBusy, "boot_check_already_open");
        }
        if !fixed.boot_check_due() {
            return refused(Code::InvalidInput, "boot_check_not_due");
        }
        if fixed.workspace_revision != external.workspace_revision {
            return refused(Code::StaleRevision, "boot_check_candidate_moved_on");
        }
        match resident::boot_check_judged_by_itself(&self.store, &task, fixed) {
            Ok(false) => {}
            Ok(true) => return refused(Code::InvalidInput, "boot_check_tools_changed"),
            Err(error) => return owner_refusal(error, "boot_check_candidate_unreadable"),
        }
        let Some(assertion) = assertion else {
            return presence_refusal(presence::PresenceError::required(
                "owner_presence_assertion_required",
            ));
        };
        let binding = resident::boot_check_binding(task_id, fixed, &task.request.source.commit);
        let record = match self.presence.verify(&assertion, Some(&binding)) {
            Ok(record) => record,
            Err(error) => return presence_refusal(error),
        };
        let Some(typed) = presence_record(&record) else {
            return HttpResponse::error(500, "presence_record_unreadable");
        };
        match resident::allow_boot_check(&self.store, task_id, &request.fix_id, &typed) {
            Ok(task) => {
                self.dispatch_hint.store(true, Ordering::SeqCst);
                HttpResponse::json(
                    202,
                    json!({"ok": true, "task_id": task_id, "fix_id": request.fix_id,
                           "boot_check": boot_check_of(&task, &request.fix_id),
                           "owner_presence": record.to_value(),
                           "acceptance_eligible": false, "release_proof": false}),
                )
            }
            Err(error) => owner_refusal(error, "boot_check_not_allowed"),
        }
    }

    /// `POST /owner/tasks/{id}/boot-check/stop` with `{fix_id}`: a waiting
    /// boot check ends now, a running one is asked to stop (no presence:
    /// nothing is granted).
    fn owner_stop_boot_check(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        let Some(request) = strict_json(body)
            .ok()
            .and_then(|body| serde_json::from_value::<BootCheckRequestV1>(body).ok())
        else {
            return HttpResponse::error(400, "boot_check_request_invalid");
        };
        if let Err(refused) = self.owner_task(task_id) {
            return refused;
        }
        match resident::stop_boot_check(&self.store, task_id, &request.fix_id) {
            Ok(task) => HttpResponse::json(
                200,
                json!({"ok": true, "task_id": task_id, "fix_id": request.fix_id,
                       "boot_check": boot_check_of(&task, &request.fix_id),
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Err(error) => owner_refusal(error, "boot_check_not_stopped"),
        }
    }

    /// `GET /owner/connections`: every connection the owner approved, with
    /// its subject, Tasks and state, so it can be found and revoked. No
    /// token and no digest.
    fn owner_connections(&self) -> HttpResponse {
        let now = self.resident.clock.now();
        let hosts = self.recorded_hosts();
        match self.resident.connections(now, |connection| {
            hosts.get(&connection.connection_id).cloned()
        }) {
            Ok(connections) => HttpResponse::json(
                200,
                json!({"ok": true, "connections": connections,
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Err(code) => owner_refusal(ResidentError::new(code), "connections_unreadable"),
        }
    }

    /// `POST /owner/connections/{connection_id}/revoke` with `{}`: every
    /// token of the connection dies at once; its subject's grant on each of
    /// its Tasks is revoked through the runtime.
    fn owner_revoke_connection(&self, connection_id: &str, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        if !resident::connection_id_valid(connection_id) {
            return HttpResponse::error(404, "connection_not_found");
        }
        match self.revoke_connection(connection_id, "connection_revoked") {
            Ok(Some(revoked)) => HttpResponse::json(
                200,
                json!({"ok": true, "connection_id": connection_id, "tokens_revoked": true,
                       "tasks": revoked.tasks, "earlier_reason": revoked.earlier,
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Ok(None) => HttpResponse::error(404, "connection_not_found"),
            Err(code) => owner_refusal(ResidentError::new(code), "connection_not_revoked"),
        }
    }

    /// `POST /owner/entrance/close` with `{}` (H6): for the rest of this run
    /// nobody outside applies, authorizes, gets a token or operates, and
    /// nothing of it is recorded. Permits stay; the next start opens it.
    fn owner_close(&self, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        let entrance = &self.resident;
        // Waits for the requests that are being answered: from here on none
        // is under way that could still record.
        let already_closed = {
            let mut closed = entrance
                .closed
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::replace(&mut *closed, true)
        };
        if !already_closed {
            entrance.changed();
        }
        HttpResponse::json(
            200,
            json!({"ok": true, "closed": true, "already_closed": already_closed,
                   "closed_unix_ms": entrance.clock.now(),
                   "acceptance_eligible": false, "release_proof": false}),
        )
    }

    /// Whether a subject still takes part in a Task that has not ended, as
    /// the verified projection shows it; a Task that cannot be read may.
    fn may_take_part(&self, task_id: &str, subject_id: &str) -> bool {
        let snapshot = {
            let index = self.index();
            index.get(task_id).and_then(|entry| entry.snapshot.clone())
        };
        snapshot.is_none_or(|task| {
            !task.state.is_terminal()
                && task.external.as_ref().is_some_and(|external| {
                    external.residents.iter().any(|resident| {
                        resident.subject_id == subject_id
                            && resident.state == ResidentStateV1::Active
                    })
                })
        })
    }

    /// `POST /owner/entrance/revoke-all` with `{}` (H6): every open
    /// invitation cancelled, every pending application denied, every live
    /// connection revoked (and a revoked one again while a work of it still
    /// has an active grant). One outcome per item; `complete` only when each
    /// of them ended.
    fn owner_revoke_all(&self, body: &[u8]) -> HttpResponse {
        if !empty_object(body) {
            return HttpResponse::error(400, "empty_object_required");
        }
        let entrance = &self.resident;
        let now = entrance.clock.now();
        // Alone with the record: no approval, invitation or request of a
        // resident is under way, so nothing is made behind what this ends.
        let _alone = entrance
            .closed
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.settle_unanswered();
        let mut complete = true;
        let (invitations, admissions) = {
            let mut waiting = entrance.waiting_now(now);
            let invitations: Vec<Value> = waiting
                .invitations
                .iter_mut()
                .map(|invitation| {
                    invitation.cancelled = true;
                    json!({"invitation_id": invitation.invitation_id, "outcome": "cancelled"})
                })
                .collect();
            let mut denied = Vec::new();
            let mut admissions = Vec::new();
            for admission in &mut waiting.admissions {
                let outcome = match admission.decision {
                    Decision::Pending => {
                        admission.decision = Decision::Denied;
                        denied.push(admission.application.clone());
                        "denied"
                    }
                    // What became of its approval cannot be read: it may
                    // still be a connection, so this is not done.
                    Decision::Approving | Decision::Unanswered(_) => {
                        complete = false;
                        "being_approved"
                    }
                    Decision::Denied | Decision::Approved { .. } => continue,
                };
                admissions.push(json!({
                    "admission_id": admission.application.admission_id, "outcome": outcome,
                }));
            }
            for application in denied {
                waiting.decide(application, "denied", now, None);
            }
            waiting.purge(now);
            (invitations, admissions)
        };
        let _ = self.refresh_index();
        let listed = {
            let held = lock(&entrance.credentials);
            held.as_ref()
                .map(|file| file.connections.clone())
                .map_err(|_| Code::PersistenceFailed)
        };
        let connections_error = listed.as_ref().err().map(|code| code.as_str());
        complete &= connections_error.is_none();
        let connections: Vec<Value> = listed
            .unwrap_or_default()
            .into_iter()
            .filter(|connection| {
                connection.revoked.is_none()
                    || connection
                        .tasks
                        .iter()
                        .any(|task_id| self.may_take_part(task_id, &connection.subject_id))
            })
            .map(|connection| {
                let (outcome, tokens_revoked, tasks) =
                    match self.revoke_connection(&connection.connection_id, "connection_revoked") {
                        Ok(Some(revoked)) if revoked.earlier.is_some() => {
                            ("already_revoked", true, revoked.tasks)
                        }
                        Ok(Some(revoked)) => ("revoked", true, revoked.tasks),
                        Ok(None) => ("connection_not_found", false, Vec::new()),
                        Err(code) => (code.as_str(), false, Vec::new()),
                    };
                let ended = tasks.iter().all(|task| {
                    matches!(
                        task["outcome"].as_str(),
                        Some("revoked" | "not_active" | "task_terminal")
                    )
                });
                complete &= tokens_revoked && ended;
                json!({
                    "connection_id": connection.connection_id,
                    "subject_id": connection.subject_id,
                    "display_name": connection.display_name,
                    "outcome": outcome, "tokens_revoked": tokens_revoked, "tasks": tasks,
                })
            })
            .collect();
        entrance.changed();
        HttpResponse::json(
            200,
            json!({"ok": true, "complete": complete, "invitations": invitations,
                   "admissions": admissions, "connections": connections,
                   "connections_error": connections_error,
                   "acceptance_eligible": false, "release_proof": false}),
        )
    }

    // ------------------------------------------------------- the owner's screen

    /// The redirect host each connection's recorded admission names, from
    /// the verified projection. It authorizes nothing.
    fn recorded_hosts(&self) -> HashMap<String, String> {
        let _ = self.refresh_index();
        let entries = self.index().snapshot_entries();
        let mut hosts = HashMap::new();
        for task in entries.values().filter_map(|entry| entry.snapshot.as_ref()) {
            if task.external.is_none() {
                continue;
            }
            for event in &task.events {
                if let TaskEventV1::ResidentAdmitted(admitted) = &event.payload
                    && let Some(oauth) = &admitted.oauth
                {
                    hosts.insert(admitted.connection_id.clone(), oauth.redirect_host.clone());
                }
            }
        }
        hosts
    }

    /// `GET /owner/roster` (H2): who is admitted, invited, applying and
    /// connected, and what reached the entrance in this run. Never a code, a
    /// token or digest, an address, a state or the confirmation value.
    fn owner_roster(&self) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let closing = self.server_generation()["closing"] == true;
        self.settle_unanswered();
        let hosts = self.recorded_hosts();
        // What ended by now first, then the revision: a change after it
        // makes the owner's page ask again.
        drop(entrance.waiting_now(now));
        let rev = entrance.revision.load(Ordering::SeqCst);
        let connections = match entrance.connections(now, |connection| {
            hosts.get(&connection.connection_id).cloned()
        }) {
            Ok(connections) => connections,
            Err(code) => return owner_refusal(ResidentError::new(code), "connections_unreadable"),
        };
        let (invitations, applications, decided) = {
            let waiting = lock(&entrance.waiting);
            let invitations: Vec<Value> = waiting
                .invitations
                .iter()
                .chain(waiting.ended.iter().rev())
                .map(|invitation| invitation.to_json(now))
                .collect();
            let applications: Vec<(Application, bool)> = waiting
                .admissions
                .iter()
                .filter_map(|admission| match admission.decision {
                    Decision::Pending => Some((admission.application.clone(), false)),
                    Decision::Approving | Decision::Unanswered(_) => {
                        Some((admission.application.clone(), true))
                    }
                    Decision::Denied | Decision::Approved { .. } => None,
                })
                .collect();
            let decided: Vec<Value> = waiting.decided.iter().rev().map(Decided::to_json).collect();
            (invitations, applications, decided)
        };
        let admissions: Vec<Value> = applications
            .iter()
            .map(|(application, approving)| {
                let mut shown = application.to_json(self.task_grant_epoch(&application.task_id));
                if *approving {
                    shown["state"] = json!("approving");
                }
                shown
            })
            .collect();
        let activity: Vec<Value> = lock(&entrance.facts)
            .activity
            .iter()
            .map(|row| {
                json!({
                    "stage": row.stage.as_str(), "count": row.count,
                    "first_unix_ms": row.first_unix_ms, "last_unix_ms": row.last_unix_ms,
                    "via_relay_proof": row.via_relay_proof,
                    "redirect_host": row.redirect_host, "reason": row.reason,
                })
            })
            .collect();
        HttpResponse::json(
            200,
            json!({
                "ok": true, "schema": "kagiroi.resident.roster.v1", "rev": rev,
                "observed_unix_ms": now,
                "entrance": {
                    "reach": entrance.reach(), "listening": entrance.listen.is_some(),
                    "mcp_url": entrance.resource(), "public_url": entrance.declared_base(),
                    "closed": *entrance.gate(), "closing": closing,
                },
                "admissions": admissions, "invitations": invitations,
                "connections": connections, "activity": activity, "decided": decided,
                "acceptance_eligible": false, "release_proof": false,
            }),
        )
    }

    /// The residents' (v4) Tasks of this repository in the verified
    /// projection, with whether each record is verified now.
    fn resident_entries(&self) -> Vec<(Arc<TaskSnapshotV1>, bool)> {
        let entries: Arc<BTreeMap<String, IndexedTask>> = self.index().snapshot_entries();
        entries
            .values()
            .filter_map(|entry| {
                let task = entry.snapshot.clone()?;
                (task.external.is_some()
                    && Path::new(&task.request.source.repository) == self.repository)
                    .then(|| (task, entry.integrity == RecordIntegrity::Verified))
            })
            .collect()
    }

    /// What of one Task waits for the owner now.
    fn task_waits(&self, task: &TaskSnapshotV1, now: u64) -> TaskWaits {
        let Some(state) = task.external.as_ref() else {
            return TaskWaits::default();
        };
        let mut waits = TaskWaits::default();
        for operation_id in &state.blocked_by_unknown {
            let Some(entry) = state.operation(operation_id) else {
                continue;
            };
            let unconfirmed = recorded_stop(task, entry)
                .is_some_and(|stop| stop.confirmation == StopConfirmationV1::StopUnconfirmed);
            if unconfirmed {
                waits.stop_unconfirmed.push(entry.subject_id.clone());
            } else {
                waits.unknown_result.push(entry.subject_id.clone());
            }
        }
        waits.review = task.state == TaskState::AwaitingApproval;
        waits.reflection_hold = self.reflection_hold(task).is_some();
        waits.writer_missing = task.state == TaskState::Ready
            && !task.cancel_requested
            && !state.expired
            && state.writer.is_none()
            && state
                .handoff
                .as_ref()
                .is_none_or(|handoff| handoff.stage.is_final())
            && state.residents.iter().any(|resident| {
                resident.state == ResidentStateV1::Active
                    && resident.role == ResidentRoleV1::Writer
                    && now < resident.expires_at_unix_ms
            });
        waits
    }

    /// `entrance` of `GET /tasks` (H1): the roster's revision and what waits
    /// for the owner. The owner's page needs no poll of its own for it.
    pub(super) fn entrance_notice(&self) -> Value {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        self.settle_unanswered();
        let applications = entrance.waiting_now(now).pending().count();
        let waits: Vec<TaskWaits> = self
            .resident_entries()
            .iter()
            .map(|(task, _)| self.task_waits(task, now))
            .collect();
        let (kind, count) = heaviest(&waits, applications);
        // The generation closes by time: the revision says it once.
        let closing = self.server_generation()["closing"] == true;
        let flipped = std::mem::replace(&mut lock(&entrance.facts).closing, closing) != closing;
        if flipped {
            entrance.changed();
        }
        json!({
            "rev": entrance.revision.load(Ordering::SeqCst),
            "waiting": {"kind": kind, "count": count},
        })
    }

    /// When this run accepted a Task's operations, by event sequence (H8).
    pub(super) fn observed_at(&self, task_id: &str) -> Value {
        let facts = lock(&self.resident.facts);
        let times: BTreeMap<String, u64> = facts
            .observed
            .get(task_id)
            .map(|times| {
                times
                    .iter()
                    .map(|(sequence, at)| (sequence.to_string(), *at))
                    .collect()
            })
            .unwrap_or_default();
        json!(times)
    }

    /// The desktop feeder's last read (H10), for `GET /context`.
    pub(super) fn desktop_view_read(&self) -> (Value, Value) {
        match &lock(&self.resident.facts).desktop_read {
            Some((at, run)) => (json!(at), json!(run)),
            None => (Value::Null, Value::Null),
        }
    }

    /// How many files a Task's saved candidate changes; None when that
    /// cannot be read. Read once per saved candidate.
    fn changed_files(&self, task: &TaskSnapshotV1, state: &ExternalResidentStateV1) -> Option<u64> {
        let Some(head) = &state.candidate_head else {
            return (state.workspace_revision == 0).then_some(0);
        };
        if let Some((known, count)) = lock(&self.resident.facts).changed_files.get(&task.task_id)
            && known == head
        {
            return Some(*count);
        }
        let manifest = task
            .events
            .iter()
            .rev()
            .find_map(|event| match &event.payload {
                TaskEventV1::ResidentOperationFinished(finished) => match &finished.result {
                    OperationResultV1::Saved { manifest, .. } if manifest.sha256 == *head => {
                        Some(manifest.name.clone())
                    }
                    _ => None,
                },
                _ => None,
            })?;
        let bytes =
            kagiroi_task_runtime::runner::read_artifact_for_snapshot(&self.store, task, &manifest)
                .ok()?;
        let count = serde_json::from_slice::<Value>(&bytes).ok()?["files"]
            .as_array()?
            .len() as u64;
        let mut facts = lock(&self.resident.facts);
        if facts.changed_files.len() >= MAX_OBSERVED_TASKS {
            facts.changed_files.clear();
        }
        facts
            .changed_files
            .insert(task.task_id.clone(), (head.clone(), count));
        Some(count)
    }

    /// `GET /owner/desktop-view` (H10): the bounded, read-only copy a
    /// desktop on this Mac shows. It names no Task, connection, client or
    /// operation, no host, path, text of an AI, code or token.
    fn owner_desktop_view(&self, request: &HttpRequest) -> HttpResponse {
        let entrance = &self.resident;
        let now = entrance.clock.now();
        let Ok(identity) = &entrance.identity else {
            return HttpResponse::error(503, "resident_entrance_unavailable");
        };
        if self.refresh_index().is_err() {
            return HttpResponse::error(503, "task_records_unreadable");
        }
        let connections = {
            let held = lock(&entrance.credentials);
            match held.as_ref() {
                Ok(file) => file.connections.clone(),
                Err(_) => {
                    return owner_refusal(
                        ResidentError::new(Code::PersistenceFailed),
                        "connections_unreadable",
                    );
                }
            }
        };
        let applications = entrance.waiting_now(now).pending().count();
        let unreadable = {
            let index = self.index();
            index
                .tasks()
                .filter(|entry| entry.integrity != RecordIntegrity::Verified)
                .count()
        };
        let tasks = self.resident_entries();
        let waits: Vec<TaskWaits> = tasks
            .iter()
            .map(|(task, _)| self.task_waits(task, now))
            .collect();
        let contacts = lock(&entrance.facts).contacts.clone();
        let mut rows: Vec<DesktopRow> = Vec::new();
        for ((task, verified), waits) in tasks.iter().zip(&waits) {
            let Some(state) = task.external.as_ref() else {
                continue;
            };
            for resident in &state.residents {
                let connection = connections
                    .iter()
                    .find(|known| known.connection_id == resident.connection_id);
                let contact = contacts
                    .get(&resident.connection_id)
                    .copied()
                    .unwrap_or_default();
                let facts = RowFacts {
                    task,
                    state,
                    resident,
                    verified: *verified,
                    waits,
                    connection,
                    contact,
                };
                if facts.shown() {
                    rows.push(facts.row(self));
                }
            }
        }
        rows.sort_by(|left, right| left.order.cmp(&right.order));
        let residents = rows.len();
        let shown: Vec<Value> = rows
            .into_iter()
            .take(DESKTOP_ROWS)
            .enumerate()
            .map(|(index, mut row)| {
                row.body["row_ref"] = json!(index + 1);
                row.body
            })
            .collect();
        let (kind, count) = heaviest(&waits, applications);
        let generation = self.server_generation();
        let remaining = generation["remaining_ms"].as_u64().unwrap_or(0);
        let closing = generation["closing"] == true;
        let ending = closing || remaining < GENERATION_ENDING_MS;
        let (step, step_count) = match kind {
            Some(kind) => (kind, count),
            None if ending => ("generation_ending", 1),
            None => ("none", 0),
        };
        let tag = |text: &str| sha256_hex(text)[..16].to_string();
        let open = |task: &TaskSnapshotV1| !task.state.is_terminal();
        let response = HttpResponse::json(
            200,
            json!({
                "ok": true, "schema": "kagiroi.desktop.host_view.source.v1",
                "observed_unix_ms": now,
                "installation_tag": tag(&identity.installation_id),
                "generation_tag": tag(&entrance.generation.generation_id),
                "generation": if remaining == 0 { "ended" } else if closing { "closing" }
                    else { "accepting" },
                "generation_ends_unix_ms": entrance.generation.ends_at_unix_ms,
                "entrance": if entrance.listen.is_none() { "off" }
                    else if *entrance.gate() { "closed" } else { entrance.reach() },
                "owner_step": step, "owner_step_count": step_count,
                "counts": {
                    "open_tasks": tasks.iter().filter(|(task, _)| open(task)).count(),
                    "awaiting_review": waits.iter().filter(|waits| waits.review).count(),
                    "pending_applications": applications,
                    "unknown_results": waits.iter()
                        .map(|waits| waits.stop_unconfirmed.len() + waits.unknown_result.len())
                        .sum::<usize>(),
                    "unreadable_records": unreadable, "residents": residents,
                },
                "rows": shown,
                "acceptance_eligible": false, "release_proof": false,
            }),
        );
        if response.body.len() > MAX_DESKTOP_VIEW_BYTES {
            return HttpResponse::error(503, "desktop_view_too_large");
        }
        let run = request
            .headers
            .get(DESKTOP_RUN_HEADER)
            .filter(|run| {
                run.len() == 4
                    && run
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
            })
            .cloned();
        lock(&entrance.facts).desktop_read = Some((now, run));
        response
    }
}

/// What of one Task waits for the owner: the subjects of its unresolved
/// unknown results, apart those whose stop was not confirmed, and the rest.
#[derive(Default)]
struct TaskWaits {
    stop_unconfirmed: Vec<String>,
    unknown_result: Vec<String>,
    review: bool,
    reflection_hold: bool,
    writer_missing: bool,
}

/// The kind that comes first in the owner's fixed order, and how many of it.
fn heaviest(waits: &[TaskWaits], applications: usize) -> (Option<&'static str>, usize) {
    let sum = |count: fn(&TaskWaits) -> usize| waits.iter().map(count).sum::<usize>();
    [
        (
            "stop_unconfirmed",
            sum(|waits| waits.stop_unconfirmed.len()),
        ),
        ("unknown_result", sum(|waits| waits.unknown_result.len())),
        ("application", applications),
        ("review", sum(|waits| usize::from(waits.review))),
        (
            "reflection_hold",
            sum(|waits| usize::from(waits.reflection_hold)),
        ),
        (
            "writer_missing",
            sum(|waits| usize::from(waits.writer_missing)),
        ),
    ]
    .into_iter()
    .find(|(_, count)| *count > 0)
    .map_or((None, 0), |(kind, count)| (Some(kind), count))
}

/// The stop an operation's recorded end holds, if it was asked to stop.
fn recorded_stop(task: &TaskSnapshotV1, entry: &OperationEntryV1) -> Option<StopV1> {
    match resident::operation_view(task, entry).result {
        Some(OperationResultV1::Executed { stop, .. }) => stop,
        _ => None,
    }
}

/// One resident of one Task, with what the desktop's row is made of.
struct RowFacts<'a> {
    task: &'a TaskSnapshotV1,
    state: &'a ExternalResidentStateV1,
    resident: &'a ResidentEntryV1,
    verified: bool,
    waits: &'a TaskWaits,
    connection: Option<&'a ConnectionV1>,
    contact: Contact,
}

/// A row and where it comes: the kind that waits, the pen, a started
/// operation, then the Task and the subject.
struct DesktopRow {
    order: (u8, bool, bool, String, String),
    body: Value,
}

impl RowFacts<'_> {
    fn active(&self) -> bool {
        self.resident.state == ResidentStateV1::Active
    }

    fn pen(&self) -> bool {
        self.state.writer.as_deref() == Some(self.resident.subject_id.as_str())
    }

    fn operations(&self) -> impl Iterator<Item = &OperationEntryV1> {
        self.state
            .operations
            .iter()
            .filter(|entry| entry.subject_id == self.resident.subject_id)
    }

    /// Its open operation: a started one before an accepted one.
    fn open(&self) -> Option<&OperationEntryV1> {
        self.operations()
            .find(|entry| entry.state == OperationStateV1::Started)
            .or_else(|| self.operations().find(|entry| entry.state.is_open()))
    }

    /// An active resident of a Task that has not ended, and one that no
    /// longer takes part only while something of it is not over.
    fn shown(&self) -> bool {
        let subject = &self.resident.subject_id;
        !self.task.state.is_terminal()
            && (self.active()
                || self.open().is_some()
                || self.waits.stop_unconfirmed.contains(subject)
                || self.waits.unknown_result.contains(subject))
    }

    /// The five stages of a connection, from records and this run's own
    /// observations; 0 for a work added to a connection that existed.
    fn rung(&self) -> u8 {
        if self.attached() {
            return 0;
        }
        // An owner's settlement of an unknown result is no operation that
        // was recorded as succeeded.
        let operated = self.operations().any(|entry| {
            entry.state == OperationStateV1::Succeeded
                && !matches!(
                    resident::operation_view(self.task, entry).result,
                    Some(OperationResultV1::Resolved { .. })
                )
        });
        let keyed = self.connection.is_some_and(|connection| {
            !connection.used_refresh_tokens.is_empty()
                || (connection.oauth.is_some()
                    && (!connection.access_tokens.is_empty() || connection.refresh_token.is_some()))
        });
        if operated {
            5
        } else if self.contact.first_contact_unix_ms.is_some() {
            4
        } else if keyed || self.contact.first_token_unix_ms.is_some() {
            3
        } else {
            2
        }
    }

    fn attached(&self) -> bool {
        self.connection.is_some_and(|connection| {
            connection
                .tasks
                .first()
                .is_some_and(|first| *first != self.task.task_id)
        })
    }

    /// The verification of the candidate as it is now, or the last pass of
    /// an earlier version.
    fn verification(&self) -> (&'static str, Option<u64>) {
        let current = self
            .state
            .fixed
            .iter()
            .rev()
            .find(|fixed| fixed.workspace_revision == self.state.workspace_revision);
        let named = |fixed: &FixedCandidateV1| match fixed.verification {
            None => "running",
            Some(_) if fixed.boot_check_open() => "running",
            Some(result) if result.passed => "passed_current",
            Some(result) => match result.outcome {
                VerificationOutcomeV1::Completed | VerificationOutcomeV1::Failed => {
                    "failed_current"
                }
                VerificationOutcomeV1::Cancelled => "cancelled",
                VerificationOutcomeV1::Unknown => "unknown",
                VerificationOutcomeV1::EvaluatorChanged => "evaluator_changed",
                VerificationOutcomeV1::BootCheckRemaining => "boot_check_remaining",
                VerificationOutcomeV1::BootInconclusive => "boot_inconclusive",
                VerificationOutcomeV1::CancelledGenerationEnd => "cancelled_generation_end",
            },
        };
        if let Some(fixed) = current {
            return (named(fixed), Some(fixed.workspace_revision));
        }
        self.state
            .fixed
            .iter()
            .rev()
            .find(|fixed| fixed.verification.is_some_and(|result| result.passed))
            .map_or(("none", None), |fixed| {
                ("passed_earlier", Some(fixed.workspace_revision))
            })
    }

    /// Where the work stands on the path 依頼 → 作業 → 検証 → あなたの確認 →
    /// 反映. It shows the order, never how long.
    fn station(&self) -> u8 {
        match self.task.state {
            TaskState::Submitted | TaskState::Admitted | TaskState::Planning => 1,
            TaskState::AwaitingApproval => 4,
            TaskState::Applying | TaskState::Completed => 5,
            TaskState::Ready | TaskState::Executing => match self.verification().0 {
                "passed_current" => 4,
                "running"
                | "failed_current"
                | "unknown"
                | "evaluator_changed"
                | "boot_check_remaining"
                | "cancelled_generation_end" => 3,
                _ if self.state.status == ExternalStatusV1::Verifying => 3,
                _ => 2,
            },
            _ => 0,
        }
    }

    /// Whether a stop of it is asked for, confirmed or could not be
    /// confirmed, each from its own record.
    fn stop(&self) -> &'static str {
        if self
            .waits
            .stop_unconfirmed
            .contains(&self.resident.subject_id)
        {
            return "unconfirmed";
        }
        let asked = |entry: &OperationEntryV1| {
            self.task.cancel_requested
                || self.state.expired
                || !self.active()
                // A verification belongs to the Task and goes on (6.1.2).
                || (!self.pen()
                    && entry.operation.needs_writer()
                    && entry.operation != OperationKindV1::Validate)
                || self.operations().any(|other| {
                    other.operation == OperationKindV1::Cancel
                        && matches!(resident::operation_view(self.task, other).result,
                            Some(OperationResultV1::Cancel { operation_id, .. })
                                if operation_id == entry.operation_id)
                })
        };
        if self
            .operations()
            .any(|entry| entry.state == OperationStateV1::Started && asked(entry))
        {
            return "requested";
        }
        let last = self
            .operations()
            .filter(|entry| entry.finished_sequence.is_some())
            .max_by_key(|entry| entry.finished_sequence);
        match last.and_then(|entry| recorded_stop(self.task, entry)) {
            Some(stop) if stop.confirmation == StopConfirmationV1::Stopped => "confirmed",
            _ => "none",
        }
    }

    /// What of this row waits for the owner. A Task's own waiting is on its
    /// writer's row, on every active one while nobody writes.
    fn waiting(&self) -> (u8, &'static str) {
        let subject = &self.resident.subject_id;
        let here = self.pen() || (self.state.writer.is_none() && self.active());
        if self.waits.stop_unconfirmed.contains(subject) {
            (0, "stop_unconfirmed")
        } else if self.waits.unknown_result.contains(subject) {
            (1, "unknown_result")
        } else if self.waits.review && here {
            (2, "review")
        } else if self.waits.reflection_hold && here {
            (3, "reflection_hold")
        } else if self.waits.writer_missing
            && self.active()
            && self.resident.role == ResidentRoleV1::Writer
        {
            (4, "writer_missing")
        } else {
            (5, "none")
        }
    }

    fn row(&self, api: &HostApi) -> DesktopRow {
        let (task, state, resident) = (self.task, self.state, self.resident);
        let (rank, waiting) = self.waiting();
        let open = self.open();
        let started = open.is_some_and(|entry| entry.state == OperationStateV1::Started);
        let (verification, verification_revision) = self.verification();
        let tag = resident
            .subject_id
            .strip_prefix("subj-")
            .and_then(|digits| digits.get(..4))
            .unwrap_or_default();
        // Project only the codes understood by HostViewProviderV1.
        let provider = DESKTOP_PROVIDERS
            .into_iter()
            .find(|known| *known == resident.provider)
            .unwrap_or("other");
        let body = json!({
            "tag": tag,
            "row_key": &sha256_hex(&format!("desktop-row-v1\0{}\0{}\0{}", api.resident.generation.generation_id, task.task_id, resident.subject_id))[..16],
            "name": plain_text(&resident.display_name, DESKTOP_NAME_BYTES),
            "intent": plain_text(&task.request.intent, DESKTOP_INTENT_BYTES),
            "task_state": task.state, "external_status": state.status,
            "record": if self.verified { "verified" } else { "last_verified" },
            "scope": resident::SCOPE, "pen": self.pen(), "role": resident.role,
            "resident_state": resident.state,
            "provider": provider, "provider_verified": resident.provider_verified,
            "rung": self.rung(), "attached": self.attached(),
            "verification": verification, "verification_revision": verification_revision,
            "operation": open.map(|entry| json!({
                "kind": entry.operation, "state": entry.state,
            })),
            "stop": self.stop(), "station": self.station(), "waiting": waiting,
            "cancel_requested": task.cancel_requested, "expired": state.expired,
            "handoff_open": state.handoff.as_ref()
                .is_some_and(|handoff| !handoff.stage.is_final()),
            "reflection_hold": self.waits.reflection_hold,
            "presence_warning": api.presence_warning(task).is_some(),
            "changed_files": api.changed_files(task, state),
            "revision": state.workspace_revision, "operations": resident.operations,
            "sequence": task.sequence, "expires_unix_ms": resident.expires_at_unix_ms,
        });
        DesktopRow {
            order: (
                rank,
                !self.pen(),
                !started,
                task.task_id.clone(),
                resident.subject_id.clone(),
            ),
            body,
        }
    }
}

// ------------------------------------------------------------------ the listener

/// The residents' listener (contract 12): its own acceptor and handlers,
/// beside the owner's, with the owner listener's read and write deadlines.
/// A request takes one request of the residents' budget once it is
/// authenticated and inside its window; a request is never held open for an
/// operation's run.
pub struct ResidentService {
    stop: Arc<AtomicBool>,
    /// The handlers' queue. Held here, not by a local, so that a partial
    /// start and every join close it before waiting for the handlers.
    sender: Option<mpsc::SyncSender<TcpStream>>,
    acceptor: Option<JoinHandle<()>>,
    handlers: Vec<JoinHandle<()>>,
}

impl ResidentService {
    /// Binds the residents' address: loopback IPv4 only.
    pub fn bind(address: SocketAddr) -> Result<TcpListener, String> {
        if !address.ip().is_loopback() || !address.is_ipv4() || address.port() == 0 {
            return Err("resident_loopback_ipv4_required".into());
        }
        TcpListener::bind(address).map_err(|_| "resident_listen_failed".to_string())
    }

    /// Serves `listener` for `api` until `join`.
    pub fn start(api: Arc<HostApi>, listener: TcpListener) -> Result<Self, String> {
        listener
            .set_nonblocking(true)
            .map_err(|_| "resident_listen_failed")?;
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::sync_channel::<TcpStream>(CONNECTION_QUEUE);
        let receiver = Arc::new(Mutex::new(receiver));
        // The service owns the only sender until the acceptor takes a copy:
        // an early return drops the service, whose join closes the queue.
        let mut service = Self {
            stop: stop.clone(),
            sender: Some(sender),
            acceptor: None,
            handlers: Vec::new(),
        };
        for _ in 0..HANDLER_THREADS {
            let api = api.clone();
            let receiver = receiver.clone();
            let handler = thread::Builder::new()
                .name("resident-http".into())
                .spawn(move || {
                    loop {
                        let next = lock(&receiver).recv();
                        let Ok(mut stream) = next else {
                            break;
                        };
                        let answer = match read_request_with(&mut stream, RESIDENT_TARGET) {
                            Ok(request) => api.resident_answer(&request),
                            Err(code) => api.resident_unreadable(code),
                        };
                        let _ = write_answer(&mut stream, &answer);
                    }
                })
                .map_err(|_| "resident_handler_spawn_failed".to_string())?;
            service.handlers.push(handler);
        }
        // The acceptor's own copy of the queue's sender.
        let sender = service
            .sender
            .clone()
            .ok_or_else(|| "resident_queue_closed".to_string())?;
        let acceptor = thread::Builder::new()
            .name("resident-accept".into())
            .spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, peer)) => {
                            // BSD accept(2) inherits O_NONBLOCK from the listener.
                            // A connection takes nothing of any budget here: a
                            // request is counted once it is authenticated.
                            if !peer.ip().is_loopback() || stream.set_nonblocking(false).is_err() {
                                continue;
                            }
                            if let Err(mpsc::TrySendError::Full(mut stream)) =
                                sender.try_send(stream)
                            {
                                let now = api.resident.clock.now();
                                let answer = api.resident.refusal(
                                    now,
                                    Code::ResourcesBusy,
                                    Reply::default(),
                                );
                                let _ = write_answer(&mut stream, &answer);
                            }
                        }
                        Err(_) => thread::sleep(Duration::from_millis(10)),
                    }
                }
            })
            .map_err(|_| "resident_acceptor_spawn_failed".to_string())?;
        service.acceptor = Some(acceptor);
        Ok(service)
    }

    /// Stops accepting, closes the queue, lets the handlers finish what they
    /// hold, joins all.
    pub fn join(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::SeqCst);
        let mut failed = self
            .acceptor
            .take()
            .is_some_and(|acceptor| acceptor.join().is_err());
        // With the acceptor's copy gone, this closes the queue: a handler
        // waiting for a connection wakes up and ends.
        self.sender.take();
        for handler in self.handlers.drain(..) {
            failed |= handler.join().is_err();
        }
        if failed {
            Err("resident_handler_panicked".into())
        } else {
            Ok(())
        }
    }
}

impl Drop for ResidentService {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

// ------------------------------------------------------------------ descriptions

/// The residents' endpoints, as `GET /.well-known/kagiroi-resident` lists them.
fn resident_endpoints() -> Value {
    json!([
        {"method": "GET", "path": "/.well-known/kagiroi-resident", "auth": "none",
         "returns": "this description: contract and schema versions, installation_id, runtime_id, target_nonce, generation, supported auth, scope mac_host_only; no Task data"},
        {"method": "POST", "path": "/resident/v1/admissions", "auth": "none",
         "body": {"invitation_id": "from the owner", "code": "8 characters from the owner", "client_name": "1..64 characters, shown to the owner as typed"},
         "returns": "202 {admission_id, poll_secret, poll_after_ms, state: pending}; nothing about the Task. An absent, expired, used or exhausted invitation and a wrong code are one refusal (404 not_found_or_forbidden); each wrong code counts against the invitation's 5"},
        {"method": "GET", "path": "/resident/v1/admissions/{admission_id}", "auth": "Bearer poll_secret",
         "returns": "{state: pending | denied | approved}; an approved answer carries the credential (access_token valid 600 s from its first delivery, for this entrance; rotating refresh_token), the same one each time, for 300 s after the approval until a token of the connection is first used; then credential is null and credential_dropped says why. Also task_id, subject_id, role, operations, grant_epoch, writer_epoch"},
        {"method": "POST", "path": "/resident/v1/token", "auth": "none (the refresh token is the credential)",
         "body": {"grant_type": "refresh_token", "refresh_token": "the current one"},
         "returns": "a new access and refresh token; the old refresh token dies. Within 30 s the one just replaced is taken once more while its successor is unused (the successor then dies); any other used one presented revokes the whole connection. Grants and Task deadlines are never extended"},
        {"method": "POST", "path": "/resident/v1/operations", "auth": "Bearer access_token",
         "body": "kagiroi.resident.operation.v1 (contract 6.1); the subject comes from the token",
         "returns": "kagiroi.resident.response.v1 (contract 6.2): 200 completed | unknown, 202 accepted (fetch the result later, poll_after_ms), 400 invalid_input, 401 unauthenticated, 404 not_found_or_forbidden, 409 stale_* | request_conflict | task_* | capability_unavailable | ..., 429 resources_busy (retry after_wait), 503 resources_busy | persistence_failed | generation_lifetime_insufficient"},
        {"method": "GET", "path": "/resident/v1/operations/{operation_id}", "auth": "Bearer access_token",
         "returns": "observe of one of the resident's own operations, as kagiroi.resident.response.v1"},
        {"method": "GET", "path": "/resident/v1/events?task_id={task_id}&after={sequence}&limit={1..128}", "auth": "Bearer access_token",
         "returns": "a page of the Task's events as residents see them (sequence, type, operation and subject IDs; no input, presence or connection), as kagiroi.resident.response.v1"},
        {"method": "GET", "path": "/.well-known/oauth-protected-resource (also /.well-known/oauth-protected-resource/mcp)", "auth": "none",
         "returns": "RFC 9728 metadata: resource (<issuer>/mcp), authorization_servers [issuer], bearer_methods_supported [header], scopes_supported [resident]"},
        {"method": "GET", "path": "/.well-known/oauth-authorization-server", "auth": "none",
         "returns": "RFC 8414 metadata: issuer, the authorization, token and registration endpoints, code S256 only, authorization_code and refresh_token, public clients (none), authorization_response_iss_parameter_supported true; no client ID metadata documents"},
        {"method": "POST", "path": "/oauth/register", "auth": "none",
         "body": "RFC 7591 metadata of a public client: redirect_uris (1..8, https, or http on 127.0.0.1, localhost or [::1]), client_name (shown to the owner as unverified text), token_endpoint_auth_method none, grant_types, response_types",
         "returns": "201 {client_id, client_id_issued_at, redirect_uris, ...}; 400 invalid_redirect_uri | invalid_client_metadata"},
        {"method": "GET", "path": "/oauth/authorize?response_type=code&client_id&redirect_uri&code_challenge&code_challenge_method=S256&resource&state&scope", "auth": "none",
         "returns": "a page asking for the owner's invitation code. An unknown client or redirect_uri is a page; any other refusal goes back to redirect_uri with error, state and iss"},
        {"method": "POST", "path": "/oauth/authorize", "auth": "the owner's invitation code in the form",
         "returns": "303 to the waiting page once the code matches an open OAuth invitation; a wrong code counts against the client that typed it (5 within an invitation's lifetime, then 429 until that window ends), never against an invitation; windows per client and per source (10 tries a minute)"},
        {"method": "GET", "path": "/oauth/authorize/wait?session={id}", "auth": "none (the session ID only shows that page)",
         "returns": "a page that shows the confirmation value and where the code goes (the redirect host) and refreshes until the owner decides with presence in the workbench; then 302 to redirect_uri with code (60 s, one use, bound to client, redirect_uri, PKCE and resource) or error access_denied, with state and iss; while the client redeems its code, a page that waits"},
        {"method": "POST", "path": "/oauth/token", "auth": "none (public client; the code with its PKCE verifier, or the refresh token)",
         "body": "application/x-www-form-urlencoded: grant_type authorization_code (code, code_verifier, client_id, redirect_uri, resource) or refresh_token (refresh_token, client_id, resource)",
         "returns": "RFC 6749 token answer: access_token (600 s, for the MCP resource only), token_type Bearer, expires_in, scope, refresh_token only with offline_access (rotating; a used one presented again revokes the connection, but for the 30 s grace of the one just replaced). Errors per RFC 6749 5.2; a code presented twice revokes the connection"},
        {"method": "POST", "path": "/mcp", "auth": "Bearer access_token of an OAuth connection (401 with resource_metadata otherwise)",
         "body": "JSON-RPC 2.0 (MCP Streamable HTTP, JSON answers only; GET /mcp is 405): initialize, notifications/initialized, ping, tools/list, tools/call",
         "returns": "the resident operation tools kagiroi_describe ... kagiroi_leave; tools/call answers exactly what POST /resident/v1/operations answers (structuredContent, isError for a refusal); request_id is a required argument and the same one returns the same operation"},
    ])
}

/// The owner's resident entrances, as `GET /api` lists them.
pub(super) fn owner_endpoints() -> Vec<Value> {
    vec![
        json!({"method": "POST", "path": "/owner/invitations",
               "body": {"task_id": "an external resident (v4) Task", "role": "writer | reader", "operations": "the operations to grant, in order, unique (a reader is not invited to write, execute, validate or hand off)", "expires_in_s": "1..300, default 300", "flow": "direct (default: POST /resident/v1/admissions) | oauth (the code typed into the OAuth authorization page); a code opens only its own flow",
                        "label": "optional {display_name?, provider?}: initial values for the approval; it grants and binds nothing", "grant_expires_at_unix_ms": "optional: when the grant ends, not after the Task's deadline (the default)"},
               "returns": "{invitation_id (192 bits, base64url), code (8 characters), created_at_unix_ms, expires_at_unix_ms, grant_expires_at_unix_ms, label, describe_url, target_nonce}; one use, 5 wrong codes, this server generation only; it grants nothing by itself. 409 entrance_closed | invitation_limit_reached | task_terminal | task_not_external_resident; 400 invitation_grant_expiry_invalid"}),
        json!({"method": "POST", "path": "/owner/invitations/{invitation_id}/cancel", "body": "{}",
               "returns": "{state: cancelled}: its code opens nothing from now on; no presence (nothing is granted). 409 invitation_not_open with its state (used | expired | exhausted | cancelled), 404 invitation_not_found"}),
        json!({"method": "GET", "path": "/owner/roster",
               "returns": "kagiroi.resident.roster.v1: rev (rises with every change it shows; GET /tasks carries it as entrance.rev), entrance {reach (mac_only | declared_public), listening, mcp_url, public_url, closed, closing}, admissions (as /owner/admissions, without oauth_confirmation; pending and approving), invitations (metadata, never a code; the open ones and the last 16 that ended), connections (as /owner/connections), activity (this run only, by stage: count, first and last time, via_relay_proof, redirect_host, reason) and decided (the last 8 of this run). Never a code, token, digest, address, state, query or confirmation value"}),
        json!({"method": "POST", "path": "/owner/entrance/close", "body": "{}",
               "returns": "{closed: true, already_closed}: for the rest of this run residents' operations, polls, applications, registrations, authorizations and token requests are 503 and record nothing (the descriptions stay public); once it answers none is under way. Permits stay; the next server start opens it. No presence"}),
        json!({"method": "POST", "path": "/owner/entrance/revoke-all", "body": "{}",
               "returns": "every open invitation cancelled, every pending application denied, every live connection revoked (and a revoked one again while a work of it has an active grant), one outcome per item; complete only when each of them ended (being_approved, a grant that was not ended or an unreadable store leaves it false). No presence"}),
        json!({"method": "POST", "path": "/owner/connections/{connection_id}/attach",
               "body": {"task_id": "a further external resident (v4) Task", "role": "writer | reader", "operations": "as for an invitation", "grant_expires_at_unix_ms": "optional, as for an invitation"},
               "returns": "a pending application (via attach) of that connection and its subject; it grants nothing and is approved like any other, with presence, name and provider staying the connection's. Its OAuth client and redirect host are those of the connection's recorded admission. 404 connection_not_found; 409 connection_revoked | attach_admission_unreadable | already_participating | attach_pending | connection_task_limit_reached | admission_limit_reached | provider_not_allowed_for_loopback | provider_requires_loopback | entrance_closed | task_terminal | task_not_external_resident; 400 attach_request_invalid | invitation_grant_expiry_invalid"}),
        json!({"method": "GET", "path": "/owner/desktop-view",
               "returns": "kagiroi.desktop.host_view.source.v1: a read-only copy of at most 16 KiB for a desktop on this Mac: what waits for the owner, counts, and at most 3 rows (one resident of one Task each) in the order of what waits. No Task, connection, client or operation ID, host, path, AI text, code or token; texts without control, reordering or zero-width characters. An optional Kagiroi-Desktop-Run header (4 upper-case hex digits) names the reader's run; GET /context shows the last read"}),
        json!({"method": "GET", "path": "/owner/admissions",
               "returns": "pending applications: client_name_as_typed (client_name_verified false: shown as unverified text), via (invitation | oauth | attach), oauth_client_id, redirect_host (where the browser sends the authorization code), oauth_scope and oauth_offline (whether offline_access, a refresh token, was asked) and oauth_confirmation (OAuth only, and only here: the owner types the value of the browser's waiting page into the approval; a client name and a redirect host prove no identity), invitation_id, invitation_label, task_id, role, operations, applied_at_unix_ms, expires_unix_ms, connection_id, subject_id, grant_expires_at_unix_ms, and owner_presence_request ({purpose: admit_resident, binding} with the Task's grant_epoch now; it no longer matches after another change of the grants, then list again) to send to /owner/presence/challenge; never a secret"}),
        json!({"method": "POST", "path": "/owner/admissions/{admission_id}/approve",
               "body": {"display_name": "1..64 characters (an attached work keeps its connection's)", "provider": "openai_dots | meta_muse | local_test | other | mac_muse | mac_claude_code | mac_codex (owner labels, unverified. A direct application permits local_test or other. A loopback redirect also permits the mac_* labels. Other redirects do not permit mac_* labels.)", "oauth_confirmation": "required for via oauth: the six characters of the browser's waiting page, as typed; compared before the assertion is looked at", "owner_presence": "required: an assertion for purpose admit_resident and that application's binding"},
               "returns": "the admission (resident_admitted in the Task record with the presence record) and its connection; the credential waits for the applicant's next poll, or, through OAuth, the browser's waiting page sends the client its authorization code. 409 presence_required | presence_invalid: nothing changed. 409 oauth_confirmation_required | oauth_confirmation_mismatch | provider_not_allowed_for_loopback | provider_requires_loopback | connection_revoked | entrance_closed: nothing changed and the assertion is not consumed. 409 connection_revoked_meanwhile: recorded and revoked at once (grant_outcome). A refusal of the runtime is {error, retry, detail: admission_not_recorded | admission_unanswered (its answer was lost and the record cannot be read now: neither approved nor refused, the record decides) | credential_not_issued | work_not_attached | admission_task_unavailable}"}),
        json!({"method": "POST", "path": "/owner/admissions/{admission_id}/deny", "body": "{}",
               "returns": "the application is denied; nothing is recorded in the Task"}),
        json!({"method": "POST", "path": "/owner/tasks/{task_id}/residents/{subject_id}/revoke", "body": "{}",
               "returns": "resident_grant_changed (revoked) through the runtime; no presence (authority shrinks). A refusal is the runtime's {error, retry} with detail grant_not_changed (404 not_found_or_forbidden: the subject takes no part now)"}),
        json!({"method": "POST", "path": "/owner/tasks/{task_id}/writer",
               "body": {"subject_id": "a writer-role resident's subject_id, or null to release the writer", "owner_presence": "required to assign: purpose assign_writer, binding {task_id, subject_id, writer_epoch: the Task's before the change, before: {role: reader, operations}, after: {role: writer, operations}} as the runtime builds it; absent to release"},
               "returns": "{writer, writer_epoch, owner_presence} after resident_writer_assigned through the runtime. 409 presence_required | presence_invalid (an assertion for an earlier writer_epoch is binding_mismatch); a refusal of the runtime is {error, retry, detail: writer_not_changed | writer_subject_not_eligible}"}),
        json!({"method": "POST", "path": "/owner/tasks/{task_id}/boot-check",
               "body": {"fix_id": "a fixed candidate at the current revision whose verification ended boot_check_remaining, or whose last boot check failed", "owner_presence": "required: purpose run_boot_check, binding {task_id, fix_id, verification_id, diff_sha256, source_commit, run: 1 or the last run + 1}"},
               "returns": "202 {boot_check: {run, stage: granted}}: one run of the repository's own development cycle on that candidate, on this Mac outside the isolation, with the OS booted; the dispatcher starts it and its result replaces the fix's verification. 409 presence_required | presence_invalid; a refusal is {error, retry, detail: boot_check_fix_not_found | boot_check_already_open | boot_check_not_due | boot_check_candidate_moved_on | boot_check_tools_changed (it changes scripts/, which run the check) | boot_check_candidate_unreadable | boot_check_not_allowed}, before the assertion is consumed but for the last"}),
        json!({"method": "POST", "path": "/owner/tasks/{task_id}/boot-check/stop", "body": {"fix_id": "as above"},
               "returns": "{boot_check: {run, stage: stopped | stop_requested}}: a waiting run ends now, a running one is asked to stop; the fix keeps the result it had. No presence"}),
        json!({"method": "GET", "path": "/owner/connections",
               "returns": "every approved connection: connection_id, subject_id, client_name_as_typed (unverified), display_name, provider (unverified), tasks, created_at_unix_ms, revoked, live_access_tokens, refresh_expires_at_unix_ms, awaiting_first_token (approved, and no token issued yet: an OAuth client that has not redeemed its authorization code), oauth ({client_id, resource, scope, offline} or null), mcp_protocol_version (the last initialize of this server generation), flow (direct | oauth), redirect_host (of its recorded admission), base_matches_current (false: the entrance's base changed and its tokens no longer answer), refresh_used, first_task_id, and of this run only first_token_unix_ms, delivered, initialized_unix_ms, first_contact_unix_ms and last_contact_unix_ms; never a token or a digest"}),
        json!({"method": "POST", "path": "/owner/connections/{connection_id}/revoke", "body": "{}",
               "returns": "every token of the connection dies at once and its subject's grant on each of its Tasks is revoked through the runtime; earlier_reason: the reason a connection revoked before stands revoked for (kept, never replaced), else null; a refusal is {error, retry, detail: connection_not_revoked}"}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    use kagiroi_task_runtime::FileTaskStore;

    /// A host API on its own state directory with one ready v4 Task.
    fn api_with_task(temp: &tempfile::TempDir) -> (HostApi, String) {
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let repository = root.join("repository");
        std::fs::create_dir(&repository).unwrap();
        let store = Arc::new(FileTaskStore::open(root.join("state")).unwrap());
        let api = HostApi::new(store, &repository, "127.0.0.1:12081".parse().unwrap())
            .unwrap()
            .with_resident_listen(Some("127.0.0.1:12082".parse().unwrap()));
        let request = serde_json::from_value(json!({
            "schema": "kagiroi.task.create.v4", "request_id": "unit", "intent": "一緒に直す",
            "service": "sample", "source": {"repository": repository, "commit": "a".repeat(40)},
            "work": {"kind": "external_resident", "profile": "rust_cargo_test",
                     "path_scope": ["src"], "read_scope": ["src"],
                     "execute_profiles": ["rust_cargo_test"],
                     "base_tree_visible_to_execute": true, "max_candidates": 3,
                     "expires_at_unix_ms": resident::now_unix_ms() + 3_600_000,
                     "follows": null},
            "budget": {"max_wall_time_ms": 3600000, "max_output_bytes": 8388608,
                       "max_steps": 64, "max_attempts": 1},
        }))
        .unwrap();
        let task_id = api.store.submit(request).unwrap().task_id;
        kagiroi_task_runtime::runner::run_task(&api.store, &task_id).unwrap();
        (api, task_id)
    }

    /// An application of `n`, its connection stored and its admission in the
    /// Task's record, as an approval leaves them before it answers.
    fn recorded(api: &HostApi, task_id: &str, n: char) -> (Application, Prepared) {
        let id = |prefix: &str| format!("{prefix}{}", n.to_string().repeat(32));
        let now = api.resident.clock.now();
        let application = Application {
            admission_id: id("adm-"),
            via: Via::Invitation,
            invitation_id: Some("invitation".into()),
            label: None,
            task_id: task_id.into(),
            role: ResidentRoleV1::Writer,
            operations: vec![OperationKindV1::Observe, OperationKindV1::Execute],
            grant_expires_at_unix_ms: now + 3_000_000,
            client_name: "client".into(),
            applied_at_unix_ms: now,
            connection_id: id("conn-"),
            subject_id: id("subj-"),
            oauth: None,
        };
        let credential = api
            .resident
            .issue(&application, "相手", "local_test", now)
            .unwrap();
        let admission = ResidentAdmissionV1 {
            resident_session_id: id("rsess-"),
            admission_request_id: application.admission_id.clone(),
            subject_id: application.subject_id.clone(),
            connection_id: application.connection_id.clone(),
            display_name: "相手".into(),
            provider: "local_test".into(),
            provider_verified: false,
            role: application.role,
            operations: application.operations.clone(),
            expires_at_unix_ms: application.grant_expires_at_unix_ms,
            oauth: None,
        };
        let epoch = api.task_grant_epoch(task_id).unwrap();
        let record: OwnerPresenceRecordV1 = serde_json::from_value(json!({
            "schema": presence::OWNER_PRESENCE_SCHEMA, "kind": "webauthn", "user_verified": true,
            "credential_id_sha256": "1".repeat(64), "challenge_sha256": "2".repeat(64),
            "purpose": "admit_resident",
            "binding_sha256": resident::admission_binding_sha256(task_id, epoch, &admission),
            "authenticator_attachment": null,
        }))
        .unwrap();
        resident::admit_resident(&api.store, task_id, &admission, &record, now).unwrap();
        lock(&api.resident.waiting).admissions.push(Admission {
            application: application.clone(),
            poll_secret_sha256: [0; 32],
            decision: Decision::Approving,
        });
        (
            application,
            Prepared {
                credential,
                added: false,
                display_name: "相手".into(),
                provider: "local_test".into(),
                approved_at_unix_ms: now,
            },
        )
    }

    fn active(api: &HostApi, task_id: &str, subject_id: &str) -> bool {
        api.store
            .load(task_id)
            .unwrap()
            .external
            .unwrap()
            .residents
            .iter()
            .any(|resident| {
                resident.subject_id == subject_id && resident.state == ResidentStateV1::Active
            })
    }

    /// A revoke that lands after an approval was recorded and before it
    /// answers wins: the grant ends at once and nobody is told it stands.
    #[test]
    fn outside_isolation_a_grant_recorded_for_a_revoked_connection_ends_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let (api, task_id) = api_with_task(&temp);
        let (application, prepared) = recorded(&api, &task_id, 'a');
        assert!(active(&api, &task_id, &application.subject_id));
        // The tokens die; this revoke's own look at the Task is not the test.
        api.resident
            .revoke_tokens(&application.connection_id, "connection_revoked")
            .unwrap();
        let task = api.store.load(&task_id).unwrap();
        let answer = api.admitted(&application, prepared, &task);
        let body: Value = serde_json::from_slice(&answer.body).unwrap();
        assert_eq!(
            (answer.status, &body["error"], &body["grant_outcome"]),
            (
                409,
                &json!("connection_revoked_meanwhile"),
                &json!("revoked")
            )
        );
        assert!(!active(&api, &task_id, &application.subject_id));
        let waiting = lock(&api.resident.waiting);
        assert_eq!(waiting.decided.last().unwrap().decision, "revoked");
        assert!(matches!(waiting.admissions[0].decision, Decision::Denied));
    }

    /// An approval whose answer was lost is what the record says once it can
    /// be read: recorded, it is approved, once; before that it is neither.
    #[test]
    fn outside_isolation_an_unanswered_approval_is_what_the_record_says() {
        let temp = tempfile::tempdir().unwrap();
        let (api, task_id) = api_with_task(&temp);
        let (application, prepared) = recorded(&api, &task_id, 'b');
        lock(&api.resident.waiting).admissions[0].decision =
            Decision::Unanswered(Box::new(prepared));
        assert_eq!(api.resident.waiting_now(0).pending().count(), 0);
        for _ in 0..2 {
            api.settle_unanswered();
        }
        let waiting = lock(&api.resident.waiting);
        assert!(matches!(
            waiting.admissions[0].decision,
            Decision::Approved {
                credential: Some(_),
                ..
            }
        ));
        assert_eq!(waiting.decided.len(), 1);
        assert_eq!(waiting.decided[0].decision, "approved");
        drop(waiting);
        assert!(active(&api, &task_id, &application.subject_id));
        assert!(
            api.resident
                .connection(&application.connection_id)
                .unwrap()
                .is_some()
        );
        // One whose admission the record does not hold is taken back.
        let (other, prepared) = recorded(&api, &task_id, 'c');
        {
            let mut waiting = lock(&api.resident.waiting);
            let admission = waiting.admission(&other.admission_id).unwrap();
            admission.application.admission_id = format!("adm-{}", "d".repeat(32));
            admission.decision = Decision::Unanswered(Box::new(prepared));
        }
        api.settle_unanswered();
        let mut waiting = lock(&api.resident.waiting);
        let admission = waiting
            .admission(&format!("adm-{}", "d".repeat(32)))
            .unwrap();
        assert!(matches!(admission.decision, Decision::Pending));
        drop(waiting);
        assert!(
            api.resident
                .connection(&other.connection_id)
                .unwrap()
                .is_none()
        );
    }

    /// Texts for another screen are one plain line within their bytes.
    #[test]
    fn plain_text_hides_nothing_and_cuts_between_characters() {
        assert_eq!(plain_text("アシスタント", 47), "アシスタント");
        assert_eq!(
            plain_text(
                " a\u{202e}b\u{200b}c\r\nd\u{7}\u{2028}e\u{feff}\u{e0041} ",
                47
            ),
            "abc  d e"
        );
        assert_eq!(plain_text("\u{200b}\u{202e}", 47), "");
        let long = plain_text(&"あ".repeat(40), 47);
        assert_eq!(long, format!("{}…", "あ".repeat(14)));
        assert!(long.len() <= 47);
        assert_eq!(plain_text(&"a".repeat(95), 95), "a".repeat(95));
        assert_eq!(plain_text(&"a".repeat(96), 95).len(), 95);
    }

    /// What this run remembers is bounded whatever arrives.
    #[test]
    fn outside_isolation_what_a_run_remembers_is_bounded() {
        let mut facts = RunFacts::default();
        for index in 0..1000 {
            facts.contact(&format!("conn-{index}")).last_contact_unix_ms = Some(index);
            facts.note(
                Stage::Registered,
                false,
                Some(&format!("host-{index}")),
                None,
                index,
            );
        }
        assert_eq!(facts.contacts.len(), MAX_CONNECTIONS);
        assert!(facts.contacts.contains_key("conn-999"), "the newest stays");
        assert!(facts.activity.len() <= MAX_ACTIVITY_ROWS);
        assert_eq!(
            facts.activity.iter().map(|row| row.count).sum::<u64>(),
            1000
        );
        let temp = tempfile::tempdir().unwrap();
        let (api, task_id) = api_with_task(&temp);
        for sequence in 0..(MAX_OBSERVED_PER_TASK as u64 + 10) {
            api.resident.note_accepted(&task_id, sequence, sequence + 1);
        }
        let times = api.observed_at(&task_id);
        assert_eq!(times.as_object().unwrap().len(), MAX_OBSERVED_PER_TASK);
        assert_eq!(times["1033"], 1034, "the newest stay");
        assert!(times.get("0").is_none());
        for index in 0..(MAX_OBSERVED_TASKS + 5) {
            api.resident
                .note_accepted(&format!("task-{index}"), 1, 10_000 + index as u64);
        }
        assert_eq!(lock(&api.resident.facts).observed.len(), MAX_OBSERVED_TASKS);
    }

    /// The typed confirmation: the same six characters however they are
    /// written, and nothing else.
    #[test]
    fn a_typed_confirmation_is_the_same_six_characters() {
        for typed in ["ABC-DEF", "ABCDEF", "abc def", " abcdef ", "a-b-c-d-e-f"] {
            assert!(confirmation_matches(typed, "ABC-DEF"), "{typed}");
        }
        for typed in [
            "",
            "ABC-DE",
            "ABC-DEFG",
            "ABD-DEF",
            "ＡＢＣＤＥＦ",
            "ABC\u{200b}DEF",
        ] {
            assert!(!confirmation_matches(typed, "ABC-DEF"), "{typed:?}");
        }
    }
}
