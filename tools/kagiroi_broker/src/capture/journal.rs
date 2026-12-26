//! A single JournalV2 contract and a resumable journal replacement protocol.
//! Callers hold their exact owner fence. This mechanism grants no authority.
use crate::{fsio, native_recovery::publication::Fixed, protected_data as data};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX: usize = 1 << 20;
const BASE: &[&str] = &[
    "schema",
    "contract",
    "state",
    "transaction_identity",
    "terminal_commit_digest",
    "rollback_complete",
    "rollback_owner_evidence",
    "complete",
    "acceptance_eligible",
    "release_proof",
];
const DIGESTS: &[&str] = &["transaction_digest", "result_digest", "publication_digest"];
const DECISION: &[&str] = &[
    "transaction_digest",
    "result_digest",
    "publication_digest",
    "terminal_commit_file",
];
pub const CORE: &[&str] = &[
    "action_id",
    "lease_epoch",
    "owner_nonce",
    "owner_pid",
    "owner_pid_identity",
    "canonical_path",
    "immutable_payload_path",
    "stage_path",
    "rollback_anchor_path",
    "quarantine_path",
    "old_state",
    "staged_digest",
    "staged_byte_len",
    "result_path",
    "publication_path",
    "owner_terminal_path",
    "result_stage_path",
    "publication_stage_path",
    "owner_terminal_stage_path",
    "result_write_stage_path",
    "publication_write_stage_path",
    "owner_terminal_write_stage_path",
    "journal_path",
    "terminal_commit_path",
    "terminal_stage_path",
    "journal_terminal_stage_path",
    "flights_root",
    "flight_control_root",
    "repo_root",
    "repo_root_device",
    "repo_root_inode",
    "worktree_identity_digest",
    "git_common_dir",
    "git_common_dir_device",
    "git_common_dir_inode",
    "git_common_identity_digest",
    "owner_artifacts_root",
    "owner_evidence_root",
    "rollback_owner_evidence_identity",
];

/// Resolve the current repository authority using the governed Git binary.
pub fn common_root(root: &Path) -> io::Result<PathBuf> {
    let loaded = crate::policy::load_from(root)
        .map_err(|_| data::invalid("native capture policy invalid"))?;
    let runtime = crate::runtime::os_owned_runtime(
        &loaded.policy.preexec.os_owned_runtime,
        &crate::runtime::host_identity().system,
    )
    .ok_or_else(|| data::invalid("native capture governance runtime unavailable"))?;
    let git = crate::gitio::Git::new(&loaded.policy, &runtime.git);
    let raw = git
        .line(root, &["rev-parse", "--git-common-dir"])
        .ok_or_else(|| data::invalid("capture git common root unavailable"))?;
    use std::os::unix::ffi::OsStrExt;
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(&raw));
    fs::canonicalize(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

pub(crate) struct Context<'a> {
    pub paths: &'a super::Paths,
    pub action: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub pid: i64,
    pub birth: &'a str,
    pub common: &'a Path,
    pub worktree_identity: &'a str,
    pub common_identity: &'a str,
}
impl Context<'_> {
    pub fn build(&self, old: &Value, staged_digest: &str, staged_len: u64) -> io::Result<Value> {
        let p = self.paths;
        let (rd, ri) = fsio::device_inode(&p.root)?;
        let (gd, gi) = fsio::device_inode(self.common)?;
        let mut core = json!({"action_id":self.action,"lease_epoch":self.epoch,"owner_nonce":self.nonce,
            "owner_pid":self.pid,"owner_pid_identity":self.birth,"canonical_path":p.canonical_rel,
            "immutable_payload_path":p.payload,"stage_path":p.stage_rel,"rollback_anchor_path":p.anchor_rel,
            "quarantine_path":p.quarantine_rel,"old_state":old,"staged_digest":staged_digest,"staged_byte_len":staged_len,
            "journal_path":p.journal,"terminal_commit_path":p.control,"terminal_stage_path":p.control_stage,
            "journal_terminal_stage_path":p.journal.with_extension("terminal-stage.json"),
            "flights_root":p.flight.parent(),"flight_control_root":p.flight,"repo_root":p.root,
            "repo_root_device":rd,"repo_root_inode":ri,"worktree_identity_digest":self.worktree_identity,
            "git_common_dir":self.common,"git_common_dir_device":gd,"git_common_dir_inode":gi,
            "git_common_identity_digest":self.common_identity,"owner_artifacts_root":p.owner.parent().and_then(Path::parent),
            "owner_evidence_root":p.owner,"rollback_owner_evidence_identity":{
                "contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceIdentityV1",
                "process_custody_root":p.owner.join("native-process-supervision-v1"),
                "terminal_path":p.owner.join("native-process-supervision-v1/supervision-terminal.json")}});
        for (key, name) in [
            ("result_path", "result.json"),
            ("publication_path", "publication.json"),
            ("owner_terminal_path", "terminal.json"),
            ("result_stage_path", ".result.stage.json"),
            ("publication_stage_path", ".publication.stage.json"),
            ("owner_terminal_stage_path", ".terminal.stage.json"),
            ("result_write_stage_path", ".result.write.json"),
            ("publication_write_stage_path", ".publication.write.json"),
            ("owner_terminal_write_stage_path", ".terminal.write.json"),
        ] {
            core[key] = json!(p.owner.join(name));
        }
        Ok(core)
    }
    pub fn validate(&self, value: &Value) -> io::Result<Value> {
        let core = core(value)?;
        let expected = self.build(
            &core["old_state"],
            core["staged_digest"].as_str().unwrap(),
            core["staged_byte_len"].as_u64().unwrap(),
        )?;
        if core != expected {
            return Err(data::invalid("capture_journal_owner_context_mismatch"));
        }
        Ok(core)
    }
}

