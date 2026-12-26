//! Owner-side recovery of interrupted DocgenSourceTransitionV1 publish
//! journals: the native port of the bash `recover_docgen_transactions`.
//!
//! Only a new owner runs it, after its ActiveV2 is visible and before its own
//! child. Every pending `docgen_publish_journal.v1` of this repository is
//! closed exactly as bash closes it:
//!
//! * `outputs_published_pending_broker` with a valid, successful owner
//!   publication is finalized as `broker_committed`, but only while every
//!   changed output still holds its recorded postimage;
//! * any other pending journal is rolled back to its durable preimage, path by
//!   path, and only when the path holds the exact pre- or postimage;
//! * foreign bytes, a missing or changed backup, an unknown schema or an owner
//!   publication with unknown custody close the owner as
//!   `docgen_transaction_recovery_failed` without touching them.
//!
//! Recovery never runs the generator, never claims a transition and never
//! turns a rolled-back publication into success: a rolled-back journal closes
//! the recovering owner as `docgen_transaction_recovered_retry_required`.
//! The decision whether a publication is valid is made by the caller.

use crate::{fsio, hostproc, protected_data as data};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub const JOURNAL_SCHEMA: &str = "kagiroi.build_flight_broker.docgen_publish_journal.v1";
pub const REPORT_SCHEMA: &str = "kagiroi.build_flight_broker.docgen_recovery.v1";
pub const NOT_APPLICABLE: &str = "not_applicable";
pub const RETRY_REQUIRED: &str = "docgen_transaction_recovered_retry_required";
pub const FAILED: &str = "docgen_transaction_recovery_failed";
pub const PENDING_PUBLICATION: &str = "outputs_published_pending_broker";
pub const CLOSED_PHASES: [&str; 3] = ["broker_committed", "rolled_back", "recovered_rolled_back"];
/// Bash reads these files unbounded; the native reader keeps the producer's
/// 64 MiB transaction bound so a hostile file cannot exhaust memory.
const MAX_BYTES: usize = 64 << 20;

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

/// The five canonical outputs; the journal may name no other path.
fn allowed(path: &str) -> bool {
    crate::docgen::OUTPUTS.contains(&path)
}

/// `os.path.realpath`: the canonical path when it resolves, otherwise the
/// lexically normalized absolute path (Python never fails here).
pub(crate) fn realpath(path: &Path) -> PathBuf {
    let absolute = if path.as_os_str().is_empty() {
        std::env::current_dir().unwrap_or_default()
    } else if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    fs::canonicalize(&absolute)
        .or_else(|_| data::normalized(&absolute))
        .unwrap_or(absolute)
}

/// `os.path.abspath`.
pub(crate) fn abspath(raw: &str) -> io::Result<PathBuf> {
    let path = Path::new(raw);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    data::normalized(&joined)
}

/// The state dictionary bash records for one regular file.
pub fn file_state(payload: &[u8], mode: u32) -> Value {
    json!({"type":"file","size":payload.len(),"sha256":fsio::sha256_hex(payload),"mode":mode & 0o7777})
}

/// Bash `read_regular`: a single-link regular file of this uid without group
/// or other write, read with a stable identity, optionally confined to the
/// real path of `root`.
pub fn read_regular(path: &Path, root: Option<&Path>) -> io::Result<(Vec<u8>, Value)> {
    let lexical = data::normalized(path)?;
    if !lexical.is_absolute() {
        return Err(invalid("docgen recovery path is not absolute"));
    }
    if let Some(root) = root {
        let expected = realpath(root);
        if !realpath(&lexical).starts_with(&expected) {
            return Err(invalid("recovery path escaped root"));
        }
    }
    let before = fs::symlink_metadata(&lexical)?;
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    if before.file_type().is_symlink()
        || !before.is_file()
        || before.uid() != uid
        || before.nlink() != 1
        || before.mode() & 0o022 != 0
    {
        return Err(invalid("recovery path is not regular"));
    }
    let payload = fsio::stable_read(&lexical, MAX_BYTES, &[1], Some(before.mode() & 0o7777))
        .map_err(|_| invalid("recovery path changed during read"))?;
    let after = fs::symlink_metadata(&lexical)?;
    if (after.dev(), after.ino(), after.mode(), after.size())
        != (before.dev(), before.ino(), before.mode(), before.size())
    {
        return Err(invalid("recovery path changed during read"));
    }
    let state = file_state(&payload, before.mode());
    Ok((payload, state))
}

