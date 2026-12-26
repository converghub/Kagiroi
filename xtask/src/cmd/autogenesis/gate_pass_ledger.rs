//! Lane-local ledger of gates that passed on a source generation (#239).
//! A canonical cycle records each fresh pass of a reusable gate here and,
//! on a later cycle of the same tree in the same checkout, checks the record
//! and its stored original receipt instead of starting the gate again.
//!
//! Fail-closed: a record that is missing, expired, altered or bound to
//! another key is a miss and the gate runs. A miss never becomes a pass.
//! Only passes are recorded. The reuse decision lives in
//! `autogenesis_core::gate_pass_reuse`; this module only reads and writes.
//!
//! Revocation before a re-run. The only reusable state is
//! `entries/<key>.json`. Whenever the loop is about to start a reusable
//! gate (audited, with an eligible contract) after any miss
//! (`--no-gate-reuse`, no record, a record that does not check out, a
//! restore failure, an unobservable context), the ledger first moves the
//! entry the run could contradict out of `entries/` into `revoked/`
//! (one `rename` per entry), then completes the `fsync` barrier of both
//! directories (also when no entry is moved now: an earlier cycle may have
//! renamed without a completed sync), and only then lets the gate start:
//!
//! - key computable: the entry of exactly that key;
//! - key not computable (context or host inputs unobserved): every entry of
//!   the same gate command, since the run may share any of their keys;
//! - an unreadable entry found on that scan is revoked too.
//!
//! The state after revocation has no reusable pass for the key. A new entry
//! appears only when `record` publishes a complete fresh pass (atomic write
//! with `fsync`). A fail, timeout, blocked run or a process that dies after
//! the revocation leaves it absent, so the old pass never returns. The
//! revoked file keeps the original record (and its blobs stay until it
//! expires) for diagnosis; lookups never read `revoked/`.
//!
//! When inputs are observed: never when the ledger
//! opens. An eligible gate's toolchain and host inputs are observed just
//! before its lookup (I0); that observation keys the lookup, the revocation
//! and the record. Before a fresh pass is recorded they are observed again
//! (I1), and the pass is recorded only if I1 could be observed and equals I0
//! (`GATE_REUSE_INPUTS_CHANGED_DURING_RUN`, `..._UNOBSERVED_AFTER_RUN`).
//!
//! If the revocation cannot be made durable, the gate is not started and the
//! gate plan stops with `GATE_REUSE_REVOCATION_FAILED`: the old entry may
//! remain reusable, but no run that could contradict it took place.
use super::*;
use autogenesis_core::gate_pass_reuse::{
    self as contract, CheckedPass, MAX_LEDGER_FILE_BYTES, ReuseContext, StoredEvidence,
    sha256_bytes,
};
use std::collections::BTreeMap;

#[path = "gate_pass_host_inputs.rs"]
mod host_inputs;
use host_inputs::observe_task_runtime_host_inputs;

/// Where a checkout keeps its ledger (relative to the checkout root).
pub(super) const LEDGER_ROOT: &str = "out/reactor/gate-pass-ledger-v1";
const SUMMARY_FILE: &str = "gate-pass-reuse.json";
const MAX_LEDGER_ENTRIES_SCANNED: usize = 4096;

/// Whether this cycle may reuse recorded passes (`--no-gate-reuse` off).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GateReuseMode {
    Enabled,
    DisabledByArgument,
}

impl GateReuseMode {
    pub(crate) fn from_no_gate_reuse(no_gate_reuse: bool) -> Self {
        if no_gate_reuse {
            Self::DisabledByArgument
        } else {
            Self::Enabled
        }
    }
    fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::DisabledByArgument => "disabled_by_argument",
        }
    }
}

pub(super) struct PassLedger {
    root: PathBuf,
    mode: GateReuseMode,
    cycle_id: String,
    /// The cycle's identity without the observed inputs: source generation,
    /// semantic environment, workspace and policy (fixed for the cycle).
    base: std::result::Result<ReuseContext, String>,
    /// Observes the toolchain and the audited host inputs at the moment it
    /// is called (just before a lookup and again before a record).
    observer: Box<dyn FnMut() -> std::result::Result<GateInputs, String>>,
    /// Per gate: the inputs observed just before its lookup (I0), which a
    /// fresh pass is recorded under only if they still hold afterwards.
    observed: BTreeMap<String, std::result::Result<GateInputs, String>>,
    /// Every observation of this cycle, for the summary.
    observations: Vec<Value>,
    broker: Value,
    /// Per gate: why it was not reused, set by `try_reuse`.
    misses: BTreeMap<String, String>,
    /// Per gate: the entries revoked before this cycle started it.
    revocations: BTreeMap<String, Value>,
    gates: Vec<Value>,
    prune: Value,
}

/// The inputs a key binds besides the cycle's fixed identity, as observed at
/// one moment: the checkout toolchain and each audited host input set.
#[derive(Clone, Debug)]
pub(super) struct GateInputs {
    pub(super) toolchain_identity_digest: String,
    pub(super) host_inputs: BTreeMap<String, String>,
    /// What was observed (for the summary; not compared).
    pub(super) observation: Value,
}

