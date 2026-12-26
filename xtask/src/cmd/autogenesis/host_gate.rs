use super::development_cycle::workspace_generation;
use super::{
    DIAGNOSTIC_ROLE, file_digest_evidence, now_ms, path_str, sha256_json, sha256_text, write_json,
};
use anyhow::{Context, Result, bail};
use autogenesis_core::gate_plan::{HOST_GATE_SCHEMA, host_gate_artifact_filename, validator_name};
use autogenesis_core::orchestration_suites;
use autogenesis_core::schema::{EVIDENCE_VERDICT_V1_SCHEMA, validate_evidence_verdict_v1};
use serde_json::{Value, json};
use std::env;
use std::path::Path;

const HOST_GATE_ROLE: &str = "structured_verification_receipt";
/// Startup files, compiler wrappers and toolchain selectors a regression
/// child must not inherit. A compiler wrapper is the broker provider's alone
/// (#239 K2-1, `tools/kagiroi_broker/src/compiler_wrapper.rs`); this gate
/// applies none, so every wrapper variable is removed.
const BUILD_ORCHESTRATION_FORBIDDEN_AMBIENT_ENV_KEYS: &[&str] = &[
    "BASH_ENV",
    "ENV",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];
const BUILD_ORCHESTRATION_FORBIDDEN_AMBIENT_ENV_PREFIXES: &[&str] = &[
    "CARGO_ALIAS_",
    "BROKER_TEST_",
    "KAGIROI_BUILD_BROKER_TEST_",
    "KAGIROI_SINGLEFLIGHT_TEST_",
];

const GENERATED_DOC_OUTPUTS: &[&str] = &[
    crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH,
    crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH,
    crate::cmd::doc_governance::DEFAULT_INTERFACE_GOVERNANCE_MATRIX_PATH,
    crate::cmd::doc_governance::DEFAULT_RELEASE_030_ACCEPTANCE_MATRIX_PATH,
    crate::cmd::doc_governance::DEFAULT_RELEASE_040_ACCEPTANCE_MATRIX_PATH,
];

/// The Python process custodian was removed at the standard-entry switch
/// (plan §12.31); its gate id now runs the process birth identity the native
/// readers share (`scripts/kagiroi_process_identity.py`).
const PROCESS_IDENTITY_TEST: &str = "scripts/tests/kagiroi_process_identity_test.py";
const UNITTEST_RUNNER: &str = "scripts/kagiroi_host_gate_unittest.py";

pub(super) fn run_host_gate(gate_id: &str, artifact_dir: &Path, strict: bool) -> Result<()> {
    run_host_gate_with_probes(
        gate_id,
        artifact_dir,
        strict,
        || env::var("KAGIROI_SOURCE_GENERATION").ok(),
        workspace_generation,
        execute_host_gate,
    )
}

