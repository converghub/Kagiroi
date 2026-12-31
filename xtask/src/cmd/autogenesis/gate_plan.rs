use super::development_cycle::workspace_generation;
use super::*;
use anyhow::ensure;
use autogenesis_core::fault_matrix_gate::{
    FAULT_MATRIX_PLAN_PATH, fault_matrix_coverage_value, fault_matrix_gate,
};
use autogenesis_core::gate_plan::{
    ChildArtifactObservation, ChildExecutionInput, GATES_LEFT_OUTSIDE_ISOLATION_REASON,
    GateContinuation, GateExecutionFacts, GateExecutionPolicy, HOST_TEST_GATE_SCHEMA, NextGate,
    RunBudget, STRUCTURED_VERIFICATION_RECEIPT_ROLE, ValidatedChildVerdict,
    artifact_subject_digest, collected_gate_result_verdict, decide_after_gate,
    gate_execution_completion_verdict, is_cargo_test_command, is_direct_cargo_invocation,
    left_outside_isolation, next_gate_after_failure, only_gates_left_outside_isolation,
};
#[cfg(test)]
use autogenesis_core::gate_plan::{
    GatePlanInput, HOST_GATE_SCHEMA, failure_bucket_for_command, gate_execution_set_verdict,
    gate_id_for_command, host_gate_receipt_identity_blocking_reason,
    impacted_semantic_feedback_eligible, impacted_semantic_feedback_selected,
    invalidated_gate_specs, normalize_gate_command, typed_host_gate_command,
};
use autogenesis_core::gate_schedule::{
    GateScheduleStep, check_outcome_record, gate_execution_schedule, gate_outcomes_in_plan_order,
    outcome_record_gate_id,
};
use autogenesis_core::libtest::libtest_report_value;
use autogenesis_core::schema::{
    CANDIDATE_EXECUTION_NOT_ISOLATABLE, CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO,
    EVIDENCE_VERDICT_V1_SCHEMA, validate_child_execution_verdict_v1,
};
#[cfg(test)]
use autogenesis_core::schema::{
    CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON, validate_evidence_verdict_v1,
};
use kagiroi_gate_plan_report::{PlanOptions, PlanReportInput, assemble_gate_plan};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroUsize;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

#[path = "gate_pass_ledger.rs"]
mod pass_ledger;
#[path = "gate_plan_reuse.rs"]
mod reuse_execution;
pub(crate) use pass_ledger::GateReuseMode;
#[path = "gate_target_inventory.rs"]
mod target_inventory;

const GATE_TIMING_SCHEMA: &str = "kagiroi.autogenesis.gate_timing_report.v1";
const FAILED_GATE_OUTPUT_TAIL_BYTES: usize = 8 * 1024;
// Shared with every launcher that starts a process with a source context
// (#239 K3-2a).
use autogenesis_core::source_context::launch::recursive_cargo_package_metadata_keys;

/// The values of `GatePlanArgs` that the core gate selection reads.
#[cfg(test)]
fn gate_plan_input(args: &GatePlanArgs) -> GatePlanInput {
    GatePlanInput {
        artifact_dir: args.artifact_dir.clone(),
        full: args.full,
    }
}

/// The report crate's view of `args`.
fn plan_options(args: &GatePlanArgs) -> PlanOptions {
    PlanOptions {
        isolated_candidate: args.isolated_candidate_execution
            == Some(CandidateExecution::SeatbeltCargo),
        verification_stage: args.verification_stage.clone(),
        base: args.base.clone(),
        target: args.target.clone(),
        full: args.full,
        artifact_dir: args.artifact_dir.clone(),
        run_invalidated: args.run_invalidated,
    }
}

fn is_sha256_identity(value: &str) -> bool {
    value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn gate_plan_source_generation_with_probe<F>(
    prevalidated_source_generation: Option<&str>,
    probe: F,
) -> Result<String>
where
    F: FnOnce() -> Result<String>,
{
    match prevalidated_source_generation {
        Some(generation) if is_sha256_identity(generation) => Ok(generation.to_string()),
        Some(_) => bail!("gate-plan prevalidated source generation is invalid"),
        None => probe(),
    }
}

pub(super) fn run_gate_plan(args: &GatePlanArgs) -> Result<()> {
    run_gate_plan_inner(
        args,
        None,
        None,
        GateExecutionPolicy::StopAfterFirstFailure,
        None,
    )
}

/// GatePlan of the canonical DevelopmentCycle: it plans from the inventory
/// the cycle's Impact phase already took instead of rescanning the working
/// tree, and keeps the post-gate and per-gate source probes.
pub(super) fn run_gate_plan_for_development_cycle(
    args: &GatePlanArgs,
    source_generation: &str,
    inventory: &ImpactInventory,
    cycle_id: &str,
    reuse_mode: GateReuseMode,
) -> Result<()> {
    ensure!(
        inventory.source_generation == source_generation,
        "development cycle gate-plan inventory source generation mismatch"
    );
    // #239 a: only the canonical cycle collects independent failures.
    run_gate_plan_inner(
        args,
        Some((source_generation, inventory)),
        Some(cycle_id),
        GateExecutionPolicy::CollectIndependentFailures,
        Some(reuse_mode),
    )
}

/// The plan report of `args` for one changed-path inventory. It reads the
/// impact manifest but writes and executes nothing. The same execution
/// contract and inventory always give the same `plan_input_digest`. Returns
/// the impact, scenario selection, baseline invalidation and plan report.
fn planned_gate_report(
    args: &GatePlanArgs,
    git: &Value,
    changed_paths: Vec<String>,
    diff_source: Value,
    source_generation: &str,
    development_cycle_inventory: bool,
) -> (Value, Value, Value, Value) {
    let impact = autogenesis_impact_report_from_paths(git, &args.base, changed_paths, diff_source);
    // The same plan inputs the development controller computes
    // (`kagiroi_gate_plan_report`); only the Git provenance fallback for an
    // impact without one stays with this process.
    let selection =
        kagiroi_gate_plan_report::scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = kagiroi_gate_plan_report::baseline_invalidation_value(
        &impact,
        &git_provenance_from_sources(&[&impact]),
    );
    let targets = target_inventory::AuditedPair::observe(Path::new(".")).ok();
    let mut report = gate_plan_report_with_inventory(
        args,
        git,
        &impact,
        &selection,
        &invalidation,
        source_generation,
        targets.is_some(),
    );
    if let Some(targets) = targets {
        report["contract_checks_target_inventory"] = targets.record();
    }
    if development_cycle_inventory {
        report["impact_inventory_owner"] = json!("development_cycle_parent");
    }
    (impact, selection, invalidation, report)
}

fn run_gate_plan_inner(
    args: &GatePlanArgs,
    inventory_input: Option<(&str, &ImpactInventory)>,
    cycle_id: Option<&str>,
    policy: GateExecutionPolicy,
    reuse_mode: Option<GateReuseMode>,
) -> Result<()> {
    validate_gate_plan_args(args)?;
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    validate_gate_plan_args(args)?;
    let (git, changed_paths, diff_source) = match inventory_input {
        Some((_, inventory)) => (
            inventory.git.clone(),
            inventory.changed_paths.clone(),
            inventory.diff_source.clone(),
        ),
        None => {
            let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
            let (changed_paths, diff_source) = changed_files_for_impact_base(&args.base);
            (git, changed_paths, diff_source)
        }
    };
    let source_generation = gate_plan_source_generation_with_probe(
        inventory_input.map(|(generation, _)| generation),
        workspace_generation,
    )?;
    if args.verification_stage.as_deref() == Some("development") {
        let goal = super::goal_current::check_development_goal(&source_generation)?;
        write_json(&args.artifact_dir.join("goal-current.json"), &goal)?;
    }
    let development_cycle_inventory = inventory_input.is_some();
    let (impact, selection, invalidation, mut report) = planned_gate_report(
        args,
        &git,
        changed_paths,
        diff_source,
        &source_generation,
        development_cycle_inventory,
    );
    // Preparation is only a scheduling hint. The cycle still recomputes
    // each live selection and checks its witness against the current run.
    #[cfg(unix)]
    if args.verification_stage.as_deref() == Some("merge") && !args.run_invalidated {
        report["guest_preparations"] = guest_preparations(&impact);
    }
    write_json(
        &args.artifact_dir.join("autogenesis-gate-plan.json"),
        &report,
    )?;

    let mut timing =
        gate_timing_report_value_with_policy(&report, Vec::new(), false, "not_run", policy);
    if args.run_invalidated {
        let execution_ready =
            report.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
        if !execution_ready {
            timing = reject_unaccepted_plan_execution(&mut report, &args.artifact_dir, policy);
        } else {
            let mut reuse = reuse_execution::ReuseExecution::prepare(
                cycle_id,
                args,
                &report,
                &source_generation,
            )?;
            // #239: the same-lane pass ledger serves only the host-native
            // canonical cycle; the generic entry and isolated
            // (Task) cycles keep their exact behaviour.
            let mut pass_ledger = match (reuse_mode, cycle_id) {
                (Some(mode), Some(cycle_id))
                    if args.isolated_candidate_execution.is_none()
                        && policy == GateExecutionPolicy::CollectIndependentFailures =>
                {
                    Some(pass_ledger::PassLedger::open(
                        mode,
                        cycle_id,
                        &source_generation,
                    ))
                }
                _ => None,
            };
            let GateRunSummary {
                measurements,
                stopped,
                not_run,
            } = run_invalidated_gate_commands_with_policy(
                &report,
                &args.artifact_dir,
                &source_generation,
                args.isolated_candidate_execution,
                reuse.as_mut(),
                policy,
                pass_ledger.as_mut(),
            )?;
            let expected_measurement_count = report
                .get("invalidated_gate_count")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let explicit_noop = gate_plan_is_accepted_noop(
                args,
                &impact,
                &selection,
                &invalidation,
                &source_generation,
            );
            let post_gate_source_generation = workspace_generation()?;
            let source_generation_unchanged = post_gate_source_generation == source_generation;
            if development_cycle_inventory {
                report["source_generation_fence"] =
                    json!("development_cycle_inventory_probes_plus_post_gate_probe");
                report["post_gate_source_generation"] = json!(&post_gate_source_generation);
            }
            let (mut all_passed, mut execution_blocking_reason) = gate_execution_completion_verdict(
                expected_measurement_count,
                &measurements,
                explicit_noop,
                source_generation_unchanged,
            );
            let required_ids = report["gates"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|g| g["invalidated"] == true)
                .map(|g| g["gate_id"].as_str().unwrap_or(""));
            let result_ids = measurements
                .iter()
                .map(|g| g["gate_id"].as_str().unwrap_or(""));
            if let Err(reason) =
                autogenesis_core::gate_executor::result_set(required_ids.clone(), result_ids)
            {
                all_passed = false;
                execution_blocking_reason = reason;
            }
            let reused_count = measurements
                .iter()
                .filter(|m| m["execution_kind"] == "reused_result")
                .count();
            let fresh_executed = measurements.iter().any(|m| m["process_executed"] == true);
            // #239 a: a collected run with a fresh failure, a stop or a gate
            // not run is decided here, and nothing below (reuse included)
            // may turn it into a success or replace its reason.
            let satisfied = |m: &Value| {
                m["execution_kind"] == "reused_result"
                    || m.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            };
            let failed_gate_ids = measurements
                .iter()
                .filter(|m| !satisfied(m))
                .map(|m| m["gate_id"].clone())
                .collect::<Vec<_>>();
            let collected_failure = policy == GateExecutionPolicy::CollectIndependentFailures
                && (stopped.is_some() || !not_run.is_empty() || !failed_gate_ids.is_empty());
            if collected_failure {
                let measured = measurements
                    .iter()
                    .map(|m| (m["gate_id"].as_str().unwrap_or(""), satisfied(m)))
                    .collect::<Vec<_>>();
                let not_run_ids = not_run
                    .iter()
                    .map(|n| n["gate_id"].as_str().unwrap_or(""))
                    .collect::<Vec<_>>();
                let (passed, reason) = collected_gate_result_verdict(
                    required_ids,
                    &measured,
                    &not_run_ids,
                    stopped.is_some(),
                );
                all_passed = passed;
                // Every gate the isolated lane can run passed; the others
                // were left. Never a pass, and named apart from a failure.
                execution_blocking_reason = if reason == "INVALIDATED_GATE_FAILED"
                    && source_generation_unchanged
                    && not_run.is_empty()
                    && only_gates_left_outside_isolation(&measurements, satisfied)
                {
                    GATES_LEFT_OUTSIDE_ISOLATION_REASON
                } else {
                    reason
                };
            }
            let mut result_contract = None;
            if let Some(reuse) = &reuse
                && collected_failure
            {
                // Still checked, kept as a second diagnostic cause only.
                if let Err(error) = reuse.result_set(
                    &report,
                    &measurements,
                    &args.artifact_dir.join("gate-executions"),
                ) {
                    report["gate_reuse_result_error"] = json!(error.to_string());
                }
            } else if let Some(reuse) = &reuse {
                match reuse.result_set(
                    &report,
                    &measurements,
                    &args.artifact_dir.join("gate-executions"),
                ) {
                    Ok(shape) if source_generation_unchanged => {
                        all_passed = true;
                        execution_blocking_reason = "not_applicable";
                        result_contract = Some(json!({
                            "schema":"kagiroi.autogenesis.diagnostic_gate_results.v1",
                            "mode":"isolated_diagnostic", "binding":reuse.binding, "shape":shape,
                            "original_revalidation_owner":"canonical_task_reader",
                            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
                        }));
                    }
                    Ok(_) => {
                        all_passed = false;
                        execution_blocking_reason = "GATE_REUSE_CURRENT_SOURCE_CHANGED";
                    }
                    Err(error) => {
                        all_passed = false;
                        execution_blocking_reason = "GATE_REUSE_RESULT_SET_INVALID";
                        report["gate_reuse_result_error"] = json!(error.to_string());
                    }
                }
            } else if reused_count != 0 {
                all_passed = false;
                execution_blocking_reason = "GATE_REUSE_NOT_REQUESTED";
            }
            timing = gate_timing_report_value_with_policy(
                &report,
                measurements,
                if reused_count != 0 {
                    fresh_executed
                } else {
                    !explicit_noop
                },
                execution_blocking_reason,
                policy,
            );
            if policy == GateExecutionPolicy::CollectIndependentFailures {
                timing["failed_gate_ids"] = json!(failed_gate_ids);
                timing["not_run"] = json!(not_run);
                timing["stopped"] = stopped.unwrap_or(Value::Null);
            }
            if let Some(ledger) = &pass_ledger {
                // Which gates ran and which reused a recorded pass, and the
                // gate time saved. The verdict above is not changed by it.
                let measured = timing["measurements"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                timing["gate_pass_reuse"] = ledger.write_summary(&args.artifact_dir, &measured)?;
            }
            if let Some(contract) = result_contract {
                report["gate_result_contract"] = contract.clone();
                timing["gate_result_contract"] = contract;
            }
            if reused_count != 0 {
                timing["acceptance_eligible"] = json!(false);
                timing["role"] = json!(DIAGNOSTIC_ROLE);
                timing["diagnostic_obligations_satisfied"] = json!(all_passed);
                report["diagnostic_obligations_satisfied"] = json!(all_passed);
            }
            report["timing_report_digest"] = json!(sha256_json(&timing));
            report["run_invalidated"]["execution_required"] = json!(if reused_count != 0 {
                fresh_executed
            } else {
                !explicit_noop
            });
            report["run_invalidated"]["executed"] = json!(if reused_count != 0 {
                fresh_executed
            } else {
                !explicit_noop
            });
            if reuse.is_some() {
                report["run_invalidated"]["verification_required"] = json!(!explicit_noop);
                report["run_invalidated"]["reused_result_count"] = json!(reused_count);
                report["run_invalidated"]["all_obligations_reused"] =
                    json!(all_passed && reused_count != 0 && !fresh_executed);
            }
            report["run_invalidated"]["all_passed"] = json!(all_passed);
            report["run_invalidated"]["completion_status"] =
                json!(if explicit_noop && all_passed {
                    "not_required"
                } else if all_passed {
                    "passed"
                } else {
                    "blocked"
                });
            report["run_invalidated"]["timing_report_path"] =
                json!(path_str(&args.artifact_dir.join("gate-timing-report.json")));
            report["acceptance_eligible"] = json!(
                report.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
                    && all_passed
            );
            report["blocking_reason"] = json!(execution_blocking_reason);
            report["completion_acceptance_eligible"] = json!(
                report.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
                    && all_passed
            );
            report["completion_blocking_reason"] = json!(execution_blocking_reason);
            if reused_count != 0 {
                report["acceptance_eligible"] = json!(false);
                report["completion_acceptance_eligible"] = json!(false);
                report["completion_diagnostic_eligible"] = json!(all_passed);
                report["role"] = json!(DIAGNOSTIC_ROLE);
            }
        }
        write_json(
            &args.artifact_dir.join("autogenesis-gate-plan.json"),
            &report,
        )?;
    }
    write_json(&args.artifact_dir.join("gate-timing-report.json"), &timing)?;
    write_artifact_hashes(
        &args.artifact_dir,
        &["autogenesis-gate-plan.json", "gate-timing-report.json"],
    )?;

    let completion_accepted = report
        .get("completion_acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    if args.strict && !completion_accepted {
        let reason = report
            .get("completion_blocking_reason")
            .or_else(|| report.get("blocking_reason"))
            .and_then(Value::as_str)
            .unwrap_or("GATE_PLAN_INCOMPLETE");
        bail!("autogenesis gate-plan strict failed: {reason}");
    }
    Ok(())
}

fn validate_gate_plan_args(args: &GatePlanArgs) -> Result<()> {
    if let Some(stage) = &args.verification_stage {
        ensure!(
            matches!(stage.as_str(), "development" | "merge" | "exhaustive")
                && (stage == "exhaustive") == args.full
                && !args.strict
                && (args.run_invalidated || stage == "merge"),
            "only the merge stage supports planning without execution; only exhaustive uses --full"
        );
    }
    reject_retired_gate_root(&args.artifact_dir)
}

fn reject_retired_gate_root(path: &Path) -> Result<()> {
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )
    }) {
        bail!("canonical gate-plan artifact root rejects traversal components");
    }
    let cwd = std::env::current_dir()?;
    let quarantine = cwd.join("out/reactor/development-feedback-v1");
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let lexical_overlap = absolute.starts_with(&quarantine) || quarantine.starts_with(&absolute);
    let physical_path = resolve_gate_path_from_existing_ancestor(&absolute)?;
    let physical_quarantine = resolve_gate_path_from_existing_ancestor(&quarantine)?;
    let physical_overlap = physical_path.starts_with(&physical_quarantine)
        || physical_quarantine.starts_with(&physical_path);
    if lexical_overlap || physical_overlap {
        bail!("canonical gate-plan rejects retired artifact root");
    }
    Ok(())
}

