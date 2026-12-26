//! Same-lane reuse of a gate that already passed on the same source
//! generation (Issue #239). Pure contract: which gate kinds may be reused,
//! the key a pass is recorded under, and the checks a recorded pass must
//! meet before a later canonical cycle uses it instead of starting the gate.
//! No I/O, clock or process access; the gate runner observes those.
//!
//! A reused pass keeps the original receipt's verdict. It never promotes a
//! verdict or acceptance posture: the cycle stays the same diagnostic record
//! it is today. A record that cannot be checked is not a pass; the gate runs.
use crate::gate_plan::{host_gate_id_from_command, is_direct_cargo_invocation, sha256_json};
use crate::schema::{CHILD_EXECUTION_VERDICT_V1_SCHEMA, validate_child_execution_verdict_v1};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const KEY_SCHEMA: &str = "kagiroi.autogenesis.gate_pass_reuse_key.v1";
pub const LEDGER_ENTRY_SCHEMA: &str = "kagiroi.autogenesis.gate_pass_ledger_entry.v1";
pub const MEASUREMENT_RECORD_SCHEMA: &str = "kagiroi.autogenesis.gate_pass_reuse.v1";
pub const SUMMARY_SCHEMA: &str = "kagiroi.autogenesis.gate_pass_reuse_summary.v1";
/// A recorded pass older than this is not reused (unknown host drift).
pub const MAX_ENTRY_AGE_MS: u64 = 24 * 60 * 60 * 1000;
/// Upper bound of one ledger entry or stored evidence file read back.
pub const MAX_LEDGER_FILE_BYTES: u64 = 8 << 20;
/// The candidate execution of every reusable pass: the host-native gate of
/// a canonical cycle. Isolated (Task) cycles are outside this contract.
pub const HOST_NATIVE_EXECUTION: &str = "host_native";
pub const EXECUTION_CLASS: &str = "authority-free-local-diagnostic";

/// The host inputs audited for `cargo test --package kagiroi_task_runtime
/// --lib --tests` (see `AUDITED_REUSE_ALLOWLIST`), observed by the rules the
/// tests and the production code they call use to pick each tool: the
/// macOS build (the sealed `/usr/bin`, `/bin` and `/usr/sbin` tools the
/// tests start), the Apple toolchain resolved as the Cargo domain resolves
/// it, every installed Rust toolchain with the kind, owner, mode and content
/// of its `bin/cargo` and `bin/rustc` (the Task runtime's acceptance
/// conditions), the account Rustup proxy, the two Python interpreters the
/// runtime admits and the one it selects, the node and libnode of the
/// sidecar test, the effective git configuration, the OpenSSL configuration
/// and the environment values the broker's semantic environment digest does
/// not cover; since v3 also the compiler the gate resolves (with its
/// sysroot libraries), the Cargo configuration, the stable sysroot and the
/// SDK listing. Absence is an observation (keyed); an inspection that fails
/// leaves the set unobserved, and the gate runs. The full list, with the
/// inputs left out and why, is in `xtask/src/cmd/autogenesis/
/// gate_pass_host_inputs.rs` and workflow-gates.md.
pub const TASK_RUNTIME_HOST_INPUTS: &str =
    "kagiroi.autogenesis.gate_reuse_host_inputs.task_runtime.v3";

/// One gate whose inputs outside the tree were audited one by one and are
/// bound in its reuse key. Only these gates are reused by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuditedGate {
    /// The exact planned command.
    pub command: &'static str,
    /// The host input set observed and bound in the key.
    pub host_input_set: &'static str,
}

/// The explicit allowlist of reusable gates. A gate is added here only with
/// its own input audit (one gate per change); every other gate is excluded
/// as not audited and always runs.
pub const AUDITED_REUSE_ALLOWLIST: &[AuditedGate] = &[AuditedGate {
    command: "cargo test --package kagiroi_task_runtime --lib --tests",
    host_input_set: TASK_RUNTIME_HOST_INPUTS,
}];