fn run_host_gate_with_probes<R, F, V>(
    gate_id: &str,
    artifact_dir: &Path,
    strict: bool,
    requested_generation_probe: R,
    mut generation_probe: F,
    mut validator: V,
) -> Result<()>
where
    R: FnOnce() -> Option<String>,
    F: FnMut() -> Result<String>,
    V: FnMut(&str, &Path, &mut Vec<Value>) -> Result<()>,
{
    // Diagnostic per-phase timing (#195), recorded in the receipt as
    // `timing`; no check or verdict depends on it.
    let gate_entry = std::time::Instant::now();
    let gate_entry_wall = std::time::SystemTime::now();
    let cpu_at_entry = crate::cmd::boundary_policy::run_timing::cpu_ms();
    let mut phases: Vec<Value> = Vec::new();
    let mut phase_start = gate_entry;
    let mut end_phase = |name: &str, phases: &mut Vec<Value>| {
        let now = std::time::Instant::now();
        phases.push(json!({
            "name": name,
            "start_ms": timing_ms(phase_start.duration_since(gate_entry)),
            "ms": timing_ms(now.duration_since(phase_start)),
        }));
        phase_start = now;
    };
    let artifact_path = artifact_dir.join(host_gate_artifact_filename(gate_id));
    let producer_run_id = format!("host-gate-{gate_id}-{}-{}", std::process::id(), now_ms());
    let requested_generation = requested_generation_probe();
    let pre_generation_result = generation_probe();
    let pre_generation = pre_generation_result.as_ref().ok().cloned();
    let source_generation =
        evidence_source_generation(requested_generation.as_deref(), pre_generation.as_deref());
    let requested_generation_valid = requested_generation
        .as_deref()
        .is_none_or(is_source_generation_digest);
    let source_generation_matches_before =
        pre_generation.as_deref() == Some(source_generation.as_str());
    let supported = is_supported_host_gate(gate_id);
    end_phase("setup_and_pre_source_generation_probe", &mut phases);

    let may_execute = supported
        && requested_generation_valid
        && pre_generation_result.is_ok()
        && source_generation_matches_before;
    let detailed = gate_id == "boundary-policy";
    if detailed {
        crate::cmd::boundary_policy::run_timing::begin();
    }
    let mut script_results = Vec::new();
    let validator_result = if may_execute {
        Some(validator(gate_id, artifact_dir, &mut script_results))
    } else {
        None
    };
    let validator_detail = if detailed {
        crate::cmd::boundary_policy::run_timing::take()
    } else {
        None
    };
    end_phase("validator", &mut phases);
    let validator_error = validator_result
        .as_ref()
        .and_then(|result| result.as_ref().err())
        .map(ToString::to_string);

    let outputs = if gate_id == "doc-index" {
        GENERATED_DOC_OUTPUTS
            .iter()
            .map(|path| file_digest_evidence(Path::new(path)))
            .collect::<Vec<_>>()
    } else if gate_id == "runtime-env-no-rebuild" {
        vec![file_digest_evidence(
            &artifact_dir.join("runtime-env-no-rebuild.json"),
        )]
    } else {
        Vec::new()
    };
    let missing_outputs = outputs
        .iter()
        .filter(|output| output.get("exists").and_then(Value::as_bool) != Some(true))
        .filter_map(|output| output.get("path").and_then(Value::as_str))
        .map(str::to_string)
        .collect::<Vec<_>>();
    end_phase("outputs", &mut phases);
    let post_generation_result = generation_probe();
    let post_generation = post_generation_result.as_ref().ok().cloned();
    end_phase("post_source_generation_probe", &mut phases);
    let source_generation_matches_after =
        post_generation.as_deref() == Some(source_generation.as_str());

    let mut blocking_reasons = Vec::new();
    if !supported {
        blocking_reasons.push("UNSUPPORTED_HOST_GATE");
    }
    if !requested_generation_valid {
        blocking_reasons.push("EXPECTED_SOURCE_GENERATION_INVALID");
    }
    if pre_generation_result.is_err() {
        blocking_reasons.push("SOURCE_GENERATION_UNAVAILABLE");
    } else if !source_generation_matches_before {
        blocking_reasons.push("STALE_SOURCE_GENERATION_BEFORE_EXECUTION");
    }
    if validator_error.is_some() {
        blocking_reasons.push("HOST_GATE_VALIDATOR_FAILED");
    }
    if gate_id == "doc-index" && !missing_outputs.is_empty() {
        blocking_reasons.push("DOC_INDEX_OUTPUT_MISSING");
    }
    if post_generation_result.is_err() {
        blocking_reasons.push("POST_SOURCE_GENERATION_UNAVAILABLE");
    } else if !source_generation_matches_after {
        blocking_reasons.push("STALE_SOURCE_GENERATION");
    }
    let blocking_reason = blocking_reasons
        .first()
        .copied()
        .unwrap_or("not_applicable");
    let accepted = blocking_reasons.is_empty()
        && validator_result
            .as_ref()
            .is_some_and(|result| result.is_ok());
    let mut receipt = json!({
        "schema": HOST_GATE_SCHEMA,
        "run_id": producer_run_id,
        "gate_id": gate_id,
        "validator": validator_name(gate_id),
        "artifact_path": path_str(&artifact_path),
        "requested_strict": strict,
        "requested_source_generation": requested_generation,
        "source_generation": source_generation,
        "pre_source_generation": pre_generation,
        "pre_source_generation_error": pre_generation_result.err().map(|error| error.to_string()),
        "post_source_generation": post_generation,
        "post_source_generation_error": post_generation_result.err().map(|error| error.to_string()),
        "source_generation_matches_before": source_generation_matches_before,
        "source_generation_matches_after": source_generation_matches_after,
        "validator_executed": validator_result.is_some(),
        "validator_error": validator_error,
        "outputs": outputs,
        "missing_outputs": missing_outputs,
        "blocking_reasons": blocking_reasons,
        "verdict": if accepted { "pass" } else { "blocked" },
        "status": if accepted { "done" } else { "awaiting_review" },
        "blocked": !accepted,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { HOST_GATE_ROLE } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    });
    end_phase("receipt_build", &mut phases);
    receipt["timing"] = json!({
    "schema": "kagiroi.autogenesis.host_gate_timing.v1",
    "role": "diagnostic_timing", "acceptance_eligible": false, "release_proof": false,
    "clock": "monotonic (std::time::Instant) from the host gate's entry; process.exec_to_gate_entry_ms is wall clock (the kernel's process start time)",
    "process": process_timing(gate_entry_wall),
    "phases": phases,
    "gate_ms": timing_ms(gate_entry.elapsed()),
    "gate_cpu_ms": timing_round(crate::cmd::boundary_policy::run_timing::cpu_ms() - cpu_at_entry),
    "not_covered": "the receipt's own serialization and write, and everything before this process's main (Cargo, exec)",
    "validator_detail": validator_detail,
    });
    let script_gate = matches!(
        gate_id,
        "build-orchestration" | "build-source-regular-development"
    ) || orchestration_suites::script(gate_id).is_some();
    if script_gate {
        receipt["script_results"] = json!(script_results);
    }
    let subject_digest = host_gate_subject_digest(&receipt);
    let execution_nonce = evidence_execution_nonce(&producer_run_id, &subject_digest);
    let evidence_verdict = evidence_verdict_value(
        &producer_run_id,
        &execution_nonce,
        &subject_digest,
        &source_generation,
        accepted,
        blocking_reason,
    );
    let typed_schema_validation = validate_evidence_verdict_v1(&evidence_verdict);
    let typed_schema_valid = typed_schema_validation.is_ok();
    let typed_failure_reason = typed_schema_validation.err().map(|error| error.to_string());
    receipt["evidence_verdict"] = evidence_verdict;
    receipt["typed_schema_valid"] = json!(typed_schema_valid);
    receipt["typed_failure_reason"] = typed_failure_reason.map_or(Value::Null, Value::String);
    if !typed_schema_valid {
        receipt["verdict"] = json!("blocked");
        receipt["status"] = json!("awaiting_review");
        receipt["blocked"] = json!(true);
        receipt["acceptance_eligible"] = json!(false);
        receipt["role"] = json!(DIAGNOSTIC_ROLE);
        receipt["blocking_reason"] = json!("HOST_GATE_EVIDENCE_SCHEMA_INVALID");
    }
    write_json(&artifact_path, &receipt)?;

    if (strict || script_gate) && (!accepted || !typed_schema_valid) {
        let reason = receipt
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("HOST_GATE_FAILED");
        bail!("host gate {gate_id} failed: {reason}");
    }
    Ok(())
}