fn resolve_gate_path_from_existing_ancestor(path: &Path) -> Result<PathBuf> {
    let mut ancestor = path;
    let mut suffix = Vec::new();
    while !ancestor.exists() {
        suffix.push(
            ancestor
                .file_name()
                .context("gate artifact path has no existing ancestor")?
                .to_os_string(),
        );
        ancestor = ancestor
            .parent()
            .context("gate artifact path has no existing parent")?;
    }
    let mut resolved = fs::canonicalize(ancestor)?;
    for component in suffix.into_iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

fn reject_unaccepted_plan_execution(
    report: &mut Value,
    artifact_dir: &Path,
    policy: GateExecutionPolicy,
) -> Value {
    let initial_blocking_reason = report
        .get("blocking_reason")
        .and_then(Value::as_str)
        .unwrap_or("GATE_PLAN_INPUT_INCOMPLETE")
        .to_string();
    let timing = gate_timing_report_value_with_policy(
        report,
        Vec::new(),
        false,
        &initial_blocking_reason,
        policy,
    );
    report["timing_report_digest"] = json!(sha256_json(&timing));
    report["run_invalidated"]["execution_required"] = json!(false);
    report["run_invalidated"]["executed"] = json!(false);
    report["run_invalidated"]["all_passed"] = json!(false);
    report["run_invalidated"]["completion_status"] = json!("blocked");
    report["run_invalidated"]["timing_report_path"] =
        json!(path_str(&artifact_dir.join("gate-timing-report.json")));
    report["acceptance_eligible"] = json!(false);
    report["completion_acceptance_eligible"] = json!(false);
    report["role"] = json!(DIAGNOSTIC_ROLE);
    timing
}

fn gate_plan_is_accepted_noop(
    args: &GatePlanArgs,
    impact: &Value,
    selection: &Value,
    invalidation: &Value,
    source_generation: &str,
) -> bool {
    kagiroi_gate_plan_report::gate_plan_is_accepted_noop(
        &plan_options(args),
        impact,
        selection,
        invalidation,
        source_generation,
    )
}
#[cfg(test)]
fn gate_plan_report_value(
    args: &GatePlanArgs,
    git: &Value,
    impact: &Value,
    selection: &Value,
    invalidation: &Value,
) -> Value {
    let source_generation = impact
        .pointer("/diff_source/stable_source_generation")
        .and_then(Value::as_str)
        .unwrap_or("test-source-generation")
        .to_string();
    gate_plan_report_with_inventory(
        args,
        git,
        impact,
        selection,
        invalidation,
        &source_generation,
        false,
    )
}

#[cfg(test)]
fn gate_plan_report_value_with_generation(
    args: &GatePlanArgs,
    git: &Value,
    impact: &Value,
    selection: &Value,
    invalidation: &Value,
    source_generation: &str,
) -> Value {
    gate_plan_report_with_inventory(
        args,
        git,
        impact,
        selection,
        invalidation,
        source_generation,
        false,
    )
}

/// The production plan report (`kagiroi_gate_plan_report`), with the
/// wall-clock run identifier this process assigns.
fn gate_plan_report_with_inventory(
    args: &GatePlanArgs,
    git: &Value,
    impact: &Value,
    selection: &Value,
    invalidation: &Value,
    source_generation: &str,
    audited_contract_pair: bool,
) -> Value {
    let run_id = run_id("autogenesis-gate-plan", git);
    assemble_gate_plan(&PlanReportInput {
        options: &plan_options(args),
        git,
        impact,
        selection,
        invalidation,
        source_generation,
        audited_contract_pair,
        run_id: &run_id,
    })
}

pub(crate) struct BoundedGateOutput {
    pub(crate) status: Option<std::process::ExitStatus>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
    pub(crate) deadline_exceeded: bool,
    pub(crate) cleanup_complete: bool,
    pub(crate) process_group_survived_leader_exit: bool,
    pub(crate) process_group_quiescent: bool,
    output_limit_exceeded: bool,
    managed: Option<ManagedGateObservation>,
    /// How a supervised (isolated) child ended (`exited`, `timed_out`,
    /// `memory_budget_exceeded`, ...); `None` for a host child.
    child_outcome: Option<String>,
}

#[derive(serde::Serialize)]
struct ManagedGateObservation {
    child_started: bool,
    child_started_at_monotonic_ms: Option<u64>,
    interrupted_by: Option<i32>,
    captured_output: Value,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct XtaskExecutableIdentity {
    dev: u64,
    ino: u64,
    nlink: u64,
    mode: u32,
    len: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

#[cfg(unix)]
impl XtaskExecutableIdentity {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            nlink: metadata.nlink(),
            mode: metadata.mode(),
            len: metadata.len(),
            mtime: metadata.mtime(),
            mtime_nsec: metadata.mtime_nsec(),
            ctime: metadata.ctime(),
            ctime_nsec: metadata.ctime_nsec(),
        }
    }

    fn is_single_link_regular(self) -> bool {
        self.nlink == 1 && (self.mode & libc::S_IFMT as u32) == libc::S_IFREG as u32
    }
}

#[cfg(unix)]
fn validate_xtask_executable(
    path: &Path,
    executable: &fs::File,
    expected: XtaskExecutableIdentity,
    phase: &str,
) -> Result<()> {
    let descriptor = XtaskExecutableIdentity::from_metadata(
        &executable
            .metadata()
            .with_context(|| format!("inspect xtask descriptor {phase}"))?,
    );
    let path_metadata = fs::symlink_metadata(path)
        .with_context(|| format!("inspect xtask path {phase}: {}", path.display()))?;
    let path_identity = XtaskExecutableIdentity::from_metadata(&path_metadata);
    ensure!(
        !path_metadata.file_type().is_symlink()
            && path_identity.is_single_link_regular()
            && descriptor.is_single_link_regular()
            && descriptor == expected
            && path_identity == expected,
        "xtask executable identity changed: phase={phase} path={}",
        path.display()
    );
    Ok(())
}

#[cfg(unix)]
fn open_xtask_executable() -> Result<(PathBuf, fs::File, XtaskExecutableIdentity)> {
    let path = std::env::current_exe().context("resolve current xtask executable")?;
    ensure!(path.is_absolute(), "xtask executable must be absolute");
    ensure!(
        !path.components().any(|component| matches!(
            component,
            std::path::Component::CurDir | std::path::Component::ParentDir
        )),
        "xtask executable rejects traversal components"
    );
    let before_metadata = fs::symlink_metadata(&path)
        .with_context(|| format!("inspect xtask path: {}", path.display()))?;
    let before = XtaskExecutableIdentity::from_metadata(&before_metadata);
    ensure!(
        !before_metadata.file_type().is_symlink() && before.is_single_link_regular(),
        "xtask executable must be a single-link regular file"
    );
    let executable = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .with_context(|| format!("open xtask executable: {}", path.display()))?;
    validate_xtask_executable(&path, &executable, before, "before_spawn")?;
    Ok((path, executable, before))
}

#[cfg(unix)]
fn host_monotonic_ms() -> Option<u64> {
    let mut timespec = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let status = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut timespec) };
    (status == 0 && timespec.tv_sec >= 0 && timespec.tv_nsec >= 0).then(|| {
        (timespec.tv_sec as u64)
            .saturating_mul(1_000)
            .saturating_add((timespec.tv_nsec as u64) / 1_000_000)
    })
}

