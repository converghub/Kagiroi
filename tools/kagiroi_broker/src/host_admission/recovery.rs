//! Settle original diagnostic leaves after validating the owner terminal and
//! the specific session that covered each allocation.
use super::*;

// Only settle existing reservations. Do not authorize new ones.
const SCHEMA: &str = "kagiroi.host_ram.feedback_plan_attestation.v1";
const MAX_ATTESTATION_BYTES: usize = 8 << 20;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanReference {
    pub(super) path: PathBuf,
    pub(super) digest: String,
    pub(super) identity: data::Identity,
}
impl PlanReference {
    /// Historical retirement only: verifies the original immutable observation,
    /// not current input freshness and never permission to begin new work.
    pub(super) fn historical_blob(&self, binding: &Binding) -> io::Result<data::Blob> {
        if self.path
            != binding
                .owner_root
                .join("host-admission-feedback-plan.v1.json")
        {
            return Err(invalid("feedback_recovery_plan_path_mismatch"));
        }
        let blob = data::Blob::read(&self.path, MAX_ATTESTATION_BYTES, Some(0o600))?;
        let record = blob.json()?;
        let mut original = binding.clone();
        original.feedback_plan = None;
        if !data::keys(
            &record,
            &[
                "schema",
                "binding",
                "base_commit",
                "base_source_generation",
                "git",
                "controller",
                "manifest_digest",
                "changed_paths",
                "selection",
                "selection_digest",
                "contracts",
                "inputs",
                "resource_kind",
                "max_controller_bytes",
                "max_attestation_bytes",
                "acceptance_eligible",
                "release_proof",
            ],
        ) || blob.identity != self.identity
            || blob.digest != self.digest
            || record["schema"] != SCHEMA
            || record["binding"] != serde_json::to_value(original).unwrap()
            || record["resource_kind"] != "source_json_contract"
            || record["acceptance_eligible"] != false
            || record["release_proof"] != false
        {
            return Err(invalid("feedback_recovery_original_plan_changed"));
        }
        Ok(blob)
    }
}

// One retained, already failed diagnostic flight created before the central
// result renderer copied FrozenRequirement. This is a historical reader only;
// new/unknown records cannot use it. Remove after this named owner is retired
// and its original evidence no longer needs forward-recovery validation.
const LEGACY_ACTIVE: &str =
    "sha256:27ac6cde1331f49addcaf6b8f08d63d8839b5cb7f54673e63f2af67afd10b7bb";
const LEGACY_RESULT: &str =
    "sha256:0e23b63df680306c6b3c9f8a43f95e305e28cd0a3fa97722270e926a1ea019ee";
fn legacy_missing_key_shape(
    active_digest: &str,
    result_digest: &str,
    seed: &Value,
    result: &Value,
) -> bool {
    let (Some(seed_fields), Some(fields)) = (seed.as_object(), result.as_object()) else {
        return false;
    };
    active_digest == LEGACY_ACTIVE
        && result_digest == LEGACY_RESULT
        && seed_fields.contains_key(REQUIREMENT_KEY)
        && !fields.contains_key(REQUIREMENT_KEY)
        && fields.len() + 1 == seed_fields.len()
        && fields.keys().all(|k| seed_fields.contains_key(k))
        && result["status"] == "awaiting_review"
        && result["blocked"] == true
        && result["blocking_reason"] == "FEEDBACK_ONLY_CHILD_EXIT_NONZERO"
        && result["execution"]["exit_code"] == 78
        && result["execution"]["wrapper_exit_code"] == 1
        && result["acceptance_eligible"] == false
        && result["release_proof"] == false
}

