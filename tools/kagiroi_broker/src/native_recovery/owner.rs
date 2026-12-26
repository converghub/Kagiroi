//! Durable failure publication for an ordinary native owner, or an unpublished
//! capture, docgen or snapshot with independently validated failure-only
//! cleanup.
//! A completed original terminal and producer commits never use this path.
use super::{
    Binding, Cleanup, DEADLINE_MS, capture_journal, capture_resources, publication::Fixed, snapshot,
};
use crate::{evidence, fsio, hostproc, protected_data as data, scheduler::Active};
use base64::{Engine, engine::general_purpose::STANDARD};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

const PLAN: &str = "recovery-owner-plan.json";

pub fn ordinary(active: &Active) -> bool {
    let seed = &active.value["result_seed"];
    let Some(command) = seed["command"].as_array().and_then(|v| {
        v.iter()
            .map(|arg| arg.as_str().map(|s| s.as_bytes().to_vec()))
            .collect::<Option<Vec<_>>>()
    }) else {
        return false;
    };
    !command.is_empty()
        && active.value["capture"]["required"] == false
        && active.value["wrapper_capsule"]["required"] == false
        && seed["development_cycle_parent_observation"]["required"] == false
        && seed["artifact_writer"]["required"] == false
        && seed["feedback_only_broker_observation"]["required"] == false
        && seed["command"] != json!(crate::docgen::COMMAND)
        && crate::prebuilt::Profile::detect(&command).is_none()
        && crate::containerization_producer::Kind::detect(&command).is_none()
}

/// A prebuilt producer that stopped before its durable publication plan has
/// the same failure-only closure as an ordinary owner. A plan, once any part
/// of it exists, is the only producer authority and never takes this path.
fn unplanned_prebuilt(active: &Active) -> bool {
    super::prebuilt::eligible(active) && !super::prebuilt::planned(active)
}

/// The exact ActiveV2 failure seed. Recovery adds only its own observations;
/// an unobserved wrapper exit stays null under the broker verdict 78.
pub(super) fn validated_seed(active: &Active) -> io::Result<Value> {
    let result = active.value["result_seed"].clone();
    if result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["status"] != "awaiting_review"
        || result["blocked"] != true
        || result["blocking_reason"] != "stale_owner_process_exit"
        || result["execution"]["exit_code"] != 78
        || result["execution"]["role"] != "owner"
        || result["execution"]["pid"] != active.pid
        || result["execution"].get("wrapper_exit_code") != Some(&Value::Null)
        || result["lease"]["epoch"] != active.epoch
        || result["lease"]["owner_nonce"] != active.nonce
        || result["lease"]["owner_pid"] != active.pid
        || result["action_identity"]["digest"] != active.action
        || result["action_identity"]["execution_class"] != active.execution_class
        || result["source_generation"]["before"] != active.generation
        || result["acceptance_eligible"] != false
        || result["release_proof"] != false
        || result["publication_complete"] != false
        || result["child_receipt"] != json!({"path":"","digest":"","verified":false})
        || result["authorized_source_transition"] != crate::docgen::Evidence::default().transition
    {
        return Err(data::invalid("native_recovery_owner_seed_invalid"));
    }
    Ok(result)
}

