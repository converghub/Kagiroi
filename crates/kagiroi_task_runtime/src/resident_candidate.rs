//! The candidate of an external resident Task (#447): the Task's base commit
//! and a manifest of the paths changed from it, both kept as the Task's
//! artifacts. There is no persistent mutable copy: a read takes a file from
//! the manifest, else from the base commit through `git`; a run materializes
//! both into a private directory of its own (`super::run`).
//!
//! A write is saved in this order: its content as the content-addressed blob
//! `cand-blob-<sha256>`, its acceptance (which names the blob, never the
//! content), the manifest of the next revision `cand-r<revision>-<sha256>.json`
//! (named by its content), then its restore point, the write's
//! `resident_operation_finished` carrying that revision and manifest. Only
//! the restore point makes the revision the candidate (design 10.1: nothing
//! is "saved" from a log or a digest alone).

use super::*;
use crate::domain::{regular, rejected, write_new};
use crate::model::MAX_PROPOSAL_DIFF_BYTES;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const MANIFEST_SCHEMA: &str = "kagiroi.resident.candidate_manifest.v1";
/// Files a manifest may list.
pub const MAX_MANIFEST_FILES: usize = 512;
const BLOB_PREFIX: &str = "cand-blob-";
/// The largest artifact a Task keeps (`runner::save`'s bound).
const MAX_ARTIFACT_BYTES: u64 = 16 * 1024 * 1024;
/// How long one `git` read of the base commit may take.
const GIT_DEADLINE: Duration = Duration::from_secs(30);
/// The largest listing of the base commit read at once.
const MAX_LISTING_BYTES: u64 = 64 * 1024 * 1024;
/// How long a write waits for the open write before it to be saved or closed.
const WRITE_WAIT: Duration = Duration::from_secs(2);
/// What the candidate's blobs and manifests may take in one Task directory.
pub const MAX_CANDIDATE_BYTES: u64 = 256 * 1024 * 1024;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// The manifest of `revision` whose bytes have `sha256`. A name is one
/// content: a manifest is never replaced or removed, a write that never
/// committed leaves one no restore point names, and the restore point names
/// exactly the one it commits.
pub fn manifest_name(revision: u64, sha256: &str) -> String {
    format!("cand-r{revision}-{sha256}.json")
}

pub fn blob_name(sha256: &str) -> String {
    format!("{BLOB_PREFIX}{sha256}")
}

