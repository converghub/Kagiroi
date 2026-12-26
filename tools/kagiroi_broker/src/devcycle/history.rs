//! Terminal-bound native diagnostic history. These samples are never eligible
//! for goal closeout, governed conversion or release proof.
use super::{Context, data, parent, snapshot, writer};
use crate::{
    capture, docgen, evidence, fsio, identity,
    native_resources::{DeviceRule, IdentityMismatch},
    native_supervision,
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The exact key set of a BuildFlightBrokerV1 owner's final result: the
/// rendered receipt plus the frozen host-admission requirement record that
/// the owner's `result_seed` carries (`Flight::render`). This is the one
/// result contract that the broker's closed-owner readers and xtask's
/// provisional-result reader share.
pub const RESULT_KEYS: &[&str] = &[
    "schema",
    "contract",
    "generatedAt",
    "status",
    "blocked",
    "blocking_reason",
    "verdict_scope",
    "acceptance_eligible",
    "release_proof",
    "action_identity",
    "docgen_cargo_tool_identity",
    "remote_ops_exact_consumer",
    "remote_ops_exact_consumer_grant",
    "secret_authority",
    "request_metadata",
    "source_generation",
    "authorized_source_transition",
    "docgen_stage_publish",
    "development_cycle_parent_observation",
    "feedback_only_broker_observation",
    "lease",
    "execution",
    "artifact_writer",
    "command",
    "command_redaction_v1",
    "captured_stdout_v1",
    "captured_stdout_producer_v1",
    "captured_stdout_transaction_v2",
    "child_receipt",
    "owner_terminal",
    "stale_owner_recovered",
    "publication_complete",
    crate::host_admission::REQUIREMENT_KEY,
];
const SAMPLE_KEYS: &[&str] = &[
    "schema",
    "cycle_id",
    "source_generation",
    "duration_ms",
    "impacted_feedback_applicable",
    "impacted_feedback_ms",
    "impacted_feedback_clock",
    "impacted_feedback_gate_id",
    "impacted_feedback_route_digest",
    "first_host_test_feedback_ms",
    "service_local_success_count",
    "service_local_no_build_count",
    "runtime_no_rebuild_applicable",
    "runtime_no_rebuild_observed",
    "orphan_zero_within_60s",
    "terminal_to_process_exit_ms",
    "terminal_observation_owner",
    "release_proof",
    "acceptance_eligible",
    "binding_pending",
    "final_broker_terminal",
    "snapshot_manifest",
];
const HISTORY_KEYS: &[&str] = &[
    "schema",
    "cycle_id",
    "source_generation",
    "terminal_to_process_exit_ms",
    "final_broker_terminal",
    "snapshot_manifest",
    "binding_pending",
    "release_proof",
    "acceptance_eligible",
    "role",
    "blocking_reason",
];
const POINTER_KEYS: &[&str] = &[
    "schema",
    "cycle_id",
    "snapshot_path",
    "manifest_path",
    "manifest_digest",
    "source_generation",
    "final_broker_terminal",
    "snapshot_manifest",
    "release_proof",
    "acceptance_eligible",
];
const HISTORY_REASON: &str = "NATIVE_EXECUTION_NOT_ACCEPTANCE_EVIDENCE";
mod publication;

#[derive(Debug)]
pub struct Publication {
    pub terminal: Blob,
    inputs: Vec<Blob>,
}
impl Publication {
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.terminal.unchanged() || self.inputs.iter().any(|input| !input.unchanged()) {
            return Err(data::invalid("development_history_publication_changed"));
        }
        Ok(())
    }
}

pub struct Bundle {
    pub terminal: Blob,
    pub result: Value,
    pub manifest: Blob,
    pub manifest_value: Value,
    pub artifact: PathBuf,
    pub closeout: snapshot::Closeout,
    pub epoch: u64,
    pub components: Vec<Vec<u8>>,
    inputs: Vec<Blob>,
    signed_tree: snapshot::tree::Verified,
}
impl Bundle {
    pub fn unchanged(&self) -> bool {
        self.terminal.unchanged()
            && self.manifest.unchanged()
            && self.inputs.iter().all(Blob::unchanged)
            && self.closeout.snapshot_unchanged()
            && self
                .signed_tree
                .recheck_at(self.manifest.path.parent().unwrap(), &mut || Ok(()))
                .is_ok()
    }
    fn terminal_ref(&self, workspace: &Path) -> io::Result<Value> {
        Ok(
            json!({"path":snapshot::relative(workspace,&self.terminal.path)?,"digest":self.terminal.digest}),
        )
    }
    fn manifest_ref(&self, workspace: &Path) -> io::Result<Value> {
        Ok(
            json!({"path":snapshot::relative(workspace,&self.manifest.path)?,"digest":self.manifest.digest}),
        )
    }
}
fn read(path: &Path) -> io::Result<Blob> {
    Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600))
}
pub(crate) fn bound(workspace: &Path, value: &Value, private: bool) -> io::Result<Blob> {
    if !data::keys(value, &["path", "digest"]) || !data::digest(&value["digest"]) {
        return Err(data::invalid("development_history_reference_invalid"));
    }
    let path = snapshot::resolve(workspace, &value["path"])?;
    let blob = Blob::read(&path, fsio::MAX_RECEIPT_BYTES, private.then_some(0o600))?;
    if blob.digest != value["digest"] {
        return Err(data::invalid(
            "development_history_reference_digest_mismatch",
        ));
    }
    Ok(blob)
}