pub(crate) enum ResourceClosure {
    Unpublished(capture_resources::Closed),
    DocgenUnpublished(super::docgen::Closed),
    RolledBack(capture_journal::Closed),
    SnapshotAborted(snapshot::Closed),
    DevelopmentUnpublished(snapshot::unpublished::Closed),
    ContainerizationUnplanned(super::containerization::Closed),
}
impl ResourceClosure {
    /// `mode` only selects how an aborted snapshot's tree bytes are checked.
    fn validate(
        active: &Active,
        cleanup: &Cleanup,
        mode: snapshot::TreeMode<'_>,
    ) -> io::Result<Self> {
        if super::containerization::eligible(active) {
            super::containerization::validate(active, cleanup).map(Self::ContainerizationUnplanned)
        } else if super::docgen::eligible(active) {
            super::docgen::validate(active, cleanup).map(Self::DocgenUnpublished)
        } else if snapshot::eligible(active) {
            if snapshot::publication_started(active)? {
                snapshot::validate_abort_with(active, cleanup, mode).map(Self::SnapshotAborted)
            } else {
                snapshot::unpublished::validate(active, cleanup).map(Self::DevelopmentUnpublished)
            }
        } else if capture_resources::unpublished_route(active)? {
            capture_resources::validate(active, cleanup).map(Self::Unpublished)
        } else {
            capture_journal::validate(active, cleanup).map(Self::RolledBack)
        }
    }
    pub fn reference(&self) -> Value {
        match self {
            Self::Unpublished(value) => value.reference(),
            Self::DocgenUnpublished(value) => value.reference(),
            Self::RolledBack(value) => value.reference(),
            Self::SnapshotAborted(value) => value.reference(),
            Self::DevelopmentUnpublished(value) => value.reference(),
            Self::ContainerizationUnplanned(value) => value.reference(),
        }
    }
    pub fn unchanged(&self) -> bool {
        match self {
            Self::Unpublished(value) => value.unchanged(),
            Self::DocgenUnpublished(value) => value.unchanged(),
            Self::RolledBack(value) => value.unchanged(),
            Self::SnapshotAborted(value) => value.unchanged(),
            Self::DevelopmentUnpublished(value) => value.unchanged(),
            Self::ContainerizationUnplanned(value) => value.unchanged(),
        }
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        match self {
            Self::Unpublished(value) => value.components(),
            Self::DocgenUnpublished(value) => value.components(),
            Self::RolledBack(value) => value.components(),
            Self::SnapshotAborted(value) => value.components(),
            Self::DevelopmentUnpublished(value) => value.components(),
            Self::ContainerizationUnplanned(value) => value.components(),
        }
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        match self {
            Self::Unpublished(value) => value.require_current_closed(),
            Self::DocgenUnpublished(value) => value.require_current_closed(),
            Self::RolledBack(value) => value.require_current_closed(),
            Self::SnapshotAborted(value) => value.require_current_closed(),
            Self::DevelopmentUnpublished(value) => value.require_current_closed(),
            Self::ContainerizationUnplanned(value) => value.require_current_closed(),
        }
    }
    fn snapshot_witness(&self, active: &Active) -> Option<snapshot::Witness> {
        match self {
            Self::SnapshotAborted(value) => value.witness(active),
            _ => None,
        }
    }
    fn snapshot_inputs_unchanged(&self) -> bool {
        match self {
            Self::SnapshotAborted(value) => value.inputs_unchanged(),
            _ => true,
        }
    }
    fn failure_diagnostic(&self) -> Option<&Blob> {
        match self {
            Self::SnapshotAborted(value) => Some(&value.terminal),
            Self::DevelopmentUnpublished(value) => Some(&value.terminal),
            _ => None,
        }
    }
}

