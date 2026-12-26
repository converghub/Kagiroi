//! Explicit source context (Issue #239 K3-1 and K3-2a; the source handle of
//! P5b/P6).
//!
//! A process that reads or checks a Kagiroi tree is told which tree, in which
//! role, by an explicit declaration. It never infers the tree from its start
//! directory's ancestors, its executable's location, ambient Git or a path
//! embedded at build time: a binary built in checkout A and placed in B reads
//! B only, and A may be gone.
//!
//! Roles are types ([`ControllerCheckout`], [`CandidateSourceView`],
//! [`TestSourceView`]). A [`SourceContext<R>`] binds the root (a canonical
//! absolute path) to its [`RootIdentity`] (inode and birth time; never the
//! device number, which is not stable across restarts), the [`ViewBinding`]
//! of the source view, the expected compile input (the digest of the
//! executable the descriptor was made for), the current attempt, the
//! read/write scope and the origin of the declaration.
//!
//! Declarations, all fail-closed (a refusal is a typed [`SourceContextError`]
//! with a fixed [`ErrorCode`], never a fallback to another origin; the codes
//! are `source_context_*` plus the three `workspace_*` codes kept from the
//! checkout shape and entry lock checks):
//! - a sealed descriptor (`kagiroi.source_context.v1`), the canonical form:
//!   the issuer writes it to a regular file, keeps only a read-only
//!   descriptor of it, removes its last name and hands that descriptor to
//!   the child at the fixed number [`DESCRIPTOR_FD`], with
//!   [`DESCRIPTOR_ENV`] = `fd:197,sha256:<digest of the bytes>`
//!   ([`launch::Sealed::attach`]). There is no path to open, so nothing can
//!   be substituted between a check and a read. The child checks through
//!   that descriptor that it is a regular file with no name left (`nlink`
//!   0), no write permission bits and a read-only access mode, reads at most
//!   [`MAX_DESCRIPTOR_BYTES`]` + 1` bytes from offset 0 and compares their
//!   SHA-256 with the digest from its environment before parsing. Whether a
//!   writer descriptor is still open somewhere cannot be observed on macOS
//!   (`F_SETLEASE` is refused to user processes there); the file is created
//!   read-only (`0400`, `O_EXCL`), so the issuer's creating descriptor is the
//!   only writer there ever was (the superuser aside), and a write through it
//!   or any other changes the bytes and is refused by the digest;
//! - the cargo test declaration ([`resolve_cargo_test_declaration`]): the
//!   `CARGO_MANIFEST_DIR` cargo puts in a test executor's run-time
//!   environment when it runs the test in the workspace it built it in;
//! - the legacy start directory ([`resolve_legacy_start_directory`]): the
//!   exact start directory of a broker flight child, which must itself be a
//!   checkout (no ancestor search; see the function for the entry lock). A
//!   retained route with a current caller (broker flights do not pass a
//!   descriptor yet) and a deletion condition (they do, #239 K3-2b/K3-2e);
//!   `acceptance_eligible=false`.
//!
//! The view binding kinds ([`ViewKind`]) say who stands behind the digest:
//! `git_generation.v1` (the broker's source generation) and `git_tree.v1`
//! (a GateLane copy's Git tree id) are attested by their issuer, which fences
//! or re-checks the tree itself; the consumer checks the root identity only.
//! `tree.v1` is walked by the consumer when it verifies the descriptor: an
//! observation at that time, not an atomic snapshot (a file hashed early can
//! change before the walk ends). No kind makes the view directory immutable
//! (that needs K4's read-only placement or a snapshot), and none grants
//! acceptance.
//!
//! Paths a context opens (manifests, the entry lock, the files of a walked
//! view) are opened without a symlink in any component (`O_NOFOLLOW_ANY` on
//! macOS, `openat2` with `RESOLVE_NO_SYMLINKS` on Linux) and with
//! `O_NONBLOCK`, and checked through the opened descriptor. Both were measured
//! on their hosts; other platforms refuse rather than open without them.
//!
//! What a binary includes at compile time is a compile input bound by its
//! build identity; what it reads at run time through a context is the input
//! of the current validation. A context grants no acceptance, release proof
//! or direct merge.
//!
//! The `CycleContext` of P6 is composed from a
//! `SourceContext<ControllerCheckout>`, a [`CanonicalSourceView`] and the
//! attempt by the cycle wiring (K3-2c); it is not defined before it has a
//! consumer.

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::Read;
use std::marker::PhantomData;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

pub mod entry;
pub mod launch;

/// The points of a read that a test can act on (to fix the order of a
/// substitution race); no effect outside tests. A sealed descriptor has no
/// path; its reads report [`SEALED_READ`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReadPhase {
    BeforeOpen,
    AfterOpen,
    AfterChunk,
}

/// The path a read hook sees for a read of a sealed descriptor.
#[cfg(test)]
const SEALED_READ: &str = "<sealed>";

#[cfg(test)]
thread_local! {
    static READ_HOOK: std::cell::RefCell<Option<Box<dyn FnMut(ReadPhase, &Path)>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn read_hook(phase: ReadPhase, path: &Path) {
    READ_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(phase, path);
        }
    });
}

#[cfg(not(test))]
fn read_hook(_: ReadPhase, _: &Path) {}

pub const SCHEMA: &str = "kagiroi.source_context.v1";
/// A descriptor without the executable digest, for a launcher that only
/// learns the executable when it starts it (the cargo runner of K3-2b).
pub const GRANT_SCHEMA: &str = "kagiroi.source_context.launch_grant.v1";
pub const SUMMARY_SCHEMA: &str = "kagiroi.source_context.summary.v2";
/// The variable that passes a sealed descriptor: `fd:197,sha256:<hex>`.
pub const DESCRIPTOR_ENV: &str = "KAGIROI_SOURCE_CONTEXT";
/// The descriptor number a sealed descriptor is handed over at.
pub const DESCRIPTOR_FD: i32 = 197;
/// The variable that passes a sealed launch grant: `fd:196,sha256:<hex>`.
pub const GRANT_ENV: &str = "KAGIROI_SOURCE_CONTEXT_GRANT";
/// The isolated gate requires an executable-bound descriptor at the test binary.
pub const REQUIRED_TEST_VIEW_ENV: &str = "KAGIROI_REQUIRED_TEST_SOURCE_VIEW";
/// The descriptor number a sealed launch grant is handed over at.
pub const GRANT_FD: i32 = 196;
/// Top-level entries outside a walked source view: Git metadata and
/// build/run outputs (a placed executable under `out/` does not change the
/// view).
pub const VIEW_EXCLUDED_TOP_LEVEL: [&str; 4] = [".git", "out", "target", ".cargo-local"];
/// The package metadata cargo gives the processes it starts. A launcher
/// removes these (and every `CARGO_PKG_*`) before it starts a process with a
/// context: an outer cargo's values name the outer package, not the
/// context's tree.
pub const RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS: [&str; 6] = [
    "CARGO_MANIFEST_DIR",
    "CARGO_MANIFEST_LINKS",
    "CARGO_MANIFEST_PATH",
    "CARGO_BIN_NAME",
    "CARGO_CRATE_NAME",
    "CARGO_PRIMARY_PACKAGE",
];
/// The prefix of the per-package variables removed with
/// [`RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS`].
pub const CARGO_PACKAGE_ENV_PREFIX: &str = "CARGO_PKG_";
const ENTRY_LOCK: &str = "out/broker/entry-lock.v1.json";
/// The bound of a descriptor or launch grant.
pub const MAX_DESCRIPTOR_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const MAX_VIEW_ENTRIES: u64 = 1_000_000;
const MAX_VIEW_BYTES: u64 = 16 << 30;
const MAX_VIEW_DEPTH: usize = 128;
const MAX_ATTEMPT_FIELD: usize = 128;
const MAX_ACCESS_ENTRIES: usize = 64;

/// Whether `key` is package metadata a launcher removes (see
/// [`RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS`]).
pub fn is_recursive_cargo_package_metadata_env(key: &OsStr) -> bool {
    RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS
        .iter()
        .any(|listed| key == OsStr::new(listed))
        || key
            .as_encoded_bytes()
            .starts_with(CARGO_PACKAGE_ENV_PREFIX.as_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceRole {
    /// The trusted checkout a controller or xtask operates on (has `.git`).
    ControllerCheckout,
    /// The candidate source under verification (may be gitless).
    CandidateSourceView,
    /// The tree a test executor checks, with its fixtures (may be gitless).
    TestSourceView,
}

impl SourceRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ControllerCheckout => "controller_checkout",
            Self::CandidateSourceView => "candidate_source_view",
            Self::TestSourceView => "test_source_view",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::ControllerCheckout,
            Self::CandidateSourceView,
            Self::TestSourceView,
        ]
        .into_iter()
        .find(|role| role.as_str() == value)
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A role marker. Sealed: the three roles are the whole set.
pub trait Role: sealed::Sealed + fmt::Debug + Clone + 'static {
    const ROLE: SourceRole;
}

#[derive(Clone, Debug)]
pub enum ControllerCheckout {}
#[derive(Clone, Debug)]
pub enum TestSourceView {}

impl sealed::Sealed for ControllerCheckout {}
impl sealed::Sealed for TestSourceView {}
impl Role for ControllerCheckout {
    const ROLE: SourceRole = SourceRole::ControllerCheckout;
}
impl Role for TestSourceView {
    const ROLE: SourceRole = SourceRole::TestSourceView;
}