impl GateInputs {
    fn same_as(&self, other: &Self) -> bool {
        self.toolchain_identity_digest == other.toolchain_identity_digest
            && self.host_inputs == other.host_inputs
    }
}

/// The production observer: `rustc -vV` / `cargo -V` of the checkout and
/// every audited host input set the allowlist names. Any set that cannot be
/// observed is left out, so a key that needs it cannot be formed.
fn observe_gate_inputs() -> std::result::Result<GateInputs, String> {
    let (toolchain_identity_digest, toolchain) =
        observe_toolchain().map_err(|e| format!("GATE_REUSE_TOOLCHAIN_UNOBSERVED: {e}"))?;
    let mut host_inputs = BTreeMap::new();
    let mut observations = serde_json::Map::new();
    for audited in contract::AUDITED_REUSE_ALLOWLIST {
        let observed = match audited.host_input_set {
            contract::TASK_RUNTIME_HOST_INPUTS => observe_task_runtime_host_inputs(),
            _ => Err("GATE_REUSE_HOST_INPUT_SET_UNKNOWN".to_string()),
        };
        match observed {
            Ok((digest, value)) => {
                host_inputs.insert(audited.host_input_set.to_string(), digest.clone());
                observations.insert(
                    audited.host_input_set.to_string(),
                    json!({"digest": digest, "observation": value}),
                );
            }
            Err(error) => {
                observations.insert(audited.host_input_set.to_string(), json!({"error": error}));
            }
        }
    }
    Ok(GateInputs {
        toolchain_identity_digest,
        host_inputs,
        observation: json!({"toolchain": toolchain, "host_inputs": observations}),
    })
}

fn hex_of(digest: &str) -> Option<&str> {
    digest
        .strip_prefix("sha256:")
        .filter(|_| contract::is_sha256_identity(digest))
}

/// Read a bounded regular file (not a symlink, FIFO or directory).
fn read_bounded_regular(path: &Path) -> Result<Vec<u8>> {
    read_regular_at_most(path, MAX_LEDGER_FILE_BYTES)
}

/// Read a regular file of at most `max` bytes. The kind and size are taken
/// from the opened descriptor, not from a check of the path made before the
/// open: the open does not follow a symbolic link (`O_NOFOLLOW`) and does
/// not wait on a FIFO (`O_NONBLOCK`), and the read itself is bounded
/// (`max + 1` bytes), so a file replaced after any earlier inspection is
/// neither followed, waited on nor read past the bound.
pub(super) fn read_regular_at_most(path: &Path, max: u64) -> Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("inspect {}", path.display()))?;
    ensure!(metadata.is_file(), "GATE_REUSE_LEDGER_FILE_NOT_REGULAR");
    ensure!(metadata.len() <= max, "GATE_REUSE_LEDGER_FILE_TOO_LARGE");
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= max,
        "GATE_REUSE_LEDGER_FILE_TOO_LARGE"
    );
    Ok(bytes)
}

/// Open a ledger directory without following a symbolic link or waiting on
/// a FIFO (`O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC`) and confirm
/// on the opened descriptor that it is a directory. `Ok(None)`:
/// it does not exist; any other failure is an error, never "absent".
pub(super) fn open_directory(path: &Path) -> std::result::Result<Option<fs::File>, String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => {
            let meta = file
                .metadata()
                .map_err(|error| format!("inspect {}: {error}", path.display()))?;
            if !meta.is_dir() {
                return Err(format!("{} is not a directory", path.display()));
            }
            Ok(Some(file))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("open {}: {error}", path.display())),
    }
}

#[cfg(target_os = "macos")]
fn clear_errno() {
    // SAFETY: the thread-local errno location is always valid.
    unsafe { *libc::__error() = 0 };
}
#[cfg(not(target_os = "macos"))]
fn clear_errno() {
    // SAFETY: the thread-local errno location is always valid.
    unsafe { *libc::__errno_location() = 0 };
}

