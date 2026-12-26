//! Snapshot-side shape and source binding for diagnostic result reuse.
//! The canonical Task reader separately reopens the retained original and
//! verifies input equivalence. This module adds no execution authority.
use super::data;
use autogenesis_core::gate_reuse::{self, CurrentBinding};
use serde_json::{Value, json};
use std::{io, path::Path};

const CONTRACT: &str = "kagiroi.autogenesis.diagnostic_gate_results.v1";

pub(super) fn validate(
    read_root: &Path,
    artifact: &Path,
    workspace: &Path,
    cycle: &Value,
) -> io::Result<()> {
    let plan_path = read_root.join("gate-plan/autogenesis-gate-plan.json");
    // Failed/planned old cycles can lack a gate plan; their existing reader
    // owns that refusal. Reuse is an explicit extension, never inferred.
    if !plan_path.try_exists()? {
        return Ok(());
    }
    let mut blobs = Vec::new();
    let plan = load(
        read_root,
        "gate-plan/autogenesis-gate-plan.json",
        &mut blobs,
    )?;
    let timing = load(read_root, "gate-plan/gate-timing-report.json", &mut blobs)?;
    let Some(contract) = plan.get("gate_result_contract") else {
        if timing.get("gate_result_contract").is_some()
            || timing["measurements"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|m| m.get("execution_kind").is_some() || m.get("reuse_observation").is_some())
        {
            return Err(data::invalid("development_reuse_contract_missing"));
        }
        return Ok(());
    };
    if !data::keys(
        contract,
        &[
            "schema",
            "mode",
            "binding",
            "shape",
            "original_revalidation_owner",
            "acceptance_eligible",
            "release_proof",
            "direct_merge",
        ],
    ) || contract["schema"] != CONTRACT
        || contract["mode"] != "isolated_diagnostic"
        || contract["original_revalidation_owner"] != "canonical_task_reader"
        || contract["acceptance_eligible"] != false
        || contract["release_proof"] != false
        || contract["direct_merge"] != false
        || timing["gate_result_contract"] != *contract
    {
        return Err(data::invalid("development_reuse_contract_invalid"));
    }
    let frozen = load(
        read_root,
        "gate-plan/gate-reuse-plan-input.json",
        &mut blobs,
    )?;
    let cycle_id = cycle["cycle_id"]
        .as_str()
        .ok_or_else(|| data::invalid("development_reuse_cycle_missing"))?;
    let expected = gate_reuse::frozen_plan_value(cycle_id, &plan).map_err(data::invalid)?;
    if frozen != expected || frozen["source_generation"] != cycle["source_generation"] {
        return Err(data::invalid("development_reuse_frozen_plan_mismatch"));
    }
    let frozen_digest = blobs.last().unwrap().digest.clone();
    let binding = &contract["binding"];
    let expected_binding = json!({"cycle_id":cycle_id,"source_generation":cycle["source_generation"],
        "plan_sha256":frozen_digest,"plan_input_digest":plan["plan_input_digest"]});
    if *binding != expected_binding {
        return Err(data::invalid("development_reuse_current_binding_invalid"));
    }
    let current = CurrentBinding {
        cycle_id,
        source_generation: binding["source_generation"]
            .as_str()
            .ok_or_else(|| data::invalid("development_reuse_source_missing"))?,
        plan_sha256: &frozen_digest,
        plan_input_digest: binding["plan_input_digest"]
            .as_str()
            .ok_or_else(|| data::invalid("development_reuse_plan_digest_missing"))?,
    };
    let required = frozen["required_gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["gate_id"].as_str().unwrap_or_default().to_string())
        .collect::<Vec<_>>();
    let measurements = timing["measurements"]
        .as_array()
        .ok_or_else(|| data::invalid("development_reuse_measurements_missing"))?;
    if measurements.len() > 256 {
        return Err(data::invalid("development_reuse_result_budget"));
    }
    let mut fresh = Vec::new();
    let mut reused = Vec::new();
    let mut elapsed = 0u64;
    for measurement in measurements {
        let id = measurement["gate_id"]
            .as_str()
            .ok_or_else(|| data::invalid("development_reuse_gate_id_missing"))?;
        if !required.iter().any(|required| required == id) || id.contains('/') || id.contains("..")
        {
            return Err(data::invalid("development_reuse_gate_unknown"));
        }
        elapsed = elapsed
            .checked_add(
                measurement["elapsed_ms"]
                    .as_u64()
                    .ok_or_else(|| data::invalid("development_reuse_timing_invalid"))?,
            )
            .ok_or_else(|| data::invalid("development_reuse_timing_overflow"))?;
        let is_reused = measurement["execution_kind"] == "reused_result";
        let (reference, suffix) = if is_reused {
            (&measurement["reuse_observation"], "reuse.json")
        } else {
            if measurement.get("execution_kind").is_some()
                || measurement.get("reuse_observation").is_some()
            {
                return Err(data::invalid("development_reuse_result_kind_unknown"));
            }
            (&measurement["execution_receipt"], "json")
        };
        let relative = format!("gate-plan/gate-executions/{id}.{suffix}");
        let value = load(read_root, &relative, &mut blobs)?;
        let path = reference["path"]
            .as_str()
            .ok_or_else(|| data::invalid("development_reuse_reference_missing"))?;
        if reference["exists"] != true
            || reference["digest"] != blobs.last().unwrap().digest
            || data::absolute(workspace, Path::new(path))?
                != data::absolute(workspace, &artifact.join(&relative))?
        {
            return Err(data::invalid("development_reuse_reference_mismatch"));
        }
        if is_reused {
            validate_measurement(measurement, &value, &current)?;
            let context = load(
                read_root,
                &format!("gate-plan/gate-executions/{id}.reuse-context.json"),
                &mut blobs,
            )?;
            if context["schema"] != "kagiroi.autogenesis.gate_reuse_current_context.v1"
                || context["binding"] != *binding
                || context["current"] != value["current"]
                || context["execution_kind"] != "reused_result"
                || context["acceptance_eligible"] != false
                || context["release_proof"] != false
                || context["direct_merge"] != false
            {
                return Err(data::invalid("development_reuse_context_mismatch"));
            }
            reused.push(value);
        } else {
            fresh.push(value);
        }
    }
    let shape = gate_reuse::validate_result_shapes(&required, &fresh, &reused, &current, true)
        .map_err(data::invalid)?;
    if json!(shape) != contract["shape"]
        || timing["executed"] != (shape.fresh_count != 0)
        || timing["measured_total_ms"] != elapsed
        || timing["deferred_gate_ids"] != json!([])
        || plan["run_invalidated"]["all_passed"] != true
        || plan["run_invalidated"]["executed"] != (shape.fresh_count != 0)
        || plan["run_invalidated"]["reused_result_count"] != shape.reused_count
        || plan["run_invalidated"]["all_obligations_reused"] != shape.all_reused
    {
        return Err(data::invalid("development_reuse_result_summary_mismatch"));
    }
    if shape.reused_count != 0
        && (plan["acceptance_eligible"] != false
            || plan["completion_acceptance_eligible"] != false
            || timing["acceptance_eligible"] != false
            || plan["completion_diagnostic_eligible"] != true
            || plan["diagnostic_obligations_satisfied"] != true
            || timing["diagnostic_obligations_satisfied"] != true)
    {
        return Err(data::invalid(
            "development_reuse_promoted_to_fresh_acceptance",
        ));
    }
    if blobs.iter().any(|blob| !blob.unchanged()) {
        return Err(data::invalid("development_reuse_snapshot_changed"));
    }
    Ok(())
}

fn load(root: &Path, relative: &str, blobs: &mut Vec<data::Blob>) -> io::Result<Value> {
    let blob = data::Blob::read(&root.join(relative), data::INPUT_MAX_BYTES, None)?;
    let value = blob.json()?;
    blobs.push(blob);
    Ok(value)
}

fn validate_measurement(
    m: &Value,
    observation: &Value,
    current: &CurrentBinding<'_>,
) -> io::Result<()> {
    gate_reuse::validate_observation_shape(observation, current).map_err(data::invalid)?;
    if m["gate_id"] != gate_reuse::POWER_GATE_ID
        || m["execution_kind"] != "reused_result"
        || m["process_executed"] != false
        || m["original_process_executed_this_cycle"] != false
        || m.get("execution_receipt").is_some()
        || m.get("child_outcome").is_some()
        || m["process_status_success"] != Value::Null
        || m["status_code"] != Value::Null
        || m["status_success"] != true
        || m["diagnostic_obligation_satisfied"] != true
        || m["acceptance_eligible"] != false
        || m["release_proof"] != false
        || m["direct_merge"] != false
        || m["adoption_scope"] != "isolated_diagnostic"
        || m["deadline_exceeded"] != false
        || m["verification_elapsed_ns"] != observation["verification_elapsed_ns"]
        || m["verification_elapsed_ns"].as_u64().is_none_or(|ns| {
            m["elapsed_ms"]
                .as_u64()
                .is_none_or(|ms| ns / 1_000_000 > ms)
        })
    {
        return Err(data::invalid("development_reuse_measurement_invalid"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn digest() -> String {
        format!("sha256:{}", "a".repeat(64))
    }
    fn observation() -> Value {
        json!({"schema":gate_reuse::OBSERVATION_SCHEMA,"current":{"cycle_id":"now",
            "source_generation":digest(),"plan_sha256":digest(),"plan_input_digest":digest(),
            "context":{"gate_id":gate_reuse::POWER_GATE_ID,"semantic_version":1,
                "input_contract":"power_controller_retirement.v1","execution_class":"authority-free-local-diagnostic",
                "candidate_execution":"seatbelt_rust_cargo"}},
            "input_contract_sha256":digest(),"input_key":digest(),"original":{},"original_receipt":{},
            "original_binding":{"gate_id":gate_reuse::POWER_GATE_ID,"execution_class":"authority-free-local-diagnostic",
                "candidate_execution":"seatbelt_rust_cargo"},"input_equivalent":true,"execution_kind":"reused_result",
            "original_process_executed_this_cycle":false,"verification_elapsed_ns":2_500_000,
            "role":"diagnostic_fallback","adoption_scope":"isolated_diagnostic","acceptance_eligible":false,
            "release_proof":false,"direct_merge":false})
    }
    #[test]
    fn reused_measurement_cannot_claim_process_execution_or_past_elapsed_time() {
        let value = json!({"gate_id":gate_reuse::POWER_GATE_ID,"execution_kind":"reused_result",
            "process_executed":false,"original_process_executed_this_cycle":false,"process_status_success":null,
            "status_code":null,"status_success":true,"diagnostic_obligation_satisfied":true,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
            "adoption_scope":"isolated_diagnostic","deadline_exceeded":false,
            "verification_elapsed_ns":2_500_000,"elapsed_ms":3});
        let hash = digest();
        let current = CurrentBinding {
            cycle_id: "now",
            source_generation: &hash,
            plan_sha256: &hash,
            plan_input_digest: &hash,
        };
        // Only structural validity. The fake original below grants no Task adoption.
        validate_measurement(&value, &observation(), &current).unwrap();
        for (key, replacement) in [
            ("process_executed", json!(true)),
            ("execution_receipt", json!({})),
            ("child_outcome", json!("exited")),
            ("process_status_success", json!(true)),
            ("status_code", json!(0)),
            ("acceptance_eligible", json!(true)),
            ("elapsed_ms", json!(0)),
            ("verification_elapsed_ns", json!(1)),
        ] {
            let mut invalid = value.clone();
            invalid[key] = replacement;
            assert!(
                validate_measurement(&invalid, &observation(), &current).is_err(),
                "{key}"
            );
        }
        let mut foreign = observation();
        foreign["current"]["source_generation"] = json!("sha256:other");
        assert!(validate_measurement(&value, &foreign, &current).is_err());
    }
    #[test]
    fn snapshot_reuse_requires_explicit_contract() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("gate-plan")).unwrap();
        std::fs::write(
            root.path().join("gate-plan/autogenesis-gate-plan.json"),
            b"{}",
        )
        .unwrap();
        for marker in [
            json!({"execution_kind":"reused_result"}),
            json!({"reuse_observation":{}}),
        ] {
            std::fs::write(
                root.path().join("gate-plan/gate-timing-report.json"),
                serde_json::to_vec(&json!({"measurements":[marker]})).unwrap(),
            )
            .unwrap();
            assert!(validate(root.path(), root.path(), root.path(), &json!({})).is_err());
        }
    }
}