/// How a view digest is bound (#239 K3-2 D2). The set is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewKind {
    /// The broker flight's `source_generation` of a controller checkout
    /// (HEAD, staged and unstaged changes and the content of untracked,
    /// unignored files), fenced by the broker before it starts the child.
    GitGeneration,
    /// The Git tree id a GateLane copy was written from; the GateLane checks
    /// after each run that the copy still has it.
    GitTree,
    /// A walk of the files below the root, by the consumer, when it verifies
    /// the descriptor (a relocated tree without Git).
    Tree,
}

impl ViewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitGeneration => "kagiroi.source_view.git_generation.v1",
            Self::GitTree => "kagiroi.source_view.git_tree.v1",
            Self::Tree => "kagiroi.source_view.tree.v1",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        [Self::GitGeneration, Self::GitTree, Self::Tree]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }
    /// The issuer whose own checks stand behind an attested digest; `None`
    /// for the kind the consumer walks itself.
    pub fn issuer(self) -> Option<&'static str> {
        match self {
            Self::GitGeneration => Some("build_broker_flight"),
            Self::GitTree => Some("task_runtime_gate_lane"),
            Self::Tree => None,
        }
    }
    /// Whether the digest names an object that cannot change (a Git tree
    /// object). The view directory itself is never an atomic snapshot: it is
    /// a working tree or a copy that the issuer (or nobody) re-checks.
    pub fn names_immutable_object(self) -> bool {
        self == Self::GitTree
    }
    /// The roles a kind is issued for: a controller checkout is bound by the
    /// broker's source generation (walking a whole checkout is not
    /// feasible, #239 K3-2 F3); a candidate or test view by a GateLane tree
    /// id or, relocated without Git, by a walk.
    pub fn allowed_for(self, role: SourceRole) -> bool {
        match role {
            SourceRole::ControllerCheckout => self == Self::GitGeneration,
            SourceRole::CandidateSourceView | SourceRole::TestSourceView => {
                matches!(self, Self::GitTree | Self::Tree)
            }
        }
    }
    fn digest_ok(self, digest: &str) -> bool {
        match self {
            Self::GitGeneration | Self::Tree => is_sha256_label(digest),
            // A Git object id as `git write-tree` prints it (SHA-1 or
            // SHA-256 repositories).
            Self::GitTree => {
                matches!(digest.len(), 40 | 64)
                    && digest
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    Missing,
    DescriptorUnreadable,
    DescriptorTooLarge,
    DescriptorInvalid,
    DescriptorNotSealed,
    DescriptorDigestMismatch,
    SealFailed,
    PlatformUnverified,
    WrongRole,
    RootNotCanonical,
    RootUnavailable,
    RootIdentityUnavailable,
    RootReplaced,
    NotASourceTree,
    ViewUnreadable,
    ViewDigestMismatch,
    CompileInputMismatch,
    DeclarationsConflict,
    CargoDeclarationRelocated,
    LegacyStartDirectoryNotCheckout,
    CheckoutUnreadable,
    EntryLockUnreadable,
    EntryLockNamesAnotherCheckout,
    AccessDenied,
    EntryNotSingleThreaded,
    EntryUnresolved,
    LaunchGrantAtConsumer,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "source_context_missing",
            Self::DescriptorUnreadable => "source_context_descriptor_unreadable",
            Self::DescriptorTooLarge => "source_context_descriptor_too_large",
            Self::DescriptorInvalid => "source_context_descriptor_invalid",
            Self::DescriptorNotSealed => "source_context_descriptor_not_sealed",
            Self::DescriptorDigestMismatch => "source_context_descriptor_digest_mismatch",
            Self::SealFailed => "source_context_seal_failed",
            Self::PlatformUnverified => "source_context_platform_unverified",
            Self::WrongRole => "source_context_wrong_role",
            Self::RootNotCanonical => "source_context_root_not_canonical",
            Self::RootUnavailable => "source_context_root_unavailable",
            Self::RootIdentityUnavailable => "source_context_root_identity_unavailable",
            Self::RootReplaced => "source_context_root_replaced",
            Self::NotASourceTree => "source_context_not_a_source_tree",
            Self::ViewUnreadable => "source_context_view_unreadable",
            Self::ViewDigestMismatch => "source_context_view_digest_mismatch",
            Self::CompileInputMismatch => "source_context_compile_input_mismatch",
            Self::DeclarationsConflict => "source_context_declarations_conflict",
            Self::CargoDeclarationRelocated => "source_context_cargo_declaration_relocated",
            Self::LegacyStartDirectoryNotCheckout => {
                "source_context_legacy_start_directory_not_checkout"
            }
            Self::CheckoutUnreadable => "workspace_checkout_unreadable",
            Self::EntryLockUnreadable => "workspace_entry_lock_unreadable",
            Self::EntryLockNamesAnotherCheckout => "workspace_entry_lock_names_another_checkout",
            Self::AccessDenied => "source_context_access_denied",
            Self::EntryNotSingleThreaded => "source_context_entry_not_single_threaded",
            Self::EntryUnresolved => "source_context_entry_unresolved",
            Self::LaunchGrantAtConsumer => "source_context_launch_grant_at_consumer",
        }
    }
}

/// A typed refusal: `code:detail`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceContextError {
    code: ErrorCode,
    detail: String,
}

impl SourceContextError {
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
    pub fn code(&self) -> ErrorCode {
        self.code
    }
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for SourceContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.code.as_str(), self.detail)
    }
}

impl std::error::Error for SourceContextError {}

fn refuse(code: ErrorCode, detail: impl Into<String>) -> SourceContextError {
    SourceContextError::new(code, detail)
}

/// The identity of a root directory: inode and birth time. A directory
/// replaced at the same path (another inode, another birth) is another root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootIdentity {
    pub inode: u64,
    pub birth_sec: i64,
    pub birth_nsec: u32,
}

#[cfg(unix)]
fn inode(metadata: &fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(metadata.ino())
}
#[cfg(not(unix))]
fn inode(_: &fs::Metadata) -> Option<u64> {
    None
}

impl RootIdentity {
    pub fn observe(root: &Path) -> Result<Self, SourceContextError> {
        let metadata = fs::symlink_metadata(root).map_err(|error| {
            refuse(
                ErrorCode::RootUnavailable,
                format!("{}:{error}", root.display()),
            )
        })?;
        if !metadata.is_dir() {
            return Err(refuse(
                ErrorCode::RootUnavailable,
                format!("{}:not a directory", root.display()),
            ));
        }
        let unavailable = |why: String| refuse(ErrorCode::RootIdentityUnavailable, why);
        let inode =
            inode(&metadata).ok_or_else(|| unavailable("no inode on this platform".into()))?;
        let birth = metadata
            .created()
            .map_err(|error| unavailable(format!("{}:{error}", root.display())))?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| unavailable(format!("{}:birth before epoch", root.display())))?;
        let birth_sec = i64::try_from(birth.as_secs())
            .map_err(|_| unavailable(format!("{}:birth out of range", root.display())))?;
        Ok(Self {
            inode,
            birth_sec,
            birth_nsec: birth.subsec_nanos(),
        })
    }
    pub fn to_json(self) -> Value {
        json!({"inode": self.inode, "birth_sec": self.birth_sec, "birth_nsec": self.birth_nsec})
    }
}

/// A binding to an expected value, or the explicit absence of one (an origin
/// that has no external expectation to compare against).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Binding {
    Verified(String),
    Unbound,
}

impl Binding {
    fn to_json(&self) -> Value {
        match self {
            Self::Verified(digest) => json!(digest),
            Self::Unbound => Value::Null,
        }
    }
}

/// What the view digest of a context rests on. Two different facts are kept
/// apart: an observation this process made, and a value an issuer stands
/// behind. Neither is an atomic snapshot of the view directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewBinding {
    /// `tree.v1`: this process walked the root while verifying the
    /// descriptor and found the descriptor's digest. An observation at that
    /// time: the walk hashes one file after another, so a change during or
    /// after it is not excluded.
    Observed { digest: String },
    /// `git_generation.v1` / `git_tree.v1`: the issuer's value, carried as
    /// attested. This process checked the root identity, not the tree.
    Attested { kind: ViewKind, digest: String },
    /// No external expectation (the cargo test declaration, the legacy
    /// start directory).
    Unbound,
}

impl ViewBinding {
    pub fn kind(&self) -> Option<ViewKind> {
        match self {
            Self::Observed { .. } => Some(ViewKind::Tree),
            Self::Attested { kind, .. } => Some(*kind),
            Self::Unbound => None,
        }
    }
    pub fn digest(&self) -> Option<&str> {
        match self {
            Self::Observed { digest } | Self::Attested { digest, .. } => Some(digest),
            Self::Unbound => None,
        }
    }
    /// `consumer_walk_at_verification`, `issuer_attested` or `unbound`.
    pub fn verification(&self) -> &'static str {
        match self {
            Self::Observed { .. } => "consumer_walk_at_verification",
            Self::Attested { .. } => "issuer_attested",
            Self::Unbound => "unbound",
        }
    }
    fn to_json(&self) -> Value {
        let kind = self.kind();
        json!({
            "kind": kind.map(ViewKind::as_str),
            "digest": self.digest(),
            "verification": self.verification(),
            "issuer": kind.and_then(ViewKind::issuer),
            "names_immutable_object": kind.is_some_and(ViewKind::names_immutable_object),
            "atomic_snapshot_of_view": false,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub id: String,
    pub nonce: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A sealed descriptor; `sha256` is the digest of its bytes.
    Descriptor {
        sha256: String,
    },
    CargoTestDeclaration,
    LegacyStartDirectory,
}

impl Origin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Descriptor { .. } => "descriptor",
            Self::CargoTestDeclaration => "cargo_test_declaration",
            Self::LegacyStartDirectory => "legacy_start_directory",
        }
    }
}