pub(crate) fn historical_missing_requirement(active: &Active, bytes: &[u8]) -> io::Result<Value> {
    let value = data::unique_json(bytes)?;
    let seed = &active.value["result_seed"];
    let result_digest = fsio::sha256_label(bytes);
    if !legacy_missing_key_shape(&active.digest, &result_digest, seed, &value)
        || !frozen_requirement_required(active)?
    {
        return Err(invalid("host_admission_historical_result_not_allowlisted"));
    }
    let original = data::Blob::read(&active.result_path, 16 << 20, Some(0o600))?;
    let owner_terminal = data::Blob::read(&active.terminal_path, 16 << 20, Some(0o600))?;
    let owner = owner_terminal.json()?;
    if original.bytes != bytes
        || owner["owner_artifacts"]["result_digest"] != result_digest
        || owner["action_id"] != active.action
        || owner["lease_epoch"] != active.epoch
        || owner["owner_nonce"] != active.nonce
    {
        return Err(invalid("host_admission_historical_result_terminal_changed"));
    }
    let prebound = crate::native_launch::read_prebound(
        &active.owner_evidence_root,
        &active.action,
        active.epoch,
        &active.nonce,
    )?;
    if active.value["process_custody"]["prebound_digest"] != prebound.digest {
        return Err(invalid("host_admission_historical_prebound_changed"));
    }
    let launch = crate::native_launch::read_launch(&active.owner_evidence_root, &prebound)?;
    launch.resources.validate_active(active)?;
    let resources = launch.resources.value();
    if resources["contract"] != "NativeExecutionResourcesV6"
        || resources["host_admission"].is_null()
    {
        return Err(invalid("host_admission_historical_signed_v6_required"));
    }
    let descriptor = &resources["host_admission"];
    let path = Path::new(
        descriptor["path"]
            .as_str()
            .ok_or_else(|| invalid("host_admission_historical_handoff_missing"))?,
    );
    let handoff = data::Blob::read(path, MAX_HANDOFF, Some(0o600))?;
    let held: HandoffRecord = serde_json::from_value(handoff.json()?)
        .map_err(|_| invalid("host_admission_historical_handoff_invalid"))?;
    let root_blob = data::Blob::read(
        &active.owner_evidence_root.join(ROOT_RECORD),
        16 << 20,
        Some(0o600),
    )?;
    let record: RootRecord = serde_json::from_value(root_blob.json()?)
        .map_err(|_| invalid("host_admission_historical_root_invalid"))?;
    if held.schema != HANDOFF_SCHEMA
        || json!(held.binding) != json!(record.binding)
        || held.grant != record.grant
        || record.binding.active_digest != active.digest
        || record.binding.active_payload != active.value
        || descriptor["digest"] != handoff.digest
        || descriptor["identity"] != json!(handoff.identity)
        || descriptor["fd"] != 201
        || descriptor["readonly"] != true
        || path
            != active
                .owner_evidence_root
                .join("host-admission-handoffs")
                .join(format!("{}.json", record.grant.grant_id))
    {
        return Err(invalid("host_admission_historical_frozen_binding_changed"));
    }
    record.binding.check_active(false)?;
    let config = frozen_config(&record.binding.repo, active)?;
    record.binding.check_frozen_config(&config)?;
    let native = data::Blob::read(
        &crate::scheduler::supervision_paths(&active.owner_evidence_root).terminal,
        1 << 20,
        Some(0o600),
    )?;
    if owner["process_custody"]["terminal_digest"] != native.digest
        || owner["process_custody"]["terminal_path"] != json!(native.path)
    {
        return Err(invalid("host_admission_historical_native_terminal_changed"));
    }
    crate::native_supervision::validate_historical(
        &record.binding.repo,
        &active.owner_evidence_root,
        &native.digest,
        &active.action,
        active.epoch,
        &active.nonce,
        &prebound.digest,
    )
    .map_err(|e| invalid(&e))?;
    if [
        &original,
        &owner_terminal,
        &prebound,
        &launch.blob,
        &handoff,
        &root_blob,
        &native,
    ]
    .iter()
    .any(|b| !b.unchanged())
    {
        return Err(invalid(
            "host_admission_historical_comparison_inputs_changed",
        ));
    }
    let mut comparison = value;
    comparison[REQUIREMENT_KEY] = seed[REQUIREMENT_KEY].clone();
    Ok(
        json!({"schema":"kagiroi.host_admission.historical_result_comparison.v1","active_digest":active.digest,
        "original_result":{"path":active.result_path,"digest":result_digest},"original_terminal_digest":owner_terminal.digest,
        "signed_native_resources_digest":fsio::sha256_label(&data::encode(&resources)),"native_terminal_digest":native.digest,
        "comparison_only_added_field":{(REQUIREMENT_KEY):seed[REQUIREMENT_KEY]},
        "comparison_value_digest":fsio::sha256_label(&data::encode(&comparison)),"original_bytes_rewritten":false,
        "current_caller":"retained_issue195_feedback_retry04_only","workload_replayed":false,
        "acceptance_eligible":false,"release_proof":false}),
    )
}

/// Called only for an OS-confirmed prior boot with no live owner PIDs and
/// the same canonical checkout and inode. Prove the device-number change
/// against the exact handoff pinned in this original broker's launch.
pub(super) fn verify_remounted_handoff(root: &managed::RootGrant, device: u64) -> io::Result<()> {
    let owner = &root.owner;
    if !data::hex64(&owner.action_digest)
        || !data::hex64(&owner.nonce)
        || !root
            .grant_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(invalid("prior_boot_grant_id_invalid"));
    }
    let repo = Path::new(&owner.checkout);
    let evidence = repo
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(&owner.action_digest)
        .join(format!("{}.{}", owner.epoch, owner.nonce));
    let active_path = repo.join(".git/kagiroi/build-broker/active.json");
    let active = data::Blob::read(&active_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let pre = crate::native_launch::read_prebound(
        &evidence,
        &owner.action_digest,
        owner.epoch,
        &owner.nonce,
    )?;
    let launch = crate::native_launch::read_launch(&evidence, &pre)?;
    let resources = launch.resources.value();
    let signed = &resources["host_admission"];
    let path = evidence
        .join("host-admission-handoffs")
        .join(format!("{}.json", root.grant_id));
    let handoff = data::Blob::read(&path, MAX_HANDOFF, Some(0o600))?;
    let original: HandoffRecord = serde_json::from_value(handoff.json()?)
        .map_err(|_| invalid("prior_boot_handoff_invalid"))?;
    let mut remounted = handoff.identity.clone();
    remounted.device = owner.checkout_identity.0;
    let binding = &original.binding;
    let act = active.json()?;
    if original.schema != HANDOFF_SCHEMA
        || original.grant.owner != *owner
        || original.grant.grant_id != root.grant_id
        || original.grant.root_id != root.grant_id
        || binding.root_owner != *owner
        || binding.repo != repo
        || binding.owner_root != evidence
        || binding.active_path != active_path
        || binding.active_digest != active.digest
        || binding.active_payload != act
        || act["owner_nonce"] != owner.nonce
        || act["action_id"] != owner.action_digest
        || act["lease_epoch"] != owner.epoch
        || act["pid"] != owner.pid
        || act["pid_identity"] != owner.process_birth
        || act["process_custody"]["prebound_digest"] != pre.digest
        || signed["path"] != json!(path)
        || signed["digest"] != handoff.digest
        || signed["identity"] != json!(remounted)
        || handoff.identity.device != device
        || active.identity.device != device
        || ![&active, &pre, &launch.blob, &handoff]
            .iter()
            .all(|blob| blob.unchanged())
    {
        return Err(invalid("prior_boot_remounted_handoff_mismatch"));
    }
    Ok(())
}