pub fn valid_old(value: &Value) -> bool {
    *value == json!({"kind":"absent"})
        || (data::keys(
            value,
            &["kind", "digest", "byte_len", "mode", "device", "inode"],
        ) && value["kind"] == "present"
            && data::digest(&value["digest"])
            && value["byte_len"].as_u64().is_some()
            && value["device"].as_u64().is_some()
            && value["inode"].as_u64().is_some_and(|v| v > 0)
            && value["mode"].as_str().is_some_and(|v| {
                v.len() == 4 && u32::from_str_radix(v, 8).is_ok_and(|m| m & 0o022 == 0)
            }))
}

pub fn rollback_evidence(core: &Value, complete: bool, digest: &str) -> Value {
    let identity = &core["rollback_owner_evidence_identity"];
    json!({"contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceV1",
        "state":if complete {"complete"} else {"pending"},
        "process_custody_root":identity["process_custody_root"],"terminal_path":identity["terminal_path"],
        "terminal_digest":digest,"non_custody_cleanup_complete":complete,"complete":complete,
        "acceptance_eligible":false,"release_proof":false})
}

pub fn core(value: &Value) -> io::Result<Value> {
    let state = value["state"]
        .as_str()
        .ok_or_else(|| data::invalid("capture_journal_state_missing"))?;
    let decided = matches!(state, "commit_ready" | "terminal");
    if !matches!(
        state,
        "preparing" | "prepared" | "published" | "commit_ready" | "terminal" | "rolled_back"
    ) || value["schema"] != "kagiroi.build_flight_broker.captured_stdout_journal.v2"
        || value["contract"] != "BuildFlightBrokerV1.CapturedStdoutJournalV2"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
    {
        return Err(data::invalid("capture_journal_envelope_invalid"));
    }
    let keys = CORE
        .iter()
        .chain(BASE)
        .chain(if decided { DECISION } else { &[] })
        .copied()
        .collect::<Vec<_>>();
    if !data::keys(value, &keys) {
        return Err(data::invalid("capture_journal_fields_invalid"));
    }
    let core = Value::Object(
        CORE.iter()
            .map(|key| ((*key).to_string(), value[*key].clone()))
            .collect(),
    );
    let old = &core["old_state"];
    let identity = &core["rollback_owner_evidence_identity"];
    if !valid_old(old)
        || !data::digest(&core["staged_digest"])
        || !core["staged_byte_len"].as_u64().is_some_and(|v| v > 0)
        || !core["action_id"].as_str().is_some_and(data::hex64)
        || !core["owner_nonce"].as_str().is_some_and(data::hex64)
        || !core["owner_pid_identity"].as_str().is_some_and(data::hex64)
        || !core["lease_epoch"].as_u64().is_some_and(|v| v > 0)
        || !core["owner_pid"]
            .as_u64()
            .is_some_and(|v| v > 1 && v <= i32::MAX as u64)
        || !data::keys(
            identity,
            &["contract", "process_custody_root", "terminal_path"],
        )
        || identity["contract"] != "BuildFlightBrokerV1.RollbackOwnerEvidenceIdentityV1"
        || value["transaction_identity"]
            != fsio::sha256_label(fsio::canonical_json(&core).as_bytes())
        || value["complete"] != matches!(state, "terminal" | "rolled_back")
        || value["rollback_complete"] != (state == "rolled_back")
    {
        return Err(data::invalid("capture_journal_core_invalid"));
    }
    if state == "rolled_back" {
        let digest = value["rollback_owner_evidence"]["terminal_digest"]
            .as_str()
            .unwrap_or("");
        if !data::digest(&json!(digest))
            || value["rollback_owner_evidence"] != rollback_evidence(&core, true, digest)
        {
            return Err(data::invalid("capture_journal_rollback_evidence_invalid"));
        }
    } else if value["rollback_owner_evidence"] != rollback_evidence(&core, false, "") {
        return Err(data::invalid("capture_journal_pending_rollback_invalid"));
    }
    if decided {
        if !data::digest(&value["terminal_commit_digest"])
            || DIGESTS.iter().any(|key| !data::digest(&value[*key]))
            || commit_file(value).is_err()
        {
            return Err(data::invalid("capture_journal_decision_invalid"));
        }
    } else if value["terminal_commit_digest"] != "" {
        return Err(data::invalid("capture_journal_undecided_digest_present"));
    }
    Ok(core)
}