pub fn audited_gate(gate: &Value) -> Option<&'static AuditedGate> {
    let command = gate.get("command").and_then(Value::as_str)?;
    AUDITED_REUSE_ALLOWLIST
        .iter()
        .find(|audited| audited.command == command)
}

/// Whether a planned gate's pass may be recorded and reused. `Ok` names the
/// reusable kind. A gate outside `AUDITED_REUSE_ALLOWLIST` is excluded as
/// not audited, whatever its kind; `gate_kind_assessment` keeps the known
/// external input of a kind as additional information.
pub fn gate_reuse_eligibility(gate: &Value) -> Result<&'static str, &'static str> {
    let kind = gate_kind_assessment(gate);
    match (audited_gate(gate), kind) {
        (Some(_), Ok(kind)) => Ok(kind),
        (Some(_), Err(reason)) => Err(reason),
        (None, _) => Err("GATE_REUSE_EXCLUDED_NOT_AUDITED"),
    }
}

/// Host gates whose result is a function of the tree alone (they read
/// tracked source files in-process and start no helper process).
pub const REUSABLE_HOST_GATES: &[&str] =
    &["kernel-source-inventory", "boundary-wiring-development"];

/// Why a host gate is not reusable, by gate id. Every registered host gate
/// that is not in `REUSABLE_HOST_GATES` has an entry; an unknown id is
/// excluded as unknown.
pub fn host_gate_exclusion(gate_id: &str) -> Option<&'static str> {
    Some(match gate_id {
        "boundary-policy" => "GATE_REUSE_EXCLUDED_EXTERNAL_CAPTURE_INPUT",
        "doc-index" => "GATE_REUSE_EXCLUDED_TREE_WRITING_GENERATOR",
        "doc-lint" => "GATE_REUSE_EXCLUDED_GIT_INDEX_INPUT",
        "runtime-env-no-rebuild" => "GATE_REUSE_EXCLUDED_BUILD_CACHE_STATE",
        "build-orchestration"
        | "parallel-workspace"
        | "build-source-regular-development"
        | "input-proof-regression"
        | "build-process-custodian-protocol"
        | "lean-diagnostic-admission"
        | "mac-vz-containerization-controller-static" => "GATE_REUSE_EXCLUDED_HOST_PROCESS_CORPUS",
        _ => return None,
    })
}