#[cfg(unix)]
fn process_group_is_live(process_group_id: u32) -> bool {
    let status = unsafe { libc::kill(-(process_group_id as i32), 0) };
    status == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn process_group_is_live(_process_group_id: u32) -> bool {
    false
}

fn terminate_and_verify_process_group(process_group_id: u32) -> (bool, bool) {
    let initially_live = process_group_is_live(process_group_id);
    if !initially_live {
        return (false, true);
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(process_group_id as i32), libc::SIGTERM);
    }
    let grace_started = Instant::now();
    while grace_started.elapsed() < Duration::from_secs(2) {
        if !process_group_is_live(process_group_id) {
            return (true, true);
        }
        thread::sleep(Duration::from_millis(20));
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-(process_group_id as i32), libc::SIGKILL);
    }
    let kill_started = Instant::now();
    while kill_started.elapsed() < Duration::from_secs(1) {
        if !process_group_is_live(process_group_id) {
            return (true, true);
        }
        thread::sleep(Duration::from_millis(20));
    }
    (true, !process_group_is_live(process_group_id))
}

#[cfg(not(unix))]
fn host_monotonic_ms() -> Option<u64> {
    None
}

fn gate_execution_deadline(gate: &Value) -> Duration {
    let override_seconds = std::env::var("KAGIROI_GATE_TIMEOUT_SECS").ok();
    gate_execution_deadline_with_override(gate, override_seconds.as_deref())
}

fn gate_execution_deadline_with_override(gate: &Value, override_seconds: Option<&str>) -> Duration {
    if let Some(seconds) = override_seconds {
        if let Ok(seconds) = seconds.parse::<u64>() {
            if (1..=3_600).contains(&seconds) {
                return Duration::from_secs(seconds);
            }
        }
    }
    let estimated_ms = gate
        .get("estimated_ms")
        .and_then(Value::as_u64)
        .unwrap_or(30_000);
    Duration::from_millis(
        estimated_ms
            .saturating_mul(4)
            .saturating_add(30_000)
            .clamp(60_000, 900_000),
    )
}

fn run_gate_command_bounded(
    command: &str,
    source_generation: &str,
    execution_nonce: &str,
    deadline: Duration,
) -> Result<BoundedGateOutput> {
    validate_gate_command_cargo_routing(command)?;
    if let Some(typed) = autogenesis_core::gate_executor::host_dispatch(command)
        .map_err(|reason| anyhow::anyhow!(reason))?
    {
        return run_managed_host_gate(&typed, source_generation, execution_nonce, deadline);
    }
    if autogenesis_core::gate_executor::cargo_gate_args(command).is_some() {
        return run_managed_native_cargo_gate(
            command,
            source_generation,
            execution_nonce,
            deadline,
        );
    }
    let mut stdout_file =
        kagiroi_broker::fsio::anonymous_gate_spool().context("create gate stdout spool")?;
    let mut stderr_file =
        kagiroi_broker::fsio::anonymous_gate_spool().context("create gate stderr spool")?;
    let stdout_child = stdout_file.try_clone().context("clone gate stdout spool")?;
    let stderr_child = stderr_file.try_clone().context("clone gate stderr spool")?;
    let mut command_process = Command::new("sh");
    command_process
        .arg("-lc")
        .arg(command)
        .env("KAGIROI_SOURCE_GENERATION", source_generation)
        .env("KAGIROI_EVIDENCE_NONCE", execution_nonce);
    apply_bounded_cargo_gate_artifact_env(&mut command_process, command);
    sanitize_recursive_cargo_package_metadata_env(
        &mut command_process,
        command,
        std::env::vars_os().map(|(key, _)| key),
    );
    command_process
        .stdout(Stdio::from(stdout_child))
        .stderr(Stdio::from(stderr_child));
    #[cfg(unix)]
    command_process.process_group(0);
    let mut child = command_process
        .spawn()
        .with_context(|| format!("spawn invalidated gate: {command}"))?;
    let pid = child.id();
    let started = Instant::now();
    let mut deadline_exceeded = false;
    let mut status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < deadline => {
                thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                deadline_exceeded = true;
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGTERM);
                }
                let cleanup_started = Instant::now();
                let mut terminated = None;
                while cleanup_started.elapsed() < Duration::from_secs(2) {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            terminated = Some(status);
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
                if terminated.is_none() {
                    #[cfg(unix)]
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                    terminated = child.wait().ok();
                }
                break terminated;
            }
            Err(err) => {
                #[cfg(unix)]
                unsafe {
                    libc::kill(-(pid as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                return Err(err).context("poll invalidated gate process");
            }
        }
    };
    if status.is_none() {
        status = child.wait().ok();
    }
    let (group_live_after_leader, process_group_quiescent) =
        terminate_and_verify_process_group(pid);
    let process_group_survived_leader_exit = !deadline_exceeded && group_live_after_leader;
    stdout_file
        .seek(SeekFrom::Start(0))
        .context("rewind gate stdout spool")?;
    stderr_file
        .seek(SeekFrom::Start(0))
        .context("rewind gate stderr spool")?;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    stdout_file
        .read_to_end(&mut stdout)
        .context("read gate stdout spool")?;
    stderr_file
        .read_to_end(&mut stderr)
        .context("read gate stderr spool")?;
    Ok(BoundedGateOutput {
        cleanup_complete: status.is_some() && process_group_quiescent,
        status,
        stdout,
        stderr,
        deadline_exceeded,
        process_group_survived_leader_exit,
        process_group_quiescent,
        output_limit_exceeded: false,
        managed: None,
        child_outcome: None,
    })
}

/// The run was handed no host RAM admission to start a gate's child under
/// (`adopt_parent_from_inherited_fd` refused). The gate adopts it before it
/// creates anything, so this one executor error does mean that no child was
/// started: there is no process group whose end could be unconfirmed. The
/// runner records it as a launch that failed, not as a cleanup it could not
/// attest. Every other executor error keeps the unattested end (#293 review 1).
#[derive(Debug)]
pub(crate) struct ParentAdmissionRefused {
    code: &'static str,
    cause: String,
    /// Whether the checkout has the config that makes its broker hand an
    /// admission to the runs it starts.
    configured: bool,
}

impl ParentAdmissionRefused {
    #[cfg(unix)]
    fn observe(code: &'static str, workspace: &Path, cause: std::io::Error) -> anyhow::Error {
        anyhow::Error::new(Self {
            code,
            cause: cause.to_string(),
            configured: fs::symlink_metadata(
                workspace.join(kagiroi_broker::host_admission::CONFIG_PATH),
            )
            .is_ok(),
        })
    }
}

impl std::fmt::Display for ParentAdmissionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}; no child was started", self.code, self.cause)?;
        if !self.configured {
            write!(
                f,
                "; this checkout has no {}, so its broker hands no host RAM admission to the gates \
                 (`python3 -I -S scripts/kagiroi_dev_cycle.py doctor` says how to place it)",
                kagiroi_broker::host_admission::CONFIG_PATH
            )?;
        }
        Ok(())
    }
}

impl std::error::Error for ParentAdmissionRefused {}

#[cfg(unix)]
fn run_managed_native_cargo_gate(
    command: &str,
    source_generation: &str,
    execution_nonce: &str,
    deadline: Duration,
) -> Result<BoundedGateOutput> {
    use std::os::unix::ffi::OsStrExt as _;
    let workspace = fs::canonicalize(std::env::current_dir()?)?;
    let parent = kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(&workspace)
        .map_err(|cause| {
            ParentAdmissionRefused::observe(
                "NATIVE_CARGO_PARENT_ADMISSION_INVALID",
                &workspace,
                cause,
            )
        })?;
    // cargo_gate_args checked the finite lexical form above. Use the actual
    // original argv here; the isolated lane's extra offline/locked flags do
    // not silently change this direct gate's command.
    let words: Vec<_> = command.split(' ').collect();
    let env = native_cargo_gate_child_env(
        command,
        source_generation,
        execution_nonce,
        std::env::vars_os(),
    );
    let stdout = kagiroi_broker::fsio::anonymous_gate_spool()?;
    let stderr = kagiroi_broker::fsio::anonymous_gate_spool()?;
    let spawn = kagiroi_broker::supervise::Spawn {
        argv: words.into_iter().map(|s| s.as_bytes().to_vec()).collect(),
        env: env
            .into_iter()
            .map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect(),
        cwd: workspace,
        timeout_secs: Some(
            deadline
                .as_millis()
                .div_ceil(1000)
                .try_into()
                .unwrap_or(u64::MAX),
        ),
        stdout: Some(stdout.try_clone()?),
    };
    let run = parent.supervise_native_cargo_limited(
        &spawn,
        kagiroi_broker::signals::pending(),
        &stderr,
        ISOLATED_GATE_OUTPUT_CAP,
        |_| Ok(()),
    )?;
    managed_gate_output(run, stdout, stderr)
}