struct Plan {
    value: Value,
    result: Vec<u8>,
    publication: Vec<u8>,
    terminal: Vec<u8>,
    resources: Option<ResourceClosure>,
    originals: Vec<crate::reserved_publication::archive::Archive>,
    control_stage: Option<std::path::PathBuf>,
}
pub(super) fn payload(path: &Path, bytes: &[u8]) -> Value {
    json!({"path":path,"digest":fsio::sha256_label(bytes),"payload_b64":STANDARD.encode(bytes)})
}
fn plan(
    active: &Active,
    cleanup: &Cleanup,
    source: &str,
    saved_originals: Option<&Value>,
    mode: snapshot::TreeMode<'_>,
) -> io::Result<Plan> {
    let owner = &active.owner_evidence_root;
    if !(ordinary(active)
        || unplanned_prebuilt(active)
        || capture_resources::eligible(active)
        || super::docgen::eligible(active)
        || (super::containerization::eligible(active) && !super::containerization::planned(active))
        || snapshot::eligible(active))
        || !data::hex64(source)
        || cleanup.active_digest != active.digest
        || active.result_path != owner.join("result.json")
        || active.publication_path != owner.join("publication.json")
        || active.terminal_path != owner.join("terminal.json")
        || active.terminal_stage_path != owner.join(".terminal.stage.json")
        || active.terminal_write_stage_path != owner.join(".terminal.write.json")
    {
        return Err(data::invalid("native_recovery_owner_scope_invalid"));
    }
    let resources = if capture_resources::eligible(active)
        || super::docgen::eligible(active)
        || snapshot::eligible(active)
        || super::containerization::eligible(active)
    {
        Some(ResourceClosure::validate(active, cleanup, mode)?)
    } else {
        None
    };
    let control_stage = if capture_resources::eligible(active) {
        Some(capture_resources::paths(active)?.control_stage)
    } else {
        None
    };
    let source = match &resources {
        Some(ResourceClosure::SnapshotAborted(closed)) => closed.source(),
        _ => source,
    };
    let originals = if matches!(
        resources,
        Some(ResourceClosure::RolledBack(_) | ResourceClosure::SnapshotAborted(_))
    ) {
        if saved_originals.is_some_and(|v| *v != json!([])) {
            return Err(data::invalid("native_recovery_duplicate_original_archive"));
        }
        Vec::new()
    } else {
        original_archives(active, saved_originals, control_stage.as_deref())?
    };
    let mut result = validated_seed(active)?;
    if let Some(ResourceClosure::RolledBack(closed)) = &resources {
        result["captured_stdout_transaction_v2"] = closed.transaction()?;
    }
    if let Some(ResourceClosure::DevelopmentUnpublished(closed)) = &resources {
        closed.retain_execution(&mut result);
    }
    if let Some(ResourceClosure::SnapshotAborted(closed)) = &resources {
        // The original snapshot intent already fixed these exact failed bytes.
        // Keep its real observed wrapper status and generated-source transition.
        result = closed.result().clone();
    } else {
        // These are observations made by recovery, not a fabricated child result.
        result["source_generation"]["after"] = json!(source);
        result["source_generation"]["stable"] = json!(source == active.generation);
        result["stale_owner_recovered"] = json!(true);
    }
    let result_bytes = data::encode(&result);
    let result_digest = fsio::sha256_label(&result_bytes);
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &active.action,
        source_generation: source,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
        terminal_path: &active.terminal_path.to_string_lossy(),
        transition: &result["authorized_source_transition"],
    });
    let publication = data::encode(&data::unique_json(&publication)?);
    if let Some(ResourceClosure::SnapshotAborted(closed)) = &resources {
        if publication != closed.publication() {
            return Err(data::invalid(
                "native_snapshot_fixed_failure_publication_changed",
            ));
        }
    }
    let capture_control = json!({"required":false,"path":"","digest":"","transaction_identity":""});
    let resource_reference = resources.as_ref().map(|value| value.reference());
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: resource_reference
            .as_ref()
            .filter(|_| {
                resources
                    .as_ref()
                    .is_none_or(|v| v.failure_diagnostic().is_none())
            })
            .map(|reference| (&capture_control, reference)),
        action_id: &active.action,
        source_generation: source,
        epoch: active.epoch,
        nonce: &active.nonce,
        result_path: &active.result_path.to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &active.publication_path.to_string_lossy(),
        publication_digest: &fsio::sha256_label(&publication),
        diagnostics: resources
            .as_ref()
            .and_then(ResourceClosure::failure_diagnostic)
            .map(|record| {
                vec![(
                    record.path.to_string_lossy().into_owned(),
                    record.digest.clone(),
                )]
            })
            .unwrap_or_default(),
        custody_terminal_path: &cleanup.terminal.path.to_string_lossy(),
        custody_terminal_digest: &cleanup.terminal.digest,
        status: "awaiting_review",
        blocked: true,
        reason: result["blocking_reason"].as_str().unwrap(),
        exit_code: 78,
    });
    let mut value = json!({"schema":"kagiroi.build_broker.native_recovery_owner_plan.v1","contract":"NativeRecoveryOwnerPublicationV1",
        "state":"failure_planned","active_digest":active.digest,"process_cleanup":cleanup.reference(),"source_after":source,
        "result":payload(&active.result_path,&result_bytes),"publication":payload(&active.publication_path,&publication),
        "terminal":payload(&active.terminal_path,&terminal),"effect_class":"local_owner_failure_publication",
        "authorization_mode":"validated_stale_owner_custody","rollback_posture":"preserve_existing_frontiers",
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        "original_publication":originals});
    if let Some(reference) = resource_reference {
        value[if snapshot::eligible(active) {
            "snapshot_resource_cleanup"
        } else if super::docgen::eligible(active) {
            "docgen_resource_cleanup"
        } else {
            "capture_resource_cleanup"
        }] = reference;
    }
    Ok(Plan {
        value,
        result: result_bytes,
        publication,
        terminal,
        resources,
        originals,
        control_stage,
    })
}