/// Root-relative read and write prefixes (an empty prefix is the whole
/// root) and absolute write directories outside the root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccessScope {
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
    write_external: Vec<PathBuf>,
}

fn normal_components(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn relative_prefix(entry: &str) -> Result<PathBuf, SourceContextError> {
    if entry == "." {
        return Ok(PathBuf::new());
    }
    let path = Path::new(entry);
    if entry.is_empty() || !normal_components(path) || entry.ends_with('/') {
        return Err(refuse(
            ErrorCode::DescriptorInvalid,
            format!("access entry not a normalized relative path:{entry:?}"),
        ));
    }
    Ok(path.to_path_buf())
}

impl AccessScope {
    fn parse(
        role: SourceRole,
        root: &Path,
        read: &[String],
        write: &[String],
        write_external: &[String],
    ) -> Result<Self, SourceContextError> {
        let invalid = |why: String| refuse(ErrorCode::DescriptorInvalid, why);
        if read.is_empty() {
            return Err(invalid("access.read is empty".into()));
        }
        if [read.len(), write.len(), write_external.len()]
            .iter()
            .any(|len| *len > MAX_ACCESS_ENTRIES)
        {
            return Err(invalid("access lists exceed their bound".into()));
        }
        let read = read
            .iter()
            .map(|e| relative_prefix(e))
            .collect::<Result<Vec<_>, _>>()?;
        let write = write
            .iter()
            .map(|e| relative_prefix(e))
            .collect::<Result<Vec<_>, _>>()?;
        if role != SourceRole::ControllerCheckout && write.iter().any(|p| p.as_os_str().is_empty())
        {
            return Err(invalid(format!(
                "a {} cannot write its whole root",
                role.as_str()
            )));
        }
        let mut external = Vec::new();
        for entry in write_external {
            let path = PathBuf::from(entry);
            let normalized = path.is_absolute()
                && path
                    .components()
                    .all(|c| matches!(c, Component::RootDir | Component::Normal(_)));
            if !normalized || entry.ends_with('/') {
                return Err(invalid(format!(
                    "access.write_external not a normalized absolute path:{entry:?}"
                )));
            }
            if path.starts_with(root) || root.starts_with(&path) {
                return Err(invalid(format!(
                    "access.write_external overlaps the root:{entry:?}"
                )));
            }
            external.push(path);
        }
        Ok(Self {
            read,
            write,
            write_external: external,
        })
    }
    fn whole(read_write: bool) -> Self {
        Self {
            read: vec![PathBuf::new()],
            write: if read_write {
                vec![PathBuf::new()]
            } else {
                vec![PathBuf::from("out")]
            },
            write_external: Vec::new(),
        }
    }
    fn to_json(&self) -> Value {
        let show = |paths: &[PathBuf]| -> Vec<String> {
            paths
                .iter()
                .map(|p| {
                    if p.as_os_str().is_empty() {
                        ".".to_string()
                    } else {
                        p.display().to_string()
                    }
                })
                .collect()
        };
        json!({"read": show(&self.read), "write": show(&self.write), "write_external": show(&self.write_external)})
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewSpec {
    kind: String,
    digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CompileSpec {
    executable_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccessSpec {
    read: Vec<String>,
    write: Vec<String>,
    write_external: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Descriptor {
    schema: String,
    role: String,
    root: PathBuf,
    root_identity: RootIdentity,
    view: ViewSpec,
    compile_inputs: CompileSpec,
    attempt: Attempt,
    access: AccessSpec,
}

/// A launch grant: a descriptor without `compile_inputs`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    schema: String,
    role: String,
    root: PathBuf,
    root_identity: RootIdentity,
    view: ViewSpec,
    attempt: Attempt,
    access: AccessSpec,
}

fn is_sha256_label(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn attempt_field_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ATTEMPT_FIELD
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// The fields a descriptor and a launch grant share, checked.
struct Checked {
    role: SourceRole,
    root: PathBuf,
    identity: RootIdentity,
    kind: ViewKind,
    digest: String,
    attempt: Attempt,
    access: AccessScope,
}

/// The shared fields, in this order: schema, role (`expected` refuses
/// another role before anything is opened), view kind and digest, attempt,
/// canonical root, access, root identity, tree shape.
#[allow(clippy::too_many_arguments)]
fn check_shared(
    expected_schema: &str,
    expected_role: Option<SourceRole>,
    schema: &str,
    role: &str,
    root: &Path,
    root_identity: RootIdentity,
    view: &ViewSpec,
    attempt: Attempt,
    access: &AccessSpec,
) -> Result<Checked, SourceContextError> {
    let invalid = |why: String| refuse(ErrorCode::DescriptorInvalid, why);
    if schema != expected_schema {
        return Err(invalid(format!(
            "schema {schema:?}, expected {expected_schema:?}"
        )));
    }
    let role = SourceRole::parse(role).ok_or_else(|| invalid(format!("role {role:?}")))?;
    if let Some(expected) = expected_role
        && role != expected
    {
        return Err(refuse(
            ErrorCode::WrongRole,
            format!(
                "descriptor names {}, this process requires {}",
                role.as_str(),
                expected.as_str()
            ),
        ));
    }
    let kind =
        ViewKind::parse(&view.kind).ok_or_else(|| invalid(format!("view.kind {:?}", view.kind)))?;
    if !kind.allowed_for(role) {
        return Err(invalid(format!(
            "view.kind {} is not issued for a {}",
            kind.as_str(),
            role.as_str()
        )));
    }
    if !kind.digest_ok(&view.digest) {
        return Err(invalid(format!(
            "view.digest {:?} is not a {} digest",
            view.digest,
            kind.as_str()
        )));
    }
    if !attempt_field_ok(&attempt.id) || !attempt_field_ok(&attempt.nonce) {
        return Err(invalid(
            "attempt id/nonce must be 1..=128 of [A-Za-z0-9._:-]".into(),
        ));
    }
    let root = canonical_root(root)?;
    let access = AccessScope::parse(
        role,
        &root,
        &access.read,
        &access.write,
        &access.write_external,
    )?;
    let identity = RootIdentity::observe(&root)?;
    if identity != root_identity {
        return Err(refuse(
            ErrorCode::RootReplaced,
            format!("{}:identity differs from the descriptor", root.display()),
        ));
    }
    require_shape(role, &root)?;
    Ok(Checked {
        role,
        root,
        identity,
        kind,
        digest: view.digest.clone(),
        attempt,
        access,
    })
}

/// A verified source context of role `R`.
#[derive(Clone, Debug)]
pub struct SourceContext<R: Role> {
    root: PathBuf,
    identity: RootIdentity,
    view: ViewBinding,
    compile: Binding,
    attempt: Option<Attempt>,
    access: AccessScope,
    origin: Origin,
    // Preserve the exact bytes (including the original encoding) for a
    // recursive launch. The startup descriptor itself is still consumed.
    descriptor_bytes: Option<std::sync::Arc<[u8]>>,
    role: PhantomData<R>,
}

impl SourceContext<ControllerCheckout> {
    /// Bind a verified worker executable to the checkout, attempt, and exact
    /// access scope this controller received. The parent capability supplies
    /// its own independently validated owner and generation.
    pub fn worker_descriptor(
        &self,
        root: &Path,
        generation: &str,
        action: &str,
        nonce: &str,
        executable_sha256: &str,
    ) -> Result<Value, SourceContextError> {
        self.revalidate_root()?;
        let Some(attempt) = self.attempt() else {
            return Err(refuse(
                ErrorCode::Missing,
                "worker requires a controller descriptor",
            ));
        };
        if !matches!(self.origin(), Origin::Descriptor { .. })
            || self.root() != root
            || self.view().kind() != Some(ViewKind::GitGeneration)
            || self.view().digest() != Some(generation)
            || attempt.id != action
            || attempt.nonce != nonce
        {
            return Err(refuse(
                ErrorCode::DescriptorInvalid,
                "worker controller/owner binding mismatch",
            ));
        }
        if !is_sha256_label(executable_sha256) {
            return Err(refuse(
                ErrorCode::CompileInputMismatch,
                "invalid verified worker digest",
            ));
        }
        Ok(json!({
            "schema": SCHEMA, "role": self.role().as_str(), "root": self.root(),
            "root_identity": self.identity().to_json(),
            "view": {"kind": ViewKind::GitGeneration.as_str(), "digest": generation},
            "compile_inputs": {"executable_sha256": executable_sha256},
            "attempt": {"id": attempt.id, "nonce": attempt.nonce},
            "access": self.access.to_json(),
        }))
    }
}

impl<R: Role> SourceContext<R> {
    pub fn role(&self) -> SourceRole {
        R::ROLE
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn identity(&self) -> RootIdentity {
        self.identity
    }
    pub fn view(&self) -> &ViewBinding {
        &self.view
    }
    pub fn compile_inputs(&self) -> &Binding {
        &self.compile
    }
    pub fn attempt(&self) -> Option<&Attempt> {
        self.attempt.as_ref()
    }
    pub fn origin(&self) -> &Origin {
        &self.origin
    }
    /// Whether this context came from the retained legacy route.
    pub fn legacy_adapter(&self) -> bool {
        self.origin == Origin::LegacyStartDirectory
    }

    /// The context handed to this process: `handoff` is the value of
    /// [`DESCRIPTOR_ENV`] (`fd:197,sha256:<hex>`), the descriptor is read
    /// from a duplicate of [`DESCRIPTOR_FD`] (the number is marked
    /// close-on-exec at once and closed once the descriptor is verified, so
    /// it is never inherited further and is free for this process's own
    /// launches: a child gets a descriptor of its own or none), and
    /// `executable` is the running executable (used only to compare its
    /// digest with the expected compile input, never to locate a tree).
    pub fn from_inherited_fd(
        handoff: &OsStr,
        executable: &Path,
    ) -> Result<Self, SourceContextError> {
        let sha256 = parse_handoff(handoff, DESCRIPTOR_ENV, DESCRIPTOR_FD)?;
        let file = inherited_file(DESCRIPTOR_FD, "descriptor")?;
        let context = Self::from_descriptor_file(&file, &sha256, executable)?;
        release_inherited(DESCRIPTOR_FD);
        Ok(context)
    }

    /// Verifies the sealed descriptor `file` (whose bytes must have the
    /// digest `sha256`) for role `R` and the process whose executable is
    /// `executable`. The pure form of [`Self::from_inherited_fd`], for a
    /// caller that holds the descriptor itself (a test with several
    /// contexts).
    pub fn from_descriptor_file(
        file: &fs::File,
        sha256: &str,
        executable: &Path,
    ) -> Result<Self, SourceContextError> {
        let bytes = read_sealed(file, sha256, "descriptor")?;
        let parsed: Descriptor = serde_json::from_slice(&bytes)
            .map_err(|error| refuse(ErrorCode::DescriptorInvalid, error.to_string()))?;
        let checked = check_shared(
            SCHEMA,
            Some(R::ROLE),
            &parsed.schema,
            &parsed.role,
            &parsed.root,
            parsed.root_identity,
            &parsed.view,
            parsed.attempt,
            &parsed.access,
        )?;
        if !is_sha256_label(&parsed.compile_inputs.executable_sha256) {
            return Err(refuse(
                ErrorCode::DescriptorInvalid,
                "compile_inputs.executable_sha256 must be sha256:<64 lowercase hex>",
            ));
        }
        let executable_digest = executable_digest(executable)?;
        if executable_digest != parsed.compile_inputs.executable_sha256 {
            return Err(refuse(
                ErrorCode::CompileInputMismatch,
                format!(
                    "running executable {executable_digest}, descriptor expects {}",
                    parsed.compile_inputs.executable_sha256
                ),
            ));
        }
        let view = match checked.kind {
            ViewKind::Tree => {
                let observed = view_digest(&checked.root)?;
                if observed != checked.digest {
                    return Err(refuse(
                        ErrorCode::ViewDigestMismatch,
                        format!(
                            "{}:observed {observed}, descriptor expects {}",
                            checked.root.display(),
                            checked.digest
                        ),
                    ));
                }
                if RootIdentity::observe(&checked.root)? != checked.identity {
                    return Err(refuse(
                        ErrorCode::RootReplaced,
                        format!(
                            "{}:replaced while the view was hashed",
                            checked.root.display()
                        ),
                    ));
                }
                ViewBinding::Observed { digest: observed }
            }
            kind => ViewBinding::Attested {
                kind,
                digest: checked.digest,
            },
        };
        Ok(Self {
            root: checked.root,
            identity: checked.identity,
            view,
            compile: Binding::Verified(executable_digest),
            attempt: Some(checked.attempt),
            access: checked.access,
            origin: Origin::Descriptor {
                sha256: sha256.to_string(),
            },
            descriptor_bytes: Some(bytes.into()),
            role: PhantomData,
        })
    }

    /// Reissue the original descriptor, unchanged, to another invocation of
    /// the same verified executable. A legacy/test declaration cannot mint
    /// a descriptor, and issuance does not promote an attested view.
    pub fn seal_same_executable(
        &self,
        program: &Path,
        private_dir: &Path,
    ) -> Result<launch::Sealed, SourceContextError> {
        let (Origin::Descriptor { sha256 }, Binding::Verified(expected), Some(bytes)) =
            (&self.origin, &self.compile, &self.descriptor_bytes)
        else {
            return Err(refuse(
                ErrorCode::DescriptorInvalid,
                "self launch requires a verified descriptor",
            ));
        };
        self.revalidate_root()?;
        if executable_digest(program)? != *expected {
            return Err(refuse(
                ErrorCode::CompileInputMismatch,
                "recursive executable changed",
            ));
        }
        let sealed = launch::seal_bytes(bytes, launch::Slot::Descriptor, private_dir)?;
        if sealed.sha256() != sha256 {
            return Err(refuse(
                ErrorCode::DescriptorInvalid,
                "recursive descriptor digest changed",
            ));
        }
        self.revalidate_root()?;
        Ok(sealed)
    }

    /// The root still has the identity it had when the context was made.
    pub fn revalidate_root(&self) -> Result<(), SourceContextError> {
        if RootIdentity::observe(&self.root)? == self.identity {
            Ok(())
        } else {
            Err(refuse(
                ErrorCode::RootReplaced,
                format!("{}:identity changed", self.root.display()),
            ))
        }
    }

    fn scoped(
        &self,
        path: &Path,
        prefixes: &[PathBuf],
        external: &[PathBuf],
        verb: &str,
    ) -> Result<PathBuf, SourceContextError> {
        let denied = || {
            refuse(
                ErrorCode::AccessDenied,
                format!(
                    "{verb} {} outside the {} scope",
                    path.display(),
                    self.role().as_str()
                ),
            )
        };
        let relative = if path.is_absolute() {
            if !path
                .components()
                .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
            {
                return Err(denied());
            }
            match path.strip_prefix(&self.root) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => {
                    return if external.iter().any(|dir| path.starts_with(dir)) {
                        Ok(path.to_path_buf())
                    } else {
                        Err(denied())
                    };
                }
            }
        } else {
            path.to_path_buf()
        };
        if !normal_components(&relative) {
            return Err(denied());
        }
        if prefixes.iter().any(|prefix| relative.starts_with(prefix)) {
            Ok(self.root.join(relative))
        } else {
            Err(denied())
        }
    }
    /// `path` (root-relative or absolute) inside the read scope, joined to
    /// the root. Lexical: `..` is refused; symlinks are not resolved here
    /// (the `open_*` API of P6 opens without following them).
    pub fn check_read(&self, path: impl AsRef<Path>) -> Result<PathBuf, SourceContextError> {
        self.scoped(path.as_ref(), &self.access.read, &[], "read")
    }
    /// Open a regular file in the declared read scope. Use the same file
    /// descriptor for subsequent reads, without following any symlink.
    pub fn open_read(&self, path: &Path) -> Result<fs::File, SourceContextError> {
        self.revalidate_root()?;
        let scoped = self.check_read(path)?;
        let (file, _) = open_regular(&scoped, false, ErrorCode::CheckoutUnreadable)?;
        self.revalidate_root()?;
        Ok(file)
    }

    /// `path` inside the write scope (root-relative prefixes or the declared
    /// external directories).
    pub fn check_write(&self, path: impl AsRef<Path>) -> Result<PathBuf, SourceContextError> {
        self.scoped(
            path.as_ref(),
            &self.access.write,
            &self.access.write_external,
            "write",
        )
    }

    /// A diagnostic description of this context; it grants nothing.
    pub fn summary(&self) -> Value {
        let descriptor = match &self.origin {
            Origin::Descriptor { sha256 } => {
                json!({"transport": "sealed_inherited_fd", "fd": DESCRIPTOR_FD, "sha256": sha256})
            }
            _ => Value::Null,
        };
        json!({
            "schema": SUMMARY_SCHEMA,
            "role": self.role().as_str(),
            "root": self.root,
            "root_identity": self.identity.to_json(),
            "origin": self.origin.as_str(),
            "descriptor": descriptor,
            "view": self.view.to_json(),
            "compile_inputs": {"executable_sha256": self.compile.to_json()},
            "attempt": self.attempt.as_ref().map(|a| json!({"id": a.id, "nonce": a.nonce})),
            "access": self.access.to_json(),
            "legacy_adapter": self.legacy_adapter(),
            "acceptance_eligible": false,
            "release_proof": false,
        })
    }
}

fn canonical_root(root: &Path) -> Result<PathBuf, SourceContextError> {
    if !root.is_absolute() {
        return Err(refuse(
            ErrorCode::RootNotCanonical,
            format!("{}:not absolute", root.display()),
        ));
    }
    let canonical = fs::canonicalize(root).map_err(|error| {
        refuse(
            ErrorCode::RootUnavailable,
            format!("{}:{error}", root.display()),
        )
    })?;
    if canonical != root {
        return Err(refuse(
            ErrorCode::RootNotCanonical,
            format!("{} resolves to {}", root.display(), canonical.display()),
        ));
    }
    Ok(canonical)
}

/// The metadata of `path`, `None` only when it does not exist. Any other
/// failure (an unsearchable parent, a symlink loop) is reported, so a tree
/// that cannot be inspected is never taken as one without the entry.
fn present(path: &Path, code: ErrorCode) -> Result<Option<fs::Metadata>, SourceContextError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(refuse(code, format!("{}:{error}", path.display()))),
    }
}

fn small_regular_file(path: &Path, code: ErrorCode) -> Result<Option<String>, SourceContextError> {
    match present(path, code)? {
        Some(metadata) if metadata.is_file() && metadata.len() <= MAX_MANIFEST_BYTES => {
            // The entry seen here is a regular file; the read itself is
            // bounded and refuses a substitution (a symlink in any
            // component, a FIFO, growth).
            let bytes = read_bounded(path, MAX_MANIFEST_BYTES, code, code)?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| refuse(code, format!("{}:not UTF-8", path.display())))
        }
        _ => Ok(None),
    }
}

fn declares_workspace(manifest: &str) -> bool {
    manifest.lines().any(|line| line.trim() == "[workspace]")
}

fn names_xtask_package(manifest: &str) -> bool {
    manifest.lines().any(|line| {
        let line = line.trim();
        line.strip_prefix("name")
            .map(str::trim_start)
            .and_then(|rest| rest.strip_prefix('='))
            .is_some_and(|value| value.trim() == "\"xtask\"")
    })
}

/// Whether `dir` has the shape of a Kagiroi source tree: a root `Cargo.toml`
/// declaring `[workspace]` and an `xtask/Cargo.toml` naming package `xtask`,
/// both regular files reached without a symlink in any component.
pub fn is_source_tree(dir: &Path) -> Result<bool, SourceContextError> {
    let code = ErrorCode::CheckoutUnreadable;
    let declared = small_regular_file(&dir.join("Cargo.toml"), code)?
        .is_some_and(|text| declares_workspace(&text));
    if !declared {
        return Ok(false);
    }
    Ok(small_regular_file(&dir.join("xtask/Cargo.toml"), code)?
        .is_some_and(|text| names_xtask_package(&text)))
}

/// A source tree that also holds a `.git` entry (a gitless candidate copy
/// is not a controller checkout).
pub fn is_controller_checkout(dir: &Path) -> Result<bool, SourceContextError> {
    Ok(
        is_source_tree(dir)?
            && present(&dir.join(".git"), ErrorCode::CheckoutUnreadable)?.is_some(),
    )
}

/// The broker entry lock is not required: a lock that exists must be
/// readable and name `root`; a lock whose presence cannot be determined (an
/// unsearchable parent, a symlink loop) refuses; an absent lock is accepted
/// (a checkout whose broker is not installed yet).
pub fn entry_lock_matches(root: &Path) -> Result<(), SourceContextError> {
    let path = root.join(ENTRY_LOCK);
    let code = ErrorCode::EntryLockUnreadable;
    if present(&path, code)?.is_none() {
        return Ok(());
    }
    let unreadable = || refuse(code, path.display().to_string());
    let text = small_regular_file(&path, code)?.ok_or_else(unreadable)?;
    let lock: Value = serde_json::from_str(&text).map_err(|_| unreadable())?;
    match lock.get("checkout_root").and_then(Value::as_str) {
        Some(named) if Path::new(named) == root => Ok(()),
        Some(named) => Err(refuse(ErrorCode::EntryLockNamesAnotherCheckout, named)),
        None => Err(unreadable()),
    }
}

fn require_shape(role: SourceRole, root: &Path) -> Result<(), SourceContextError> {
    let shaped = match role {
        SourceRole::ControllerCheckout => is_controller_checkout(root)?,
        SourceRole::CandidateSourceView | SourceRole::TestSourceView => is_source_tree(root)?,
    };
    if !shaped {
        return Err(refuse(
            ErrorCode::NotASourceTree,
            format!("{} is not a {}", root.display(), role.as_str()),
        ));
    }
    if role == SourceRole::ControllerCheckout {
        entry_lock_matches(root)?;
    }
    Ok(())
}

/// The retained legacy route: the exact start directory `cwd` of a broker
/// flight child. It must be canonical (checked here, not assumed) and itself
/// a controller checkout. The broker entry lock is not required: a lock that
/// exists must be readable and name `cwd`, a lock whose presence cannot be
/// determined refuses, and an absent lock is accepted. Its ancestors are
/// never considered.
pub fn resolve_legacy_start_directory(
    cwd: &Path,
) -> Result<SourceContext<ControllerCheckout>, SourceContextError> {
    let not_checkout = |why: String| refuse(ErrorCode::LegacyStartDirectoryNotCheckout, why);
    if !cwd.is_absolute() {
        return Err(not_checkout(format!("{}:not absolute", cwd.display())));
    }
    match fs::canonicalize(cwd) {
        Ok(canonical) if canonical == cwd => {}
        Ok(canonical) => {
            return Err(refuse(
                ErrorCode::RootNotCanonical,
                format!("{} resolves to {}", cwd.display(), canonical.display()),
            ));
        }
        Err(error) => return Err(not_checkout(format!("{}:{error}", cwd.display()))),
    }
    if !is_controller_checkout(cwd)? {
        return Err(not_checkout(format!(
            "{} is not a Kagiroi checkout (its ancestors are not searched; pass {DESCRIPTOR_ENV})",
            cwd.display()
        )));
    }
    entry_lock_matches(cwd)?;
    Ok(SourceContext {
        root: cwd.to_path_buf(),
        identity: RootIdentity::observe(cwd)?,
        view: ViewBinding::Unbound,
        compile: Binding::Unbound,
        attempt: None,
        access: AccessScope::whole(true),
        origin: Origin::LegacyStartDirectory,
        descriptor_bytes: None,
        role: PhantomData,
    })
}

fn package_root(manifest_dir: &Path, package_dir: &str) -> Option<PathBuf> {
    let package = Path::new(package_dir);
    if package_dir.is_empty() || !normal_components(package) || !manifest_dir.ends_with(package) {
        return None;
    }
    manifest_dir
        .ancestors()
        .nth(package.components().count())
        .map(Path::to_path_buf)
}

/// The cargo test declaration of a test executor: `runtime_manifest_dir` is
/// the `CARGO_MANIFEST_DIR` of the run-time environment, `compiled_manifest_dir`
/// the value at compile time (compared, never opened: a difference means the
/// executable runs somewhere other than where cargo built it, which needs a
/// descriptor), `package_dir` the package's place in the workspace.
pub fn resolve_cargo_test_declaration(
    runtime_manifest_dir: &OsStr,
    compiled_manifest_dir: &str,
    package_dir: &str,
) -> Result<SourceContext<TestSourceView>, SourceContextError> {
    let root = in_place_cargo_root(runtime_manifest_dir, compiled_manifest_dir, package_dir)?;
    require_shape(SourceRole::TestSourceView, &root)?;
    Ok(SourceContext {
        identity: RootIdentity::observe(&root)?,
        root,
        view: ViewBinding::Unbound,
        compile: Binding::Unbound,
        attempt: None,
        access: AccessScope::whole(false),
        origin: Origin::CargoTestDeclaration,
        descriptor_bytes: None,
        role: PhantomData,
    })
}

/// The directory named by Cargo when running the original in-place test.
/// Resolving the directory alone makes no claim about safe source I/O.
fn in_place_cargo_root(
    runtime_manifest_dir: &OsStr,
    compiled_manifest_dir: &str,
    package_dir: &str,
) -> Result<PathBuf, SourceContextError> {
    let runtime = Path::new(runtime_manifest_dir);
    if runtime != Path::new(compiled_manifest_dir) {
        return Err(refuse(
            ErrorCode::CargoDeclarationRelocated,
            format!(
                "run-time CARGO_MANIFEST_DIR {} is not the one this executable was built with; a relocated executable needs {DESCRIPTOR_ENV}",
                runtime.display()
            ),
        ));
    }
    let root = package_root(runtime, package_dir)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| {
            refuse(
                ErrorCode::NotASourceTree,
                format!(
                    "{} is not package {package_dir:?} of a workspace",
                    runtime.display()
                ),
            )
        })?;
    fs::canonicalize(&root).map_err(|error| {
        refuse(
            ErrorCode::RootUnavailable,
            format!("{}:{error}", root.display()),
        )
    })
}

/// Resolve a Cargo test executor's declared tree. Each test binary caches
/// this result once: the inherited descriptor is consumed on successful
/// verification. The compiled manifest path is only an equality check on
/// the original in-place Cargo route; it is never opened on relocation.
pub fn resolve_test_executor(
    compiled_manifest_dir: &str,
    package_dir: &str,
) -> Result<SourceContext<TestSourceView>, SourceContextError> {
    if std::env::var_os(GRANT_ENV).is_some() {
        return Err(refuse(
            ErrorCode::LaunchGrantAtConsumer,
            format!("{GRANT_ENV} is set at a test executor"),
        ));
    }
    let cargo = std::env::var_os("CARGO_MANIFEST_DIR");
    if let Some(handoff) = std::env::var_os(DESCRIPTOR_ENV) {
        let executable = std::env::current_exe().map_err(|error| {
            refuse(
                ErrorCode::CompileInputMismatch,
                format!("running executable unavailable:{error}"),
            )
        })?;
        let view = SourceContext::from_inherited_fd(&handoff, &executable)?;
        if let Some(manifest) = cargo {
            check_cargo_declaration_agrees(&view, &manifest, package_dir)?;
        }
        return Ok(view);
    }
    if std::env::var_os(REQUIRED_TEST_VIEW_ENV).is_some() {
        return Err(refuse(
            ErrorCode::Missing,
            "the isolated test requires its descriptor",
        ));
    }
    let manifest = cargo.ok_or_else(|| {
        refuse(
            ErrorCode::Missing,
            format!("no {DESCRIPTOR_ENV} descriptor and no cargo test declaration"),
        )
    })?;
    resolve_cargo_test_declaration(&manifest, compiled_manifest_dir, package_dir)
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub(crate) fn core_test_view() -> &'static SourceContext<TestSourceView> {
    static VIEW: std::sync::OnceLock<Result<SourceContext<TestSourceView>, SourceContextError>> =
        std::sync::OnceLock::new();
    VIEW.get_or_init(|| {
        resolve_test_executor(env!("CARGO_MANIFEST_DIR"), "crates/autogenesis_core")
    })
    .as_ref()
    .unwrap_or_else(|error| panic!("autogenesis_core test source unavailable: {error}"))
}

/// The inventory used to work in-place on hosts without the sealed FD
/// transport. Keep that Cargo invocation and refuse every explicit handoff.
#[cfg(all(
    test,
    not(any(target_os = "macos", target_os = "ios", target_os = "linux"))
))]
pub(crate) fn in_place_core_inventory_root() -> Result<PathBuf, SourceContextError> {
    if std::env::var_os(GRANT_ENV).is_some()
        || std::env::var_os(DESCRIPTOR_ENV).is_some()
        || std::env::var_os(REQUIRED_TEST_VIEW_ENV).is_some()
    {
        return Err(platform_unverified("relocated core inventory"));
    }
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR")
        .ok_or_else(|| refuse(ErrorCode::Missing, "no in-place Cargo declaration"))?;
    in_place_cargo_root(
        &manifest,
        env!("CARGO_MANIFEST_DIR"),
        "crates/autogenesis_core",
    )
}