#[cfg(unix)]
fn managed_gate_output(
    run: kagiroi_broker::supervise::Supervised,
    mut stdout: fs::File,
    mut stderr: fs::File,
) -> Result<BoundedGateOutput> {
    use std::os::unix::process::ExitStatusExt as _;
    let captured = run
        .output
        .as_ref()
        .context("MANAGED_GATE_OUTPUT_UNOBSERVED")?;
    ensure!(
        captured.io_error.is_none() && captured.limit_bytes == ISOLATED_GATE_OUTPUT_CAP,
        "MANAGED_GATE_OUTPUT_UNCONFIRMED: {captured:?}"
    );
    let total = stdout
        .metadata()?
        .len()
        .saturating_add(stderr.metadata()?.len());
    stdout.seek(SeekFrom::Start(0))?;
    stderr.seek(SeekFrom::Start(0))?;
    let mut out = Vec::new();
    let mut err = Vec::new();
    stdout
        .take(ISOLATED_GATE_OUTPUT_CAP)
        .read_to_end(&mut out)?;
    stderr
        .take(ISOLATED_GATE_OUTPUT_CAP.saturating_sub(out.len() as u64))
        .read_to_end(&mut err)?;
    Ok(BoundedGateOutput {
        status: run
            .spawned
            .then(|| std::process::ExitStatus::from_raw((run.exit_code & 0xff) << 8)),
        stdout: out,
        stderr: err,
        deadline_exceeded: run.timed_out,
        cleanup_complete: run.cleanup_complete(),
        process_group_survived_leader_exit: run.session_members_terminated > 0,
        process_group_quiescent: run.cleanup_complete(),
        output_limit_exceeded: captured.limit_exceeded || total > ISOLATED_GATE_OUTPUT_CAP,
        managed: Some(ManagedGateObservation {
            child_started: run.spawned,
            child_started_at_monotonic_ms: run.launched.map(|sample| sample.mono_ms),
            interrupted_by: run.interrupted_by,
            captured_output: serde_json::to_value(captured)?,
        }),
        child_outcome: None,
    })
}

/// The complete environment of a managed native cargo gate child: the parent
/// environment with this gate's evidence binding, the shared verification
/// artifact settings (`cargo_artifact_policy`, the same definition the isolated
/// lane and the plain bounded gate apply) and the removals for recursive cargo
/// metadata, the owner's jobs and the owner's Rustup selection.
#[cfg(any(unix, test))]
fn native_cargo_gate_child_env(
    command: &str,
    source_generation: &str,
    execution_nonce: &str,
    parent_env: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
) -> BTreeMap<std::ffi::OsString, std::ffi::OsString> {
    let mut env: BTreeMap<std::ffi::OsString, std::ffi::OsString> =
        parent_env.into_iter().collect();
    let mut process = Command::new("cargo");
    process
        .env("KAGIROI_SOURCE_GENERATION", source_generation)
        .env("KAGIROI_EVIDENCE_NONCE", execution_nonce)
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_ROOT")
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_FD");
    apply_bounded_cargo_gate_artifact_env(&mut process, command);
    sanitize_recursive_cargo_package_metadata_env(&mut process, command, env.keys().cloned());
    remove_parent_cargo_jobs(&mut process);
    remove_owner_rustup_selection(&mut process);
    for (key, value) in process.get_envs() {
        match value {
            Some(value) => {
                env.insert(key.into(), value.into());
            }
            None => {
                env.remove(key);
            }
        }
    }
    env
}

#[cfg(not(unix))]
fn run_managed_native_cargo_gate(
    _: &str,
    _: &str,
    _: &str,
    _: Duration,
) -> Result<BoundedGateOutput> {
    bail!("NATIVE_CARGO_MANAGED_PLATFORM_UNSUPPORTED")
}

#[cfg(unix)]
fn run_managed_host_gate(
    typed: &autogenesis_core::gate_executor::HostGateDispatch,
    source_generation: &str,
    execution_nonce: &str,
    deadline: Duration,
) -> Result<BoundedGateOutput> {
    use std::os::unix::ffi::OsStrExt as _;
    let workspace = fs::canonicalize(std::env::current_dir()?)?;
    let parent = kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(&workspace)
        .map_err(|cause| {
            ParentAdmissionRefused::observe("HOST_GATE_PARENT_ADMISSION_INVALID", &workspace, cause)
        })?;
    let (path, executable, identity) = open_xtask_executable()?;
    let mut digest_reader = executable.try_clone()?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    let mut bytes = 0usize;
    loop {
        let n = digest_reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        bytes = bytes.saturating_add(n);
        ensure!(bytes <= 512 << 20, "HOST_GATE_EXECUTABLE_SIZE_LIMIT");
        hash.update(&buffer[..n]);
    }
    let executable_digest = format!("sha256:{:x}", hash.finalize());
    validate_xtask_executable(&path, &executable, identity, "after_digest")?;
    let mut env: BTreeMap<std::ffi::OsString, std::ffi::OsString> = std::env::vars_os().collect();
    let mut child = Command::new(&path);
    child
        .args([
            "autogenesis",
            "host-gate",
            "--gate-id",
            &typed.gate_id,
            "--artifact-dir",
        ])
        .arg(&typed.artifact_dir)
        .env("KAGIROI_SOURCE_GENERATION", source_generation)
        .env("KAGIROI_EVIDENCE_NONCE", execution_nonce)
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_ROOT")
        .env_remove("KAGIROI_FEEDBACK_ARTIFACT_CAPABILITY_FD");
    sanitize_recursive_cargo_package_metadata_env(
        &mut child,
        "cargo run --package xtask -- autogenesis host-gate",
        std::env::vars_os().map(|(k, _)| k),
    );
    remove_parent_cargo_jobs(&mut child);
    for (key, value) in child.get_envs() {
        match value {
            Some(value) => {
                env.insert(key.into(), value.into());
            }
            None => {
                env.remove(key);
            }
        }
    }
    let argv: Vec<Vec<u8>> = std::iter::once(child.get_program())
        .chain(child.get_args())
        .map(|s| s.as_bytes().to_vec())
        .collect();
    let stdout = kagiroi_broker::fsio::anonymous_gate_spool()?;
    let stderr = kagiroi_broker::fsio::anonymous_gate_spool()?;
    let spawn = kagiroi_broker::supervise::Spawn {
        argv: argv.clone(),
        env: env
            .into_iter()
            .map(|(k, v)| (k.as_bytes().to_vec(), v.as_bytes().to_vec()))
            .collect(),
        cwd: workspace,
        timeout_secs: Some(
            deadline
                .as_millis()
                .div_ceil(1000)
                .try_into()
                .unwrap_or(u64::MAX),
        ),
        stdout: Some(stdout.try_clone()?),
    };
    let run = parent.supervise_child_captured_limited(
        kagiroi_broker::host_admission::ChildKind::HostGate,
        &spawn,
        kagiroi_broker::signals::pending(),
        &stderr,
        ISOLATED_GATE_OUTPUT_CAP,
        |_| {
            validate_xtask_executable(&path, &executable, identity, "before_exec")
                .map_err(|e| std::io::Error::other(e.to_string()))
        },
    )?;
    validate_xtask_executable(&path, &executable, identity, "after_wait")?;
    let binding = json!({"schema":"kagiroi.autogenesis.host_dispatch.v1","gate_id":typed.gate_id,
        "semantic_executor_kind":typed.executor_kind,"dispatch_executable":path,
        "dispatch_executable_digest":executable_digest,"effective_argv":argv.iter().map(|a|String::from_utf8_lossy(a)).collect::<Vec<_>>(),
        "source_generation":source_generation,"execution_nonce":execution_nonce,
        "pid":run.pid,"start_token":run.start_token,"spawned":run.spawned,"cleanup_complete":run.cleanup_complete(),
        "parent_grant_checked":true,"opened_executable_identity_checked":true,
        "acceptance_eligible":false,"release_proof":false});
    write_json(
        &typed
            .artifact_dir
            .join(format!("{}-dispatch.json", typed.gate_id)),
        &binding,
    )?;
    managed_gate_output(run, stdout, stderr)
}

#[cfg(not(unix))]
fn run_managed_host_gate(
    _: &autogenesis_core::gate_executor::HostGateDispatch,
    _: &str,
    _: &str,
    _: Duration,
) -> Result<BoundedGateOutput> {
    bail!("HOST_GATE_MANAGED_PLATFORM_UNSUPPORTED")
}

fn command_contains_cargo_token(command: &str) -> bool {
    command
        .split(|character: char| {
            character.is_whitespace()
                || matches!(character, ';' | '|' | '&' | '>' | '<' | '(' | ')' | '`')
        })
        .map(|token| token.trim_matches(|character| matches!(character, '\'' | '"')))
        .filter(|token| !token.is_empty())
        .any(|token| {
            token == "cargo" || Path::new(token).file_name() == Some(std::ffi::OsStr::new("cargo"))
        })
}

fn validate_gate_command_cargo_routing(command: &str) -> Result<()> {
    let shell_variable_executable = command.trim_start().starts_with('$');
    if shell_variable_executable
        || (command_contains_cargo_token(command) && !is_direct_cargo_invocation(command))
    {
        bail!("NON_DIRECT_CARGO_GATE_REJECTED");
    }
    Ok(())
}

/// The build-artifact settings of a direct cargo gate: the same definition the
/// isolated candidate lane applies to its sandboxed child
/// (`autogenesis_core::cargo_artifact_policy`).
fn apply_bounded_cargo_gate_artifact_env(command_process: &mut Command, command: &str) {
    if !is_direct_cargo_invocation(command) {
        return;
    }
    let mut tokens = command.split_whitespace();
    if tokens.next() != Some("cargo") {
        return;
    }
    let cargo_args: Vec<&str> = tokens.collect();
    for (key, value) in autogenesis_core::cargo_artifact_policy::for_cargo_args(&cargo_args).env {
        command_process.env(key, value);
    }
}

/// The cycle runs under its owner's grant, and the broker set
/// `CARGO_BUILD_JOBS` for that grant on the `cargo run` that started this
/// xtask; Cargo passes it on to us. A managed gate child takes its own child
/// grant, whose admission inserts the jobs that grant holds when none is set.
/// Inheriting the owner's value would request more jobs than the child grant
/// and be refused before start (`cargo_jobs_exceed_ram_grant`).
fn remove_parent_cargo_jobs(command_process: &mut Command) {
    command_process.env_remove("CARGO_BUILD_JOBS");
}

/// The Rustup proxy that ran the cycle's `cargo run` set `RUSTUP_TOOLCHAIN`
/// and `RUSTUP_HOME` for this xtask. A managed native Cargo gate rediscovers
/// the account Rustup proxy and pins the toolchain itself
/// (`CargoTool::pinned_environment`); an inherited selection is refused as an
/// override (`Cargo override is forbidden for capture`). The build
/// orchestration gate drops the same keys (`host_gate.rs`). Wrapper variables
/// are left in place, so a real override is still refused.
fn remove_owner_rustup_selection(command_process: &mut Command) {
    for key in ["RUSTUP_TOOLCHAIN", "RUSTUP_HOME"] {
        command_process.env_remove(key);
    }
}

fn sanitize_recursive_cargo_package_metadata_env<I>(
    command_process: &mut Command,
    command: &str,
    ambient_keys: I,
) where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    if !is_direct_cargo_invocation(command) {
        return;
    }
    // The listed keys, and every CARGO_PKG_* inherited or set on the command
    // itself (#239 K3-2a, the same rule as the source context launcher).
    for key in recursive_cargo_package_metadata_keys(command_process, ambient_keys) {
        command_process.env_remove(key);
    }
}