/// The gate kind's own assessment, before the audit allowlist: `Ok` is a
/// kind whose pass could be keyed; `Err` names an input outside the tree
/// that is known to decide the result.
pub fn gate_kind_assessment(gate: &Value) -> Result<&'static str, &'static str> {
    let command = gate
        .get("command")
        .and_then(Value::as_str)
        .ok_or("GATE_REUSE_EXCLUDED_COMMAND_MISSING")?;
    let contract = gate
        .get("execution_contract")
        .ok_or("GATE_REUSE_EXCLUDED_CONTRACT_MISSING")?;
    if contract.get("execution_class").and_then(Value::as_str) != Some(EXECUTION_CLASS)
        || contract.get("gate_id") != gate.get("gate_id")
    {
        return Err("GATE_REUSE_EXCLUDED_CONTRACT_INVALID");
    }
    let completion = gate.get("completion_contract").and_then(Value::as_str);
    let executor_kind = contract.get("executor_kind").and_then(Value::as_str);
    if executor_kind == Some("verified_xtask_worker")
        && host_gate_id_from_command(command).is_none()
    {
        // preflight and dev-loop read the live target and baseline.
        return Err("GATE_REUSE_EXCLUDED_LIVE_OR_TARGET_STATE");
    }
    match executor_kind {
        Some("cargo") => {
            let words: Vec<&str> = command.split_whitespace().collect();
            let argv_matches = contract
                .get("obligation_argv")
                .and_then(Value::as_array)
                .is_some_and(|argv| {
                    argv.len() == words.len()
                        && argv
                            .iter()
                            .zip(&words)
                            .all(|(left, right)| left.as_str() == Some(right))
                });
            if !is_direct_cargo_invocation(command) || !argv_matches {
                return Err("GATE_REUSE_EXCLUDED_CARGO_SHAPE_INVALID");
            }
            match (words.get(1).copied(), completion) {
                (Some("test"), Some("typed_artifact")) => Ok("cargo_test"),
                (Some("check"), Some("process_exit")) => Ok("cargo_check"),
                (Some("fmt"), Some("process_exit")) if words[2..] == ["--check"] => {
                    Ok("cargo_fmt_check")
                }
                _ => Err("GATE_REUSE_EXCLUDED_CARGO_SHAPE_INVALID"),
            }
        }
        Some("controller_host_gate") | Some("verified_xtask_worker") => {
            let id = host_gate_id_from_command(command)
                .ok_or("GATE_REUSE_EXCLUDED_UNKNOWN_HOST_GATE")?;
            if REUSABLE_HOST_GATES.contains(&id)
                && contract.get("executor_kind").and_then(Value::as_str)
                    == Some("controller_host_gate")
                && completion == Some("typed_artifact")
            {
                return Ok("host_gate_tree_reader");
            }
            Err(host_gate_exclusion(id).unwrap_or("GATE_REUSE_EXCLUDED_UNKNOWN_HOST_GATE"))
        }
        Some("broker_instruction_query") => Err("GATE_REUSE_EXCLUDED_BROKER_BINARY_STATE"),
        _ => Err("GATE_REUSE_EXCLUDED_UNKNOWN_KIND"),
    }
}

/// The identity of one canonical cycle's environment that every key binds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReuseContext {
    pub source_generation: String,
    /// The broker's semantic environment digest (environment allowlist,
    /// execution class, external compile inputs).
    pub semantic_env_digest: String,
    /// Digest of `rustc -vV` and `cargo -V` as the gates resolve them.
    pub toolchain_identity_digest: String,
    /// The canonical path of this checkout: a pass is reused only here.
    pub workspace_root: String,
    pub execution_policy: String,
    /// Per audited host input set, the digest of its observation in this
    /// cycle. A set that could not be observed is absent (no reuse).
    pub host_inputs: BTreeMap<String, String>,
}

pub fn is_sha256_identity(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

impl ReuseContext {
    pub fn valid(&self) -> bool {
        is_sha256_identity(&self.source_generation)
            && is_sha256_identity(&self.semantic_env_digest)
            && is_sha256_identity(&self.toolchain_identity_digest)
            && !self.workspace_root.is_empty()
            && !self.execution_policy.is_empty()
    }
}

/// The key a pass of `gate` is recorded and looked up under. Everything the
/// gate's result depends on besides the tree is bound here or excludes the
/// gate in `gate_reuse_eligibility`.
pub fn reuse_key(
    gate: &Value,
    context: &ReuseContext,
    deadline_ms: u64,
) -> Result<Value, &'static str> {
    if !context.valid() {
        return Err("GATE_REUSE_CONTEXT_INVALID");
    }
    gate_reuse_eligibility(gate)?;
    let audited = audited_gate(gate).ok_or("GATE_REUSE_EXCLUDED_NOT_AUDITED")?;
    let host_inputs_digest = context
        .host_inputs
        .get(audited.host_input_set)
        .filter(|digest| is_sha256_identity(digest))
        .ok_or("GATE_REUSE_HOST_INPUTS_UNOBSERVED")?;
    let mut key = json!({
        "schema": KEY_SCHEMA,
        "source_generation": context.source_generation,
        "gate_id": gate.get("gate_id"),
        "command": gate.get("command"),
        "completion_contract": gate.get("completion_contract"),
        "expected_artifact": gate.get("expected_artifact"),
        "execution_contract": gate.get("execution_contract"),
        "candidate_execution": HOST_NATIVE_EXECUTION,
        "execution_class": EXECUTION_CLASS,
        "toolchain_identity_digest": context.toolchain_identity_digest,
        "semantic_env_digest": context.semantic_env_digest,
        "policy": {
            "deadline_ms": deadline_ms,
            "execution_policy": context.execution_policy,
        },
        "workspace_root": context.workspace_root,
        "audited_host_inputs": {
            "set": audited.host_input_set,
            "digest": host_inputs_digest,
        },
    });
    // Different bases can require different selections within the same
    // package run, even at the same source generation.
    if let Some(tests) = gate.get("covered_tests") {
        key["covered_tests"] = tests.clone();
    }
    Ok(key)
}