struct OriginalSession {
    terminal: data::Blob,
    owner_terminal: data::Blob,
    leader_pid: u32,
    leader_birth: String,
}
impl OriginalSession {
    fn read(
        active: &Active,
        record: &RootRecord,
        verdict: &crate::flight::OwnerVerdict,
    ) -> io::Result<Self> {
        let (path, digest) = verdict.terminal_binding();
        let owner_terminal = data::Blob::read(path, 16 << 20, Some(0o600))?;
        let owner_value = owner_terminal.json()?;
        let root = &record.binding.root_owner;
        let terminal_path = record
            .binding
            .owner_root
            .join("native-process-supervision-v1/supervision-terminal.json");
        if owner_terminal.digest != digest
            || owner_value["action_id"] != root.action_digest
            || owner_value["lease_epoch"] != root.epoch
            || owner_value["owner_nonce"] != root.nonce
            || owner_value["source_generation"] != root.source_generation
            || owner_value["process_custody"]["required"] != true
            || owner_value["process_custody"]["terminal_path"] != json!(terminal_path)
        {
            return Err(invalid("feedback_recovery_original_terminal_mismatch"));
        }
        let terminal = data::Blob::read(&terminal_path, 1 << 20, Some(0o600))?;
        if owner_value["process_custody"]["terminal_digest"] != terminal.digest {
            return Err(invalid("feedback_recovery_supervision_digest_mismatch"));
        }
        let frozen = active.value["process_custody"]["prebound_digest"]
            .as_str()
            .ok_or_else(|| invalid("feedback_recovery_prebound_missing"))?;
        crate::native_supervision::validate_historical(
            &record.binding.repo,
            &record.binding.owner_root,
            &terminal.digest,
            &root.action_digest,
            root.epoch,
            &root.nonce,
            frozen,
        )
        .map_err(|e| invalid(&e))?;
        let value = terminal.json()?;
        let leader_pid = value["leader_pid"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 1)
            .ok_or_else(|| invalid("feedback_recovery_leader_missing"))?;
        let leader_birth = value["leader_start_token"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| data::hex64(s))
            .ok_or_else(|| invalid("feedback_recovery_birth_missing"))?
            .to_owned();
        if !terminal.unchanged() || !owner_terminal.unchanged() {
            return Err(invalid("feedback_recovery_supervision_changed"));
        }
        Ok(Self {
            terminal,
            owner_terminal,
            leader_pid,
            leader_birth,
        })
    }
}

fn relation(
    record: &RootRecord,
    child: &managed::ChildGrant,
    session: &OriginalSession,
) -> io::Result<()> {
    let root = &record.binding.root_owner;
    let owner = &child.owner;
    if root.phase != Phase::Feedback
        || root.execution_class != ExecutionClass::AuthorityFreeLocalDiagnostic
        || child.root_id != record.grant.root_id
        || child.parent_id != record.grant.grant_id
        || child.grant_id == child.root_id
        || child.resident_bytes != child.bytes
        || child.bytes == 0
        || matches!(child.state, managed::State::Reserved)
        || owner.phase != Phase::Feedback
        || owner.execution_class != root.execution_class
        || owner.checkout != root.checkout
        || owner.checkout_identity != root.checkout_identity
        || owner.source_generation != root.source_generation
        || owner.epoch != root.epoch
        || owner.boot_session != root.boot_session
        || !data::hex64(&owner.nonce)
        || owner.scope != format!("{}/feedback/{}", root.scope, owner.nonce)
        || owner.pid != session.leader_pid
        || owner.process_birth != session.leader_birth
    {
        return Err(invalid("feedback_recovery_child_not_original_session_leaf"));
    }
    Ok(())
}

