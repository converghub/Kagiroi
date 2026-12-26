//! Pure fresh-versus-reused result-set contract. This checks shape/binding;
//! a caller must separately run the original evidence/custody/input verifier.
//! No I/O, clock, process, activation policy or new execution authority.
use crate::schema::validate_child_execution_verdict_v1;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const OBSERVATION_SCHEMA: &str = "kagiroi.autogenesis.gate_reuse_observation.v1";
pub const POWER_GATE_ID: &str = "cargo-test-bee158bb97b2";

#[derive(Clone, Debug)]
pub struct CurrentBinding<'a> {
    pub cycle_id: &'a str,
    pub source_generation: &'a str,
    pub plan_sha256: &'a str,
    pub plan_input_digest: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultSetShape {
    pub required_count: usize,
    pub fresh_count: usize,
    pub reused_count: usize,
    pub all_reused: bool,
    /// Structural eligibility is not original-proof validation or acceptance.
    pub original_revalidation_required: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

fn digest(s: &str) -> bool {
    s.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn identity(binding: &CurrentBinding<'_>) -> bool {
    !binding.cycle_id.is_empty()
        && [
            binding.source_generation,
            binding.plan_sha256,
            binding.plan_input_digest,
        ]
        .into_iter()
        .all(digest)
}

/// Freeze canonical gate obligations without I/O or later execution/timing data.
pub fn frozen_plan_value(cycle_id: &str, report: &Value) -> Result<Value, &'static str> {
    if cycle_id.is_empty()
        || report["schema"] != "kagiroi.autogenesis.gate_plan.v1"
        || report.get("feedback_only").is_some()
    {
        return Err("GATE_REUSE_PLAN_NOT_CANONICAL");
    }
    let gates = report["gates"]
        .as_array()
        .ok_or("GATE_REUSE_PLAN_MISSING_GATES")?
        .iter()
        .filter(|g| g["invalidated"] == true)
        .cloned()
        .collect::<Vec<_>>();
    if gates.is_empty() {
        return Err("GATE_REUSE_PLAN_EMPTY_OBLIGATIONS");
    }
    let ids = gates
        .iter()
        .map(|g| g["gate_id"].as_str().unwrap_or(""))
        .collect::<Vec<_>>();
    crate::gate_executor::result_set(ids.clone(), ids)?;
    for gate in &gates {
        let contract: crate::gate_executor::GateExecutionContract =
            serde_json::from_value(gate["execution_contract"].clone())
                .map_err(|_| "GATE_REUSE_PLAN_CONTRACT_INVALID")?;
        if contract.gate_id != gate["gate_id"]
            || contract.semantic_version != 1
            || contract.execution_class != "authority-free-local-diagnostic"
        {
            return Err("GATE_REUSE_PLAN_CONTRACT_INVALID");
        }
    }
    Ok(
        json!({"schema":"kagiroi.autogenesis.gate_reuse_plan_input.v1","cycle_id":cycle_id,
        "source_generation":report["source_generation"],"plan_input_digest":report["plan_input_digest"],
        "required_gates":gates,"accepted_noop":false,"acceptance_eligible":false,"release_proof":false}),
    )
}

/// A nonempty set of proved obligations may be all reused only under the
/// explicit diagnostic contract. An empty plan is never disguised as that.
pub fn validate_result_shapes(
    required: &[String],
    fresh: &[Value],
    reused: &[Value],
    current: &CurrentBinding<'_>,
    isolated_diagnostic_reuse: bool,
) -> Result<ResultSetShape, &'static str> {
    if !identity(current) {
        return Err("GATE_RESULT_CURRENT_BINDING_INVALID");
    }
    if required.is_empty() {
        return Err("GATE_RESULT_EMPTY_OBLIGATIONS");
    }
    let mut results = Vec::new();
    for value in fresh {
        validate_child_execution_verdict_v1(value).map_err(|_| "GATE_FRESH_VERDICT_INVALID")?;
        if value["source_generation"] != current.source_generation
            || value["plan_input_digest"] != current.plan_input_digest
            || value["candidate_execution"] != "seatbelt_rust_cargo"
            || value["acceptance_eligible"] != true
            || value["verdict"] != "pass"
            || value["status"] != "done"
            || value["blocked"] != false
            || value.get("execution_kind").is_some()
        {
            return Err("GATE_FRESH_BINDING_INVALID");
        }
        results.push(
            value["gate_id"]
                .as_str()
                .ok_or("GATE_FRESH_ID_MISSING")?
                .to_string(),
        );
    }
    if !isolated_diagnostic_reuse && !reused.is_empty() {
        return Err("GATE_REUSE_NOT_ENABLED");
    }
    for value in reused {
        validate_observation_shape(value, current)?;
        results.push(POWER_GATE_ID.to_string());
    }
    crate::gate_executor::result_set(
        required.iter().map(String::as_str),
        results.iter().map(String::as_str),
    )?;
    Ok(ResultSetShape {
        required_count: required.len(),
        fresh_count: fresh.len(),
        reused_count: reused.len(),
        all_reused: fresh.is_empty() && !reused.is_empty(),
        original_revalidation_required: !reused.is_empty(),
        acceptance_eligible: false,
        release_proof: false,
    })
}