/// A run-time `CARGO_MANIFEST_DIR` present next to a descriptor must name
/// the descriptor's package directory; two declarations that disagree are
/// refused, not ranked.
pub fn check_cargo_declaration_agrees<R: Role>(
    context: &SourceContext<R>,
    runtime_manifest_dir: &OsStr,
    package_dir: &str,
) -> Result<(), SourceContextError> {
    let declared = fs::canonicalize(runtime_manifest_dir).ok();
    let expected = fs::canonicalize(context.root.join(package_dir)).ok();
    if declared.is_some() && declared == expected {
        Ok(())
    } else {
        Err(refuse(
            ErrorCode::DeclarationsConflict,
            format!(
                "CARGO_MANIFEST_DIR {} is not package {package_dir:?} of the descriptor root {}",
                Path::new(runtime_manifest_dir).display(),
                context.root.display()
            ),
        ))
    }
}

/// The reviewed platform interface: `fcntl`/`close` and the macOS ABI values
/// this module uses, checked against the SDK headers and measured on the
/// host (#239 K3-2a).
#[cfg(any(target_os = "macos", target_os = "ios"))]
mod sys {
    use std::os::raw::c_int;
    unsafe extern "C" {
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        /// libproc (`<libproc.h>`): `proc_pidinfo(pid, flavor, arg, buffer, size)`.
        pub fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut std::ffi::c_void,
            buffersize: c_int,
        ) -> c_int;
    }
    /// `PROC_PIDTASKINFO` of `<sys/proc_info.h>`.
    pub const PROC_PIDTASKINFO: c_int = 4;
    /// `struct proc_taskinfo` of `<sys/proc_info.h>` (96 bytes): six
    /// `uint64_t` then twelve `int32_t`; `pti_threadnum` is the tenth
    /// `int32_t`.
    #[repr(C)]
    #[derive(Default)]
    // The fields lay out the C structure; only `threadnum` is read.
    #[allow(dead_code)]
    pub struct ProcTaskInfo {
        pub virtual_size: u64,
        pub resident_size: u64,
        pub total_user: u64,
        pub total_system: u64,
        pub threads_user: u64,
        pub threads_system: u64,
        pub policy: i32,
        pub faults: i32,
        pub pageins: i32,
        pub cow_faults: i32,
        pub messages_sent: i32,
        pub messages_received: i32,
        pub syscalls_mach: i32,
        pub syscalls_unix: i32,
        pub csw: i32,
        pub threadnum: i32,
        pub numrunning: i32,
        pub priority: i32,
    }
    pub const F_GETFD: c_int = 1;
    pub const F_SETFD: c_int = 2;
    pub const F_GETFL: c_int = 3;
    pub const F_DUPFD_CLOEXEC: c_int = 67;
    pub const FD_CLOEXEC: c_int = 1;
    pub const O_ACCMODE: c_int = 0x0003;
    pub const O_RDONLY: c_int = 0x0000;
    /// No symlink in any component of the path, the last one included
    /// (cannot be combined with `O_NOFOLLOW`: `EINVAL`, measured).
    pub const O_NOFOLLOW_ANY: i32 = 0x2000_0000;
    /// Opening a FIFO does not wait for a writer.
    pub const O_NONBLOCK: i32 = 0x0004;

    /// Opens `path` with no symlink in any component: a new read-only file
    /// for writing, or an existing one for reading.
    pub fn open_without_symlinks(
        path: &std::path::Path,
        create: bool,
    ) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = std::fs::OpenOptions::new();
        if create {
            options.write(true).create_new(true).mode(0o400);
            options.custom_flags(O_NOFOLLOW_ANY);
        } else {
            options.read(true).custom_flags(O_NOFOLLOW_ANY | O_NONBLOCK);
        }
        options.open(path)
    }
}

