//! Controller-side reuse hook for one exact isolated power gate.
//! The existing GateLane owns command construction, admission and supervision.
//! This hook can omit a child only after current-owner, closure and original
//! proof validation; it cannot start a child or change an execution class.
use crate::TaskError;
use crate::domain::rejected;
use crate::verification_reuse::{
    self as reuse, CapturedInputs, CurrentGateV1, GateReuseObservationV1,
};
use crate::verification_reuse_context::{self as context, CapturedPowerExecution};
use crate::verification_reuse_request::TrustedReuseRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentExecutionBinding {
    pub cycle_id: String,
    pub source_generation: String,
    /// Digest of the immutable pre-execution plan-input artifact, not the
    /// mutable gate-plan report after timing/results have been appended.
    pub plan_sha256: String,
    pub plan_input_digest: String,
}

pub struct GateReuseSession {
    request: TrustedReuseRequest,
    binding: CurrentExecutionBinding,
    context: Option<CapturedPowerExecution>,
    inputs: Option<CapturedInputs>,
    current: Option<CurrentGateV1>,
    observation: Option<GateReuseObservationV1>,
    attempts: Vec<Value>,
    prepared: bool,
    elapsed_ns: u64,
}
impl GateReuseSession {
    pub fn new(
        request: TrustedReuseRequest,
        binding: CurrentExecutionBinding,
    ) -> Result<Self, TaskError> {
        request.recheck()?;
        if binding.cycle_id.is_empty()
            || binding.cycle_id.len() > 256
            || [
                binding.source_generation.as_str(),
                binding.plan_sha256.as_str(),
                binding.plan_input_digest.as_str(),
            ]
            .into_iter()
            .any(|s| {
                !s.strip_prefix("sha256:")
                    .is_some_and(kagiroi_broker::protected_data::hex64)
            })
        {
            return Err(rejected("gate_reuse_current_binding_invalid"));
        }
        Ok(Self {
            request,
            binding,
            context: None,
            inputs: None,
            current: None,
            observation: None,
            attempts: Vec::new(),
            prepared: false,
            elapsed_ns: 0,
        })
    }

    /// Immediately after finite Cargo command preparation and before any
    /// producer/child grant is bound or acquired. Exactly once per session.
    pub fn prepare(
        &mut self,
        command: &Command,
        vendor: &Path,
        vendor_digest: &str,
        deadline: Instant,
    ) -> Result<Option<GateReuseObservationV1>, TaskError> {
        if self.prepared {
            return Err(rejected("gate_reuse_prepare_repeated"));
        }
        self.prepared = true;
        let started = Instant::now();
        self.request.recheck()?;
        let checkout = self.request.checkout();
        let capture = match context::capture_power_execution(
            checkout,
            command,
            &checkout.join(crate::canonical::CONTROLLER),
            &self.request.request().verifier_sha256,
            vendor,
            vendor_digest,
            deadline,
        ) {
            Ok(value) => value,
            Err(reason) => {
                self.request.recheck()?;
                self.elapsed_ns = ns(started);
                self.attempts.push(json!({"schema":"kagiroi.autogenesis.gate_reuse_context_decision.v1",
                    "gate_id":reuse::POWER_GATE_ID,"decision":"not_reusable","reason":reason,
                    "verification_elapsed_ns":self.elapsed_ns,"process_executed":false,
                    "fallback":"fresh_execution","acceptance_eligible":false,"release_proof":false}));
                return Ok(None);
            }
        };
        let inputs = match reuse::capture_power_inputs(checkout) {
            Ok(value) => value,
            Err(reason) => {
                self.request.recheck()?;
                self.elapsed_ns = ns(started);
                self.attempts.push(
                    json!({"schema":"kagiroi.autogenesis.gate_reuse_context_decision.v1",
                "gate_id":reuse::POWER_GATE_ID,"decision":"not_reusable","reason":reason,
                "verification_elapsed_ns":self.elapsed_ns,"process_executed":false,
                "fallback":"fresh_execution","acceptance_eligible":false,"release_proof":false}),
                );
                return Ok(None);
            }
        };
        let current = CurrentGateV1 {
            cycle_id: self.binding.cycle_id.clone(),
            source_generation: self.binding.source_generation.clone(),
            plan_sha256: self.binding.plan_sha256.clone(),
            plan_input_digest: self.binding.plan_input_digest.clone(),
            context: capture.context().clone(),
        };
        let (decisions, mut observation) = self.request.try_adopt(&current, &inputs)?;
        self.attempts
            .extend(decisions.into_iter().map(|v| json!(v)));
        self.request.recheck()?;
        if let Err(reason) = capture.recheck().and_then(|_| inputs.recheck()) {
            self.elapsed_ns = ns(started);
            self.attempts.push(
                json!({"schema":"kagiroi.autogenesis.gate_reuse_context_decision.v1",
                "gate_id":reuse::POWER_GATE_ID,"decision":"not_reusable","reason":reason,
                "verification_elapsed_ns":self.elapsed_ns,"process_executed":false,
                "fallback":"fresh_execution","acceptance_eligible":false,"release_proof":false}),
            );
            return Ok(None);
        }
        self.elapsed_ns = ns(started);
        if let Some(value) = &mut observation {
            value.verification_elapsed_ns = self.elapsed_ns;
        }
        self.current = Some(current);
        self.context = Some(capture);
        self.inputs = Some(inputs);
        self.observation = observation.clone();
        Ok(observation)
    }