fn execute_host_gate(
    gate_id: &str,
    artifact_dir: &Path,
    script_results: &mut Vec<Value>,
) -> Result<()> {
    if let Some((script, runner)) = orchestration_suites::suite(gate_id) {
        return run_orchestration_script(orchestration_command(script, runner), script_results);
    }
    match gate_id {
        "doc-index" => crate::cmd::doc_governance::docgen_doc_index(
            Path::new(crate::cmd::doc_governance::DEFAULT_DOC_INDEX_PATH),
            Path::new(crate::cmd::doc_governance::DEFAULT_TRACEABILITY_MATRIX_PATH),
        ),
        "doc-lint" => crate::cmd::doc_governance::check_doc_lint(),
        "kernel-source-inventory" => {
            crate::cmd::boundary_policy::check_kernel_source_inventory_development()
        }
        "boundary-policy" => crate::cmd::boundary_policy::run(),
        "boundary-wiring-development" => {
            crate::cmd::boundary_policy::check_boundary_wiring_development()
        }
        "mac-vz-containerization-controller-static" => {
            let status = vm_launcher_test_command()
                .status()
                .context("run the VM launcher's refusal test")?;
            if !status.success() {
                bail!("VM launcher refusal test failed: {status}");
            }
            Ok(())
        }
        "lean-diagnostic-admission" => {
            let status = lean_diagnostic_admission_command()
                .status()
                .context("run Lean diagnostic host admission corpus")?;
            if !status.success() {
                bail!("Lean diagnostic host admission corpus failed: {status}");
            }
            Ok(())
        }
        "build-process-custodian-protocol" => {
            let status = build_process_custodian_protocol_command()
                .status()
                .context("run the shared process birth identity corpus")?;
            if !status.success() {
                bail!("shared process birth identity corpus failed: {status}");
            }
            Ok(())
        }
        "parallel-workspace" => {
            let status = parallel_workspace_regression_command()
                .status()
                .context("run the parallel workspace regression corpus")?;
            if !status.success() {
                bail!("parallel workspace regression corpus failed: {status}");
            }
            Ok(())
        }
        "build-source-regular-development" => {
            let (script, runner) = orchestration_suites::BROKER_INSTALL;
            run_orchestration_script(orchestration_command(script, runner), script_results)
        }
        "input-proof-regression" => run_input_proof_regression_with(|mut command| {
            let status = command
                .status()
                .context("run isolated input proof regression corpus")?;
            if !status.success() {
                bail!("input proof regression corpus failed: {status}");
            }
            Ok(())
        }),
        "build-orchestration" => run_build_orchestration_regression_with(
            build_orchestration_regression_commands(),
            |command| run_orchestration_script(command, script_results),
        ),
        "runtime-env-no-rebuild" => run_runtime_env_no_rebuild_gate(artifact_dir),
        _ => bail!("unsupported host gate: {gate_id}"),
    }
}

