//! Validate an original owner result against its actual wait status and child
//! receipt. Provisional capture recovery may preserve it, never adopt it.
use super::capture_inputs::Inputs;
use crate::{
    evidence, fsio, native_supervision::PolicyRule, protected_data as data, scheduler::Active,
};
use data::{Blob, Directory};
use serde_json::Value;
use std::{io, path::Path};

pub(super) struct Observed {
    pub value: Value,
    pub custody: Blob,
    pub child: Blob,
}
/// `rule` is the broker policy the original supervision record is checked
/// against: the live owner path names the current policy, and the recovery of
/// a stopped owner names the policy its ActiveV2-frozen prebound recorded.
pub(super) fn validate(
    active: &Active,
    result: &[u8],
    capture: Option<&Inputs>,
    rule: PolicyRule,
) -> io::Result<Observed> {
    validate_inner(active, result, capture, None, rule)
}
pub(super) fn validate_development(
    active: &Active,
    result: &[u8],
    closeout: &crate::devcycle::snapshot::Closeout,
    rule: PolicyRule,
) -> io::Result<Observed> {
    validate_inner(active, result, None, Some(closeout), rule)
}

pub(super) fn validate_containerization_historical(
    active: &Active,
    result: &[u8],
    frozen_prebound_digest: &str,
) -> io::Result<Observed> {
    if active.value["process_custody"]["prebound_digest"] != frozen_prebound_digest {
        return Err(data::invalid(
            "native_containerization_historical_prebound_mismatch",
        ));
    }
    validate_inner(
        active,
        result,
        None,
        None,
        PolicyRule::Recorded {
            prebound_digest: frozen_prebound_digest,
        },
    )
}