pub(crate) fn commit_file(value: &Value) -> io::Result<crate::native_resources::PreparedFile> {
    let path = value["terminal_stage_path"]
        .as_str()
        .ok_or_else(|| data::invalid("capture_journal_control_path_missing"))?;
    crate::native_resources::PreparedFile::from_value(
        &value["terminal_commit_file"],
        Path::new(path),
    )
}

fn transition(old: &Value, next: &Value) -> io::Result<()> {
    if core(old)? != core(next)? {
        return Err(data::invalid("capture_journal_core_changed"));
    }
    if matches!(old["state"].as_str(), Some("commit_ready" | "terminal"))
        && std::iter::once("terminal_commit_digest")
            .chain(DECISION.iter().copied())
            .any(|key| old[key] != next[key])
    {
        return Err(data::invalid("capture_journal_decision_changed"));
    }
    let edge = (
        old["state"].as_str().unwrap(),
        next["state"].as_str().unwrap(),
    );
    if old == next
        || matches!(
            edge,
            ("preparing", "prepared")
                | ("prepared", "published")
                | ("published", "commit_ready")
                | ("commit_ready", "terminal")
                | ("preparing" | "prepared" | "published", "rolled_back")
        )
    {
        Ok(())
    } else {
        Err(data::invalid("capture_journal_transition_forbidden"))
    }
}

struct Slots {
    root: Directory,
    path: PathBuf,
    plan: Fixed,
    candidate: Fixed,
    install: Fixed,
}
impl Slots {
    fn new(path: &Path) -> io::Result<Self> {
        let root = Directory::private(
            path.parent()
                .ok_or_else(|| data::invalid("capture_journal_parent_missing"))?,
        )?;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| data::invalid("capture_journal_filename_invalid"))?;
        Ok(Self {
            plan: Fixed::new(&root.path, &format!("{name}.update-plan.json"))?,
            candidate: Fixed::new(&root.path, &format!("{name}.update-candidate.json"))?,
            install: Fixed::new(&root.path, &format!("{name}.update-install.json"))?,
            root,
            path: path.into(),
        })
    }
}