/// One shared reader for parent history, final binding and owner adoption.
/// Its return type describes validated diagnostic bytes, never acceptance.
/// Both published history and stale-owner recovery validate the immutable
/// snapshot's generated-source transition and original broker context here.
pub(crate) fn validate_snapshot_candidate(
    workspace: &Path,
    owner: &Path,
    artifact: &Path,
    snapshot_root: &Path,
    result: &Value,
    closeout: &snapshot::Closeout,
    action: &str,
    epoch: u64,
    nonce: &str,
) -> io::Result<Vec<Blob>> {
    let before = result["source_generation"]["before"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_source_before_invalid"))?;
    let generation = result["source_generation"]["after"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_generation_invalid"))?;
    let mut inputs = Vec::new();
    if result["artifact_writer"]
        != json!({"required":true,"path_digest":writer::path_digest(&artifact),"lease_bound":true})
    {
        return Err(data::invalid("development_history_writer_binding_invalid"));
    }
    let transition = &result["authorized_source_transition"];
    if before == generation {
        if transition != &docgen::Evidence::default().transition {
            return Err(data::invalid(
                "development_history_spurious_source_transition",
            ));
        }
    } else {
        let preparation = Blob::read(
            &snapshot_root.join("generation-preparation.json"),
            data::INPUT_MAX_BYTES,
            None,
        )?;
        let value = preparation.json()?;
        if transition
            != &json!({"accepted":true,"contract":"kagiroi.autogenesis.generation_preparation.v1","receipt_path":artifact.join("generation-preparation.json"),"receipt_digest":preparation.digest.strip_prefix("sha256:").unwrap()})
            || value["schema"] != "kagiroi.autogenesis.generation_preparation.v1"
            || value["acceptance_eligible"] != true
            || value["release_proof"] != false
            || value["authorized_generation_transition"] != true
            || value["generated_paths_were_clean_before_write"] != true
            || value["pre_source_generation"] != format!("sha256:{before}")
            || value["post_source_generation"] != format!("sha256:{generation}")
        {
            return Err(data::invalid(
                "development_history_source_transition_invalid",
            ));
        }
        inputs.push(preparation);
    }
    let semantic = result["action_identity"]["semantic_env_digest"]
        .as_str()
        .filter(|s| s.strip_prefix("sha256:").is_some_and(data::hex64))
        .ok_or_else(|| data::invalid("development_history_semantic_environment_invalid"))?;
    let context = Context {
        workspace: workspace.into(),
        artifact: artifact.into(),
        owner_root: owner.into(),
        action: action.into(),
        epoch,
        nonce: nonce.into(),
        admission_generation: before.into(),
        owner_episode_digest: identity::owner_episode_digest(action, epoch, nonce),
        semantic_env_digest: semantic.into(),
    };
    if closeout.cycle["broker_context"] != context.broker_context() {
        return Err(data::invalid(
            "development_history_child_owner_context_mismatch",
        ));
    }
    if !closeout.snapshot_unchanged() || inputs.iter().any(|b| !b.unchanged()) {
        return Err(data::invalid("development_snapshot_candidate_changed"));
    }
    Ok(inputs)
}

/// Which broker policy a bundle's native supervision record is checked
/// against. Each caller names the rule; no rule retries another.
#[derive(Clone, Copy)]
pub enum PolicyBinding<'a> {
    /// The flight being closed now: its recorded policy must be the
    /// checkout's current `broker-policy.v1.json`.
    Current,
    /// A bundle published by an earlier cycle and reached through a
    /// digest-bound pointer or history sample. Its policy is the one its own
    /// prebound recorded; the chain pointer → TerminalV2 → supervision
    /// terminal → prebound is verified link by link instead.
    Recorded { terminal_digest: &'a str },
    /// The bundle of a stopped owner that recovery finishes: the exact
    /// TerminalV2 digest recovery bound, and the prebound digest the owner's
    /// ActiveV2 froze at admission. The chain TerminalV2 → supervision
    /// terminal → prebound must end at that frozen prebound, and the policy
    /// is the one it recorded.
    StoppedOwner {
        terminal_digest: &'a str,
        prebound_digest: &'a str,
    },
}

/// Validates the bundle of the flight being closed now under the current
/// broker policy. Earlier cycles' bundles use [`validate_recorded_bundle`].
pub fn validate_bundle(
    workspace: &Path,
    flights: &Path,
    terminal_path: &Path,
) -> io::Result<Bundle> {
    validate_bundle_under(workspace, flights, terminal_path, PolicyBinding::Current)
}

/// Validates the bundle of a stopped owner that recovery finishes, under the
/// policy its ActiveV2-frozen prebound recorded. See
/// [`PolicyBinding::StoppedOwner`].
pub fn validate_stopped_owner_bundle(
    workspace: &Path,
    flights: &Path,
    terminal_path: &Path,
    terminal_digest: &str,
    prebound_digest: &str,
) -> io::Result<Bundle> {
    validate_bundle_under(
        workspace,
        flights,
        terminal_path,
        PolicyBinding::StoppedOwner {
            terminal_digest,
            prebound_digest,
        },
    )
}

/// Validates a bundle that an earlier cycle published, reached through a
/// pointer or history sample that binds `terminal_digest`. The supervision
/// record is checked under its own frozen prebound, never against the
/// current policy, after the TerminalV2 digest and its process-custody
/// digest are verified.
pub fn validate_recorded_bundle(
    workspace: &Path,
    flights: &Path,
    terminal_path: &Path,
    terminal_digest: &str,
) -> io::Result<Bundle> {
    validate_bundle_under(
        workspace,
        flights,
        terminal_path,
        PolicyBinding::Recorded { terminal_digest },
    )
}

/// The owner result's exact key set. A flight closed now carries the frozen
/// host-admission requirement record. A recorded result is checked in the
/// exact shape it was written in: results written before the record existed
/// have exactly `RESULT_KEYS` without it, and every other result carries a
/// record of the valid shape.
fn result_keys_valid(result: &Value, binding: PolicyBinding) -> bool {
    let key = crate::host_admission::REQUIREMENT_KEY;
    match (binding, result.get(key)) {
        (_, Some(record)) => {
            data::keys(result, RESULT_KEYS)
                && crate::host_admission::requirement_record_shape_valid(record)
        }
        (PolicyBinding::Recorded { .. } | PolicyBinding::StoppedOwner { .. }, None) => {
            let recorded = RESULT_KEYS
                .iter()
                .copied()
                .filter(|name| *name != key)
                .collect::<Vec<_>>();
            data::keys(result, &recorded)
        }
        (PolicyBinding::Current, None) => false,
    }
}

/// The device rule of a bundle's signed directory identities. A device number
/// is assigned at mount time and can differ after the host restarts, so only
/// a bundle that an earlier flight published is checked on the workspace's
/// current device. The flight being closed now and a stopped owner that
/// recovery finishes keep every signed device; no rule retries another.
fn device_rule(workspace: &Path, binding: PolicyBinding) -> io::Result<DeviceRule> {
    match binding {
        PolicyBinding::Recorded { .. } => DeviceRule::recorded(workspace),
        PolicyBinding::Current | PolicyBinding::StoppedOwner { .. } => Ok(DeviceRule::Signed),
    }
}

pub(crate) fn validate_bundle_under(
    workspace: &Path,
    flights: &Path,
    terminal_path: &Path,
    binding: PolicyBinding,
) -> io::Result<Bundle> {
    let terminal_blob = read(terminal_path)?;
    if let PolicyBinding::Recorded { terminal_digest }
    | PolicyBinding::StoppedOwner {
        terminal_digest, ..
    } = binding
        && terminal_blob.digest != terminal_digest
    {
        return Err(data::invalid(
            "development_history_recorded_terminal_digest_mismatch",
        ));
    }
    let terminal = terminal_blob.json()?;
    let action = terminal["action_id"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_action_invalid"))?;
    let generation = terminal["source_generation"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_generation_invalid"))?;
    let epoch = terminal["lease_epoch"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| data::invalid("development_history_epoch_invalid"))?;
    let nonce = terminal["owner_nonce"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_nonce_invalid"))?;
    let owner = workspace
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(action)
        .join(format!("{epoch}.{nonce}"));
    let owner_identity = Directory::private(&owner)?;
    if owner.join("terminal.json") != terminal_path {
        return Err(data::invalid(
            "development_history_terminal_not_canonical_owner",
        ));
    }
    let custody_path = owner.join("native-process-supervision-v1/supervision-terminal.json");
    let custody = read(&custody_path)?;
    let custody_prebound = custody.json()?["prebound_digest"]
        .as_str()
        .filter(|s| s.strip_prefix("sha256:").is_some_and(data::hex64))
        .ok_or_else(|| data::invalid("development_history_custody_prebound_invalid"))?
        .to_owned();
    // The policy rule of every record below the supervision terminal. A
    // pointer or sample record ends at the prebound its supervision terminal
    // names; a stopped owner ends at the prebound its ActiveV2 froze.
    let rule = match binding {
        PolicyBinding::Current => native_supervision::PolicyRule::Current,
        PolicyBinding::Recorded { .. } => native_supervision::PolicyRule::Recorded {
            prebound_digest: &custody_prebound,
        },
        PolicyBinding::StoppedOwner {
            prebound_digest, ..
        } => native_supervision::PolicyRule::Recorded { prebound_digest },
    };
    if !matches!(binding, PolicyBinding::Current)
        && terminal["process_custody"]
            != json!({"required":true,"terminal_path":custody_path.to_string_lossy(),"terminal_digest":custody.digest})
    {
        return Err(data::invalid(
            "development_history_recorded_custody_digest_mismatch",
        ));
    }
    native_supervision::validate_under(
        workspace,
        &owner,
        &custody.digest,
        action,
        epoch,
        nonce,
        rule,
    )
    .map_err(|e| data::invalid(&e))?;
    let diagnostic = read(&owner.join("native-same-posix-session-diagnostic.json"))?;
    let diagnostic_value = diagnostic.json()?;
    let platform = diagnostic_value["platform"]
        .as_str()
        .ok_or_else(|| data::invalid("development_history_platform_missing"))?;
    let replacement = match platform {
        "macos" => "MacVzExecutionDomainV1",
        "linux" => "LinuxCgroupExecutionDomainV1",
        _ => return Err(data::invalid("development_history_platform_invalid")),
    };
    if diagnostic.bytes
        != evidence::native_diagnostic(&evidence::NativeDiagnostic {
            platform,
            replacement_contract: replacement,
            execution_class: "authority-free-local-diagnostic",
            action_id: action,
            epoch,
            nonce,
            custody_terminal_path: &custody_path.to_string_lossy(),
            custody_terminal_digest: &custody.digest,
        })
    {
        return Err(data::invalid(
            "development_history_native_diagnostic_invalid",
        ));
    }
    let result_blob = read(&owner.join("result.json"))?;
    let result = result_blob.json()?;
    let publication_blob = read(&owner.join("publication.json"))?;
    let capture_ref = &terminal["captured_stdout_control_terminal"];
    let capsule_ref = &terminal["wrapper_capsule_custody"];
    let mut expected = data::unique_json(&evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: Some((capture_ref, capsule_ref)),
        action_id: action,
        source_generation: generation,
        epoch,
        nonce,
        result_path: &result_blob.path.to_string_lossy(),
        result_digest: &result_blob.digest,
        publication_path: &publication_blob.path.to_string_lossy(),
        publication_digest: &publication_blob.digest,
        diagnostics: vec![(
            diagnostic.path.to_string_lossy().into_owned(),
            diagnostic.digest.clone(),
        )],
        custody_terminal_path: &custody_path.to_string_lossy(),
        custody_terminal_digest: &custody.digest,
        status: "done",
        blocked: false,
        reason: "not_applicable",
        exit_code: 0,
    }))?;
    expected["snapshot_manifest"] = terminal["snapshot_manifest"].clone();
    if terminal != expected {
        return Err(data::invalid(
            "development_history_terminal_contract_invalid",
        ));
    }
    let inactive_capture =
        json!({"required":false,"path":"","digest":"","transaction_identity":""});
    let inactive_capsule = json!({"required":false,"terminal_path":"","terminal_digest":""});
    let mut components = Vec::new();
    if capture_ref["required"] == true {
        let capture = capture::validate_bundle_under(
            workspace,
            &owner,
            &flights.join(action),
            &terminal,
            &result,
            rule,
        )?;
        components.extend(capture.components);
    } else if capture_ref != &inactive_capture || capsule_ref != &inactive_capsule {
        return Err(data::invalid(
            "development_history_inactive_capture_invalid",
        ));
    }
    let before = result["source_generation"]["before"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("development_history_source_before_invalid"))?;
    if !result_keys_valid(&result, binding)
        || result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["status"] != "done"
        || result["blocked"] != false
        || result["blocking_reason"] != "not_applicable"
        || result["acceptance_eligible"] != false
        || result["release_proof"] != false
        || result["publication_complete"] != false
        || result["owner_terminal"] != json!({"path":"","digest":"","adoption_snapshot_digest":""})
        || result["action_identity"]["digest"] != action
        || result["action_identity"]["execution_class"] != "authority-free-local-diagnostic"
        || result["action_identity"]["execution_class_in_identity"] != true
        || result["request_metadata"]["execution_class"] != "authority-free-local-diagnostic"
        || result["request_metadata"]["execution_class_in_action_identity"] != true
        || result["lease"]["epoch"] != epoch
        || result["lease"]["owner_nonce"] != nonce
        || result["execution"]["role"] != "owner"
        || result["execution"]["exit_code"] != 0
        || result["source_generation"]["after"] != generation
        || result["source_generation"]["stable"] != true
        || result["source_generation"]["continuity_accepted"] != true
        || result["source_generation"]["unchanged"] != (before == generation)
    {
        return Err(data::invalid("development_history_result_contract_invalid"));
    }
    let (manifest_blob, manifest, artifact, closeout) =
        snapshot::validate_manifest(workspace, &terminal["snapshot_manifest"], generation)?;
    let snapshot_root = manifest_blob.path.parent().unwrap();
    let prebound = read(&owner.join("native-process-supervision-v1/supervision-prebound.json"))?;
    if prebound.digest != custody_prebound {
        return Err(data::invalid("development_history_prebound_rebound"));
    }
    let launch = crate::native_launch::read_launch(&owner, &prebound)?;
    let devices = device_rule(workspace, binding)?;
    let original_root = launch
        .resources
        .development_snapshot
        .as_ref()
        .ok_or_else(|| data::invalid("development_history_signed_snapshot_root_missing"))?;
    snapshot::tree::verify_root_under(original_root, snapshot_root, devices)?;
    let signed_intent = crate::native_recovery::snapshot::retirement::history_intent(
        &owner,
        &terminal_blob,
        devices,
    )?;
    let mut signed_inputs = snapshot::preparation::authenticate_intent(
        &owner,
        &launch.resources,
        &signed_intent.value,
        devices,
        &mut || Ok(()),
    )?;
    if signed_intent.value["action_id"] != action
        || signed_intent.value["lease_epoch"] != epoch
        || signed_intent.value["owner_nonce"] != nonce
        || signed_intent.value["snapshot"]["canonical_manifest_path"] != json!(manifest_blob.path)
        || signed_intent.value["snapshot"]["manifest_digest"] != manifest_blob.digest
    {
        return Err(data::invalid("development_history_signed_intent_mismatch"));
    }
    let signed_binding: snapshot::tree::Binding =
        serde_json::from_value(signed_intent.value["snapshot"]["original_tree"].clone())
            .map_err(|_| data::invalid("development_history_signed_tree_invalid"))?;
    let signed_tree = signed_binding.verified_under(snapshot_root, &mut || Ok(()), devices)?;
    if let Some(plan) = &signed_intent.durable {
        signed_inputs.push(plan.clone());
    }
    components.push(data::encode(&signed_intent.value));
    let candidate = snapshot::json_file(snapshot_root, "provisional-broker-result.json")?;
    for field in [
        "action_identity",
        "source_generation",
        "authorized_source_transition",
        "development_cycle_parent_observation",
        "artifact_writer",
        "command",
        "lease",
    ] {
        if candidate[field] != result[field] {
            return Err(data::invalid(
                "development_history_candidate_owner_binding_mismatch",
            ));
        }
    }
    let candidate_inputs = validate_snapshot_candidate(
        workspace,
        &owner,
        &artifact,
        snapshot_root,
        &result,
        &closeout,
        action,
        epoch,
        nonce,
    )?;
    let mut expected_publication =
        data::unique_json(&evidence::publication(&evidence::Publication {
            snapshot: None,
            action_id: action,
            source_generation: generation,
            epoch,
            nonce,
            result_path: &result_blob.path.to_string_lossy(),
            result_digest_hex: result_blob.digest.strip_prefix("sha256:").unwrap(),
            terminal_path: &terminal_blob.path.to_string_lossy(),
            transition: &result["authorized_source_transition"],
        }))?;
    expected_publication["snapshot_required"] = json!(true);
    expected_publication["snapshot_manifest_path"] = terminal["snapshot_manifest"]["path"].clone();
    expected_publication["snapshot_manifest_digest"] =
        terminal["snapshot_manifest"]["digest"].clone();
    if publication_blob.json()? != expected_publication {
        return Err(data::invalid(
            "development_history_publication_binding_invalid",
        ));
    }
    for name in [
        ".result.stage.json",
        ".result.write.json",
        ".publication.stage.json",
        ".publication.write.json",
        ".terminal.stage.json",
        ".terminal.write.json",
    ] {
        if fsio::lexists(&owner.join(name)) {
            return Err(data::invalid(
                "development_history_partial_owner_publication",
            ));
        }
    }
    let mut inputs = vec![
        result_blob,
        publication_blob,
        custody,
        diagnostic,
        prebound,
        launch.blob,
    ];
    inputs.extend(candidate_inputs);
    inputs.extend(signed_inputs);
    if !owner_identity.unchanged()
        || !terminal_blob.unchanged()
        || !manifest_blob.unchanged()
        || inputs.iter().any(|blob| !blob.unchanged())
        || !signed_intent.unchanged()
    {
        return Err(data::invalid(
            "development_history_chain_changed_during_validation",
        ));
    }
    components.extend(inputs.iter().map(|blob| blob.bytes.clone()));
    components.push(manifest_blob.bytes.clone());
    components.push(terminal_blob.bytes.clone());
    Ok(Bundle {
        terminal: terminal_blob,
        result,
        manifest: manifest_blob,
        manifest_value: manifest,
        artifact,
        closeout,
        epoch,
        components,
        inputs,
        signed_tree,
    })
}

pub fn collect(workspace: &Path, flights: &Path, artifact: &Path) -> parent::History {
    let mut history = parent::History::default();
    let directory = artifact.join("broker-process-exit-history");
    let Ok(identity) = Directory::protected(&directory) else {
        return history;
    };
    let Ok(entries) = fs::read_dir(&directory) else {
        return history;
    };
    let mut entries = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|s| s == "json"))
        .collect::<Vec<_>>();
    entries.sort();
    for path in entries {
        if let Ok((id, value)) = validated_sample(workspace, flights, artifact, &path) {
            history.add(id, value);
        }
    }
    if !identity.unchanged() {
        return parent::History::default();
    }
    history
}
fn validated_sample(
    workspace: &Path,
    flights: &Path,
    artifact: &Path,
    path: &Path,
) -> io::Result<(String, u64)> {
    let blob = read(path)?;
    let sample = blob.json()?;
    if !data::keys(&sample, HISTORY_KEYS)
        || sample["schema"] != "kagiroi.build_flight_broker.development_cycle_exit_sample.v3"
        || sample["binding_pending"] != false
        || sample["acceptance_eligible"] != false
        || sample["release_proof"] != false
        || sample["role"] != "terminal_bound_native_diagnostic_history"
        || sample["blocking_reason"] != HISTORY_REASON
    {
        return Err(data::invalid("development_history_sample_invalid"));
    }
    let terminal = bound(workspace, &sample["final_broker_terminal"], true)?;
    let bundle = validate_recorded_bundle(workspace, flights, &terminal.path, &terminal.digest)?;
    if bundle.closeout.plan_only
        || bundle.artifact != artifact
        || bundle.terminal.digest != terminal.digest
        || sample["cycle_id"] != bundle.manifest_value["cycle_id"]
        || sample["source_generation"] != bundle.manifest_value["source_generation"]
        || sample["snapshot_manifest"] != bundle.manifest_ref(workspace)?
        || sample["terminal_to_process_exit_ms"]
            != bundle.closeout.observation["terminal_to_process_exit_ms"]
        || !blob.unchanged()
        || !terminal.unchanged()
        || !bundle.unchanged()
    {
        return Err(data::invalid("development_history_sample_binding_mismatch"));
    }
    Ok((
        sample["cycle_id"].as_str().unwrap().into(),
        sample["terminal_to_process_exit_ms"].as_u64().unwrap(),
    ))
}

/// Binds the closed flight's history. `binding` is [`PolicyBinding::Current`]
/// for the live owner closing itself and [`PolicyBinding::StoppedOwner`] for
/// the recovery that finishes a stopped owner's exact terminal.
pub fn finalize(
    workspace: &Path,
    flights: &Path,
    terminal_path: &Path,
    binding: PolicyBinding,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<Option<Publication>> {
    fence()?;
    if matches!(binding, PolicyBinding::Recorded { .. }) {
        return Err(data::invalid(
            "development_history_finalize_binding_invalid",
        ));
    }
    let label = match binding {
        PolicyBinding::StoppedOwner { .. } => "stopped_owner",
        PolicyBinding::Current | PolicyBinding::Recorded { .. } => "current_flight",
    };
    let bundle = validate_bundle_under(workspace, flights, terminal_path, binding)
        .map_err(attribute(label))?;
    if bundle.closeout.plan_only {
        return Ok(None);
    }
    let id = bundle.manifest_value["cycle_id"].as_str().unwrap();
    let generation = &bundle.manifest_value["source_generation"];
    let terminal_ref = bundle.terminal_ref(workspace)?;
    let manifest_ref = bundle.manifest_ref(workspace)?;
    let terminal_ms = &bundle.closeout.observation["terminal_to_process_exit_ms"];
    let transaction = publication::Transaction::load(
        &bundle.terminal,
        [
            bundle
                .artifact
                .join("broker-process-exit-history")
                .join(format!("{id}.json")),
            bundle.artifact.join("history").join(format!("{id}.json")),
            bundle.artifact.join("broker-process-exit-current.json"),
        ],
        fence,
    )?;
    let mut sample = transaction
        .original(1)?
        .ok_or_else(|| data::invalid("development_history_child_sample_missing"))?;
    if !data::keys(&sample, SAMPLE_KEYS)
        || sample["schema"] != "kagiroi.autogenesis.development_cycle_sample.v5"
        || !parent::impacted_feedback_valid(&sample)
        || sample["cycle_id"] != id
        || &sample["source_generation"] != generation
        || sample["release_proof"] != false
        || sample["terminal_observation_owner"] != "BuildFlightBrokerV1"
        || sample["acceptance_eligible"] != false
    {
        return Err(data::invalid("development_history_child_sample_invalid"));
    }
    let pending = sample["binding_pending"] == true
        && sample["final_broker_terminal"].is_null()
        && sample["snapshot_manifest"].is_null();
    let already = sample["binding_pending"] == false
        && sample["final_broker_terminal"] == terminal_ref
        && sample["snapshot_manifest"] == manifest_ref;
    if !pending && !already {
        return Err(data::invalid("development_history_child_sample_conflict"));
    }
    sample["terminal_to_process_exit_ms"] = terminal_ms.clone();
    sample["final_broker_terminal"] = terminal_ref.clone();
    sample["snapshot_manifest"] = manifest_ref.clone();
    sample["binding_pending"] = json!(false);
    let history = json!({"schema":"kagiroi.build_flight_broker.development_cycle_exit_sample.v3","cycle_id":id,"source_generation":generation,"terminal_to_process_exit_ms":terminal_ms,"final_broker_terminal":terminal_ref,"snapshot_manifest":manifest_ref,"binding_pending":false,"release_proof":false,"acceptance_eligible":false,"role":"terminal_bound_native_diagnostic_history","blocking_reason":HISTORY_REASON});
    if transaction.original(0)?.is_some_and(|old| old != history) {
        return Err(data::invalid("development_history_broker_sample_conflict"));
    }
    let pointer = json!({"schema":"kagiroi.build_flight_broker.development_cycle_diagnostic_pointer.v1","cycle_id":id,"snapshot_path":snapshot::relative(workspace,bundle.manifest.path.parent().unwrap())?,"manifest_path":manifest_ref["path"],"manifest_digest":manifest_ref["digest"],"source_generation":generation,"final_broker_terminal":terminal_ref,"snapshot_manifest":manifest_ref,"release_proof":false,"acceptance_eligible":false});
    let next_pointer = if let Some(previous) = transaction.original(2)? {
        let (value, epoch) = validate_pointer_value(workspace, flights, &bundle.artifact, previous)
            .map_err(attribute("previous_pointer"))?;
        if epoch == bundle.epoch && value != pointer {
            return Err(data::invalid(
                "development_history_same_epoch_pointer_conflict",
            ));
        }
        if epoch < bundle.epoch { pointer } else { value }
    } else {
        pointer
    };
    let publication = transaction.publish(&[history, sample, next_pointer], &mut || {
        fence()?;
        if !bundle.unchanged() {
            return Err(data::invalid(
                "development_history_bundle_changed_during_publication",
            ));
        }
        Ok(())
    })?;
    fence()?;
    if !bundle.unchanged() {
        return Err(data::invalid(
            "development_history_terminal_changed_after_binding",
        ));
    }
    publication.require_current_closed()?;
    Ok(Some(publication))
}
/// A history binding rejection and the bundle it came from. Its message is the
/// inner reason, so every existing reason string stays the same.
#[derive(Debug)]
struct BundleRejection {
    bundle: &'static str,
    source: io::Error,
}
impl std::fmt::Display for BundleRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.source.fmt(f)
    }
}
impl std::error::Error for BundleRejection {}
fn attribute(bundle: &'static str) -> impl FnOnce(io::Error) -> io::Error {
    move |error| {
        if error
            .get_ref()
            .is_some_and(|inner| inner.is::<BundleRejection>())
        {
            return error;
        }
        io::Error::new(
            error.kind(),
            BundleRejection {
                bundle,
                source: error,
            },
        )
    }
}
/// Diagnostic detail of a history binding rejection: which bundle (the
/// flight being closed, a stopped owner that recovery finishes, or the
/// previous pointer) and, for a signed identity, each differing field with
/// its signed and observed value. Null for any other error. It never makes
/// a rejected bundle acceptable.
pub fn rejection_detail(error: &io::Error) -> Value {
    let Some(rejection) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<BundleRejection>())
    else {
        return Value::Null;
    };
    json!({"bundle":rejection.bundle,"reason":rejection.source.to_string(),
        "identity":IdentityMismatch::detail(&rejection.source).cloned().unwrap_or(Value::Null)})
}

