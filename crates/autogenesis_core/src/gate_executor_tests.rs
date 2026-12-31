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

#[test]
fn the_two_nasm_gates_stay_native_and_only_the_exact_commands_are_left_outside() {
    for command in [X86_KERNEL_CHECK, "cargo check --workspace"] {
        assert!(cargo_gate_args(command).is_some());
        assert!(seatbelt_cargo_args(command).is_none());
        let extended = format!("{command} --locked");
        assert!(seatbelt_cargo_args(&extended).is_some());
    }
    for command in [
        X86_KERNEL_CHECK.replace("x86_64", "aarch64"),
        "cargo test --package kagiroi_kernel --lib --tests".into(),
        "cargo check --package test_userprog --bin test_userprog --target x86_64-unknown-none"
            .into(),
    ] {
        assert!(seatbelt_cargo_args(&command).is_some());
        assert_eq!(seatbelt_cargo_args(&command), cargo_gate_args(&command));
    }
}

#[test]
fn xtask_full_suite_and_known_socket_and_git_filters_remain_native() {
    for command in [
        crate::gate_plan::FULL_XTASK_TEST_COMMAND,
        "cargo test -p xtask",
        "cargo test --package=xtask",
        "cargo test -pxtask",
        "cargo test --package xtask qmp",
        "cargo test --package xtask browser_preview_serves_concurrent_wasm_requests",
        "cargo test --package xtask autogenesis",
        "cargo test --package xtask impact_manifest",
        "cargo test --package xtask cmd::autogenesis::impact::impact_manifest_tests",
    ] {
        assert!(cargo_gate_args(command).is_some(), "{command}");
        assert!(seatbelt_cargo_args(command).is_none(), "{command}");
    }
    for command in [
        "cargo test --package xtask qmp_format",
        "cargo test --package xtask cmd::autogenesis::development_cycle::failed_archive::tests",
        "cargo test --package xtask browser_full_boot -- --skip outside_isolation",
        "cargo test --package xtask browser_proc_ipc",
        "cargo test --package autogenesis_core gate_plan",
        crate::gate_plan::ISOLATED_DOC_GOVERNANCE,
    ] {
        assert!(seatbelt_cargo_args(command).is_some(), "{command}");
        assert_eq!(seatbelt_cargo_args(command), cargo_gate_args(command));
    }
}

#[test]
fn the_tests_that_need_the_machine_are_skipped_in_the_lane_and_never_asked_for_there() {
    let tests = "cargo test --package displayos --tests";
    assert_eq!(
        cargo_gate_args(&format!("{tests} -- --skip {OUTSIDE_ISOLATION}")).unwrap(),
        [
            "test",
            "--package",
            "displayos",
            "--tests",
            "--offline",
            "--locked",
            "--",
            "--skip",
            OUTSIDE_ISOLATION
        ]
    );
    for asked in [
        format!("{tests} -- {OUTSIDE_ISOLATION}"),
        format!("{tests} {OUTSIDE_ISOLATION}"),
        format!("{tests} -- --exact {OUTSIDE_ISOLATION}"),
        format!("{tests} -- --skip {OUTSIDE_ISOLATION} {OUTSIDE_ISOLATION}"),
    ] {
        assert_eq!(cargo_gate_args(&asked), None, "{asked}");
    }
}
