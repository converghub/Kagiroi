//! Finite gate meaning/executor contracts. No I/O, process or clock access.
//!
//! A planner command remains the compatibility display of an obligation.
//! It is never an executable identity or a complete runtime input digest.
use crate::gate_plan::{
    GateSpec, gate_id_for_command, is_unfiltered_default_xtask_test, validator_name,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Component, PathBuf};

/// The module or test name marking tests of a package that need more
/// of the machine than the isolated lane gives (they start its programs and
/// talk to them). `crate::gate_plan::split_for_isolation` gives them a gate of
/// their own.
pub const OUTSIDE_ISOLATION: &str = "outside_isolation";

pub const X86_KERNEL_CHECK: &str = "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target x86_64-unknown-none";

pub(crate) const SERVER_HTTP_TESTS: &str = "cargo test --package codex_app_server --features host-runtime --test host_api --test resident_http";

/// The two builds use NASM. HTTP, QMP and target-stop tests bind sockets.
/// The impact inventory calls git ls-files, but the isolated copy has no
/// Git directory. Only the dedicated document test gets a private index.
/// Keep the full native command and its receipt mandatory.
/// Never infer this classification from an attempted gate's failure.
pub fn seatbelt_cargo_args(command: &str) -> Option<Vec<String>> {
    match command {
        X86_KERNEL_CHECK
        | "cargo check --workspace"
        | SERVER_HTTP_TESTS
        | "cargo test --package xtask qmp"
        | "cargo test --package xtask browser_preview_serves_concurrent_wasm_requests"
        | "cargo test --package xtask autogenesis"
        | "cargo test --package xtask impact_manifest"
        | "cargo test --package xtask cmd::autogenesis::impact::impact_manifest_tests" => None,
        _ if is_unfiltered_default_xtask_test(command) => None,
        _ => cargo_gate_args(command),
    }
}

/// The arguments of a direct `cargo test|check` gate, offline and locked;
/// `None` for anything else (an xtask host gate, a script, a shell form) and
/// for the gate of the tests that need the machine ([`OUTSIDE_ISOLATION`]).
pub fn cargo_gate_args(command: &str) -> Option<Vec<String>> {
    let tokens: Vec<&str> = command.split(' ').collect();
    if tokens.first() != Some(&"cargo") || !matches!(tokens.get(1), Some(&"test" | &"check")) {
        return None;
    }
    let safe = |token: &str| {
        !token.is_empty()
            && token.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'=' | b'.' | b',' | b':' | b'/' | b'+')
            })
    };
    if !tokens[1..].iter().all(|token| safe(token)) {
        return None;
    }
    // Skipping them is a gate of the isolated lane; asking for them is not.
    if tokens
        .windows(2)
        .any(|pair| pair[1] == OUTSIDE_ISOLATION && pair[0] != "--skip")
    {
        return None;
    }
    let given: Vec<String> = tokens[1..].iter().map(|t| t.to_string()).collect();
    // Test-binary arguments after `--` keep their place; cargo flags go before.
    let split = given.iter().position(|a| a == "--").unwrap_or(given.len());
    let (cargo, test) = given.split_at(split);
    let mut args = cargo.to_vec();
    for flag in ["--offline", "--locked"] {
        if !cargo.iter().any(|a| a == flag) {
            args.push(flag.to_string());
        }
    }
    args.extend_from_slice(test);
    Some(args)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutorKind {
    Cargo,
    ControllerHostGate,
    VerifiedXtaskWorker,
    BrokerInstructionQuery,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateExecutionContract {
    pub gate_id: String,
    pub semantic_version: u32,
    pub executor_kind: ExecutorKind,
    pub input_contract: String,
    pub result_reuse_eligible: bool,
    pub execution_class: String,
    pub completion_contract: String,
    pub artifact_schema: Option<String>,
    pub scope: String,
    pub lane: String,
    pub strictness: String,
    /// Semantic Cargo arguments / finite host gate verb; not a spawn argv.
    pub obligation_argv: Vec<String>,
}

fn words(command: &str) -> Result<Vec<&str>, &'static str> {
    if command.chars().any(|c| {
        matches!(
            c,
            '\n' | '\r' | ';' | '|' | '&' | '>' | '<' | '`' | '\'' | '"'
        )
    }) || command.contains("$(")
    {
        return Err("GATE_EXECUTOR_COMMAND_NOT_FINITE");
    }
    Ok(command.split_whitespace().collect())
}

/// The existing registry remains the sole list of supported host gates.
pub fn host_executor_kind(id: &str) -> Result<ExecutorKind, &'static str> {
    if validator_name(id).is_none() {
        return Err("GATE_EXECUTOR_UNKNOWN_HOST_GATE");
    }
    Ok(if id == "boundary-policy" {
        ExecutorKind::VerifiedXtaskWorker
    } else {
        ExecutorKind::ControllerHostGate
    })
}

/// Exact dispatch grammar for the existing host-gate registry. The display
/// command's Cargo prefix does not cause another xtask producer build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostGateDispatch {
    pub gate_id: String,
    pub artifact_dir: PathBuf,
    pub executor_kind: ExecutorKind,
}

