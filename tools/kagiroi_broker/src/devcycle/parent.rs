//! Parent-owned exit observation. The writer lease names a root; only an exact
//! current-owner closeout authorizes mutation of that root's previous bytes.
use super::{Context, NATIVE_REASON, command_plan_only, cycle_id, data, plan};
use crate::fsio;
use data::{Blob, Directory};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
};

pub const UNOWNED: &str = "DEVELOPMENT_CYCLE_CURRENT_OWNER_CLOSEOUT_MISSING_OR_INVALID";
pub const IMPACTED_CLOCK: &str =
    "broker_request_to_first_impacted_semantic_verification_terminal_monotonic";
#[derive(Default)]
pub struct History {
    pub(crate) samples: BTreeMap<String, u64>,
    pub(crate) duplicates: BTreeSet<String>,
}
impl History {
    pub(crate) fn add(&mut self, id: String, value: u64) {
        if self.samples.insert(id.clone(), value).is_some() {
            self.duplicates.insert(id);
        }
    }
    fn values(&self) -> Vec<u64> {
        self.samples
            .iter()
            .filter(|(id, _)| !self.duplicates.contains(*id))
            .map(|(_, value)| *value)
            .collect()
    }
}

pub struct Observation {
    pub path: PathBuf,
    pub digest: String,
    pub value: Value,
    pub complete: bool,
}
impl Observation {
    pub fn reference(&self) -> Value {
        json!({"required":true,"accepted":false,"path":self.path,"digest":self.digest})
    }
}