/// The same interface on Linux: the generic ABI values (x86_64 and aarch64
/// share them) and `openat2`, which every kernel since 5.6 has. A kernel or
/// a sandbox without it answers an error, and the open is refused.
#[cfg(target_os = "linux")]
mod sys {
    use std::os::raw::{c_char, c_int, c_long};
    unsafe extern "C" {
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        pub fn close(fd: c_int) -> c_int;
        fn syscall(number: c_long, ...) -> c_long;
    }
    pub const F_GETFD: c_int = 1;
    pub const F_SETFD: c_int = 2;
    pub const F_GETFL: c_int = 3;
    pub const F_DUPFD_CLOEXEC: c_int = 1030;
    pub const FD_CLOEXEC: c_int = 1;
    pub const O_ACCMODE: c_int = 0x0003;
    pub const O_RDONLY: c_int = 0x0000;
    /// Opening a FIFO does not wait for a writer.
    pub const O_NONBLOCK: i32 = 0x0800;
    const O_WRONLY: i32 = 0x0001;
    const O_CREAT: i32 = 0x0040;
    const O_EXCL: i32 = 0x0080;
    const O_CLOEXEC: i32 = 0x0008_0000;
    const AT_FDCWD: c_int = -100;
    const SYS_OPENAT2: c_long = 437;
    /// No symlink in any component of the path, the last one included.
    const RESOLVE_NO_SYMLINKS: u64 = 0x04;
    /// `struct open_how` of `<linux/openat2.h>`.
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }

    /// Opens `path` with no symlink in any component: a new read-only file
    /// for writing, or an existing one for reading.
    pub fn open_without_symlinks(
        path: &std::path::Path,
        create: bool,
    ) -> std::io::Result<std::fs::File> {
        use std::os::fd::FromRawFd;
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let (flags, mode) = if create {
            (O_WRONLY | O_CREAT | O_EXCL, 0o400)
        } else {
            (O_RDONLY | O_NONBLOCK, 0)
        };
        let how = OpenHow {
            flags: (flags | O_CLOEXEC) as u64,
            mode,
            resolve: RESOLVE_NO_SYMLINKS,
        };
        loop {
            // SAFETY: `name` and `how` outlive the call, which reads them only.
            let fd = unsafe {
                syscall(
                    SYS_OPENAT2,
                    AT_FDCWD as c_long,
                    name.as_ptr() as *const c_char,
                    &raw const how,
                    size_of::<OpenHow>(),
                )
            };
            if fd >= 0 {
                // SAFETY: `fd` was just opened and nothing else owns it.
                return Ok(unsafe { std::fs::File::from_raw_fd(fd as c_int) });
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
}

/// The digest named by a handoff variable: exactly `fd:<fd>,sha256:<hex>`.
/// Anything else (a path, as K3-1 passed, another number) is refused.
fn parse_handoff(value: &OsStr, env: &str, fd: i32) -> Result<String, SourceContextError> {
    let invalid = || {
        refuse(
            ErrorCode::DescriptorInvalid,
            format!(
                "{env} must be fd:{fd},sha256:<64 lowercase hex>, not {:?}",
                value
            ),
        )
    };
    let text = value.to_str().ok_or_else(invalid)?;
    let digest = text
        .strip_prefix(&format!("fd:{fd},"))
        .filter(|digest| is_sha256_label(digest))
        .ok_or_else(invalid)?;
    Ok(digest.to_string())
}

/// An owned duplicate of the inherited descriptor `fd`, after marking `fd`
/// close-on-exec (it is never passed further).
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn inherited_file(fd: i32, what: &str) -> Result<fs::File, SourceContextError> {
    use std::os::fd::BorrowedFd;
    let unreadable = |why: String| {
        refuse(
            ErrorCode::DescriptorUnreadable,
            format!("{what} fd {fd}:{why}"),
        )
    };
    // SAFETY: fcntl on a descriptor number reads or sets its flags only.
    let flags = unsafe { sys::fcntl(fd, sys::F_GETFD) };
    if flags < 0 {
        return Err(unreadable(std::io::Error::last_os_error().to_string()));
    }
    // SAFETY: as above.
    if unsafe { sys::fcntl(fd, sys::F_SETFD, flags | sys::FD_CLOEXEC) } < 0 {
        return Err(unreadable(std::io::Error::last_os_error().to_string()));
    }
    // SAFETY: `fd` is open (checked above) and this function neither closes
    // it nor keeps the borrow; the duplicate is a descriptor of its own.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    borrowed
        .try_clone_to_owned()
        .map(fs::File::from)
        .map_err(|error| unreadable(error.to_string()))
}

/// Closes the inherited number `fd` after its bytes were verified through
/// a duplicate.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn release_inherited(fd: i32) {
    // SAFETY: `fd` is the handoff number this process was given; nothing in
    // this process owns it (the context was read through a duplicate).
    unsafe {
        sys::close(fd);
    }
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn release_inherited(_: i32) {}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn inherited_file(fd: i32, what: &str) -> Result<fs::File, SourceContextError> {
    Err(platform_unverified(&format!("{what} handoff at fd {fd}")))
}

/// The shape of a sealed descriptor, checked through `file` itself: a
/// regular file with no name left, no write permission bits and a read-only
/// access mode.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn check_sealed(
    file: &fs::File,
    metadata: &fs::Metadata,
    what: &str,
) -> Result<(), SourceContextError> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let not_sealed = |why: String| refuse(ErrorCode::DescriptorNotSealed, format!("{what}:{why}"));
    if !metadata.is_file() {
        return Err(not_sealed("not a regular file".into()));
    }
    if metadata.nlink() != 0 {
        return Err(not_sealed(format!(
            "{} names left (a sealed {what} has none)",
            metadata.nlink()
        )));
    }
    if metadata.mode() & 0o222 != 0 {
        return Err(not_sealed(format!(
            "mode {:o} allows writing",
            metadata.mode() & 0o7777
        )));
    }
    // SAFETY: fcntl(F_GETFL) on a descriptor this function borrows.
    let status = unsafe { sys::fcntl(file.as_raw_fd(), sys::F_GETFL) };
    if status < 0 {
        return Err(refuse(
            ErrorCode::DescriptorUnreadable,
            format!("{what}:{}", std::io::Error::last_os_error()),
        ));
    }
    if status & sys::O_ACCMODE != sys::O_RDONLY {
        return Err(not_sealed("the descriptor is open for writing".into()));
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn check_sealed(_: &fs::File, _: &fs::Metadata, what: &str) -> Result<(), SourceContextError> {
    Err(platform_unverified(&format!("{what} seal checks")))
}

/// The bytes of the sealed descriptor `file`: its shape is checked through
/// the descriptor ([`check_sealed`]), at most `MAX_DESCRIPTOR_BYTES + 1`
/// bytes are read from offset 0 (a size over the bound, at the check or by
/// growing while read, is refused before anything parses it), and their
/// SHA-256 must be `expected`.
fn read_sealed(file: &fs::File, expected: &str, what: &str) -> Result<Vec<u8>, SourceContextError> {
    let unreadable = |why: String| refuse(ErrorCode::DescriptorUnreadable, format!("{what}:{why}"));
    let metadata = file
        .metadata()
        .map_err(|error| unreadable(error.to_string()))?;
    check_sealed(file, &metadata, what)?;
    let over = || {
        refuse(
            ErrorCode::DescriptorTooLarge,
            format!("{what}:more than {MAX_DESCRIPTOR_BYTES} bytes"),
        )
    };
    if metadata.len() > MAX_DESCRIPTOR_BYTES {
        return Err(over());
    }
    let mut bytes = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let room = (MAX_DESCRIPTOR_BYTES + 1) as usize - bytes.len();
        if room == 0 {
            break;
        }
        let want = room.min(READ_CHUNK);
        let read = read_at(file, &mut chunk[..want], bytes.len() as u64)
            .map_err(|error| unreadable(error.to_string()))?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        #[cfg(test)]
        read_hook(ReadPhase::AfterChunk, Path::new(SEALED_READ));
    }
    if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(over());
    }
    let observed = format!("sha256:{}", hex(&Sha256::digest(&bytes)));
    if observed != expected {
        return Err(refuse(
            ErrorCode::DescriptorDigestMismatch,
            format!("{what}:bytes have {observed}, the handoff names {expected}"),
        ));
    }
    Ok(bytes)
}

