//! Failure-only preservation before snapshot publication. The original empty
//! root or its authenticated allocation chain is fixed before any move; owner
//! publication and writer retirement use the existing common protocols.
use super::{Binding, Cleanup, DEADLINE_MS, execution, prepared, publication_started};
use crate::{
    devcycle, fsio, hostproc,
    native_recovery::{self, owner, publication::Fixed},
    native_resources::DirectoryBinding,
    protected_data as data,
    scheduler::Active,
};
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{io, path::Path, sync::atomic::AtomicI32};

const RECORD: &str = "development-interruption.json";
const PLAN: &str = "development-interruption-plan.json";

pub(super) fn present(active: &Active) -> io::Result<bool> {
    Ok(
        Fixed::new(&active.owner_evidence_root, PLAN)?.topology()?.0 != 0
            || Fixed::new(&active.owner_evidence_root, RECORD)?
                .topology()?
                .0
                != 0,
    )
}

struct Original {
    binding: Binding,
    owner: Directory,
    root: DirectoryBinding,
    writer: devcycle::writer::Claim,
    active_digest: String,
    prepared: Option<prepared::Original>,
    execution: Option<execution::Observed>,
}
impl Original {
    fn load(
        active: &Active,
        saved: Option<&Value>,
        fence: &mut impl FnMut() -> io::Result<()>,
    ) -> io::Result<Self> {
        fence()?;
        if !super::eligible(active) || publication_started(active)? {
            return Err(data::invalid(
                "native_development_interruption_scope_invalid",
            ));
        }
        let binding = Binding::load(active)?;
        let resources = &binding.launch.resources;
        let writer = resources
            .development_writer
            .clone()
            .ok_or_else(|| data::invalid("native_development_interruption_writer_missing"))?;
        let root = resources
            .development_snapshot
            .clone()
            .ok_or_else(|| data::invalid("native_development_interruption_root_missing"))?;
        writer.validate_active(active)?;
        let has_preparation =
            devcycle::snapshot::preparation::present(&active.owner_evidence_root)?;
        let saved_preparation = saved
            .and_then(|value| value.get("prepared"))
            .filter(|value| !value.is_null());
        if saved.is_some() && saved_preparation.is_some() != has_preparation {
            return Err(data::invalid(
                "native_development_preparation_presence_changed",
            ));
        }
        let prepared = if has_preparation {
            Some(prepared::Original::load(
                active,
                resources,
                saved_preparation,
                fence,
            )?)
        } else {
            None
        };
        let candidate = prepared
            .as_ref()
            .map(|prepared| prepared.candidate(active))
            .transpose()?;
        let execution = execution::Observed::load(active, candidate)?;
        if saved.is_some_and(|saved| {
            saved["execution_observation"]
                != json!(execution.as_ref().map(execution::Observed::saved))
        }) {
            return Err(data::invalid(
                "native_development_execution_observation_changed",
            ));
        }
        let value = Self {
            binding,
            owner: Directory::private(&active.owner_evidence_root)?,
            root,
            writer,
            active_digest: active.digest.clone(),
            prepared,
            execution,
        };
        value.unchanged(fence)?;
        Ok(value)
    }
    fn unchanged(&self, fence: &mut impl FnMut() -> io::Result<()>) -> io::Result<()> {
        fence()?;
        if super::publication_started_at(&self.owner.path)? {
            return Err(data::invalid(
                "native_development_publication_stage_changed",
            ));
        }
        if let Some(prepared) = &self.prepared {
            prepared.unchanged(fence)?;
        } else {
            if devcycle::snapshot::preparation::present(&self.owner.path)? {
                return Err(data::invalid(
                    "native_development_preparation_presence_changed",
                ));
            }
            devcycle::snapshot::tree::verify_empty(&self.owner.path, &self.root)?;
        }
        if !self.owner.unchanged()
            || !self.binding.unchanged()
            || self
                .execution
                .as_ref()
                .is_some_and(|execution| !execution.unchanged())
        {
            return Err(data::invalid(
                "native_development_interruption_inputs_changed",
            ));
        }
        Ok(())
    }
    fn completed(&self) -> io::Result<()> {
        if let Some(prepared) = &self.prepared {
            prepared.completed()?;
        }
        Ok(())
    }
    fn current_writer(&self) -> io::Result<()> {
        devcycle::writer::retirement::verify_current_or_retiring(
            &self.owner.path,
            &self.active_digest,
            &self.writer,
        )
    }
    fn plan_value(&self, cleanup: &Cleanup) -> Value {
        json!({
            "schema":"kagiroi.build_broker.development_interruption_plan.v1",
            "contract":"NativeDevelopmentInterruptionPlanV1",
            "state":"failure_resources_planned",
            "active_digest":self.active_digest,
            "prebound":{"path":self.binding.prebound.path,"digest":self.binding.prebound.digest},
            "launch":{"path":self.binding.launch.blob.path,"digest":self.binding.launch.blob.digest},
            "process_cleanup":cleanup.reference(),
            "original_writer":self.writer,"original_snapshot_root":self.root,
            "snapshot_publication_started":false,"prepared":self.prepared.as_ref().map(prepared::Original::saved),
            "execution_observation":self.execution.as_ref().map(execution::Observed::saved),
            "owner_terminal_required":true,"writer_retirement_required":true,
            "workload_replayed":false,"role":"diagnostic_fallback",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        })
    }
    fn terminal_value(&self, cleanup: &Cleanup, plan: &Blob) -> Value {
        let root = self
            .prepared
            .as_ref()
            .map(|value| value.final_directory())
            .unwrap_or(&self.root.path);
        json!({"schema":"kagiroi.build_broker.development_interruption.v1",
            "contract":"NativeDevelopmentInterruptionV1","state":"original_resources_preserved",
            "active_digest":self.active_digest,"plan":{"path":plan.path,"digest":plan.digest},
            "process_cleanup":cleanup.reference(),"root_retained_at":root,
            "preparation_record_required":self.prepared.is_some(),"snapshot_publication_started":false,
            "owner_terminal_required":true,"writer_retirement_required":true,"workload_replayed":false,
            "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
}

pub(super) fn admissible(active: &Active) -> io::Result<()> {
    // Admission selects an authenticated protocol. Bulk tree inspection stays
    // inside preserve's bounded, interruptible recovery after process cleanup.
    let binding = Binding::load(active)?;
    binding
        .launch
        .resources
        .development_writer
        .as_ref()
        .ok_or_else(|| data::invalid("native_development_interruption_writer_missing"))?
        .validate_active(active)?;
    let root = binding
        .launch
        .resources
        .development_snapshot
        .as_ref()
        .ok_or_else(|| data::invalid("native_development_interruption_root_missing"))?;
    devcycle::snapshot::tree::validate_reservation(&active.owner_evidence_root, root)
}

pub struct Closed {
    pub terminal: Blob,
    plan: Blob,
    original: Original,
}
impl Closed {
    pub fn reference(&self) -> Value {
        json!({"path":self.terminal.path,"digest":self.terminal.digest})
    }
    // Historical readers do not require the artifact writer to remain absent:
    // a later owner may have legitimately acquired that separate writer path.
    pub fn unchanged(&self) -> bool {
        self.terminal.unchanged()
            && self.plan.unchanged()
            && self.original.unchanged(&mut || Ok(())).is_ok()
            && self.original.completed().is_ok()
    }
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.unchanged() {
            return Err(data::invalid("native_development_interruption_changed"));
        }
        self.original.current_writer()
    }
    pub fn components(&self) -> Vec<Vec<u8>> {
        let mut values = vec![
            self.plan.bytes.clone(),
            self.terminal.bytes.clone(),
            self.original.binding.prebound.bytes.clone(),
            self.original.binding.launch.blob.bytes.clone(),
        ];
        if let Some(prepared) = &self.original.prepared {
            values.extend(prepared.components());
        }
        if let Some(execution) = &self.original.execution {
            values.extend(execution.components());
        }
        values
    }
    pub(crate) fn retain_execution(&self, result: &mut Value) {
        if let Some(execution) = &self.original.execution {
            execution.retain_in_failure(result);
        }
    }
}

pub fn validate(active: &Active, cleanup: &Cleanup) -> io::Result<Closed> {
    let plan_slot = Fixed::new(&active.owner_evidence_root, PLAN)?;
    if plan_slot.topology()?.0 != 4 {
        return Err(data::invalid(
            "native_development_interruption_plan_not_final",
        ));
    }
    let plan = Blob::read(&plan_slot.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let value = plan.json()?;
    let original = Original::load(active, Some(&value), &mut || Ok(()))?;
    if value != original.plan_value(cleanup) {
        return Err(data::invalid(
            "native_development_interruption_plan_invalid",
        ));
    }
    original.completed()?;
    let slot = Fixed::new(&active.owner_evidence_root, RECORD)?;
    if cleanup.active_digest != active.digest || slot.topology()?.0 != 4 {
        return Err(data::invalid("native_development_interruption_not_final"));
    }
    let terminal = Blob::read(&slot.path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    if terminal.bytes != data::encode(&original.terminal_value(cleanup, &plan)) {
        return Err(data::invalid(
            "native_development_interruption_record_invalid",
        ));
    }
    let closed = Closed {
        terminal,
        plan,
        original,
    };
    if !closed.unchanged() || !cleanup.unchanged() {
        return Err(data::invalid("native_development_interruption_changed"));
    }
    Ok(closed)
}

fn preserve(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
) -> io::Result<Closed> {
    let deadline = hostproc::monotonic_ms() + DEADLINE_MS;
    let mut budget = || native_recovery::check_budget(interrupt, deadline);
    let slot = Fixed::new(&active.owner_evidence_root, PLAN)?;
    let saved = slot.candidate()?;
    let saved_value = saved.as_deref().map(data::unique_json).transpose()?;
    let original = Original::load(active, saved_value.as_ref(), &mut budget)?;
    original.writer.validate_scheduler_root(active_path)?;
    let bytes = data::encode(&original.plan_value(cleanup));
    if bytes.len() > fsio::MAX_RECEIPT_BYTES || saved.as_ref().is_some_and(|saved| *saved != bytes)
    {
        return Err(data::invalid(
            "native_development_interruption_plan_changed_or_oversized",
        ));
    }
    let mut fence = || {
        original
            .binding
            .fence(active_path, active, interrupt, deadline)?;
        original.unchanged(&mut || native_recovery::check_budget(interrupt, deadline))?;
        original.current_writer()?;
        if cleanup.active_digest != active.digest || !cleanup.unchanged() {
            return Err(data::invalid(
                "native_development_interruption_cleanup_changed",
            ));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    let plan = slot.publish(&bytes, &mut fence)?;
    fence()?;
    // Reentry and the first effect use the same already-frozen description.
    let original = Original::load(active, Some(&plan.json()?), &mut budget)?;
    let mut fence = || {
        original
            .binding
            .fence(active_path, active, interrupt, deadline)?;
        original.unchanged(&mut || native_recovery::check_budget(interrupt, deadline))?;
        original.current_writer()?;
        if !plan.unchanged() || cleanup.active_digest != active.digest || !cleanup.unchanged() {
            return Err(data::invalid(
                "native_development_interruption_plan_or_cleanup_changed",
            ));
        }
        cleanup.require_empty_session()
    };
    fence()?;
    if let Some(prepared) = &original.prepared {
        prepared.seal_records(&mut fence)?;
        prepared.invalidate(&mut budget, &mut fence)?;
    }
    original.completed()?;
    let terminal = Fixed::new(&active.owner_evidence_root, RECORD)?.publish(
        &data::encode(&original.terminal_value(cleanup, &plan)),
        &mut || {
            fence()?;
            original.completed()
        },
    )?;
    fence()?;
    // The current observation already hashed these bytes and checked both
    // sides of the move. Retain it through closeout; a new historical reader
    // still performs its own full verification in validate().
    let closed = Closed {
        terminal,
        plan,
        original,
    };
    if !closed.unchanged() || !cleanup.unchanged() {
        return Err(data::invalid("native_development_interruption_changed"));
    }
    budget()?;
    Ok(closed)
}

pub struct Finalized {
    terminal: Blob,
    resources: Closed,
    writer: devcycle::writer::retirement::Retired,
}
impl Finalized {
    pub fn require_current_closed(&self) -> io::Result<()> {
        if !self.terminal.unchanged() || !self.resources.unchanged() {
            return Err(data::invalid(
                "native_development_interruption_finalization_changed",
            ));
        }
        self.writer.require_current_closed()
    }
}

pub fn recover_owner(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    observed_source: &str,
    interrupt: &AtomicI32,
) -> io::Result<Finalized> {
    let resources = preserve(active_path, active, cleanup, interrupt)?;
    let chain =
        owner::materialize_failure(active_path, active, cleanup, observed_source, interrupt)?;
    finish(
        active_path,
        active,
        cleanup,
        interrupt,
        resources,
        chain.terminal.clone(),
        || chain.unchanged(),
    )
}

// Recovery-generated publications resume through their own durable plan.
// A partially published original cannot enter this path.
pub(crate) fn original_terminal_present(active: &Active) -> io::Result<bool> {
    if !fsio::lexists(&active.terminal_path) {
        return Ok(false);
    }
    let terminal = Blob::read(&active.terminal_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    Ok(terminal.json()?["process_custody"]["terminal_path"]
        == json!(crate::scheduler::supervision_paths(&active.owner_evidence_root).terminal))
}

/// A deadline can leave a blocked owner terminal and a real, verified child
/// timeout. Both the rejected parent observation and that child are required.
/// These facts retire a failed writer only after admission verifies settlement.
fn original_timeout(
    active: &Active,
    owner: &Value,
    result: &Value,
    process: &Value,
) -> io::Result<[Blob; 2]> {
    let invalid = || data::invalid("native_development_original_timeout_invalid");
    let root = Path::new(
        active.value["owner_repo_root"]
            .as_str()
            .ok_or_else(invalid)?,
    );
    let code = process["lanes"][0]["exit_code"]
        .as_i64()
        .ok_or_else(invalid)?;
    if !matches!(code, 124 | 137 | 143)
        || owner["verdict"]["exit_code"] != 78
        || owner["verdict"]["blocking_reason"] != devcycle::parent::UNOWNED
        || process["reason"] != "process_custody_workloads_complete"
        || process["status"] != "terminal_clean"
        || process["cleanup_complete"] != true
        || process["member_count"] != 0
        || process["escape_detected"] != false
        || process["interrupted"] != false
        || process["timed_out"] != true
        || result["execution"]["wrapper_exit_code"] != code
        || result["child_receipt"]["verified"] != true
    {
        return Err(invalid());
    }
    let child = execution::bound_child(active, result, root, code as i32)?;
    let receipt = child.json()?;
    if receipt["timed_out"] != true
        || receipt["blocking_reason"] != "wrapped_command_timeout"
        || receipt["status"] != "awaiting_review"
        || receipt["blocked"] != true
    {
        return Err(invalid());
    }
    let parent = Blob::read(
        &active
            .owner_evidence_root
            .join("development-cycle-parent-rejection.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )?;
    let reference = &result["development_cycle_parent_observation"];
    let rejection = parent.json()?;
    if reference["required"] != true
        || reference["accepted"] != false
        || reference["path"] != json!(parent.path)
        || reference["digest"] != parent.digest.trim_start_matches("sha256:")
        || rejection["schema"] != "kagiroi.build_flight_broker.development_cycle_process_exit.v1"
        || rejection["broker_context"]["action_id"] != format!("sha256:{}", active.action)
        || rejection["broker_context"]["owner_episode_digest"]
            != crate::identity::owner_episode_digest(&active.action, active.epoch, &active.nonce)
        || rejection["broker_context"]["semantic_env_digest"]
            != result["action_identity"]["semantic_env_digest"]
        || rejection["source_generation"] != format!("sha256:{}", active.generation)
        || rejection["broker_context"]["source_generation"] != rejection["source_generation"]
        || rejection["artifact_root_mutated"] != false
        || !rejection["cycle_id"].is_null()
        || !rejection["terminal_event"].is_null()
        || rejection["wrapper_exit_code"] != code
        || rejection["blocking_reason"] != devcycle::parent::UNOWNED
        || rejection["blocked"] != true
        || rejection["acceptance_eligible"] != false
        || rejection["release_proof"] != false
        || rejection["direct_merge"] != false
    {
        return Err(invalid());
    }
    Ok([child, parent])
}

pub(crate) fn retire_original_interruption(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    verdict: &crate::flight::OwnerVerdict,
    interrupt: &AtomicI32,
) -> io::Result<Finalized> {
    let read = |path: &Path| Blob::read(path, fsio::MAX_RECEIPT_BYTES, Some(0o600));
    let (path, digest) = verdict.terminal_binding();
    let terminal = read(path)?;
    let result = read(&active.result_path)?;
    let publication = read(&active.publication_path)?;
    let custody = read(&crate::scheduler::supervision_paths(&active.owner_evidence_root).terminal)?;
    let owner = terminal.json()?;
    let observed = result.json()?;
    let process = custody.json()?;
    let seed = &active.value["result_seed"];
    let timeout_receipts = if process["timed_out"] == true {
        Some(original_timeout(active, &owner, &observed, &process)?)
    } else {
        if !matches!(
            owner["verdict"]["exit_code"].as_i64(),
            Some(129 | 130 | 143)
        ) || owner["verdict"]["blocking_reason"] != "broker_interrupted"
            || process["timed_out"] != false
            || process["interrupted"] != true
            || process["reason"] != "process_custody_broker_signal"
            || observed["execution"].get("wrapper_exit_code") != Some(&Value::Null)
            || observed["child_receipt"] != seed["child_receipt"]
            || observed["development_cycle_parent_observation"]
                != seed["development_cycle_parent_observation"]
        {
            return Err(data::invalid(
                "native_development_original_interruption_invalid",
            ));
        }
        None
    };
    if terminal.digest != digest
        || owner["owner_artifacts"]["result_digest"] != result.digest
        || owner["owner_artifacts"]["publication_digest"] != publication.digest
        || owner["process_custody"]["terminal_path"] != json!(custody.path)
        || owner["process_custody"]["terminal_digest"] != custody.digest
        || owner["verdict"]["blocked"] != true
        || owner["verdict"]["status"] != "awaiting_review"
        || owner["snapshot_manifest"]["required"] != false
        || process["launch_record"]["required"] != true
        || observed["command"] != seed["command"]
        || observed["source_generation"]["unchanged"] != true
        || observed["source_generation"]["after"] != active.generation
        || observed["authorized_source_transition"] != seed["authorized_source_transition"]
    {
        return Err(data::invalid(
            "native_development_original_interruption_invalid",
        ));
    }
    // preserve validates the recorded launch, the historical supervision
    // terminal and the exact unpublished resource frontier under Active.
    let resources = preserve(active_path, active, cleanup, interrupt)?;
    if resources.original.prepared.is_some() || resources.original.execution.is_none() {
        return Err(data::invalid(
            "native_development_original_interruption_frontier_invalid",
        ));
    }
    let unchanged = || {
        terminal.unchanged()
            && result.unchanged()
            && publication.unchanged()
            && custody.unchanged()
            && timeout_receipts
                .as_ref()
                .is_none_or(|items| items.iter().all(Blob::unchanged))
    };
    if !unchanged() {
        return Err(data::invalid("native_development_owner_chain_changed"));
    }
    // A stopped native Cargo child can own a separate session. Its verified
    // settlement must precede writer retirement; the outer terminal is insufficient.
    crate::host_admission::retire_verified(active, verdict)?;
    finish(
        active_path,
        active,
        cleanup,
        interrupt,
        resources,
        terminal.clone(),
        unchanged,
    )
}

fn finish(
    active_path: &Path,
    active: &Active,
    cleanup: &Cleanup,
    interrupt: &AtomicI32,
    resources: Closed,
    terminal: Blob,
    evidence_unchanged: impl Fn() -> bool,
) -> io::Result<Finalized> {
    let deadline = hostproc::monotonic_ms() + DEADLINE_MS;
    let mut fence = || {
        resources
            .original
            .binding
            .fence(active_path, active, interrupt, deadline)?;
        resources.require_current_closed()?;
        if !cleanup.unchanged() || cleanup.active_digest != active.digest {
            return Err(data::invalid(
                "native_development_interruption_cleanup_changed",
            ));
        }
        cleanup.require_empty_session()?;
        if !evidence_unchanged() {
            return Err(data::invalid("native_development_owner_chain_changed"));
        }
        native_recovery::check_budget(interrupt, deadline)
    };
    let writer = devcycle::writer::retirement::retire(
        active_path,
        active,
        &terminal,
        &resources.original.writer,
        &mut fence,
    )?;
    fence()?;
    let finalized = Finalized {
        terminal,
        resources,
        writer,
    };
    finalized.require_current_closed()?;
    Ok(finalized)
}