struct OriginalLeaf {
    reference: Reference,
    records: Vec<data::Blob>,
    proof: Value,
}
fn read_leaf(
    record: &RootRecord,
    child: &managed::ChildGrant,
    session: &OriginalSession,
) -> io::Result<OriginalLeaf> {
    relation(record, child, session)?;
    let reference = Reference {
        root_id: child.root_id.clone(),
        grant_id: child.grant_id.clone(),
        owner: child.owner.clone(),
    };
    let ref_value = json!(reference);
    let binding = json!(record.binding);
    let root = &record.binding.owner_root;
    let stem = format!("host-admission-feedback-{}", child.owner.nonce);
    let intent = data::Blob::read(
        &root.join(format!("{stem}-intent.json")),
        1 << 20,
        Some(0o600),
    )?;
    let begin = data::Blob::read(
        &root.join(format!("{stem}-begin.json")),
        1 << 20,
        Some(0o600),
    )?;
    let handoff_path = root
        .join("host-admission-handoffs")
        .join(format!("{}.json", child.grant_id));
    let handoff = data::Blob::read(&handoff_path, MAX_HANDOFF, Some(0o600))?;
    let original_handoff: HandoffRecord = serde_json::from_value(handoff.json()?)
        .map_err(|_| invalid("feedback_recovery_handoff_invalid"))?;
    let plan = record
        .binding
        .feedback_plan
        .as_ref()
        .ok_or_else(|| invalid("feedback_recovery_plan_missing"))?
        .historical_blob(&record.binding)?;
    let plan_value = plan.json()?;
    let intent_value = intent.json()?;
    let begin_value = begin.json()?;
    let expected_executable = &plan_value["controller"]["binary"];
    let old_identity = &expected_executable["identity"];
    let expected_identity = json!({"device":old_identity["dev"],"inode":old_identity["ino"],
        "size":old_identity["size"],"nlink":1,"mode":old_identity["mode"],"uid":old_identity["uid"],
        "mtime":[old_identity["mtime"],old_identity["mtime_nsec"]],
        "ctime":[old_identity["ctime"],old_identity["ctime_nsec"]]});
    let attempt = record
        .binding
        .repo
        .join("out/reactor/development-feedback-v1")
        .join("generations")
        .join(&record.binding.root_owner.action_digest)
        .join(
            crate::identity::owner_episode_digest(
                &record.binding.root_owner.action_digest,
                record.binding.root_owner.epoch,
                &record.binding.root_owner.nonce,
            )
            .trim_start_matches("sha256:"),
        );
    let gate = &intent_value["plan"]["gate"];
    let gate_id = gate["gate_id"].as_str().unwrap_or("");
    if !data::keys(
        &intent_value,
        &[
            "schema",
            "binding",
            "grant",
            "admission",
            "plan",
            "command_digest",
            "executable",
            "artifact_capability",
            "resource_capability",
            "evidence_nonce",
            "max_execution_ms",
            "output_limit_bytes",
            "budget_bytes",
            "leaf",
            "acceptance_eligible",
            "release_proof",
        ],
    ) || intent_value["schema"] != RECORD_SCHEMA
        || intent_value["binding"] != binding
        || intent_value["grant"] != ref_value
        || intent_value["leaf"] != true
        || intent_value["acceptance_eligible"] != false
        || intent_value["release_proof"] != false
        || intent_value["command_digest"] != child.owner.action_digest
        || intent_value["budget_bytes"] != child.bytes
        || intent_value["admission"]["grant_id"] != child.grant_id
        || intent_value["admission"]["parent_id"] != child.parent_id
        || intent_value["admission"]["root_id"] != child.root_id
        || intent_value["admission"]["owner"] != json!(child.owner)
        || intent_value["admission"]["allocated_bytes"] != child.bytes
        || intent_value["admission"]["admitted"] != true
        || !data::keys(
            &begin_value,
            &["schema", "grant", "state", "ledger_revision"],
        )
        || begin_value["schema"] != managed::MANAGED_SCHEMA
        || begin_value["grant"] != ref_value
        || begin_value["state"] != "started"
        || begin_value["ledger_revision"].as_u64().is_none()
        || original_handoff.schema != HANDOFF_SCHEMA
        || original_handoff.grant != reference
        || json!(original_handoff.binding) != binding
        || intent_value["resource_capability"]
            != json!({"schema":HANDOFF_SCHEMA,"fd":201,"path":handoff.path,
            "digest":handoff.digest,"identity":handoff.identity,"bytes":handoff.bytes.len(),"readonly":true})
        || intent_value["plan"]["path"] != json!(plan.path)
        || intent_value["plan"]["digest"] != plan.digest
        || intent_value["plan"]["identity"] != json!(plan.identity)
        || !matches!(
            gate_id,
            "kernel-source-inventory" | "boundary-wiring-development"
        )
        || gate["executor_kind"] != "controller_host_gate"
        || gate["obligation_argv"] != json!(["host-gate", gate_id])
        || gate["execution_class"] != "authority-free-local-diagnostic"
        || !plan_value["contracts"]
            .as_array()
            .is_some_and(|gates| gates.contains(gate))
        || intent_value["executable"]["path"] != expected_executable["path"]
        || intent_value["executable"]["path"]
            != json!(
                record
                    .binding
                    .repo
                    .join(crate::prebuilt::Profile::ControllerDebug.binary())
            )
        || intent_value["executable"]["identity"] != expected_identity
        || !data::digest(&expected_executable["sha256"])
        || intent_value["artifact_capability"]["fd"] != 198
        || intent_value["artifact_capability"]["attempt"] != json!(attempt)
        || !data::digest(&intent_value["evidence_nonce"])
        || !matches!((intent_value["admission"]["ledger_revision"].as_u64(),begin_value["ledger_revision"].as_u64()),(Some(a),Some(b)) if a < b)
    {
        return Err(invalid("feedback_recovery_original_child_records_mismatch"));
    }
    let refs = [&intent, &begin, &handoff, &plan]
        .map(|blob| json!({"path":blob.path,"digest":blob.digest,"identity":blob.identity}));
    let proof = json!({"schema":RECORD_SCHEMA,"binding":record.binding,"grant":reference,
        "original_records":refs,"original_owner_terminal":{"path":session.owner_terminal.path,"digest":session.owner_terminal.digest},
        "original_supervision":{"path":session.terminal.path,"digest":session.terminal.digest},
        "covered_owner_pid":session.leader_pid,"covered_owner_birth":session.leader_birth,
        "observation_scope":"original_same_posix_session_feedback_leaf","cleanup_complete":true,
        "acceptance_eligible":false,"release_proof":false});
    Ok(OriginalLeaf {
        reference,
        records: vec![intent, begin, handoff, plan],
        proof,
    })
}