#[cfg(unix)]
fn read_at(file: &fs::File, buffer: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buffer, offset)
}

#[cfg(not(unix))]
fn read_at(_: &fs::File, _: &mut [u8], _: u64) -> std::io::Result<usize> {
    Err(std::io::Error::other("no positioned read on this platform"))
}

/// The refusal on a platform whose interfaces were never run (opens without
/// symlinks and descriptor inheritance, #239 K3-2a). Fixed code
/// `source_context_platform_unverified`; nothing is opened without the
/// protections.
#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub(crate) fn platform_unverified(what: &str) -> SourceContextError {
    refuse(
        ErrorCode::PlatformUnverified,
        format!(
            "{what}:not verified on {}/{} (source contexts are supported on macOS and Linux only until this platform is measured)",
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    )
}

/// `open(2)` for reading, without waiting on a FIFO and, unless `follow`,
/// with no symlink in any component. A platform without these refuses rather
/// than open without them.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn open_read_only(
    path: &Path,
    follow: bool,
) -> Result<std::io::Result<fs::File>, SourceContextError> {
    use std::os::unix::fs::OpenOptionsExt;
    Ok(if follow {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(sys::O_NONBLOCK)
            .open(path)
    } else {
        sys::open_without_symlinks(path, false)
    })
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn open_read_only(path: &Path, _: bool) -> Result<std::io::Result<fs::File>, SourceContextError> {
    Err(platform_unverified(&format!("open {}", path.display())))
}

/// Opens `path` read-only without waiting on a FIFO and, unless `follow`,
/// without following a symlink in any component; then checks through the
/// opened descriptor (`fstat`, not the path) that it is a regular file.
/// Every path read of this module goes through here: what is checked is what
/// is read.
fn open_regular(
    path: &Path,
    follow: bool,
    code: ErrorCode,
) -> Result<(fs::File, fs::Metadata), SourceContextError> {
    read_hook(ReadPhase::BeforeOpen, path);
    let refused = |why: String| refuse(code, format!("{}:{why}", path.display()));
    let file = open_read_only(path, follow)?.map_err(|error| refused(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| refused(error.to_string()))?;
    if !metadata.is_file() {
        return Err(refused("not a regular file".into()));
    }
    read_hook(ReadPhase::AfterOpen, path);
    Ok((file, metadata))
}

const READ_CHUNK: usize = 8 * 1024;

/// The bytes of the regular file `path` (no symlink in any component), read
/// through one descriptor and never past `limit + 1` bytes: a file over
/// `limit`, at open or by growing while read, is refused with `too_large`
/// before anything parses it.
fn read_bounded(
    path: &Path,
    limit: u64,
    unreadable: ErrorCode,
    too_large: ErrorCode,
) -> Result<Vec<u8>, SourceContextError> {
    let (file, metadata) = open_regular(path, false, unreadable)?;
    let over = || {
        refuse(
            too_large,
            format!("{}:more than {limit} bytes", path.display()),
        )
    };
    if metadata.len() > limit {
        return Err(over());
    }
    let mut reader = file.take(limit + 1);
    let mut bytes = Vec::new();
    let mut chunk = [0u8; READ_CHUNK];
    loop {
        let read = reader
            .read(&mut chunk)
            .map_err(|error| refuse(unreadable, format!("{}:{error}", path.display())))?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        read_hook(ReadPhase::AfterChunk, path);
    }
    if bytes.len() as u64 > limit {
        return Err(over());
    }
    Ok(bytes)
}

/// The SHA-256 of an opened regular file, charging `limit` when given.
fn hash_file(
    mut file: fs::File,
    path: &Path,
    code: ErrorCode,
    limit: Option<&mut u64>,
) -> Result<[u8; 32], SourceContextError> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut budget = limit;
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| refuse(code, format!("{}:{error}", path.display())))?;
        if read == 0 {
            break;
        }
        if let Some(remaining) = budget.as_deref_mut() {
            *remaining = remaining
                .checked_sub(read as u64)
                .ok_or_else(|| refuse(code, "view exceeds its byte bound"))?;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher.finalize().into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `sha256:<hex>` of the executable at `path`.
pub fn executable_digest(path: &Path) -> Result<String, SourceContextError> {
    Ok(format!(
        "sha256:{}",
        hex(&{
            // Followed: the executable may be reached through a symlink; its
            // bytes are what is bound.
            let (file, _) = open_regular(path, true, ErrorCode::CompileInputMismatch)?;
            hash_file(file, path, ErrorCode::CompileInputMismatch, None)?
        })
    ))
}

/// Digest and fstat of the same executable, opened without following links
/// in any path component. The issuer compares this identity to its checkout.
pub fn checkout_executable_digest(
    path: &Path,
) -> Result<(String, fs::Metadata), SourceContextError> {
    let code = ErrorCode::CompileInputMismatch;
    let (file, metadata) = open_regular(path, false, code)?;
    let mut remaining = metadata.len();
    let digest = hash_file(file, path, code, Some(&mut remaining))?;
    if remaining != 0 {
        return Err(refuse(
            code,
            format!("{} shrank while hashing", path.display()),
        ));
    }
    Ok((format!("sha256:{}", hex(&digest)), metadata))
}

struct Walk {
    hasher: Sha256,
    entries: u64,
    bytes: u64,
}

fn update_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

#[cfg(unix)]
fn executable_bit(metadata: &fs::Metadata) -> u8 {
    use std::os::unix::fs::PermissionsExt;
    u8::from(metadata.permissions().mode() & 0o111 != 0)
}
#[cfg(not(unix))]
fn executable_bit(_: &fs::Metadata) -> u8 {
    0
}

fn walk(
    dir: &Path,
    relative: &Path,
    depth: usize,
    state: &mut Walk,
) -> Result<(), SourceContextError> {
    let unreadable = |why: String| refuse(ErrorCode::ViewUnreadable, why);
    if depth > MAX_VIEW_DEPTH {
        return Err(unreadable(format!(
            "{}:deeper than {MAX_VIEW_DEPTH}",
            dir.display()
        )));
    }
    let mut names: Vec<OsString> = Vec::new();
    for entry in
        fs::read_dir(dir).map_err(|error| unreadable(format!("{}:{error}", dir.display())))?
    {
        names.push(
            entry
                .map_err(|error| unreadable(format!("{}:{error}", dir.display())))?
                .file_name(),
        );
    }
    names.sort_by(|a, b| a.as_encoded_bytes().cmp(b.as_encoded_bytes()));
    for name in names {
        if depth == 0
            && VIEW_EXCLUDED_TOP_LEVEL
                .iter()
                .any(|excluded| name.as_os_str() == OsStr::new(excluded))
        {
            continue;
        }
        state.entries += 1;
        if state.entries > MAX_VIEW_ENTRIES {
            return Err(unreadable(format!("more than {MAX_VIEW_ENTRIES} entries")));
        }
        let path = dir.join(&name);
        let child = relative.join(&name);
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| unreadable(format!("{}:{error}", path.display())))?;
        let kind = metadata.file_type();
        let name_bytes = child.as_os_str().as_encoded_bytes();
        if kind.is_dir() {
            state.hasher.update(b"d");
            update_bytes(&mut state.hasher, name_bytes);
            walk(&path, &child, depth + 1, state)?;
        } else if kind.is_file() {
            // Opened with no symlink in any component and checked through
            // the descriptor: an entry or a directory above it replaced by a
            // symlink, or a FIFO, after the listing is refused, and the mode
            // hashed is the one of the bytes hashed.
            let (file, opened) = open_regular(&path, false, ErrorCode::ViewUnreadable)?;
            let mut remaining = MAX_VIEW_BYTES - state.bytes;
            let content = hash_file(file, &path, ErrorCode::ViewUnreadable, Some(&mut remaining))?;
            state.bytes = MAX_VIEW_BYTES - remaining;
            state.hasher.update(b"f");
            update_bytes(&mut state.hasher, name_bytes);
            state.hasher.update([executable_bit(&opened)]);
            state.hasher.update(content);
        } else if kind.is_symlink() {
            // A view holds no symlink: what a link names is outside what the
            // digest can bind (#239 K3-2 §7b).
            return Err(unreadable(format!(
                "{}:a symlink in a source view",
                path.display()
            )));
        } else {
            return Err(unreadable(format!(
                "{}:not a file or directory",
                path.display()
            )));
        }
    }
    Ok(())
}

/// The `kagiroi.source_view.tree.v1` digest of the tree at `root`: every
/// entry below it in byte order of names (top-level
/// [`VIEW_EXCLUDED_TOP_LEVEL`] skipped), as kind, relative path and, for a
/// file, its executable bit and content digest. A symlink, a special file or
/// a tree over the bounds is refused. The files are hashed one after another:
/// the digest is what this walk saw, not an atomic snapshot.
pub fn view_digest(root: &Path) -> Result<String, SourceContextError> {
    let mut state = Walk {
        hasher: Sha256::new(),
        entries: 0,
        bytes: 0,
    };
    update_bytes(&mut state.hasher, ViewKind::Tree.as_str().as_bytes());
    walk(root, Path::new(""), 0, &mut state)?;
    Ok(format!("sha256:{}", hex(&state.hasher.finalize())))
}

/// The view an issuer declares: walked now (`tree.v1`) or attested by the
/// issuer with a digest it computed itself.
#[derive(Clone, Copy, Debug)]
pub enum ViewRequest<'a> {
    Walk,
    Attested { kind: ViewKind, digest: &'a str },
}

/// What a descriptor or launch grant declares beyond what is observed from
/// the root.
pub struct ContextRequest<'a> {
    pub role: SourceRole,
    pub root: &'a Path,
    pub view: ViewRequest<'a>,
    pub attempt_id: &'a str,
    pub attempt_nonce: &'a str,
    pub read: &'a [&'a str],
    pub write: &'a [&'a str],
    pub write_external: &'a [&'a Path],
}