fn original_archives(
    active: &Active,
    saved: Option<&Value>,
    control_stage: Option<&Path>,
) -> io::Result<Vec<crate::reserved_publication::archive::Archive>> {
    use crate::reserved_publication::{self as reserved, archive::Archive};
    let binding = Binding::load(active)?;
    let resources = &binding.launch.resources;
    let owners = resources
        .owner_publications
        .as_ref()
        .ok_or_else(|| data::invalid("native_recovery_publication_bindings_missing"))?;
    let owner = &active.owner_evidence_root;
    owners.validate(owner)?;
    let mut files = reserved::OWNER_STEMS
        .iter()
        .map(|stem| (*stem, &owners.files[*stem]))
        .collect::<Vec<_>>();
    if let Some(control) = &resources.capture_control {
        files.push((reserved::CONTROL, control));
    }
    if resources.feedback_observation.is_some() {
        return Err(data::invalid("retired_diagnostic_reservation"));
    }
    let records: Vec<Archive> = if let Some(saved) = saved {
        let records: Vec<Archive> = serde_json::from_value(saved.clone())
            .map_err(|_| data::invalid("native_recovery_original_archives_invalid"))?;
        if serde_json::to_value(&records).map_err(io::Error::other)? != *saved {
            return Err(data::invalid(
                "native_recovery_original_archives_encoding_invalid",
            ));
        }
        records
    } else {
        files
            .iter()
            .map(|(stem, file)| Archive::capture(owner, stem, file, control_stage))
            .collect::<io::Result<Vec<_>>>()?
    };
    if records.len() != files.len() {
        return Err(data::invalid(
            "native_recovery_original_archives_count_invalid",
        ));
    }
    for (record, (stem, file)) in records.iter().zip(files) {
        record.validate(owner, file, control_stage)?;
        let opaque = stem == "result" && (ordinary(active) || unplanned_prebuilt(active));
        if record.stem != stem
            || record.original_mask != 1
            || (!opaque && !record.bytes()?.is_empty())
        {
            return Err(data::invalid(
                "native_recovery_original_archive_not_unpublished",
            ));
        }
    }
    Ok(records)
}

pub struct Chain {
    pub terminal: Blob,
    plan: Blob,
    result: Blob,
    publication: Blob,
    cleanup: Cleanup,
    root: Directory,
    resources: Option<ResourceClosure>,
    originals: Vec<crate::reserved_publication::archive::Retained>,
}
impl Chain {
    pub fn failure_diagnostics_match(&self, diagnostics: &[Value]) -> bool {
        match self
            .resources
            .as_ref()
            .and_then(ResourceClosure::failure_diagnostic)
        {
            Some(record) => {
                diagnostics
                    == [json!({
                        "path":record.path,"digest":record.digest,
                        "acceptance_eligible":false,"release_proof":false,
                    })]
            }
            _ => diagnostics.is_empty(),
        }
    }
    pub fn unchanged(&self) -> bool {
        self.root.unchanged()
            && self.plan.unchanged()
            && self.result.unchanged()
            && self.publication.unchanged()
            && self.terminal.unchanged()
            && self.cleanup.unchanged()
            && self
                .originals
                .iter()
                .all(crate::reserved_publication::archive::Retained::unchanged)
            && self
                .resources
                .as_ref()
                .is_none_or(|value| value.unchanged())
    }
    /// The receipts and signed records of an aborted snapshot are still the
    /// objects this chain read (identity and bytes).
    pub(crate) fn snapshot_inputs_unchanged(&self) -> bool {
        self.resources
            .as_ref()
            .is_none_or(ResourceClosure::snapshot_inputs_unchanged)
    }
    /// The verified tree bytes of the phase that built this chain, if any.
    pub(crate) fn snapshot_witness(&self, active: &Active) -> Option<snapshot::Witness> {
        self.resources
            .as_ref()
            .and_then(|resources| resources.snapshot_witness(active))
    }
    pub fn adoption_components(&self) -> Vec<Vec<u8>> {
        let mut bytes = vec![self.plan.bytes.clone(), self.cleanup.terminal.bytes.clone()];
        bytes.extend(self.cleanup.inputs.iter().map(|blob| blob.bytes.clone()));
        bytes.extend(self.originals.iter().map(|record| record.bytes().to_vec()));
        if let Some(resources) = &self.resources {
            bytes.extend(resources.components());
        }
        bytes
    }
}