fn read_json(path: &Path) -> io::Result<Value> {
    Blob::read(path, data::INPUT_MAX_BYTES, None)?.json()
}
fn write(root: &Directory, path: &Path, value: &Value) -> io::Result<()> {
    if !root.unchanged() {
        return Err(data::invalid("development_root_changed_before_write"));
    }
    data::write_json(path, value)
}
fn reference(path: &Path, workspace: &Path, hint: Option<&str>) -> io::Result<Value> {
    let blob = Blob::read(path, data::INPUT_MAX_BYTES, None)?;
    let relative = path
        .strip_prefix(workspace)
        .map_err(|_| data::invalid("development_artifact_reference_outside_workspace"))?;
    Ok(
        json!({"path":hint.map(str::to_owned).unwrap_or_else(|| relative.to_string_lossy().into_owned()),"exists":true,"physical_path_exists":true,"current_cycle_identity_matches":true,"digest":blob.digest}),
    )
}
pub fn impacted_feedback_valid(sample: &Value) -> bool {
    sample["impacted_feedback_clock"] == IMPACTED_CLOCK
        && match sample["impacted_feedback_applicable"].as_bool() {
            Some(true) => {
                sample["impacted_feedback_gate_id"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
                    && sample["impacted_feedback_ms"].as_u64().is_some()
            }
            Some(false) => {
                sample.get("impacted_feedback_gate_id") == Some(&Value::Null)
                    && sample.get("impacted_feedback_ms") == Some(&Value::Null)
            }
            _ => false,
        }
}

/// `history` contains only samples whose immutable owner chain was verified by
/// the native history reader. Duplicate cycle ids are excluded, never counted
/// twice to establish the twenty-sample baseline.
pub fn reconcile(
    context: &Context,
    generation: &str,
    wrapper_exit: i32,
    process_exit_ms: u64,
    command: &[Vec<u8>],
    history: &History,
) -> io::Result<Observation> {
    let cycle_path = context.artifact.join("development-cycle.json");
    let slo_path = context.artifact.join("development-cycle-slo.json");
    let observation_path = context
        .artifact
        .join("broker-process-exit-observation.json");
    let hashes_path = context.artifact.join("artifact-hashes.json");
    let expected_generation = format!("sha256:{generation}");
    let owned = (|| {
        let root = Directory::protected(&context.artifact)?;
        let blob = Blob::read(&cycle_path, data::INPUT_MAX_BYTES, None)?;
        let cycle = blob.json()?;
        let broker_context = context.broker_context();
        if cycle["schema"] != "kagiroi.autogenesis.development_cycle.v1"
            || !cycle_id(&cycle["cycle_id"])
            || cycle["broker_context"] != broker_context
            || !broker_context
                .as_object()
                .unwrap()
                .values()
                .all(data::digest)
            || !root.unchanged()
            || !blob.unchanged()
        {
            return Err(data::invalid(UNOWNED));
        }
        Ok((root, blob, cycle))
    })();
    let (root, original_cycle, mut cycle) = match owned {
        Ok(value) => value,
        Err(_) => {
            let path = context
                .owner_root
                .join("development-cycle-parent-rejection.json");
            let value = json!({"schema":"kagiroi.build_flight_broker.development_cycle_process_exit.v1","cycle_id":null,"source_generation":expected_generation,"broker_context":context.broker_context(),"artifact_root":context.artifact,"artifact_root_mutated":false,"terminal_event":null,"process_exit_at_unix_ms":process_exit_ms,"terminal_to_process_exit_ms":null,"wrapper_exit_code":wrapper_exit,"failures":[UNOWNED],"child_blocking_reason":null,"child_blocking_reason_preserved":false,"status":"awaiting_review","verdict":"blocked","blocked":true,"acceptance_eligible":false,"goal_closeout_eligible":false,"release_proof":false,"direct_merge":false,"role":"diagnostic_fallback","blocking_reason":UNOWNED});
            data::write_json(&path, &value)?;
            return Ok(Observation {
                path,
                digest: fsio::sha256_hex(&data::encode(&value)),
                value,
                complete: false,
            });
        }
    };
    let mut failures: Vec<&str> = Vec::new();
    let (mut slo, emergency_slo) = match read_json(&slo_path) {
        Ok(value) if value.is_object() => (value, false),
        _ => {
            failures.push("DEVELOPMENT_CYCLE_SLO_MISSING_OR_MALFORMED");
            (
                json!({"schema":"kagiroi.autogenesis.development_cycle_slo.v1","cycle_id":cycle["cycle_id"],"source_generation":cycle["source_generation"],"local_cycle_acceptance_eligible":false,"terminal_to_process_exit":{"applicable":false},"release_proof":false,"acceptance_eligible":false,"role":"diagnostic_fallback","blocking_reason":"DEVELOPMENT_CYCLE_ABORTED_BEFORE_SLO_CLOSEOUT"}),
                true,
            )
        }
    };
    let checks = [
        (
            slo["schema"] != "kagiroi.autogenesis.development_cycle_slo.v1",
            "DEVELOPMENT_CYCLE_SLO_SCHEMA_MISMATCH",
        ),
        (
            cycle["release_proof"] != false || slo["release_proof"] != false,
            "DEVELOPMENT_CYCLE_RELEASE_PROOF_OVERCLAIM",
        ),
        (
            cycle["cycle_id"] != slo["cycle_id"],
            "DEVELOPMENT_CYCLE_SLO_IDENTITY_MISMATCH",
        ),
        (
            cycle["source_generation"] != slo["source_generation"],
            "DEVELOPMENT_CYCLE_SLO_SOURCE_GENERATION_MISMATCH",
        ),
        (
            cycle["source_generation"] != expected_generation,
            "DEVELOPMENT_CYCLE_BROKER_SOURCE_GENERATION_MISMATCH",
        ),
        (
            slo["source_generation"] != expected_generation,
            "DEVELOPMENT_CYCLE_SLO_BROKER_SOURCE_GENERATION_MISMATCH",
        ),
    ];
    for (failed, reason) in checks {
        if failed {
            failures.push(reason);
        }
    }
    let mut hashes = read_json(&hashes_path).ok().filter(|hashes| {
        if hashes["schema"] != "kagiroi.autogenesis.artifact_hashes.v1" {
            return false;
        }
        let Some(entries) = hashes["artifacts"].as_array() else {
            return false;
        };
        [
            ("development-cycle.json", &cycle_path),
            ("development-cycle-slo.json", &slo_path),
        ]
        .iter()
        .all(|(name, path)| {
            let mut matching = entries.iter().filter(|e| e["name"] == *name);
            let Some(entry) = matching.next() else {
                return false;
            };
            matching.next().is_none()
                && entry["exists"] == true
                && Blob::read(path, data::INPUT_MAX_BYTES, None)
                    .is_ok_and(|b| entry["sha256"] == b.digest.strip_prefix("sha256:").unwrap())
        })
    });
    if hashes.is_none() {
        failures.push("DEVELOPMENT_CYCLE_ARTIFACT_HASHES_MISSING_OR_STALE");
    }
    let terminal = cycle
        .get("structured_terminal_event")
        .cloned()
        .unwrap_or(json!({}));
    let terminal_ms = terminal["emitted_at_unix_ms"]
        .as_u64()
        .filter(|value| *value <= process_exit_ms)
        .map(|value| process_exit_ms - value);
    if terminal_ms.is_none() {
        failures.push("DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID");
    }
    let plan_only = cycle["plan_only"] == true;
    match command_plan_only(command) {
        Ok(expected) => {
            if cycle["plan_only"].as_bool() != Some(expected) {
                failures.push("DEVELOPMENT_CYCLE_PLAN_MODE_MISMATCH");
            }
        }
        Err(_) => failures.push("DEVELOPMENT_CYCLE_COMMAND_MODE_INVALID"),
    }
    if plan_only
        && plan::Inputs::read(&context.artifact)
            .and_then(|inputs| {
                plan::validate(&cycle, &slo, &inputs, &context.artifact, &context.workspace)?;
                if !inputs.unchanged() {
                    return Err(data::invalid("development_plan_inputs_changed"));
                }
                Ok(())
            })
            .is_err()
    {
        failures.push("DEVELOPMENT_CYCLE_PLAN_INVALID");
    }
    let live = slo["terminal_to_process_exit"]["applicable"] == true;
    let cycle_accepted = cycle["acceptance_eligible"] == true;
    // Diagnostic publication is allowed for a fully accounted local merge.
    // Keep functional, goal and release acceptance false throughout.
    let warning_only = cycle["local_merge_with_warnings"] == true
        && super::command::allows_merge_warnings(command)
        && cycle["verdict"] == "local_merge_with_warnings"
        && cycle["status"] == "done"
        && cycle["blocked"] == false
        && cycle["blocking_reason"] == "LOCAL_MERGE_WITH_WARNINGS"
        && cycle["git"]["dirty"] == false
        && cycle["source_generation_stale"] == false
        && super::snapshot::merge_warning_report(&context.artifact, &cycle).is_ok();
    if wrapper_exit != 0 {
        failures.push("DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO");
    }
    if !plan_only && !cycle_accepted && !warning_only {
        failures.push("DEVELOPMENT_CYCLE_NOT_ACCEPTED");
    }
    if !plan_only && slo["local_cycle_acceptance_eligible"] != true {
        failures.push("DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_ACCEPTED");
    }
    let samples = if plan_only {
        Vec::new()
    } else {
        history.values()
    };
    let mut aggregate = samples.clone();
    if live
        && !plan_only
        && let Some(value) = terminal_ms
    {
        aggregate.push(value);
    }
    aggregate.sort_unstable();
    let p95 = if aggregate.is_empty() {
        None
    } else {
        Some(aggregate[(aggregate.len() * 95).div_ceil(100) - 1])
    };
    let current_met = !live || terminal_ms.is_some_and(|value| value <= 5000);
    let baseline = aggregate.len() >= 20;
    let aggregate_met = !live || !baseline || p95.is_some_and(|value| value <= 5000);
    if !current_met {
        failures.push("DEVELOPMENT_CYCLE_CURRENT_TERMINAL_EXIT_EXCEEDED_OR_MISSING");
    } else if !aggregate_met {
        failures.push("DEVELOPMENT_CYCLE_TERMINAL_EXIT_P95_EXCEEDED_OR_MISSING");
    }
    let first = failures.first().copied();
    let child_reason = cycle.get("blocking_reason").cloned().unwrap_or(Value::Null);
    let safe_reason = child_reason.as_str().is_some_and(|s| {
        !s.is_empty()
            && s != "NOT_APPLICABLE"
            && s.len() <= 128
            && s.as_bytes()[0].is_ascii_uppercase()
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
    });
    let child_blocked = cycle["acceptance_eligible"] == false
        && (cycle["blocked"] == true
            || cycle["verdict"] == "blocked"
            || matches!(
                cycle["status"].as_str(),
                Some("blocked" | "awaiting_review")
            ));
    let preserved = safe_reason
        && child_blocked
        && matches!(
            first,
            Some(
                "DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO"
                    | "DEVELOPMENT_CYCLE_NOT_ACCEPTED"
                    | "DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_ACCEPTED"
                    | "DEVELOPMENT_CYCLE_PLAN_INVALID"
            )
        );
    let complete = failures.is_empty() && (plan_only || cycle_accepted || warning_only);
    let reason = if complete {
        if plan_only {
            "DEVELOPMENT_CYCLE_PLAN_ONLY"
        } else {
            NATIVE_REASON
        }
    } else if preserved {
        child_reason.as_str().unwrap()
    } else {
        first.unwrap_or("not_applicable")
    };
    let value = json!({"schema":"kagiroi.build_flight_broker.development_cycle_process_exit.v1","cycle_id":cycle["cycle_id"],"source_generation":cycle["source_generation"],"plan_only":plan_only,"live_applicable":live,"terminal_event":terminal,"process_exit_at_unix_ms":process_exit_ms,"terminal_to_process_exit_ms":terminal_ms,"estimator":"nearest-rank-p95","bound_history_sample_count":samples.len(),"duplicate_bound_history_cycle_ids_excluded":if plan_only {Vec::<String>::new()} else {history.duplicates.iter().cloned().collect::<Vec<_>>()},"sample_count":aggregate.len(),"baseline_min_samples":20,"baseline_established":baseline,"provisional":!baseline,"p95_ms":p95,"threshold_ms_inclusive":5000,"current_sample_slo_met":current_met,"aggregate_slo_met":aggregate_met,"slo_met":current_met&&aggregate_met,"wrapper_exit_code":wrapper_exit,"failures":failures,"first_parent_failure":first,"child_blocking_reason":child_reason,"child_blocking_reason_preserved":preserved,"verdict":if complete {if plan_only {"diagnostic_planned"} else {"diagnostic_only"}} else {"blocked"},"status":if complete {if plan_only {"planned"} else {"done"}} else {"awaiting_review"},"blocked":!complete,"release_proof":false,"acceptance_eligible":false,"goal_closeout_eligible":false,"role":"diagnostic_fallback","blocking_reason":reason});
    // No artifact-root writes occur before this second exact-owner fence.
    if !root.unchanged() || !original_cycle.unchanged() {
        return Err(data::invalid(
            "development_closeout_rebound_before_publication",
        ));
    }
    if emergency_slo {
        write(&root, &slo_path, &slo)?;
    }
    for (name, emergency) in [
        (
            "artifact-lifecycle-closeout.json",
            json!({"schema":"kagiroi.autogenesis.artifact_lifecycle_closeout.v1","cycle_id":cycle["cycle_id"],"closeout_mode":"broker_emergency_fail_closed","cycle_owned_measurement_complete":false,"cleanup_apply_attempted":false,"unknown_resource_gc_applied":false,"release_proof":false,"acceptance_eligible":false,"role":"diagnostic_fallback","blocking_reason":"DEVELOPMENT_CYCLE_ABORTED_BEFORE_NORMAL_CLEANUP"}),
        ),
        (
            "review-decision.json",
            json!({"schema":"kagiroi.autogenesis.development_cycle_review_decision.v1","cycle_id":cycle["cycle_id"],"decision":"reject_or_block","publication_authority":false,"direct_merge":false,"release_proof":false,"acceptance_eligible":false,"role":"diagnostic_fallback","blocking_reason":"DEVELOPMENT_CYCLE_ABORTED_BEFORE_REVIEW"}),
        ),
    ] {
        if !context.artifact.join(name).is_file() {
            write(&root, &context.artifact.join(name), &emergency)?;
        }
    }
    write(&root, &observation_path, &value)?;
    let observation_ref = reference(
        &observation_path,
        &context.workspace,
        slo.pointer("/terminal_to_process_exit/artifact/path")
            .and_then(Value::as_str),
    )?;
    let mut terminal = slo["terminal_to_process_exit"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    terminal.extend(json!({"applicable":live,"measurement_owner":"BuildFlightBrokerV1","artifact":observation_ref,"observed_ms":terminal_ms,"threshold_ms_inclusive":5000,"pending_parent_observation":false,"current_sample_slo_met":current_met,"aggregate_p95_ms":p95,"aggregate_sample_count":aggregate.len(),"baseline_min_samples":20,"baseline_established":baseline,"provisional":!baseline,"slo_met":current_met&&aggregate_met}).as_object().unwrap().clone());
    slo["terminal_to_process_exit"] = Value::Object(terminal);
    slo["parent_observation_required_for_goal_closeout"] = json!(live);
    for record in [&mut slo, &mut cycle] {
        record["acceptance_eligible"] = json!(false);
        record["release_proof"] = json!(false);
        record["role"] = json!("diagnostic_fallback");
        record["blocking_reason"] = json!(reason);
    }
    write(&root, &slo_path, &slo)?;
    cycle["slo_artifact"] = reference(
        &slo_path,
        &context.workspace,
        cycle.pointer("/slo_artifact/path").and_then(Value::as_str),
    )?;
    cycle["broker_parent_observation"] = observation_ref;
    cycle["parent_closeout_accepted"] = json!(false);
    cycle["status"] = json!(if complete {
        if plan_only { "planned" } else { "done" }
    } else {
        "blocked"
    });
    cycle["verdict"] = json!(if complete {
        if plan_only {
            "diagnostic_planned"
        } else {
            "diagnostic_only"
        }
    } else {
        "blocked"
    });
    cycle["blocked"] = json!(!complete);
    write(&root, &cycle_path, &cycle)?;
    if let Some(hashes) = &mut hashes {
        let entries = hashes["artifacts"].as_array_mut().unwrap();
        for (name, path) in [
            ("development-cycle.json", &cycle_path),
            ("development-cycle-slo.json", &slo_path),
            ("broker-process-exit-observation.json", &observation_path),
        ] {
            let blob = Blob::read(path, data::INPUT_MAX_BYTES, None)?;
            let index = entries
                .iter()
                .position(|entry| entry["name"] == name)
                .unwrap_or_else(|| {
                    entries.push(json!({"name":name}));
                    entries.len() - 1
                });
            let entry = &mut entries[index];
            entry["path"] = json!(
                path.strip_prefix(&context.workspace)
                    .map_err(|_| data::invalid("development_hash_path_outside_workspace"))?
            );
            entry["exists"] = json!(true);
            entry["sha256"] = json!(blob.digest.strip_prefix("sha256:").unwrap());
        }
        write(&root, &hashes_path, hashes)?;
    }
    if !plan_only {
        let sample_path = context
            .artifact
            .join("history")
            .join(format!("{}.json", cycle["cycle_id"].as_str().unwrap()));
        if let Ok(mut sample) = read_json(&sample_path)
            && sample["schema"] == "kagiroi.autogenesis.development_cycle_sample.v5"
            && impacted_feedback_valid(&sample)
            && sample["cycle_id"] == cycle["cycle_id"]
            && sample["source_generation"] == cycle["source_generation"]
        {
            sample["terminal_to_process_exit_ms"] = json!(terminal_ms);
            sample["acceptance_eligible"] = json!(false);
            sample["binding_pending"] = json!(true);
            write(&root, &sample_path, &sample)?;
        }
    }
    Ok(Observation {
        path: observation_path,
        digest: fsio::sha256_hex(&data::encode(&value)),
        value,
        complete,
    })
}