fn development_leaf(
    record: &RootRecord,
    child: &managed::ChildGrant,
    session: &OriginalSession,
) -> io::Result<OriginalLeaf> {
    let root = &record.grant.owner;
    let owner = &child.owner;
    let key = gate_session::key_id(&owner.nonce)
        .ok_or_else(|| invalid("host_admission_development_child_settlement_required"))?;
    let scope = gate_session::recovery_scope(root.phase)
        .ok_or_else(|| invalid("host_admission_gate_session_phase_unconfirmed"))?;
    if root.execution_class != ExecutionClass::AuthorityFreeLocalDiagnostic
        || !matches!(owner.phase, Phase::HostGate | Phase::CargoGate)
        || child.parent_id != record.grant.grant_id
        || child.root_id != record.grant.root_id
        || child.grant_id == child.root_id
        || owner.checkout != root.checkout
        || owner.checkout_identity != root.checkout_identity
        || owner.source_generation != root.source_generation
        || owner.epoch != root.epoch
        || owner.execution_class != root.execution_class
        || owner.boot_session != root.boot_session
        || owner.scope != format!("{}/{key}", root.scope)
        || owner.pid != session.leader_pid
        || owner.process_birth != session.leader_birth
        || hostproc::boot_session().as_deref() != Some(&owner.boot_session)
        || hostproc::identity_status(owner.pid as i32, &owner.process_birth)
            != hostproc::IDENTITY_STALE
    {
        return Err(invalid("host_admission_gate_session_owner_unconfirmed"));
    }
    let reference = Reference {
        root_id: child.root_id.clone(),
        grant_id: child.grant_id.clone(),
        owner: owner.clone(),
    };
    let (records, observed) = if child.state == managed::State::Reserved {
        // This version commits Started in the blocked child's launch callback.
        // The validated original controller has exited and cannot grant exec.
        (vec![], json!({"workload_granted":false}))
    } else {
        let (records, pid, birth) = gate_session::read(&record.binding, &reference, key)?;
        if hostproc::identity_status(pid, &birth) != hostproc::IDENTITY_STALE
            || !hostproc::session_members(pid, &[])?.is_empty()
        {
            return Err(invalid("host_admission_gate_session_end_unconfirmed"));
        }
        (
            records,
            json!({"session_id":pid,"leader_start_token":format!("sha256:{birth}"),"live_members":0}),
        )
    };
    let original_records: Vec<_> = records
        .iter()
        .map(|b| json!({"path":b.path,"digest":b.digest,"identity":b.identity}))
        .collect();
    let proof = json!({"schema":RECORD_SCHEMA,"binding":record.binding,"grant":reference,
        "original_records":original_records,"original_owner_terminal":{"path":session.owner_terminal.path,"digest":session.owner_terminal.digest},
        "original_supervision":{"path":session.terminal.path,"digest":session.terminal.digest},
        "observation_scope":scope,"observation":observed,"cleanup_complete":true,
        "workload_replayed":false,"acceptance_eligible":false,"release_proof":false});
    Ok(OriginalLeaf {
        reference,
        records,
        proof,
    })
}

pub(super) fn retire_leaves(
    active: &Active,
    record: &RootRecord,
    config: &Config,
    verdict: &crate::flight::OwnerVerdict,
    ledger: &admission::Ledger,
) -> io::Result<()> {
    let children: Vec<_> = ledger
        .child_grants
        .iter()
        .filter(|c| c.root_id == record.grant.root_id)
        .collect();
    if children.is_empty() {
        return Ok(());
    }
    let gate_scope = gate_session::recovery_scope(record.binding.root_owner.phase);
    if gate_scope.is_some()
        && children
            .iter()
            .any(|c| gate_session::key_id(&c.owner.nonce).is_none())
    {
        return Err(invalid(
            if record.binding.root_owner.phase == Phase::HostGate {
                "host_admission_host_gate_original_child_session_missing"
            } else {
                "host_admission_development_child_settlement_required"
            },
        ));
    }
    for dir in [
        record.binding.owner_root.clone(),
        record.binding.owner_root.join("host-admission-handoffs"),
    ]
    .into_iter()
    .filter(|_| gate_scope.is_none())
    {
        for entry in fs::read_dir(dir)? {
            if entry?
                .file_name()
                .to_string_lossy()
                .starts_with(".development-cycle.")
            {
                return Err(invalid("feedback_recovery_partial_publication"));
            }
        }
    }
    let session = OriginalSession::read(active, record, verdict)?;
    // Validate the complete allocation set before changing any entry. Unknown
    // kinds, nested workers, partial publication and foreign sessions retain it.
    let leaves = children
        .into_iter()
        .map(|c| {
            if gate_scope.is_some() {
                development_leaf(record, c, &session)
            } else {
                read_leaf(record, c, &session)
            }
        })
        .collect::<io::Result<Vec<_>>>()?;
    settle_leaves(record, config, &session, leaves)
}