#[allow(clippy::too_many_arguments)]
fn write_host_test_gate_artifact(
    path: &Path,
    gate_id: &str,
    command: &str,
    covered_tests: Option<&Value>,
    producer_run_id: &str,
    execution_nonce: &str,
    source_generation: &str,
    process_executed: bool,
    process_success: bool,
    process_code: Option<i32>,
    deadline_exceeded: bool,
    cleanup_complete: bool,
    process_group_survived_leader_exit: bool,
    process_group_quiescent: bool,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<()> {
    let test_report = libtest_report_value(stdout, 1);
    // #160 E11a review 9 (§20.4): the fault matrix's gate is accepted only
    // when its run covered its plan, combination by combination.
    // §28.3: the combinations' lines are the child's stderr, apart from
    // libtest's stdout; the receipt binds both by digest.
    let coverage = fault_matrix_gate(command)
        .map(|gate| fault_matrix_coverage(stdout, stderr, gate.name, source_generation));
    let missing_selection = covered_tests.is_some_and(|tests| {
        !kagiroi_gate_plan_report::covered_tests_passed(command, tests, stdout, stderr)
    });
    let coverage_reason = coverage
        .as_ref()
        .filter(|coverage| coverage["acceptance_eligible"] != true)
        .map(|coverage| {
            coverage["blocking_reason"]
                .as_str()
                .unwrap_or("FAULT_MATRIX_COVERAGE_INVALID")
                .to_string()
        })
        .or_else(|| missing_selection.then(|| "COVERED_TEST_SELECTION_MISSING".to_string()));
    let test_report_accepted = test_report
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true)
        && coverage_reason.is_none();
    let accepted = process_executed
        && process_success
        && process_code == Some(0)
        && !deadline_exceeded
        && cleanup_complete
        && !process_group_survived_leader_exit
        && process_group_quiescent
        && test_report_accepted;
    let blocking_reason = if !process_executed || !process_success || process_code != Some(0) {
        "CHILD_PROCESS_EXIT_FAILED"
    } else if deadline_exceeded {
        "CHILD_PROCESS_DEADLINE_EXCEEDED"
    } else if process_group_survived_leader_exit {
        "CHILD_PROCESS_GROUP_SURVIVED_LEADER_EXIT"
    } else if !cleanup_complete || !process_group_quiescent {
        "CHILD_PROCESS_GROUP_CLEANUP_INCOMPLETE"
    } else if let Some(reason) = coverage_reason.as_deref() {
        reason
    } else {
        test_report
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("TEST_EXECUTION_REPORT_INVALID")
    };
    let test_blocking_reason = test_report
        .get("blocking_reason")
        .and_then(Value::as_str)
        .unwrap_or("TEST_EXECUTION_REPORT_INVALID");
    let mut artifact = json!({
        "schema": HOST_TEST_GATE_SCHEMA,
        "run_id": producer_run_id,
        "gate_id": gate_id,
        "command_digest": format!("sha256:{}", sha256_text(command)),
        "source_generation": source_generation,
        "process_exit_code": process_code,
        "process_exit_success": process_success,
        "deadline_exceeded": deadline_exceeded,
        "cleanup_complete": cleanup_complete,
        "process_group_survived_leader_exit": process_group_survived_leader_exit,
        "process_group_quiescent": process_group_quiescent,
        "stdout_digest": format!("sha256:{}", sha256_text(&String::from_utf8_lossy(stdout))),
        "stderr_digest": format!("sha256:{}", sha256_text(&String::from_utf8_lossy(stderr))),
        "test_report": test_report,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "structured_verification_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { blocking_reason },
        "producer_blocking_reason": if accepted { "not_applicable" } else { blocking_reason },
        "test_blocking_reason": test_blocking_reason,
    });
    if let Some(tests) = covered_tests {
        artifact["covered_tests"] = tests.clone();
    }
    if let Some(coverage) = coverage {
        artifact["fault_matrix_coverage"] = coverage;
    }
    let subject_digest = artifact_subject_digest(&artifact);
    artifact["evidence_verdict"] = json!({
        "schema": EVIDENCE_VERDICT_V1_SCHEMA,
        "producer_schema": HOST_TEST_GATE_SCHEMA,
        "producer_run_id": producer_run_id,
        "execution_nonce": execution_nonce,
        "subject_digest": subject_digest,
        "work_item_id": null,
        "verdict_scope": "development_verification",
        "evidence_class": "structured_verification",
        "lane": "local_interactive",
        "strictness": "non_strict",
        "source_generation": source_generation,
        "verdict": if accepted { "pass" } else { "blocked" },
        "status": if accepted { "done" } else { "awaiting_review" },
        "blocked": !accepted,
        "acceptance_eligible": accepted,
        "release_proof": false,
        "role": if accepted { STRUCTURED_VERIFICATION_RECEIPT_ROLE } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { blocking_reason },
    });
    write_json(path, &artifact)
}

/// The test names and outcomes a cargo test gate printed (libtest's
/// `test <name> ... <outcome>` lines of the gate's own child stdout), kept
/// beside the gate artifact to show afterwards which tests ran. It is a
/// supplementary record only: the gate verdict stays the exit status and the
/// structured summary, and a write failure or unparsed line changes nothing.
fn write_host_test_names_record(
    test_artifact_path: &Path,
    gate_id: &str,
    producer_run_id: &str,
    source_generation: &str,
    stdout: &[u8],
) {
    let Some(path) = pass_ledger::test_names_path(test_artifact_path) else {
        return;
    };
    let mut record = autogenesis_core::libtest::libtest_test_names_value(stdout);
    record["gate_id"] = json!(gate_id);
    record["run_id"] = json!(producer_run_id);
    record["source_generation"] = json!(source_generation);
    record["stdout_digest"] = json!(format!(
        "sha256:{}",
        sha256_text(&String::from_utf8_lossy(stdout))
    ));
    record["gate_artifact_path"] = json!(path_str(test_artifact_path));
    if let Err(error) = write_json(&path, &record) {
        eprintln!(
            "host_test_names_record_unwritten={}",
            json!({"gate_id": gate_id, "error": format!("{error:#}"),
                   "verdict_authority": false})
        );
    }
}

/// The fault matrix's coverage of its plan (#160 E11a review 9, §20.4),
/// the plan read from this checkout; a plan that cannot be read covers
/// nothing. The receipt names the plan it compared the run with (its path
/// and digest, `null` when unreadable) and the source generation the run
/// was made on (review 12, §22.6).
fn fault_matrix_coverage(
    stdout: &[u8],
    stderr: &[u8],
    gate: &str,
    source_generation: &str,
) -> Value {
    let text = crate::env::env_utils::try_workspace_root()
        .map(|root| root.join(FAULT_MATRIX_PLAN_PATH))
        .and_then(|path| Ok(fs::read_to_string(path)?));
    let plan = text
        .as_ref()
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .unwrap_or(Value::Null);
    let mut coverage = fault_matrix_coverage_value(stdout, stderr, &plan, gate);
    coverage["case_stream"] = json!("stderr");
    coverage["plan_path"] = json!(FAULT_MATRIX_PLAN_PATH);
    coverage["plan_sha256"] = text.ok().map_or(Value::Null, |text| {
        json!(format!("sha256:{}", sha256_text(&text)))
    });
    coverage["source_generation"] = json!(source_generation);
    coverage
}

/// Output an isolated gate may produce before it is stopped.
const ISOLATED_GATE_OUTPUT_CAP: u64 = 32 << 20;

/// Runs one candidate-executing gate in the cycle's isolated lane (prepared
/// on first use from the checkout's index tree) and reports it in the shape
/// of a host gate run. `tree_kept` is false when the gate changed the copy.
fn run_isolated_gate(
    lane: &mut Option<kagiroi_task_runtime::isolated::GateLane>,
    cargo_args: &[String],
    deadline: Duration,
    execution_dir: &Path,
    mut reuse: Option<&mut reuse_execution::ReuseExecution>,
    planned_gate_id: &str,
    base: Option<&str>,
    planned: &[Vec<String>],
) -> Result<kagiroi_task_runtime::isolated::GateRunResult> {
    if lane.is_none() {
        let parent = Path::new("out/isolated-candidate");
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
        let root = fs::canonicalize(parent)?.join(format!("{}-{}", std::process::id(), now_ms()));
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .context("HOME unavailable for the isolated dependency area")?;
        // The shared dependency areas the Task runtime publishes under its
        // reservation (#195); the lane only opens one.
        let mut prepared = kagiroi_task_runtime::isolated::GateLane::prepare(
            Path::new("."),
            &root,
            &kagiroi_task_runtime::isolated::dependency_areas(&home),
        )
        .map_err(|error| anyhow::anyhow!("isolated candidate lane: {error}"))?;
        // #239 P4: the gate target seed of a lane the Task runtime opted in
        // (none: nothing changes).
        prepared
            .enable_target_seed(Path::new("."), base, planned)
            .map_err(|error| anyhow::anyhow!("isolated candidate lane: {error}"))?;
        write_json(
            &execution_dir.join("isolated-candidate-lane.json"),
            &prepared.record,
        )?;
        *lane = Some(prepared);
    }
    let lane = lane.as_mut().context("isolated candidate lane missing")?;
    // #195: a gate gets host RAM only from a verified host ledger entry of
    // this lane's current Task `development_cycle` stage, named by the
    // runner's handoff; anything else runs on the generic budget, with the
    // reason in the lane record. Checked again before every gate.
    lane.use_stage_grant(&kagiroi_task_runtime::host_ram::verify_stage_grant(
        Path::new("."),
    ));
    let run = lane.run_with_reuse(
        cargo_args,
        Instant::now() + deadline,
        ISOLATED_GATE_OUTPUT_CAP,
        reuse.as_deref_mut().map(|value| {
            kagiroi_task_runtime::verification_reuse_execution::PowerReuseAttempt {
                source: &mut value.session,
                planned_gate_id,
            }
        }),
    );
    if let Some(reuse) = reuse {
        reuse.current_record(execution_dir)?;
    }
    // The record now names this run's argv and the artifact settings its child got.
    write_json(
        &execution_dir.join("isolated-candidate-lane.json"),
        &lane.record,
    )?;
    run.map_err(|error| anyhow::anyhow!("isolated candidate gate: {error}"))
}

/// An isolated run in the shape of a host gate run. Descendants that outlived
/// the gate block it as on the host path (CHILD_PROCESS_GROUP_SURVIVED_LEADER_EXIT),
/// even though the supervisor stopped and reaped them afterwards. Only a child
/// that exited on its own has an exit status: a run the supervisor stopped
/// (`memory_budget_exceeded`, `timed_out`, ...) is never a success, whatever
/// exit code it left, and its outcome stays in the gate measurement.
fn isolated_gate_output(run: kagiroi_task_runtime::isolated::GateRun) -> BoundedGateOutput {
    use std::os::unix::process::ExitStatusExt as _;
    let exited = run.outcome == "exited";
    BoundedGateOutput {
        status: run
            .exit_code
            .filter(|_| exited)
            .map(|code| std::process::ExitStatus::from_raw((code & 0xff) << 8)),
        stdout: run.stdout,
        stderr: run.stderr,
        deadline_exceeded: run.outcome == "timed_out",
        cleanup_complete: run.child_reaped,
        process_group_survived_leader_exit: run.descendants_survived_exit,
        process_group_quiescent: run.child_reaped,
        output_limit_exceeded: run.outcome == "output_budget_exceeded",
        managed: None,
        child_outcome: Some(run.outcome),
    }
}

/// What one run of the invalidated gates produced (#239 a). `measurements`
/// are the gates actually tried (fresh results) and valid reuse results;
/// `not_run` are the required gates that never started, each with its cause;
/// `stopped` is the stop record of a collected run. The stop-after-first-
/// failure policy leaves the last two empty, as before.
struct GateRunSummary {
    measurements: Vec<Value>,
    stopped: Option<Value>,
    not_run: Vec<Value>,
}

fn not_run_gate_value(gate_id: &str, reason: &str, cause_gate_id: &str, cause: &str) -> Value {
    json!({
        "gate_id": gate_id, "reason": reason,
        "cause_gate_id": cause_gate_id, "cause": cause,
    })
}

/// One invalidated gate as the plan lists it, read for every gate before the
/// first one starts (#239 P10 a2): a malformed later gate fails the run
/// before any gate has an effect.
struct PlannedGate<'p> {
    gate: &'p Value,
    gate_id: &'p str,
    command: &'p str,
    completion_contract: &'p str,
    deadline: Duration,
}