fn original_custody(active: &Active, rule: PolicyRule) -> io::Result<Blob> {
    let workspace = Path::new(active.value["owner_repo_root"].as_str().unwrap_or(""));
    let custody_path = crate::scheduler::supervision_paths(&active.owner_evidence_root).terminal;
    let custody = Blob::read(&custody_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    crate::native_supervision::validate_under(
        workspace,
        &active.owner_evidence_root,
        &custody.digest,
        &active.action,
        active.epoch,
        &active.nonce,
        rule,
    )
    .map_err(|error| data::invalid(&error))?;
    Ok(custody)
}

/// interrupted_owner publishes a failure before reading a singleflight receipt.
/// Its original signed launch and supervision record must corroborate the signal.
/// No child exit status is reconstructed and this path cannot publish success.
pub(super) fn validate_ordinary_signal(
    active: &Active,
    value: &Value,
    rule: PolicyRule,
) -> io::Result<Blob> {
    let seed = super::owner::validated_seed(active)?;
    let custody = original_custody(active, rule)?;
    let supervision = custody.json()?;
    // All other stable fields (including new ones) must come from this Active.
    let changed_fields = [
        "generatedAt",
        "source_generation",
        "blocking_reason",
        "execution",
        "stale_owner_recovered",
        "docgen_stage_publish",
    ];
    let seed_fields = seed
        .as_object()
        .ok_or_else(|| data::invalid("native_recovery_owner_seed_invalid"))?;
    let same_inputs = value.as_object().is_some_and(|fields| {
        fields.len() == seed_fields.len()
            && seed_fields.iter().all(|(key, original)| {
                fields.get(key).is_some_and(|current| {
                    current == original || changed_fields.contains(&key.as_str())
                })
            })
    });
    if !super::owner::ordinary(active)
        || value["blocking_reason"] != "broker_interrupted"
        || !matches!(
            value["execution"]["exit_code"].as_i64(),
            Some(129 | 130 | 143)
        )
        || value["execution"].get("wrapper_exit_code") != Some(&Value::Null)
        || value["execution"]["pid"] != active.pid
        || value["execution"]["role"] != "owner"
        || value["source_generation"]["before"] != active.generation
        || value["source_generation"]["after"] != active.generation
        || value["source_generation"]["stable"] != true
        || value["source_generation"]["unchanged"] != true
        || supervision["launch_record"]["required"] != true
        || supervision["reason"] != "process_custody_broker_signal"
        || supervision["interrupted"] != true
        || supervision["timed_out"] != false
        || value["docgen_stage_publish"]["status"] != "not_applicable"
        || value["docgen_stage_publish"]["digest"] != ""
        || !same_inputs
    {
        return Err(data::invalid("native_recovery_original_signal_invalid"));
    }
    Ok(custody)
}

fn validate_inner(
    active: &Active,
    result: &[u8],
    capture: Option<&Inputs>,
    development: Option<&crate::devcycle::snapshot::Closeout>,
    rule: PolicyRule,
) -> io::Result<Observed> {
    // A recorded rule always names this owner's own ActiveV2-frozen prebound.
    if let PolicyRule::Recorded { prebound_digest } = rule
        && active.value["process_custody"]["prebound_digest"] != prebound_digest
    {
        return Err(data::invalid("native_recovery_recorded_prebound_mismatch"));
    }
    let root = Directory::private(&active.owner_evidence_root)?;
    let value = data::unique_json(&result)?;
    let seed = &active.value["result_seed"];
    let status = value["status"].as_str().unwrap_or("");
    let blocked = value["blocked"]
        .as_bool()
        .ok_or_else(|| data::invalid("native_recovery_forward_verdict_invalid"))?;
    let exit = value["execution"]["exit_code"]
        .as_i64()
        .filter(|code| (0..=255).contains(code))
        .ok_or_else(|| data::invalid("native_recovery_forward_exit_invalid"))?
        as i32;
    let wrapper = value["execution"]["wrapper_exit_code"]
        .as_i64()
        .filter(|code| (0..=255).contains(code))
        .ok_or_else(|| data::invalid("native_recovery_forward_wait_status_unobserved"))?
        as i32;
    let source = value["source_generation"]["after"]
        .as_str()
        .filter(|s| data::hex64(s))
        .ok_or_else(|| data::invalid("native_recovery_forward_source_invalid"))?;
    let reason = value["blocking_reason"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| data::invalid("native_recovery_forward_reason_invalid"))?;
    let success = status == "done" && !blocked && exit == 0;
    let mut keys = seed
        .as_object()
        .ok_or_else(|| data::invalid("native_recovery_forward_seed_missing"))?
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    // One allowlisted failed #195 owner predates final-result requirement
    // publication. Verify its original Active and signed V6; derive only the
    // comparison keyset. The original result bytes/value remain untouched.
    let historical_comparison = if !data::keys(&value, &keys) {
        let comparison = crate::host_admission::historical_missing_requirement(active, result)?;
        keys.retain(|key| *key != crate::host_admission::REQUIREMENT_KEY);
        Some(comparison)
    } else {
        None
    };
    if !data::keys(&value, &keys)
        || (historical_comparison.is_none()
            && value.get(crate::host_admission::REQUIREMENT_KEY)
                != seed.get(crate::host_admission::REQUIREMENT_KEY))
        || !matches!(status, "done" | "awaiting_review")
        || (status == "done") != success
        || (blocked && exit == 0)
        || blocked == success
        || value["schema"] != seed["schema"]
        || value["contract"] != seed["contract"]
        || value["action_identity"] != seed["action_identity"]
        || value["command"] != seed["command"]
        || value["lease"] != seed["lease"]
        || value["execution"]["role"] != "owner"
        || value["execution"]["pid"] != active.pid
        || value["source_generation"]["before"] != active.generation
        || value["source_generation"]["stable"].as_bool().is_none()
        || (development.is_none()
            && value["source_generation"]["stable"] == true
            && source != active.generation)
        || (development.is_none()
            && value["authorized_source_transition"]
                != crate::docgen::Evidence::default().transition)
        || value["acceptance_eligible"] != false
        || value["release_proof"] != false
        || value["publication_complete"] != false
        || value["child_receipt"]["verified"] != true
        || (success
            && (wrapper != 0
                || value["source_generation"]["stable"] != true
                || reason != "not_applicable"))
    {
        return Err(data::invalid("native_recovery_forward_result_invalid"));
    }
    if let Some(closeout) = development {
        if !success
            || !closeout.snapshot_unchanged()
            || closeout.cycle["source_generation"] != format!("sha256:{source}")
            || value["development_cycle_parent_observation"]["required"] != true
            || value["artifact_writer"]["required"] != true
            || value["source_generation"]["continuity_accepted"] != true
            || value["source_generation"]["unchanged"] != (source == active.generation)
            || if source == active.generation {
                value["authorized_source_transition"]
                    != crate::docgen::Evidence::default().transition
            } else {
                value["authorized_source_transition"]["accepted"] != true
                    || value["authorized_source_transition"]["contract"]
                        != "kagiroi.autogenesis.generation_preparation.v1"
            }
        {
            return Err(data::invalid("native_recovery_development_result_invalid"));
        }
    }
    let workspace = Path::new(active.value["owner_repo_root"].as_str().unwrap_or(""));
    let custody = original_custody(active, rule)?;
    let supervision = custody.json()?;
    if supervision["prebound_digest"] != active.value["process_custody"]["prebound_digest"]
        || supervision["lanes"][0]["exit_code"] != wrapper
        || (success && (supervision["timed_out"] != false || supervision["interrupted"] != false))
    {
        return Err(data::invalid(
            "native_recovery_forward_wait_binding_invalid",
        ));
    }
    let ordinary_scope = format!("broker-{}", &active.action[..16]);
    let scope = ordinary_scope.as_str();
    let child_path = Path::new(value["child_receipt"]["path"].as_str().unwrap_or(""));
    if child_path.parent() != Some(workspace.join("out/run/build-singleflight").as_path())
        || !child_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.ends_with(&format!("-{scope}-{}.json", active.pid)))
    {
        return Err(data::invalid("native_recovery_forward_child_path_invalid"));
    }
    let child = Blob::read(child_path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
    let child_capture = evidence::CaptureJson {
        stdout: fsio::canonical_json(&capture.map_or_else(
            || value["captured_stdout_v1"].clone(),
            |capture| capture.child_output(&value),
        )),
        producer: fsio::canonical_json(&value["captured_stdout_producer_v1"]),
        transaction: fsio::canonical_json(&value["captured_stdout_transaction_v2"]),
    };
    let observed =
        crate::flight::validate_child_receipt(&child, wrapper, scope, &child_capture, active.pid)
            .ok_or_else(|| data::invalid("native_recovery_forward_child_invalid"))?;
    if value["child_receipt"]["digest"] != child.digest.strip_prefix("sha256:").unwrap()
        || child.json()?["command"] != seed["command"]
        || (success && (observed.0 != "done" || observed.1))
        || (capture.is_none()
            && [
                "captured_stdout_v1",
                "captured_stdout_producer_v1",
                "captured_stdout_transaction_v2",
            ]
            .iter()
            .any(|key| value[*key] != seed[*key]))
    {
        return Err(data::invalid(
            "native_recovery_forward_child_binding_invalid",
        ));
    }
    if let Some(capture) = capture {
        capture.validate_result(&value)?;
    }
    if let Some(comparison) = historical_comparison {
        let path = root
            .path
            .join("host-admission-historical-result-comparison.v1.json");
        if fsio::lexists(&path) {
            if Blob::read(&path, 1 << 20, Some(0o600))?.json()? != comparison {
                return Err(data::invalid(
                    "host_admission_historical_comparison_changed",
                ));
            }
        } else {
            data::write_json(&path, &comparison)?;
        }
    }
    Ok(Observed {
        value,
        custody,
        child,
    })
}