fn is_supported_host_gate(gate_id: &str) -> bool {
    validator_name(gate_id).is_some()
}

/// What the launcher refuses. The launcher and the Swift package behind it are
/// exercised as a whole by the contained boundary check, which a merge runs
/// when either of them changed (`scripts/kagiroi_dev_cycle.py`).
fn vm_launcher_test_command() -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/python3");
    command.env("PATH", "/usr/bin:/bin");
    command.args([
        "-I",
        "-S",
        "-B",
        UNITTEST_RUNNER,
        "scripts/tests/kagiroi_vm_launcher_test.py",
    ]);
    sanitize_static_check_ambient_env(&mut command, env::vars_os().map(|(key, _value)| key));
    command
}

fn sanitize_static_check_ambient_env<I>(command: &mut std::process::Command, ambient_keys: I)
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    let ambient_keys = ambient_keys.into_iter().collect::<Vec<_>>();
    sanitize_build_orchestration_ambient_env(command, ambient_keys.iter().cloned());
    for key in ambient_keys {
        if crate::env::build_env::is_runtime_or_secret_build_env(&key.to_string_lossy()) {
            command.env_remove(key);
        }
    }
}

fn build_process_custodian_protocol_command() -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/python3");
    command.args(["-I", "-S", PROCESS_IDENTITY_TEST]);
    command
}