/// Bash `atomic_json` of the recovery: sorted compact JSON with a trailing
/// newline, a private temporary in the same directory, rename and a parent
/// fsync whose failure is not hidden.
fn atomic_json(path: &Path, value: &Value) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("docgen recovery record without parent"))?;
    fsio::create_private_dirs(parent)?;
    let payload = data::encode(value);
    let (temporary, mut file) = temporary(parent, ".docgen-recovery.", 0o600)?;
    let result = (|| {
        file.write_all(&payload)?;
        crate::fsio::sync_file(&file)?;
        drop(file);
        fs::rename(&temporary, path)?;
        fsio::fsync_dir(parent)
    })();
    if result.is_err() && fsio::lexists(&temporary) {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn temporary(parent: &Path, prefix: &str, mode: u32) -> io::Result<(PathBuf, fs::File)> {
    for _ in 0..128 {
        let token = hostproc::random_hex(6).ok_or_else(|| invalid("urandom unavailable"))?;
        let candidate = parent.join(format!("{prefix}{token}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid("unable to create a docgen recovery temporary"))
}

/// Bash `replace_payload`: the preimage bytes and mode in a new inode that
/// replaces the target, then a parent fsync.
fn replace_payload(target: &Path, payload: &[u8], mode: u32) -> io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| invalid("docgen recovery target without parent"))?;
    let (temporary, mut file) = temporary(parent, ".docgen-recover.", 0o600)?;
    let result = (|| {
        file.set_permissions(fs::Permissions::from_mode(mode & 0o7777))?;
        file.write_all(payload)?;
        crate::fsio::sync_file(&file)?;
        drop(file);
        fs::rename(&temporary, target)?;
        fsio::fsync_dir(parent)
    })();
    if result.is_err() && fsio::lexists(&temporary) {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// One journal path of the bash glob `<flights>/*/docgen-transaction/journal.json`
/// in sorted order. Hidden flight names do not match the glob.
pub fn journal_paths(flights: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(flights) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_encoded_bytes().first() == Some(&b'.') {
            continue;
        }
        let path = flights
            .join(&name)
            .join("docgen-transaction")
            .join("journal.json");
        if fsio::lexists(&path) {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn string_list(value: &Value, what: &str) -> io::Result<Vec<String>> {
    value
        .as_array()
        .ok_or_else(|| invalid(what))?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| invalid(what))
        })
        .collect()
}

fn same_keys(value: &Value, expected: &[String]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == expected.len() && expected.iter().all(|key| object.contains_key(key))
    })
}

/// The finalize edge: every changed output still holds its postimage, then
/// the journal alone becomes `broker_committed`.
fn finalize(
    journal_path: &Path,
    journal: &mut Value,
    changed: &[String],
    repo_root: &Path,
) -> io::Result<()> {
    for relative in changed {
        let target = abspath(&repo_root.join(relative).to_string_lossy())?;
        let (_, current) = read_regular(&target, Some(repo_root))?;
        if current != journal["post"][relative] {
            return Err(invalid("committed publication output drifted"));
        }
    }
    journal["phase"] = json!("broker_committed");
    atomic_json(journal_path, journal)
}

/// Finalize one exact pending journal whose owner publication the caller has
/// already validated (a stopped owner that sealed its own TerminalV2). Any
/// other phase is left unchanged.
pub fn finalize_pending(journal_path: &Path, flights: &Path, repo_root: &Path) -> io::Result<()> {
    let (payload, _) = read_regular(journal_path, Some(flights))?;
    let mut journal: Value =
        serde_json::from_slice(&payload).map_err(|_| invalid("docgen journal is not JSON"))?;
    if journal["schema"] != JOURNAL_SCHEMA
        || realpath(Path::new(journal["repo_root"].as_str().unwrap_or(""))) != realpath(repo_root)
    {
        return Err(invalid("docgen journal does not belong to this owner"));
    }
    if journal["phase"] != PENDING_PUBLICATION {
        // Closed, or not this owner's publication frontier: the committed
        // owner validation that follows decides whether it may retire.
        return Ok(());
    }
    let changed = string_list(&journal["changed_paths"], "invalid recovery path set")?;
    if changed.is_empty()
        || !changed.iter().all(|path| allowed(path))
        || !same_keys(&journal["post"], &changed)
    {
        return Err(invalid("invalid recovery path set"));
    }
    finalize(journal_path, &mut journal, &changed, repo_root)
}

struct Scan {
    recovered: Vec<PathBuf>,
    finalized: Vec<PathBuf>,
}

fn scan(
    flights: &Path,
    repo_root: &Path,
    valid_publication: &mut dyn FnMut(&Path, &Value) -> io::Result<bool>,
    scan: &mut Scan,
) -> io::Result<()> {
    let repo = realpath(repo_root);
    for journal_path in journal_paths(flights)? {
        let (payload, _) = read_regular(&journal_path, Some(flights))?;
        let mut journal: Value =
            serde_json::from_slice(&payload).map_err(|_| invalid("docgen journal is not JSON"))?;
        if journal["schema"] != JOURNAL_SCHEMA {
            return Err(invalid("unknown docgen journal schema"));
        }
        if realpath(Path::new(journal["repo_root"].as_str().unwrap_or(""))) != repo {
            continue;
        }
        if journal["phase"]
            .as_str()
            .is_some_and(|phase| CLOSED_PHASES.contains(&phase))
        {
            continue;
        }
        let changed = if journal["changed_paths"].is_null() {
            Vec::new()
        } else {
            string_list(&journal["changed_paths"], "invalid recovery path set")?
        };
        if changed.is_empty() || !changed.iter().all(|path| allowed(path)) {
            return Err(invalid("invalid recovery path set"));
        }
        if !same_keys(&journal["pre"], &changed) || !same_keys(&journal["post"], &changed) {
            return Err(invalid("incomplete recovery state"));
        }
        let transaction_root = journal_path
            .parent()
            .ok_or_else(|| invalid("docgen journal without transaction root"))?
            .to_path_buf();
        if journal["phase"] == PENDING_PUBLICATION
            && valid_publication(&transaction_root, &journal)?
        {
            finalize(&journal_path, &mut journal, &changed, repo_root)?;
            scan.finalized.push(journal_path);
            continue;
        }
        for relative in &changed {
            let target = abspath(&repo_root.join(relative).to_string_lossy())?;
            if !target.starts_with(repo_root) {
                return Err(invalid("recovery target escaped repository"));
            }
            let mut pre = journal["pre"][relative].clone();
            let object = pre
                .as_object_mut()
                .ok_or_else(|| invalid("durable preimage mismatch"))?;
            let backup_path = object
                .remove("backup_path")
                .and_then(|value| value.as_str().map(str::to_string))
                .ok_or_else(|| invalid("durable preimage backup path missing"))?;
            let backup_digest = object
                .remove("backup_sha256")
                .ok_or_else(|| invalid("durable preimage backup digest missing"))?;
            let (backup, backup_state) =
                read_regular(&abspath(&backup_path)?, Some(&transaction_root))?;
            if backup_digest != json!(fsio::sha256_hex(&backup)) || backup_state != pre {
                return Err(invalid("durable preimage mismatch"));
            }
            let (_, current) = read_regular(&target, Some(repo_root))?;
            if current == pre {
                continue;
            }
            if current != journal["post"][relative] {
                return Err(invalid("concurrent writer prevents safe recovery"));
            }
            let mode = pre["mode"]
                .as_u64()
                .and_then(|mode| u32::try_from(mode).ok())
                .ok_or_else(|| invalid("durable preimage mode invalid"))?;
            replace_payload(&target, &backup, mode)?;
            let (_, restored) = read_regular(&target, Some(repo_root))?;
            if restored != pre {
                return Err(invalid("recovered preimage verification failed"));
            }
        }
        journal["phase"] = json!("recovered_rolled_back");
        journal["recovery_acceptance_eligible"] = json!(false);
        atomic_json(&journal_path, &journal)?;
        scan.recovered.push(journal_path);
    }
    Ok(())
}

/// Run the owner-side recovery and write the private report. Returns the
/// bash verdict token: `not_applicable`, `docgen_transaction_recovered_retry_required`
/// or `docgen_transaction_recovery_failed`.
pub fn recover(
    flights: &Path,
    repo_root: &Path,
    report_path: &Path,
    valid_publication: &mut dyn FnMut(&Path, &Value) -> io::Result<bool>,
) -> &'static str {
    let mut state = Scan {
        recovered: Vec::new(),
        finalized: Vec::new(),
    };
    let outcome = scan(flights, repo_root, valid_publication, &mut state);
    if outcome.is_ok() && state.recovered.is_empty() && state.finalized.is_empty() {
        return NOT_APPLICABLE;
    }
    let mut report = json!({"schema":REPORT_SCHEMA,"status":"done","blocked":false,"blocking_reason":NOT_APPLICABLE,
        "recovered_transactions":state.recovered,"finalized_transactions":state.finalized,
        "acceptance_eligible":false,"release_proof":false});
    match outcome {
        Ok(()) if !state.recovered.is_empty() => {
            report["status"] = json!("awaiting_review");
            report["blocked"] = json!(true);
            report["blocking_reason"] = json!(RETRY_REQUIRED);
        }
        Ok(()) => {}
        Err(error) => {
            report["status"] = json!("awaiting_review");
            report["blocked"] = json!(true);
            report["blocking_reason"] = json!(FAILED);
            report["error_class"] = json!(format!("{:?}", error.kind()));
            report["error_reason"] = json!(error.to_string());
        }
    }
    if atomic_json(report_path, &report).is_err() {
        return FAILED;
    }
    match report["blocking_reason"].as_str() {
        Some(RETRY_REQUIRED) => RETRY_REQUIRED,
        Some(NOT_APPLICABLE) => NOT_APPLICABLE,
        _ => FAILED,
    }
}