pub fn host_dispatch(command: &str) -> Result<Option<HostGateDispatch>, &'static str> {
    let tokens = words(command)?;
    if tokens.get(5..7) != Some(&["autogenesis", "host-gate"][..]) {
        return Ok(None);
    }
    if tokens.len() != 11
        || tokens[..8]
            != [
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "autogenesis",
                "host-gate",
                "--gate-id",
            ]
        || tokens[9] != "--artifact-dir"
    {
        return Err("HOST_GATE_DISPATCH_SHAPE_INVALID");
    }
    let executor_kind = host_executor_kind(tokens[8])?;
    let artifact_dir = PathBuf::from(tokens[10]);
    if tokens[10].len() > 4096
        || tokens[10].chars().any(char::is_control)
        || artifact_dir.is_absolute()
        || artifact_dir
            .components()
            .any(|p| !matches!(p, Component::Normal(_)))
        || artifact_dir.components().next() != Some(Component::Normal(std::ffi::OsStr::new("out")))
    {
        return Err("HOST_GATE_DISPATCH_ARTIFACT_SCOPE_INVALID");
    }
    Ok(Some(HostGateDispatch {
        gate_id: tokens[8].into(),
        artifact_dir,
        executor_kind,
    }))
}

/// Uses the existing host registry and selected Cargo obligation; no second
/// registry chooses gates here. Unknown forms stop before any child starts.
pub fn contract(gate: &GateSpec) -> Result<GateExecutionContract, &'static str> {
    if gate.gate_id != gate_id_for_command(&gate.command) {
        return Err("GATE_SEMANTIC_ID_MISMATCH");
    }
    let tokens = words(&gate.command)?;
    let (kind, obligation) = if tokens.len() == 11
        && tokens[..8]
            == [
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "autogenesis",
                "host-gate",
                "--gate-id",
            ]
        && tokens[9] == "--artifact-dir"
    {
        let id = tokens[8];
        let kind = host_executor_kind(id)?;
        (kind, vec!["host-gate", id])
    } else if tokens.first() == Some(&"cargo")
        && matches!(tokens.get(1), Some(&"test" | &"check" | &"fmt"))
    {
        (ExecutorKind::Cargo, tokens.clone())
    } else if tokens.len() >= 7
        && tokens[..6] == ["cargo", "run", "--package", "xtask", "--", "autogenesis"]
        && matches!(tokens[6], "preflight" | "dev-loop")
    {
        (ExecutorKind::VerifiedXtaskWorker, tokens[5..].to_vec())
    } else if tokens == ["out/broker/bin/kagiroi-broker", "--check-instructions"] {
        (
            ExecutorKind::BrokerInstructionQuery,
            vec!["--check-instructions"],
        )
    } else {
        // A bare script (`python3 scripts/tests/x.py`, `bash -n x.sh`) has no
        // typed artifact and no process-exit contract, so it could never
        // complete. Script obligations run inside a typed host gate instead.
        // Stop at planning, before any child starts.
        return Err("GATE_EXECUTOR_UNSUPPORTED_COMMAND");
    };
    let reusable = tokens
        == [
            "cargo",
            "test",
            "--package",
            "kagiroi_contract_checks",
            "--test",
            "power_controller_retirement",
        ];
    Ok(GateExecutionContract {
        gate_id: gate.gate_id.clone(),
        semantic_version: 1,
        executor_kind: kind,
        input_contract: if reusable {
            "power_controller_retirement.v1"
        } else {
            "runtime_inputs_unclosed.v1"
        }
        .into(),
        result_reuse_eligible: reusable,
        // Selecting a checker never grants descendant containment. The
        // formal boundary entry remains a separately bound execution.
        execution_class: "authority-free-local-diagnostic".into(),
        completion_contract: gate.completion_contract.clone(),
        artifact_schema: gate.expected_artifact_schema.clone(),
        scope: gate.expected_verdict_scope.clone(),
        lane: gate.expected_lane.clone(),
        strictness: gate.expected_strictness.clone(),
        obligation_argv: obligation.into_iter().map(String::from).collect(),
    })
}

/// Exact set equality, shared by fresh execution and reuse aggregation.
/// Counts alone cannot distinguish a missing gate from a duplicate result.
pub fn result_set<'a>(
    required: impl IntoIterator<Item = &'a str>,
    results: impl IntoIterator<Item = &'a str>,
) -> Result<(), &'static str> {
    let mut expected = BTreeSet::new();
    for id in required {
        if id.is_empty() || !expected.insert(id) {
            return Err("REQUIRED_GATE_DUPLICATE_OR_EMPTY");
        }
    }
    let mut seen = BTreeSet::new();
    for id in results {
        if !expected.contains(id) {
            return Err("GATE_RESULT_UNKNOWN_ID");
        }
        if !seen.insert(id) {
            return Err("GATE_RESULT_DUPLICATE_ID");
        }
    }
    if seen != expected {
        return Err("GATE_RESULT_MISSING_ID");
    }
    Ok(())
}

#[cfg(test)]
#[path = "gate_executor_tests.rs"]
mod tests;