fn lean_diagnostic_admission_command() -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/python3");
    command.args(["-I", "-S", "scripts/tests/kagiroi_lean_diagnostic_test.py"]);
    command
}

fn parallel_workspace_regression_command() -> std::process::Command {
    let mut command = std::process::Command::new(if cfg!(target_os = "macos") {
        "/Library/Developer/CommandLineTools/usr/bin/python3"
    } else {
        "/usr/bin/python3"
    });
    command.args([
        "-I",
        "-S",
        "scripts/tests/kagiroi_parallel_workspace_test.py",
    ]);
    command
}

/// The Input build-provenance rejections run on the production broker
/// `Inputs::open` in the broker crate tests; this gate keeps the current
/// render verifier corpus only.
fn input_proof_regression_commands() -> [std::process::Command; 1] {
    ["scripts/tests/kagiroi_input_render_verifier_test.py"].map(|script| {
        let mut command = std::process::Command::new("/usr/bin/python3");
        command.args(["-I", "-S", "-B", script]);
        sanitize_build_orchestration_ambient_env(&mut command, env::vars_os().map(|(key, _)| key));
        command
    })
}

fn run_input_proof_regression_with<F>(mut run: F) -> Result<()>
where
    F: FnMut(std::process::Command) -> Result<()>,
{
    for command in input_proof_regression_commands() {
        run(command)?;
    }
    Ok(())
}

fn run_orchestration_script(
    mut command: std::process::Command,
    records: &mut Vec<Value>,
) -> Result<()> {
    let argv: Vec<_> = command
        .get_args()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let measured = argv.iter().any(|arg| arg == UNITTEST_RUNNER);
    let mut record = json!({"argv": argv, "program": command.get_program().to_string_lossy(),
        "kind": "suite"});
    let started = std::time::Instant::now();
    let result = (|| -> Result<()> {
        let status = if measured {
            command.stderr(std::process::Stdio::inherit());
            let output = command.output()?;
            record["exit_code"] = json!(output.status.code());
            record["cases"] = serde_json::from_slice(&output.stdout)
                .context("missing unittest execution report")?;
            output.status
        } else {
            command.status()?
        };
        record["exit_code"] = json!(status.code());
        if !status.success() {
            bail!("{}: {status}", argv.last().context("missing script")?);
        }
        Ok(())
    })();
    record["elapsed_ms"] = json!(started.elapsed().as_millis());
    record["error"] = json!(result.as_ref().err().map(ToString::to_string));
    records.push(record);
    result
}

fn orchestration_command(
    script: &str,
    runner: orchestration_suites::Runner,
) -> std::process::Command {
    use orchestration_suites::Runner::*;
    let mut command = std::process::Command::new(match runner {
        Python3 | Python3Unittest => "python3",
        System | SystemUnittest => "/usr/bin/python3",
    });
    command.args(["-I", "-S"]);
    if matches!(runner, SystemUnittest | Python3Unittest) {
        command.args(["-B", UNITTEST_RUNNER]);
    }
    command.arg(script);
    sanitized_orchestration_command(command)
}

fn build_orchestration_regression_commands() -> Vec<std::process::Command> {
    orchestration_suites::SUITES
        .iter()
        .map(|&(script, runner)| orchestration_command(script, runner))
        .collect()
}

fn sanitized_orchestration_command(mut command: std::process::Command) -> std::process::Command {
    sanitize_build_orchestration_ambient_env(&mut command, env::vars_os().map(|(key, _value)| key));
    command
}

/// Runs the commands in order and stops at the first failure, which fails
/// the gate.
fn run_build_orchestration_regression_with<F>(
    commands: Vec<std::process::Command>,
    mut run: F,
) -> Result<()>
where
    F: FnMut(std::process::Command) -> Result<()>,
{
    if commands.is_empty() {
        bail!("build orchestration selected no executable suites");
    }
    for command in commands {
        run(command)?;
    }
    Ok(())
}