impl<'p> PlannedGate<'p> {
    fn from_value(gate: &'p Value) -> Result<Self> {
        let command = gate
            .get("command")
            .and_then(Value::as_str)
            .context("gate command missing")?;
        let gate_id = gate
            .get("gate_id")
            .and_then(Value::as_str)
            .context("gate id missing")?;
        let completion_contract = gate
            .get("completion_contract")
            .and_then(Value::as_str)
            .context("gate completion contract missing")?;
        Ok(Self {
            gate,
            gate_id,
            command,
            completion_contract,
            deadline: gate_execution_deadline(gate),
        })
    }
}

/// Where a dispatched gate's child runs.
enum GateLaunch {
    /// On this host (`run_gate_command_bounded`: the managed host gate, the
    /// managed native cargo gate or the bounded shell path).
    Host,
    /// In the cycle's isolated candidate lane, with these cargo arguments.
    Isolated(Vec<String>),
}

/// What the runner fixed for one gate before it is executed. Deriving it
/// launches nothing.
struct GateDispatch<'a> {
    planned: &'a PlannedGate<'a>,
    producer_run_id: String,
    execution_nonce: String,
    preexisting_artifact_digest: Option<String>,
    /// `None`: the gate is not started (its typed expectation is incomplete,
    /// or it cannot run isolated); its receipt says why.
    launch: Option<GateLaunch>,
    candidate_execution: Option<&'static str>,
}

/// What executing one dispatched gate produced.
enum GateExecutionResult {
    /// A child was supervised, or launching or supervising it failed. An
    /// `Err` never means that nothing happened: a refusal can follow an
    /// effect that left a record (#293 review 1: a build refused after its
    /// discovery child ran keeps that child's record and history). The
    /// runner records it as an execution whose end it cannot attest (no
    /// cleanup attestation, `launch_error`), so a collecting run stops there
    /// with `GATE_STOP_TERMINATION_UNCONFIRMED` and removes nothing.
    Ran {
        output: Result<BoundedGateOutput>,
        isolated_tree_kept: bool,
    },
    /// The isolated power gate's earlier pass, verified again by the Task
    /// reuse session instead of running the gate. Only an observation whose
    /// gate ids were checked can be carried here (#312 review P2-4).
    Reused(kagiroi_task_runtime::verification_reuse::VerifiedPowerReuse),
}

/// Executes one dispatched gate (#239 P10 a2). The runner decides, prepares
/// and finalizes every gate on its own thread, in schedule order; only this
/// step launches and supervises a child.
trait GateExecutor {
    fn execute(&mut self, dispatch: &GateDispatch<'_>, launch: &GateLaunch) -> GateExecutionResult;

    /// Releases what the executor still holds once the run has ended,
    /// whatever its result, and returns the record to write for it (the
    /// isolated lane's record with its `cleanup`), or `None` when it holds
    /// nothing. Its own rules decide what it may remove.
    fn finish(&mut self) -> Option<Value>;
}

/// The cycle's executor: host children, and the isolated lane it prepares on
/// first use and owns until the run ends.
struct NativeGateExecutor<'r> {
    source_generation: &'r str,
    execution_dir: &'r Path,
    isolated_lane: Option<kagiroi_task_runtime::isolated::GateLane>,
    reuse: Option<&'r mut reuse_execution::ReuseExecution>,
    /// #239 P4: the plan's base and isolated gates, for the gate target seed
    /// of an opted-in lane (decided before the first of them runs).
    base: Option<&'r str>,
    planned_isolated: Vec<Vec<String>>,
}

impl GateExecutor for NativeGateExecutor<'_> {
    fn execute(&mut self, dispatch: &GateDispatch<'_>, launch: &GateLaunch) -> GateExecutionResult {
        let planned = dispatch.planned;
        match launch {
            GateLaunch::Host => GateExecutionResult::Ran {
                output: run_gate_command_bounded(
                    planned.command,
                    self.source_generation,
                    &dispatch.execution_nonce,
                    planned.deadline,
                ),
                isolated_tree_kept: true,
            },
            GateLaunch::Isolated(cargo_args) => {
                let active_reuse = if planned.gate_id == autogenesis_core::gate_reuse::POWER_GATE_ID
                {
                    self.reuse.as_deref_mut()
                } else {
                    None
                };
                match run_isolated_gate(
                    &mut self.isolated_lane,
                    cargo_args,
                    planned.deadline,
                    self.execution_dir,
                    active_reuse,
                    planned.gate_id,
                    self.base,
                    &self.planned_isolated,
                ) {
                    Ok(kagiroi_task_runtime::isolated::GateRunResult::Fresh(run)) => {
                        GateExecutionResult::Ran {
                            isolated_tree_kept: run.tree_kept,
                            output: Ok(isolated_gate_output(run)),
                        }
                    }
                    Ok(kagiroi_task_runtime::isolated::GateRunResult::Reused(observation)) => {
                        GateExecutionResult::Reused(observation)
                    }
                    Err(error) => GateExecutionResult::Ran {
                        output: Err(error),
                        isolated_tree_kept: true,
                    },
                }
            }
        }
    }

    /// #195: the isolated lane removes its own directory (its copy, target,
    /// cargo home) instead of leaving it to the Task lane's retirement, in
    /// this step's time. What it removed, how long it took, or why it did not
    /// (a gate end not confirmed, a seed claim held, ...) is in its record;
    /// the verdicts do not depend on it.
    fn finish(&mut self) -> Option<Value> {
        self.isolated_lane
            .take()
            .map(kagiroi_task_runtime::isolated::GateLane::remove_copy)
    }
}

fn run_invalidated_gate_commands_with_policy(
    report: &Value,
    artifact_dir: &Path,
    source_generation: &str,
    isolated: Option<CandidateExecution>,
    reuse: Option<&mut reuse_execution::ReuseExecution>,
    policy: GateExecutionPolicy,
    pass_ledger: Option<&mut pass_ledger::PassLedger>,
) -> Result<GateRunSummary> {
    let execution_dir = artifact_dir.join("gate-executions");
    fs::create_dir_all(&execution_dir)
        .with_context(|| format!("create {}", execution_dir.display()))?;
    // #239 P4: the plan's isolated gates, for the gate target seed of an
    // opted-in lane (decided before the first of them runs).
    let planned_isolated = report
        .get("gates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|gate| gate.get("invalidated").and_then(Value::as_bool) == Some(true))
        .filter_map(|gate| gate.get("command").and_then(Value::as_str))
        .filter_map(autogenesis_core::gate_executor::cargo_gate_args)
        .collect::<Vec<_>>();
    let mut executor = NativeGateExecutor {
        source_generation,
        execution_dir: &execution_dir,
        isolated_lane: None,
        reuse,
        base: report.get("base").and_then(Value::as_str),
        planned_isolated,
    };
    run_gate_schedule_and_finish(
        report,
        &execution_dir,
        source_generation,
        isolated,
        policy,
        &mut executor,
        pass_ledger,
    )
}

/// Runs the schedule, then always lets the executor release what it holds
/// and writes that record, also when the run failed part way (#312 review
/// P2-2: the old loop's early returns skipped the isolated lane's removal and
/// its record). The run's own error stays the error returned: a record that
/// cannot be written then is reported on stderr instead of replacing it. A
/// successful run whose record cannot be written fails, as before.
fn run_gate_schedule_and_finish(
    report: &Value,
    execution_dir: &Path,
    source_generation: &str,
    isolated: Option<CandidateExecution>,
    policy: GateExecutionPolicy,
    executor: &mut dyn GateExecutor,
    pass_ledger: Option<&mut pass_ledger::PassLedger>,
) -> Result<GateRunSummary> {
    let run = run_gate_schedule(
        report,
        execution_dir,
        source_generation,
        isolated,
        policy,
        executor,
        pass_ledger,
    );
    let record_path = execution_dir.join("isolated-candidate-lane.json");
    let written = executor
        .finish()
        .map(|record| write_json(&record_path, &record));
    match (run, written) {
        (Ok(summary), None | Some(Ok(()))) => Ok(summary),
        (Ok(_), Some(Err(error))) => Err(error),
        (Err(error), written) => {
            if let Some(Err(record_error)) = written {
                eprintln!(
                    "isolated_lane_record_unwritten={}",
                    json!({
                        "path": path_str(&record_path),
                        "error": format!("{record_error:#}"),
                        "run_error": format!("{error:#}"),
                        "role": "diagnostic_fallback",
                        "acceptance_eligible": false,
                        "release_proof": false,
                    })
                );
            }
            Err(error)
        }
    }
}

/// What every gate of one run shares.
struct GateRunContext<'c> {
    execution_dir: &'c Path,
    source_generation: &'c str,
    plan_input_digest: &'c str,
    policy: GateExecutionPolicy,
}