/// The exact fields of a current pointer, before any of its references is
/// read.
pub(super) fn pointer_form(value: &Value) -> bool {
    data::keys(value, POINTER_KEYS)
        && value["schema"] == "kagiroi.build_flight_broker.development_cycle_diagnostic_pointer.v1"
        && value["release_proof"] == false
        && value["acceptance_eligible"] == false
        && value["manifest_path"] == value["snapshot_manifest"]["path"]
        && value["manifest_digest"] == value["snapshot_manifest"]["digest"]
}

fn validate_pointer_value(
    workspace: &Path,
    flights: &Path,
    artifact: &Path,
    value: Value,
) -> io::Result<(Value, u64)> {
    if !pointer_form(&value) {
        return Err(data::invalid("development_history_pointer_invalid"));
    }
    let terminal = bound(workspace, &value["final_broker_terminal"], true)?;
    let bundle = validate_recorded_bundle(workspace, flights, &terminal.path, &terminal.digest)?;
    if bundle.closeout.plan_only
        || bundle.artifact != artifact
        || bundle.terminal.digest != terminal.digest
        || value["snapshot_manifest"] != bundle.manifest_ref(workspace)?
        || value["manifest_path"] != value["snapshot_manifest"]["path"]
        || value["manifest_digest"] != value["snapshot_manifest"]["digest"]
        || value["snapshot_path"]
            != json!(snapshot::relative(
                workspace,
                bundle.manifest.path.parent().unwrap()
            )?)
        || value["cycle_id"] != bundle.manifest_value["cycle_id"]
        || value["source_generation"] != bundle.manifest_value["source_generation"]
        || !bundle.unchanged()
    {
        return Err(data::invalid(
            "development_history_pointer_binding_mismatch",
        ));
    }
    Ok((value, bundle.epoch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_admission::{REQUIREMENT_KEY, REQUIREMENT_SCHEMA};

    fn result(with_requirement: bool) -> Value {
        let mut value = json!({});
        for key in RESULT_KEYS {
            value[*key] = json!(null);
        }
        if with_requirement {
            value[REQUIREMENT_KEY] = json!({"schema":REQUIREMENT_SCHEMA,"required":false,
                "config_path":"/checkout/.git/kagiroi/host-admission.json","config_digest":null,
                "config_identity":null,"ledger_dir":null,"policy_digest":null});
        } else {
            value.as_object_mut().unwrap().remove(REQUIREMENT_KEY);
        }
        value
    }

    #[test]
    fn only_a_recorded_bundle_is_checked_on_the_workspace_device() {
        use std::os::unix::fs::MetadataExt;
        let temp = tempfile::tempdir().unwrap();
        let workspace = fs::canonicalize(temp.path()).unwrap();
        let device = fs::metadata(&workspace).unwrap().dev();
        let digest = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(
            device_rule(&workspace, PolicyBinding::Current).unwrap(),
            DeviceRule::Signed
        );
        assert_eq!(
            device_rule(
                &workspace,
                PolicyBinding::StoppedOwner {
                    terminal_digest: digest,
                    prebound_digest: digest,
                }
            )
            .unwrap(),
            DeviceRule::Signed
        );
        assert_eq!(
            device_rule(
                &workspace,
                PolicyBinding::Recorded {
                    terminal_digest: digest
                }
            )
            .unwrap(),
            DeviceRule::Workspace(device)
        );
    }

    #[test]
    fn a_bundle_rejection_names_its_bundle_and_keeps_the_reason() {
        let inner = IdentityMismatch::error(
            "snapshot_tree_signed_root_changed",
            Path::new("/workspace/out/cycles/previous"),
            DeviceRule::Workspace(7),
            vec![json!({"field":"inode","signed":1,"observed":2})],
        );
        let error = attribute("previous_pointer")(inner);
        assert_eq!(error.to_string(), "snapshot_tree_signed_root_changed");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        // An outer label never replaces the bundle that was rejected.
        let error = attribute("current_flight")(error);
        let detail = rejection_detail(&error);
        assert_eq!(detail["bundle"], "previous_pointer");
        assert_eq!(detail["reason"], "snapshot_tree_signed_root_changed");
        assert_eq!(detail["identity"]["differences"][0]["field"], "inode");
        let plain = attribute("stopped_owner")(data::invalid("development_history_epoch_invalid"));
        assert_eq!(
            rejection_detail(&plain),
            json!({"bundle":"stopped_owner","reason":"development_history_epoch_invalid","identity":null})
        );
        assert!(rejection_detail(&data::invalid("other")).is_null());
    }

    #[test]
    fn recorded_results_keep_the_exact_key_set_they_were_written_with() {
        let current = PolicyBinding::Current;
        let recorded = PolicyBinding::Recorded {
            terminal_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        };
        let present = result(true);
        let absent = result(false);
        assert_eq!(absent.as_object().unwrap().len(), RESULT_KEYS.len() - 1);
        // A result written before the requirement record existed is a valid
        // record, never a valid result of the flight being closed now.
        assert!(result_keys_valid(&present, current));
        assert!(result_keys_valid(&present, recorded));
        assert!(result_keys_valid(&absent, recorded));
        assert!(!result_keys_valid(&absent, current));
        // Without the record, the remaining set must be exact.
        let mut short = absent.clone();
        short.as_object_mut().unwrap().remove("lease");
        assert!(!result_keys_valid(&short, recorded));
        let mut extra = absent.clone();
        extra["unexpected"] = json!(null);
        assert!(!result_keys_valid(&extra, recorded));
        let mut renamed = short.clone();
        renamed["unexpected"] = json!(null);
        assert!(!result_keys_valid(&renamed, recorded));
        // A present record keeps its shape check under both rules.
        let mut drifted = present.clone();
        drifted[REQUIREMENT_KEY]["required"] = json!("no");
        assert!(!result_keys_valid(&drifted, recorded));
        assert!(!result_keys_valid(&drifted, current));
        let mut null_record = present.clone();
        null_record[REQUIREMENT_KEY] = Value::Null;
        assert!(!result_keys_valid(&null_record, recorded));
        let mut present_extra = present;
        present_extra["unexpected"] = json!(null);
        assert!(!result_keys_valid(&present_extra, recorded));
    }
}