/// The fields of a descriptor and a launch grant for `request`, observing
/// the root's identity (and walking it for [`ViewRequest::Walk`]) now.
fn shared_fields(
    request: &ContextRequest<'_>,
) -> Result<serde_json::Map<String, Value>, SourceContextError> {
    let root = canonical_root(request.root)?;
    let (kind, digest) = match request.view {
        ViewRequest::Walk => (ViewKind::Tree, view_digest(&root)?),
        ViewRequest::Attested { kind, digest } if kind != ViewKind::Tree => {
            (kind, digest.to_string())
        }
        ViewRequest::Attested { .. } => {
            return Err(refuse(
                ErrorCode::DescriptorInvalid,
                "a tree.v1 view is walked, not attested",
            ));
        }
    };
    if !kind.allowed_for(request.role) || !kind.digest_ok(&digest) {
        return Err(refuse(
            ErrorCode::DescriptorInvalid,
            format!(
                "view {} {digest:?} is not issued for a {}",
                kind.as_str(),
                request.role.as_str()
            ),
        ));
    }
    let value = json!({
        "role": request.role.as_str(),
        "root": root,
        "root_identity": RootIdentity::observe(&root)?.to_json(),
        "view": {"kind": kind.as_str(), "digest": digest},
        "attempt": {"id": request.attempt_id, "nonce": request.attempt_nonce},
        "access": {
            "read": request.read,
            "write": request.write,
            "write_external": request.write_external,
        },
    });
    match value {
        Value::Object(map) => Ok(map),
        _ => unreachable!("a JSON object literal"),
    }
}