/// Whether `path` equals an entry of `scope` or lies below one.
pub fn within(path: &str, scope: &[String]) -> bool {
    scope.iter().any(|entry| {
        path == entry
            || path
                .strip_prefix(entry.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeV1 {
    Put,
    Delete,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileModeV1 {
    #[serde(rename = "100644")]
    Regular,
    #[serde(rename = "100755")]
    Executable,
}

impl FileModeV1 {
    fn of(mode: &str) -> Option<Self> {
        match mode {
            "100644" => Some(Self::Regular),
            "100755" => Some(Self::Executable),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Regular => "100644",
            Self::Executable => "100755",
        }
    }
}

/// One changed path: `put` with its content's digest, size, mode and blob, or
/// `delete` with nothing else.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManifestFileV1 {
    pub path: String,
    pub change: FileChangeV1,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<FileModeV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

impl ManifestFileV1 {
    fn put(path: &str, blob: &ArtifactRefV1, mode: FileModeV1) -> Self {
        Self {
            path: path.into(),
            change: FileChangeV1::Put,
            sha256: Some(blob.sha256.clone()),
            bytes: Some(blob.bytes),
            mode: Some(mode),
            blob: Some(blob.name.clone()),
        }
    }

    fn delete(path: &str) -> Self {
        Self {
            path: path.into(),
            change: FileChangeV1::Delete,
            sha256: None,
            bytes: None,
            mode: None,
            blob: None,
        }
    }

    /// The blob a put names, as an artifact reference.
    pub fn blob_ref(&self) -> Option<ArtifactRefV1> {
        Some(ArtifactRefV1 {
            name: self.blob.clone()?,
            sha256: self.sha256.clone()?,
            bytes: self.bytes?,
        })
    }

    fn well_formed(&self) -> bool {
        candidate_path_valid(&self.path)
            && match self.change {
                FileChangeV1::Put => {
                    self.mode.is_some()
                        && self.bytes.is_some()
                        && self.sha256.as_deref().is_some_and(sha256_hex)
                        && self.blob.as_deref() == self.sha256.as_deref().map(blob_name).as_deref()
                }
                FileChangeV1::Delete => {
                    self.sha256.is_none()
                        && self.bytes.is_none()
                        && self.mode.is_none()
                        && self.blob.is_none()
                }
            }
    }
}

/// `kagiroi.resident.candidate_manifest.v1`: every path the candidate at
/// `revision` changed from `base_commit`, sorted, at most 512, the content
/// put at most `MAX_PROPOSAL_DIFF_BYTES` in all.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CandidateManifestV1 {
    pub schema: String,
    pub task_id: String,
    pub base_commit: String,
    pub revision: u64,
    pub parent_revision: u64,
    pub files: Vec<ManifestFileV1>,
}

impl CandidateManifestV1 {
    /// The base itself, before any write: revision 0, nothing changed.
    fn base(task: &TaskSnapshotV1) -> Self {
        Self {
            schema: MANIFEST_SCHEMA.into(),
            task_id: task.task_id.clone(),
            base_commit: task.request.source.commit.clone(),
            revision: 0,
            parent_revision: 0,
            files: Vec::new(),
        }
    }

    pub fn entry(&self, path: &str) -> Option<&ManifestFileV1> {
        self.files
            .binary_search_by(|file| file.path.as_str().cmp(path))
            .ok()
            .map(|index| &self.files[index])
    }

    fn put_bytes(&self) -> u64 {
        self.files
            .iter()
            .filter_map(|file| file.bytes)
            .fold(0u64, u64::saturating_add)
    }

    fn well_formed(&self, task: &TaskSnapshotV1) -> bool {
        let mut aliases = crate::patch::CaseAliasGuard::default();
        self.schema == MANIFEST_SCHEMA
            && self.task_id == task.task_id
            && self.base_commit == task.request.source.commit
            && self.revision >= 1
            && self.parent_revision.checked_add(1) == Some(self.revision)
            && self.files.len() <= MAX_MANIFEST_FILES
            && self
                .files
                .windows(2)
                .all(|pair| pair[0].path < pair[1].path)
            && self.files.iter().all(ManifestFileV1::well_formed)
            && self.files.iter().all(|file| aliases.admit(&file.path))
            && self.put_bytes() <= MAX_PROPOSAL_DIFF_BYTES as u64
    }

    fn bytes(&self) -> Result<Vec<u8>, TaskError> {
        serde_json::to_vec(self).map_err(|error| rejected(error.to_string()))
    }

    /// The blobs its puts name.
    pub fn blobs(&self) -> Vec<ArtifactRefV1> {
        self.files
            .iter()
            .filter_map(ManifestFileV1::blob_ref)
            .collect()
    }
}

fn corrupt(reason: &str) -> TaskError {
    TaskError::Corrupt(format!("resident_candidate_{reason}"))
}

/// The restore point of the candidate's current revision: the manifest the
/// write that saved it recorded. None at revision 0 (the base).
pub(crate) fn current_manifest_ref(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
) -> Option<ArtifactRefV1> {
    if state.workspace_revision == 0 {
        return None;
    }
    task.events
        .iter()
        .rev()
        .find_map(|envelope| match &envelope.payload {
            TaskEventV1::ResidentOperationFinished(finished) => match &finished.result {
                OperationResultV1::Saved { revision, manifest }
                    if *revision == state.workspace_revision =>
                {
                    Some(manifest.clone())
                }
                _ => None,
            },
            _ => None,
        })
}

/// Reads a manifest strictly: duplicate keys, unknown fields, a form other
/// than its own serialization or a manifest of another Task, base or
/// revision are refused.
fn parse_manifest(
    bytes: &[u8],
    task: &TaskSnapshotV1,
    revision: u64,
) -> Result<CandidateManifestV1, TaskError> {
    let value = strict_json(bytes, MAX_ARTIFACT_BYTES as usize)
        .map_err(|()| corrupt("manifest_unreadable"))?;
    let manifest =
        CandidateManifestV1::deserialize(&value).map_err(|_| corrupt("manifest_unreadable"))?;
    if !manifest.well_formed(task)
        || manifest.revision != revision
        || manifest.bytes()?.as_slice() != bytes
    {
        return Err(corrupt("manifest_invalid"));
    }
    Ok(manifest)
}

/// The candidate's manifest at its current revision, read through the
/// verified artifact reader (the base's own at revision 0).
/// The manifest a fix names: its revision and digest (#452: a verification
/// run again in a later generation applies exactly the fixed candidate).
pub(crate) fn load_fixed_manifest(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    revision: u64,
    sha256: &str,
) -> Result<CandidateManifestV1, TaskError> {
    let bytes =
        crate::runner::read_artifact_for_snapshot(store, task, &manifest_name(revision, sha256))?;
    parse_manifest(&bytes, task, revision)
}

pub(crate) fn load_manifest(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
) -> Result<CandidateManifestV1, TaskError> {
    let Some(item) = current_manifest_ref(task, state) else {
        if state.workspace_revision == 0 {
            return Ok(CandidateManifestV1::base(task));
        }
        return Err(corrupt("restore_point_missing"));
    };
    if state.candidate_head.as_deref() != Some(item.sha256.as_str()) {
        return Err(corrupt("restore_point_mismatch"));
    }
    let bytes = crate::runner::read_artifact_for_snapshot(store, task, &item.name)?;
    parse_manifest(&bytes, task, state.workspace_revision)
}

/// Host-only recovery uses the same verified manifest and actual blob bytes.
pub(super) fn checkpoint_bundle(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
) -> Result<Vec<u8>, ResidentError> {
    let TaskWorkV1::ExternalResident { read_scope, .. } = &task.request.work else {
        return Err(fail(Code::NotFoundOrForbidden));
    };
    let manifest = load_manifest(store, task, state).map_err(read_error)?;
    if !manifest
        .files
        .iter()
        .all(|file| within(&file.path, read_scope))
    {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    let metadata = manifest.bytes().map_err(read_error)?;
    let total = 4 + metadata.len() as u64 + manifest.put_bytes();
    if total > MAX_PROPOSAL_DIFF_BYTES as u64 {
        return Err(fail(Code::BudgetExhausted));
    }
    let mut bundle = Vec::with_capacity(total as usize);
    bundle.extend_from_slice(&(metadata.len() as u32).to_be_bytes());
    bundle.extend_from_slice(&metadata);
    for blob in manifest.blobs() {
        let contents = crate::runner::read_artifact_for_snapshot(store, task, &blob.name)
            .map_err(read_error)?;
        if contents.len() as u64 != blob.bytes || sha256(&contents) != blob.sha256 {
            return Err(fail(Code::PersistenceFailed));
        }
        bundle.extend_from_slice(&contents);
    }
    Ok(bundle)
}

// ---- Publishing artifacts whole.

#[cfg(test)]
thread_local! {
    /// A test hook: the next publication of this kind (`blob` or
    /// `manifest`) on this thread fails as a full disk would (A17).
    static FAIL_PUBLISH: std::cell::Cell<Option<&'static str>> =
        const { std::cell::Cell::new(None) };
    /// A test hook run between a write's manifest and its restore point;
    /// `true` stops the write there, as if its process ended (A10).
    static BEFORE_RESTORE_POINT: std::cell::RefCell<Option<Box<dyn FnOnce() -> bool>>> =
        const { std::cell::RefCell::new(None) };
    /// A test hook run between the read of the record a write is saved on
    /// and the publication of its manifest.
    static BEFORE_MANIFEST_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
    /// A test hook: what the candidate's artifacts may take in all on this
    /// thread, instead of [`MAX_CANDIDATE_BYTES`] (A17).
    static CANDIDATE_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn candidate_budget(bytes: Option<u64>) {
    CANDIDATE_BUDGET.with(|slot| slot.set(bytes));
}

/// What the candidate's artifacts may take in all.
fn max_candidate_bytes() -> u64 {
    #[cfg(test)]
    if let Some(bytes) = CANDIDATE_BUDGET.with(std::cell::Cell::get) {
        return bytes;
    }
    MAX_CANDIDATE_BYTES
}

#[cfg(test)]
pub(crate) fn before_manifest_publish(hook: impl FnOnce() + 'static) {
    BEFORE_MANIFEST_PUBLISH.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
pub(crate) fn fail_next_publish(kind: &'static str) {
    FAIL_PUBLISH.with(|slot| slot.set(Some(kind)));
}

#[cfg(test)]
pub(crate) fn before_restore_point(hook: impl FnOnce() -> bool + 'static) {
    BEFORE_RESTORE_POINT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

enum Published {
    /// Written now.
    New,
    /// The name held exactly these bytes already.
    Existing,
    /// The name holds other bytes; nothing was changed.
    Different,
}

/// Publishes `bytes` as `name` in `dir` whole: written and synced under a
/// private name, then moved to `name` in one step that never replaces an
/// existing file ([`place_exclusively`]). The temporary name is removed
/// either way.
fn publish(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    kind: &'static str,
) -> Result<Published, TaskError> {
    #[cfg(test)]
    if FAIL_PUBLISH.with(|slot| slot.get()) == Some(kind) {
        FAIL_PUBLISH.with(|slot| slot.set(None));
        return Err(rejected("No space left on device (os error 28)"));
    }
    #[cfg(not(test))]
    let _ = kind;
    if bytes.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err(rejected("artifact_size_exceeded"));
    }
    let temp = dir.join(format!(
        ".{name}.tmp-{}-{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::SeqCst)
    ));
    write_new(&temp, bytes)?;
    let target = dir.join(name);
    let placed = place_exclusively(&temp, &target);
    if placed.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    std::fs::File::open(dir)
        .and_then(|directory| crate::durable::sync(&directory))
        .map_err(|error| rejected(error.to_string()))?;
    match placed {
        Ok(()) => Ok(Published::New),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if regular(&target, MAX_ARTIFACT_BYTES)? == bytes {
                Ok(Published::Existing)
            } else {
                Ok(Published::Different)
            }
        }
        Err(error) => Err(rejected(error.to_string())),
    }
}

/// Moves `from` to `to` only when nothing is at `to`, in one step: the file
/// never has two names (macOS `renamex_np` with `RENAME_EXCL`).
#[cfg(target_os = "macos")]
fn place_exclusively(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated paths that live through the call.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Elsewhere a link, then the temporary name removed; a stop between them
/// leaves a second name that restart recovery removes
/// ([`remove_publication_leftovers`]).
#[cfg(not(target_os = "macos"))]
fn place_exclusively(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

/// Whether `name` is a temporary name [`publish`] writes under.
fn publication_temporary(name: &str) -> bool {
    name.starts_with(".cand-") && name.contains(".tmp-")
}

/// Removes what a publication stopped half way leaves in a Task directory:
/// its temporary files. Only restart recovery calls it, when no write runs.
pub(crate) fn remove_publication_leftovers(dir: &Path) -> Result<(), TaskError> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(publication_temporary) && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Saves `bytes` as the blob `cand-blob-<sha256>`. A blob of that name that
/// exists already must hold exactly these bytes; it is never overwritten.
pub(crate) fn save_blob(dir: &Path, bytes: &[u8]) -> Result<ArtifactRefV1, TaskError> {
    let digest = sha256(bytes);
    let item = ArtifactRefV1 {
        name: blob_name(&digest),
        sha256: digest,
        bytes: bytes.len() as u64,
    };
    match publish(dir, &item.name, bytes, "blob")? {
        Published::New | Published::Existing => Ok(item),
        Published::Different => Err(rejected("candidate_blob_differs")),
    }
}

/// Whether the blob `item` names is in `dir`, whole.
fn blob_present(dir: &Path, item: &ArtifactRefV1) -> bool {
    regular(&dir.join(&item.name), MAX_ARTIFACT_BYTES)
        .is_ok_and(|bytes| bytes.len() as u64 == item.bytes && sha256(&bytes) == item.sha256)
}

// ---- The base commit, through git.

/// One entry of the base commit's tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BaseEntry {
    pub path: String,
    pub mode: String,
    pub kind: String,
    pub oid: String,
    pub size: Option<u64>,
}

impl BaseEntry {
    /// A regular file: a blob of mode 100644 or 100755.
    pub fn regular_mode(&self) -> Option<FileModeV1> {
        (self.kind == "blob")
            .then(|| FileModeV1::of(&self.mode))
            .flatten()
    }
}

/// `git <args>` in the source repository, with the runtime's clean
/// environment and pathspecs taken literally. Reads only.
fn git_read(source: &Path, args: &[&str], cap: u64) -> Result<Vec<u8>, TaskError> {
    let mut all = vec!["--literal-pathspecs"];
    all.extend_from_slice(args);
    let command = crate::domain::git_command(source, &all);
    let receipt = crate::domain::execute(
        command,
        Instant::now() + GIT_DEADLINE,
        cap,
        || false,
        "host-trusted-git-diagnostic",
    )?;
    if receipt.exit_code != Some(0) || receipt.outcome != "exited" {
        return Err(rejected("resident_base_git_failed"));
    }
    Ok(receipt.stdout)
}

const ENTRY_FORMAT: &str =
    "--format=%(objectmode) %(objecttype) %(objectname) %(objectsize)%x09%(path)";

fn parse_entries(output: &[u8]) -> Result<Vec<BaseEntry>, TaskError> {
    let invalid = || rejected("resident_base_listing_unreadable");
    let mut entries = Vec::new();
    for record in output.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        let text = std::str::from_utf8(record).map_err(|_| invalid())?;
        let (meta, path) = text.split_once('\t').ok_or_else(invalid)?;
        let mut fields = meta.split(' ');
        let (Some(mode), Some(kind), Some(oid), Some(size), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(invalid());
        };
        entries.push(BaseEntry {
            path: path.into(),
            mode: mode.into(),
            kind: kind.into(),
            oid: oid.into(),
            size: size.parse().ok(),
        });
    }
    Ok(entries)
}

/// The base commit's entry at `path`, if any (a tree for a directory).
pub(crate) fn base_entry(
    task: &TaskSnapshotV1,
    path: &str,
) -> Result<Option<BaseEntry>, TaskError> {
    let source = Path::new(&task.request.source.repository);
    let output = git_read(
        source,
        &[
            "ls-tree",
            "-z",
            "--full-tree",
            ENTRY_FORMAT,
            &task.request.source.commit,
            "--",
            path,
        ],
        1 << 20,
    )?;
    Ok(parse_entries(&output)?
        .into_iter()
        .find(|entry| entry.path == path))
}

/// Every file the base commit has under `pathspecs` (all of it when empty),
/// whatever its kind.
pub(crate) fn base_listing(
    task: &TaskSnapshotV1,
    pathspecs: &[String],
) -> Result<Vec<BaseEntry>, TaskError> {
    let source = Path::new(&task.request.source.repository);
    let mut args = vec![
        "ls-tree",
        "-r",
        "-z",
        "--full-tree",
        ENTRY_FORMAT,
        task.request.source.commit.as_str(),
        "--",
    ];
    args.extend(pathspecs.iter().map(String::as_str));
    parse_entries(&git_read(source, &args, MAX_LISTING_BYTES)?)
}

/// The bytes of a regular file of the base commit.
fn base_blob(task: &TaskSnapshotV1, entry: &BaseEntry) -> Result<Vec<u8>, TaskError> {
    if entry.regular_mode().is_none() {
        return Err(rejected("resident_base_not_regular"));
    }
    if entry.size.is_none_or(|size| size > MAX_ARTIFACT_BYTES) {
        return Err(rejected("resident_base_file_too_large"));
    }
    let source = Path::new(&task.request.source.repository);
    let bytes = git_read(
        source,
        &["cat-file", "blob", &entry.oid],
        MAX_ARTIFACT_BYTES + 1,
    )?;
    if Some(bytes.len() as u64) != entry.size {
        return Err(rejected("resident_base_blob_size_mismatch"));
    }
    Ok(bytes)
}

// ---- read.

/// Where a file of the candidate comes from.
enum CandidateFile {
    Base(BaseEntry),
    Changed(ManifestFileV1),
}

fn read_error(error: TaskError) -> ResidentError {
    match error {
        TaskError::Busy => fail(Code::ResourcesBusy),
        TaskError::NotFound => fail(Code::NotFoundOrForbidden),
        _ => fail(Code::PersistenceFailed),
    }
}

fn base64url(bytes: &[u8]) -> String {
    crate::presence::base64url_encode(bytes)
}

/// `bytes[offset..]`, at most `max` of it, as UTF-8 text when it is, else
/// base64url; with what is left.
fn slice_answer(bytes: &[u8], offset: u64, max: u32) -> Value {
    let total = bytes.len() as u64;
    let start = offset.min(total) as usize;
    let end = (start as u64).saturating_add(u64::from(max)).min(total) as usize;
    let slice = &bytes[start..end];
    let (encoding, content) = match std::str::from_utf8(slice) {
        Ok(text) => ("utf8", Value::from(text)),
        Err(_) => ("base64url", Value::from(base64url(slice))),
    };
    let truncated = (end as u64) < total;
    json!({
        "total_bytes": total, "offset": start, "returned_bytes": slice.len(),
        "encoding": encoding, "content": content, "truncated": truncated,
        "next_offset": truncated.then_some(end),
    })
}

/// An artifact the resident may read: what its own operations produced, and
/// the candidate's saved manifests and blobs (the candidate is the Task's).
fn readable_artifact(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    subject_id: &str,
    name: &str,
) -> Option<ArtifactRefV1> {
    // The owner-run verification is not a resident operation. Share only
    // its selected report through read, never for a write's content.
    artifact_of(task, state, subject_id, name, true).or_else(|| {
        state
            .fixed
            .iter()
            .filter_map(|f| f.failure_report.as_ref())
            .find(|item| item.name == name)
            .cloned()
    })
}

/// An artifact `subject_id`'s own finished operations produced, or with
/// `shared` also one the candidate's restore points name.
fn artifact_of(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    subject_id: &str,
    name: &str,
    shared: bool,
) -> Option<ArtifactRefV1> {
    state
        .operations
        .iter()
        .filter_map(|entry| {
            let finished = match event_at(task, entry.finished_sequence?)? {
                TaskEventV1::ResidentOperationFinished(finished)
                    if finished.operation_id == entry.operation_id =>
                {
                    finished
                }
                _ => return None,
            };
            // The candidate, its verifications and its handoff records are
            // the Task's, for everyone taking part.
            let candidate = shared
                && matches!(
                    finished.result,
                    OperationResultV1::Saved { .. }
                        | OperationResultV1::Validated { .. }
                        | OperationResultV1::HandedOff { .. }
                );
            (entry.subject_id == subject_id || candidate).then_some(finished)
        })
        .find_map(|finished| finished.result_refs.iter().find(|item| item.name == name))
        .cloned()
}

/// `read` (6.1): a file of the base commit or of the saved candidate, a
/// listing of either, or an artifact the resident may see. A path outside
/// the Task's `read_scope` is `not_found_or_forbidden`, as is anything for
/// a subject that does not take part. Without a path or `list`, the answer
/// is the read scope and how to read on.
pub(crate) fn read(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    input: &ReadInputV1,
    now_unix_ms: u64,
) -> Result<Value, ResidentError> {
    OperationInputV1::Read(input.clone()).validate()?;
    let (task, state) = load_resident_task(store, task_id)?;
    permitted(&state, principal, OperationKindV1::Read, now_unix_ms)?;
    let TaskWorkV1::ExternalResident { read_scope, .. } = &task.request.work else {
        return Err(fail(Code::NotFoundOrForbidden));
    };
    let mut answer = json!({
        "workspace": input.workspace, "location": LOCATION, "scope": SCOPE,
        "base_commit": task.request.source.commit,
        "workspace_revision": state.workspace_revision,
        "candidate_head": state.candidate_head,
    });
    if input.workspace == ReadWorkspaceV1::Artifact {
        let name = input.artifact.as_deref().unwrap_or_default();
        let item = readable_artifact(&task, &state, principal.subject_id(), name)
            .ok_or_else(|| fail(Code::NotFoundOrForbidden))?;
        let bytes = crate::runner::read_artifact_for_snapshot(store, &task, &item.name)
            .map_err(read_error)?;
        answer["artifact"] = json!(item);
        merge(
            &mut answer,
            slice_answer(&bytes, input.offset, input.max_bytes),
        );
        return Ok(answer);
    }
    let candidate = input.workspace == ReadWorkspaceV1::Candidate;
    let manifest = if candidate {
        load_manifest(store, &task, &state).map_err(read_error)?
    } else {
        CandidateManifestV1::base(&task)
    };
    if input.list {
        let under = input.path.as_deref();
        if under.is_some_and(|path| !within(path, read_scope)) {
            return Err(fail(Code::NotFoundOrForbidden));
        }
        merge(
            &mut answer,
            listing(&task, &manifest, read_scope, under, input).map_err(read_error)?,
        );
        return Ok(answer);
    }
    let Some(path) = input.path.as_deref() else {
        answer["read_scope"] = json!(read_scope);
        answer["how"] = json!(
            "list: true lists the files of read_scope with their source; path reads one file from offset, at most max_bytes (<= 262144)"
        );
        return Ok(answer);
    };
    if !within(path, read_scope) {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    let file = match manifest.entry(path) {
        Some(changed) if changed.change == FileChangeV1::Put => {
            CandidateFile::Changed(changed.clone())
        }
        Some(_) => return Err(fail(Code::NotFoundOrForbidden)),
        None => match base_entry(&task, path).map_err(read_error)? {
            Some(entry) if entry.regular_mode().is_some() => CandidateFile::Base(entry),
            // A directory, a link or a submodule is not a file to read.
            Some(_) => return Err(fail(Code::InvalidInput)),
            None => return Err(fail(Code::NotFoundOrForbidden)),
        },
    };
    let (source, mode, bytes) = match file {
        CandidateFile::Base(entry) => (
            "base",
            entry.regular_mode().map(FileModeV1::as_str),
            base_blob(&task, &entry).map_err(read_error)?,
        ),
        CandidateFile::Changed(changed) => {
            let item = changed
                .blob_ref()
                .ok_or_else(|| fail(Code::PersistenceFailed))?;
            (
                "candidate",
                changed.mode.map(FileModeV1::as_str),
                crate::runner::read_artifact_for_snapshot(store, &task, &item.name)
                    .map_err(read_error)?,
            )
        }
    };
    answer["path"] = json!(path);
    answer["source"] = json!(source);
    answer["mode"] = json!(mode);
    merge(
        &mut answer,
        slice_answer(&bytes, input.offset, input.max_bytes),
    );
    Ok(answer)
}

fn merge(answer: &mut Value, more: Value) {
    if let (Some(answer), Value::Object(more)) = (answer.as_object_mut(), more) {
        answer.extend(more);
    }
}

/// The files of `read_scope` (under `under` when given) with their source
/// (`base`, `candidate`, or `deleted` for a base file the candidate removed),
/// from entry `offset`, as many as fit in `max_bytes` of answer.
fn listing(
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    read_scope: &[String],
    under: Option<&str>,
    input: &ReadInputV1,
) -> Result<Value, TaskError> {
    let pathspecs: Vec<String> = match under {
        Some(path) => vec![path.to_string()],
        None => read_scope.to_vec(),
    };
    let mut files: BTreeMap<String, Value> = BTreeMap::new();
    for entry in base_listing(task, &pathspecs)? {
        if !within(&entry.path, read_scope) {
            continue;
        }
        let kind = match entry.regular_mode() {
            Some(mode) => json!({"source": "base", "mode": mode, "bytes": entry.size}),
            None => json!({"source": "base", "mode": entry.mode, "kind": "not_a_regular_file"}),
        };
        files.insert(entry.path.clone(), kind);
    }
    for changed in &manifest.files {
        if !within(&changed.path, read_scope)
            || under.is_some_and(|path| !within(&changed.path, &[path.to_string()]))
        {
            continue;
        }
        let value = match changed.change {
            FileChangeV1::Put => {
                json!({"source": "candidate", "mode": changed.mode, "bytes": changed.bytes})
            }
            FileChangeV1::Delete => json!({"source": "deleted"}),
        };
        files.insert(changed.path.clone(), value);
    }
    let total = files.len();
    let start = usize::try_from(input.offset)
        .unwrap_or(usize::MAX)
        .min(total);
    let mut entries = Vec::new();
    let mut used = 0usize;
    let mut next = start;
    for (path, mut value) in files.into_iter().skip(start) {
        value["path"] = json!(path);
        let size = value.to_string().len() + 1;
        if used + size > input.max_bytes as usize && !entries.is_empty() {
            break;
        }
        used += size;
        entries.push(value);
        next += 1;
    }
    let truncated = next < total;
    Ok(json!({
        "list": true, "total_entries": total, "offset": start, "entries": entries,
        "truncated": truncated, "next_offset": truncated.then_some(next),
    }))
}

// ---- write.

/// What one write does to the candidate, as its acceptance records it.
enum Change {
    Put(ArtifactRefV1),
    Delete,
}

fn change_of(input: &WriteInputV1) -> Option<Change> {
    match (&input.content_blob, &input.content_artifact, input.delete) {
        (Some(blob), None, None) => Some(Change::Put(blob.clone())),
        // The artifact's bytes are copied into the blob of their digest.
        (None, Some(artifact), None) => Some(Change::Put(ArtifactRefV1 {
            name: blob_name(&artifact.sha256),
            sha256: artifact.sha256.clone(),
            bytes: artifact.bytes,
        })),
        (None, None, Some(true)) => Some(Change::Delete),
        _ => None,
    }
}

/// The manifest after `change` to `path` on `manifest`, or why the change
/// does not apply. A put keeps the mode the path has (100644 for a new
/// file); a delete of a file only the candidate has removes its entry.
fn apply_change(
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    path: &str,
    change: &Change,
) -> Result<Result<CandidateManifestV1, ResidentErrorCode>, TaskError> {
    let base = base_entry(task, path)?;
    if base
        .as_ref()
        .is_some_and(|entry| entry.regular_mode().is_none())
    {
        // A directory, a link or a submodule is never written as a file.
        return Ok(Err(Code::InvalidInput));
    }
    let current = manifest.entry(path);
    let exists = match current {
        Some(changed) => changed.change == FileChangeV1::Put,
        None => base.is_some(),
    };
    let mut files: BTreeMap<String, ManifestFileV1> = manifest
        .files
        .iter()
        .map(|file| (file.path.clone(), file.clone()))
        .collect();
    match change {
        Change::Put(blob) => {
            if !exists && !new_path_fits(task, manifest, path)? {
                return Ok(Err(Code::InvalidInput));
            }
            let mode = current
                .and_then(|changed| changed.mode)
                .or_else(|| base.as_ref().and_then(BaseEntry::regular_mode))
                .unwrap_or(FileModeV1::Regular);
            files.insert(path.into(), ManifestFileV1::put(path, blob, mode));
        }
        Change::Delete => {
            if !exists {
                return Ok(Err(Code::NotFoundOrForbidden));
            }
            if base.is_some() {
                files.insert(path.into(), ManifestFileV1::delete(path));
            } else {
                files.remove(path);
            }
        }
    }
    let next = CandidateManifestV1 {
        schema: MANIFEST_SCHEMA.into(),
        task_id: task.task_id.clone(),
        base_commit: task.request.source.commit.clone(),
        revision: manifest.revision + 1,
        parent_revision: manifest.revision,
        files: files.into_values().collect(),
    };
    if next.files.len() > MAX_MANIFEST_FILES || next.put_bytes() > MAX_PROPOSAL_DIFF_BYTES as u64 {
        return Ok(Err(Code::BudgetExhausted));
    }
    if !next.well_formed(task) {
        return Ok(Err(Code::InvalidInput));
    }
    Ok(Ok(next))
}

/// A file new to the candidate fits where no file of the base or the
/// candidate is one of its directories, none lies below it, and no name
/// differs from one of its own only in case (the host's filesystem may not
/// tell them apart).
fn new_path_fits(
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    path: &str,
) -> Result<bool, TaskError> {
    let below = format!("{path}/");
    let ancestor =
        |other: &str| path.starts_with(other) && path.as_bytes().get(other.len()) == Some(&b'/');
    let mut aliases = crate::patch::CaseAliasGuard::default();
    for entry in base_listing(task, &[])? {
        let removed = manifest
            .entry(&entry.path)
            .is_some_and(|changed| changed.change == FileChangeV1::Delete);
        if removed {
            continue;
        }
        if ancestor(&entry.path) || entry.path.starts_with(&below) || !aliases.admit(&entry.path) {
            return Ok(false);
        }
    }
    for changed in manifest
        .files
        .iter()
        .filter(|changed| changed.change == FileChangeV1::Put)
    {
        if ancestor(&changed.path)
            || changed.path.starts_with(&below)
            || !aliases.admit(&changed.path)
        {
            return Ok(false);
        }
    }
    Ok(aliases.admit(path))
}

/// The content a write request puts, read and checked: its UTF-8 text, or an
/// artifact its own subject's operations produced, read through the verified
/// artifact reader.
fn request_content(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    principal: &ResidentPrincipal,
    input: &WriteInputV1,
) -> Result<Option<Vec<u8>>, ResidentError> {
    if let Some(text) = &input.content_utf8 {
        return Ok(Some(text.as_bytes().to_vec()));
    }
    let Some(artifact) = &input.content_artifact else {
        return Ok(None);
    };
    let own = artifact_of(task, state, principal.subject_id(), &artifact.name, false)
        .is_some_and(|item| &item == artifact);
    if !own {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    crate::runner::read_artifact_for_snapshot(store, task, &artifact.name)
        .map(Some)
        .map_err(read_error)
}

/// `write` (6.1), saved within its request. Before anything is recorded the
/// path must lie inside `path_scope` (else `not_found_or_forbidden`) and the
/// change must apply to the candidate; the content is saved as its blob.
/// Then the write is accepted (after any open write is saved or closed: one
/// write at a time, so of two writes at the same expected revision one
/// commits and the other is `stale_revision`, A08), the next manifest is
/// saved and the restore point recorded. A failure to save anything is
/// `persistence_failed` and never answered as saved (A17).
pub(crate) fn write(
    store: &FileTaskStore,
    task_id: &str,
    principal: &ResidentPrincipal,
    request: &OperationRequestV1,
    generation: &GenerationView,
    now_unix_ms: u64,
) -> Result<OperationReplyV1, ResidentError> {
    request.validate()?;
    let OperationInputV1::Write(input) = &request.input else {
        return Err(fail(Code::InvalidInput));
    };
    if request.task_id != task_id || input.content_blob.is_some() {
        return Err(fail(Code::InvalidInput));
    }
    let (task, state) = load_resident_task(store, task_id)?;
    permitted(&state, principal, OperationKindV1::Write, now_unix_ms)?;
    let TaskWorkV1::ExternalResident { path_scope, .. } = &task.request.work else {
        return Err(fail(Code::NotFoundOrForbidden));
    };
    if !within(&input.path, path_scope) {
        return Err(fail(Code::NotFoundOrForbidden));
    }
    // The content is read and digested before anything is saved: the
    // recorded input, and so the digest a resend is matched by, names its
    // blob.
    let content = request_content(store, &task, &state, principal, input)?;
    let mut recorded = request.clone();
    if let (Some(bytes), Some(_)) = (&content, &input.content_utf8)
        && let OperationInputV1::Write(write) = &mut recorded.input
    {
        let digest = sha256(bytes);
        write.content_utf8 = None;
        write.content_blob = Some(ArtifactRefV1 {
            name: blob_name(&digest),
            sha256: digest,
            bytes: bytes.len() as u64,
        });
    }
    let operation_id = operation_id_for(&op_key(
        principal.connection_id(),
        principal.subject_id(),
        task_id,
        &request.request_id,
    ));
    let dir = store.task_dir(task_id).map_err(read_error)?;
    match state.operation(&operation_id) {
        // The same request ID with another input saves nothing.
        Some(entry) if entry.input_sha256 != recorded.input_sha256() => {
            return Err(fail(Code::RequestConflict));
        }
        Some(_) => {}
        None => {
            // What would refuse the request is said before anything is
            // saved; an open write is waited for below.
            match check_new_request(&task, &state, principal, request, generation, now_unix_ms) {
                Err(error) if error.code != Code::ResourcesBusy => return Err(error),
                _ => {}
            }
            let manifest = load_manifest(store, &task, &state).map_err(read_error)?;
            let probe = match &recorded.input {
                OperationInputV1::Write(write) => change_of(write),
                _ => None,
            }
            .ok_or_else(|| fail(Code::InvalidInput))?;
            if let Err(code) =
                apply_change(&task, &manifest, &input.path, &probe).map_err(read_error)?
            {
                return Err(fail(code));
            }
            // What the candidate's artifacts may take in all, referenced or
            // not (those of writes that never committed are reclaimed on the
            // next restart).
            let adding = content.as_ref().map_or(0, |bytes| bytes.len() as u64);
            let used = candidate_bytes(&dir).map_err(read_error)?;
            if used.saturating_add(adding) > max_candidate_bytes() {
                return Err(fail(Code::BudgetExhausted));
            }
        }
    }
    // The content is saved first: the acceptance names its blob.
    if let Some(bytes) = &content {
        save_blob(&dir, bytes).map_err(ResidentError::from)?;
    }
    let waited_until = Instant::now() + WRITE_WAIT;
    let accepted = loop {
        match accept_operation(
            store,
            task_id,
            principal,
            &recorded,
            generation,
            now_unix_ms,
        ) {
            Ok(accepted) => break accepted,
            Err(error) if error.code == Code::ResourcesBusy && Instant::now() < waited_until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    };
    let new = matches!(accepted, AcceptOutcome::Accepted(_));
    let view = accepted.view().clone();
    let operation = if view.state.is_open() {
        save_write(store, task_id, &view.operation_id)?
    } else {
        view
    };
    Ok(OperationReplyV1::Recorded { new, operation })
}

/// The manifest an open write makes: the current one with the write's change
/// applied. `Err(code)` when the change no longer applies.
fn next_manifest(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Result<Result<(CandidateManifestV1, Option<ArtifactRefV1>), ResidentErrorCode>, TaskError> {
    let OperationInputV1::Write(input) = accepted_input(task, entry)? else {
        return Err(corrupt("write_input"));
    };
    let change = change_of(&input).ok_or_else(|| corrupt("write_input"))?;
    let manifest = load_manifest(store, task, state)?;
    let blob = match &change {
        Change::Put(blob) => Some(blob.clone()),
        Change::Delete => None,
    };
    Ok(apply_change(task, &manifest, &input.path, &change)?.map(|next| (next, blob)))
}

fn saved(
    entry: &OperationEntryV1,
    manifest: &CandidateManifestV1,
    item: ArtifactRefV1,
    blob: Option<ArtifactRefV1>,
) -> TaskEventV1 {
    let mut refs = vec![item.clone()];
    refs.extend(blob);
    TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
        operation_id: entry.operation_id.clone(),
        outcome: OperationOutcomeV1::Succeeded,
        effect: OperationEffectV1::Committed,
        reclaim: ReclaimV1::Done,
        result: OperationResultV1::Saved {
            revision: manifest.revision,
            manifest: item,
        },
        result_refs: refs,
    })
}

fn not_saved(entry: &OperationEntryV1, reason: &str) -> TaskEventV1 {
    finished(
        entry,
        OperationOutcomeV1::Failed,
        OperationEffectV1::None,
        ReclaimV1::Done,
        closed(reason),
    )
}

/// Saves an accepted write: the manifest of the next revision, published
/// whole under the name of its content, then the restore point naming it.
/// Nothing published is ever replaced or removed, so a write decided on a
/// record that moved meanwhile can at most leave a manifest no restore point
/// names. When the write cannot commit any more (its authority changed, the
/// Task is ending) it ends `failed` with nothing visible.
pub(crate) fn save_write(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
) -> Result<OperationViewV1, ResidentError> {
    let dir = store.task_dir(task_id).map_err(read_error)?;
    for _ in 0..ATTEMPTS {
        let (task, state) = load_resident_task(store, task_id)?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| fail(Code::PersistenceFailed))?;
        if !entry.state.is_open() {
            return Ok(operation_view(&task, entry));
        }
        let event = match next_manifest(store, &task, &state, entry).map_err(read_error)? {
            Err(_) => not_saved(entry, "write_not_applicable"),
            Ok((manifest, blob)) => {
                if blob.as_ref().is_some_and(|blob| !blob_present(&dir, blob)) {
                    return Err(fail(Code::PersistenceFailed));
                }
                let bytes = manifest.bytes().map_err(ResidentError::from)?;
                let digest = sha256(&bytes);
                let item = ArtifactRefV1 {
                    name: manifest_name(manifest.revision, &digest),
                    sha256: digest,
                    bytes: bytes.len() as u64,
                };
                if !restore_point_fits(
                    &task,
                    &state,
                    entry,
                    manifest.revision,
                    &item,
                    &[item.clone()],
                ) {
                    not_saved(entry, "write_authority_changed")
                } else {
                    #[cfg(test)]
                    if let Some(hook) =
                        BEFORE_MANIFEST_PUBLISH.with(|slot| slot.borrow_mut().take())
                    {
                        hook();
                    }
                    match publish(&dir, &item.name, &bytes, "manifest")
                        .map_err(ResidentError::from)?
                    {
                        Published::New | Published::Existing => {}
                        // Other bytes under the name of this content are not
                        // a manifest this code wrote: left as they are.
                        Published::Different => return Err(fail(Code::PersistenceFailed)),
                    }
                    #[cfg(test)]
                    if let Some(hook) = BEFORE_RESTORE_POINT.with(|slot| slot.borrow_mut().take())
                        && hook()
                    {
                        return Err(fail(Code::PersistenceFailed));
                    }
                    saved(entry, &manifest, item, blob)
                }
            }
        };
        match store.append(task_id, task.sequence, event) {
            Ok(done) => {
                let state = done
                    .external
                    .as_ref()
                    .ok_or_else(|| fail(Code::PersistenceFailed))?;
                let entry = state
                    .operation(operation_id)
                    .ok_or_else(|| fail(Code::PersistenceFailed))?;
                return Ok(operation_view(&done, entry));
            }
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(fail(Code::ResourcesBusy))
}

/// How an open write ends without its request (restart recovery, or once it
/// is overdue): the manifest its acceptance makes decides, found by the name
/// of its content. Found whole, with its blob, it is the write's restore
/// point; absent, nothing became visible and the write failed. Another
/// write's leftover has another name and plays no part. Only other bytes
/// under exactly this name, which no publication writes, are unknown and
/// block the candidate until the owner settles it (7.3). A failure to read
/// is returned, for the caller to try again, never taken for unknown.
pub(crate) fn settle_open_write(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Result<TaskEventV1, TaskError> {
    let dir = store.task_dir(&task.task_id)?;
    let Some(accepted) = accepted_event(task, entry) else {
        return Err(corrupt("write_acceptance_missing"));
    };
    let revision = accepted
        .workspace_revision
        .and_then(|revision| revision.checked_add(1))
        .ok_or_else(|| corrupt("write_revision"))?;
    let (manifest, blob) = match next_manifest(store, task, state, entry)? {
        Ok(found) if found.0.revision == revision => found,
        // The change does not apply where it was accepted (another revision
        // or none): nothing of it was saved.
        _ => return Ok(not_saved(entry, "write_not_applicable")),
    };
    let bytes = manifest.bytes()?;
    let digest = sha256(&bytes);
    let item = ArtifactRefV1 {
        name: manifest_name(revision, &digest),
        sha256: digest,
        bytes: bytes.len() as u64,
    };
    let path = dir.join(&item.name);
    match std::fs::symlink_metadata(&path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(not_saved(entry, "write_interrupted_before_manifest"));
        }
        Err(error) => return Err(error.into()),
    }
    if regular(&path, MAX_ARTIFACT_BYTES)? != bytes {
        return Ok(finished(
            entry,
            OperationOutcomeV1::Unknown,
            OperationEffectV1::Unknown,
            ReclaimV1::Pending,
            closed("write_manifest_unverified"),
        ));
    }
    if blob.as_ref().is_some_and(|blob| !blob_present(&dir, blob)) {
        return Ok(not_saved(entry, "write_blob_missing"));
    }
    if !restore_point_fits(task, state, entry, revision, &item, &[item.clone()]) {
        return Ok(not_saved(entry, "write_authority_changed"));
    }
    Ok(saved(entry, &manifest, item, blob))
}

/// Whether `name` is one of the candidate's artifacts (a blob or a
/// manifest).
fn candidate_artifact(name: &str) -> bool {
    name.starts_with(BLOB_PREFIX) || (name.starts_with("cand-r") && name.ends_with(".json"))
}

/// The bytes the candidate's artifacts take in a Task directory, referenced
/// or not.
fn candidate_bytes(dir: &Path) -> Result<u64, TaskError> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(candidate_artifact) {
            let metadata = std::fs::symlink_metadata(entry.path())?;
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Ok(total)
}

/// Removes the candidate's artifacts no record of the Task refers to: blobs
/// and manifests of writes that were refused, cancelled or stopped before
/// their restore point. Only restart recovery calls it, after it settled the
/// open writes and while no write runs, so nothing about to be referenced is
/// ever taken. While a write is still open, or ended unknown and waits for
/// the owner (7.3), nothing is taken: its manifest and blob are its evidence.
pub(crate) fn reclaim_unreferenced(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
) -> Result<u64, TaskError> {
    let waiting = task.external.as_ref().is_some_and(|state| {
        state.operations.iter().any(|entry| {
            entry.operation == OperationKindV1::Write
                && (entry.state.is_open() || entry.state == OperationStateV1::Unknown)
        })
    });
    if waiting {
        return Ok(0);
    }
    let dir = store.task_dir(&task.task_id)?;
    let referenced: std::collections::BTreeSet<String> = crate::runner::artifact_refs(task)?
        .into_iter()
        .map(|item| item.name)
        .collect();
    let mut removed = 0u64;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if !candidate_artifact(&name) || referenced.contains(&name) {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if metadata.is_file() {
            std::fs::remove_file(entry.path())?;
            removed = removed.saturating_add(metadata.len());
        }
    }
    if removed > 0 {
        crate::durable::sync(&std::fs::File::open(&dir)?)?;
    }
    Ok(removed)
}

/// The owner's view of the candidate: its changes and their diff (#449).
#[path = "resident_candidate_view.rs"]
pub mod view;
