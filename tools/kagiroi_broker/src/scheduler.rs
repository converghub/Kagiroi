//! The BuildFlightBrokerV1 scheduler state shared with the bash broker:
//! state roots, the `scheduler-v2.lock` / publication-intent flocks, the
//! ActiveV2 lease record, the lease epoch, the immutable retirement anchors
//! and their pending journal.  Paths, modes, record layouts and the
//! linearization edges are the bash ones, so a bash and a binary request on
//! one checkout serialize on the same flock and the same ActiveV2.

use crate::envscan::{self, Env};
use crate::fsio;
use crate::gitio::Git;
use crate::hostproc;
use crate::identity;
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) const MAX_ACTIVE_BYTES: usize = 1024 * 1024;
/// The `lease-epoch` file: a decimal count and a newline.
pub(crate) const MAX_EPOCH_BYTES: usize = 64;

/// Every state and evidence root of one checkout.
#[derive(Debug, Clone)]
pub struct StateRoots {
    pub repo_root: PathBuf,
    pub git_common_dir: PathBuf,
    pub git_common_identity: String,
    pub worktree_identity: String,
    pub base_dir: PathBuf,
    pub evidence_dir: PathBuf,
    pub shared_binding: bool,
    pub flights: PathBuf,
    pub receipts: PathBuf,
    pub owner_artifacts: PathBuf,
    pub artifact_writers: PathBuf,
    pub active_retirements: PathBuf,
    pub scheduler_lock: PathBuf,
    pub intent_lock: PathBuf,
    pub active: PathBuf,
    pub active_stage: PathBuf,
    pub epoch: PathBuf,
}

/// A failed state-root step: `Rejection` is a pre-exec rejection reason,
/// `Exit` a bare bash exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootError {
    Rejection(&'static str),
    Exit(i32),
}

fn absolute(repo_root: &Path, raw: &[u8]) -> PathBuf {
    let path = PathBuf::from(std::ffi::OsString::from_vec(raw.to_vec()));
    if path.is_absolute() {
        path
    } else {
        repo_root.join(path)
    }
}

impl StateRoots {
    /// `git rev-parse --git-common-dir`, identities and the configured roots.
    pub fn discover(git: &Git, repo_root: &Path, env: &Env) -> Result<StateRoots, RootError> {
        let raw = git
            .line(repo_root, &["rev-parse", "--git-common-dir"])
            .ok_or(RootError::Rejection(
                "canonical_git_common_directory_discovery_failed",
            ))?;
        let candidate = absolute(repo_root, &raw);
        let git_common_dir = fs::canonicalize(candidate).map_err(|_| RootError::Exit(70))?;
        let state_override = envscan::lookup(env, "KAGIROI_BUILD_BROKER_STATE_DIR")
            .filter(|value| !value.is_empty());
        let evidence_override = envscan::lookup(env, "KAGIROI_BUILD_BROKER_EVIDENCE_DIR")
            .filter(|value| !value.is_empty());
        let (base_dir, evidence_dir, shared_binding) = match state_override {
            Some(state) => {
                let base = absolute(repo_root, state);
                let evidence = evidence_override
                    .map_or_else(|| base.clone(), |value| absolute(repo_root, value));
                (base, evidence, true)
            }
            None => (
                git_common_dir.join("kagiroi/build-broker"),
                evidence_override.map_or_else(
                    || repo_root.join("out/run/build-broker"),
                    |value| absolute(repo_root, value),
                ),
                evidence_override.is_some(),
            ),
        };
        Ok(StateRoots {
            repo_root: repo_root.to_path_buf(),
            git_common_identity: identity::git_common_identity(&git_common_dir),
            worktree_identity: identity::worktree_identity(repo_root),
            git_common_dir,
            flights: base_dir.join("flights"),
            receipts: evidence_dir.join("receipts"),
            owner_artifacts: evidence_dir.join("owner-artifacts-v2"),
            artifact_writers: base_dir.join("artifact-writers"),
            active_retirements: base_dir.join("active-retirements-v2"),
            scheduler_lock: base_dir.join("scheduler-v2.lock"),
            intent_lock: base_dir.join("scheduler-publication-intent-v1.lock"),
            active: base_dir.join("active.json"),
            active_stage: base_dir.join(".active.v2.stage.json"),
            epoch: base_dir.join("lease-epoch"),
            base_dir,
            evidence_dir,
            shared_binding,
        })
    }

    /// `mkdir -p` of the five roots and the 0700 retirement-root check.
    pub fn create(&self) -> Result<(), i32> {
        for directory in [
            &self.flights,
            &self.receipts,
            &self.owner_artifacts,
            &self.artifact_writers,
            &self.active_retirements,
        ] {
            fsio::create_private_dirs(directory).map_err(|_| 73)?;
        }
        if !fsio::private_dir(&self.active_retirements) {
            return Err(73);
        }
        Ok(())
    }

    /// The owner-artifacts root an ActiveV2 of `owner_repo_root` must name.
    pub fn expected_owner_artifacts(&self, owner_repo_root: &Path) -> PathBuf {
        if self.shared_binding {
            self.owner_artifacts.clone()
        } else {
            owner_repo_root.join("out/run/build-broker/owner-artifacts-v2")
        }
    }
}

// ---------------------------------------------------------------------------
// flock helpers.