/// The journal's owner directory, `<owner_artifacts>/<action>/<epoch>.<nonce>`,
/// validated as bash `valid_broker_publication` does before it reads anything.
pub struct OwnerPaths {
    pub action: String,
    pub epoch: u64,
    pub nonce: String,
    pub owner: PathBuf,
    pub result: PathBuf,
    pub publication: PathBuf,
    pub terminal: PathBuf,
    pub flight: PathBuf,
}
pub fn owner_paths(
    transaction_root: &Path,
    journal: &Value,
    owner_artifacts_root: &Path,
) -> Option<OwnerPaths> {
    let flight = transaction_root.parent()?.to_path_buf();
    let action = flight.file_name()?.to_str()?.to_string();
    let publication = journal["broker_publication_path"].as_str().unwrap_or("");
    let result = journal["broker_result_path"].as_str().unwrap_or("");
    let recorded_root = journal["broker_owner_artifacts_root"]
        .as_str()
        .unwrap_or("");
    if publication.is_empty() || result.is_empty() || recorded_root.is_empty() {
        return None;
    }
    let result = abspath(result).ok()?;
    let publication = abspath(publication).ok()?;
    let recorded_root = abspath(recorded_root).ok()?;
    let owner = result.parent()?.to_path_buf();
    let component = owner.file_name()?.to_str()?;
    let (epoch, nonce) = component.split_once('.')?;
    if epoch.is_empty()
        || epoch.starts_with('0')
        || !epoch.bytes().all(|byte| byte.is_ascii_digit())
        || !data::hex64(nonce)
        || recorded_root != data::normalized(owner_artifacts_root).ok()?
        || owner.parent() != Some(recorded_root.join(&action).as_path())
        || result != owner.join("result.json")
        || publication != owner.join("publication.json")
    {
        return None;
    }
    Some(OwnerPaths {
        epoch: epoch.parse().ok()?,
        nonce: nonce.to_string(),
        terminal: owner.join("terminal.json"),
        action,
        owner,
        result,
        publication,
        flight,
    })
}