fn settle_leaves(
    record: &RootRecord,
    config: &Config,
    session: &OriginalSession,
    leaves: Vec<OriginalLeaf>,
) -> io::Result<()> {
    let gate_scope = gate_session::recovery_scope(record.binding.root_owner.phase);
    for leaf in &leaves {
        if leaf.records.iter().any(|b| !b.unchanged())
            || !session.terminal.unchanged()
            || !session.owner_terminal.unchanged()
        {
            return Err(invalid("feedback_recovery_records_changed"));
        }
    }
    for leaf in leaves {
        let family = if gate_scope.is_some() {
            "child"
        } else {
            "feedback"
        };
        let name = format!(
            "host-admission-{family}-{}-recovery-supervision.json",
            leaf.reference.owner.nonce
        );
        let path = record.binding.owner_root.join(&name);
        if fsio::lexists(&path) {
            if data::Blob::read(&path, 1 << 20, Some(0o600))?.json()? != leaf.proof {
                return Err(invalid("feedback_recovery_prior_proof_changed"));
            }
        } else {
            persist(&record.binding.owner_root, &name, &leaf.proof)?;
        }
        let proof = data::Blob::read(&path, 1 << 20, Some(0o600))?;
        if proof.json()? != leaf.proof {
            return Err(invalid("host_admission_recovery_proof_changed"));
        }
        let lease = managed::recovery_lease(&config.ram, &leaf.reference).map_err(io_error)?;
        let host = Verifier {
            binding: &record.binding,
            config,
            child: Some(&leaf.reference.owner),
            interrupt: None,
            proof: Proof::Child(&proof),
        };
        if leaf.records.iter().any(|b| !b.unchanged())
            || !session.terminal.unchanged()
            || !session.owner_terminal.unchanged()
        {
            return Err(invalid(
                "feedback_recovery_records_changed_before_settlement",
            ));
        }
        managed::finish(
            &lease,
            Completion::Ended(Terminal {
                reference: path.to_string_lossy().into_owned(),
                bytes_digest: proof.digest.trim_start_matches("sha256:").into(),
                observation_scope: gate_scope
                    .unwrap_or("original_same_posix_session_feedback_leaf")
                    .into(),
            }),
            &host,
        )
        .map_err(io_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_development_gate_settles_only_after_its_session_empties() {
        check_interrupted_gate(Phase::DevelopmentCycle);
    }

    #[test]
    fn interrupted_standalone_host_gate_settles_only_after_its_session_empties() {
        check_interrupted_gate(Phase::HostGate);
    }

    fn check_interrupted_gate(phase: Phase) {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        use std::process::Command;
        use std::time::Duration;
        const CHILD: &str = "KAGIROI_TEST_INTERRUPTED_GATE_CHECKOUT";
        const WAIT: &str = "import pathlib,sys,time\np=pathlib.Path(sys.argv[1])\nfor _ in range(3000):\n if p.exists(): break\n time.sleep(0.01)";
        if let Some(repo) = std::env::var_os(CHILD) {
            let repo = PathBuf::from(repo);
            let parent = adopt_parent_from_inherited_fd(&repo).unwrap();
            let member = format!("import pathlib\npathlib.Path('ready').touch()\n{WAIT}");
            let program = format!(
                "import subprocess,sys\nsubprocess.Popen([sys.executable,'-I','-S','-c',{member:?},'member.stop'])\n{WAIT}"
            );
            parent
                .supervise_child(
                    ChildKind::HostGate,
                    &supervise::Spawn {
                        argv: vec![
                            b"/usr/bin/python3".to_vec(),
                            b"-I".to_vec(),
                            b"-S".to_vec(),
                            b"-c".to_vec(),
                            program.into_bytes(),
                            b"leader.stop".to_vec(),
                        ],
                        env: vec![],
                        cwd: repo,
                        timeout_secs: Some(40),
                        stdout: None,
                    },
                    &AtomicI32::new(0),
                    |_| Ok(()),
                )
                .unwrap();
            return;
        }
        let until = |check: &mut dyn FnMut() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(15);
            while !check() {
                assert!(Instant::now() < deadline, "fixture deadline");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let f = super::super::tests::Fixture::new();
        let root = f.root_for_phase(phase);
        root.begin(&AtomicI32::new(0)).unwrap();
        let cap = root.handoff().unwrap();
        let source = cap.file().as_raw_fd();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", std::thread::current().name().unwrap()])
            // The intentionally interrupted inner harness has no test summary.
            .stdout(std::process::Stdio::null())
            .env(CHILD, &f.repo);
        // Only the new fixture controller inherits the admission descriptor.
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(source, supervise::ADMISSION_FD) < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut controller = command.spawn().unwrap();
        until(&mut || f.repo.join("ready").exists());
        let child = f.ledger().child_grants.into_iter().next().unwrap();
        assert_eq!(child.state, managed::State::Started);
        assert_eq!(controller.id(), child.owner.pid);
        let birth = hostproc::observe(controller.id() as i32).unwrap();
        let record: RootRecord =
            serde_json::from_slice(&fs::read(root.binding.owner_root.join(ROOT_RECORD)).unwrap())
                .unwrap();
        // This tests the leaf stage after OriginalSession::read. The separate
        // interrupted-flight integration test validates the original terminal.
        let terminal = || {
            data::Blob::read(
                &root.binding.owner_root.join(ROOT_RECORD),
                16 << 20,
                Some(0o600),
            )
            .unwrap()
        };
        let session = OriginalSession {
            terminal: terminal(),
            owner_terminal: terminal(),
            leader_pid: controller.id(),
            leader_birth: child.owner.process_birth.clone(),
        };
        assert!(development_leaf(&record, &child, &session).is_err());
        assert!(hostproc::signal_observed(&birth, libc::SIGKILL).unwrap());
        controller.wait().unwrap();
        let reference = Reference {
            grant_id: child.grant_id.clone(),
            root_id: child.root_id.clone(),
            owner: child.owner.clone(),
        };
        let key = child
            .owner
            .nonce
            .strip_prefix(gate_session::NONCE_PREFIX)
            .unwrap();
        let (files, pid, token) = gate_session::read(&record.binding, &reference, key).unwrap();
        assert!(
            development_leaf(&record, &child, &session).is_err(),
            "live gate"
        );
        fs::write(f.repo.join("leader.stop"), b"").unwrap();
        until(&mut || hostproc::identity_status(pid, &token) == hostproc::IDENTITY_STALE);
        // The member can be reparented during the scan. Only a complete
        // observation establishes either its presence or the empty session.
        let wait_for_session = |empty: bool| {
            until(&mut || match hostproc::session_members(pid, &[]) {
                Ok(members) => members.is_empty() == empty,
                Err(error) if hostproc::transient_pid(&error).is_some() => false,
                Err(error) => panic!("session observation failed: {error}"),
            });
        };
        wait_for_session(false);
        assert!(
            development_leaf(&record, &child, &session).is_err(),
            "live session member"
        );
        fs::write(f.repo.join("member.stop"), b"").unwrap();
        wait_for_session(true);
        let leaf = development_leaf(&record, &child, &session).unwrap();
        let proof = &leaf.proof;
        assert_eq!(proof["observation"]["live_members"], 0);
        assert_eq!(proof["workload_replayed"], false);
        assert_eq!(proof["acceptance_eligible"], false);
        assert_eq!(f.ledger().child_grants.len(), 1);
        settle_leaves(&record, &root.config, &session, vec![leaf]).unwrap();
        let ledger = f.ledger();
        assert!(ledger.child_grants.is_empty());
        assert_eq!(ledger.managed_roots.len(), 1);
        assert!(ledger.managed_history.iter().any(|entry| {
            entry.grant_id.as_deref() == Some(&child.grant_id)
                && entry.terminal.as_ref().is_some_and(|term| {
                    Some(term.observation_scope.as_str()) == gate_session::recovery_scope(phase)
                })
        }));
        let launch = files.last().unwrap();
        let mut changed = launch.json().unwrap();
        changed["signature"] = json!("00".repeat(64));
        data::write_json(&launch.path, &changed).unwrap();
        assert!(
            development_leaf(&record, &child, &session).is_err(),
            "changed launch"
        );
        fs::remove_file(&launch.path).unwrap();
        assert!(
            development_leaf(&record, &child, &session).is_err(),
            "missing launch"
        );
        let mut reserved = child.clone();
        reserved.state = managed::State::Reserved;
        assert_eq!(
            development_leaf(&record, &reserved, &session)
                .unwrap()
                .proof["observation"]["workload_granted"],
            false
        );
        reserved.owner.nonce = key.to_string();
        assert!(
            development_leaf(&record, &reserved, &session).is_err(),
            "legacy reservation"
        );
    }
    #[test]
    fn historical_missing_requirement_is_one_digest_and_one_missing_key_only() {
        let result = json!({"status":"awaiting_review","blocked":true,"blocking_reason":"FEEDBACK_ONLY_CHILD_EXIT_NONZERO",
            "execution":{"exit_code":78,"wrapper_exit_code":1},"acceptance_eligible":false,"release_proof":false});
        let mut seed = result.clone();
        seed[REQUIREMENT_KEY] = json!({"required":true});
        assert!(legacy_missing_key_shape(
            LEGACY_ACTIVE,
            LEGACY_RESULT,
            &seed,
            &result
        ));
        assert!(!legacy_missing_key_shape(
            "unknown",
            LEGACY_RESULT,
            &seed,
            &result
        ));
        assert!(!legacy_missing_key_shape(
            LEGACY_ACTIVE,
            "unknown",
            &seed,
            &result
        ));
        let mut missing = result.clone();
        missing.as_object_mut().unwrap().remove("execution");
        assert!(!legacy_missing_key_shape(
            LEGACY_ACTIVE,
            LEGACY_RESULT,
            &seed,
            &missing
        ));
        let mut extra = result.clone();
        extra["unrelated"] = json!(true);
        assert!(!legacy_missing_key_shape(
            LEGACY_ACTIVE,
            LEGACY_RESULT,
            &seed,
            &extra
        ));
        let mut forged = result.clone();
        forged[REQUIREMENT_KEY] = json!({"required":false});
        assert!(!legacy_missing_key_shape(
            LEGACY_ACTIVE,
            LEGACY_RESULT,
            &seed,
            &forged
        ));
        let mut success = result.clone();
        success["status"] = json!("done");
        assert!(!legacy_missing_key_shape(
            LEGACY_ACTIVE,
            LEGACY_RESULT,
            &seed,
            &success
        ));
        // The actual entry hashes its supplied bytes itself: a caller cannot
        // pass this synthetic shape together with the allowlisted digests.
        assert_ne!(fsio::sha256_label(&data::encode(&result)), LEGACY_RESULT);
    }
    struct Records {
        _fixture: super::super::tests::Fixture,
        record: RootRecord,
        child: managed::ChildGrant,
        session: OriginalSession,
        intent: PathBuf,
        begin: PathBuf,
    }
    impl Records {
        // This is only an immutable-record validator fixture. It cannot create
        // an OwnerVerdict or invoke production retirement from caller JSON.
        fn new() -> Self {
            let fixture = super::super::tests::Fixture::new();
            let root = fixture.root();
            let mut binding = root.binding.clone();
            binding.root_owner.phase = Phase::Feedback;
            let owner_root = binding.owner_root.clone();
            let exe = binding
                .repo
                .join(crate::prebuilt::Profile::ControllerDebug.binary());
            let exe_identity = json!({"dev":1,"ino":2,"mode":33216,"size":12,"uid":501,"mtime":1,"mtime_nsec":2,"ctime":3,"ctime_nsec":4});
            let gate = json!({"gate_id":"kernel-source-inventory","executor_kind":"controller_host_gate",
                "obligation_argv":["host-gate","kernel-source-inventory"],"execution_class":"authority-free-local-diagnostic"});
            let plan_path = owner_root.join("host-admission-feedback-plan.v1.json");
            data::write_json(&plan_path,&json!({"schema":"kagiroi.host_ram.feedback_plan_attestation.v1",
                "binding":binding,"base_commit":"a".repeat(40),"base_source_generation":"a".repeat(64),"git":{},
                "controller":{"binary":{"path":exe,"identity":exe_identity,"sha256":format!("sha256:{}","a".repeat(64))}},
                "manifest_digest":"","changed_paths":[],"selection":{},"selection_digest":"","contracts":[gate],"inputs":{},
                "resource_kind":"source_json_contract","max_controller_bytes":64<<20,"max_attestation_bytes":8<<20,
                "acceptance_eligible":false,"release_proof":false})).unwrap();
            let plan = data::Blob::read(&plan_path, 1 << 20, Some(0o600)).unwrap();
            binding.feedback_plan = Some(PlanReference {
                path: plan.path.clone(),
                digest: plan.digest.clone(),
                identity: plan.identity.clone(),
            });
            let mut grant = root.lease.reference().clone();
            grant.owner = binding.root_owner.clone();
            let record = RootRecord {
                schema: RECORD_SCHEMA.into(),
                binding,
                grant,
                admission: vec![],
            };
            let mut owner = record.binding.root_owner.clone();
            owner.pid = 1234;
            owner.process_birth = "d".repeat(64);
            owner.nonce = "e".repeat(64);
            owner.action_digest = "f".repeat(64);
            owner.scope = format!("{}/feedback/{}", owner.scope, owner.nonce);
            let child = managed::ChildGrant {
                grant_id: "child-1234-1-1".into(),
                root_id: record.grant.root_id.clone(),
                parent_id: record.grant.grant_id.clone(),
                owner,
                bytes: 512,
                resident_bytes: 512,
                state: managed::State::Held("unknown".into()),
            };
            let reference = Reference {
                grant_id: child.grant_id.clone(),
                root_id: child.root_id.clone(),
                owner: child.owner.clone(),
            };
            let cap = handoff(&record.binding, &reference).unwrap();
            let stem = format!("host-admission-feedback-{}", child.owner.nonce);
            let intent = owner_root.join(format!("{stem}-intent.json"));
            let begin = owner_root.join(format!("{stem}-begin.json"));
            let attempt = record
                .binding
                .repo
                .join("out/reactor/development-feedback-v1")
                .join("generations")
                .join(&record.binding.root_owner.action_digest)
                .join(
                    crate::identity::owner_episode_digest(
                        &record.binding.root_owner.action_digest,
                        record.binding.root_owner.epoch,
                        &record.binding.root_owner.nonce,
                    )
                    .trim_start_matches("sha256:"),
                );
            data::write_json(&intent,&json!({"schema":RECORD_SCHEMA,"binding":record.binding,"grant":reference,
                "admission":{"grant_id":child.grant_id,"parent_id":child.parent_id,"root_id":child.root_id,"owner":child.owner,"allocated_bytes":512,"admitted":true,"ledger_revision":2},
                "plan":{"path":plan.path,"digest":plan.digest,"identity":plan.identity,"gate":gate},"command_digest":child.owner.action_digest,
                "executable":{"path":exe,"identity":{"device":1,"inode":2,"mode":33216,"size":12,"nlink":1,"uid":501,"mtime":[1,2],"ctime":[3,4]}},
                "artifact_capability":{"fd":198,"attempt":attempt},"resource_capability":cap.descriptor(),"evidence_nonce":format!("sha256:{}","8".repeat(64)),
                "max_execution_ms":30000,"output_limit_bytes":1<<20,"budget_bytes":512,"leaf":true,"acceptance_eligible":false,"release_proof":false})).unwrap();
            data::write_json(&begin,&json!({"schema":managed::MANAGED_SCHEMA,"grant":reference,"state":"started","ledger_revision":3})).unwrap();
            let placeholder = owner_root.join("synthetic-terminal.json");
            data::write_json(&placeholder, &json!({})).unwrap();
            let session = OriginalSession {
                terminal: data::Blob::read(&placeholder, 1024, Some(0o600)).unwrap(),
                owner_terminal: data::Blob::read(&placeholder, 1024, Some(0o600)).unwrap(),
                leader_pid: 1234,
                leader_birth: "d".repeat(64),
            };
            Self {
                _fixture: fixture,
                record,
                child,
                session,
                intent,
                begin,
            }
        }
    }
    #[test]
    fn feedback_recovery_checks_original_leaf_and_rejects_other_session_or_owner() {
        let f = Records::new();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_ok());
        for mutate in 0..7 {
            let mut child = f.child.clone();
            match mutate {
                0 => child.owner.pid += 1,
                1 => child.owner.process_birth = "0".repeat(64),
                2 => child.owner.phase = Phase::Worker,
                3 => child.owner.source_generation = "0".repeat(64),
                4 => child.parent_id = "other-child".into(),
                5 => child.owner.nonce = "0".repeat(64),
                _ => child.state = managed::State::Reserved,
            }
            assert!(
                read_leaf(&f.record, &child, &f.session).is_err(),
                "mutation {mutate}"
            );
        }
    }
    #[test]
    fn feedback_recovery_keeps_partial_or_replaced_handoff_and_start_records() {
        let f = Records::new();
        let mut intent = data::Blob::read(&f.intent, 1 << 20, Some(0o600))
            .unwrap()
            .json()
            .unwrap();
        intent["resource_capability"]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
        data::write_json(&f.intent, &intent).unwrap();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_err());
        let f = Records::new();
        data::write_json(
            &f.begin,
            &json!({"schema":managed::MANAGED_SCHEMA,"state":"started"}),
        )
        .unwrap();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_err());
        let f = Records::new();
        fs::rename(&f.begin, f.begin.with_extension("retained-partial")).unwrap();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_err());
    }
    #[test]
    fn feedback_recovery_rejects_changed_plan_and_changed_executable() {
        let f = Records::new();
        let mut intent = data::Blob::read(&f.intent, 1 << 20, Some(0o600))
            .unwrap()
            .json()
            .unwrap();
        intent["executable"]["identity"]["inode"] = json!(3);
        data::write_json(&f.intent, &intent).unwrap();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_err());
        let f = Records::new();
        let path = &f.record.binding.feedback_plan.as_ref().unwrap().path;
        let mut plan = data::Blob::read(path, 1 << 20, Some(0o600))
            .unwrap()
            .json()
            .unwrap();
        plan["contracts"][0]["executor_kind"] = json!("verified_xtask_worker");
        data::write_json(path, &plan).unwrap();
        assert!(read_leaf(&f.record, &f.child, &f.session).is_err());
    }
}