/// Every name in a directory opened by `open_directory`, read from that
/// descriptor (no second open by path). A read error or more than `max`
/// names is an error: a partial listing is never taken as the whole.
pub(super) fn directory_names(
    dir: &fs::File,
    path: &Path,
    max: usize,
) -> std::result::Result<Vec<std::ffi::OsString>, String> {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::ffi::OsStrExt as _;
    // SAFETY: duplicating a valid descriptor; the stream below owns the copy.
    let fd = unsafe { libc::dup(dir.as_raw_fd()) };
    if fd < 0 {
        return Err(format!(
            "dup {}: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is an owned directory descriptor; on success the stream
    // owns it and `closedir` closes it.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = std::io::Error::last_os_error();
        // SAFETY: `fd` is still owned here.
        unsafe { libc::close(fd) };
        return Err(format!("list {}: {error}", path.display()));
    }
    // SAFETY: `stream` is a valid directory stream.
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    let result = loop {
        clear_errno();
        // SAFETY: `stream` is valid until `closedir` below.
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let error = std::io::Error::last_os_error();
            break match error.raw_os_error() {
                Some(0) | None => Ok(()),
                Some(_) => Err(format!("list {}: {error}", path.display())),
            };
        }
        // SAFETY: `d_name` is a NUL-terminated name inside the entry.
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() >= max {
            break Err(format!("too many entries in {}", path.display()));
        }
        names.push(std::ffi::OsStr::from_bytes(name).to_os_string());
    };
    // SAFETY: closes the stream and its descriptor exactly once.
    unsafe { libc::closedir(stream) };
    result.map(|()| names)
}

/// The names in a ledger directory: empty when it does not exist; an error
/// when it is not a directory, cannot be listed or holds too many names.
fn ledger_directory_names(
    path: &Path,
    max: usize,
) -> std::result::Result<Vec<std::ffi::OsString>, String> {
    match open_directory(path)? {
        Some(dir) => directory_names(&dir, path, max),
        None => Ok(Vec::new()),
    }
}

/// The toolchain the gates resolve from this checkout: `rustc -vV` and
/// `cargo -V` run in the checkout root with this process's environment.
fn observe_toolchain() -> std::result::Result<(String, Value), String> {
    let run = |program: &str, args: &[&str]| {
        let mut command = Command::new(program);
        command.args(args);
        host_inputs::query(command, program)
    };
    let rustc = run("rustc", &["-vV"])?;
    let cargo = run("cargo", &["-V"])?;
    let value = json!({"rustc_vv": rustc, "cargo_v": cargo});
    Ok((sha256_json(&value), value))
}

impl PassLedger {
    /// The ledger of the canonical cycle `cycle_id` in this checkout.
    pub(super) fn open(mode: GateReuseMode, cycle_id: &str, source_generation: &str) -> Self {
        let semantic = std::env::var("KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST").ok();
        let broker = json!({
            "action_id": std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").ok(),
            "owner_episode_digest": std::env::var("KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST").ok(),
            "semantic_env_digest": semantic,
            "source_generation": std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").ok(),
        });
        let workspace_root = fs::canonicalize(".")
            .map(|path| path_str(&path))
            .map_err(|e| format!("canonicalize checkout root: {e}"));
        // Nothing is observed here. The toolchain and the host inputs
        // are observed just before an eligible gate's lookup and again
        // before its fresh pass is recorded.
        let base = (|| -> std::result::Result<ReuseContext, String> {
            let semantic_env_digest = semantic
                .filter(|value| contract::is_sha256_identity(value))
                .ok_or_else(|| "GATE_REUSE_SEMANTIC_ENV_UNBOUND".to_string())?;
            Ok(ReuseContext {
                source_generation: source_generation.to_string(),
                semantic_env_digest,
                toolchain_identity_digest: String::new(),
                workspace_root: workspace_root?,
                execution_policy: "collect_independent_failures".to_string(),
                host_inputs: BTreeMap::new(),
            })
        })();
        Self::with_observer(
            PathBuf::from(LEDGER_ROOT),
            mode,
            cycle_id,
            base,
            Box::new(observe_gate_inputs),
            broker,
        )
    }

    /// A ledger whose observer always returns the toolchain and host inputs
    /// of `context` (a fixed environment).
    #[cfg(test)]
    pub(super) fn with_context(
        root: PathBuf,
        mode: GateReuseMode,
        cycle_id: &str,
        context: std::result::Result<ReuseContext, String>,
        _toolchain: Value,
        broker: Value,
    ) -> Self {
        let fixed = context.clone();
        let observer = Box::new(move || {
            fixed
                .as_ref()
                .map(|context| GateInputs {
                    toolchain_identity_digest: context.toolchain_identity_digest.clone(),
                    host_inputs: context.host_inputs.clone(),
                    observation: json!({"fixed": true}),
                })
                .map_err(Clone::clone)
        });
        Self::with_observer(root, mode, cycle_id, context, observer, broker)
    }

    pub(super) fn with_observer(
        root: PathBuf,
        mode: GateReuseMode,
        cycle_id: &str,
        base: std::result::Result<ReuseContext, String>,
        observer: Box<dyn FnMut() -> std::result::Result<GateInputs, String>>,
        broker: Value,
    ) -> Self {
        let mut ledger = Self {
            root,
            mode,
            cycle_id: cycle_id.to_string(),
            base,
            observer,
            observed: BTreeMap::new(),
            observations: Vec::new(),
            broker,
            misses: BTreeMap::new(),
            revocations: BTreeMap::new(),
            gates: Vec::new(),
            prune: Value::Null,
        };
        ledger.prune = ledger.prune_expired(now_ms() as u64);
        ledger
    }

    fn entries_dir(&self) -> PathBuf {
        self.root.join("entries")
    }

    fn revoked_dir(&self) -> PathBuf {
        self.root.join("revoked")
    }

    fn blob_path(&self, digest: &str) -> Option<PathBuf> {
        hex_of(digest).map(|hex| self.root.join("blobs").join(format!("{hex}.json")))
    }

    fn entry_path(&self, key_digest: &str) -> Option<PathBuf> {
        hex_of(key_digest).map(|hex| self.entries_dir().join(format!("{hex}.json")))
    }

    /// Remove expired or unreadable entries (reusable and revoked) and the
    /// blobs no remaining entry refers to.
    fn prune_expired(&self, now: u64) -> Value {
        let mut removed_entries = 0u64;
        let mut removed_blobs = 0u64;
        let mut kept = std::collections::BTreeSet::new();
        // A directory that cannot be listed completely may hold entries whose
        // blobs are still referenced: prune nothing this cycle.
        let mut listed = Vec::new();
        for dir in [self.entries_dir(), self.revoked_dir()] {
            match ledger_directory_names(&dir, MAX_LEDGER_ENTRIES_SCANNED) {
                Ok(names) => listed.extend(names.into_iter().map(|name| dir.join(name))),
                Err(_) => {
                    return json!({"removed_entries": 0, "removed_blobs": 0, "skipped": "unlistable"});
                }
            }
        }
        let blobs_dir = self.root.join("blobs");
        let blobs = match ledger_directory_names(&blobs_dir, MAX_LEDGER_ENTRIES_SCANNED * 3) {
            Ok(names) => names,
            Err(_) => {
                return json!({"removed_entries": 0, "removed_blobs": 0, "skipped": "unlistable"});
            }
        };
        for path in listed {
            let value = read_bounded_regular(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
            let fresh = value.as_ref().is_some_and(|value| {
                value
                    .get("recorded_at_unix_ms")
                    .and_then(Value::as_u64)
                    .is_some_and(|at| at <= now && now - at <= contract::MAX_ENTRY_AGE_MS)
            });
            if !fresh {
                if fs::remove_file(&path).is_ok() {
                    removed_entries += 1;
                }
                continue;
            }
            for pointer in [
                "/original/receipt/digest",
                "/original/typed_artifact/digest",
                "/original/test_names/digest",
            ] {
                if let Some(hex) = value
                    .as_ref()
                    .and_then(|value| value.pointer(pointer))
                    .and_then(Value::as_str)
                    .and_then(hex_of)
                {
                    kept.insert(format!("{hex}.json"));
                }
            }
        }
        for name in blobs {
            let path = blobs_dir.join(&name);
            if !kept.contains(&name.to_string_lossy().into_owned()) && fs::remove_file(path).is_ok()
            {
                removed_blobs += 1;
            }
        }
        json!({"removed_entries": removed_entries, "removed_blobs": removed_blobs})
    }

    /// Observe the inputs now, for `gate_id` at `point`, and keep a record.
    fn observe(&mut self, gate_id: &str, point: &str) -> std::result::Result<GateInputs, String> {
        let started = Instant::now();
        let observed = (self.observer)();
        let mut record = json!({
            "gate_id": gate_id,
            "point": point,
            "observation_ms": started.elapsed().as_millis() as u64,
        });
        match &observed {
            Ok(inputs) => {
                record["toolchain_identity_digest"] = json!(inputs.toolchain_identity_digest);
                record["host_inputs"] = json!(inputs.host_inputs);
                record["observation"] = inputs.observation.clone();
            }
            Err(error) => record["error"] = json!(error),
        }
        self.observations.push(record);
        observed
    }

    /// The cycle's identity with the inputs observed for one gate.
    fn context_for(
        &self,
        inputs: &std::result::Result<GateInputs, String>,
    ) -> std::result::Result<ReuseContext, String> {
        let mut context = self
            .base
            .clone()
            .map_err(|reason| format!("GATE_REUSE_CONTEXT_UNAVAILABLE: {reason}"))?;
        let inputs = inputs
            .as_ref()
            .map_err(|reason| format!("GATE_REUSE_CONTEXT_UNAVAILABLE: {reason}"))?;
        context.toolchain_identity_digest = inputs.toolchain_identity_digest.clone();
        context.host_inputs = inputs.host_inputs.clone();
        if !context.valid() {
            return Err("GATE_REUSE_CONTEXT_UNAVAILABLE: GATE_REUSE_CONTEXT_INVALID".to_string());
        }
        Ok(context)
    }

    fn note(&mut self, gate_id: &str, record: Value) {
        let mut record = record;
        record["gate_id"] = json!(gate_id);
        self.gates.push(record);
    }

    /// Check for a recorded pass of `gate` on this source generation and,
    /// when one checks out, restore its original receipt and typed artifact
    /// into this cycle and return the reused measurement. `None` means run
    /// the gate (the reason is kept for the gate's measurement); before it
    /// returns `None`, every entry the run could contradict has been revoked
    /// durably. `Err` means that revocation failed: the caller must not
    /// start the gate (`GATE_REUSE_REVOCATION_FAILED`).
    pub(super) fn try_reuse(
        &mut self,
        gate: &Value,
        deadline_ms: u64,
        execution_dir: &Path,
        started_at_monotonic_ms: Option<u64>,
        started: Instant,
    ) -> Result<Option<Value>> {
        let Some(gate_id) = gate.get("gate_id").and_then(Value::as_str) else {
            return Ok(None);
        };
        let gate_id = gate_id.to_string();
        // An eligible gate's inputs are observed now, just before its
        // lookup; the same observation keys the revocation and (if they
        // still hold after the run) the record.
        let context = if contract::gate_reuse_eligibility(gate).is_ok() {
            let inputs = self.observe(&gate_id, "before_lookup");
            let context = self.context_for(&inputs);
            self.observed.insert(gate_id.clone(), inputs);
            context
        } else {
            Err("GATE_REUSE_NOT_ELIGIBLE".to_string())
        };
        let outcome = self.check(gate, deadline_ms, execution_dir, context.as_ref());
        match outcome {
            Ok((key, checked, entry_evidence)) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let planned_impacted = gate
                    .get("impacted_semantic_feedback_eligible")
                    .and_then(Value::as_bool)
                    == Some(true);
                let record = contract::reused_measurement_record(
                    &key,
                    &checked,
                    entry_evidence,
                    planned_impacted,
                    elapsed_ms,
                );
                let receipt_path = original_receipt_path(execution_dir, &gate_id);
                self.note(&gate_id, json!({"disposition": "reused", "record": record}));
                Ok(Some(json!({
                    "gate_id": gate_id,
                    "command": gate.get("command"),
                    "failure_bucket": gate.get("failure_bucket").cloned().unwrap_or(Value::Null),
                    // A reused pass is not this cycle's semantic feedback: the
                    // first-feedback clock reads only executed gates.
                    "impacted_semantic_feedback_eligible": false,
                    "elapsed_ms": elapsed_ms,
                    "started_at_monotonic_ms": started_at_monotonic_ms,
                    "terminal_at_monotonic_ms": super::host_monotonic_ms(),
                    "deadline_ms": deadline_ms,
                    "deadline_exceeded": false,
                    "timeout_cleanup_complete": true,
                    "process_group_survived_leader_exit": false,
                    "process_group_quiescent": true,
                    "status_success": true,
                    "process_executed": false,
                    "process_status_success": null,
                    "status_code": null,
                    // The original run's receipt, kept under its own name
                    // (`<gate>.original-receipt.json`): this cycle wrote no
                    // execution receipt for the gate.
                    "execution_receipt": file_digest_evidence(&receipt_path),
                    "execution_receipt_origin": "original_run_receipt",
                    "release_proof": false,
                    // The original receipt's verdict, unchanged.
                    "acceptance_eligible": true,
                    "blocking_reason": "not_applicable",
                    "child_outcome": null,
                    "gate_pass_reuse": record,
                })))
            }
            Err(reason) => {
                match self.revoke_before_execution(gate, deadline_ms, context.as_ref().ok()) {
                    Ok(revocation) => {
                        self.misses.insert(gate_id.clone(), reason);
                        self.revocations.insert(gate_id, revocation);
                        Ok(None)
                    }
                    Err(error) => {
                        self.note(
                            &gate_id,
                            json!({
                                "disposition": "not_started",
                                "reuse_miss_reason": reason,
                                "revocation_error": error,
                            }),
                        );
                        bail!(
                            "GATE_REUSE_REVOCATION_FAILED: gate {gate_id} was not started: {error}"
                        )
                    }
                }
            }
        }
    }

    /// Revoke, durably, every reusable entry that a run of `gate` about to
    /// start could contradict (see the module comment). Returns what was
    /// revoked; `Err` leaves the decision to the caller (do not start).
    fn revoke_before_execution(
        &self,
        gate: &Value,
        deadline_ms: u64,
        context: Option<&ReuseContext>,
    ) -> std::result::Result<Value, String> {
        if contract::gate_reuse_eligibility(gate).is_err() {
            // Not audited, or a contract that no recorded pass has (the key
            // binds the whole execution contract): its run shares no key.
            return Ok(json!({"scope": "not_eligible", "revoked": []}));
        }
        let key = context.and_then(|context| contract::reuse_key(gate, context, deadline_ms).ok());
        let (scope, candidates) = match key {
            Some(key) => {
                let path = self
                    .entry_path(&contract::key_digest(&key))
                    .ok_or("GATE_REUSE_KEY_DIGEST_INVALID")?;
                ("key", vec![path])
            }
            None => ("gate_command", self.entries_of_command(gate)?),
        };
        let mut revoked = Vec::new();
        for path in candidates {
            if let Some(moved) = self.revoke_entry(&path)? {
                revoked.push(json!({"entry": path_str(&path), "revoked_to": path_str(&moved)}));
            }
        }
        // The barrier runs even when nothing was moved now. A rename
        // made by an earlier cycle whose directory sync failed (or that died
        // before it) leaves the entry invisible but not yet durable; only a
        // completed sync makes the absence durable, so the gate starts only
        // after it.
        self.sync_barrier()?;
        Ok(json!({"scope": scope, "revoked": revoked, "barrier": "synced"}))
    }

    /// `fsync` of `entries/` and `revoked/` (each that exists). A directory
    /// that was never created holds no rename to make durable.
    fn sync_barrier(&self) -> std::result::Result<(), String> {
        // The ledger root holds the `revoked/` directory entry a revocation
        // may have just created. Each is opened with `open_directory`: a FIFO,
        // symbolic link or file in its place is an error, never a wait.
        for dir in [self.root.clone(), self.entries_dir(), self.revoked_dir()] {
            if let Some(handle) = open_directory(&dir)? {
                handle
                    .sync_all()
                    .map_err(|error| format!("sync {}: {error}", dir.display()))?;
            }
        }
        Ok(())
    }

    /// The entries recorded for the same gate command under any key, and
    /// any entry that cannot be read (it might be one of them).
    fn entries_of_command(&self, gate: &Value) -> std::result::Result<Vec<PathBuf>, String> {
        let entries_dir = self.entries_dir();
        let names = ledger_directory_names(&entries_dir, MAX_LEDGER_ENTRIES_SCANNED)
            .map_err(|error| format!("list ledger entries: {error}"))?;
        let mut matched = Vec::new();
        for name in names {
            let path = entries_dir.join(name);
            let key = read_bounded_regular(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|value| value.get("key").cloned());
            let same_command = key.as_ref().is_some_and(|key| {
                key.get("command") == gate.get("command")
                    || key.get("gate_id") == gate.get("gate_id")
            });
            if key.is_none() || same_command {
                matched.push(path);
            }
        }
        Ok(matched)
    }

    /// Move one entry out of `entries/` into `revoked/` and make both
    /// directories durable. `None`: there was no entry.
    fn revoke_entry(&self, path: &Path) -> std::result::Result<Option<PathBuf>, String> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("inspect {}: {error}", path.display())),
        }
        let revoked_dir = self.revoked_dir();
        fs::create_dir_all(&revoked_dir)
            .map_err(|error| format!("create {}: {error}", revoked_dir.display()))?;
        // The rename target must be the ledger's own directory, not a link.
        open_directory(&revoked_dir)?
            .ok_or_else(|| format!("{} vanished", revoked_dir.display()))?;
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("GATE_REUSE_ENTRY_NAME_INVALID")?;
        let cycle: String = self
            .cycle_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let target = revoked_dir.join(format!("{stem}.{cycle}.{}.json", now_ms()));
        fs::rename(path, &target).map_err(|error| {
            format!("revoke {} -> {}: {error}", path.display(), target.display())
        })?;
        // The caller's barrier makes both directories durable.
        Ok(Some(target))
    }

    fn check(
        &self,
        gate: &Value,
        deadline_ms: u64,
        execution_dir: &Path,
        context: std::result::Result<&ReuseContext, &String>,
    ) -> std::result::Result<(Value, CheckedPass, Value), String> {
        contract::gate_reuse_eligibility(gate).map_err(str::to_string)?;
        if self.mode == GateReuseMode::DisabledByArgument {
            return Err("GATE_REUSE_DISABLED_BY_ARGUMENT".to_string());
        }
        let context = context.map_err(Clone::clone)?;
        let key = contract::reuse_key(gate, context, deadline_ms).map_err(str::to_string)?;
        let key_digest = contract::key_digest(&key);
        let entry_path = self
            .entry_path(&key_digest)
            .ok_or("GATE_REUSE_KEY_DIGEST_INVALID")?;
        match fs::symlink_metadata(&entry_path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("GATE_REUSE_NO_RECORD".to_string());
            }
            // Not knowing whether a record is there is not "no record".
            Err(_) => return Err("GATE_REUSE_ENTRY_UNREADABLE".to_string()),
        }
        let entry_bytes =
            read_bounded_regular(&entry_path).map_err(|_| "GATE_REUSE_ENTRY_UNREADABLE")?;
        let entry: Value =
            serde_json::from_slice(&entry_bytes).map_err(|_| "GATE_REUSE_ENTRY_UNREADABLE")?;
        let blob = |pointer: &str| -> Option<Vec<u8>> {
            let digest = entry.pointer(pointer).and_then(Value::as_str)?;
            read_bounded_regular(&self.blob_path(digest)?).ok()
        };
        let receipt = blob("/original/receipt/digest");
        let typed = blob("/original/typed_artifact/digest");
        let checked = contract::check_recorded_pass(
            &entry,
            &key,
            now_ms() as u64,
            &StoredEvidence {
                receipt: receipt.as_deref(),
                typed_artifact: typed.as_deref(),
            },
        )
        .map_err(str::to_string)?;
        // Restore the original evidence as this cycle's receipt and typed
        // artifact, then read it back: what the cycle publishes is exactly
        // the checked bytes.
        let gate_id = gate
            .get("gate_id")
            .and_then(Value::as_str)
            .ok_or("GATE_REUSE_KEY_MISMATCH")?;
        let restore =
            |path: &Path, bytes: &[u8], digest: &str| -> std::result::Result<(), String> {
                write_binary_artifact(path, bytes)
                    .map_err(|e| format!("GATE_REUSE_RESTORE_FAILED: {e:#}"))?;
                let back = read_bounded_regular(path)
                    .map_err(|e| format!("GATE_REUSE_RESTORE_FAILED: {e:#}"))?;
                if sha256_bytes(&back) != digest {
                    return Err("GATE_REUSE_RESTORE_DIGEST_MISMATCH".to_string());
                }
                Ok(())
            };
        if let (Some(path), Some(bytes), Some(digest)) = (
            checked.typed_artifact_path.as_deref(),
            typed.as_deref(),
            checked.typed_artifact_digest.as_deref(),
        ) {
            restore(Path::new(path), bytes, digest)?;
            // The supplementary test-name record, if the original kept one.
            if let (Some(names), Some(names_path)) = (
                blob("/original/test_names/digest"),
                test_names_path(Path::new(path)),
            ) && entry
                .pointer("/original/test_names/digest")
                .and_then(Value::as_str)
                == Some(sha256_bytes(&names).as_str())
            {
                let _ = write_binary_artifact(&names_path, &names);
            }
        }
        restore(
            &original_receipt_path(execution_dir, gate_id),
            receipt.as_deref().ok_or("GATE_REUSE_RECEIPT_MISSING")?,
            &checked.receipt_digest,
        )?;
        let entry_evidence = json!({
            "path": path_str(&entry_path),
            "digest": sha256_bytes(&entry_bytes),
        });
        Ok((key, checked, entry_evidence))
    }

    /// After this cycle executed `gate`: mark the measurement executed and,
    /// when it is a complete pass of a reusable gate, record it.
    pub(super) fn after_execution(
        &mut self,
        gate: &Value,
        measurement: &mut Value,
        receipt_path: &Path,
        elapsed_ms: u64,
    ) {
        let Some(gate_id) = gate.get("gate_id").and_then(Value::as_str) else {
            return;
        };
        let eligibility = contract::gate_reuse_eligibility(gate);
        let miss = self
            .misses
            .remove(gate_id)
            .unwrap_or_else(|| "GATE_REUSE_NOT_CHECKED".to_string());
        let revocation = self.revocations.remove(gate_id).unwrap_or(Value::Null);
        measurement["gate_pass_reuse"] = contract::executed_measurement_record(
            eligibility,
            contract::gate_kind_assessment(gate).err(),
            &miss,
        );
        measurement["gate_pass_reuse"]["prior_pass_revocation"] = revocation.clone();
        let before = self.observed.remove(gate_id);
        // The lookup's own observation explains this miss. A failed later
        // observation would instead explain why the fresh pass was not saved.
        let detail = match (miss.as_str(), &before, contract::audited_gate(gate)) {
            ("GATE_REUSE_HOST_INPUTS_UNOBSERVED", Some(Ok(inputs)), Some(audited)) => inputs
                .observation["host_inputs"][audited.host_input_set]["error"]
                .as_str()
                .and_then(|error| error.lines().next()),
            _ => None,
        };
        measurement["gate_pass_reuse"]["reuse_miss_detail"] = json!(detail);
        let recorded = match (eligibility, before) {
            (Err(_), _) => Err("GATE_REUSE_EXCLUDED".to_string()),
            (Ok(_), None) => Err("GATE_REUSE_INPUTS_NOT_OBSERVED_BEFORE_RUN".to_string()),
            (Ok(_), Some(before)) => self.record(
                gate,
                gate_id,
                &before,
                measurement,
                receipt_path,
                elapsed_ms,
            ),
        };
        let deadline = measurement
            .get("deadline_ms")
            .cloned()
            .unwrap_or(Value::Null);
        self.note(
            gate_id,
            json!({
                "disposition": "executed",
                "eligibility": eligibility.ok(),
                "exclusion": eligibility.err(),
                "reuse_miss_reason": miss,
                "prior_pass_revocation": revocation,
                "recorded": recorded.is_ok(),
                "record_reason": recorded.err().unwrap_or_else(|| "recorded".to_string()),
                "elapsed_ms": elapsed_ms,
                "deadline_ms": deadline,
            }),
        );
    }

    fn record(
        &mut self,
        gate: &Value,
        gate_id: &str,
        before: &std::result::Result<GateInputs, String>,
        measurement: &Value,
        receipt_path: &Path,
        elapsed_ms: u64,
    ) -> std::result::Result<(), String> {
        let context = self.context_for(before)?;
        let context = &context;
        let deadline_ms = measurement
            .get("deadline_ms")
            .and_then(Value::as_u64)
            .ok_or("GATE_REUSE_DEADLINE_MISSING")?;
        let receipt_bytes =
            read_bounded_regular(receipt_path).map_err(|_| "GATE_REUSE_RECEIPT_UNREADABLE")?;
        let receipt: Value =
            serde_json::from_slice(&receipt_bytes).map_err(|_| "GATE_REUSE_RECEIPT_UNREADABLE")?;
        if !contract::recordable_pass(measurement, &receipt) {
            return Err("GATE_REUSE_NOT_A_PASS".to_string());
        }
        // A pass is recorded only under inputs that held through the
        // run: observed again now, they must equal those observed before the
        // lookup (I0); a change or an observation that fails is not recorded.
        let after = self.observe(gate_id, "before_record");
        match (&after, before) {
            (Err(_), _) => return Err("GATE_REUSE_INPUTS_UNOBSERVED_AFTER_RUN".to_string()),
            (Ok(after), Ok(before)) if !after.same_as(before) => {
                return Err("GATE_REUSE_INPUTS_CHANGED_DURING_RUN".to_string());
            }
            _ => {}
        }
        let key = contract::reuse_key(gate, context, deadline_ms).map_err(str::to_string)?;
        let store = |bytes: &[u8]| -> std::result::Result<Value, String> {
            let digest = sha256_bytes(bytes);
            let path = self
                .blob_path(&digest)
                .ok_or("GATE_REUSE_BLOB_DIGEST_INVALID")?;
            write_binary_artifact(&path, bytes)
                .map_err(|e| format!("GATE_REUSE_STORE_FAILED: {e:#}"))?;
            Ok(json!({"digest": digest, "stored_path": path_str(&path)}))
        };
        let mut receipt_record = store(&receipt_bytes)?;
        receipt_record["original_path"] = json!(path_str(receipt_path));
        let mut typed_record = Value::Null;
        let mut names_record = Value::Null;
        let mut test_counts = Value::Null;
        if let Some(child) = receipt.get("child_artifact").filter(|c| c.is_object()) {
            let path = child
                .get("path")
                .and_then(Value::as_str)
                .ok_or("GATE_REUSE_TYPED_ARTIFACT_MISSING")?;
            let bytes = read_bounded_regular(Path::new(path))
                .map_err(|_| "GATE_REUSE_TYPED_ARTIFACT_UNREADABLE")?;
            if Some(sha256_bytes(&bytes).as_str()) != child.get("sha256").and_then(Value::as_str) {
                return Err("GATE_REUSE_TYPED_ARTIFACT_DIGEST_MISMATCH".to_string());
            }
            if let Ok(artifact) = serde_json::from_slice::<Value>(&bytes)
                && let Some(report) = artifact.get("test_report")
            {
                test_counts = json!({
                    "executed_test_count": report.get("executed_test_count"),
                    "passed": report.get("passed"),
                    "failed": report.get("failed"),
                    "ignored": report.get("ignored"),
                });
            }
            typed_record = store(&bytes)?;
            typed_record["original_path"] = json!(path);
            if let Some(names_path) = test_names_path(Path::new(path))
                && let Ok(names) = read_bounded_regular(&names_path)
            {
                names_record = store(&names)?;
                names_record["original_path"] = json!(path_str(&names_path));
            }
        }
        let entry = contract::ledger_entry_value(
            &key,
            &self.cycle_id,
            now_ms() as u64,
            elapsed_ms,
            receipt_record,
            typed_record,
            names_record,
            test_counts,
            self.broker.clone(),
        );
        let path = self
            .entry_path(&contract::key_digest(&key))
            .ok_or("GATE_REUSE_KEY_DIGEST_INVALID")?;
        let bytes = serde_json::to_vec_pretty(&entry).map_err(|e| e.to_string())?;
        write_binary_artifact(&path, &bytes).map_err(|e| format!("GATE_REUSE_STORE_FAILED: {e:#}"))
    }

    /// Write this cycle's reuse summary beside the gate timing report and
    /// return the compact record the timing report carries.
    pub(super) fn write_summary(
        &self,
        artifact_dir: &Path,
        measurements: &[Value],
    ) -> Result<Value> {
        let counts = contract::summary_counts(measurements);
        let path = artifact_dir.join(SUMMARY_FILE);
        let summary = json!({
            "schema": contract::SUMMARY_SCHEMA,
            "cycle_id": self.cycle_id,
            "mode": self.mode.as_str(),
            "context_available": self.base.is_ok(),
            "context_unavailable_reason": self.base.as_ref().err(),
            "source_generation": self.base.as_ref().ok().map(|c| &c.source_generation),
            "semantic_env_digest": self.base.as_ref().ok().map(|c| &c.semantic_env_digest),
            "observations": self.observations,
            "workspace_root": self.base.as_ref().ok().map(|c| &c.workspace_root),
            "ledger_root": path_str(&self.root),
            "max_entry_age_ms": contract::MAX_ENTRY_AGE_MS,
            "prune": self.prune,
            "gates": self.gates,
            "counts": counts,
            "scope": "same_lane_same_source_generation",
            "verdict_authority": false,
            "acceptance_eligible": false,
            "release_proof": false,
        });
        write_json(&path, &summary)?;
        let mut compact = counts;
        compact["schema"] = json!(contract::SUMMARY_SCHEMA);
        compact["mode"] = json!(self.mode.as_str());
        compact["context_available"] = json!(self.base.is_ok());
        compact["summary_artifact"] = file_digest_evidence(&path);
        Ok(compact)
    }
}

/// Where a reused gate's original receipt is kept in this cycle. It is not
/// `<gate>.json`, the name of a receipt this cycle's run writes.
pub(super) fn original_receipt_path(execution_dir: &Path, gate_id: &str) -> PathBuf {
    execution_dir.join(format!("{gate_id}.original-receipt.json"))
}

/// The supplementary test-name record of a host test gate artifact
/// (`<artifact stem>.tests.json`, beside the artifact).
pub(super) fn test_names_path(artifact_path: &Path) -> Option<PathBuf> {
    let stem = artifact_path.file_stem()?.to_str()?;
    Some(artifact_path.with_file_name(format!("{stem}.tests.json")))
}

#[cfg(test)]
#[path = "gate_pass_ledger_tests.rs"]
mod tests;