fn sanitize_build_orchestration_ambient_env<I>(command: &mut std::process::Command, ambient_keys: I)
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    for key in BUILD_ORCHESTRATION_FORBIDDEN_AMBIENT_ENV_KEYS {
        command.env_remove(key);
    }
    for key in ambient_keys {
        let key_name = key.to_string_lossy();
        if BUILD_ORCHESTRATION_FORBIDDEN_AMBIENT_ENV_PREFIXES
            .iter()
            .any(|prefix| key_name.starts_with(prefix))
        {
            command.env_remove(key);
        }
    }
}

fn run_runtime_env_no_rebuild_gate(artifact_dir: &Path) -> Result<()> {
    const BASELINE_PORT: &str = "12001";
    const COMPARISON_PORT: &str = "12002";
    const BASELINE_SECRET_IDENTITY: &str =
        "hmac-sha256:1111111111111111111111111111111111111111111111111111111111111111";
    const COMPARISON_SECRET_IDENTITY: &str =
        "hmac-sha256:2222222222222222222222222222222222222222222222222222222222222222";
    let inputs_distinct =
        BASELINE_PORT != COMPARISON_PORT && BASELINE_SECRET_IDENTITY != COMPARISON_SECRET_IDENTITY;
    let baseline = std::process::Command::new("cargo")
        .args(["check", "--package", "diagnosticsos"])
        .env("KAGIROI_REMOTE_OPS_PORT", BASELINE_PORT)
        .env("KAGIROI_REMOTE_OPS_AUTHORITY_ID", BASELINE_SECRET_IDENTITY)
        .status()
        .context("run diagnosticsos baseline cargo check")?;
    if !baseline.success() {
        bail!("diagnosticsos baseline cargo check failed: {baseline}");
    }
    let changed = std::process::Command::new("cargo")
        .args(["check", "--package", "diagnosticsos", "-vv"])
        .env("KAGIROI_REMOTE_OPS_PORT", COMPARISON_PORT)
        .env(
            "KAGIROI_REMOTE_OPS_AUTHORITY_ID",
            COMPARISON_SECRET_IDENTITY,
        )
        .output()
        .context("run diagnosticsos cargo check with runtime-only inputs")?;
    let stderr = String::from_utf8_lossy(&changed.stderr);
    let rustc_invocations = stderr
        .lines()
        .filter(|line| line.contains("/rustc --crate-name") || line.contains(" Running `rustc"))
        .count() as u64;
    let compile_or_check_invocations = stderr
        .lines()
        .filter(|line| {
            (line.contains("Compiling ") || line.contains("Checking "))
                && line.contains("diagnosticsos")
        })
        .count() as u64;
    let diagnosticsos_fresh = stderr
        .lines()
        .any(|line| line.trim().starts_with("Fresh diagnosticsos "));
    let source_generation = workspace_generation()?;
    let toolchain = std::process::Command::new("rustc")
        .arg("-vV")
        .output()
        .context("query rustc identity for runtime no-rebuild gate")?;
    if !toolchain.status.success() {
        bail!("rustc -vV failed for runtime no-rebuild gate");
    }
    let accepted = inputs_distinct
        && changed.status.success()
        && diagnosticsos_fresh
        && rustc_invocations == 0
        && compile_or_check_invocations == 0;
    let artifact = json!({
        "schema": "kagiroi.development_cycle.runtime_env_no_rebuild.v1",
        "package": "diagnosticsos",
        "source_generation": source_generation,
        "toolchain_digest": format!("sha256:{}", sha256_text(&String::from_utf8_lossy(&toolchain.stdout))),
        "normalized_command": "cargo check --package diagnosticsos -vv",
        "runtime_inputs_changed": ["KAGIROI_REMOTE_OPS_PORT", "KAGIROI_REMOTE_OPS_AUTHORITY_ID"],
        "baseline_and_comparison_values_are_distinct": inputs_distinct,
        "inputs_distinct": inputs_distinct,
        "input_values_persisted": false,
        "runtime_values_persisted": false,
        "baseline_status_success": baseline.success(),
        "changed_status_success": changed.status.success(),
        "diagnosticsos_fresh": diagnosticsos_fresh,
        "diagnosticsos_rustc_invocations": rustc_invocations,
        "diagnosticsos_compile_or_check_invocations": compile_or_check_invocations,
        "release_proof": false,
        "acceptance_eligible": accepted,
        "role": if accepted { "development_verification_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "RUNTIME_ENV_TRIGGERED_REBUILD" },
    });
    write_json(&artifact_dir.join("runtime-env-no-rebuild.json"), &artifact)?;
    if accepted {
        Ok(())
    } else {
        bail!("runtime-only RemoteOps inputs triggered diagnosticsos rebuild")
    }
}

fn evidence_source_generation(requested: Option<&str>, current: Option<&str>) -> String {
    requested
        .filter(|value| is_source_generation_digest(value))
        .or_else(|| current.filter(|value| is_source_generation_digest(value)))
        .map(str::to_string)
        .unwrap_or_else(|| {
            format!(
                "sha256:{}",
                sha256_text("host_gate_source_generation_unavailable")
            )
        })
}

fn is_source_generation_digest(value: &str) -> bool {
    is_exact_sha256(value)
}

fn evidence_verdict_value(
    producer_run_id: &str,
    execution_nonce: &str,
    subject_digest: &str,
    source_generation: &str,
    accepted: bool,
    blocking_reason: &str,
) -> Value {
    json!({
        "schema": EVIDENCE_VERDICT_V1_SCHEMA,
        "producer_schema": HOST_GATE_SCHEMA,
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
        "role": if accepted { HOST_GATE_ROLE } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    })
}

fn timing_round(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

fn timing_ms(duration: std::time::Duration) -> f64 {
    timing_round(duration.as_secs_f64() * 1e3)
}

/// This process's start (#195 timing): from its exec (the kernel's start
/// time) to the host gate's entry, wall clock. `main` itself is not
/// instrumented (its pre-runtime code is a pinned boundary).
fn process_timing(gate_entry_wall: std::time::SystemTime) -> Value {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: an all-zero proc_bsdinfo is valid (plain integers); the
        // call writes at most its size.
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the buffer is a proc_bsdinfo of `size` bytes.
        let written = unsafe {
            libc::proc_pidinfo(
                std::process::id() as i32,
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        if written == size
            && let Ok(entry) = gate_entry_wall.duration_since(std::time::UNIX_EPOCH)
        {
            let started_ms = info.pbi_start_tvsec as f64 * 1e3 + info.pbi_start_tvusec as f64 / 1e3;
            return json!({"exec_to_gate_entry_ms": timing_round(entry.as_secs_f64() * 1e3 - started_ms)});
        }
    }
    let _ = gate_entry_wall;
    json!({"exec_to_gate_entry_ms": null})
}

fn host_gate_subject_digest(receipt: &Value) -> String {
    let mut subject = receipt.clone();
    if let Some(object) = subject.as_object_mut() {
        object.remove("evidence_verdict");
        object.remove("typed_schema_valid");
        object.remove("typed_failure_reason");
    }
    sha256_json(&subject)
}

fn evidence_execution_nonce(run_id: &str, subject_digest: &str) -> String {
    env::var("KAGIROI_EVIDENCE_NONCE")
        .ok()
        .filter(|value| is_exact_sha256(value))
        .unwrap_or_else(|| {
            format!(
                "sha256:{}",
                sha256_text(&format!(
                    "host-gate:{run_id}:{subject_digest}:{}:{}",
                    std::process::id(),
                    now_ms()
                ))
            )
        })
}

fn is_exact_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[cfg(test)]
#[path = "host_gate_tests.rs"]
mod tests;