/// Caller holds the scheduler lock. No existing owner frontier is replaced.
/// The plan freezes all bytes before the first owner publication, so a later
/// request resumes the same failure even if the current source has changed.
pub fn materialize_failure(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    observed_source: &str,
    interrupt: &AtomicI32,
) -> io::Result<Chain> {
    let binding = Binding::load(active)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let deadline = hostproc::monotonic_ms() + DEADLINE_MS;
    let fence = || {
        binding.fence(active_path, active, interrupt, deadline)?;
        if !root.unchanged() || !cleanup.unchanged() || cleanup.active_digest != active.digest {
            return Err(data::invalid("native_recovery_owner_inputs_changed"));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let intent = Fixed::new(&root.path, PLAN)?;
    let result_file = Fixed::owner(&root.path, "result")?;
    let publication_file = Fixed::owner(&root.path, "publication")?;
    let terminal_file = Fixed::owner(&root.path, "terminal")?;
    let saved = intent.candidate()?;
    let decision = if let Some(bytes) = &saved {
        let value = data::unique_json(bytes)?;
        let source = value["source_after"]
            .as_str()
            .ok_or_else(|| data::invalid("native_recovery_owner_source_missing"))?;
        let expected = plan(
            active,
            cleanup,
            source,
            Some(&value["original_publication"]),
            snapshot::TreeMode::Establish,
        )?;
        if data::encode(&expected.value) != *bytes {
            return Err(data::invalid("native_recovery_owner_plan_invalid"));
        }
        expected
    } else {
        plan(
            active,
            cleanup,
            observed_source,
            None,
            snapshot::TreeMode::Establish,
        )?
    };
    let witness = decision
        .resources
        .as_ref()
        .and_then(|resources| resources.snapshot_witness(active));
    if let Some(resources) = &decision.resources {
        resources.require_current_closed()?;
    }
    // An aborted snapshot re-evaluates the same entry predicates at every
    // effect fence: custody and the complete abort proof as a fresh plan with
    // the phase witness. The decision's own closure then compares every tree
    // byte (`require_current_closed`), once per fence.
    let source_after = decision.value["source_after"]
        .as_str()
        .ok_or_else(|| data::invalid("native_recovery_owner_source_missing"))?;
    let reentry = || -> io::Result<()> {
        let Some(witness) = &witness else {
            return Ok(());
        };
        super::validate(active, Some(&cleanup.terminal.digest))?;
        let again = plan(
            active,
            cleanup,
            source_after,
            Some(&decision.value["original_publication"]),
            snapshot::TreeMode::Reuse(witness),
        )?;
        if data::encode(&again.value) != data::encode(&decision.value) {
            return Err(data::invalid("native_recovery_owner_reentry_changed"));
        }
        Ok(())
    };
    // Inspect every slot before the first mutation. A foreign/partial result
    // does not authorize overwriting it or publishing a successor beside it.
    for (file, expected) in [
        (&result_file, &decision.result),
        (&publication_file, &decision.publication),
        (&terminal_file, &decision.terminal),
    ] {
        if let Some(bytes) = file.candidate()? {
            if saved.is_none() || bytes != *expected {
                return Err(data::invalid("native_recovery_unplanned_owner_frontier"));
            }
        }
    }
    let intent = intent.publish(&data::encode(&decision.value), &mut || {
        fence()?;
        reentry()?;
        match &decision.resources {
            Some(resources) if witness.is_some() => resources.require_current_closed(),
            _ => Ok(()),
        }
    })?;
    let mut publication_fence = || {
        fence()?;
        if !intent.unchanged() {
            return Err(data::invalid("native_recovery_owner_plan_changed"));
        }
        reentry()?;
        if let Some(resources) = &decision.resources {
            resources.require_current_closed()?;
        }
        Ok(())
    };
    for original in &decision.originals {
        if fsio::lexists(&original.file.path) {
            original.preserve(
                &root.path,
                decision.control_stage.as_deref(),
                &mut publication_fence,
            )?;
        } else {
            // This plan only archives reservation-only originals. Once their
            // reservation is retired, canonical slots may belong to the new
            // failure publication validated above, never to the old owner.
            original.check(&root.path, decision.control_stage.as_deref(), true)?;
        }
    }
    let originals = decision
        .originals
        .iter()
        .map(|original| original.retained(&root.path, decision.control_stage.as_deref()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut final_fence = || {
        publication_fence()?;
        if originals.iter().any(|record| !record.unchanged()) {
            return Err(data::invalid("native_recovery_original_archive_changed"));
        }
        Ok(())
    };
    result_file.publish(&decision.result, &mut final_fence)?;
    publication_file.publish(&decision.publication, &mut final_fence)?;
    terminal_file.publish(&decision.terminal, &mut final_fence)?;
    let chain = validate_with(
        active,
        None,
        witness
            .as_ref()
            .map_or(snapshot::TreeMode::Digest, snapshot::TreeMode::Reuse),
    )?;
    final_fence()?;
    Ok(chain)
}

/// Read-only historical validation; this never replaces `recheck_current` at
/// the scheduler's effect/retirement boundary.
pub fn validate(active: &Active, expected_terminal_digest: Option<&str>) -> io::Result<Chain> {
    validate_with(active, expected_terminal_digest, snapshot::TreeMode::Digest)
}
/// The same predicates as `validate`; an aborted snapshot's tree bytes are
/// established once per phase and compared with every current byte at the
/// chain's final check (`Chain::unchanged`) of each later validation.
pub(crate) fn validate_with(
    active: &Active,
    expected_terminal_digest: Option<&str>,
    mode: snapshot::TreeMode<'_>,
) -> io::Result<Chain> {
    let cleanup = super::validate(active, None)?;
    let root = Directory::private(&active.owner_evidence_root)?;
    let intent = Blob::read(&root.path.join(PLAN), fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = intent.json()?;
    let source = value["source_after"]
        .as_str()
        .ok_or_else(|| data::invalid("native_recovery_owner_source_missing"))?;
    let decision = plan(
        active,
        &cleanup,
        source,
        Some(&value["original_publication"]),
        mode,
    )?;
    if intent.bytes != data::encode(&decision.value) {
        return Err(data::invalid("native_recovery_owner_plan_invalid"));
    }
    for name in [format!(".{PLAN}.stage"), format!(".{PLAN}.write")] {
        if fsio::lexists(&root.path.join(name)) {
            return Err(data::invalid("native_recovery_owner_plan_incomplete"));
        }
    }
    let read = |stem, expected: &[u8]| -> io::Result<Blob> {
        let slot = Fixed::owner(&root.path, stem)?;
        // Blob requires the final single-link inode. Also reject a dangling
        // stage/write even when it is a separate inode with identical bytes.
        for name in [format!(".{stem}.stage.json"), format!(".{stem}.write.json")] {
            if fsio::lexists(&root.path.join(name)) {
                return Err(data::invalid(
                    "native_recovery_owner_publication_incomplete",
                ));
            }
        }
        let blob = Blob::read(&slot.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        if blob.bytes != expected {
            return Err(data::invalid("native_recovery_owner_publication_invalid"));
        }
        Ok(blob)
    };
    let result = read("result", &decision.result)?;
    let publication = read("publication", &decision.publication)?;
    let terminal = read("terminal", &decision.terminal)?;
    if expected_terminal_digest.is_some_and(|expected| expected != terminal.digest) {
        return Err(data::invalid(
            "native_recovery_owner_terminal_digest_invalid",
        ));
    }
    let originals = decision
        .originals
        .iter()
        .map(|record| record.retained(&root.path, decision.control_stage.as_deref()))
        .collect::<io::Result<Vec<_>>>()?;
    let chain = Chain {
        terminal,
        plan: intent,
        result,
        publication,
        cleanup,
        root,
        resources: decision.resources,
        originals,
    };
    if !chain.unchanged() {
        return Err(data::invalid(
            "native_recovery_owner_changed_during_validation",
        ));
    }
    Ok(chain)
}

/// Reconstruct only the historical, frozen descriptor for a read-only reader.
/// It is not a current scheduler observation: effect paths must still hold the
/// scheduler lock, read ActiveV2 there, and call `recheck_current`.
fn frozen_active(owner: &Path, action: &str, epoch: u64, nonce: &str) -> io::Result<Active> {
    if !data::hex64(action) || !data::hex64(nonce) || epoch == 0 {
        return Err(data::invalid(
            "native_recovery_reader_owner_identity_invalid",
        ));
    }
    let owner_directory = Directory::private(owner)?;
    if owner.file_name().and_then(|v| v.to_str()) != Some(format!("{epoch}.{nonce}").as_str())
        || owner
            .parent()
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            != Some(action)
    {
        return Err(data::invalid("native_recovery_reader_owner_path_invalid"));
    }
    let intent = Blob::read(
        &owner
            .join("native-process-supervision-v1")
            .join(super::INTENT),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let record = intent.json()?;
    let value = &record["active_record"];
    let payload = data::encode(value);
    let digest = fsio::sha256_label(&payload);
    let pid = value["pid"]
        .as_i64()
        .filter(|pid| *pid > 1 && *pid <= i32::MAX as i64)
        .ok_or_else(|| data::invalid("native_recovery_reader_pid_invalid"))?;
    let identity = value["pid_identity"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("native_recovery_reader_birth_invalid"))?
        .to_owned();
    let generation = value["source_generation"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("native_recovery_reader_source_invalid"))?
        .to_owned();
    if !data::keys(value, crate::scheduler::ACTIVE_KEYS)
        || value["schema"] != "kagiroi.build_flight_broker.active.v2"
        || value["execution_class"] != "authority-free-local-diagnostic"
        || value["action_id"] != action
        || value["lease_epoch"] != epoch
        || value["owner_nonce"] != nonce
        || value["owner_evidence_root"] != owner.to_string_lossy().as_ref()
        || record["active_digest"] != digest
    {
        return Err(data::invalid("native_recovery_reader_snapshot_invalid"));
    }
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
        if value[key] != owner.join(name).to_string_lossy().as_ref() {
            return Err(data::invalid(
                "native_recovery_reader_snapshot_path_invalid",
            ));
        }
    }
    let custody = &value["process_custody"];
    let paths = crate::scheduler::supervision_paths(owner);
    if !data::keys(
        custody,
        &[
            "required",
            "prebound_path",
            "terminal_path",
            "prebound_digest",
        ],
    ) || custody["required"] != true
        || custody["prebound_path"] != paths.prebound.to_string_lossy().as_ref()
        || custody["terminal_path"] != paths.terminal.to_string_lossy().as_ref()
        || !data::digest(&custody["prebound_digest"])
        || !intent.unchanged()
        || !owner_directory.unchanged()
    {
        return Err(data::invalid(
            "native_recovery_reader_custody_binding_invalid",
        ));
    }
    Ok(Active {
        value: value.clone(),
        payload,
        digest,
        nlink: 1,
        pid,
        epoch,
        action: action.into(),
        generation,
        nonce: nonce.into(),
        identity,
        execution_class: "authority-free-local-diagnostic".into(),
        custody: crate::scheduler::Custody::Native,
        owner_evidence_root: owner.into(),
        terminal_path: owner.join("terminal.json"),
        terminal_stage_path: owner.join(".terminal.stage.json"),
        terminal_write_stage_path: owner.join(".terminal.write.json"),
        result_path: owner.join("result.json"),
        publication_path: owner.join("publication.json"),
    })
}

/// Existing TerminalV2 readers may consume a recovered *failure*. A valid
/// cleanup record by itself cannot turn a result into success or acceptance.
pub fn validate_reference(
    owner: &Path,
    custody_digest: &str,
    action: &str,
    epoch: u64,
    nonce: &str,
) -> io::Result<Chain> {
    let active = frozen_active(owner, action, epoch, nonce)?;
    let chain = validate(&active, None)?;
    if chain.cleanup.terminal.digest != custody_digest || !chain.unchanged() {
        return Err(data::invalid(
            "native_recovery_reader_cleanup_digest_invalid",
        ));
    }
    Ok(chain)
}