/// Runs a plan's invalidated gates step by step of `gate_execution_schedule`
/// (#239 P10 a2). Each gate is decided (not run, or dispatched), prepared,
/// executed by `executor` and finalized (receipt, measurement, whether the
/// run goes on); everything but the execution happens on this thread. With
/// one gate at a time every gate is a barrier in plan order: the existing
/// serial runner. Before it returns, the run checks the outcomes it recorded
/// (measurements and not-run records): the plan's first gates, each once, in
/// plan order, and for a collecting run every gate.
fn run_gate_schedule(
    report: &Value,
    execution_dir: &Path,
    source_generation: &str,
    isolated: Option<CandidateExecution>,
    policy: GateExecutionPolicy,
    executor: &mut dyn GateExecutor,
    mut pass_ledger: Option<&mut pass_ledger::PassLedger>,
) -> Result<GateRunSummary> {
    let plan_input_digest = report
        .get("plan_input_digest")
        .and_then(Value::as_str)
        .context("gate plan input digest missing")?;
    let planned = report
        .get("gates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|gate| gate.get("invalidated").and_then(Value::as_bool) == Some(true))
        .map(PlannedGate::from_value)
        .collect::<Result<Vec<_>>>()?;
    let planned_ids = planned.iter().map(|gate| gate.gate_id).collect::<Vec<_>>();
    // Outcomes are placed by gate id: a plan whose ids repeat cannot be run.
    gate_outcomes_in_plan_order(&planned_ids, [], false)
        .map_err(|reason| anyhow::anyhow!("{reason}: invalidated gate ids are not unique"))?;
    let schedule = gate_execution_schedule(planned.len(), NonZeroUsize::MIN)
        .map_err(|reason| anyhow::anyhow!(reason))?;
    // #239 a: after a failure, another gate starts only while the remaining
    // budget (the sum of the planned gates' own deadlines) allows it. This is
    // not a wall-time bound; the outer supervisor keeps the Task deadline.
    let run_started = Instant::now();
    let run_budget_ms = planned
        .iter()
        .map(|gate| gate.deadline.as_millis() as u64)
        .fold(0u64, u64::saturating_add);
    let budget = || RunBudget {
        total_ms: run_budget_ms,
        elapsed_ms: run_started.elapsed().as_millis() as u64,
    };
    let context = GateRunContext {
        execution_dir,
        source_generation,
        plan_input_digest,
        policy,
    };
    let mut state = GateRunState::default();
    for step in schedule {
        let GateScheduleStep::Barrier(index) = step;
        let planned_gate = planned
            .get(index)
            .context("gate schedule position outside the plan")?;
        if !state.admit(planned_gate, budget())? {
            continue;
        }
        // Where the run is, for whoever watches it: one line when a gate
        // starts and one with its result. Diagnostic only; the receipts and
        // the timing report stay the record.
        let progress = |phase: &str, measurement: Option<&Value>| {
            eprintln!(
                "{}",
                gate_progress_line(index + 1, planned.len(), phase, planned_gate, measurement)
            );
        };
        // Only an admitted gate may consume a prior pass. try_reuse durably
        // revokes a stale entry before fresh execution can start.
        if let Some(ledger) = pass_ledger.as_deref_mut()
            && let Some(measurement) = ledger.try_reuse(
                planned_gate.gate,
                planned_gate.deadline.as_millis() as u64,
                execution_dir,
                host_monotonic_ms(),
                Instant::now(),
            )?
        {
            state.record_measurement(planned_gate, measurement)?;
            progress("reused", state.measurements.last());
            continue;
        }
        progress("start", None);
        let dispatch = prepare_gate_dispatch(planned_gate, &context, isolated)?;
        let started_at_monotonic_ms = host_monotonic_ms();
        let started = Instant::now();
        let result = dispatch
            .launch
            .as_ref()
            .map(|launch| executor.execute(&dispatch, launch));
        state.finalize(
            &context,
            &dispatch,
            result,
            started_at_monotonic_ms,
            started,
            &budget,
            pass_ledger.as_deref_mut(),
        )?;
        progress("done", state.measurements.last());
        if state.halted {
            break;
        }
    }
    gate_outcomes_in_plan_order(
        &planned_ids,
        state.recorded_outcome_ids()?,
        policy == GateExecutionPolicy::CollectIndependentFailures,
    )
    .map_err(|reason| anyhow::anyhow!("{reason}: recorded gate outcomes do not match the plan"))?;
    Ok(GateRunSummary {
        measurements: state.measurements,
        stopped: state.stopped,
        not_run: state.not_run,
    })
}

/// One line of a run's progress: the gate's position in the plan, what
/// happened and, once it has a measurement, its result and time.
fn gate_progress_line(
    position: usize,
    total: usize,
    phase: &str,
    planned: &PlannedGate<'_>,
    measurement: Option<&Value>,
) -> String {
    let result = measurement
        .filter(|measurement| {
            measurement.get("gate_id").and_then(Value::as_str) == Some(planned.gate_id)
        })
        .map(|measurement| {
            let passed = measurement.get("status_success").and_then(Value::as_bool) == Some(true);
            let seconds = measurement
                .get("elapsed_ms")
                .and_then(Value::as_u64)
                .unwrap_or(0) as f64
                / 1000.0;
            format!(" {} {seconds:.1}s", if passed { "ok" } else { "FAILED" })
        })
        .unwrap_or_default();
    format!(
        "gate {position}/{total} {phase}{result}: {}: {}",
        planned.gate_id, planned.command
    )
}

/// The run identity, the typed expectation and where the child runs, fixed
/// before the gate starts. With isolated candidate execution a gate runs
/// only in the isolated lane or not at all (blocked as not isolatable):
/// never on the host.
fn prepare_gate_dispatch<'a>(
    planned: &'a PlannedGate<'a>,
    context: &GateRunContext<'_>,
    isolated: Option<CandidateExecution>,
) -> Result<GateDispatch<'a>> {
    let PlannedGate {
        gate,
        gate_id,
        command,
        completion_contract,
        ..
    } = *planned;
    let producer_run_id = format!(
        "gate-plan-execution-{gate_id}-{}-{}",
        std::process::id(),
        now_ms()
    );
    let execution_nonce = format!(
        "sha256:{}",
        sha256_text(&format!(
            "{producer_run_id}:{}:{}:{command}",
            context.plan_input_digest, context.source_generation
        ))
    );
    let preexisting_artifact_digest = match gate
        .pointer("/expected_artifact/path")
        .and_then(Value::as_str)
        .map(Path::new)
    {
        Some(path) => sha256_file(path)
            .ok()
            .map(|digest| format!("sha256:{digest}")),
        None => None,
    };
    let expectation_complete = completion_contract != "typed_artifact"
        || (gate
            .pointer("/expected_artifact/path")
            .and_then(Value::as_str)
            .is_some()
            && gate
                .pointer("/expected_artifact/schema")
                .and_then(Value::as_str)
                .is_some());
    let (launch, candidate_execution) = match isolated {
        None => (expectation_complete.then_some(GateLaunch::Host), None),
        Some(CandidateExecution::SeatbeltCargo) => {
            match autogenesis_core::gate_executor::seatbelt_cargo_args(command) {
                Some(cargo_args) if expectation_complete => (
                    Some(GateLaunch::Isolated(cargo_args)),
                    Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO),
                ),
                Some(_) => (None, None),
                None => (None, Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE)),
            }
        }
    };
    Ok(GateDispatch {
        planned,
        producer_run_id,
        execution_nonce,
        preexisting_artifact_digest,
        launch,
        candidate_execution,
    })
}

/// One stored outcome of a run: an index into its measurements or its
/// not-run records.
#[derive(Clone, Copy, Debug)]
enum RecordedOutcome {
    Measurement(usize),
    NotRun(usize),
}

/// The runner's records of one run, kept on its own thread.
#[derive(Default)]
struct GateRunState {
    measurements: Vec<Value>,
    not_run: Vec<Value>,
    stopped: Option<Value>,
    collected_failure_ids: Vec<String>,
    /// Where each recorded outcome is stored, in recording order. It holds
    /// no gate id: the ids checked against the plan are read from the stored
    /// records themselves (#312 review P2-1).
    outcome_order: Vec<RecordedOutcome>,
    /// The stop-after-first-failure policy ended the run at a failed gate.
    halted: bool,
}

impl GateRunState {
    /// Stores a measurement. The record must name the gate it is stored for
    /// in its own `gate_id` (a reuse measurement names the power gate):
    /// anything else fails the run before another gate is dispatched.
    fn record_measurement(&mut self, planned: &PlannedGate<'_>, measurement: Value) -> Result<()> {
        check_outcome_record(&measurement, planned.gate_id).map_err(|reason| {
            anyhow::anyhow!(
                "{reason}: measurement recorded for gate {}",
                planned.gate_id
            )
        })?;
        self.outcome_order
            .push(RecordedOutcome::Measurement(self.measurements.len()));
        self.measurements.push(measurement);
        Ok(())
    }

    fn record_not_run(&mut self, planned: &PlannedGate<'_>, value: Value) -> Result<()> {
        check_outcome_record(&value, planned.gate_id).map_err(|reason| {
            anyhow::anyhow!("{reason}: not-run record for gate {}", planned.gate_id)
        })?;
        self.outcome_order
            .push(RecordedOutcome::NotRun(self.not_run.len()));
        self.not_run.push(value);
        Ok(())
    }

    /// The gate ids of the stored outcomes in recording order, read from the
    /// stored records. A record without a readable id fails, and so does an
    /// order that does not name every stored record exactly once.
    fn recorded_outcome_ids(&self) -> Result<Vec<&str>> {
        ensure!(
            self.outcome_order.len() == self.measurements.len() + self.not_run.len(),
            "GATE_RESULT_RECORD_ORDER_INCOMPLETE"
        );
        let mut seen = (0usize, 0usize);
        self.outcome_order
            .iter()
            .map(|outcome| {
                let record = match *outcome {
                    RecordedOutcome::Measurement(index) => {
                        ensure!(index == seen.0, "GATE_RESULT_RECORD_ORDER_INCOMPLETE");
                        seen.0 += 1;
                        &self.measurements[index]
                    }
                    RecordedOutcome::NotRun(index) => {
                        ensure!(index == seen.1, "GATE_RESULT_RECORD_ORDER_INCOMPLETE");
                        seen.1 += 1;
                        &self.not_run[index]
                    }
                };
                outcome_record_gate_id(record).map_err(|reason| anyhow::anyhow!(reason))
            })
            .collect()
    }

    /// Whether the gate is dispatched. A gate after a recorded stop, or one
    /// a collected failure keeps from running, gets its not-run record here
    /// and never starts.
    fn admit(&mut self, planned: &PlannedGate<'_>, budget: RunBudget) -> Result<bool> {
        let gate_id = planned.gate_id;
        if let Some(stop) = &self.stopped {
            let cause_gate_id = stop["gate_id"].as_str().unwrap_or_default();
            let cause = stop["stop"].as_str().unwrap_or_default();
            let value = not_run_gate_value(gate_id, "stopped", cause_gate_id, cause);
            self.record_not_run(planned, value)?;
            return Ok(false);
        }
        if self.collected_failure_ids.is_empty() {
            return Ok(true);
        }
        let next =
            next_gate_after_failure(planned.command, budget, planned.deadline.as_millis() as u64);
        match next {
            NextGate::Run => Ok(true),
            NextGate::Stop(code) => {
                // The gate itself never starts: no receipt is written.
                self.stopped = Some(json!({
                    "gate_id": gate_id, "stop": code, "gate_executed": false,
                    "blocking_reason": null, "evidence_blocking_reason": null,
                    "child_outcome": null,
                    "collected_failure_gate_ids": &self.collected_failure_ids,
                }));
                let value = not_run_gate_value(gate_id, "stopped", gate_id, code);
                self.record_not_run(planned, value)?;
                Ok(false)
            }
        }
    }