pub fn key_digest(key: &Value) -> String {
    sha256_json(key)
}

/// Whether a freshly executed gate's measurement and receipt are a pass that
/// may be recorded. Only a complete, observed pass is recorded: a failure,
/// timeout, block, deferral or gate not run never is.
pub fn recordable_pass(measurement: &Value, receipt: &Value) -> bool {
    measurement
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true)
        && measurement.get("status_success").and_then(Value::as_bool) == Some(true)
        && measurement.get("process_executed").and_then(Value::as_bool) == Some(true)
        && measurement
            .get("process_status_success")
            .and_then(Value::as_bool)
            == Some(true)
        && measurement.get("status_code").and_then(Value::as_i64) == Some(0)
        && measurement
            .get("deadline_exceeded")
            .and_then(Value::as_bool)
            == Some(false)
        && measurement
            .get("timeout_cleanup_complete")
            .and_then(Value::as_bool)
            == Some(true)
        && measurement
            .get("process_group_survived_leader_exit")
            .and_then(Value::as_bool)
            == Some(false)
        && measurement
            .get("process_group_quiescent")
            .and_then(Value::as_bool)
            == Some(true)
        && measurement.get("child_outcome").is_none_or(Value::is_null)
        && receipt_is_pass(receipt, None)
}

fn receipt_is_pass(receipt: &Value, source_generation: Option<&str>) -> bool {
    validate_child_execution_verdict_v1(receipt).is_ok()
        && receipt.get("schema").and_then(Value::as_str) == Some(CHILD_EXECUTION_VERDICT_V1_SCHEMA)
        && receipt.get("verdict").and_then(Value::as_str) == Some("pass")
        && receipt.get("status").and_then(Value::as_str) == Some("done")
        && receipt.get("blocked").and_then(Value::as_bool) == Some(false)
        && receipt.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && receipt.get("release_proof").and_then(Value::as_bool) == Some(false)
        && receipt.get("process_exit_code").and_then(Value::as_i64) == Some(0)
        && receipt.get("process_exit_success").and_then(Value::as_bool) == Some(true)
        && receipt.get("deadline_exceeded").and_then(Value::as_bool) == Some(false)
        && receipt
            .get("timeout_cleanup_complete")
            .and_then(Value::as_bool)
            == Some(true)
        && receipt
            .get("process_group_survived_leader_exit")
            .and_then(Value::as_bool)
            == Some(false)
        && receipt
            .get("process_group_quiescent")
            .and_then(Value::as_bool)
            == Some(true)
        && receipt.get("candidate_execution").is_none()
        && source_generation.is_none_or(|generation| {
            receipt.get("source_generation").and_then(Value::as_str) == Some(generation)
        })
}

/// The original evidence of a recorded pass, as the ledger stores it.
pub struct StoredEvidence<'a> {
    pub receipt: Option<&'a [u8]>,
    pub typed_artifact: Option<&'a [u8]>,
}

/// What a checked record contributes to the reused measurement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedPass {
    pub original_cycle_id: String,
    pub original_elapsed_ms: u64,
    pub original_recorded_at_unix_ms: u64,
    pub receipt_digest: String,
    /// The run that produced the receipt (the original cycle's gate run).
    pub original_producer_run_id: String,
    pub original_execution_nonce: String,
    pub typed_artifact_digest: Option<String>,
    pub typed_artifact_path: Option<String>,
}

