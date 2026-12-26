//! Explicit diagnostic reuse for a Task-recorded request. Fresh process
//! receipts remain unchanged; adopted results have their own observation.
use super::*;
use kagiroi_task_runtime::verification_reuse::{POWER_GATE_ID, VerifiedPowerReuse};
use kagiroi_task_runtime::verification_reuse_execution::{
    CurrentExecutionBinding, GateReuseSession, binding_from_frozen, frozen_plan_value,
};
use kagiroi_task_runtime::verification_reuse_request::TrustedReuseRequest;

pub(super) struct ReuseExecution {
    pub session: GateReuseSession,
    pub binding: CurrentExecutionBinding,
}

impl ReuseExecution {
    pub fn prepare(
        cycle_id: Option<&str>,
        args: &GatePlanArgs,
        report: &Value,
        source: &str,
    ) -> Result<Option<Self>> {
        if !args.run_invalidated
            || args.isolated_candidate_execution != Some(CandidateExecution::SeatbeltCargo)
            || !report["gates"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|g| g["invalidated"] == true && g["gate_id"] == POWER_GATE_ID)
        {
            return Ok(None);
        }
        let Some(cycle_id) = cycle_id else {
            return Ok(None);
        };
        // Direct diagnostic cycles can have a managed parent but no Task.
        // An invalid inherited descriptor is never an unmanaged fallback.
        if unsafe { libc::fcntl(201, libc::F_GETFD) } < 0 {
            return Ok(None);
        }
        let checkout = fs::canonicalize(".")?;
        let parent = kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(&checkout)?;
        if parent.storage_parent().is_none() {
            return Ok(None);
        }
        let Some(request) = TrustedReuseRequest::from_inherited(&checkout)? else {
            return Ok(None);
        };
        let frozen = frozen_plan_value(cycle_id, report)?;
        let path = args.artifact_dir.join("gate-reuse-plan-input.json");
        write_json(&path, &frozen)?;
        let bytes = fs::read(&path)?;
        let binding = binding_from_frozen(&bytes, report, cycle_id, source)?;
        let session = GateReuseSession::new(request, binding.clone())?;
        Ok(Some(Self { session, binding }))
    }

    pub fn current_record(&self, execution_dir: &Path) -> Result<()> {
        write_json(
            &execution_dir.join(format!("{POWER_GATE_ID}.reuse-context.json")),
            &self.session.current_record(),
        )
    }

    pub fn result_set(
        &self,
        plan: &Value,
        measurements: &[Value],
        execution_dir: &Path,
    ) -> Result<autogenesis_core::gate_reuse::ResultSetShape> {
        let required = plan["gates"]
            .as_array()
            .context("reuse plan gates missing")?
            .iter()
            .filter(|g| g["invalidated"] == true)
            .map(|g| g["gate_id"].as_str().unwrap_or_default().to_string())
            .collect::<Vec<_>>();
        let mut fresh = Vec::new();
        let mut reused = Vec::new();
        for measurement in measurements {
            let id = measurement["gate_id"]
                .as_str()
                .context("reuse result gate missing")?;
            ensure!(
                required.iter().any(|v| v == id),
                "unknown reuse result gate"
            );
            if measurement["execution_kind"] == "reused_result" {
                ensure!(
                    id == POWER_GATE_ID
                        && measurement["process_executed"] == false
                        && measurement.get("execution_receipt").is_none(),
                    "reuse result forged fresh execution"
                );
                reused.push(read_json(&execution_dir.join(format!("{id}.reuse.json")))?);
            } else {
                ensure!(
                    measurement.get("execution_kind").is_none(),
                    "unknown gate result kind"
                );
                fresh.push(read_json(&execution_dir.join(format!("{id}.json")))?);
            }
        }
        autogenesis_core::gate_reuse::validate_result_shapes(
            &required,
            &fresh,
            &reused,
            &autogenesis_core::gate_reuse::CurrentBinding {
                cycle_id: &self.binding.cycle_id,
                source_generation: &self.binding.source_generation,
                plan_sha256: &self.binding.plan_sha256,
                plan_input_digest: &self.binding.plan_input_digest,
            },
            true,
        )
        .map_err(anyhow::Error::msg)
    }
}

/// The measurement of a reused power gate pass. The observation's gate ids
/// were checked where it came back from the reuse session
/// (`VerifiedPowerReuse`, #312 review P2-4); this also checks that the gate
/// being recorded is the power gate, before anything is written: the type
/// binds the observation to the dispatch that verified it, and a runner
/// that recorded it for another dispatch would otherwise write the power
/// gate's `.reuse.json` for that gate.
pub(super) fn measurement(
    planned_gate_id: &str,
    reuse: VerifiedPowerReuse,
    gate: &Value,
    execution_dir: &Path,
    started_at_monotonic_ms: Option<u64>,
    elapsed_ms: u64,
    deadline: Duration,
) -> Result<Value> {
    ensure!(
        planned_gate_id == POWER_GATE_ID,
        "{}: planned gate is not the reusable power gate",
        autogenesis_core::gate_schedule::GATE_RESULT_ID_MISMATCH
    );
    ensure!(
        elapsed_ms <= deadline.as_millis() as u64,
        "gate reuse verification exceeded its gate deadline"
    );
    let path = execution_dir.join(format!("{POWER_GATE_ID}.reuse.json"));
    write_json(&path, &serde_json::to_value(&reuse)?)?;
    Ok(json!({
        "gate_id":POWER_GATE_ID,"command":gate["command"],
        "failure_bucket":gate["failure_bucket"],
        "impacted_semantic_feedback_eligible":gate["impacted_semantic_feedback_eligible"],
        "execution_kind":"reused_result","process_executed":false,
        "original_process_executed_this_cycle":false,"process_status_success":null,"status_code":null,
        "elapsed_ms":elapsed_ms,"verification_elapsed_ns":reuse.observation().verification_elapsed_ns,
        "started_at_monotonic_ms":started_at_monotonic_ms,
        "terminal_at_monotonic_ms":host_monotonic_ms(),"deadline_ms":deadline.as_millis() as u64,
        "deadline_exceeded":false,"status_success":true,"diagnostic_obligation_satisfied":true,
        "reuse_observation":file_digest_evidence(&path),
        "role":"diagnostic_fallback","adoption_scope":"isolated_diagnostic",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        "blocking_reason":"not_applicable"
    }))
}