/// Read one owner record as bash does, parsed. `None` is an invalid
/// publication (bash catches every exception as `False`).
pub fn owner_record(path: &Path, owner: &Path) -> Option<(Vec<u8>, Value)> {
    let (bytes, _) = read_regular(path, Some(owner)).ok()?;
    let value = serde_json::from_slice(&bytes).ok()?;
    Some((bytes, value))
}

/// The structural part of bash `valid_broker_publication` that does not
/// depend on the process custody implementation: publication, TerminalV2
/// envelope, result, stage receipt and transition receipt bindings. The
/// caller has already validated the owner custody and native diagnostic.
pub fn publication_bindings_valid(
    paths: &OwnerPaths,
    journal: &Value,
    terminal: &Value,
    native_reference: &Value,
    capsule_reference: &Value,
) -> bool {
    let Some((publication_bytes, publication)) = owner_record(&paths.publication, &paths.owner)
    else {
        return false;
    };
    let Some((result_bytes, result)) = owner_record(&paths.result, &paths.owner) else {
        return false;
    };
    let result_digest = fsio::sha256_label(&result_bytes);
    let publication_digest = fsio::sha256_label(&publication_bytes);
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let transition = &result["authorized_source_transition"];
    let stage_reference = &result["docgen_stage_publish"];
    let epoch = paths.epoch;
    let nonce = paths.nonce.as_str();
    let action = paths.action.as_str();
    if publication["schema"] != "kagiroi.build_flight_broker.publication.v2"
        || publication["contract"] != "BuildFlightBrokerPublicationV2"
        || publication["role"] != "provisional"
        || publication["complete"] != false
        || publication["acceptance_eligible"] != false
        || publication["release_proof"] != false
        || publication["result_path"]
            .as_str()
            .map(|path| realpath(Path::new(path)))
            != Some(realpath(&paths.result))
        || publication["result_digest"] != result_digest
        || publication["terminal_path"] != text(&paths.terminal)
        || terminal["schema"] != "kagiroi.build_flight_broker.terminal.v2"
        || terminal["contract"] != "BuildFlightBrokerTerminalV2"
        || terminal["role"] != "owner"
        || terminal["action_id"] != action
        || terminal["lease_epoch"] != epoch
        || terminal["owner_nonce"] != nonce
        || terminal["owner_artifacts"]
            != json!({"required":true,"result_path":text(&paths.result),"result_digest":result_digest,
                "publication_path":text(&paths.publication),"publication_digest":publication_digest})
        || terminal["adopted_owner_terminal"] != json!({"required":false,"path":"","digest":""})
        || terminal["diagnostics"] != json!([native_reference])
        || terminal["snapshot_manifest"] != json!({"required":false,"path":"","digest":""})
        || terminal["captured_stdout_control_terminal"]
            != json!({"required":false,"path":"","digest":"","transaction_identity":""})
        || terminal["wrapper_capsule_custody"] != *capsule_reference
        || terminal["verdict"]
            != json!({"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
        || terminal["complete"] != true
        || terminal["acceptance_eligible"] != false
        || terminal["release_proof"] != false
    {
        return false;
    }
    if result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["action_identity"]["digest"] != action
        || result["lease"]["epoch"] != epoch
        || result["lease"]["owner_nonce"] != nonce
        || result["status"] != "done"
        || result["blocked"] != false
        || result["acceptance_eligible"] != false
        || result["publication_complete"] != false
        || result["owner_terminal"] != json!({"path":"","digest":"","adoption_snapshot_digest":""})
        || result["action_identity"]["execution_class"] != "authority-free-local-diagnostic"
        || result["action_identity"]["execution_class_in_identity"] != true
        || result["request_metadata"]["execution_class"] != "authority-free-local-diagnostic"
        || result["request_metadata"]["execution_class_in_action_identity"] != true
        || transition["accepted"] != true
        || transition["contract"] != crate::docgen::CONTRACT
        || stage_reference["status"] != "published"
    {
        return false;
    }
    let stage_path = paths.flight.join("docgen-stage-publish.json");
    let transition_path = paths.flight.join("docgen-source-transition.json");
    if stage_reference["path"]
        .as_str()
        .and_then(|path| abspath(path).ok())
        != Some(stage_path.clone())
        || transition["receipt_path"]
            .as_str()
            .and_then(|path| abspath(path).ok())
            != Some(transition_path.clone())
    {
        return false;
    }
    let after = &result["source_generation"]["after"];
    if publication["source_generation"] != *after
        || terminal["source_generation"] != *after
        || publication["action_id"] != action
        || publication["lease_epoch"] != epoch
        || publication["owner_nonce"] != nonce
        || publication["authorized_transition_contract"] != transition["contract"]
        || publication["authorized_transition_digest"] != transition["receipt_digest"]
    {
        return false;
    }
    let Some((stage_bytes, stage)) = owner_record(&stage_path, &paths.flight) else {
        return false;
    };
    if stage_reference["digest"] != fsio::sha256_hex(&stage_bytes)
        || stage["schema"] != "kagiroi.build_flight_broker.docgen_stage_publish.v1"
        || stage["status"] != "published"
        || stage["published"] != true
        || stage["changed_paths"] != journal["changed_paths"]
    {
        return false;
    }
    let Some((transition_bytes, receipt)) = owner_record(&transition_path, &paths.flight) else {
        return false;
    };
    transition["receipt_digest"] == fsio::sha256_hex(&transition_bytes)
        && receipt["schema"] == "kagiroi.build_flight_broker.docgen_source_transition.v1"
        && receipt["stage_publish_receipt"]["digest"]
            == format!("sha256:{}", fsio::sha256_hex(&stage_bytes))
}

/// The native diagnostic reference bash requires in TerminalV2 and the
/// diagnostic record's own bindings, with the given process custody terminal.
pub fn native_diagnostic_reference(
    paths: &OwnerPaths,
    custody_terminal: &Path,
    custody_digest: &str,
) -> Option<Value> {
    let path = paths
        .owner
        .join("native-same-posix-session-diagnostic.json");
    let (bytes, state) = read_regular(&path, Some(&paths.owner)).ok()?;
    let native: Value = serde_json::from_slice(&bytes).ok()?;
    let replacement = match native["platform"].as_str() {
        Some("macos") => "MacVzExecutionDomainV1",
        Some("linux") => "LinuxCgroupExecutionDomainV1",
        _ => return None,
    };
    let keys = [
        "schema",
        "contract",
        "role",
        "platform",
        "execution_backend",
        "containment_scope",
        "execution_class",
        "descendant_lifetime_complete",
        "escape_observation_complete",
        "non_eligibility_reason",
        "current_caller",
        "replacement_contract",
        "action_id",
        "lease_epoch",
        "owner_nonce",
        "process_custody_terminal_path",
        "process_custody_terminal_digest",
        "complete",
        "acceptance_eligible",
        "local_acceptance_eligible",
        "governed_conversion_input_eligible",
        "release_proof",
    ];
    if state["mode"] != 0o600
        || !data::keys(&native, &keys)
        || native["schema"] != "kagiroi.build_flight_broker.native_execution_diagnostic.v1"
        || native["contract"] != "NativeSamePosixSessionDiagnosticV1"
        || native["role"] != "diagnostic_fallback"
        || native["execution_backend"] != "native_same_posix_session"
        || native["containment_scope"] != "same_posix_session"
        || native["execution_class"] != "authority-free-local-diagnostic"
        || native["descendant_lifetime_complete"] != false
        || native["escape_observation_complete"] != false
        || native["non_eligibility_reason"] != "native_same_posix_session_not_os_containment"
        || native["current_caller"] != "BuildFlightBrokerV1.BuildSingleflightV1"
        || native["replacement_contract"] != replacement
        || native["action_id"] != paths.action.as_str()
        || native["lease_epoch"] != paths.epoch
        || native["owner_nonce"] != paths.nonce.as_str()
        || native["process_custody_terminal_path"] != custody_terminal.to_string_lossy().as_ref()
        || native["process_custody_terminal_digest"] != custody_digest
        || native["complete"] != true
        || native["acceptance_eligible"] != false
        || native["local_acceptance_eligible"] != false
        || native["governed_conversion_input_eligible"] != false
        || native["release_proof"] != false
    {
        return None;
    }
    Some(
        json!({"path":path,"digest":fsio::sha256_label(&bytes),"acceptance_eligible":false,"release_proof":false}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        _temporary: tempfile::TempDir,
        repo: PathBuf,
        flights: PathBuf,
        journal: PathBuf,
        report: PathBuf,
    }

    fn fixture(phase: &str) -> Fixture {
        let temporary = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(temporary.path()).unwrap();
        let repo = base.join("repo");
        let flights = base.join("state/flights");
        let transaction = flights.join("a".repeat(64)).join("docgen-transaction");
        fs::create_dir_all(transaction.join("preimages")).unwrap();
        fs::create_dir_all(repo.join("docs/reference/traceability")).unwrap();
        let relative = crate::docgen::OUTPUTS[0];
        let backup = transaction.join("preimages/doc-index.generated.yaml");
        fs::write(&backup, b"pre\n").unwrap();
        fs::set_permissions(&backup, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(repo.join(relative), b"post\n").unwrap();
        fs::set_permissions(repo.join(relative), fs::Permissions::from_mode(0o644)).unwrap();
        let mut pre = file_state(b"pre\n", 0o644);
        pre["backup_path"] = json!(backup);
        pre["backup_sha256"] = json!(fsio::sha256_hex(b"pre\n"));
        let journal = json!({"schema":JOURNAL_SCHEMA,"phase":phase,"repo_root":repo,
            "broker_result_path":"","broker_publication_path":"","broker_owner_artifacts_root":"",
            "changed_paths":[relative],"replaced_paths":[relative],"pre":{relative:pre},
            "post":{relative:file_state(b"post\n",0o644)},"acceptance_eligible":false,"release_proof":false});
        let path = transaction.join("journal.json");
        atomic_json(&path, &journal).unwrap();
        Fixture {
            report: base.join("state/docgen-recovery-x.json"),
            _temporary: temporary,
            repo,
            flights,
            journal: path,
        }
    }

    fn run(fixture: &Fixture, valid: bool) -> (&'static str, Value, Value) {
        let reason = recover(
            &fixture.flights,
            &fixture.repo,
            &fixture.report,
            &mut |_, _| Ok(valid),
        );
        // A scan that changed nothing leaves no report.
        let report = fs::read(&fixture.report)
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
            .unwrap_or(Value::Null);
        let journal = serde_json::from_slice(&fs::read(&fixture.journal).unwrap()).unwrap();
        (reason, report, journal)
    }

    #[test]
    fn interrupted_publication_rolls_back_to_the_durable_preimage() {
        let fixture = fixture("publishing");
        let (reason, report, journal) = run(&fixture, true);
        assert_eq!(reason, RETRY_REQUIRED);
        assert_eq!(report["recovered_transactions"], json!([fixture.journal]));
        assert_eq!(journal["phase"], "recovered_rolled_back");
        assert_eq!(journal["recovery_acceptance_eligible"], false);
        let target = fixture.repo.join(crate::docgen::OUTPUTS[0]);
        assert_eq!(fs::read(&target).unwrap(), b"pre\n");
        assert_eq!(fs::metadata(&target).unwrap().mode() & 0o7777, 0o644);
        // A closed journal is never revisited.
        fs::remove_file(&fixture.report).unwrap();
        let (again, report, _) = run(&fixture, true);
        assert_eq!((again, report), (NOT_APPLICABLE, Value::Null));
    }

    #[test]
    fn a_valid_pending_publication_is_finalized_without_touching_outputs() {
        let fixture = fixture(PENDING_PUBLICATION);
        let (reason, report, journal) = run(&fixture, true);
        assert_eq!(reason, NOT_APPLICABLE);
        assert_eq!(report["finalized_transactions"], json!([fixture.journal]));
        assert_eq!(journal["phase"], "broker_committed");
        assert_eq!(
            fs::read(fixture.repo.join(crate::docgen::OUTPUTS[0])).unwrap(),
            b"post\n"
        );
    }

    #[test]
    fn an_invalid_pending_publication_is_rolled_back() {
        let fixture = fixture(PENDING_PUBLICATION);
        let (reason, _, journal) = run(&fixture, false);
        assert_eq!(reason, RETRY_REQUIRED);
        assert_eq!(journal["phase"], "recovered_rolled_back");
    }

    #[test]
    fn foreign_bytes_and_drift_are_preserved_and_fail_closed() {
        for (phase, valid) in [("publishing", false), (PENDING_PUBLICATION, true)] {
            let fixture = fixture(phase);
            let target = fixture.repo.join(crate::docgen::OUTPUTS[0]);
            fs::write(&target, b"user work\n").unwrap();
            let before = fs::read(&fixture.journal).unwrap();
            let (reason, report, _) = run(&fixture, valid);
            assert_eq!(reason, FAILED, "{phase}");
            assert_eq!(report["blocked"], true);
            assert!(!report["error_reason"].as_str().unwrap().is_empty());
            assert_eq!(fs::read(&target).unwrap(), b"user work\n");
            assert_eq!(fs::read(&fixture.journal).unwrap(), before);
        }
    }

    #[test]
    fn a_changed_backup_or_unknown_schema_fails_without_effects() {
        let fixture = fixture("prepared");
        let backup = fixture
            .journal
            .with_file_name("preimages/doc-index.generated.yaml");
        fs::write(&backup, b"tampered\n").unwrap();
        let (reason, _, journal) = run(&fixture, false);
        assert_eq!(reason, FAILED);
        assert_eq!(journal["phase"], "prepared");
        assert_eq!(
            fs::read(fixture.repo.join(crate::docgen::OUTPUTS[0])).unwrap(),
            b"post\n"
        );
        let fixture = fixture_with_schema("kagiroi.unknown.v1");
        let (reason, _, _) = run(&fixture, false);
        assert_eq!(reason, FAILED);
    }

    fn fixture_with_schema(schema: &str) -> Fixture {
        let fixture = fixture("prepared");
        let mut journal: Value =
            serde_json::from_slice(&fs::read(&fixture.journal).unwrap()).unwrap();
        journal["schema"] = json!(schema);
        atomic_json(&fixture.journal, &journal).unwrap();
        fixture
    }

    #[test]
    fn a_publication_with_unknown_custody_stops_before_any_effect() {
        let fixture = fixture(PENDING_PUBLICATION);
        let before = fs::read(&fixture.journal).unwrap();
        let reason = recover(
            &fixture.flights,
            &fixture.repo,
            &fixture.report,
            &mut |_, _| Err(invalid("docgen_publication_owner_custody_unknown")),
        );
        assert_eq!(reason, FAILED);
        assert_eq!(fs::read(&fixture.journal).unwrap(), before);
        assert_eq!(
            fs::read(fixture.repo.join(crate::docgen::OUTPUTS[0])).unwrap(),
            b"post\n"
        );
    }

    #[test]
    fn another_repository_and_hidden_flights_are_ignored() {
        let fixture = fixture("publishing");
        let mut journal: Value =
            serde_json::from_slice(&fs::read(&fixture.journal).unwrap()).unwrap();
        journal["repo_root"] = json!("/nonexistent/other-repository");
        atomic_json(&fixture.journal, &journal).unwrap();
        let hidden = fixture.flights.join(".hidden/docgen-transaction");
        fs::create_dir_all(&hidden).unwrap();
        fs::write(hidden.join("journal.json"), b"not json").unwrap();
        let (reason, report, _) = run(&fixture, false);
        assert_eq!((reason, report), (NOT_APPLICABLE, Value::Null));
    }
}