/// Check a ledger entry against the key recomputed for the current gate and
/// the original evidence bytes. Any mismatch refuses reuse with a typed
/// reason; the caller then executes the gate.
pub fn check_recorded_pass(
    entry: &Value,
    expected_key: &Value,
    now_unix_ms: u64,
    evidence: &StoredEvidence<'_>,
) -> Result<CheckedPass, &'static str> {
    if entry.get("schema").and_then(Value::as_str) != Some(LEDGER_ENTRY_SCHEMA) {
        return Err("GATE_REUSE_ENTRY_SCHEMA_INVALID");
    }
    if entry.get("key") != Some(expected_key)
        || entry.get("key_digest").and_then(Value::as_str)
            != Some(key_digest(expected_key).as_str())
    {
        return Err("GATE_REUSE_KEY_MISMATCH");
    }
    if entry.get("verdict").and_then(Value::as_str) != Some("pass")
        || entry.get("blocked").and_then(Value::as_bool) != Some(false)
    {
        return Err("GATE_REUSE_ENTRY_NOT_PASS");
    }
    let recorded = entry
        .get("recorded_at_unix_ms")
        .and_then(Value::as_u64)
        .ok_or("GATE_REUSE_ENTRY_TIME_INVALID")?;
    if recorded > now_unix_ms {
        return Err("GATE_REUSE_ENTRY_TIME_INVALID");
    }
    if now_unix_ms - recorded > MAX_ENTRY_AGE_MS {
        return Err("GATE_REUSE_ENTRY_EXPIRED");
    }
    let original = entry
        .get("original")
        .ok_or("GATE_REUSE_ENTRY_ORIGINAL_MISSING")?;
    let cycle_id = original
        .get("cycle_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("GATE_REUSE_ENTRY_ORIGINAL_MISSING")?;
    let elapsed = original
        .get("elapsed_ms")
        .and_then(Value::as_u64)
        .ok_or("GATE_REUSE_ENTRY_ORIGINAL_MISSING")?;
    let receipt_digest = original
        .pointer("/receipt/digest")
        .and_then(Value::as_str)
        .filter(|digest| is_sha256_identity(digest))
        .ok_or("GATE_REUSE_ENTRY_ORIGINAL_MISSING")?;
    let receipt_bytes = evidence.receipt.ok_or("GATE_REUSE_RECEIPT_MISSING")?;
    if sha256_bytes(receipt_bytes) != receipt_digest {
        return Err("GATE_REUSE_RECEIPT_DIGEST_MISMATCH");
    }
    let receipt: Value =
        serde_json::from_slice(receipt_bytes).map_err(|_| "GATE_REUSE_RECEIPT_INVALID")?;
    let generation = expected_key
        .get("source_generation")
        .and_then(Value::as_str)
        .ok_or("GATE_REUSE_KEY_MISMATCH")?;
    if receipt.get("gate_id") != expected_key.get("gate_id")
        || receipt.get("completion_contract") != expected_key.get("completion_contract")
    {
        return Err("GATE_REUSE_RECEIPT_GATE_MISMATCH");
    }
    if receipt.get("source_generation").and_then(Value::as_str) != Some(generation) {
        return Err("GATE_REUSE_RECEIPT_SOURCE_GENERATION_MISMATCH");
    }
    if !receipt_is_pass(&receipt, Some(generation)) {
        return Err("GATE_REUSE_RECEIPT_NOT_PASS");
    }
    let (typed_artifact_digest, typed_artifact_path) = match expected_key
        .get("completion_contract")
        .and_then(Value::as_str)
    {
        Some("typed_artifact") => {
            let expected_path = expected_key
                .pointer("/expected_artifact/path")
                .and_then(Value::as_str)
                .ok_or("GATE_REUSE_KEY_MISMATCH")?;
            let expected_schema = expected_key
                .pointer("/expected_artifact/schema")
                .and_then(Value::as_str)
                .ok_or("GATE_REUSE_KEY_MISMATCH")?;
            let child = receipt
                .get("child_artifact")
                .filter(|child| child.is_object())
                .ok_or("GATE_REUSE_TYPED_ARTIFACT_MISSING")?;
            let digest = child
                .get("sha256")
                .and_then(Value::as_str)
                .filter(|digest| is_sha256_identity(digest))
                .ok_or("GATE_REUSE_TYPED_ARTIFACT_MISSING")?;
            if child.get("path").and_then(Value::as_str) != Some(expected_path)
                || child.get("schema").and_then(Value::as_str) != Some(expected_schema)
                || original
                    .pointer("/typed_artifact/digest")
                    .and_then(Value::as_str)
                    != Some(digest)
            {
                return Err("GATE_REUSE_TYPED_ARTIFACT_BINDING_MISMATCH");
            }
            let bytes = evidence
                .typed_artifact
                .ok_or("GATE_REUSE_TYPED_ARTIFACT_MISSING")?;
            if sha256_bytes(bytes) != digest {
                return Err("GATE_REUSE_TYPED_ARTIFACT_DIGEST_MISMATCH");
            }
            let artifact: Value =
                serde_json::from_slice(bytes).map_err(|_| "GATE_REUSE_TYPED_ARTIFACT_INVALID")?;
            if artifact.get("covered_tests") != expected_key.get("covered_tests") {
                return Err("GATE_REUSE_TYPED_ARTIFACT_BINDING_MISMATCH");
            }
            let verdict = artifact
                .get("evidence_verdict")
                .ok_or("GATE_REUSE_TYPED_ARTIFACT_INVALID")?;
            if artifact.get("schema").and_then(Value::as_str) != Some(expected_schema)
                || artifact.get("acceptance_eligible").and_then(Value::as_bool) != Some(true)
                || verdict.get("verdict").and_then(Value::as_str) != Some("pass")
                || verdict.get("blocked").and_then(Value::as_bool) != Some(false)
                || verdict.get("source_generation").and_then(Value::as_str) != Some(generation)
            {
                return Err("GATE_REUSE_TYPED_ARTIFACT_NOT_PASS");
            }
            (Some(digest.to_string()), Some(expected_path.to_string()))
        }
        Some("process_exit") => {
            if receipt
                .get("child_artifact")
                .is_some_and(|child| !child.is_null())
            {
                return Err("GATE_REUSE_TYPED_ARTIFACT_BINDING_MISMATCH");
            }
            (None, None)
        }
        _ => return Err("GATE_REUSE_KEY_MISMATCH"),
    };
    Ok(CheckedPass {
        original_cycle_id: cycle_id.to_string(),
        original_elapsed_ms: elapsed,
        original_recorded_at_unix_ms: recorded,
        receipt_digest: receipt_digest.to_string(),
        original_producer_run_id: receipt
            .get("producer_run_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        original_execution_nonce: receipt
            .get("execution_nonce")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        typed_artifact_digest,
        typed_artifact_path,
    })
}

/// The ledger entry recording a fresh pass. `test_counts` and the test-name
/// record are supplementary; they never decide reuse.
#[allow(clippy::too_many_arguments)]
pub fn ledger_entry_value(
    key: &Value,
    cycle_id: &str,
    recorded_at_unix_ms: u64,
    elapsed_ms: u64,
    receipt: Value,
    typed_artifact: Value,
    test_names: Value,
    test_counts: Value,
    broker: Value,
) -> Value {
    json!({
        "schema": LEDGER_ENTRY_SCHEMA,
        "key_digest": key_digest(key),
        "key": key,
        "verdict": "pass",
        "blocked": false,
        "recorded_at_unix_ms": recorded_at_unix_ms,
        "original": {
            "cycle_id": cycle_id,
            "elapsed_ms": elapsed_ms,
            "receipt": receipt,
            "typed_artifact": typed_artifact,
            "test_names": test_names,
            "test_counts": test_counts,
            "broker": broker,
        },
        "scope": "same_lane_same_source_generation",
        "acceptance_eligible": false,
        "release_proof": false,
    })
}

/// The `gate_pass_reuse` record of a reused gate's measurement.
pub fn reused_measurement_record(
    key: &Value,
    checked: &CheckedPass,
    ledger_entry: Value,
    planned_impacted_semantic_feedback_eligible: bool,
    verification_elapsed_ms: u64,
) -> Value {
    json!({
        "schema": MEASUREMENT_RECORD_SCHEMA,
        "disposition": "reused",
        "key_digest": key_digest(key),
        "original_cycle_id": checked.original_cycle_id,
        "original_receipt_digest": checked.receipt_digest,
        "original_typed_artifact_digest": checked.typed_artifact_digest,
        "original_elapsed_ms": checked.original_elapsed_ms,
        "original_recorded_at_unix_ms": checked.original_recorded_at_unix_ms,
        // The receipt and typed artifact are the original run's, kept as
        // they were: they name the original producer run and nonce, not a
        // run of this cycle.
        "receipt_origin": "original_run_of_original_cycle",
        "original_producer_run_id": checked.original_producer_run_id,
        "original_execution_nonce": checked.original_execution_nonce,
        "ledger_entry": ledger_entry,
        "planned_impacted_semantic_feedback_eligible": planned_impacted_semantic_feedback_eligible,
        "verification_elapsed_ms": verification_elapsed_ms,
        "process_executed_this_cycle": false,
        "promotes_acceptance": false,
    })
}

/// The `gate_pass_reuse` record of a gate this cycle executed.
pub fn executed_measurement_record(
    eligibility: Result<&'static str, &'static str>,
    known_external_input: Option<&'static str>,
    reuse_miss_reason: &str,
) -> Value {
    json!({
        "schema": MEASUREMENT_RECORD_SCHEMA,
        "disposition": "executed",
        "reuse_kind": eligibility.ok(),
        "reuse_exclusion": eligibility.err(),
        "known_external_input": known_external_input,
        "reuse_miss_reason": reuse_miss_reason,
        "process_executed_this_cycle": true,
        "promotes_acceptance": false,
    })
}

/// Counts of the measurements of one cycle by disposition and the gate time
/// the reused gates did not spend (their original elapsed time, less the
/// time this cycle spent checking the records).
pub fn summary_counts(measurements: &[Value]) -> Value {
    let mut executed = 0u64;
    let mut reused = 0u64;
    let mut unrecorded = 0u64;
    let mut original_ms = 0u64;
    let mut verification_ms = 0u64;
    let mut reused_ids = Vec::new();
    for measurement in measurements {
        match measurement
            .pointer("/gate_pass_reuse/disposition")
            .and_then(Value::as_str)
        {
            Some("reused") => {
                reused += 1;
                original_ms = original_ms.saturating_add(
                    measurement
                        .pointer("/gate_pass_reuse/original_elapsed_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                verification_ms = verification_ms.saturating_add(
                    measurement
                        .get("elapsed_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                reused_ids.push(measurement.get("gate_id").cloned().unwrap_or(Value::Null));
            }
            Some("executed") => executed += 1,
            _ => unrecorded += 1,
        }
    }
    json!({
        "executed_count": executed,
        "reused_count": reused,
        "without_disposition_count": unrecorded,
        "reused_gate_ids": reused_ids,
        "reused_original_elapsed_ms": original_ms,
        "reused_verification_elapsed_ms": verification_ms,
        "saved_gate_ms": original_ms.saturating_sub(verification_ms),
    })
}

#[cfg(test)]
#[path = "gate_pass_reuse_tests.rs"]
mod tests;