pub fn validate_observation_shape(
    value: &Value,
    current: &CurrentBinding<'_>,
) -> Result<(), &'static str> {
    const KEYS: &[&str] = &[
        "schema",
        "current",
        "input_contract_sha256",
        "input_key",
        "original",
        "original_receipt",
        "original_binding",
        "input_equivalent",
        "execution_kind",
        "original_process_executed_this_cycle",
        "verification_elapsed_ns",
        "role",
        "adoption_scope",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
    ];
    let keys: BTreeSet<_> = value
        .as_object()
        .ok_or("GATE_REUSE_SHAPE_INVALID")?
        .keys()
        .map(String::as_str)
        .collect();
    if keys != KEYS.iter().copied().collect()
        || !identity(current)
        || value["schema"] != OBSERVATION_SCHEMA
        || value["current"]["cycle_id"] != current.cycle_id
        || value["current"]["source_generation"] != current.source_generation
        || value["current"]["plan_sha256"] != current.plan_sha256
        || value["current"]["plan_input_digest"] != current.plan_input_digest
        || value["current"]["context"]["gate_id"] != POWER_GATE_ID
        || value["current"]["context"]["semantic_version"] != 1
        || value["current"]["context"]["input_contract"] != "power_controller_retirement.v1"
        || value["current"]["context"]["execution_class"] != "authority-free-local-diagnostic"
        || value["current"]["context"]["candidate_execution"] != "seatbelt_rust_cargo"
        || value["original_binding"]["gate_id"] != POWER_GATE_ID
        || value["original_binding"]["execution_class"] != "authority-free-local-diagnostic"
        || value["original_binding"]["candidate_execution"] != "seatbelt_rust_cargo"
        || value["input_equivalent"] != true
        || value["execution_kind"] != "reused_result"
        || value["original_process_executed_this_cycle"] != false
        || value["verification_elapsed_ns"].as_u64().is_none()
        || value["role"] != "diagnostic_fallback"
        || value["adoption_scope"] != "isolated_diagnostic"
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["direct_merge"] != false
        || ["input_contract_sha256", "input_key"]
            .iter()
            .any(|k| !value[*k].as_str().is_some_and(digest))
    {
        return Err("GATE_REUSE_SHAPE_INVALID");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn hash() -> String {
        format!("sha256:{}", "a".repeat(64))
    }
    fn observation() -> Value {
        json!({"schema":OBSERVATION_SCHEMA,"current":{"cycle_id":"now",
        "source_generation":hash(),"plan_sha256":hash(),"plan_input_digest":hash(),
        "context":{"gate_id":POWER_GATE_ID,"semantic_version":1,"input_contract":"power_controller_retirement.v1",
            "execution_class":"authority-free-local-diagnostic","candidate_execution":"seatbelt_rust_cargo"}},
        "input_contract_sha256":hash(),"input_key":hash(),"original":{},"original_receipt":{},
        "original_binding":{"gate_id":POWER_GATE_ID,"execution_class":"authority-free-local-diagnostic","candidate_execution":"seatbelt_rust_cargo"},
        "input_equivalent":true,"execution_kind":"reused_result","original_process_executed_this_cycle":false,
        "verification_elapsed_ns":10,"role":"diagnostic_fallback","adoption_scope":"isolated_diagnostic",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
    }
    fn check(
        required: Vec<String>,
        reused: Vec<Value>,
        enabled: bool,
    ) -> Result<ResultSetShape, &'static str> {
        validate_result_shapes(
            &required,
            &[],
            &reused,
            &CurrentBinding {
                cycle_id: "now",
                source_generation: &hash(),
                plan_sha256: &hash(),
                plan_input_digest: &hash(),
            },
            enabled,
        )
    }
    #[test]
    fn disabled_missing_duplicate_unknown_and_count_padding_refuse() {
        let result = check(vec![POWER_GATE_ID.into()], vec![observation()], true).unwrap();
        assert!(result.all_reused && result.original_revalidation_required);
        assert!(!result.acceptance_eligible);
        assert!(check(vec![], vec![], true).is_err());
        for (ids, values, enabled) in [
            (vec![POWER_GATE_ID.into()], vec![observation()], false),
            (vec![POWER_GATE_ID.into()], vec![], true),
            (
                vec![POWER_GATE_ID.into()],
                vec![observation(), observation()],
                true,
            ),
            (vec!["unknown".into()], vec![observation()], true),
            (
                vec![POWER_GATE_ID.into(), POWER_GATE_ID.into()],
                vec![observation()],
                true,
            ),
        ] {
            assert!(check(ids, values, enabled).is_err());
        }
    }
    #[test]
    fn source_class_process_claim_and_fresh_schema_cannot_be_relabelled() {
        for (pointer, new) in [
            (
                "/schema",
                json!("kagiroi.autogenesis.child_execution_verdict.v1"),
            ),
            (
                "/current/source_generation",
                json!(format!("sha256:{}", "b".repeat(64))),
            ),
            (
                "/current/context/execution_class",
                json!("descendant-contained"),
            ),
            ("/original_process_executed_this_cycle", json!(true)),
            ("/acceptance_eligible", json!(true)),
            ("/adoption_scope", json!("formal")),
            ("/original_binding/gate_id", json!("live")),
        ] {
            let mut value = observation();
            *value.pointer_mut(pointer).unwrap() = new;
            assert!(
                check(vec![POWER_GATE_ID.into()], vec![value], true).is_err(),
                "{pointer}"
            );
        }
    }
}