fn open_lock_file(path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if !metadata.is_file() || metadata.uid() != uid {
        return None;
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .ok()?;
    Some(file)
}

fn flock(file: &File, operation: libc::c_int) -> std::io::Result<()> {
    // SAFETY: flock on a descriptor owned by `file`.
    if unsafe { libc::flock(file.as_raw_fd(), operation) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn would_block(error: &std::io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN
    )
}

/// A held exclusive flock; dropping the file releases it.
pub struct HeldLock {
    _file: File,
}

/// Outcome of a lock acquisition.
pub enum LockOutcome {
    Acquired(HeldLock),
    DeadlineElapsed,
    FrontierObserved,
    Invalid,
    Interrupted,
}

/// `acquire_scheduler_lock` in its yielding mode: a request takes the
/// scheduler flock only while no owner holds the publication intent, and a
/// wake path that appears ends the wait.
pub fn acquire_scheduler(
    roots: &StateRoots,
    deadline_ms: u64,
    wake: &[PathBuf],
    interrupted: &dyn Fn() -> bool,
) -> LockOutcome {
    let Some(file) = open_lock_file(&roots.scheduler_lock) else {
        return LockOutcome::Invalid;
    };
    let Some(intent) = open_lock_file(&roots.intent_lock) else {
        return LockOutcome::Invalid;
    };
    loop {
        if interrupted() {
            return LockOutcome::Interrupted;
        }
        match flock(&intent, libc::LOCK_SH | libc::LOCK_NB) {
            Ok(()) => {
                if wake.iter().any(|path| fsio::lexists(path)) {
                    let _ = flock(&intent, libc::LOCK_UN);
                    return LockOutcome::FrontierObserved;
                }
                let attempt = flock(&file, libc::LOCK_EX | libc::LOCK_NB);
                let _ = flock(&intent, libc::LOCK_UN);
                match attempt {
                    Ok(()) => return LockOutcome::Acquired(HeldLock { _file: file }),
                    Err(error) if would_block(&error) => {}
                    Err(_) => return LockOutcome::Invalid,
                }
            }
            Err(error) if would_block(&error) => {}
            Err(_) => return LockOutcome::Invalid,
        }
        let now = hostproc::monotonic_ms();
        if now >= deadline_ms {
            return LockOutcome::DeadlineElapsed;
        }
        std::thread::sleep(Duration::from_millis((deadline_ms - now).min(25)));
    }
}

/// `acquire_scheduler_lock_interruptibly` (owner terminal publication).
pub fn acquire_scheduler_interruptibly(roots: &StateRoots, deadline_ms: u64) -> LockOutcome {
    let Some(file) = open_lock_file(&roots.scheduler_lock) else {
        return LockOutcome::Invalid;
    };
    loop {
        if hostproc::monotonic_ms() >= deadline_ms {
            return LockOutcome::DeadlineElapsed;
        }
        match flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
            Ok(()) => return LockOutcome::Acquired(HeldLock { _file: file }),
            Err(error) if would_block(&error) => {}
            Err(_) => return LockOutcome::Invalid,
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `acquire_scheduler_publication_intent`.
pub fn acquire_intent(roots: &StateRoots, deadline_ms: u64) -> LockOutcome {
    let Some(file) = open_lock_file(&roots.intent_lock) else {
        return LockOutcome::Invalid;
    };
    loop {
        match flock(&file, libc::LOCK_EX | libc::LOCK_NB) {
            Ok(()) => return LockOutcome::Acquired(HeldLock { _file: file }),
            Err(error) if would_block(&error) => {}
            Err(_) => return LockOutcome::Invalid,
        }
        if hostproc::monotonic_ms() >= deadline_ms {
            return LockOutcome::DeadlineElapsed;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// ActiveV2.

/// Which process-custody evidence an ActiveV2 binds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Custody {
    /// The binary's native supervision record.
    Native,
    /// Dedicated guest custody; generic V4/V5 readers must never accept it.
    NativeGuest,
}

/// A validated ActiveV2 (or retirement anchor).
#[derive(Debug, Clone)]
pub struct Active {
    pub value: Value,
    pub payload: Vec<u8>,
    pub digest: String,
    pub nlink: u64,
    pub pid: i64,
    pub epoch: u64,
    pub action: String,
    pub generation: String,
    pub nonce: String,
    pub identity: String,
    pub execution_class: String,
    pub custody: Custody,
    pub owner_evidence_root: PathBuf,
    pub terminal_path: PathBuf,
    pub terminal_stage_path: PathBuf,
    pub terminal_write_stage_path: PathBuf,
    pub result_path: PathBuf,
    pub publication_path: PathBuf,
}

pub enum ActiveRead {
    Absent,
    Valid(Box<Active>),
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveKind {
    Active,
    Retirement,
}

/// Paths of the native supervision record inside an owner evidence root.
pub struct SupervisionPaths {
    pub directory: PathBuf,
    pub prebound: PathBuf,
    pub terminal: PathBuf,
}

pub fn supervision_paths(owner_root: &Path) -> SupervisionPaths {
    let directory = owner_root.join("native-process-supervision-v1");
    SupervisionPaths {
        prebound: directory.join("supervision-prebound.json"),
        terminal: directory.join("supervision-terminal.json"),
        directory,
    }
}

fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) const ACTIVE_KEYS: &[&str] = &[
    "schema",
    "pid",
    "pid_identity",
    "lease_epoch",
    "owner_nonce",
    "action_id",
    "execution_class",
    "source_generation",
    "owner_repo_root",
    "owner_repo_root_device",
    "owner_repo_root_inode",
    "worktree_identity_digest",
    "git_common_identity_digest",
    "owner_artifacts_root",
    "owner_evidence_root",
    "result_path",
    "publication_path",
    "terminal_path",
    "result_stage_path",
    "publication_stage_path",
    "terminal_stage_path",
    "result_write_stage_path",
    "publication_write_stage_path",
    "terminal_write_stage_path",
    "native_execution_diagnostic",
    "process_custody",
    "wrapper_capsule",
    "capture",
    "result_seed",
    "started_at",
];

fn keys_equal(value: &Value, expected: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(*key))
    })
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The not-required wrapper capsule and capture objects bash writes.
fn wrapper_not_required() -> Value {
    serde_json::json!({
        "contract": "BuildFlightBrokerV1.WrapperCapsuleCustodyV1",
        "required": false, "state": "not_applicable", "canonical_path": "",
        "expected_digest": "", "expected_byte_len": 0,
        "custody_helper_path": "", "custody_helper_digest": "",
        "custody_helper_byte_len": 0, "stage_directory_path": "",
        "stage_capsule_path": "", "final_directory_path": "",
        "final_capsule_path": "", "journal_stage_path": "", "journal_path": "",
        "materialization_stage_path": "", "materialization_path": "",
        "terminal_stage_path": "", "terminal_path": "",
        "retained_directory_path": "", "retained_capsule_path": "",
    })
}

fn capture_not_required() -> Value {
    serde_json::json!({
        "required": false, "canonical_path": "", "stage_path": "",
        "quarantine_path": "", "journal_path": "", "terminal_commit_path": "",
        "immutable_payload_path": "",
    })
}

/// Context the validator compares an ActiveV2 against.
pub struct ActiveContext<'a> {
    pub roots: &'a StateRoots,
    pub native_platform: &'a str,
    pub replacement_contract: &'a str,
    pub class_ids: &'a [String],
}

/// `read_active_path`: strict identity and content validation.
pub fn read_active(context: &ActiveContext<'_>, path: &Path, kind: ActiveKind) -> ActiveRead {
    if !fsio::lexists(path) {
        return ActiveRead::Absent;
    }
    match validate_active(context, path, kind) {
        Some(active) => ActiveRead::Valid(Box::new(active)),
        None => ActiveRead::Invalid,
    }
}

fn validate_active(context: &ActiveContext<'_>, path: &Path, kind: ActiveKind) -> Option<Active> {
    let roots = context.roots;
    let metadata = fs::symlink_metadata(path).ok()?;
    let nlink = metadata.nlink();
    let allowed: &[u64] = match kind {
        ActiveKind::Active => &[1, 2],
        ActiveKind::Retirement => &[1],
    };
    let payload = fsio::stable_read(path, MAX_ACTIVE_BYTES, allowed, Some(0o600)).ok()?;
    if payload.is_empty() {
        return None;
    }
    let value: Value = serde_json::from_slice(&payload).ok()?;
    if !keys_equal(&value, ACTIVE_KEYS) {
        return None;
    }
    let digest = fsio::sha256_label(&payload);
    let action = str_of(&value, "action_id").to_string();
    let nonce = str_of(&value, "owner_nonce").to_string();
    let epoch = value
        .get("lease_epoch")
        .and_then(Value::as_u64)
        .filter(|epoch| *epoch > 0)?;
    let pid = value
        .get("pid")
        .and_then(Value::as_i64)
        .filter(|pid| *pid > 1)?;
    if !hex64(&action) || !hex64(&nonce) {
        return None;
    }
    if !fsio::private_dir(&roots.active_retirements) {
        return None;
    }
    let retirement_dir = roots.active_retirements.join(&action);
    let retirement_path = retirement_dir.join(format!(
        "{epoch}.{nonce}.{}.json",
        digest.trim_start_matches("sha256:")
    ));
    if fsio::lexists(&retirement_dir) {
        if !fsio::private_dir(&retirement_dir)
            || fs::canonicalize(&retirement_dir).ok()? != retirement_dir
        {
            return None;
        }
    } else if kind == ActiveKind::Retirement || nlink == 2 {
        return None;
    }
    match kind {
        ActiveKind::Active => {
            if nlink == 2 {
                let anchor = fs::symlink_metadata(&retirement_path).ok()?;
                if anchor.nlink() != 2
                    || (anchor.dev(), anchor.ino()) != (metadata.dev(), metadata.ino())
                {
                    return None;
                }
            } else if fsio::lexists(&retirement_path) {
                return None;
            }
        }
        ActiveKind::Retirement => {
            if path != retirement_path {
                return None;
            }
        }
    }
    let generation = str_of(&value, "source_generation").to_string();
    let execution_class = str_of(&value, "execution_class").to_string();
    let identity = str_of(&value, "pid_identity").to_string();
    if value.get("schema").and_then(Value::as_str) != Some("kagiroi.build_flight_broker.active.v2")
        || !hex64(&generation)
        || identity.is_empty()
        || !context.class_ids.contains(&execution_class)
        || str_of(&value, "started_at").is_empty()
    {
        return None;
    }
    let owner_repo_root = PathBuf::from(str_of(&value, "owner_repo_root"));
    let root = fs::canonicalize(&owner_repo_root).ok()?;
    let root_metadata = fs::symlink_metadata(&root).ok()?;
    if root != owner_repo_root
        || !root_metadata.is_dir()
        || value.get("owner_repo_root_device").and_then(Value::as_u64) != Some(root_metadata.dev())
        || value.get("owner_repo_root_inode").and_then(Value::as_u64) != Some(root_metadata.ino())
        || str_of(&value, "worktree_identity_digest") != identity::worktree_identity(&root)
        || str_of(&value, "git_common_identity_digest") != roots.git_common_identity
    {
        return None;
    }
    let owner_artifacts = PathBuf::from(str_of(&value, "owner_artifacts_root"));
    if owner_artifacts != roots.expected_owner_artifacts(&root)
        || !fsio::protected_dir(&owner_artifacts)
    {
        return None;
    }
    let owner_root = owner_artifacts
        .join(&action)
        .join(format!("{epoch}.{nonce}"));
    let expect =
        |key: &str, name: &str| owner_root.join(name).as_path() == Path::new(str_of(&value, key));
    if owner_root.as_path() != Path::new(str_of(&value, "owner_evidence_root"))
        || !expect("result_path", "result.json")
        || !expect("publication_path", "publication.json")
        || !expect("terminal_path", "terminal.json")
        || !expect("result_stage_path", ".result.stage.json")
        || !expect("publication_stage_path", ".publication.stage.json")
        || !expect("terminal_stage_path", ".terminal.stage.json")
        || !expect("result_write_stage_path", ".result.write.json")
        || !expect("publication_write_stage_path", ".publication.write.json")
        || !expect("terminal_write_stage_path", ".terminal.write.json")
    {
        return None;
    }
    let native = value.get("native_execution_diagnostic")?;
    if native.get("required") != Some(&Value::Bool(true)) {
        return None;
    }
    if execution_class == "authority-free-local-diagnostic" {
        let expected_native = serde_json::json!({
            "required": true,
            "platform": context.native_platform,
            "execution_backend": "native_same_posix_session",
            "containment_scope": "same_posix_session",
            "replacement_contract": context.replacement_contract,
            "path": owner_root.join("native-same-posix-session-diagnostic.json"),
            "stage_path": owner_root.join(".native-same-posix-session-diagnostic.stage.json"),
            "write_stage_path": owner_root.join(".native-same-posix-session-diagnostic.write.json"),
        });
        if *native != expected_native {
            return None;
        }
        let native_custody = value["process_custody"]["terminal_path"]
            == owner_root
                .join("native-process-supervision-v1/supervision-terminal.json")
                .to_string_lossy()
                .as_ref();
        if value["capture"]["required"] == true {
            if !native_custody {
                return None;
            }
            let relative = value["capture"]["canonical_path"].as_str()?;
            let paths = crate::capture::Paths::new(
                &root,
                &owner_root,
                &roots.flights.join(&action),
                &action,
                epoch,
                &nonce,
                relative,
            )
            .ok()?;
            let tool_digest =
                value["result_seed"]["captured_stdout_producer_v1"]["cargo_tool_identity_digest"]
                    .as_str()?;
            if !tool_digest.strip_prefix("sha256:").is_some_and(hex64)
                || value["capture"] != paths.active_capture()
                || value["wrapper_capsule"] != paths.active_capsule(tool_digest)
            {
                return None;
            }
        } else if value["result_seed"]["command"] == serde_json::json!(crate::docgen::COMMAND)
            && native_custody
        {
            let tool = &value["result_seed"]["docgen_cargo_tool_identity"];
            let digest = fsio::sha256_label(fsio::canonical_json(tool).as_bytes());
            let paths = crate::cargo_capsule::Paths::new(
                &owner_root,
                &roots.flights.join(&action),
                epoch,
                &nonce,
            );
            if tool["schema"] != "kagiroi.build_flight_broker.cargo_tool_identity.v1"
                || tool["test_only"] != false
                || value["wrapper_capsule"] != paths.active(&digest)
                || value.get("capture") != Some(&capture_not_required())
            {
                return None;
            }
        } else if value.get("wrapper_capsule") != Some(&wrapper_not_required())
            || value.get("capture") != Some(&capture_not_required())
        {
            return None;
        }
    }
    let custody_value = value.get("process_custody")?;
    if custody_value.get("required") != Some(&Value::Bool(true)) {
        return None;
    }
    let prebound = PathBuf::from(str_of(custody_value, "prebound_path"));
    let custody_terminal = PathBuf::from(str_of(custody_value, "terminal_path"));
    let native_paths = supervision_paths(&owner_root);
    let custody = if prebound == native_paths.prebound
        && custody_terminal == native_paths.terminal
        && keys_equal(
            custody_value,
            &[
                "required",
                "prebound_path",
                "terminal_path",
                "prebound_digest",
            ],
        )
        && custody_value["prebound_digest"].as_str().is_some_and(|s| {
            s.strip_prefix("sha256:")
                .is_some_and(crate::protected_data::hex64)
        }) {
        Custody::Native
    } else if prebound.as_os_str() == crate::native_guest::prebound::path(&owner_root).as_os_str()
        && custody_terminal.as_os_str()
            == crate::native_guest::prebound::terminal_path(&owner_root).as_os_str()
        && keys_equal(
            custody_value,
            &[
                "required",
                "prebound_path",
                "terminal_path",
                "prebound_digest",
            ],
        )
        && crate::protected_data::digest(&custody_value["prebound_digest"])
    {
        Custody::NativeGuest
    } else {
        return None;
    };
    let seed = value.get("result_seed")?;
    if seed.get("schema").and_then(Value::as_str) != Some("kagiroi.build_flight_broker.v1")
        || seed.get("status").and_then(Value::as_str) != Some("awaiting_review")
        || seed.get("blocking_reason").and_then(Value::as_str) != Some("stale_owner_process_exit")
        || seed["action_identity"]["digest"].as_str() != Some(action.as_str())
        || seed["lease"]["epoch"].as_u64() != Some(epoch)
        || seed["lease"]["owner_nonce"].as_str() != Some(nonce.as_str())
        || seed.get("acceptance_eligible") != Some(&Value::Bool(false))
        || seed.get("release_proof") != Some(&Value::Bool(false))
    {
        return None;
    }
    let active = Active {
        terminal_path: owner_root.join("terminal.json"),
        terminal_stage_path: owner_root.join(".terminal.stage.json"),
        terminal_write_stage_path: owner_root.join(".terminal.write.json"),
        result_path: owner_root.join("result.json"),
        publication_path: owner_root.join("publication.json"),
        owner_evidence_root: owner_root,
        value,
        payload,
        digest,
        nlink,
        pid,
        epoch,
        action,
        generation,
        nonce,
        identity,
        execution_class,
        custody,
    };
    if custody == Custody::NativeGuest {
        // Family recognition is not guest lifecycle admission. Preserve the
        // common envelope and require the original dedicated frozen record.
        if crate::protected_data::unique_json(&active.payload)
            .ok()
            .as_ref()
            != Some(&active.value)
            || active.value["capture"] != capture_not_required()
            || active.value["wrapper_capsule"] != wrapper_not_required()
            || active.value["native_execution_diagnostic"]
                != serde_json::json!({
                "required":true,"platform":context.native_platform,
                "execution_backend":"native_same_posix_session","containment_scope":"same_posix_session",
                "replacement_contract":context.replacement_contract,
                "path":active.owner_evidence_root.join("native-same-posix-session-diagnostic.json"),
                "stage_path":active.owner_evidence_root.join(".native-same-posix-session-diagnostic.stage.json"),
                "write_stage_path":active.owner_evidence_root.join(".native-same-posix-session-diagnostic.write.json")})
            || crate::native_guest::prebound::Frozen::read(&active).is_err()
        {
            return None;
        }
    }
    Some(active)
}

/// A broker state file or directory that fails the bash layout checks;
/// each caller closes it with its own typed reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateInvalid;

/// A validated `ActiveRetirementPendingV1` journal and the exact retirement
/// anchor it names (bash `read_pending_retirement`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRetirement {
    pub path: PathBuf,
    pub retirement_path: PathBuf,
    pub action: String,
    pub epoch: u64,
    pub nonce: String,
    pub owner_pid: i64,
    pub owner_pid_identity: String,
    pub active_digest: String,
}

const MAX_PENDING_BYTES: usize = 16 * 1024;
const PENDING_NAME: &str = "active-retirement.pending.json";
const PENDING_WRITE_NAME: &str = "active-retirement.pending.json.write";

/// `read_pending_retirement`: `Ok(None)` when no pending journal exists. A
/// write frontier without ActiveV2, a malformed journal or an anchor that is
/// not the exact single-link retirement record is invalid.
pub fn read_pending_retirement(
    roots: &StateRoots,
) -> Result<Option<PendingRetirement>, StateInvalid> {
    let root = &roots.active_retirements;
    if !fsio::private_dir(root) {
        return Err(StateInvalid);
    }
    let path = root.join(PENDING_NAME);
    if fsio::lexists(&root.join(PENDING_WRITE_NAME)) {
        return Err(StateInvalid);
    }
    if !fsio::lexists(&path) {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(&path).map_err(|_| StateInvalid)?;
    if metadata.len() == 0 || metadata.len() as usize > MAX_PENDING_BYTES {
        return Err(StateInvalid);
    }
    let payload =
        fsio::stable_read(&path, MAX_PENDING_BYTES, &[1], Some(0o600)).map_err(|_| StateInvalid)?;
    let value: Value = serde_json::from_slice(&payload).map_err(|_| StateInvalid)?;
    let action = str_of(&value, "action_id").to_string();
    let nonce = str_of(&value, "owner_nonce").to_string();
    let active_digest = str_of(&value, "active_digest").to_string();
    let epoch = value
        .get("lease_epoch")
        .and_then(Value::as_u64)
        .filter(|epoch| *epoch > 0)
        .ok_or(StateInvalid)?;
    if !hex64(&action)
        || !hex64(&nonce)
        || !active_digest.strip_prefix("sha256:").is_some_and(hex64)
    {
        return Err(StateInvalid);
    }
    let action_dir = root.join(&action);
    if !fsio::private_dir(&action_dir)
        || fs::canonicalize(&action_dir).ok().as_deref() != Some(action_dir.as_path())
    {
        return Err(StateInvalid);
    }
    let retirement_path = action_dir.join(format!(
        "{epoch}.{nonce}.{}.json",
        active_digest.trim_start_matches("sha256:")
    ));
    let owner_pid = value
        .get("owner_pid")
        .and_then(Value::as_i64)
        .filter(|pid| *pid > 1)
        .ok_or(StateInvalid)?;
    let owner_pid_identity = str_of(&value, "owner_pid_identity").to_string();
    if !keys_equal(
        &value,
        &[
            "schema",
            "contract",
            "lease_epoch",
            "owner_nonce",
            "owner_pid",
            "owner_pid_identity",
            "action_id",
            "active_digest",
            "retirement_path",
            "active_parent_fsync_pending",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || value["schema"] != "kagiroi.build_flight_broker.active_retirement_pending.v1"
        || value["contract"] != "BuildFlightBrokerV1.ActiveRetirementPendingV1"
        || value["retirement_path"] != retirement_path.to_string_lossy().as_ref()
        || owner_pid_identity.is_empty()
        || value["active_parent_fsync_pending"] != true
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
    {
        return Err(StateInvalid);
    }
    let anchor = fs::symlink_metadata(&retirement_path).map_err(|_| StateInvalid)?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if anchor.file_type().is_symlink()
        || !anchor.is_file()
        || anchor.uid() != uid
        || anchor.nlink() != 1
        || anchor.mode() & 0o7777 != 0o600
    {
        return Err(StateInvalid);
    }
    Ok(Some(PendingRetirement {
        path,
        retirement_path,
        action,
        epoch,
        nonce,
        owner_pid,
        owner_pid_identity,
        active_digest,
    }))
}

impl PendingRetirement {
    /// The journal names exactly this retirement anchor's lease tuple.
    pub fn describes(&self, anchor: &Active) -> bool {
        self.action == anchor.action
            && self.epoch == anchor.epoch
            && self.nonce == anchor.nonce
            && self.owner_pid == anchor.pid
            && self.owner_pid_identity == anchor.identity
            && self.active_digest == anchor.digest
    }
}

/// `next_lease_epoch`.
/// Only a missing file is epoch 0. An epoch that cannot be read or parsed is
/// not 0: restarting the count would reissue an epoch already granted.
pub fn next_lease_epoch(roots: &StateRoots) -> Result<u64, StateInvalid> {
    let current = match fsio::stable_read(&roots.epoch, MAX_EPOCH_BYTES, &[1], None) {
        Ok(payload) => payload
            .into_iter()
            .filter(u8::is_ascii_digit)
            .map(char::from)
            .collect::<String>()
            .parse::<u64>()
            .map_err(|_| StateInvalid)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(_) => return Err(StateInvalid),
    };
    let next = current.checked_add(1).ok_or(StateInvalid)?;
    fsio::atomic_write(
        &roots.epoch,
        format!("{next}\n").as_bytes(),
        ".build-flight-",
    )
    .map_err(|_| StateInvalid)?;
    Ok(next)
}

/// Why `publish_active` failed: before ActiveV2 was linked (nothing became
/// visible), or after the link made it visible to other requests.  A failure
/// after the link must not end as a bare I/O exit: the caller re-reads ActiveV2
/// and closes a lease that was replaced or removed meanwhile as the typed
/// lease fence loss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishActiveError {
    NotLinked,
    LinkedUnverified,
}

/// `publish_new_active_json`.
pub fn publish_active(roots: &StateRoots, payload: &[u8]) -> Result<(), PublishActiveError> {
    use PublishActiveError::{LinkedUnverified, NotLinked};
    serde_json::from_slice::<Value>(payload).map_err(|_| NotLinked)?;
    if fsio::lexists(&roots.active) || fsio::lexists(&roots.active_stage) {
        return Err(NotLinked);
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&roots.active_stage)
        .map_err(|_| NotLinked)?;
    use std::io::Write;
    file.write_all(payload).map_err(|_| NotLinked)?;
    crate::fsio::sync_file(&file).map_err(|_| NotLinked)?;
    drop(file);
    if fsio::stable_read(&roots.active_stage, MAX_ACTIVE_BYTES, &[1], Some(0o600)).ok()
        != Some(payload.to_vec())
    {
        return Err(NotLinked);
    }
    if fsio::lexists(&roots.active) {
        return Err(NotLinked);
    }
    fs::hard_link(&roots.active_stage, &roots.active).map_err(|_| NotLinked)?;
    // ActiveV2 is visible from here on.
    fsio::fsync_dir(&roots.base_dir).map_err(|_| LinkedUnverified)?;
    fs::remove_file(&roots.active_stage).map_err(|_| LinkedUnverified)?;
    fsio::fsync_dir(&roots.base_dir).map_err(|_| LinkedUnverified)?;
    let metadata = fs::symlink_metadata(&roots.active).map_err(|_| LinkedUnverified)?;
    if metadata.nlink() != 1 {
        return Err(LinkedUnverified);
    }
    Ok(())
}

/// `cleanup_unpublished_active_stage`: a stage a crashed publisher left is
/// unlinked when it is either unlinked-from-active (nlink 1, no ActiveV2)
/// or the exact second link of ActiveV2; anything else is invalid.
pub fn cleanup_unpublished_active_stage(roots: &StateRoots) -> bool {
    let Ok(before) = fs::symlink_metadata(&roots.active_stage) else {
        return true;
    };
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != uid
        || before.mode() & 0o7777 != 0o600
    {
        return false;
    }
    match fs::symlink_metadata(&roots.active) {
        Err(_) => {
            if before.nlink() != 1 {
                return false;
            }
        }
        Ok(active) => {
            if active.file_type().is_symlink()
                || !active.is_file()
                || active.uid() != uid
                || active.mode() & 0o7777 != 0o600
                || before.nlink() != 2
                || active.nlink() != 2
                || (before.dev(), before.ino()) != (active.dev(), active.ino())
            {
                return false;
            }
        }
    }
    if fsio::stable_read(
        &roots.active_stage,
        MAX_ACTIVE_BYTES,
        &[before.nlink()],
        Some(0o600),
    )
    .is_err()
    {
        return false;
    }
    fs::remove_file(&roots.active_stage).is_ok() && fsio::fsync_dir(&roots.base_dir).is_ok()
}

/// `strict_remove_active_record` for the exact `active`: link the immutable
/// retirement anchor, make the pending journal durable, unlink ActiveV2,
/// fsync its parent and clear the journal. Every step is re-entrant from the
/// durable frontier a crashed predecessor left (anchor linked with ActiveV2
/// at nlink 2, or ActiveV2 unlinked with the journal still pending); a
/// foreign or mismatched frontier is invalid and nothing is rewritten.
pub fn retire_active(roots: &StateRoots, active: &Active) -> Result<(), StateInvalid> {
    Retirement::new(roots, active)?.run()
}

struct Retirement<'a> {
    roots: &'a StateRoots,
    active: &'a Active,
    action_dir: PathBuf,
    path: PathBuf,
    pending: PathBuf,
    pending_write: PathBuf,
    pending_payload: Vec<u8>,
}

impl<'a> Retirement<'a> {
    fn new(roots: &'a StateRoots, active: &'a Active) -> Result<Self, StateInvalid> {
        if !hex64(&active.action)
            || !hex64(&active.nonce)
            || active.epoch == 0
            || !active.digest.strip_prefix("sha256:").is_some_and(hex64)
        {
            return Err(StateInvalid);
        }
        let action_dir = roots.active_retirements.join(&active.action);
        let path = action_dir.join(format!(
            "{}.{}.{}.json",
            active.epoch,
            active.nonce,
            active.digest.trim_start_matches("sha256:")
        ));
        let pending_payload = crate::evidence::retirement_pending(
            active.epoch,
            &active.nonce,
            active.pid,
            &active.identity,
            &active.action,
            &active.digest,
            &path.to_string_lossy(),
        );
        Ok(Self {
            pending: roots.active_retirements.join(PENDING_NAME),
            pending_write: roots.active_retirements.join(PENDING_WRITE_NAME),
            roots,
            active,
            action_dir,
            path,
            pending_payload,
        })
    }

    fn stable(path: &Path, links: &[u64]) -> Result<(Vec<u8>, fs::Metadata), StateInvalid> {
        let before = fs::symlink_metadata(path).map_err(|_| StateInvalid)?;
        let payload = fsio::stable_read(path, MAX_ACTIVE_BYTES, links, Some(0o600))
            .map_err(|_| StateInvalid)?;
        Ok((payload, before))
    }

    /// bash `validate_exact`: the bytes are the exact ActiveV2 being retired.
    fn exact(&self, payload: &[u8]) -> Result<(), StateInvalid> {
        let value: Value = serde_json::from_slice(payload).map_err(|_| StateInvalid)?;
        if fsio::sha256_label(payload) != self.active.digest
            || value["schema"] != "kagiroi.build_flight_broker.active.v2"
            || value["pid"].as_i64() != Some(self.active.pid)
            || value["lease_epoch"].as_u64() != Some(self.active.epoch)
            || value["action_id"] != self.active.action.as_str()
            || value["owner_nonce"] != self.active.nonce.as_str()
            || value["pid_identity"] != self.active.identity.as_str()
        {
            return Err(StateInvalid);
        }
        Ok(())
    }

    fn fsync(path: &Path) -> Result<(), StateInvalid> {
        fsio::fsync_dir(path).map_err(|_| StateInvalid)
    }

    fn validate_pending(&self, path: &Path, links: &[u64]) -> Result<fs::Metadata, StateInvalid> {
        let (payload, metadata) = Self::stable(path, links)?;
        if payload != self.pending_payload {
            return Err(StateInvalid);
        }
        Ok(metadata)
    }

    /// bash `ensure_retirement_pending`.
    fn ensure_pending(&self) -> Result<(), StateInvalid> {
        let retirements = &self.roots.active_retirements;
        let mut write_present = fsio::lexists(&self.pending_write);
        let mut pending_present = fsio::lexists(&self.pending);
        if pending_present && !write_present {
            self.validate_pending(&self.pending, &[1])?;
            return Ok(());
        }
        if !pending_present && !write_present {
            use std::io::Write;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&self.pending_write)
                .map_err(|_| StateInvalid)?;
            file.write_all(&self.pending_payload)
                .map_err(|_| StateInvalid)?;
            crate::fsio::sync_file(&file).map_err(|_| StateInvalid)?;
            drop(file);
            Self::fsync(retirements)?;
            write_present = true;
        }
        if write_present {
            let write = self.validate_pending(&self.pending_write, &[1, 2])?;
            if !pending_present {
                if write.nlink() != 1 {
                    return Err(StateInvalid);
                }
                fs::hard_link(&self.pending_write, &self.pending).map_err(|_| StateInvalid)?;
                Self::fsync(retirements)?;
                pending_present = true;
            }
            debug_assert!(pending_present);
            let write = self.validate_pending(&self.pending_write, &[2])?;
            let pending = self.validate_pending(&self.pending, &[2])?;
            if (write.dev(), write.ino()) != (pending.dev(), pending.ino()) {
                return Err(StateInvalid);
            }
            fs::remove_file(&self.pending_write).map_err(|_| StateInvalid)?;
            Self::fsync(retirements)?;
        }
        self.validate_pending(&self.pending, &[1])?;
        Ok(())
    }

    /// bash `clear_retirement_pending`.
    fn clear_pending(&self) -> Result<(), StateInvalid> {
        if fsio::lexists(&self.pending_write) {
            return Err(StateInvalid);
        }
        if !fsio::lexists(&self.pending) {
            return Ok(());
        }
        self.validate_pending(&self.pending, &[1])?;
        fs::remove_file(&self.pending).map_err(|_| StateInvalid)?;
        Self::fsync(&self.roots.active_retirements)
    }

    fn run(&self) -> Result<(), StateInvalid> {
        let retirements = &self.roots.active_retirements;
        if !fsio::private_dir(retirements) {
            return Err(StateInvalid);
        }
        if !fsio::lexists(&self.action_dir) {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&self.action_dir)
                .map_err(|_| StateInvalid)?;
            Self::fsync(retirements)?;
        }
        if !fsio::private_dir(&self.action_dir)
            || fs::canonicalize(&self.action_dir).ok().as_deref() != Some(self.action_dir.as_path())
        {
            return Err(StateInvalid);
        }
        let active_path = &self.roots.active;
        let active_present = fsio::lexists(active_path);
        let anchor_present = fsio::lexists(&self.path);
        let active = if active_present {
            Some(Self::stable(active_path, &[1, 2])?)
        } else {
            None
        };
        let anchor = if anchor_present {
            let (payload, metadata) = Self::stable(&self.path, &[1, 2])?;
            self.exact(&payload)?;
            Some(metadata)
        } else {
            None
        };
        if anchor.as_ref().is_some_and(|anchor| anchor.nlink() == 1) {
            // The exact unlink already reached the retirement-only frontier.
            if let Some((payload, _)) = &active {
                // A higher-epoch successor is outside this retirement's
                // authority: revalidate it, never link, unlink or rewrite it.
                let successor: Value = serde_json::from_slice(payload).map_err(|_| StateInvalid)?;
                if successor["schema"] != "kagiroi.build_flight_broker.active.v2"
                    || successor["lease_epoch"]
                        .as_u64()
                        .is_none_or(|epoch| epoch <= self.active.epoch)
                {
                    return Err(StateInvalid);
                }
                Self::stable(active_path, &[1, 2])?;
            }
            if fsio::lexists(&self.pending) || fsio::lexists(&self.pending_write) {
                self.ensure_pending()?;
            }
            // A predecessor may have failed at the first parent fsync: prove
            // the anchor entry durable again before clearing the journal.
            Self::fsync(&self.action_dir)?;
            Self::fsync(&self.roots.base_dir)?;
            self.clear_pending()?;
            Self::stable(&self.path, &[1])?;
            return Ok(());
        }
        let Some((payload, metadata)) = active else {
            return Err(StateInvalid);
        };
        self.exact(&payload)?;
        match &anchor {
            Some(anchor) => {
                if anchor.nlink() != 2
                    || metadata.nlink() != 2
                    || (anchor.dev(), anchor.ino()) != (metadata.dev(), metadata.ino())
                {
                    return Err(StateInvalid);
                }
            }
            None => {
                if metadata.nlink() != 1 {
                    return Err(StateInvalid);
                }
                fs::hard_link(active_path, &self.path).map_err(|_| StateInvalid)?;
            }
        }
        let (active_payload, active_metadata) = Self::stable(active_path, &[2])?;
        let (anchor_payload, anchor_metadata) = Self::stable(&self.path, &[2])?;
        self.exact(&active_payload)?;
        self.exact(&anchor_payload)?;
        if (active_metadata.dev(), active_metadata.ino())
            != (anchor_metadata.dev(), anchor_metadata.ino())
        {
            return Err(StateInvalid);
        }
        // Required for a new anchor and for an observed nlink-2 frontier a
        // failed predecessor left: an unfsynced entry never authorizes unlink.
        Self::fsync(&self.action_dir)?;
        self.ensure_pending()?;
        fs::remove_file(active_path).map_err(|_| StateInvalid)?;
        Self::fsync(&self.roots.base_dir)?;
        self.clear_pending()?;
        if fsio::lexists(active_path) {
            return Err(StateInvalid);
        }
        let (anchor_payload, _) = Self::stable(&self.path, &[1])?;
        self.exact(&anchor_payload)
    }
}

/// Retirement anchors and owner directories of `action`, as
/// `resolve_retired_semantic_flight_locked` enumerates them.  `Err` is a
/// contradictory or incomplete history (fail closed).
pub fn retired_candidates(roots: &StateRoots, action: &str) -> Result<Vec<PathBuf>, StateInvalid> {
    if !fsio::protected_dir(&roots.owner_artifacts) || !fsio::private_dir(&roots.active_retirements)
    {
        return Err(StateInvalid);
    }
    let action_dir = roots.owner_artifacts.join(action);
    if !fsio::lexists(&action_dir) {
        return Ok(Vec::new());
    }
    if !fsio::private_dir(&action_dir) {
        return Err(StateInvalid);
    }
    let retirement_dir = roots.active_retirements.join(action);
    let mut anchors = std::collections::BTreeMap::new();
    if fsio::lexists(&retirement_dir) {
        if !fsio::private_dir(&retirement_dir) {
            return Err(StateInvalid);
        }
        let mut names: Vec<_> = fs::read_dir(&retirement_dir)
            .map_err(|_| StateInvalid)?
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        if names.len() > 4096 {
            return Err(StateInvalid);
        }
        names.sort();
        for name in names {
            let text = name.to_str().ok_or(StateInvalid)?;
            let parts: Vec<&str> = text
                .strip_suffix(".json")
                .ok_or(StateInvalid)?
                .split('.')
                .collect();
            if parts.len() != 3
                || parts[0].is_empty()
                || parts[0].starts_with('0')
                || !parts[0].bytes().all(|byte| byte.is_ascii_digit())
                || !hex64(parts[1])
                || !hex64(parts[2])
            {
                return Err(StateInvalid);
            }
            let key = (parts[0].to_string(), parts[1].to_string());
            if anchors.insert(key, retirement_dir.join(text)).is_some() {
                return Err(StateInvalid);
            }
        }
    }
    let mut names: Vec<_> = fs::read_dir(&action_dir)
        .map_err(|_| StateInvalid)?
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .collect();
    if names.len() > 4096 {
        return Err(StateInvalid);
    }
    names.sort();
    let mut owner_keys = std::collections::BTreeSet::new();
    let mut selected = Vec::new();
    for name in names {
        let text = name.to_str().ok_or(StateInvalid)?.to_string();
        let (epoch, nonce) = text.split_once('.').ok_or(StateInvalid)?;
        if epoch.is_empty()
            || epoch.starts_with('0')
            || !epoch.bytes().all(|byte| byte.is_ascii_digit())
            || !hex64(nonce)
        {
            return Err(StateInvalid);
        }
        let key = (epoch.to_string(), nonce.to_string());
        owner_keys.insert(key.clone());
        let owner_dir = action_dir.join(&text);
        if !fsio::private_dir(&owner_dir) {
            return Err(StateInvalid);
        }
        let present = [
            ".terminal.write.json",
            ".terminal.stage.json",
            "terminal.json",
        ]
        .map(|name| fsio::lexists(&owner_dir.join(name)));
        let commit_frontier = [
            "publication-decision.json",
            ".publication-decision.stage.json",
            ".publication-decision.write.json",
            "snapshot-publication-intent.json",
            ".snapshot-publication-intent.stage.json",
            ".snapshot-publication-intent.write.json",
        ]
        .iter()
        .any(|name| fsio::lexists(&owner_dir.join(name)));
        if present == [false, false, false] {
            let pair = [
                "result.json",
                ".result.stage.json",
                ".result.write.json",
                "publication.json",
                ".publication.stage.json",
                ".publication.write.json",
                "prebuilt-xtask-materialization.json",
                ".prebuilt-xtask-materialization.write.json",
            ]
            .iter()
            .any(|name| fsio::lexists(&owner_dir.join(name)));
            if commit_frontier || pair {
                return Err(StateInvalid);
            }
            continue;
        }
        if present != [false, false, true] || commit_frontier {
            return Err(StateInvalid);
        }
        selected.push(anchors.get(&key).cloned().ok_or(StateInvalid)?);
    }
    if anchors.keys().any(|key| !owner_keys.contains(key)) {
        return Err(StateInvalid);
    }
    Ok(selected)
}

/// `pwd -P`-style path bytes of `path` for JSON.
pub fn path_text(path: &Path) -> String {
    String::from_utf8_lossy(path.as_os_str().as_bytes()).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(base: &Path) -> StateRoots {
        let repo = base.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let state = base.join("state");
        StateRoots {
            git_common_identity: "g".repeat(64),
            worktree_identity: identity::worktree_identity(&repo),
            git_common_dir: base.join("git"),
            flights: state.join("flights"),
            receipts: base.join("evidence/receipts"),
            owner_artifacts: base.join("evidence/owner-artifacts-v2"),
            artifact_writers: state.join("artifact-writers"),
            active_retirements: state.join("active-retirements-v2"),
            scheduler_lock: state.join("scheduler-v2.lock"),
            intent_lock: state.join("scheduler-publication-intent-v1.lock"),
            active: state.join("active.json"),
            active_stage: state.join(".active.v2.stage.json"),
            epoch: state.join("lease-epoch"),
            evidence_dir: base.join("evidence"),
            base_dir: state,
            repo_root: repo,
            shared_binding: true,
        }
    }

    #[test]
    fn dedicated_guest_active_requires_its_exact_family_frozen_record_and_class() {
        use crate::native_guest::{
            prebound,
            workload::{Containerization, Qemu, Workload},
        };
        use serde_json::json;
        for workload in [
            Workload::QemuHvf(Qemu::DawnVirglShared),
            Workload::Containerization(Containerization::BoundaryPolicyCapture),
        ] {
            let (temp, original, mut pre) = prebound::fixture();
            let base = fs::canonicalize(temp.path()).unwrap();
            let roots = roots(&base);
            roots.create().unwrap();
            let owner = roots
                .owner_artifacts
                .join(&original.action)
                .join(format!("{}.{}", original.epoch, original.nonce));
            fsio::create_private_dirs(owner.parent().unwrap()).unwrap();
            fs::rename(&original.owner_evidence_root, &owner).unwrap();
            pre["workload"] = json!(workload);
            pre["execution_class"] = json!(workload.execution_class());
            pre["launch_record_path"] = json!(prebound::launch_path(&owner));
            pre["terminal_path"] = json!(prebound::terminal_path(&owner));
            let pre_bytes = crate::protected_data::encode(&pre);
            fs::write(prebound::path(&owner), &pre_bytes).unwrap();
            let (device, inode) = fsio::device_inode(&roots.repo_root).unwrap();
            let diagnostic = json!({"required":true,"platform":"macos_aarch64",
                "execution_backend":"native_same_posix_session","containment_scope":"same_posix_session",
                "replacement_contract":"MacVzExecutionDomainV1",
                "path":owner.join("native-same-posix-session-diagnostic.json"),
                "stage_path":owner.join(".native-same-posix-session-diagnostic.stage.json"),
                "write_stage_path":owner.join(".native-same-posix-session-diagnostic.write.json")});
            let mut value = json!({"schema":"kagiroi.build_flight_broker.active.v2","pid":original.pid,
                "pid_identity":original.identity,"lease_epoch":original.epoch,"owner_nonce":original.nonce,
                "action_id":original.action,"execution_class":workload.execution_class(),"source_generation":original.generation,
                "owner_repo_root":roots.repo_root,"owner_repo_root_device":device,"owner_repo_root_inode":inode,
                "worktree_identity_digest":roots.worktree_identity,"git_common_identity_digest":roots.git_common_identity,
                "owner_artifacts_root":roots.owner_artifacts,"owner_evidence_root":owner,
                "native_execution_diagnostic":diagnostic,
                "process_custody":{"required":true,"prebound_path":prebound::path(&owner),"terminal_path":prebound::terminal_path(&owner),"prebound_digest":fsio::sha256_label(&pre_bytes)},
                "capture":capture_not_required(),"wrapper_capsule":wrapper_not_required(),
                "result_seed":{"schema":"kagiroi.build_flight_broker.v1","status":"awaiting_review","blocking_reason":"stale_owner_process_exit",
                    "action_identity":{"digest":original.action,"invocation_digest":pre["invocation_digest"],"semantic_env_digest":pre["semantic_env_digest"]},
                    "lease":{"epoch":original.epoch,"owner_nonce":original.nonce},"acceptance_eligible":false,"release_proof":false},
                "started_at":"2026-10-30T00:00:00Z"});
            for (key, name) in [
                ("result_path", "result.json"),
                ("publication_path", "publication.json"),
                ("terminal_path", "terminal.json"),
                ("result_stage_path", ".result.stage.json"),
                ("publication_stage_path", ".publication.stage.json"),
                ("terminal_stage_path", ".terminal.stage.json"),
                ("result_write_stage_path", ".result.write.json"),
                ("publication_write_stage_path", ".publication.write.json"),
                ("terminal_write_stage_path", ".terminal.write.json"),
            ] {
                value[key] = json!(owner.join(name));
            }
            let classes = vec![
                "authority-free-local-diagnostic".into(),
                "qemu-guest-contained".into(),
                "descendant-contained".into(),
                "containerization-guest-contained".into(),
            ];
            let context = ActiveContext {
                roots: &roots,
                native_platform: "macos_aarch64",
                replacement_contract: "MacVzExecutionDomainV1",
                class_ids: &classes,
            };
            publish_active(&roots, &crate::protected_data::encode(&value)).unwrap();
            let ActiveRead::Valid(active) =
                read_active(&context, &roots.active, ActiveKind::Active)
            else {
                panic!("guest envelope rejected")
            };
            assert_eq!(active.custody, Custody::NativeGuest);
            assert_eq!(
                prebound::Frozen::read(&active).unwrap().workload(),
                workload
            );
            assert!(
                crate::native_launch::read_prebound(
                    &owner,
                    &original.action,
                    original.epoch,
                    &original.nonce
                )
                .is_err()
            );
            for change in 0..6 {
                let mut changed = value.clone();
                match change {
                    0 => {
                        changed["process_custody"]["prebound_digest"] =
                            json!(format!("sha256:{}", "0".repeat(64)))
                    }
                    1 => {
                        changed["process_custody"]["terminal_path"] =
                            json!(supervision_paths(&owner).terminal)
                    }
                    2 => changed["execution_class"] = json!("authority-free-local-diagnostic"),
                    3 => {
                        changed["native_execution_diagnostic"]["containment_scope"] =
                            json!("host_descendants")
                    }
                    4 => changed["capture"]["required"] = json!(true),
                    5 => {
                        changed["process_custody"]["prebound_path"] = json!(format!(
                            "{}/./prebound.json",
                            prebound::directory(&owner).display()
                        ))
                    }
                    _ => unreachable!(),
                }
                fs::write(&roots.active, crate::protected_data::encode(&changed)).unwrap();
                assert!(
                    matches!(
                        read_active(&context, &roots.active, ActiveKind::Active),
                        ActiveRead::Invalid
                    ),
                    "{workload:?} mutation{change}"
                );
            }
            let mut bytes = crate::protected_data::encode(&value);
            bytes.splice(1..1, b"\"pid\":99,".iter().copied());
            fs::write(&roots.active, bytes).unwrap();
            assert!(matches!(
                read_active(&context, &roots.active, ActiveKind::Active),
                ActiveRead::Invalid
            ));
            fs::write(&roots.active, crate::protected_data::encode(&value)).unwrap();
            fsio::create_private_dirs(&owner.join("native-process-supervision-v1")).unwrap();
            assert!(matches!(
                read_active(&context, &roots.active, ActiveKind::Active),
                ActiveRead::Invalid
            ));
            assert!(
                roots.active.exists(),
                "unknown or mixed state stays preserved"
            );
        }
    }

    #[test]
    fn lease_epoch_increments_like_bash() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        roots.create().unwrap();
        assert_eq!(next_lease_epoch(&roots).unwrap(), 1);
        assert_eq!(next_lease_epoch(&roots).unwrap(), 2);
        assert_eq!(fs::read(&roots.epoch).unwrap(), b"2\n");
    }

    /// An epoch that cannot be read or parsed is not 0: the count never
    /// restarts at 1 and reissues an epoch already granted.
    #[test]
    fn an_unreadable_or_unparsable_lease_epoch_is_refused_not_restarted() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        roots.create().unwrap();
        let elsewhere = directory.path().join("elsewhere-epoch");
        fs::write(&elsewhere, b"41\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &roots.epoch).unwrap();
        assert!(next_lease_epoch(&roots).is_err(), "a symbolic link");
        fs::remove_file(&roots.epoch).unwrap();
        fs::write(&roots.epoch, b"41\n").unwrap();
        fs::set_permissions(&roots.epoch, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(next_lease_epoch(&roots).is_err(), "an unreadable file");
        fs::set_permissions(&roots.epoch, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&roots.epoch, b"not-a-number\n").unwrap();
        assert!(next_lease_epoch(&roots).is_err(), "no digits");
        assert_eq!(fs::read(&roots.epoch).unwrap(), b"not-a-number\n");
        fs::write(&roots.epoch, b"41\n").unwrap();
        assert_eq!(next_lease_epoch(&roots).unwrap(), 42);
    }

    #[test]
    fn scheduler_flock_excludes_a_second_holder() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        roots.create().unwrap();
        let never = || false;
        let first = acquire_scheduler(&roots, hostproc::monotonic_ms() + 1000, &[], &never);
        assert!(matches!(first, LockOutcome::Acquired(_)));
        let second = acquire_scheduler(&roots, hostproc::monotonic_ms() + 100, &[], &never);
        assert!(matches!(second, LockOutcome::DeadlineElapsed));
        drop(first);
        let third = acquire_scheduler(&roots, hostproc::monotonic_ms() + 1000, &[], &never);
        assert!(matches!(third, LockOutcome::Acquired(_)));
    }

    #[test]
    fn a_held_publication_intent_makes_requests_yield() {
        let directory = tempfile::tempdir().unwrap();
        let roots = roots(directory.path());
        roots.create().unwrap();
        let intent = acquire_intent(&roots, hostproc::monotonic_ms() + 1000);
        assert!(matches!(intent, LockOutcome::Acquired(_)));
        let never = || false;
        let request = acquire_scheduler(&roots, hostproc::monotonic_ms() + 100, &[], &never);
        assert!(matches!(request, LockOutcome::DeadlineElapsed));
        let owner = acquire_scheduler_interruptibly(&roots, hostproc::monotonic_ms() + 1000);
        assert!(matches!(owner, LockOutcome::Acquired(_)));
    }

    fn retirement_fixture(directory: &Path) -> (StateRoots, Active) {
        // The anchor directory must be its own canonical path, as in bash.
        let roots = roots(&fs::canonicalize(directory).unwrap());
        roots.create().unwrap();
        let payload = format!(
            "{}\n",
            fsio::canonical_json(&serde_json::json!({
                "schema": "kagiroi.build_flight_broker.active.v2",
                "pid": 2,
                "pid_identity": "d".repeat(64),
                "lease_epoch": 1,
                "action_id": "a".repeat(64),
                "owner_nonce": "c".repeat(64),
            }))
        )
        .into_bytes();
        publish_active(&roots, &payload).unwrap();
        // An existing ActiveV2 is refused before anything is linked.
        assert_eq!(
            publish_active(&roots, &payload),
            Err(PublishActiveError::NotLinked)
        );
        let active = Active {
            value: serde_json::from_slice(&payload).unwrap(),
            digest: fsio::sha256_label(&payload),
            payload,
            nlink: 1,
            pid: 2,
            epoch: 1,
            action: "a".repeat(64),
            generation: "b".repeat(64),
            nonce: "c".repeat(64),
            identity: "d".repeat(64),
            execution_class: "authority-free-local-diagnostic".into(),
            custody: Custody::Native,
            owner_evidence_root: PathBuf::new(),
            terminal_path: PathBuf::new(),
            terminal_stage_path: PathBuf::new(),
            terminal_write_stage_path: PathBuf::new(),
            result_path: PathBuf::new(),
            publication_path: PathBuf::new(),
        };
        (roots, active)
    }

    fn anchor_path(roots: &StateRoots, active: &Active) -> PathBuf {
        roots.active_retirements.join(&active.action).join(format!(
            "{}.{}.{}.json",
            active.epoch,
            active.nonce,
            active.digest.trim_start_matches("sha256:")
        ))
    }

    #[test]
    fn publish_and_retire_active_follow_the_link_protocol() {
        let directory = tempfile::tempdir().unwrap();
        let (roots, active) = retirement_fixture(directory.path());
        retire_active(&roots, &active).unwrap();
        assert!(!fsio::lexists(&roots.active));
        let anchor = anchor_path(&roots, &active);
        assert_eq!(fs::read(&anchor).unwrap(), active.payload);
        assert_eq!(fs::symlink_metadata(&anchor).unwrap().nlink(), 1);
        assert_eq!(read_pending_retirement(&roots), Ok(None));
        // A completed retirement is idempotent; a second one never relinks.
        retire_active(&roots, &active).unwrap();
        assert!(!fsio::lexists(&roots.active));
    }

    #[test]
    fn retirement_resumes_from_every_durable_crash_frontier() {
        // linked: anchor and ActiveV2 share one inode, journal absent or
        // durable; unlinked: ActiveV2 gone, journal pending (bash frontiers
        // retirement_linked and active_unlinked_before_parent_fsync).
        for frontier in ["linked", "linked_pending", "linked_write", "unlinked"] {
            let directory = tempfile::tempdir().unwrap();
            let (roots, active) = retirement_fixture(directory.path());
            let anchor = anchor_path(&roots, &active);
            fs::DirBuilder::new()
                .mode(0o700)
                .create(anchor.parent().unwrap())
                .unwrap();
            fs::hard_link(&roots.active, &anchor).unwrap();
            let pending = roots.active_retirements.join(PENDING_NAME);
            let write = roots.active_retirements.join(PENDING_WRITE_NAME);
            let payload = crate::evidence::retirement_pending(
                active.epoch,
                &active.nonce,
                active.pid,
                &active.identity,
                &active.action,
                &active.digest,
                &anchor.to_string_lossy(),
            );
            let create = |path: &Path| {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)
                    .unwrap();
                use std::io::Write;
                file.write_all(&payload).unwrap();
            };
            match frontier {
                "linked_pending" => create(&pending),
                "linked_write" => create(&write),
                "unlinked" => {
                    create(&pending);
                    fs::remove_file(&roots.active).unwrap();
                    let journal = read_pending_retirement(&roots).unwrap().unwrap();
                    assert_eq!(journal.retirement_path, anchor);
                    assert!(journal.describes(&active));
                }
                _ => {}
            }
            retire_active(&roots, &active).unwrap();
            assert!(!fsio::lexists(&roots.active), "{frontier}");
            assert!(!fsio::lexists(&pending), "{frontier}");
            assert!(!fsio::lexists(&write), "{frontier}");
            assert_eq!(fs::read(&anchor).unwrap(), active.payload, "{frontier}");
            assert_eq!(fs::symlink_metadata(&anchor).unwrap().nlink(), 1);
        }
    }

    #[test]
    fn foreign_retirement_frontiers_are_preserved_and_rejected() {
        // A pending journal of another lease, an anchor with other bytes, or
        // a write frontier without ActiveV2 never authorizes any effect.
        let directory = tempfile::tempdir().unwrap();
        let (roots, active) = retirement_fixture(directory.path());
        let anchor = anchor_path(&roots, &active);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(anchor.parent().unwrap())
            .unwrap();
        fs::hard_link(&roots.active, &anchor).unwrap();
        let pending = roots.active_retirements.join(PENDING_NAME);
        fs::write(&pending, b"{\"schema\":\"foreign\"}\n").unwrap();
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(retire_active(&roots, &active), Err(StateInvalid));
        assert_eq!(fs::symlink_metadata(&roots.active).unwrap().nlink(), 2);
        assert_eq!(fs::read(&pending).unwrap(), b"{\"schema\":\"foreign\"}\n");
        fs::remove_file(&roots.active).unwrap();
        assert_eq!(read_pending_retirement(&roots), Err(StateInvalid));
        fs::remove_file(&pending).unwrap();
        let write = roots.active_retirements.join(PENDING_WRITE_NAME);
        fs::write(&write, b"x").unwrap();
        assert_eq!(read_pending_retirement(&roots), Err(StateInvalid));
    }
}