fn file_id(blob: &Blob) -> io::Result<Value> {
    let metadata = fs::symlink_metadata(&blob.path)?;
    let birth = metadata
        .created()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| data::invalid("capture_journal_file_creation_invalid"))?;
    if !blob.unchanged() {
        return Err(data::invalid("capture_journal_file_changed"));
    }
    Ok(
        json!({"device":metadata.dev(),"inode":metadata.ino(),"uid":metadata.uid(),"mode":metadata.mode(),
        "size":metadata.size(),"mtime":[metadata.mtime(),metadata.mtime_nsec()],
        "created_unix_ns":u64::try_from(birth.as_nanos()).map_err(|_| data::invalid("capture_journal_creation_overflow"))?}),
    )
}
fn encoded(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
fn decode(value: &Value, path: &Path) -> io::Result<Vec<u8>> {
    if !data::keys(value, &["path", "digest", "payload_b64"])
        || value["path"] != path.to_string_lossy().as_ref()
    {
        return Err(data::invalid("capture_journal_payload_reference_invalid"));
    }
    let b64 = value["payload_b64"]
        .as_str()
        .filter(|s| s.len() <= (MAX + 2) / 3 * 4)
        .ok_or_else(|| data::invalid("capture_journal_payload_unbounded"))?;
    let bytes = STANDARD
        .decode(b64)
        .map_err(|_| data::invalid("capture_journal_payload_encoding_invalid"))?;
    if bytes.len() > MAX
        || STANDARD.encode(&bytes) != b64
        || value["digest"] != fsio::sha256_label(&bytes)
        || data::encode(&data::unique_json(&bytes)?) != bytes
    {
        return Err(data::invalid("capture_journal_payload_invalid"));
    }
    Ok(bytes)
}
fn make_plan(slots: &Slots, old: &Blob, next: &[u8]) -> io::Result<Value> {
    transition(&old.json()?, &data::unique_json(next)?)?;
    Ok(
        json!({"schema":"kagiroi.build_broker.capture_journal_update.v1","contract":"NativeCaptureJournalUpdateV1",
        "old":encoded(&slots.path, &old.bytes),"old_identity":file_id(old)?,"new":encoded(&slots.path,next),
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
    )
}
fn parse_plan(slots: &Slots, value: &Value) -> io::Result<(Vec<u8>, Vec<u8>)> {
    if !data::keys(
        value,
        &[
            "schema",
            "contract",
            "old",
            "old_identity",
            "new",
            "role",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || value["schema"] != "kagiroi.build_broker.capture_journal_update.v1"
        || value["contract"] != "NativeCaptureJournalUpdateV1"
        || value["role"] != "diagnostic_fallback"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["direct_merge"] != false
    {
        return Err(data::invalid("capture_journal_update_plan_invalid"));
    }
    if !valid_file_id(&value["old_identity"]) {
        return Err(data::invalid("capture_journal_old_identity_invalid"));
    }
    let old = decode(&value["old"], &slots.path)?;
    let new = decode(&value["new"], &slots.path)?;
    transition(&data::unique_json(&old)?, &data::unique_json(&new)?)?;
    if data::unique_json(&old)?["journal_path"] != slots.path.to_string_lossy().as_ref() {
        return Err(data::invalid("capture_journal_plan_path_mismatch"));
    }
    Ok((old, new))
}

fn valid_file_id(value: &Value) -> bool {
    data::keys(
        value,
        &[
            "device",
            "inode",
            "uid",
            "mode",
            "size",
            "mtime",
            "created_unix_ns",
        ],
    ) && value["device"].as_u64().is_some()
        && value["inode"].as_u64().is_some_and(|v| v > 0)
        && value["uid"] == unsafe { libc::geteuid() }
        && value["mode"] == (libc::S_IFREG | 0o600)
        && value["size"].as_u64().is_some_and(|v| v <= MAX as u64)
        && value["created_unix_ns"].as_u64().is_some_and(|v| v > 0)
        && value["mtime"].as_array().is_some_and(|v| {
            v.len() == 2
                && v[0].as_i64().is_some()
                && v[1]
                    .as_i64()
                    .is_some_and(|v| (0..1_000_000_000).contains(&v))
        })
}

fn canonical(bytes: &[u8]) -> io::Result<Value> {
    let value = data::unique_json(bytes)?;
    if data::encode(&value) != bytes {
        return Err(data::invalid("capture_journal_noncanonical_record"));
    }
    Ok(value)
}

fn pending(slots: &Slots) -> io::Result<Option<Value>> {
    let plan = slots.plan.candidate()?.map(|v| canonical(&v)).transpose()?;
    let install = slots
        .install
        .candidate()?
        .map(|v| canonical(&v))
        .transpose()?;
    if let Some(install) = install {
        if !data::keys(&install, &["schema", "plan", "new_identity"])
            || install["schema"] != "kagiroi.build_broker.capture_journal_install.v1"
            || !valid_file_id(&install["new_identity"])
            || plan.as_ref().is_some_and(|p| *p != install["plan"])
        {
            return Err(data::invalid("capture_journal_install_invalid"));
        }
        parse_plan(slots, &install["plan"])?;
        Ok(Some(install["plan"].clone()))
    } else {
        if let Some(value) = &plan {
            parse_plan(slots, value)?;
        }
        Ok(plan)
    }
}

pub fn pending_commit(path: &Path) -> io::Result<bool> {
    let slots = Slots::new(path)?;
    pending(&slots)?
        .map(|value| {
            let (_, new) = parse_plan(&slots, &value)?;
            Ok(matches!(
                data::unique_json(&new)?["state"].as_str(),
                Some("commit_ready" | "terminal")
            ))
        })
        .unwrap_or(Ok(false))
}

fn drive(
    slots: &Slots,
    value: &Value,
    fence: &mut impl FnMut() -> io::Result<()>,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<Value> {
    let (old, new) = parse_plan(slots, value)?;
    fence()?;
    let install_candidate = slots.install.candidate()?;
    let installed = if let Some(bytes) = install_candidate {
        let record = canonical(&bytes)?;
        if !data::keys(&record, &["schema", "plan", "new_identity"])
            || record["schema"] != "kagiroi.build_broker.capture_journal_install.v1"
            || record["plan"] != *value
            || !valid_file_id(&record["new_identity"])
        {
            return Err(data::invalid("capture_journal_install_plan_mismatch"));
        }
        slots.install.publish(&bytes, fence)?
    } else {
        let current = Blob::read(&slots.path, MAX, Some(0o600))?;
        if current.bytes != old || file_id(&current)? != value["old_identity"] {
            return Err(data::invalid("capture_journal_preimage_changed"));
        }
        let candidate = slots.candidate.publish(&new, fence)?;
        edge("candidate_ready")?;
        let record = json!({"schema":"kagiroi.build_broker.capture_journal_install.v1","plan":value,"new_identity":file_id(&candidate)?});
        slots.install.publish(&data::encode(&record), fence)?
    };
    edge("install_ready")?;
    let record = installed.json()?;
    let observed = Blob::read(&slots.path, MAX, Some(0o600))?;
    if observed.bytes == old && file_id(&observed)? == value["old_identity"] {
        let candidate = Blob::read(&slots.candidate.path, MAX, Some(0o600))?;
        if candidate.bytes != new || file_id(&candidate)? != record["new_identity"] {
            return Err(data::invalid("capture_journal_candidate_changed"));
        }
    } else if observed.bytes != new
        || file_id(&observed)? != record["new_identity"]
        || slots.candidate.candidate()?.is_some()
    {
        return Err(data::invalid("capture_journal_install_frontier_invalid"));
    }
    // The install record is self-contained before the first intent is retired.
    if let Some(bytes) = slots.plan.candidate()? {
        if bytes != data::encode(value) {
            return Err(data::invalid("capture_journal_update_plan_changed"));
        }
        let plan = slots.plan.publish(&bytes, fence)?;
        if !plan.unchanged() {
            return Err(data::invalid("capture_journal_update_plan_changed"));
        }
        fs::remove_file(&plan.path)?;
        fsio::fsync_dir(&slots.root.path)?;
    }
    edge("plan_retired")?;
    fence()?;
    if !installed.unchanged() || !slots.root.unchanged() {
        return Err(data::invalid("capture_journal_install_changed"));
    }
    let current = Blob::read(&slots.path, MAX, Some(0o600))?;
    if current.bytes == old && file_id(&current)? == value["old_identity"] {
        let candidate = Blob::read(&slots.candidate.path, MAX, Some(0o600))?;
        if candidate.bytes != new || file_id(&candidate)? != record["new_identity"] {
            return Err(data::invalid("capture_journal_candidate_changed"));
        }
        fence()?;
        if !current.unchanged() || !candidate.unchanged() || !installed.unchanged() {
            return Err(data::invalid("capture_journal_swap_inputs_changed"));
        }
        fs::rename(&candidate.path, &slots.path)?;
        edge("journal_replaced")?;
        fsio::fsync_dir(&slots.root.path)?;
    } else if current.bytes != new || file_id(&current)? != record["new_identity"] {
        return Err(data::invalid("capture_journal_replacement_foreign"));
    }
    if slots.candidate.candidate()?.is_some() {
        return Err(data::invalid("capture_journal_candidate_reappeared"));
    }
    edge("journal_durable")?;
    fence()?;
    let current = Blob::read(&slots.path, MAX, Some(0o600))?;
    if current.bytes != new
        || file_id(&current)? != record["new_identity"]
        || !installed.unchanged()
    {
        return Err(data::invalid("capture_journal_install_completion_changed"));
    }
    fs::remove_file(&installed.path)?;
    fsio::fsync_dir(&slots.root.path)?;
    edge("install_retired")?;
    fence()?;
    current.json()
}

pub fn resume(
    path: &Path,
    expected_core: &Value,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Option<Value>> {
    let slots = Slots::new(path)?;
    if let Some(value) = pending(&slots)? {
        let (old, _) = parse_plan(&slots, &value)?;
        if core(&data::unique_json(&old)?)? != *expected_core {
            return Err(data::invalid("capture_journal_pending_core_mismatch"));
        }
        drive(&slots, &value, fence, &mut |_| Ok(())).map(Some)
    } else if slots.candidate.candidate()?.is_some() {
        Err(data::invalid("capture_journal_unplanned_candidate"))
    } else {
        Ok(None)
    }
}

pub fn present(path: &Path) -> io::Result<bool> {
    let slots = Slots::new(path)?;
    let initial = Fixed::new(
        &slots.root.path,
        path.file_name().unwrap().to_str().unwrap(),
    )?;
    Ok(initial.candidate()?.is_some()
        || slots.plan.candidate()?.is_some()
        || slots.install.candidate()?.is_some()
        || slots.candidate.candidate()?.is_some())
}

/// Observe a complete durable transition without performing it. An install
/// intent is already a decision, even before its canonical journal rename.
pub fn frontier(path: &Path) -> io::Result<Value> {
    let slots = Slots::new(path)?;
    let first = Fixed::new(
        &slots.root.path,
        path.file_name().unwrap().to_str().unwrap(),
    )?;
    let bytes = first
        .candidate()?
        .ok_or_else(|| data::invalid("capture_journal_frontier_missing"))?;
    let current = canonical(&bytes)?;
    core(&current)?;
    if let Some(value) = pending(&slots)? {
        let (old, next) = parse_plan(&slots, &value)?;
        if bytes != old && bytes != next {
            return Err(data::invalid("capture_journal_frontier_changed"));
        }
        canonical(&next)
    } else if slots.candidate.candidate()?.is_some() {
        Err(data::invalid("capture_journal_unplanned_candidate"))
    } else {
        Ok(current)
    }
}

pub fn require_settled(path: &Path) -> io::Result<()> {
    let slots = Slots::new(path)?;
    let name = path.file_name().unwrap().to_str().unwrap();
    if pending(&slots)?.is_some()
        || slots.candidate.candidate()?.is_some()
        || [format!(".{name}.stage"), format!(".{name}.write")]
            .iter()
            .any(|name| fsio::lexists(&slots.root.path.join(name)))
    {
        return Err(data::invalid("capture_journal_transition_incomplete"));
    }
    Ok(())
}

pub fn write(path: &Path, current: Option<&Value>, next: &Value) -> io::Result<()> {
    write_with(path, current, next, &mut |_| Ok(()))
}
pub fn write_guarded(
    path: &Path,
    current: Option<&Value>,
    next: &Value,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    write_inner(path, current, next, fence, &mut |_| Ok(()))
}
fn write_with(
    path: &Path,
    current: Option<&Value>,
    next: &Value,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    write_inner(path, current, next, &mut || Ok(()), edge)
}
fn write_inner(
    path: &Path,
    current: Option<&Value>,
    next: &Value,
    owner_fence: &mut impl FnMut() -> io::Result<()>,
    edge: &mut impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    core(next)?;
    let slots = Slots::new(path)?;
    let mut fence = || {
        owner_fence()?;
        if slots.root.unchanged() {
            Ok(())
        } else {
            Err(data::invalid("capture_journal_directory_changed"))
        }
    };
    if let Some(saved) = pending(&slots)? {
        let (old, new) = parse_plan(&slots, &saved)?;
        if current.map(data::encode).as_ref() != Some(&old) || data::encode(next) != new {
            return Err(data::invalid("capture_journal_pending_other_transition"));
        }
        drive(&slots, &saved, &mut fence, edge)?;
        return Ok(());
    }
    if slots.candidate.candidate()?.is_some() {
        return Err(data::invalid("capture_journal_unplanned_candidate"));
    }
    let Some(current) = current else {
        if next["state"] != "preparing" {
            return Err(data::invalid("capture_journal_initial_state_invalid"));
        }
        let first = Fixed::new(
            &slots.root.path,
            path.file_name().unwrap().to_str().unwrap(),
        )?;
        first.publish(&data::encode(next), &mut fence)?;
        return Ok(());
    };
    let old = Blob::read(path, MAX, Some(0o600))?;
    if old.bytes == data::encode(next) {
        transition(current, next)?;
        return Ok(()); // Lost return after the install record was retired.
    }
    if old.bytes != data::encode(current) {
        return Err(data::invalid("capture_journal_live_preimage_changed"));
    }
    let value = make_plan(&slots, &old, &data::encode(next))?;
    slots.plan.publish(&data::encode(&value), &mut fence)?;
    edge("plan_ready")?;
    drive(&slots, &value, &mut fence, edge)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fixture() -> (tempfile::TempDir, PathBuf, Value) {
        let temporary = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temporary.path()).unwrap().join("flight");
        fsio::create_private_dirs(&root).unwrap();
        let path = root.join("fixture.journal.json");
        let mut c = Value::Object(
            CORE.iter()
                .map(|key| ((*key).to_string(), json!("fixture")))
                .collect(),
        );
        c["action_id"] = json!("a".repeat(64));
        c["owner_nonce"] = json!("b".repeat(64));
        c["owner_pid_identity"] = json!("c".repeat(64));
        c["owner_pid"] = json!(std::process::id());
        c["lease_epoch"] = json!(1);
        c["old_state"] = json!({"kind":"absent"});
        c["staged_digest"] = json!(fsio::sha256_label(b"fixture"));
        c["staged_byte_len"] = json!(7);
        c["journal_path"] = json!(path);
        c["terminal_stage_path"] = json!(root.join("control-stage.json"));
        c["rollback_owner_evidence_identity"] = json!({"contract":"BuildFlightBrokerV1.RollbackOwnerEvidenceIdentityV1",
            "process_custody_root":root.join("custody"),"terminal_path":root.join("custody/terminal.json")});
        let mut value = c.clone();
        value["schema"] = json!("kagiroi.build_flight_broker.captured_stdout_journal.v2");
        value["contract"] = json!("BuildFlightBrokerV1.CapturedStdoutJournalV2");
        value["state"] = json!("preparing");
        value["transaction_identity"] =
            json!(fsio::sha256_label(fsio::canonical_json(&c).as_bytes()));
        value["terminal_commit_digest"] = json!("");
        value["rollback_complete"] = json!(false);
        value["rollback_owner_evidence"] = rollback_evidence(&c, false, "");
        value["complete"] = json!(false);
        value["acceptance_eligible"] = json!(false);
        value["release_proof"] = json!(false);
        write(&path, None, &value).unwrap();
        (temporary, path, value)
    }

    fn bind_control(value: &mut Value) {
        let path = Path::new(value["terminal_stage_path"].as_str().unwrap());
        fs::write(path, b"fixture control").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        let file = fs::File::open(path).unwrap();
        let binding = crate::native_resources::PreparedFile::observe_existing(path, &file).unwrap();
        value["terminal_commit_file"] = serde_json::to_value(binding).unwrap();
    }

    #[test]
    fn every_interrupted_journal_update_edge_resumes_the_same_bytes() {
        for stop in [
            "plan_ready",
            "candidate_ready",
            "install_ready",
            "plan_retired",
            "journal_replaced",
            "journal_durable",
            "install_retired",
        ] {
            let (_temporary, path, old) = fixture();
            let mut next = old.clone();
            next["state"] = json!("prepared");
            let failure = write_with(&path, Some(&old), &next, &mut |edge| {
                if edge == stop {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture interruption",
                    ))
                } else {
                    Ok(())
                }
            });
            assert_eq!(
                failure.unwrap_err().kind(),
                io::ErrorKind::Interrupted,
                "{stop}"
            );
            resume(&path, &core(&old).unwrap(), &mut || Ok(())).unwrap();
            write(&path, Some(&old), &next).unwrap();
            assert_eq!(fs::read(&path).unwrap(), data::encode(&next), "{stop}");
            let slots = Slots::new(&path).unwrap();
            assert!(pending(&slots).unwrap().is_none());
            assert!(slots.candidate.candidate().unwrap().is_none());
        }
    }

    #[test]
    fn same_bytes_foreign_old_or_candidate_inode_never_installs() {
        for stop in ["plan_ready", "install_ready"] {
            let (_temporary, path, old) = fixture();
            let mut next = old.clone();
            next["state"] = json!("prepared");
            write_with(&path, Some(&old), &next, &mut |edge| {
                if edge == stop {
                    Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        "fixture interruption",
                    ))
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            let slots = Slots::new(&path).unwrap();
            let target = if stop == "plan_ready" {
                path.clone()
            } else {
                slots.candidate.path.clone()
            };
            let bytes = fs::read(&target).unwrap();
            fs::rename(&target, target.with_extension("fixture-original")).unwrap();
            fs::write(&target, &bytes).unwrap();
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(resume(&path, &core(&old).unwrap(), &mut || Ok(())).is_err());
            assert_eq!(fs::read(&target).unwrap(), bytes);
            assert_eq!(fs::read(&path).unwrap(), data::encode(&old));
            assert!(slots.plan.candidate().unwrap().is_some());
        }
    }

    #[test]
    fn terminal_transition_cannot_rebind_a_durable_commit_decision() {
        let (_temporary, path, mut old) = fixture();
        for state in ["prepared", "published"] {
            let mut next = old.clone();
            next["state"] = json!(state);
            write(&path, Some(&old), &next).unwrap();
            old = next;
        }
        let mut decided = old.clone();
        decided["state"] = json!("commit_ready");
        for key in [
            "terminal_commit_digest",
            "transaction_digest",
            "result_digest",
            "publication_digest",
        ] {
            decided[key] = json!(fsio::sha256_label(key.as_bytes()));
        }
        bind_control(&mut decided);
        write(&path, Some(&old), &decided).unwrap();
        let before = fs::read(&path).unwrap();
        for key in [
            "terminal_commit_digest",
            "transaction_digest",
            "result_digest",
            "publication_digest",
        ] {
            let mut changed = decided.clone();
            changed["state"] = json!("terminal");
            changed["complete"] = json!(true);
            changed[key] = json!(fsio::sha256_label(b"different decision"));
            assert!(write(&path, Some(&decided), &changed).is_err(), "{key}");
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        let mut rebound_file = decided.clone();
        rebound_file["state"] = json!("terminal");
        rebound_file["complete"] = json!(true);
        let inode = rebound_file["terminal_commit_file"]["identity"]["inode"]
            .as_u64()
            .unwrap();
        rebound_file["terminal_commit_file"]["identity"]["inode"] = json!(inode + 1);
        assert!(
            core(&rebound_file).is_ok(),
            "well-formed foreign control identity"
        );
        assert!(write(&path, Some(&decided), &rebound_file).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        let mut legacy = decided.clone();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("terminal_commit_file");
        assert!(core(&legacy).is_err(), "no old decision record fallback");
        let mut terminal = decided.clone();
        terminal["state"] = json!("terminal");
        terminal["complete"] = json!(true);
        write(&path, Some(&decided), &terminal).unwrap();
    }

    #[test]
    fn durable_commit_intent_forbids_a_rollback_before_the_journal_rename() {
        let (_temporary, path, mut old) = fixture();
        for state in ["prepared", "published"] {
            let mut next = old.clone();
            next["state"] = json!(state);
            write(&path, Some(&old), &next).unwrap();
            old = next;
        }
        let mut next = old.clone();
        next["state"] = json!("commit_ready");
        for key in [
            "terminal_commit_digest",
            "transaction_digest",
            "result_digest",
            "publication_digest",
        ] {
            next[key] = json!(fsio::sha256_label(key.as_bytes()));
        }
        bind_control(&mut next);
        write_with(&path, Some(&old), &next, &mut |edge| {
            if edge == "plan_ready" {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "fixture interruption",
                ))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(pending_commit(&path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), data::encode(&old));
        let mut rollback = old.clone();
        rollback["state"] = json!("rolled_back");
        rollback["complete"] = json!(true);
        rollback["rollback_complete"] = json!(true);
        rollback["rollback_owner_evidence"] =
            rollback_evidence(&core(&old).unwrap(), true, &fsio::sha256_label(b"custody"));
        assert!(write(&path, Some(&old), &rollback).is_err());
        resume(&path, &core(&old).unwrap(), &mut || Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), data::encode(&next));
    }
}