    /// Run after the existing child supervision/tree-kept observation, before
    /// GateLane removes its private copy/profile. A refusal prevents original
    /// publication; it does not relabel a fresh child receipt as reused.
    pub fn finish_fresh(&mut self) -> Result<Value, TaskError> {
        if !self.prepared || self.observation.is_some() {
            return Err(rejected("gate_reuse_finish_not_fresh"));
        }
        self.request.recheck()?;
        let record = match (&self.context, &self.inputs) {
            (Some(context), Some(inputs)) => match context.recheck().and_then(|_| inputs.recheck())
            {
                Ok(()) => json!(context.record()),
                Err(reason) => {
                    self.attempts.push(json!({"schema":"kagiroi.autogenesis.gate_reuse_context_decision.v1",
                        "gate_id":reuse::POWER_GATE_ID,"decision":"original_not_reusable","reason":reason,
                        "acceptance_eligible":false,"release_proof":false}));
                    Value::Null
                }
            },
            _ => Value::Null,
        };
        Ok(record)
    }

    /// Store alongside the current observation in this cycle's signed
    /// snapshot. The canonical reader still checks original proofs and the
    /// independently saved current Task/source/frozen-plan binding.
    pub fn current_record(&self) -> Value {
        json!({"schema":"kagiroi.autogenesis.gate_reuse_current_context.v1",
            "request":self.request.artifact_reference(),"binding":self.binding,"current":self.current,
            "execution_context":self.context.as_ref().map(|c|c.record()),
            "decisions":self.attempts,"verification_elapsed_ns":self.elapsed_ns,
            "execution_kind":if self.observation.is_some(){"reused_result"}else{"fresh_execution"},
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
}
impl GateReuseSession {
    /// The lane refused the observation the session adopted (its gate ids
    /// are not the power gate's): the session no longer reports a reused
    /// result, and the refusal is one of its decisions. The record names the
    /// reason only, never the refused ids.
    pub fn refuse_observation(&mut self, reason: &str) {
        self.observation = None;
        self.attempts.push(
            json!({"schema":"kagiroi.autogenesis.gate_reuse_context_decision.v1",
            "gate_id":reuse::POWER_GATE_ID,"decision":"observation_refused","reason":reason,
            "process_executed":false,"fallback":"none_gate_fails",
            "acceptance_eligible":false,"release_proof":false}),
        );
    }
}

/// What the isolated lane asks of a reuse session: the Task's
/// [`GateReuseSession`], or a substitute in tests. The lane checks what
/// `prepare` returns (`VerifiedPowerReuse::verify`) before it stores it.
pub trait PowerReuseSource {
    fn prepare(
        &mut self,
        command: &Command,
        vendor: &Path,
        vendor_digest: &str,
        deadline: Instant,
    ) -> Result<Option<GateReuseObservationV1>, TaskError>;
    fn refuse_observation(&mut self, reason: &str);
    fn finish_fresh(&mut self) -> Result<Value, TaskError>;
    fn current_record(&self) -> Value;
}

impl PowerReuseSource for GateReuseSession {
    fn prepare(
        &mut self,
        command: &Command,
        vendor: &Path,
        vendor_digest: &str,
        deadline: Instant,
    ) -> Result<Option<GateReuseObservationV1>, TaskError> {
        GateReuseSession::prepare(self, command, vendor, vendor_digest, deadline)
    }
    fn refuse_observation(&mut self, reason: &str) {
        GateReuseSession::refuse_observation(self, reason)
    }
    fn finish_fresh(&mut self) -> Result<Value, TaskError> {
        GateReuseSession::finish_fresh(self)
    }
    fn current_record(&self) -> Value {
        GateReuseSession::current_record(self)
    }
}

/// A reuse attempt for one dispatched gate: the session and the gate id the
/// plan dispatched, which the observation must name.
pub struct PowerReuseAttempt<'a> {
    pub source: &'a mut dyn PowerReuseSource,
    pub planned_gate_id: &'a str,
}

fn ns(started: Instant) -> u64 {
    started.elapsed().as_nanos().min(u64::MAX as u128) as u64
}

pub const FROZEN_PLAN_PATH: &str = "gate-plan/gate-reuse-plan-input.json";
pub const CURRENT_CONTEXT_PATH: &str =
    "gate-plan/gate-executions/cargo-test-bee158bb97b2.reuse-context.json";
pub const OBSERVATION_PATH: &str = "gate-plan/gate-executions/cargo-test-bee158bb97b2.reuse.json";

/// Freeze only the original selected gate obligations; execution results and
/// timing remain outside this digest so the observation has no hash cycle.
pub fn frozen_plan_value(cycle_id: &str, report: &Value) -> Result<Value, TaskError> {
    autogenesis_core::gate_reuse::frozen_plan_value(cycle_id, report).map_err(rejected)
}

pub fn binding_from_frozen(
    frozen_bytes: &[u8],
    final_report: &Value,
    cycle_id: &str,
    source_generation: &str,
) -> Result<CurrentExecutionBinding, TaskError> {
    let frozen = kagiroi_broker::protected_data::unique_json(frozen_bytes)
        .map_err(|_| rejected("gate_reuse_frozen_plan_malformed"))?;
    let expected = frozen_plan_value(cycle_id, final_report)?;
    if frozen != expected || frozen["source_generation"] != source_generation {
        return Err(rejected("gate_reuse_frozen_plan_changed"));
    }
    Ok(CurrentExecutionBinding {
        cycle_id: cycle_id.into(),
        source_generation: source_generation.into(),
        plan_sha256: format!("sha256:{}", crate::sha256(frozen_bytes)),
        plan_input_digest: frozen["plan_input_digest"]
            .as_str()
            .ok_or_else(|| rejected("gate_reuse_plan_digest_missing"))?
            .into(),
    })
}

/// This reader accepts only bytes in the current original signed bundle;
/// the caller has already validated that bundle through broker history.
/// It then revalidates the retained original and current input closure.
pub fn validate_current_observation(
    bundle: &kagiroi_broker::devcycle::history::Bundle,
    request: &TrustedReuseRequest,
    expected_cycle_id: &str,
    expected_source_generation: &str,
    inputs: &CapturedInputs,
) -> Result<GateReuseObservationV1, TaskError> {
    use crate::verification_reuse_validator::read_snapshot;
    let load = |relative: &str| {
        read_snapshot(bundle, relative)
            .map_err(|r| rejected(format!("gate_reuse_current_artifact:{r:?}")))
    };
    if bundle.manifest_value["cycle_id"] != expected_cycle_id
        || bundle.manifest_value["source_generation"] != expected_source_generation
        || bundle.closeout.cycle["source_generation"] != expected_source_generation
        || bundle.result["action_identity"]["execution_class"] != reuse::DIAGNOSTIC_CLASS
    {
        return Err(rejected("gate_reuse_current_bundle_mismatch"));
    }
    let final_plan: Value = serde_json::from_slice(&load("gate-plan/autogenesis-gate-plan.json")?)
        .map_err(|_| rejected("gate_reuse_current_plan_invalid"))?;
    let binding = binding_from_frozen(
        &load(FROZEN_PLAN_PATH)?,
        &final_plan,
        expected_cycle_id,
        expected_source_generation,
    )?;
    let record = kagiroi_broker::protected_data::unique_json(&load(CURRENT_CONTEXT_PATH)?)
        .map_err(|_| rejected("gate_reuse_current_context_invalid"))?;
    if record["schema"] != "kagiroi.autogenesis.gate_reuse_current_context.v1"
        || record["request"] != json!(request.artifact_reference())
        || record["binding"] != json!(binding)
        || record["execution_kind"] != "reused_result"
        || record["acceptance_eligible"] != false
        || record["release_proof"] != false
        || record["direct_merge"] != false
    {
        return Err(rejected("gate_reuse_current_context_binding_invalid"));
    }
    let captured = context::validate_record(&record["execution_context"])
        .map_err(|r| rejected(format!("gate_reuse_current_context:{r:?}")))?;
    if captured.context.verifier_sha256 != request.request().verifier_sha256 {
        return Err(rejected("gate_reuse_current_verifier_changed"));
    }
    let current = CurrentGateV1 {
        cycle_id: binding.cycle_id,
        source_generation: binding.source_generation,
        plan_sha256: binding.plan_sha256,
        plan_input_digest: binding.plan_input_digest,
        context: captured.context,
    };
    if record["current"] != json!(current) {
        return Err(rejected("gate_reuse_current_identity_changed"));
    }
    let bytes = load(OBSERVATION_PATH)?;
    let value = kagiroi_broker::protected_data::unique_json(&bytes)
        .map_err(|_| rejected("gate_reuse_observation_malformed"))?;
    autogenesis_core::gate_reuse::validate_observation_shape(
        &value,
        &autogenesis_core::gate_reuse::CurrentBinding {
            cycle_id: &current.cycle_id,
            source_generation: &current.source_generation,
            plan_sha256: &current.plan_sha256,
            plan_input_digest: &current.plan_input_digest,
        },
    )
    .map_err(rejected)?;
    let result = request.validate_observation(&bytes, &current, inputs)?;
    if !bundle.unchanged() {
        return Err(rejected("gate_reuse_current_bundle_changed"));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn report() -> Value {
        let args = autogenesis_core::gate_plan::GatePlanInput {
            artifact_dir: "out/cycle/gate-plan".into(),
            full: false,
        };
        let spec = autogenesis_core::gate_plan::gate_spec_for_command(
            reuse::POWER_COMMAND,
            "source",
            "impact-review-required",
            "a.rs",
            &args,
        );
        let mut gate = autogenesis_core::gate_plan::gate_value(&spec);
        gate["invalidated"] = json!(true);
        gate["execution_contract"] =
            json!(autogenesis_core::gate_executor::contract(&spec).unwrap());
        json!({"schema":"kagiroi.autogenesis.gate_plan.v1","source_generation":format!("sha256:{}","a".repeat(64)),
            "plan_input_digest":format!("sha256:{}","b".repeat(64)),"gates":[gate],"run_invalidated":{"all_passed":null}})
    }
    #[test]
    fn frozen_obligations_exclude_later_results_but_not_selection_changes() {
        let mut report = report();
        let frozen = serde_json::to_vec(&frozen_plan_value("current", &report).unwrap()).unwrap();
        report["run_invalidated"]["all_passed"] = json!(true);
        report["timing_report_digest"] = json!("later");
        assert!(
            binding_from_frozen(
                &frozen,
                &report,
                "current",
                report["source_generation"].as_str().unwrap()
            )
            .is_ok()
        );
        report["gates"][0]["command"] = json!("cargo test --package other");
        assert!(
            binding_from_frozen(
                &frozen,
                &report,
                "current",
                report["source_generation"].as_str().unwrap()
            )
            .is_err()
        );
    }
    #[test]
    fn empty_duplicate_feedback_and_foreign_source_refuse() {
        let report = report();
        let frozen = serde_json::to_vec(&frozen_plan_value("current", &report).unwrap()).unwrap();
        assert!(
            binding_from_frozen(
                &frozen,
                &report,
                "other",
                report["source_generation"].as_str().unwrap()
            )
            .is_err()
        );
        assert!(
            binding_from_frozen(
                &frozen,
                &report,
                "current",
                &format!("sha256:{}", "c".repeat(64))
            )
            .is_err()
        );
        for changed in [json!([]), json!([report["gates"][0], report["gates"][0]])] {
            let mut v = report.clone();
            v["gates"] = changed;
            assert!(frozen_plan_value("current", &v).is_err());
        }
        let mut v = report;
        v["feedback_only"] = json!(false);
        assert!(frozen_plan_value("current", &v).is_err());
    }
}