/// A `kagiroi.source_context.v1` descriptor for `request` and the executable
/// with digest `executable_sha256`. The issuer (the broker or cycle in
/// K3-2b/c, a test harness here) seals it with [`launch::seal`]; a consumer
/// only verifies it.
pub fn descriptor(
    request: &ContextRequest<'_>,
    executable_sha256: &str,
) -> Result<Value, SourceContextError> {
    let mut fields = shared_fields(request)?;
    fields.insert("schema".into(), json!(SCHEMA));
    fields.insert(
        "compile_inputs".into(),
        json!({"executable_sha256": executable_sha256}),
    );
    Ok(Value::Object(fields))
}

/// A `kagiroi.source_context.launch_grant.v1` for `request`: a descriptor
/// without the executable digest, which [`launch::LaunchGrant::descriptor_for`]
/// adds when the executable is known.
pub fn launch_grant(request: &ContextRequest<'_>) -> Result<Value, SourceContextError> {
    let mut fields = shared_fields(request)?;
    fields.insert("schema".into(), json!(GRANT_SCHEMA));
    Ok(Value::Object(fields))
}

/// The checks open, read and seal through the platform interfaces measured on
/// macOS and Linux; the tests run there.
#[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "linux")))]
#[path = "source_context_tests.rs"]
mod tests;

/// Elsewhere every path read, handoff and seal refuses with the fixed code
/// `source_context_platform_unverified`, instead of opening without the
/// protections. K3-1 resolved a context here through path reads; from K3-2a
/// on that is refused until the platform is measured.
#[cfg(all(
    test,
    not(any(target_os = "macos", target_os = "ios", target_os = "linux"))
))]
mod unsupported_platform_tests {
    use super::*;

    #[test]
    fn reads_handoffs_and_seals_refuse_on_this_platform() {
        let unverified = |error: SourceContextError| {
            assert_eq!(error.code(), ErrorCode::PlatformUnverified, "{error}");
            assert_eq!(error.code().as_str(), "source_context_platform_unverified");
        };
        let base = std::env::temp_dir().join(format!("kagiroi-unverified-{}", std::process::id()));
        let root = base.join("root");
        fs::create_dir_all(root.join("xtask")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(root.join("xtask/Cargo.toml"), "name = \"xtask\"\n").unwrap();
        let root = fs::canonicalize(root).unwrap();
        unverified(
            open_regular(
                &root.join("Cargo.toml"),
                false,
                ErrorCode::CheckoutUnreadable,
            )
            .unwrap_err(),
        );
        unverified(resolve_legacy_start_directory(&root).unwrap_err());
        unverified(inherited_file(DESCRIPTOR_FD, "descriptor").unwrap_err());
        let private = base.join("private");
        fs::create_dir_all(&private).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let private = fs::canonicalize(private).unwrap();
        unverified(launch::seal(&json!({"schema": SCHEMA}), &private).unwrap_err());
        let _ = fs::remove_dir_all(&base);
    }
}
