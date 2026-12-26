use super::*;

#[test]
fn host_dispatch_uses_the_existing_registry_and_a_closed_path_grammar() {
    let prefix = "cargo run --package xtask -- autogenesis host-gate --gate-id ";
    let command = format!("{prefix}doc-lint --artifact-dir out/review/host-gates");
    let parsed = host_dispatch(&command).unwrap().unwrap();
    assert_eq!(parsed.gate_id, "doc-lint");
    assert_eq!(parsed.executor_kind, ExecutorKind::ControllerHostGate);
    assert_eq!(
        host_dispatch("cargo test --package autogenesis_core").unwrap(),
        None
    );
    for command in [
        format!("{prefix}unknown --artifact-dir out/review/host-gates"),
        format!("{prefix}doc-lint --artifact-dir /tmp/host-gates"),
        format!("{prefix}doc-lint --artifact-dir out/../host-gates"),
        format!("{prefix}doc-lint --artifact-dir src/host-gates"),
        format!("{prefix}doc-lint --artifact-dir out/host-gates --gate-id doc-index"),
        format!("{prefix}doc-lint --artifact-dir out/host-gates;true"),
    ] {
        assert!(host_dispatch(&command).is_err(), "{command}");
    }
}
use crate::gate_plan::{GatePlanInput, gate_spec_for_command};
use std::path::PathBuf;

fn spec(command: &str) -> GateSpec {
    gate_spec_for_command(
        command,
        "host",
        "none",
        "src/lib.rs",
        &GatePlanInput {
            artifact_dir: PathBuf::from("out/test"),
            full: false,
        },
    )
}

#[test]
fn unknown_gate_shell_and_forged_id_stop_before_dispatch() {
    for command in [
        "cargo run --package xtask -- autogenesis host-gate --gate-id invented --artifact-dir out/x",
        "cargo run --package xtask -- autogenesis query-state --frontier-only --out out/x",
        "sh -c cargo-test",
        "cargo test --package x; echo pass",
        "cargo test $(touch evil)",
        "python3 -I -S scripts/tests/x.py",
        "bash -n scripts/tests/x.sh",
    ] {
        assert!(contract(&spec(command)).is_err(), "{command}");
    }
    let mut forged = spec("cargo test --package autogenesis_core");
    forged.gate_id = "doc-lint".into();
    assert_eq!(contract(&forged).unwrap_err(), "GATE_SEMANTIC_ID_MISMATCH");
}

#[test]
fn aggregate_refuses_missing_unknown_and_duplicate_ids() {
    assert!(result_set(["a", "b"], ["b", "a"]).is_ok());
    assert_eq!(
        result_set(["a", "b"], ["a", "a"]),
        Err("GATE_RESULT_DUPLICATE_ID")
    );
    assert_eq!(
        result_set(["a", "b"], ["a", "c"]),
        Err("GATE_RESULT_UNKNOWN_ID")
    );
    assert_eq!(result_set(["a", "b"], ["a"]), Err("GATE_RESULT_MISSING_ID"));
    assert_eq!(
        result_set(["a", "a"], ["a"]),
        Err("REQUIRED_GATE_DUPLICATE_OR_EMPTY")
    );
    // Empty-set policy is still the caller's explicit no-op/zero-test contract.
    assert!(result_set([], []).is_ok());
}