    /// Records what the executed (or not started) gate did: its streams and
    /// typed artifact, its verdict and receipt, its measurement, and whether
    /// the run goes on.
    fn finalize(
        &mut self,
        context: &GateRunContext<'_>,
        dispatch: &GateDispatch<'_>,
        result: Option<GateExecutionResult>,
        started_at_monotonic_ms: Option<u64>,
        started: Instant,
        budget: &dyn Fn() -> RunBudget,
        pass_ledger: Option<&mut pass_ledger::PassLedger>,
    ) -> Result<()> {
        let planned = dispatch.planned;
        let PlannedGate {
            gate,
            gate_id,
            command,
            completion_contract,
            deadline: gate_deadline,
        } = *planned;
        let GateRunContext {
            execution_dir,
            source_generation,
            plan_input_digest,
            policy,
        } = *context;
        let producer_run_id = dispatch.producer_run_id.as_str();
        let execution_nonce = dispatch.execution_nonce.as_str();
        let candidate_execution = dispatch.candidate_execution;
        let (mut output, isolated_tree_kept) = match result {
            Some(GateExecutionResult::Reused(observation)) => {
                let measurement = reuse_execution::measurement(
                    gate_id,
                    observation,
                    gate,
                    execution_dir,
                    started_at_monotonic_ms,
                    started.elapsed().as_millis() as u64,
                    gate_deadline,
                )?;
                self.record_measurement(planned, measurement)?;
                return Ok(());
            }
            Some(GateExecutionResult::Ran {
                output,
                isolated_tree_kept,
            }) => (Some(output), isolated_tree_kept),
            None => (None, true),
        };
        let managed = output
            .as_mut()
            .and_then(|result| result.as_mut().ok())
            .and_then(|output| output.managed.take());
        let managed_interrupted = managed
            .as_ref()
            .is_some_and(|run| run.interrupted_by.is_some());
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let (
            process_executed,
            process_success,
            process_code,
            stdout,
            stderr,
            launch_error,
            deadline_exceeded,
            cleanup_complete,
            process_group_survived_leader_exit,
            process_group_quiescent,
            output_limit_exceeded,
            child_outcome,
        ) = match output {
            Some(Ok(output)) => (
                managed.as_ref().is_none_or(|run| run.child_started),
                output
                    .status
                    .as_ref()
                    .is_some_and(|status| status.success())
                    && !managed_interrupted,
                output.status.as_ref().and_then(|status| status.code()),
                output.stdout,
                output.stderr,
                None,
                output.deadline_exceeded,
                output.cleanup_complete,
                output.process_group_survived_leader_exit,
                output.process_group_quiescent,
                output.output_limit_exceeded,
                output.child_outcome,
            ),
            // An error may have occurred after spawn. Without the original
            // supervision result it cannot attest that cleanup completed.
            Some(Err(err)) => {
                let detail = format!("{err:#}");
                // The one refusal that comes before anything is created.
                let no_child = err.downcast_ref::<ParentAdmissionRefused>().is_some();
                eprintln!(
                    "gate_execution_error={}",
                    json!({
                        "schema":"kagiroi.autogenesis.gate_execution_error.v1",
                        "gate_id":gate_id,"source_generation":source_generation,"execution_nonce":execution_nonce,
                        "original_error":detail.chars().take(8192).collect::<String>(),
                        "end_observation":if no_child {"no_child_started"} else {"unavailable_in_error_return"},
                        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
                    })
                );
                (
                    false,
                    false,
                    None,
                    Vec::new(),
                    Vec::new(),
                    Some(detail),
                    false,
                    no_child,
                    false,
                    no_child,
                    false,
                    None,
                )
            }
            None => (
                false,
                false,
                None,
                Vec::new(),
                Vec::new(),
                None,
                false,
                true,
                false,
                true,
                false,
                None,
            ),
        };
        if gate_id == autogenesis_core::gate_reuse::POWER_GATE_ID {
            // The original successful process streams are part of the signed
            // cycle snapshot. Retain exact bytes for later strict libtest
            // revalidation; failure streams are kept as failures as well.
            write_binary_artifact(
                &execution_dir.join(format!("{gate_id}.stdout.bin")),
                &stdout,
            )?;
            write_binary_artifact(
                &execution_dir.join(format!("{gate_id}.stderr.bin")),
                &stderr,
            )?;
        }
        if is_cargo_test_command(command) {
            let test_artifact_path = gate
                .pointer("/expected_artifact/path")
                .and_then(Value::as_str)
                .context("cargo test gate expected artifact path missing")?;
            let test_artifact_path = Path::new(test_artifact_path);
            if let Some(parent) = test_artifact_path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("create {}", parent.display()))?;
            }
            write_host_test_gate_artifact(
                test_artifact_path,
                gate_id,
                command,
                gate.get("covered_tests"),
                producer_run_id,
                execution_nonce,
                source_generation,
                process_executed,
                process_success,
                process_code,
                deadline_exceeded,
                cleanup_complete,
                process_group_survived_leader_exit,
                process_group_quiescent,
                &stdout,
                &stderr,
            )?;
            if process_executed {
                // #239: which tests ran, as a supplementary record beside the
                // gate artifact. It never feeds the verdict above or below.
                write_host_test_names_record(
                    test_artifact_path,
                    gate_id,
                    producer_run_id,
                    source_generation,
                    &stdout,
                );
            }
        }
        let observed_generation =
            workspace_generation().unwrap_or_else(|_| "source_generation_unavailable".to_string());
        let verdict = child_execution_verdict_value(ChildExecutionInput {
            gate,
            plan_input_digest,
            producer_run_id,
            execution_nonce,
            preexisting_artifact_digest: dispatch.preexisting_artifact_digest.as_deref(),
            expected_source_generation: source_generation,
            observed_source_generation: &observed_generation,
            process_executed,
            process_success,
            process_code,
            deadline_exceeded,
            output_limit_exceeded,
            cleanup_complete,
            process_group_survived_leader_exit,
            process_group_quiescent,
            stdout: &stdout,
            stderr: &stderr,
            launch_error: launch_error.as_deref(),
            candidate_execution,
            isolated_tree_kept,
        });
        validate_child_execution_verdict_v1(&verdict)
            .with_context(|| format!("validate child execution verdict for {gate_id}"))?;
        let receipt_path = execution_dir.join(format!("{gate_id}.json"));
        write_json(&receipt_path, &verdict)?;
        if let Some(diagnostic) = failed_gate_output_diagnostic(&verdict, &stdout, &stderr) {
            // Diagnostic only: the structured verdict above remains authoritative.
            // JSON escaping prevents child control bytes from becoming terminal commands.
            eprintln!("failed_gate_output={diagnostic}");
        }
        let terminal_at_monotonic_ms = host_monotonic_ms();
        let execution_receipt = file_digest_evidence(&receipt_path);
        let mut measurement = json!({
            "gate_id": gate_id,
            "command": command,
            "failure_bucket": gate.get("failure_bucket").cloned().unwrap_or(Value::Null),
            "impacted_semantic_feedback_eligible": gate
                .get("impacted_semantic_feedback_eligible")
                .cloned()
                .unwrap_or(json!(false)),
            "elapsed_ms": elapsed_ms,
            "started_at_monotonic_ms": started_at_monotonic_ms,
            "terminal_at_monotonic_ms": terminal_at_monotonic_ms,
            "deadline_ms": gate_deadline.as_millis() as u64,
            "deadline_exceeded": deadline_exceeded,
            "timeout_cleanup_complete": cleanup_complete,
            "process_group_survived_leader_exit": process_group_survived_leader_exit,
            "process_group_quiescent": process_group_quiescent,
            "status_success": verdict.get("acceptance_eligible").and_then(Value::as_bool) == Some(true),
            "process_executed": process_executed,
            "process_status_success": process_success,
            "status_code": process_code,
            "execution_receipt": execution_receipt,
            "release_proof": false,
            "acceptance_eligible": verdict.get("acceptance_eligible").and_then(Value::as_bool) == Some(true),
            "blocking_reason": verdict.get("blocking_reason").cloned().unwrap_or(json!("CHILD_EXECUTION_VERDICT_INVALID")),
        });
        if let Some(managed) = managed {
            measurement["managed_supervision"] = serde_json::to_value(managed)?;
        }
        let observed_child_outcome = child_outcome.clone();
        measurement["child_outcome"] = json!(child_outcome);
        if let Some(ledger) = pass_ledger {
            ledger.after_execution(gate, &mut measurement, &receipt_path, elapsed_ms);
        }
        let failed = measurement
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            != Some(true);
        self.record_measurement(planned, measurement)?;
        // Preserve the failed receipt and every remaining requirement. Running
        // an expensive later gate cannot make this source iteration acceptable.
        if failed && policy == GateExecutionPolicy::StopAfterFirstFailure {
            self.halted = true;
            return Ok(());
        }
        // A gate the isolated lane cannot run started nothing, so it tells
        // nothing about the gates after it: they run, and it stays unmet.
        let left = failed
            && candidate_execution == Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE)
            && observed_generation == source_generation
            && self.measurements.last().is_some_and(left_outside_isolation);
        if failed && !left {
            // #239 a: the canonical cycle decides from what was observed,
            // before the verdict's single reason, whether the next
            // independent gate may still run.
            let facts = GateExecutionFacts {
                command,
                completion_contract,
                expected_artifact_schema: gate
                    .pointer("/expected_artifact/schema")
                    .and_then(Value::as_str),
                isolated: candidate_execution == Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO),
                source_generation_kept: observed_generation == source_generation,
                isolated_tree_kept,
                process_executed,
                process_code,
                launch_failed: launch_error.is_some(),
                deadline_exceeded,
                cleanup_complete,
                process_group_survived_leader_exit,
                process_group_quiescent,
                output_limit_exceeded,
                child_outcome: observed_child_outcome.as_deref(),
            };
            let validated = ValidatedChildVerdict::from_value(&verdict);
            let continuation = match &validated {
                Some(validated) => decide_after_gate(policy, &facts, validated, budget()),
                None => GateContinuation::Stop("GATE_STOP_OBSERVATION_INCONSISTENT"),
            };
            let continuation = match continuation {
                GateContinuation::ContinueAfterFailure if managed_interrupted => {
                    GateContinuation::Stop("GATE_STOP_CANCELLED")
                }
                other => other,
            };
            self.collected_failure_ids.push(gate_id.to_string());
            match continuation {
                GateContinuation::ContinueAfterFailure => {}
                GateContinuation::Passed => {
                    // A failed measurement with a passing verdict is contradictory.
                    self.stopped = Some(json!({
                        "gate_id": gate_id, "stop": "GATE_STOP_OBSERVATION_INCONSISTENT",
                        "gate_executed": process_executed,
                        "blocking_reason": verdict.get("blocking_reason"),
                        "evidence_blocking_reason": null,
                        "child_outcome": observed_child_outcome,
                        "collected_failure_gate_ids": &self.collected_failure_ids,
                    }));
                }
                GateContinuation::Stop(code) => {
                    self.stopped = Some(json!({
                        "gate_id": gate_id, "stop": code,
                        "gate_executed": process_executed,
                        "blocking_reason": verdict.get("blocking_reason"),
                        "evidence_blocking_reason": validated
                            .as_ref()
                            .and_then(|validated| validated.evidence_blocking_reason),
                        "child_outcome": observed_child_outcome,
                        "collected_failure_gate_ids": &self.collected_failure_ids,
                    }));
                }
            }
        }
        Ok(())
    }
}

fn failed_gate_output_diagnostic(verdict: &Value, stdout: &[u8], stderr: &[u8]) -> Option<Value> {
    if verdict.get("blocked").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let stream = |bytes: &[u8]| {
        let start = bytes.len().saturating_sub(FAILED_GATE_OUTPUT_TAIL_BYTES);
        json!({
            "observed_bytes": bytes.len(),
            "omitted_prefix_bytes": start,
            "tail": String::from_utf8_lossy(&bytes[start..]),
        })
    };
    // Capture libtest's failure identities before the byte tail drops the
    // per-test result lines. Do not forward panic messages to residents.
    let tests = libtest_report_value(stdout, 1);
    let failed_tests = tests["failure_index"]["records"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["test_name"].as_str())
        .take(32)
        .collect::<Vec<_>>();
    Some(json!({
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "gate_id": verdict.get("gate_id"),
        "producer_run_id": verdict.get("producer_run_id"),
        "blocking_reason": verdict.get("blocking_reason"),
        "failed_tests": failed_tests,
        "stdout": stream(stdout),
        "stderr": stream(stderr),
    }))
}

fn load_gate_child_artifact(path: &Path) -> Result<(Value, String)> {
    let digest = format!("sha256:{}", sha256_file(path)?);
    Ok((read_json(path)?, digest))
}

/// The child verdict of `autogenesis_core::gate_plan`, with the expected typed
/// artifact read from this checkout only when the verdict reaches that check.
fn child_execution_verdict_value(input: ChildExecutionInput<'_>) -> Value {
    autogenesis_core::gate_plan::child_execution_verdict_value(input, |path| {
        if !path.is_file() {
            return ChildArtifactObservation::Missing;
        }
        match load_gate_child_artifact(path) {
            Ok((value, digest)) => ChildArtifactObservation::Loaded { value, digest },
            Err(_) => ChildArtifactObservation::Unreadable,
        }
    })
}

#[cfg(test)]
fn gate_timing_report_value(
    plan: &Value,
    measurements: Vec<Value>,
    executed: bool,
    blocking_reason: &str,
) -> Value {
    gate_timing_report_value_with_policy(
        plan,
        measurements,
        executed,
        blocking_reason,
        GateExecutionPolicy::StopAfterFirstFailure,
    )
}

fn gate_timing_report_value_with_policy(
    plan: &Value,
    measurements: Vec<Value>,
    executed: bool,
    blocking_reason: &str,
    policy: GateExecutionPolicy,
) -> Value {
    let deferred_gate_ids = plan
        .get("gates")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|gate| gate.get("invalidated").and_then(Value::as_bool) == Some(true))
        .filter_map(|gate| gate.get("gate_id").and_then(Value::as_str))
        .filter(|gate_id| {
            !measurements.iter().any(|measurement| {
                measurement.get("gate_id").and_then(Value::as_str) == Some(*gate_id)
            })
        })
        .collect::<Vec<_>>();
    let measured_total_ms = measurements
        .iter()
        .filter_map(|value| value.get("elapsed_ms").and_then(Value::as_u64))
        .sum::<u64>();
    json!({
        "schema": GATE_TIMING_SCHEMA,
        "plan_digest": sha256_json(plan),
        "executed": executed,
        "execution_policy": policy.as_str(),
        "deferred_gate_ids": deferred_gate_ids,
        "measurements": measurements,
        "measured_total_ms": measured_total_ms,
        "release_proof": false,
        "role": if blocking_reason == "not_applicable" { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "acceptance_eligible": blocking_reason == "not_applicable",
        "blocking_reason": blocking_reason,
    })
}

#[cfg(test)]
#[path = "gate_plan_tests.rs"]
mod tests;
