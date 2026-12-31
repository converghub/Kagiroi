//! Pure gate-plan selection, ordering and plan-JSON parts of the Autogenesis
//! gate planner (Issue #195 D1).
//!
//! Moved without behaviour change from `xtask/src/cmd/autogenesis/gate_plan.rs`,
//! together with the host-gate receipt identity table (`HOST_GATE_SCHEMA`,
//! `host_gate_artifact_filename`, `validator_name`) from `host_gate.rs`. Every
//! function here takes values and returns values: no process, file, clock or
//! broker access. The xtask controller keeps the gate runner, the plan report
//! assembly, the feedback inventory and all file access, and calls into this
//! module. The one read the child verdict needs (the expected typed artifact) is
//! passed in as a loader, called at the same point and at most once, exactly as
//! the inline read was.

use crate::constants::DIAGNOSTIC_ROLE;
use crate::schema::{
    CANDIDATE_EXECUTION_NOT_ISOLATABLE, CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON,
    CHILD_EXECUTION_VERDICT_V1_SCHEMA, EVIDENCE_VERDICT_V1_SCHEMA,
    ISOLATED_CANDIDATE_TREE_CHANGED_REASON, bind_candidate_execution_v1,
    child_execution_subject_digest_v1, validate_evidence_verdict_v1,
};
use crate::xtask_test_selection::{Argument, Selection, default_selection};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const HOST_GATE_SCHEMA: &str = "kagiroi.autogenesis.host_gate.v1";
pub const HOST_TEST_GATE_SCHEMA: &str = "kagiroi.autogenesis.host_test_gate.v1";
pub const STRUCTURED_VERIFICATION_RECEIPT_ROLE: &str = "structured_verification_receipt";
pub const FULL_XTASK_TEST_COMMAND: &str = "cargo test --package xtask";
pub const FULL_BROKER_TEST_COMMAND: &str =
    "cargo test --package kagiroi_broker -- --test-threads=4";
/// The source- and JSON-only contract checks that left the xtask test targets
/// (Issue #195 D2a); the full closeout runs them next to the full xtask test.
pub const FULL_CONTRACT_CHECKS_TEST_COMMAND: &str = "cargo test --package kagiroi_contract_checks";
/// Four pure cycle/SLO obligations moved from the xtask test binary.
pub const CYCLE_JSON_CONTRACT_TEST_COMMAND: &str =
    "cargo test --package autogenesis_core cycle_json_contract";
/// The source-only obligations moved out of the large xtask test binary.
pub const SOURCE_CHECKS_TEST_COMMAND: &str =
    "cargo test --package kagiroi_controller_checks --test controller_source_checks";
pub const TARGET_INVENTORY_TEST_COMMAND: &str =
    "cargo test --package kagiroi_controller_checks --test controller_gate_inventory";
pub const COMPILE_INPUT_TEST_COMMAND: &str =
    "cargo test --package kagiroi_controller_checks --test controller_compile_inputs";
/// Every default target of the package, `controller_compile_inputs` included.
pub const CONTROLLER_CHECKS_TEST_COMMAND: &str = "cargo test --package kagiroi_controller_checks";
pub const COMPILE_INPUT_AUDIT_COMMAND: &str = "cargo test --package kagiroi_controller_checks --test controller_compile_inputs reviewed_literal_consumers_are_exact_and_runtime_reader_drift_is_rejected -- --exact";
const SOURCE_CHECKS_OLD_TESTS: &[&str] = &[
    "cmd::boundary_policy::tests::boundary_wiring_development_rejects_missing_call",
    "cmd::boundary_policy::tests::kernel_boundary_v2_backflow_enforcement_supports_real_caller_zero",
    "cmd::boundary_policy::tests::kernel_boundary_v2_unicode_and_glob_rebinding_fail_closed",
    "cmd::boundary_policy::tests::kernel_boundary_v2_generated_authority_is_exact",
    "cmd::boundary_policy::tests::kernel_boundary_v2_actual_edge_sections_cannot_be_stale_or_partial",
];

/// Reason recorded on the relocated boundary source-check companion.
pub const SOURCE_CHECKS_COMPANION_REASON: &str =
    "coverage=controller_source_checks;original_xtask_filter_preserved";

/// One gate a normalized changed-path verification command obligates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateObligation {
    pub gate_id: String,
    pub command: String,
    /// Invalidation reason added to this obligation only (not to the command's own gate).
    pub extra_reason: Option<&'static str>,
}

/// Every gate one normalized verification command obligates, the command's
/// own gate first, then its relocated boundary source-check companion when
/// it is a default xtask test. The controller planner and the broker's
/// independent feedback reconcile both derive gate ids and companions only
/// here, so the broker re-derives the same plan from its own impact without
/// trusting the controller's published gate list.
pub fn command_gate_obligations(command: &str) -> Vec<GateObligation> {
    let mut obligations = vec![GateObligation {
        gate_id: gate_id_for_command(command),
        command: command.to_string(),
        extra_reason: None,
    }];
    if let Some(companion) = source_checks_companion(command) {
        obligations.push(GateObligation {
            gate_id: gate_id_for_command(&companion),
            command: companion,
            extra_reason: Some(SOURCE_CHECKS_COMPANION_REASON),
        });
    }
    obligations
}

/// A verification obligation a changed path carries in addition to the one
/// rule its impact-manifest classification names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathSupplementalObligation {
    /// A manifest-style verification command, normalized like a manifest one.
    pub verification: &'static str,
    pub class: &'static str,
    pub baseline_effect: &'static str,
}

/// Issue #239: the Cargo metadata that the boundary-policy Cargo authority
/// pins (`xtask/support/boundary-policy/kernel_cargo_resolved_authority_v2.txt`)
/// changes when a path in [`cargo_target_set_path`] is added, deleted or
/// renamed, because Cargo discovers those files as targets on its own (PR
/// #284 added one `tests/*.rs` file and master stopped at boundary-policy
/// while its own cycle never selected that gate).
pub const CARGO_TARGET_SET_OBLIGATION: PathSupplementalObligation = PathSupplementalObligation {
    verification: "check boundary-policy",
    class: "cargo-target-set",
    baseline_effect: "cargo-metadata-target-set-may-change",
};

/// Whether `path` (repository-relative, `/`-separated) is a file whose
/// presence can change the Cargo metadata of the package that holds it: any
/// `Cargo.toml` / `Cargo.lock`, a `build.rs`, `src/lib.rs`, `src/main.rs`,
/// `src/bin/*.rs`, `src/bin/<name>/main.rs`, and `*.rs` directly in, or
/// `<name>/main.rs` one level below, `tests/`, `examples/` or `benches/`.
///
/// A path without a proven regular-file modification selects the obligation
/// conservatively. The shape itself is
/// a pure path shape without the package roots: a module that merely has the
/// same shape (`xtask/src/cmd/build.rs`, `xtask/src/cmd/tests/*.rs`) is
/// selected as well. Both err toward running the gate, never toward missing
/// a target change.
pub fn cargo_target_set_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let name = parts[parts.len() - 1];
    let parent = |level: usize| parts.len().checked_sub(level + 1).map(|index| parts[index]);
    if matches!(name, "Cargo.toml" | "Cargo.lock" | "build.rs") {
        return true;
    }
    if parent(1) == Some("src") && matches!(name, "lib.rs" | "main.rs") {
        return true;
    }
    let rust_file = name.len() > ".rs".len() && name.ends_with(".rs");
    if rust_file && parent(1) == Some("bin") && parent(2) == Some("src") {
        return true;
    }
    if name == "main.rs" && parent(2) == Some("bin") && parent(3) == Some("src") {
        return true;
    }
    ["tests", "examples", "benches"].iter().any(|dir| {
        (rust_file && parent(1) == Some(*dir)) || (name == "main.rs" && parent(2) == Some(*dir))
    })
}

/// Cargo metadata reads the contents of manifests/locks; the kernel boundary
/// also pins its build script. For auto-discovered targets only presence
/// matters. All other reader and manifest obligations remain additive.
pub fn supplemental_for_change(
    path: &str,
    modified_regular: bool,
) -> Vec<PathSupplementalObligation> {
    let mut obligations = Vec::new();
    let reads_contents = matches!(path.rsplit('/').next(), Some("Cargo.toml" | "Cargo.lock"))
        || path == "kernel/build.rs";
    if cargo_target_set_path(path) && (!modified_regular || reads_contents) {
        obligations.push(CARGO_TARGET_SET_OBLIGATION);
    }
    // These modules compile into both xtask and the development controller.
    // Retain the original xtask classification (including target lifecycle).
    if matches!(
        path,
        "xtask/src/cmd/autogenesis/shared_constants.rs"
            | "xtask/src/cmd/autogenesis/target/identity.rs"
    ) {
        for verification in [
            "cargo test --package kagiroi_dev_controller --lib --tests",
            "cargo test --package autogenesis_core gate_",
            "cargo test --package kagiroi_task_runtime canonical::tests",
        ] {
            obligations.push(PathSupplementalObligation {
                verification,
                class: "autogenesis-controller",
                baseline_effect: "controller-cache-invalid",
            });
        }
    }
    // self_host_runtime::performance_command consumes the ABI library
    // receipt for both sides of the compiler workspace protocol. Neither
    // the kernel host tests nor a workspace check runs these ABI tests.
    if matches!(
        path,
        "abi/src/storage/workspace_image.rs" | "abi/src/linux_workspace.rs"
    ) {
        obligations.push(PathSupplementalObligation {
            verification: "cargo test --package abi --lib",
            class: "kernel-abi-runtime",
            baseline_effect: "boot-and-all-runtime-baselines-invalid",
        });
    }
    for input in CROSS_PACKAGE_INPUT_OBLIGATIONS
        .iter()
        .filter(|input| input.path == path)
    {
        let obligation = PathSupplementalObligation {
            verification: input.verification,
            class: CROSS_PACKAGE_INPUT_CLASS,
            baseline_effect: CROSS_PACKAGE_INPUT_BASELINE_EFFECT,
        };
        if !obligations.contains(&obligation) {
            obligations.push(obligation);
        }
    }
    if cross_package_input_guard_path(path) {
        obligations.push(CROSS_PACKAGE_INPUT_GUARD_OBLIGATION);
    }
    obligations
}

/// How a [`CrossPackageInput`] reader takes in the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossPackageRead {
    /// `include_str!` / `include_bytes!` at compile time: the guard
    /// (`cross_package_inputs` tests) checks that the reader names the file.
    Include,
    /// The reader opens the repository file at run time (a test or script
    /// that copies or parses the checkout's file); the guard checks that
    /// the reader still names the path.
    Runtime,
}

/// A file outside the reader's own package that the reader's tests read,
/// and the gate that runs those tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossPackageInput {
    pub path: &'static str,
    pub reader: &'static str,
    pub read: CrossPackageRead,
    /// A manifest-style verification command that runs the reader.
    pub verification: &'static str,
}

pub const CROSS_PACKAGE_INPUT_CLASS: &str = "cross-package-input";
pub const CROSS_PACKAGE_INPUT_BASELINE_EFFECT: &str = "reader-test-input-changed";

const fn power_controller_retirement(path: &'static str) -> CrossPackageInput {
    CrossPackageInput {
        path,
        reader: "crates/kagiroi_contract_checks/tests/power_controller_retirement.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_contract_checks --test power_controller_retirement",
    }
}

/// Issue #239: changing `xtask/support/broker-policy.v1.json` selected only
/// the gates of its first manifest rule (`xtask-controller`: the xtask and
/// contract-checks tests), never the task runtime, broker, dev-controller
/// and install-script tests that read it. This closed table names only the
/// (file, reader) pairs that the impact manifest does not already select;
/// `cross_package_inputs` (the guard) checks that every row is still read. A
/// new cross-package read is not found on its own: add its row here.
pub const CROSS_PACKAGE_INPUT_OBLIGATIONS: &[CrossPackageInput] = &[
    CrossPackageInput {
        path: "libraryOS/linux_compat/src/workspace_client.rs",
        reader: "kernel/tests/boot_archive_loading.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_kernel --test boot_archive_loading",
    },
    CrossPackageInput {
        path: "tests/fixtures/network_authority/stream_client/upload-client.fixture",
        reader: "libraryOS/orchestratoros/src/spawn_server/request_v2_inner.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package orchestratoros --features stream-upload-diagnostic --lib",
    },
    CrossPackageInput {
        path: "libraryOS/diagnosticsos/src/telemetry.rs",
        reader: "xtask/src/cmd/initial_export/stream/hello_window/s2a.rs",
        read: CrossPackageRead::Include,
        verification: FULL_XTASK_TEST_COMMAND,
    },
    CrossPackageInput {
        path: "xtask/src/cmd/kex/encoding.rs",
        reader: "tools/guest_image_pack/src/compare.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_guest_image_pack",
    },
    power_controller_retirement("boot/build.rs"),
    power_controller_retirement("libraryOS/displayos/src/runtime/tasks/shell_loop_verify.rs"),
    power_controller_retirement("libraryOS/displayos/src/runtime/tasks/tls_power_surface.rs"),
    power_controller_retirement("xtask/src/qemu/run_parts/run_entry.rs"),
    CrossPackageInput {
        path: "crates/kagiroi_task_runtime/src/supervisor_tree.py",
        reader: "crates/kagiroi_host_admission/src/bin/kagiroi-admission-bootstrap.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_host_admission --features bootstrap --bin kagiroi-admission-bootstrap",
    },
    CrossPackageInput {
        path: "crates/kagiroi_task_runtime/src/supervisor_tree.py",
        reader: "tools/kagiroi_broker/src/host_admission.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_broker",
    },
    CrossPackageInput {
        path: "crates/kagiroi_task_runtime/src/supervisor_tree.py",
        reader: "tools/kagiroi_broker/src/host_admission/cargo.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_broker",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.json",
        reader: "crates/kagiroi_task_runtime/tests/agent_task_world/canonical.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_task_runtime --test agent_task",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.json",
        reader: "tools/kagiroi_broker/tests/flight.rs",
        read: CrossPackageRead::Runtime,
        verification: "cargo test --package kagiroi_broker",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.json",
        reader: "tools/kagiroi_dev_controller/tests/controller_managed_flight.rs",
        read: CrossPackageRead::Runtime,
        verification: "cargo test --package kagiroi_dev_controller --test controller_managed_flight",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.json",
        reader: "scripts/tests/kagiroi_broker_install_test.py",
        read: CrossPackageRead::Runtime,
        verification: "host-gate build-orchestration",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.schema.json",
        reader: "crates/kagiroi_task_runtime/tests/agent_task_world/canonical.rs",
        read: CrossPackageRead::Include,
        verification: "cargo test --package kagiroi_task_runtime --test agent_task",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.schema.json",
        reader: "tools/kagiroi_broker/tests/support/fixture_repo.rs",
        read: CrossPackageRead::Runtime,
        verification: "cargo test --package kagiroi_broker",
    },
    CrossPackageInput {
        path: "xtask/support/broker-policy.v1.schema.json",
        reader: "tools/kagiroi_dev_controller/tests/controller_managed_flight.rs",
        read: CrossPackageRead::Runtime,
        verification: "cargo test --package kagiroi_dev_controller --test controller_managed_flight",
    },
];

/// The guard of the table above. It reads the files the table names and the
/// impact manifest.
pub const CROSS_PACKAGE_INPUT_GUARD_OBLIGATION: PathSupplementalObligation =
    PathSupplementalObligation {
        verification: "cargo test --package autogenesis_core cross_package_inputs",
        class: "cross-package-input-guard",
        baseline_effect: "compile-time-read-set-may-change",
    };

pub const IMPACT_MANIFEST_PATH: &str =
    "docs/reference/traceability/autogenesis-impact-manifest.json";

/// Whether a change of `path` can change what the guard checks: any Rust
/// source (a reader or an input), any Cargo manifest, or the impact manifest.
pub fn cross_package_input_guard_path(path: &str) -> bool {
    path.ends_with(".rs")
        || path == "Cargo.toml"
        || path.ends_with("/Cargo.toml")
        || path == IMPACT_MANIFEST_PATH
}

// Preserve old xtask test-filter obligations after relocation. Explicit
// integration/bin/doc targets never contained these lib tests. Features do
// not condition this shared std-only source; target/profile/jobs do carry over.
fn source_checks_companion(command: &str) -> Option<String> {
    let words: Vec<_> = command.split_whitespace().collect();
    if words.get(..2) != Some(&["cargo", "test"][..])
        || !words
            .windows(2)
            .any(|p| matches!(p[0], "--package" | "-p") && p[1] == "xtask")
            && !words
                .iter()
                .any(|p| matches!(*p, "--package=xtask" | "-pxtask"))
        || words.iter().any(|p| {
            matches!(*p, "--test" | "--bin" | "--bench" | "--example" | "--doc")
                || ["--test=", "--bin=", "--bench=", "--example="]
                    .iter()
                    .any(|prefix| p.starts_with(prefix))
        })
    {
        return None;
    }
    if let Some(filter) = cargo_test_filter(command)
        && !SOURCE_CHECKS_OLD_TESTS
            .iter()
            .any(|name| name.contains(filter))
    {
        return None;
    }
    let mut result = SOURCE_CHECKS_TEST_COMMAND.to_string();
    let mut iter = words.iter().skip(2);
    while let Some(word) = iter.next() {
        if *word == "--" {
            break;
        }
        if matches!(*word, "--release" | "--locked" | "--offline" | "--frozen") {
            result.push(' ');
            result.push_str(word);
        } else if matches!(*word, "--target" | "--profile" | "--jobs" | "-j") {
            if let Some(value) = iter.next() {
                result.push(' ');
                result.push_str(word);
                result.push(' ');
                result.push_str(value);
            }
        } else if ["--target=", "--profile=", "--jobs="]
            .iter()
            .any(|prefix| word.starts_with(prefix))
            || word.starts_with("-j")
        {
            result.push(' ');
            result.push_str(word);
        }
    }
    Some(result)
}

pub const FEEDBACK_HOST_GATE_IDS: &[&str] = &[
    "kernel-source-inventory",
    "boundary-wiring-development",
    "mac-vz-containerization-controller-static",
    "lean-diagnostic-admission",
    "build-process-custodian-protocol",
    "parallel-workspace",
    "build-source-regular-development",
    "input-proof-regression",
];

/// The values of the xtask `GatePlanArgs` that gate selection reads.
#[derive(Clone, Debug)]
pub struct GatePlanInput {
    pub artifact_dir: PathBuf,
    pub full: bool,
}

#[derive(Clone, Debug)]
pub struct GateSpec {
    pub gate_id: String,
    pub label: String,
    pub command: String,
    pub proof_class: String,
    pub failure_bucket: String,
    pub impacted_semantic_feedback_eligible: bool,
    pub estimated_ms: u64,
    pub invalidated: bool,
    pub invalidation_reasons: Vec<String>,
    pub changed_paths: Vec<String>,
    pub release_required: bool,
    pub acceptance_eligible: bool,
    pub completion_contract: String,
    pub expected_artifact_path: Option<String>,
    pub expected_artifact_schema: Option<String>,
    pub expected_verdict_scope: String,
    pub expected_evidence_class: String,
    pub expected_lane: String,
    pub expected_strictness: String,
}

pub fn gate_execution_set_verdict(
    expected_measurement_count: usize,
    measurements: &[Value],
    accepted_noop: bool,
) -> (bool, &'static str) {
    if expected_measurement_count == 0 {
        if accepted_noop && measurements.is_empty() {
            return (true, "not_applicable");
        }
        return (false, "NO_INVALIDATED_GATES_SELECTED");
    }
    if measurements.len() <= expected_measurement_count
        && measurements.iter().any(|measurement| {
            measurement
                .get("acceptance_eligible")
                .and_then(Value::as_bool)
                == Some(false)
        })
    {
        return (false, "INVALIDATED_GATE_FAILED");
    }
    if measurements.len() != expected_measurement_count {
        return (false, "INVALIDATED_GATE_EXECUTION_COUNT_MISMATCH");
    }
    if measurements.iter().all(|measurement| {
        measurement
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
    }) {
        (true, "not_applicable")
    } else {
        (false, "INVALIDATED_GATE_FAILED")
    }
}

pub fn gate_execution_completion_verdict(
    expected_measurement_count: usize,
    measurements: &[Value],
    explicit_noop: bool,
    source_generation_unchanged: bool,
) -> (bool, &'static str) {
    if explicit_noop && !source_generation_unchanged {
        return (false, "SOURCE_GENERATION_CHANGED_BEFORE_NOOP_COMPLETION");
    }
    gate_execution_set_verdict(expected_measurement_count, measurements, explicit_noop)
}

/// How the invalidated gates of one plan run after a gate that is not
/// accepted (Issue #239 a). The canonical DevelopmentCycle collects
/// independent, fully observed ordinary failures in the existing serial
/// order; every other caller (feedback, the generic gate-plan entry) keeps
/// stopping at the first non-accepted verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateExecutionPolicy {
    StopAfterFirstFailure,
    CollectIndependentFailures,
}

impl GateExecutionPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::StopAfterFirstFailure => "stop_after_first_failure",
            Self::CollectIndependentFailures => "collect_independent_failures",
        }
    }
}

/// What the gate runner observed about one finished gate, apart from the
/// verdict. Clocks and I/O are observed by the caller and passed in.
#[derive(Clone, Copy, Debug)]
pub struct GateExecutionFacts<'a> {
    pub command: &'a str,
    pub completion_contract: &'a str,
    pub expected_artifact_schema: Option<&'a str>,
    /// The gate ran in the isolated candidate lane (supervised child).
    pub isolated: bool,
    pub source_generation_kept: bool,
    pub isolated_tree_kept: bool,
    pub process_executed: bool,
    pub process_code: Option<i32>,
    pub launch_failed: bool,
    pub deadline_exceeded: bool,
    pub cleanup_complete: bool,
    pub process_group_survived_leader_exit: bool,
    pub process_group_quiescent: bool,
    pub output_limit_exceeded: bool,
    /// The supervisor outcome of an isolated child; `None` for a host child.
    pub child_outcome: Option<&'a str>,
}

/// The parts of a validated child execution verdict the decision reads.
#[derive(Clone, Copy, Debug)]
pub struct ValidatedChildVerdict<'a> {
    pub accepted: bool,
    pub blocking_reason: &'a str,
    /// The blocking reason of the nested evidence verdict of a typed
    /// artifact, when the outer verdict validated one.
    pub evidence_blocking_reason: Option<&'a str>,
}

impl<'a> ValidatedChildVerdict<'a> {
    pub fn from_value(verdict: &'a Value) -> Option<Self> {
        let accepted = verdict.get("acceptance_eligible")?.as_bool()?;
        let blocking_reason = verdict.get("blocking_reason")?.as_str()?;
        let evidence_blocking_reason = verdict
            .get("child_evidence_verdict")
            .and_then(|nested| nested.get("blocking_reason"))
            .and_then(Value::as_str);
        Some(Self {
            accepted,
            blocking_reason,
            evidence_blocking_reason,
        })
    }
}

/// The budget a collected run checks before it starts another gate after a
/// failure: the sum of the planned gates' own deadlines. It is not a strict
/// wall-time bound on the gate phase (preparation, source checks, receipts
/// and cleanup also take time); the Task deadline, cancel and cumulative
/// output limits stay with the outer supervisor.
#[derive(Clone, Copy, Debug)]
pub struct RunBudget {
    pub total_ms: u64,
    pub elapsed_ms: u64,
}

impl RunBudget {
    pub fn remaining_ms(self) -> u64 {
        self.total_ms.saturating_sub(self.elapsed_ms)
    }

    pub fn allows(self, deadline_ms: u64) -> bool {
        self.elapsed_ms.saturating_add(deadline_ms) <= self.total_ms
    }
}

/// What happens after one gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateContinuation {
    Passed,
    /// An ordinary failure, fully observed: record it and go on.
    ContinueAfterFailure,
    /// Stop the run; the remaining gates are not run. The code names the
    /// first stop condition that held.
    Stop(&'static str),
}

/// Isolated supervisor outcomes (`kagiroi_task_runtime` receipts) that stop a
/// run whatever the verdict says.
const SUPERVISOR_STOP_OUTCOMES: &[&str] = &[
    "memory_budget_exceeded",
    "memory_observation_failed",
    "output_budget_exceeded",
    "output_read_failed",
    "parent_disconnected",
];

fn verdict_reason_is_source_change(reason: &str) -> bool {
    matches!(
        reason,
        "STALE_SOURCE_GENERATION"
            | "STALE_CHILD_SOURCE_GENERATION"
            | "CHILD_SUBJECT_DIGEST_MISMATCH"
    ) || reason == ISOLATED_CANDIDATE_TREE_CHANGED_REASON
}

fn verdict_reason_is_boundary(reason: &str) -> bool {
    matches!(
        reason,
        "PROCESS_EXIT_CONTRACT_NOT_ALLOWLISTED"
            | "CHILD_COMPLETION_CONTRACT_INVALID"
            | "CHILD_EXECUTION_NONCE_MISMATCH"
            | "CHILD_PRODUCER_RUN_ID_MISMATCH"
            | "CHILD_HOST_GATE_STATE_MISMATCH"
            | "CHILD_EVIDENCE_LANE_MISMATCH"
            | "CHILD_EVIDENCE_CLASS_MISMATCH"
            | "CHILD_EVIDENCE_ROLE_MISMATCH"
            | "CHILD_EVIDENCE_STRICTNESS_MISMATCH"
            | "CHILD_EVIDENCE_VERDICT_SCOPE_MISMATCH"
    ) || reason == CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
}

/// The completion contracts whose failure can be an ordinary verification
/// failure: a cargo test with a host test receipt, or an allowlisted
/// process-exit cargo check/fmt.
fn ordinary_failure_contract(facts: &GateExecutionFacts<'_>) -> bool {
    match facts.completion_contract {
        "typed_artifact" => {
            facts.expected_artifact_schema == Some(HOST_TEST_GATE_SCHEMA)
                && is_cargo_test_command(facts.command)
        }
        "process_exit" => {
            process_exit_contract_allowed(facts.command)
                && facts.command.split_whitespace().next() == Some("cargo")
        }
        _ => false,
    }
}

/// Whether the run goes on after one gate (Issue #239 a). Every stop
/// condition is checked on the observed facts before the verdict's single
/// reason is read: that reason is chosen by priority and can hide a second
/// anomaly (a timeout that also overran its output, a supervisor stop that
/// looks like an exit failure).
pub fn decide_after_gate(
    policy: GateExecutionPolicy,
    facts: &GateExecutionFacts<'_>,
    verdict: &ValidatedChildVerdict<'_>,
    budget: RunBudget,
) -> GateContinuation {
    let reason = verdict.blocking_reason;
    let nested = verdict.evidence_blocking_reason;
    let any_reason = |check: fn(&str) -> bool| check(reason) || nested.is_some_and(check);
    if verdict.accepted && reason == "not_applicable" {
        return GateContinuation::Passed;
    }
    if verdict.accepted {
        // An accepted verdict always carries `not_applicable`.
        return GateContinuation::Stop("GATE_STOP_OBSERVATION_INCONSISTENT");
    }
    if !facts.source_generation_kept
        || (facts.isolated && !facts.isolated_tree_kept)
        || any_reason(verdict_reason_is_source_change)
    {
        return GateContinuation::Stop("GATE_STOP_SOURCE_CHANGED");
    }
    if any_reason(verdict_reason_is_boundary) {
        return GateContinuation::Stop("GATE_STOP_EXECUTION_BOUNDARY");
    }
    if facts.launch_failed
        || !facts.cleanup_complete
        || !facts.process_group_quiescent
        || facts.process_group_survived_leader_exit
    {
        return GateContinuation::Stop("GATE_STOP_TERMINATION_UNCONFIRMED");
    }
    if facts.process_executed && facts.isolated != facts.child_outcome.is_some() {
        // A host child has no supervisor outcome; an isolated one always does.
        return GateContinuation::Stop("GATE_STOP_OBSERVATION_INCONSISTENT");
    }
    match facts.child_outcome {
        None | Some("exited") | Some("timed_out") => {}
        Some("cancelled") => return GateContinuation::Stop("GATE_STOP_CANCELLED"),
        Some(outcome) if SUPERVISOR_STOP_OUTCOMES.contains(&outcome) => {
            return GateContinuation::Stop("GATE_STOP_SUPERVISOR_OUTCOME");
        }
        Some(_) => return GateContinuation::Stop("GATE_STOP_UNKNOWN_OUTCOME"),
    }
    if facts.output_limit_exceeded {
        return GateContinuation::Stop("GATE_STOP_OUTPUT_BUDGET");
    }
    if budget.remaining_ms() == 0 {
        return GateContinuation::Stop("GATE_STOP_RUN_BUDGET_EXHAUSTED");
    }
    if policy == GateExecutionPolicy::StopAfterFirstFailure {
        return GateContinuation::Stop("GATE_STOP_POLICY");
    }
    if !ordinary_failure_contract(facts) || !facts.process_executed {
        return GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE");
    }
    let typed = facts.completion_contract == "typed_artifact";
    let ordinary = match reason {
        "CHILD_PROCESS_EXIT_FAILED" => {
            !facts.deadline_exceeded
                && facts.process_code.is_some_and(|code| code != 0)
                && matches!(facts.child_outcome, None | Some("exited"))
                && if typed {
                    nested == Some("CHILD_PROCESS_EXIT_FAILED")
                } else {
                    nested.is_none()
                }
        }
        "CHILD_PROCESS_DEADLINE_EXCEEDED" => {
            facts.deadline_exceeded
                && matches!(
                    (facts.isolated, facts.child_outcome),
                    (false, None) | (true, Some("timed_out"))
                )
        }
        _ => false,
    };
    if ordinary {
        GateContinuation::ContinueAfterFailure
    } else {
        GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE")
    }
}

/// Gates confirmed to be independent of an earlier failed gate: a direct
/// cargo test, check or fmt. Each reads the source the runner fences per
/// gate and writes only the Cargo target, which Cargo fingerprints. Host
/// gates and every other command are not confirmed (their inputs and side
/// effects are not inventoried), so the run stops before them.
pub fn gate_independent_after_failure(command: &str) -> bool {
    if host_gate_id_from_command(command).is_some()
        || command
            .chars()
            .any(|character| matches!(character, '\n' | '\r' | ';' | '|' | '&' | '>' | '<' | '`'))
        || command.contains("$(")
    {
        return false;
    }
    let mut parts = command.split_whitespace();
    parts.next() == Some("cargo") && matches!(parts.next(), Some("test" | "check" | "fmt"))
}

/// Whether the next gate runs once a failure has been collected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextGate {
    Run,
    Stop(&'static str),
}

/// Decided before each gate after the first collected failure.
pub fn next_gate_after_failure(command: &str, budget: RunBudget, deadline_ms: u64) -> NextGate {
    if !gate_independent_after_failure(command) {
        return NextGate::Stop("GATE_STOP_INDEPENDENCE_UNCONFIRMED");
    }
    if !budget.allows(deadline_ms) {
        return NextGate::Stop("GATE_STOP_RUN_BUDGET_EXHAUSTED");
    }
    NextGate::Run
}

/// The reason of an isolated run in which every gate the isolated lane can
/// run passed, and at least one it cannot run was left: not a pass.
pub const GATES_LEFT_OUTSIDE_ISOLATION_REASON: &str = "GATES_LEFT_OUTSIDE_ISOLATION";

/// Whether the gate was left because the isolated lane cannot run it: nothing
/// of it was started, on the host or in the lane.
pub fn left_outside_isolation(measurement: &Value) -> bool {
    measurement["blocking_reason"] == CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
        && measurement["process_executed"] == false
        && measurement["acceptance_eligible"] == false
}

/// Whether the gates of a run that are not `satisfied` were all left outside
/// the isolation, beside at least one that is.
pub fn only_gates_left_outside_isolation(
    measurements: &[Value],
    satisfied: impl Fn(&Value) -> bool,
) -> bool {
    let (met, unmet): (Vec<_>, Vec<_>) = measurements.iter().partition(|m| satisfied(m));
    !met.is_empty() && !unmet.is_empty() && unmet.into_iter().all(left_outside_isolation)
}

/// The verdict of a collected run that has a failure, a stop or a gate not
/// run. A required/result mismatch keeps its own reason; a recorded stop
/// that, with the gates not run, accounts for every requirement is
/// `GATE_EXECUTION_STOPPED`. An ordinary failure yields `INVALIDATED_GATE_FAILED`.
/// `measured` pairs each result id with whether it satisfied its obligation.
pub fn collected_gate_result_verdict<'a>(
    required: impl IntoIterator<Item = &'a str>,
    measured: &[(&'a str, bool)],
    not_run: &[&'a str],
    stopped: bool,
) -> (bool, &'static str) {
    if let Err(reason) = crate::gate_executor::result_set(
        required,
        measured
            .iter()
            .map(|(id, _)| *id)
            .chain(not_run.iter().copied()),
    ) {
        return (false, reason);
    }
    if stopped {
        return (false, "GATE_EXECUTION_STOPPED");
    }
    if !not_run.is_empty() || measured.iter().any(|(_, satisfied)| !satisfied) {
        return (false, "INVALIDATED_GATE_FAILED");
    }
    (true, "not_applicable")
}

pub fn invalidated_gate_specs(args: &GatePlanInput, impact: &Value) -> Vec<GateSpec> {
    invalidated_gate_specs_for_execution(args, impact, false)
}

/// The isolated profile may compile this evaluator only for an observed
/// document-only diff. The executor checks the staged tree independently.
pub const ISOLATED_DOC_GOVERNANCE: &str = "cargo test --package xtask --bin xtask -- --ignored --exact cmd::doc_governance::tests::candidate_document_governance";

pub fn invalidated_gate_specs_for_execution(
    args: &GatePlanInput,
    impact: &Value,
    isolated: bool,
) -> Vec<GateSpec> {
    gate_specs_for_paths(
        args,
        impact,
        isolated,
        &crate::impact_manifest::observed_modified_regular(impact).unwrap_or_default(),
        &crate::impact_manifest::observed_added_regular(impact).unwrap_or_default(),
        crate::impact_manifest::observed_document_paths(impact).as_ref(),
    )
}

/// A planning hint only. No command or executable gate specification is exposed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForecastGate {
    pub id: String,
    pub isolated: bool,
    pub package: Option<String>,
}

fn forecast_package(command: &str) -> Option<String> {
    let mut words = command.split(' ');
    if !matches!(
        (words.next(), words.next(), words.next()),
        (Some("cargo"), Some("test" | "check"), Some("--package"))
    ) {
        return None;
    }
    let name = words.next()?;
    ((1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    .then(|| name.to_owned())
}

/// Estimate one regular file modified in place. Real runs still need
/// generation-stable Git observations above.
pub fn forecast_tracked_edit(row: &Value) -> Option<Vec<ForecastGate>> {
    forecast_tracked_edits(std::slice::from_ref(row))
}

/// Re-plan simultaneous modifications. A mixed change can require additional
/// host checks even if every document can be checked on its own.
pub fn forecast_tracked_edits(rows: &[Value]) -> Option<Vec<ForecastGate>> {
    if rows.is_empty() || rows.len() > 32 {
        return None;
    }
    let edited = rows
        .iter()
        .map(|row| row["path"].as_str())
        .collect::<Option<BTreeSet<_>>>()?;
    if edited.len() != rows.len() || edited.contains("") {
        return None;
    }
    let documents = edited
        .iter()
        .all(|p| crate::impact_manifest::document_path(p));
    let args = GatePlanInput {
        artifact_dir: "out/review/forecast".into(),
        full: false,
    };
    let gates = gate_specs_for_paths(
        &args,
        &json!({"classifications": rows, "changed_paths": edited}),
        true,
        &edited,
        &BTreeSet::new(),
        documents.then_some(&edited),
    );
    (!gates.is_empty()).then(|| {
        gates
            .into_iter()
            .map(|gate| ForecastGate {
                id: gate.gate_id,
                isolated: crate::gate_executor::seatbelt_cargo_args(&gate.command).is_some(),
                package: forecast_package(&gate.command),
            })
            .collect()
    })
}

fn gate_specs_for_paths(
    args: &GatePlanInput,
    impact: &Value,
    isolated: bool,
    modified: &BTreeSet<&str>,
    added: &BTreeSet<&str>,
    documents: Option<&BTreeSet<&str>>,
) -> Vec<GateSpec> {
    let mut gates = BTreeMap::<String, GateSpec>::new();

    let rows = impact["classifications"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let observation = &impact["diff_source"]["tracked_diff"]["unchanged_fault_matrix"];
    let unchanged_matrix = !args.full
        && modified.contains(IMPACT_MANIFEST_PATH)
        && observation["base_blob"].is_string()
        && observation["manifest_digest"].is_string()
        && impact["manifest"]["acceptance_eligible"] == true
        && observation["manifest_digest"] == impact["manifest"]["manifest_digest"];
    let focus = !args.full
        && crate::orchestration_suites::can_focus(
            rows,
            |p| modified.contains(p),
            |p| added.contains(p),
        );
    let docs_only = isolated && !args.full && !rows.is_empty() && {
        // The classifier and the observed diff must name the same complete
        // set; a missing code row must never select a document evaluator.
        let paths: BTreeSet<_> = rows.iter().filter_map(|row| row["path"].as_str()).collect();
        impact["changed_paths"].as_array().is_some_and(|changed| {
            paths.len() == rows.len()
                && changed.len() == paths.len()
                && changed
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<BTreeSet<_>>()
                    == paths
                && documents == Some(&paths)
        })
    };
    for classification in rows {
        let path = classification
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string();
        let class = classification
            .get("class")
            .and_then(Value::as_str)
            .unwrap_or("source");
        let baseline_effect = classification
            .get("baseline_effect")
            .and_then(Value::as_str)
            .unwrap_or("impact-review-required");
        let verification = classification
            .get("verification")
            .and_then(Value::as_str)
            .unwrap_or("cargo check --package xtask --all-targets");
        let supplemental = supplemental_for_change(&path, modified.contains(path.as_str()));
        let commands = verification
            .split(';')
            .map(|raw_command| (raw_command, class, baseline_effect))
            .chain(supplemental.iter().map(|obligation| {
                (
                    obligation.verification,
                    obligation.class,
                    obligation.baseline_effect,
                )
            }));
        for (raw_command, class, baseline_effect) in
            commands.flat_map(|entry| crate::orchestration_suites::select(&path, focus, entry))
        {
            let raw_command = raw_command.trim();
            if unchanged_matrix
                && path == IMPACT_MANIFEST_PATH
                && crate::fault_matrix_gate::fault_matrix_gate(raw_command).is_some()
            {
                continue;
            }

            let doc_test = match raw_command {
                "docgen doc-index" | "check doc-lint" => Some(ISOLATED_DOC_GOVERNANCE),
                _ => None,
            };
            let command = if let Some(test) = doc_test.filter(|_| docs_only) {
                test.to_string()
            } else {
                normalize_gate_command(raw_command, args)
            };
            if command.is_empty() {
                continue;
            }
            let mut gate = gate_spec_for_command(&command, class, baseline_effect, &path, args);
            if args.full
                && raw_command != FULL_XTASK_TEST_COMMAND
                && is_unfiltered_default_xtask_test(raw_command)
                && command == FULL_XTASK_TEST_COMMAND
            {
                gate.invalidation_reasons.push(format!(
                    "semantically_canonicalized_command_digest=sha256:{};canonical_command_digest=sha256:{};coverage=bounded_full_same_package_default_targets",
                    sha256_text(raw_command),
                    sha256_text(&command)
                ));
            }
            insert_or_merge_gate(&mut gates, gate);
            for companion in command_gate_obligations(&command).into_iter().skip(1) {
                let mut moved =
                    gate_spec_for_command(&companion.command, class, baseline_effect, &path, args);
                moved
                    .invalidation_reasons
                    .extend(companion.extra_reason.map(str::to_string));
                insert_or_merge_gate(&mut gates, moved);
            }
        }
    }

    if args.full {
        for command in merge_baseline_commands(args).into_iter().chain([
            FULL_XTASK_TEST_COMMAND.to_string(),
            FULL_CONTRACT_CHECKS_TEST_COMMAND.to_string(),
            CYCLE_JSON_CONTRACT_TEST_COMMAND.to_string(),
            SOURCE_CHECKS_TEST_COMMAND.to_string(),
            TARGET_INVENTORY_TEST_COMMAND.to_string(),
            COMPILE_INPUT_TEST_COMMAND.to_string(),
        ]) {
            insert_or_merge_gate(
                &mut gates,
                gate_spec_for_command(
                    &command,
                    "full-local-cycle",
                    "full-local-gate-set",
                    "full-cycle",
                    args,
                ),
            );
        }
    }

    // Any product Rust source can introduce a new reader of a localized key.
    // Audit its current consumer closure without running the actual Cargo
    // transition fixture on every ordinary source change. Feedback-only is
    // explicitly partial; the canonical closeout owns this obligation.
    // Only a selection that runs the whole compile-input target makes the
    // audit redundant. `kagiroi_dev_controller` no longer holds that target
    // (it moved to `kagiroi_controller_checks`), so its tests never do.
    if !args.full
        && !gates.values().any(|g| {
            g.command == COMPILE_INPUT_TEST_COMMAND || g.command == CONTROLLER_CHECKS_TEST_COMMAND
        })
    {
        for path in impact["classifications"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|c| c["path"].as_str())
            .filter(|path| path.ends_with(".rs") && !path.contains("/tests/"))
        {
            let mut audit = gate_spec_for_command(
                COMPILE_INPUT_AUDIT_COMMAND,
                "compile-input-consumer-audit",
                "localized-input-closure",
                path,
                args,
            );
            audit.impacted_semantic_feedback_eligible = false;
            insert_or_merge_gate(&mut gates, audit);
        }
    }
    // Only the native lane can run the full xtask suite. Folding a requested
    // filter into it here would also defer the tests the isolated lane can run.
    if !isolated {
        coalesce_xtask_test_subsumption(&mut gates);
    }
    coalesce_xtask_test_filter_subsumption(&mut gates, isolated);
    if isolated {
        gates = split_for_isolation(gates, args);
    }

    let mut gates = gates.into_values().collect::<Vec<_>>();
    gates.sort_by_key(gate_execution_order);
    gates
}

/// The gates whose package keeps tests in a module
/// [`crate::gate_executor::OUTSIDE_ISOLATION`]. A gate of another target that
/// comes to hold such tests is not split: they fail in the lane, which shows.
const TESTS_OUTSIDE_ISOLATION: &[&str] = &[
    "cargo test --package xtask browser_full_boot",
    "cargo test --package displayos --tests",
    "cargo test --package displayos --test dawn_zero_contract_tests",
    "cargo test --package displayos --test shell_input_batch_contract_tests",
    "cargo test --package displayos --test terminal_damage_regression_tests",
];

/// For an isolated run, a gate with tests the lane cannot run becomes two:
/// the tests it can run, and the others, which it leaves and says so. A run
/// on the host keeps the one gate with all of them.
fn split_for_isolation(
    gates: BTreeMap<String, GateSpec>,
    args: &GatePlanInput,
) -> BTreeMap<String, GateSpec> {
    let module = crate::gate_executor::OUTSIDE_ISOLATION;
    let mut result = BTreeMap::new();
    for gate in gates.into_values() {
        // FileTaskStore walks the ancestors of its root with openat. The
        // isolated lane permits metadata only on those ancestors. Keep the
        // affected unit tests and both loopback targets as obligations.
        let mut parts = Vec::new();
        let unit = match gate.command.as_str() {
            "cargo test --package codex_app_server --features host-runtime --lib --test host_api --test resident_http" =>
            {
                parts.push(("http", crate::gate_executor::SERVER_HTTP_TESTS.to_owned()));
                "cargo test --package codex_app_server --features host-runtime --lib"
            }
            other if TESTS_OUTSIDE_ISOLATION.contains(&other) => other,
            _ => {
                insert_or_merge_gate(&mut result, gate);
                continue;
            }
        };
        parts.push(("others", format!("{unit} -- --skip {module}")));
        parts.push((module, format!("{unit} -- {module}")));
        for (tests, command) in parts {
            let mut part = gate_spec_for_command(&command, "split-for-isolation", "", "", args);
            part.changed_paths.clone_from(&gate.changed_paths);
            part.invalidation_reasons
                .clone_from(&gate.invalidation_reasons);
            part.invalidation_reasons.push(format!(
                "coverage=split_for_isolation_v1;original_command_digest=sha256:{};tests={tests}",
                sha256_text(&gate.command)
            ));
            part.invalidated = gate.invalidated;
            part.release_required = gate.release_required;
            part.acceptance_eligible = gate.acceptance_eligible;
            insert_or_merge_gate(&mut result, part);
        }
    }
    result
}

/// Only a trusted planner with a closed default-target inventory may call
/// this. The complete test obligations of the two targets are retained; an
/// unknown target/manifest must keep `invalidated_gate_specs` unchanged.
pub fn split_audited_contract_check_targets(
    gates: Vec<GateSpec>,
    args: &GatePlanInput,
) -> Vec<GateSpec> {
    let mut result = BTreeMap::new();
    for gate in gates {
        if gate.command != FULL_CONTRACT_CHECKS_TEST_COMMAND {
            insert_or_merge_gate(&mut result, gate);
            continue;
        }
        for target in ["broker_policy_v1", "power_controller_retirement"] {
            let command = format!("{FULL_CONTRACT_CHECKS_TEST_COMMAND} --test {target}");
            let mut split = gate_spec_for_command(
                &command,
                "closed-contract-targets",
                "same-test-obligations",
                "",
                args,
            );
            split.changed_paths = gate.changed_paths.clone();
            split.invalidation_reasons = gate.invalidation_reasons.clone();
            split.invalidation_reasons.push(format!(
                "coverage=contract_checks_default_targets_v1;original_command_digest=sha256:{};manifest_sha256=dc102c15edbc7a6bc4034a4b588497873a5af75c1abc69ced4b33283ddd42a8b;target={target};all_tests_no_filter",
                sha256_text(&gate.command)
            ));
            split.invalidated = gate.invalidated;
            split.release_required = gate.release_required;
            split.acceptance_eligible = gate.acceptance_eligible;
            insert_or_merge_gate(&mut result, split);
        }
    }
    let mut result = result.into_values().collect::<Vec<_>>();
    result.sort_by_key(gate_execution_order);
    result
}

pub fn coalesce_xtask_test_subsumption(gates: &mut BTreeMap<String, GateSpec>) {
    let full_gate_id = gate_id_for_command(FULL_XTASK_TEST_COMMAND);
    if gates
        .get(&full_gate_id)
        .is_none_or(|gate| gate.command != FULL_XTASK_TEST_COMMAND)
    {
        return;
    }

    let covered_gate_ids = gates
        .iter()
        .filter_map(|(gate_id, gate)| {
            (gate_id != &full_gate_id && default_xtask_test(&gate.command).is_some())
                .then(|| gate_id.clone())
        })
        .collect::<Vec<_>>();
    let mut covered = Vec::with_capacity(covered_gate_ids.len());
    for gate_id in covered_gate_ids {
        if let Some(gate) = gates.remove(&gate_id) {
            covered.push(gate);
        }
    }
    let Some(full_gate) = gates.get_mut(&full_gate_id) else {
        return;
    };
    for gate in covered {
        full_gate.invalidated |= gate.invalidated;
        full_gate.changed_paths.extend(gate.changed_paths);
        full_gate
            .invalidation_reasons
            .extend(gate.invalidation_reasons);
        full_gate.invalidation_reasons.push(format!(
            "semantically_subsumed_gate={};command_digest=sha256:{};coverage=bounded_full_same_package_default_targets",
            gate.gate_id,
            sha256_text(&gate.command)
        ));
    }
    full_gate.changed_paths.sort();
    full_gate.changed_paths.dedup();
    full_gate.invalidation_reasons.sort();
    full_gate.invalidation_reasons.dedup();
}

/// Issue #239: without a runnable full xtask test, filtered xtask tests whose sets
/// nest run once. libtest (no `--exact`) runs, in every test binary of the
/// package, each test whose name contains the filter, so of two simple
/// default-target filters where one is a substring of the other, the longer
/// one's tests are all run by the shorter one, in the same binaries. Each
/// such gate is merged into the gate of the shortest filter its own contains
/// (then the smaller gate id); a gate no other selected filter covers (a
/// narrow change's only filter, or filters that merely overlap) is kept.
fn coalesce_xtask_test_filter_subsumption(gates: &mut BTreeMap<String, GateSpec>, isolated: bool) {
    let filters = gates
        .iter()
        .filter_map(|(gate_id, gate)| {
            // A host-only filter cannot cover a runnable subset in this lane.
            if isolated && crate::gate_executor::seatbelt_cargo_args(&gate.command).is_none() {
                return None;
            }
            simple_default_xtask_test_filter(&gate.command)
                .map(|filter| (gate_id.clone(), filter.to_string()))
        })
        .collect::<Vec<_>>();
    // The covering gate is the minimum over every filter contained in this
    // one (itself included), so it is never covered in turn: containment is
    // transitive and a cover of it would be a smaller one of this gate.
    let moves = filters
        .iter()
        .filter_map(|(gate_id, filter)| {
            let (cover_id, cover_filter) = filters
                .iter()
                .filter(|(_, other)| filter.contains(other.as_str()))
                .min_by(|left, right| (left.1.len(), &left.0).cmp(&(right.1.len(), &right.0)))?;
            (cover_id != gate_id).then(|| (gate_id.clone(), cover_id.clone(), cover_filter.clone()))
        })
        .collect::<Vec<_>>();
    for (gate_id, cover_id, cover_filter) in moves {
        let Some(gate) = gates.remove(&gate_id) else {
            continue;
        };
        let Some(cover) = gates.get_mut(&cover_id) else {
            gates.insert(gate_id, gate);
            continue;
        };
        cover.invalidated |= gate.invalidated;
        cover.changed_paths.extend(gate.changed_paths);
        cover.invalidation_reasons.extend(gate.invalidation_reasons);
        cover.invalidation_reasons.push(format!(
            "semantically_subsumed_gate={};command_digest=sha256:{};subsuming_filter={cover_filter};coverage=libtest_substring_filter_same_package_default_targets",
            gate.gate_id,
            sha256_text(&gate.command)
        ));
        cover.changed_paths.sort();
        cover.changed_paths.dedup();
        cover.invalidation_reasons.sort();
        cover.invalidation_reasons.dedup();
    }
}

enum DefaultXtaskTest<'a> {
    Full,
    Filter(&'a str),
}

fn default_xtask_test(command: &str) -> Option<DefaultXtaskTest<'_>> {
    if command
        .chars()
        .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
        || !is_direct_cargo_invocation(command)
    {
        return None;
    }
    let mut args = command.split(' ').filter(|token| !token.is_empty());
    if args.next() != Some("cargo") || args.next() != Some("test") {
        return None;
    }
    let joined = match args.next()? {
        "--package" | "-p" => false,
        "--package=xtask" | "-pxtask" => true,
        _ => return None,
    };
    let classify = |arg: Option<&str>| match arg {
        None => Argument::End,
        Some("xtask") => Argument::Xtask,
        Some(word)
            if !word.starts_with('-')
                && word.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':' | b'-')
                }) =>
        {
            Argument::Filter
        }
        Some(_) => Argument::Other,
    };
    let first = args.next();
    let second = args.next();
    match default_selection(
        joined,
        classify(first),
        classify(second),
        args.next().is_some(),
    ) {
        Selection::Full => Some(DefaultXtaskTest::Full),
        Selection::FirstFilter => first.map(DefaultXtaskTest::Filter),
        Selection::SecondFilter => second.map(DefaultXtaskTest::Filter),
        Selection::Unsupported => None,
    }
}

pub fn simple_default_xtask_test_filter(command: &str) -> Option<&str> {
    match default_xtask_test(command)? {
        DefaultXtaskTest::Filter(filter) => Some(filter),
        DefaultXtaskTest::Full => None,
    }
}

pub fn is_unfiltered_default_xtask_test(command: &str) -> bool {
    matches!(default_xtask_test(command), Some(DefaultXtaskTest::Full))
}

pub fn gate_execution_order(gate: &GateSpec) -> (u8, u8, u8, std::cmp::Reverse<usize>, u8, String) {
    let test_filter = cargo_test_filter(&gate.command);
    let semantic_feedback_order = u8::from(!gate.impacted_semantic_feedback_eligible);
    let expected_fast_feedback_order = u8::from(gate.estimated_ms > 30_000);
    let feedback_order = u8::from(test_filter.is_none());
    let filter_specificity = test_filter
        .map(|filter| {
            filter
                .split("::")
                .filter(|segment| !segment.is_empty())
                .count()
        })
        .unwrap_or(0);
    let docs_order = match host_gate_id_from_command(&gate.command) {
        Some("doc-index") => 10,
        Some("doc-lint") => 40,
        Some("boundary-policy") => 50,
        _ => 0,
    };
    (
        semantic_feedback_order,
        expected_fast_feedback_order,
        feedback_order,
        std::cmp::Reverse(filter_specificity),
        docs_order,
        gate.gate_id.clone(),
    )
}

pub fn cargo_test_filter(command: &str) -> Option<&str> {
    if !is_cargo_test_command(command) {
        return None;
    }
    let mut parts = command.split_whitespace();
    if parts.next() != Some("cargo") || parts.next() != Some("test") {
        return None;
    }
    while let Some(part) = parts.next() {
        if part == "--" {
            return None;
        }
        if cargo_test_option_takes_value(part) {
            parts.next()?;
            continue;
        }
        if cargo_test_inline_value_option(part) || part.starts_with('-') {
            continue;
        }
        return Some(part);
    }
    None
}

fn cargo_test_option_takes_value(option: &str) -> bool {
    matches!(
        option,
        "--package"
            | "-p"
            | "--exclude"
            | "--features"
            | "-F"
            | "--target"
            | "--target-dir"
            | "--manifest-path"
            | "--jobs"
            | "-j"
            | "--profile"
            | "--test"
            | "--bin"
            | "--example"
            | "--bench"
            | "--color"
            | "--message-format"
            | "--config"
            | "-Z"
    )
}

fn cargo_test_inline_value_option(option: &str) -> bool {
    [
        "--package=",
        "--exclude=",
        "--features=",
        "--target=",
        "--target-dir=",
        "--manifest-path=",
        "--jobs=",
        "--profile=",
        "--test=",
        "--bin=",
        "--example=",
        "--bench=",
        "--color=",
        "--message-format=",
        "--config=",
    ]
    .iter()
    .any(|prefix| option.starts_with(prefix))
        || (option.starts_with("-p") && option != "-p")
        || (option.starts_with("-F") && option != "-F")
        || (option.starts_with("-j") && option != "-j")
        || (option.starts_with("-Z") && option != "-Z")
}

fn shell_path(path: &Path) -> String {
    let value = path_str(path);
    if value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "/._-:".contains(character))
    {
        value
    } else {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
}

pub fn insert_or_merge_gate(gates: &mut BTreeMap<String, GateSpec>, next: GateSpec) {
    match gates.get_mut(&next.gate_id) {
        Some(existing) => {
            existing.invalidated |= next.invalidated;
            existing.changed_paths.extend(next.changed_paths);
            existing
                .invalidation_reasons
                .extend(next.invalidation_reasons);
            existing.changed_paths.sort();
            existing.changed_paths.dedup();
            existing.invalidation_reasons.sort();
            existing.invalidation_reasons.dedup();
        }
        None => {
            gates.insert(next.gate_id.clone(), next);
        }
    }
}

pub fn normalize_gate_command(command: &str, args: &GatePlanInput) -> String {
    let command = command.trim();
    if command.is_empty() || command == "preflight-only" {
        return String::new();
    }
    // This package's process and durability tests contend for one host disk.
    // Put the harness width in the recorded command (and its gate identity).
    if command == "cargo test --package kagiroi_broker" {
        return FULL_BROKER_TEST_COMMAND.to_owned();
    }
    if args.full && is_unfiltered_default_xtask_test(command) {
        return FULL_XTASK_TEST_COMMAND.to_string();
    }
    let command = if command == "docgen doc-index" {
        typed_host_gate_command("doc-index", args)
    } else if command == "check doc-lint" {
        typed_host_gate_command("doc-lint", args)
    } else if command == "check boundary-policy" {
        typed_host_gate_command("boundary-policy", args)
    } else if let Some(gate_id) = command.strip_prefix("host-gate ") {
        typed_host_gate_command(gate_id.trim(), args)
    } else if command.starts_with("autogenesis ") {
        format!("cargo run --package xtask -- {command}")
    } else if command.starts_with("check ") || command.starts_with("docgen ") {
        format!("cargo run --package xtask -- {command}")
    } else {
        command.to_string()
    };
    normalize_dev_loop_default_route(command, args)
}

/// What every merge runs whatever it changes: formatting, the workspace
/// compile, the generated documents and the boundary policy. The exhaustive
/// set (`--full`) adds the development tooling's own package-wide tests to
/// these; a merge runs those only where the impact inventory routes the
/// change to them.
pub fn merge_baseline_commands(args: &GatePlanInput) -> Vec<String> {
    vec![
        "cargo fmt --check".to_string(),
        "cargo check --workspace".to_string(),
        typed_host_gate_command("doc-index", args),
        typed_host_gate_command("doc-lint", args),
        typed_host_gate_command("boundary-policy", args),
    ]
}

pub fn typed_host_gate_command(gate_id: &str, args: &GatePlanInput) -> String {
    let artifact_dir = args.artifact_dir.join("host-gates");
    format!(
        "cargo run --package xtask -- autogenesis host-gate --gate-id {} --artifact-dir {}",
        shell_path(Path::new(gate_id)),
        shell_path(&artifact_dir),
    )
}

fn normalize_dev_loop_default_route(command: String, args: &GatePlanInput) -> String {
    if !command.contains("autogenesis dev-loop") {
        return command;
    }
    let mut command = command;
    if !command_has_flag(&command, "--hotload") {
        command.push_str(" --hotload changed");
    }
    if !command_has_flag(&command, "--hotload-require-guest-receipt") {
        command.push_str(" --hotload-require-guest-receipt");
    }
    if !command_has_flag(&command, "--artifact-dir") {
        command.push_str(&format!(
            " --artifact-dir {}",
            shell_path(&args.artifact_dir.join("dev-loop"))
        ));
    }
    command
}

fn command_has_flag(command: &str, flag: &str) -> bool {
    let inline_prefix = format!("{flag}=");
    command
        .split_whitespace()
        .any(|part| part == flag || part.starts_with(&inline_prefix))
}

pub fn gate_spec_for_command(
    command: &str,
    class: &str,
    baseline_effect: &str,
    path: &str,
    args: &GatePlanInput,
) -> GateSpec {
    let gate_id = gate_id_for_command(command);
    let failure_bucket = failure_bucket_for_command(command, class);
    let process_exit_allowed = process_exit_contract_allowed(command);
    let (expected_artifact_path, expected_artifact_schema) =
        typed_artifact_expectation(command, args);
    GateSpec {
        gate_id: gate_id.clone(),
        label: gate_label_for_id(&gate_id).to_string(),
        command: command.to_string(),
        proof_class: "fast_path_speed_evidence".to_string(),
        failure_bucket,
        impacted_semantic_feedback_eligible: impacted_semantic_feedback_eligible(command),
        estimated_ms: estimated_ms_for_command(command),
        invalidated: true,
        invalidation_reasons: vec![format!(
            "changed_path_class={class};baseline_effect={baseline_effect}"
        )],
        changed_paths: vec![path.to_string()],
        release_required: false,
        acceptance_eligible: true,
        completion_contract: if process_exit_allowed {
            "process_exit".to_string()
        } else {
            "typed_artifact".to_string()
        },
        expected_artifact_path,
        expected_artifact_schema,
        expected_verdict_scope: "development_verification".to_string(),
        expected_evidence_class: "structured_verification".to_string(),
        expected_lane: "local_interactive".to_string(),
        expected_strictness: "non_strict".to_string(),
    }
}

pub fn process_exit_contract_allowed(command: &str) -> bool {
    let command = command.trim();
    if command
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | ';' | '|' | '&' | '>' | '<' | '`'))
        || command.contains("$(")
    {
        return false;
    }
    if command == "out/broker/bin/kagiroi-broker --check-instructions" {
        return true;
    }
    let mut parts = command.split_whitespace();
    matches!(parts.next(), Some("cargo")) && matches!(parts.next(), Some("fmt" | "check"))
}

pub fn is_cargo_test_command(command: &str) -> bool {
    let command = command.trim();
    if command
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | ';' | '|' | '&' | '>' | '<' | '`'))
        || command.contains("$(")
    {
        return false;
    }
    let mut parts = command.split_whitespace();
    matches!(parts.next(), Some("cargo")) && matches!(parts.next(), Some("test"))
}

pub fn typed_artifact_expectation(
    command: &str,
    args: &GatePlanInput,
) -> (Option<String>, Option<String>) {
    let artifact_root = args.artifact_dir.clone();
    if is_cargo_test_command(command) {
        (
            Some(path_str(
                &artifact_root
                    .join("host-tests")
                    .join(format!("{}.json", gate_id_for_command(command))),
            )),
            Some(HOST_TEST_GATE_SCHEMA.to_string()),
        )
    } else if command.contains("autogenesis preflight") {
        (
            Some(path_str(
                &artifact_root.join("preflight/autogenesis-preflight.json"),
            )),
            Some("kagiroi.autogenesis.preflight.v1".to_string()),
        )
    } else if command.contains("autogenesis dev-loop") {
        (
            Some(path_str(
                &artifact_root.join("dev-loop/dev-loop-closeout.json"),
            )),
            Some("kagiroi.autogenesis.dev_loop_closeout.v1".to_string()),
        )
    } else if let Some(gate_id) = host_gate_id_from_command(command) {
        (
            Some(path_str(
                &artifact_root
                    .join("host-gates")
                    .join(host_gate_artifact_filename(gate_id)),
            )),
            Some(HOST_GATE_SCHEMA.to_string()),
        )
    } else {
        (None, None)
    }
}

pub fn host_gate_id_from_command(command: &str) -> Option<&'static str> {
    if let Some(id) = crate::orchestration_suites::command_id(command) {
        return Some(id);
    }
    let requested = command
        .split_whitespace()
        .skip_while(|token| *token != "--gate-id")
        .nth(1)?;
    [
        "doc-index",
        "doc-lint",
        "kernel-source-inventory",
        "boundary-policy",
        "boundary-wiring-development",
        "mac-vz-containerization-controller-static",
        "lean-diagnostic-admission",
        "build-process-custodian-protocol",
        "parallel-workspace",
        "build-source-regular-development",
        "input-proof-regression",
        "build-orchestration",
        "runtime-env-no-rebuild",
    ]
    .into_iter()
    .find(|gate_id| *gate_id == requested)
}

pub fn host_gate_receipt_identity_blocking_reason(
    value: &Value,
    command: &str,
    schema: &str,
) -> Option<&'static str> {
    if schema != HOST_GATE_SCHEMA {
        return None;
    }
    let Some(expected_gate_id) = host_gate_id_from_command(command) else {
        return Some("CHILD_HOST_GATE_PLAN_ID_MISSING");
    };
    if value.get("gate_id").and_then(Value::as_str) != Some(expected_gate_id) {
        return Some("CHILD_HOST_GATE_ID_MISMATCH");
    }
    if value.get("validator").and_then(Value::as_str) != validator_name(expected_gate_id) {
        return Some("CHILD_HOST_GATE_VALIDATOR_MISMATCH");
    }
    if value.get("validator_executed").and_then(Value::as_bool) != Some(true) {
        return Some("CHILD_HOST_GATE_VALIDATOR_NOT_EXECUTED");
    }
    if value.get("typed_schema_valid").and_then(Value::as_bool) != Some(true) {
        return Some("CHILD_HOST_GATE_TYPED_SCHEMA_INVALID");
    }
    let receipt_passed = match (
        value.get("verdict").and_then(Value::as_str),
        value.get("blocked").and_then(Value::as_bool),
    ) {
        (Some("pass"), Some(false)) => true,
        (Some("blocked"), Some(true)) => false,
        _ => return Some("CHILD_HOST_GATE_STATE_MISMATCH"),
    };
    let expected_role = if receipt_passed {
        STRUCTURED_VERIFICATION_RECEIPT_ROLE
    } else {
        DIAGNOSTIC_ROLE
    };
    if value.get("role").and_then(Value::as_str) != Some(expected_role) {
        return Some("CHILD_HOST_GATE_ROLE_MISMATCH");
    }
    None
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExactFeedbackHostGateCommand {
    pub gate_id: &'static str,
    pub artifact_dir: PathBuf,
}

pub fn exact_feedback_host_gate_command(command: &str) -> Option<ExactFeedbackHostGateCommand> {
    let tokens = command.split_ascii_whitespace().collect::<Vec<_>>();
    if tokens.len() != 11
        || tokens[0] != "cargo"
        || tokens[1] != "run"
        || tokens[2] != "--package"
        || tokens[3] != "xtask"
        || tokens[4] != "--"
        || tokens[5] != "autogenesis"
        || tokens[6] != "host-gate"
        || tokens[7] != "--gate-id"
        || tokens[9] != "--artifact-dir"
    {
        return None;
    }
    let gate_id = FEEDBACK_HOST_GATE_IDS
        .iter()
        .copied()
        .find(|candidate| *candidate == tokens[8])?;
    let artifact_dir = PathBuf::from(tokens[10]);
    if artifact_dir.is_absolute()
        || artifact_dir.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    {
        return None;
    }
    Some(ExactFeedbackHostGateCommand {
        gate_id,
        artifact_dir,
    })
}

pub fn gate_id_for_command(command: &str) -> String {
    if let Some(id) = host_gate_id_from_command(command) {
        return match id {
            "doc-index" => "docs-doc-index",
            "doc-lint" => "docs-doc-lint",
            other => other,
        }
        .to_string();
    }
    if command.contains("docgen doc-index") {
        "docs-doc-index".to_string()
    } else if command.contains("check doc-lint") {
        "docs-doc-lint".to_string()
    } else if command.contains("check boundary-policy") {
        "boundary-policy".to_string()
    } else if command.contains("autogenesis dev-loop") {
        "autogenesis-dev-loop".to_string()
    } else if command.contains("cargo fmt") {
        "cargo-fmt".to_string()
    } else if command.contains("cargo check") {
        command_gate_id("cargo-check", command)
    } else if command.contains("cargo test") {
        // Executor relocation does not rename the already-issued semantic
        // gate. The actual command/digest remains in its execution contract.
        let stable = relocated_controller_check_identity(command);
        command_gate_id("cargo-test", stable.as_deref().unwrap_or(command))
    } else {
        format!(
            "gate-{}",
            sha256_json(&json!(command)).trim_start_matches("sha256:")
        )
        .chars()
        .take(17)
        .collect()
    }
}

fn relocated_controller_check_identity(command: &str) -> Option<String> {
    const NEW: &str = "cargo test --package kagiroi_controller_checks --test ";
    let rest = command.strip_prefix(NEW)?;
    let target = rest.split_whitespace().next()?;
    if !matches!(
        target,
        "controller_source_checks" | "controller_compile_inputs" | "controller_gate_inventory"
    ) {
        return None;
    }
    Some(format!(
        "cargo test --package kagiroi_dev_controller --test {rest}"
    ))
}

fn command_gate_id(prefix: &str, command: &str) -> String {
    let digest = sha256_text(command);
    format!("{prefix}-{}", &digest[..12])
}

pub fn gate_label_for_id(gate_id: &str) -> &str {
    match gate_id {
        "parallel-workspace" => "Independent parallel workspace regression gate",
        "docs-doc-index" => "Documentation index gate",
        "docs-doc-lint" => "Documentation lint gate",
        "kernel-source-inventory" => "Kernel source inventory development gate",
        "boundary-policy" => "Boundary policy gate",
        "boundary-wiring-development" => "Boundary wiring development gate",
        "mac-vz-containerization-controller-static" => {
            "Containerization controller static-only contract checks"
        }
        "lean-diagnostic-admission" => "Lean diagnostic host admission gate",
        "build-process-custodian-protocol" => "Build process custodian protocol gate",
        "build-source-regular-development" => "Build source regular guard development gate",
        "input-proof-regression" => "Input producer and rendering verifier host regression gate",
        "autogenesis-dev-loop" => "Autogenesis dev-loop gate",
        "cargo-fmt" => "Rust formatting gate",
        id if id.starts_with("cargo-check-") => "Rust check gate",
        id if id.starts_with("cargo-test-") => "Rust test gate",
        _ => "Mapped verification gate",
    }
}

pub fn failure_bucket_for_command(command: &str, class: &str) -> String {
    if matches!(
        host_gate_id_from_command(command),
        Some("doc-index" | "doc-lint")
    ) || command.contains("docgen")
        || command.contains("doc-lint")
    {
        "docs_governance".to_string()
    } else if matches!(
        host_gate_id_from_command(command),
        Some("kernel-source-inventory" | "boundary-policy" | "boundary-wiring-development")
    ) || command.contains("boundary-policy")
    {
        "exokernel_boundary".to_string()
    } else if command.contains("dev-loop") || class.contains("displayos") {
        "autogenesis_fast_path".to_string()
    } else if matches!(
        host_gate_id_from_command(command),
        Some(
            "mac-vz-containerization-controller-static"
                | "lean-diagnostic-admission"
                | "build-process-custodian-protocol"
                | "parallel-workspace"
                | "build-source-regular-development"
                | "input-proof-regression"
        )
    ) || command.contains("cargo test")
    {
        "host_tests".to_string()
    } else if command.contains("cargo check") {
        "host_build".to_string()
    } else {
        "mapped_verification".to_string()
    }
}

pub fn impacted_semantic_feedback_eligible(command: &str) -> bool {
    impacted_semantic_feedback_selected(command) && estimated_ms_for_command(command) <= 30_000
}

pub fn impacted_semantic_feedback_selected(command: &str) -> bool {
    exact_feedback_host_gate_command(command).is_some()
}

pub fn estimated_ms_for_command(command: &str) -> u64 {
    if host_gate_id_from_command(command) == Some("kernel-source-inventory") {
        5_000
    } else if host_gate_id_from_command(command) == Some("boundary-wiring-development") {
        3_000
    } else if host_gate_id_from_command(command)
        == Some("mac-vz-containerization-controller-static")
    {
        5_000
    } else if host_gate_id_from_command(command) == Some("lean-diagnostic-admission") {
        5_000
    } else if host_gate_id_from_command(command) == Some("build-process-custodian-protocol") {
        15_000
    } else if host_gate_id_from_command(command) == Some("parallel-workspace") {
        5_000
    } else if host_gate_id_from_command(command) == Some("build-source-regular-development") {
        3_000
    } else if host_gate_id_from_command(command) == Some("input-proof-regression") {
        5_000
    } else if host_gate_id_from_command(command) == Some("build-orchestration") {
        5_400_000
    } else if let Some(gate) = crate::fault_matrix_gate::fault_matrix_gate(command) {
        // #160 E11a review 9/11 (§20.5, §21.3): each dedicated gate's
        // measured estimate (see `FAULT_MATRIX_GATES`).
        gate.estimated_ms
    } else if command == "cargo fmt --check" {
        5_000
    } else if command
        == "cargo test --package xtask cmd::boundary_policy::tests -- --test-threads=4"
    {
        120_000
    } else if command.contains("docgen doc-index") {
        15_000
    } else if command.contains("boundary-policy") {
        180_000
    } else if command.contains("doc-lint") {
        10_000
    } else if command.contains("dev-loop") {
        90_000
    } else if command.contains("cargo test") {
        180_000
    } else if command.contains("cargo check") {
        120_000
    } else {
        30_000
    }
}

pub fn gate_value(gate: &GateSpec) -> Value {
    json!({
        "gate_id": gate.gate_id,
        "label": gate.label,
        "command": gate.command,
        "proof_class": gate.proof_class,
        "failure_bucket": gate.failure_bucket,
        "impacted_semantic_feedback_eligible": gate.impacted_semantic_feedback_eligible,
        "estimated_ms": gate.estimated_ms,
        "invalidated": gate.invalidated,
        "changed_paths": gate.changed_paths,
        "invalidation_reasons": gate.invalidation_reasons,
        "cache_reuse_decision": if gate.invalidated { "run" } else { "reuse_previous_schema_valid_artifact_if_digest_matches" },
        "input_digest": sha256_json(&json!({
            "gate_id": gate.gate_id,
            "command": gate.command,
            "impacted_semantic_feedback_eligible": gate.impacted_semantic_feedback_eligible,
            "changed_paths": gate.changed_paths,
            "invalidation_reasons": gate.invalidation_reasons,
        })),
        "completion_contract": gate.completion_contract,
        "expected_artifact": match (&gate.expected_artifact_path, &gate.expected_artifact_schema) {
            (Some(path), Some(schema)) => json!({
                "path": path,
                "schema": schema,
                "verdict_pointer": "/evidence_verdict",
            }),
            _ => Value::Null,
        },
        "expected_verdict_scope": gate.expected_verdict_scope,
        "expected_evidence_class": gate.expected_evidence_class,
        "expected_lane": gate.expected_lane,
        "expected_strictness": gate.expected_strictness,
        "release_required": gate.release_required,
        "release_proof": false,
        "acceptance_eligible": gate.acceptance_eligible,
        "blocking_reason": "not_applicable",
    })
}

pub fn changed_path_gate_mapping(impact: &Value, gates: &[GateSpec]) -> Value {
    let mut by_path = BTreeMap::<String, BTreeSet<String>>::new();
    for gate in gates {
        for path in &gate.changed_paths {
            by_path
                .entry(path.clone())
                .or_default()
                .insert(gate.gate_id.clone());
        }
    }
    let classifications = impact
        .get("classifications")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Value::Array(
        classifications
            .iter()
            .map(|classification| {
                let path = classification
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                json!({
                    "path": path,
                    "class": classification.get("class").cloned().unwrap_or(Value::Null),
                    "baseline_effect": classification.get("baseline_effect").cloned().unwrap_or(Value::Null),
                    "scenario": classification.get("scenario").cloned().unwrap_or(Value::Null),
                    "requires_live": classification.get("requires_live").cloned().unwrap_or(json!(false)),
                    "live_evidence_contract": classification.get("live_evidence_contract").cloned().unwrap_or(Value::Null),
                    "gate_ids": by_path
                        .get(path)
                        .map(|ids| ids.iter().cloned().collect::<Vec<_>>())
                        .unwrap_or_default(),
                    "impact_acceptance_eligible": classification.get("acceptance_eligible").cloned().unwrap_or(json!(false)),
                    "blocking_reason": classification.get("blocking_reason").cloned().unwrap_or(json!("not_applicable")),
                })
            })
            .collect(),
    )
}

pub fn cache_reuse_decisions(gates: &[GateSpec]) -> Value {
    Value::Array(
        gates
            .iter()
            .map(|gate| {
                json!({
                    "gate_id": gate.gate_id,
                    "decision": if gate.invalidated { "run" } else { "reuse" },
                    "reason": if gate.invalidated {
                        gate.invalidation_reasons.join(",")
                    } else {
                        "unchanged_input_digest".to_string()
                    },
                    "estimated_ms": gate.estimated_ms,
                })
            })
            .collect(),
    )
}

pub fn scheduler_plan_value(gates: &[GateSpec]) -> Value {
    let waves = gates
        .iter()
        .filter(|gate| gate.invalidated)
        .enumerate()
        .map(|(index, gate)| {
            json!({
                "wave_id": format!("sequential-{}", index + 1),
                "gate_ids": [gate.gate_id],
                "parallel": false,
                "review_after_each_completion": true,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "scheduler_plan": "sequential repo-global singleflight; identical actions join through BuildFlightBrokerV1",
        "parallel_peak_inflight": 1,
        "waves": waves,
        "declared_execution_matches_runner": true,
        "wait_all_barrier_before_runnable_empty": true,
    })
}

pub fn strict_release_gate_values() -> Vec<Value> {
    [
        (
            "strict-cargo-fmt",
            "cargo fmt --check",
            "host_format",
            30_000,
        ),
        (
            "strict-build-all",
            "cargo run --package xtask -- build-all",
            "host_build",
            240_000,
        ),
        (
            "strict-xtask-test",
            "cargo run --package xtask -- test",
            "host_tests",
            240_000,
        ),
        (
            "strict-doc-index",
            "cargo run --package xtask -- docgen doc-index",
            "docs_governance",
            15_000,
        ),
        (
            "strict-doc-lint",
            "cargo run --package xtask -- check doc-lint",
            "docs_governance",
            10_000,
        ),
        (
            "strict-boundary-policy",
            "cargo run --package xtask -- check boundary-policy",
            "exokernel_boundary",
            180_000,
        ),
    ]
    .iter()
    .map(|(gate_id, command, bucket, estimated_ms)| {
        json!({
            "gate_id": gate_id,
            "command": command,
            "failure_bucket": bucket,
            "estimated_ms": estimated_ms,
            "required_for_release": true,
            "cache_reuse_decision": "not_replaced_by_fast_path",
            "release_proof": false,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable",
        })
    })
    .collect()
}

pub fn is_direct_cargo_invocation(command: &str) -> bool {
    // Gate specifications are split on `;` and normalized before execution. Keep this boundary
    // narrow so non-Cargo validators retain the parent environment they already rely on.
    let command = command.trim();
    if command.is_empty()
        || command
            .chars()
            .any(|character| matches!(character, '\n' | '\r' | ';' | '|' | '&' | '>' | '<' | '`'))
        || command.contains("$(")
    {
        return false;
    }
    command.split_whitespace().next() == Some("cargo")
}

pub fn host_gate_artifact_filename(gate_id: &str) -> String {
    let sanitized = gate_id
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    format!(
        "host-gate-{}.json",
        if sanitized.is_empty() {
            "unknown"
        } else {
            sanitized.as_str()
        }
    )
}

pub fn validator_name(gate_id: &str) -> Option<&'static str> {
    if let Some(script) = crate::orchestration_suites::script(gate_id) {
        return Some(script);
    }
    match gate_id {
        "doc-index" => Some("doc_governance::docgen_doc_index"),
        "doc-lint" => Some("doc_governance::check_doc_lint"),
        "kernel-source-inventory" => {
            Some("boundary_policy::check_kernel_source_inventory_development")
        }
        "boundary-policy" => Some("boundary_policy::run"),
        "boundary-wiring-development" => Some("boundary_policy::check_boundary_wiring_development"),
        "mac-vz-containerization-controller-static" => {
            Some("kagiroi_mac_vz_containerization_controller_static_only")
        }
        "lean-diagnostic-admission" => Some("kagiroi_lean_diagnostic_admission_test"),
        // Validator names are stable gate artifact identifiers shared with the
        // native feedback reconciliation (tools/kagiroi_broker feedback::reconcile);
        // the commands behind them changed at the standard-entry switch.
        "build-process-custodian-protocol" => Some("kagiroi_build_process_custodian_protocol_test"),
        "parallel-workspace" => Some("kagiroi_parallel_workspace_test"),
        "build-source-regular-development" => Some("kagiroi_build_source_regular_guard_test"),
        "input-proof-regression" => Some("kagiroi_input_producer_and_render_verifier_tests"),
        "build-orchestration" => Some("broker_install_storage_and_workspace_regression"),
        "runtime-env-no-rebuild" => Some("diagnosticsos_runtime_env_no_rebuild"),
        _ => None,
    }
}

/// What the controller observed at a gate's expected typed artifact path.
#[derive(Clone, Debug)]
pub enum ChildArtifactObservation {
    /// The path is not a regular file.
    Missing,
    /// The file exists but could not be read as one JSON document.
    Unreadable,
    /// The parsed document and its `sha256:` digest.
    Loaded { value: Value, digest: String },
}

pub struct ChildExecutionInput<'a> {
    pub gate: &'a Value,
    pub plan_input_digest: &'a str,
    pub producer_run_id: &'a str,
    pub execution_nonce: &'a str,
    pub preexisting_artifact_digest: Option<&'a str>,
    pub expected_source_generation: &'a str,
    pub observed_source_generation: &'a str,
    pub process_executed: bool,
    pub process_success: bool,
    pub process_code: Option<i32>,
    pub deadline_exceeded: bool,
    pub output_limit_exceeded: bool,
    pub cleanup_complete: bool,
    pub process_group_survived_leader_exit: bool,
    pub process_group_quiescent: bool,
    pub stdout: &'a [u8],
    pub stderr: &'a [u8],
    pub launch_error: Option<&'a str>,
    /// Set when the cycle isolates candidate execution.
    pub candidate_execution: Option<&'static str>,
    /// The isolated copy still held its tree after the gate.
    pub isolated_tree_kept: bool,
}

pub fn child_execution_verdict_value<F>(
    input: ChildExecutionInput<'_>,
    load_child_artifact: F,
) -> Value
where
    F: FnOnce(&Path) -> ChildArtifactObservation,
{
    let gate_id = input
        .gate
        .get("gate_id")
        .and_then(Value::as_str)
        .unwrap_or("unknown-gate");
    let command = input
        .gate
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let completion_contract = input
        .gate
        .get("completion_contract")
        .and_then(Value::as_str)
        .unwrap_or("invalid");
    let expected_scope = input
        .gate
        .get("expected_verdict_scope")
        .and_then(Value::as_str)
        .unwrap_or("development_verification");
    let expected_evidence_class = input
        .gate
        .get("expected_evidence_class")
        .and_then(Value::as_str)
        .unwrap_or("structured_verification");
    let expected_lane = input
        .gate
        .get("expected_lane")
        .and_then(Value::as_str)
        .unwrap_or("local_interactive");
    let expected_strictness = input
        .gate
        .get("expected_strictness")
        .and_then(Value::as_str)
        .unwrap_or("non_strict");
    let mut child_artifact = None;
    let mut child_evidence_verdict = None;

    let blocking_reason = if input.observed_source_generation != input.expected_source_generation {
        "STALE_SOURCE_GENERATION"
    } else if input.candidate_execution == Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE) {
        CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
    } else if input.candidate_execution.is_some() && !input.isolated_tree_kept {
        ISOLATED_CANDIDATE_TREE_CHANGED_REASON
    } else if input.process_group_survived_leader_exit {
        "CHILD_PROCESS_GROUP_SURVIVED_LEADER_EXIT"
    } else if !input.process_group_quiescent {
        "CHILD_PROCESS_GROUP_CLEANUP_INCOMPLETE"
    } else if input.deadline_exceeded {
        if input.cleanup_complete {
            "CHILD_PROCESS_DEADLINE_EXCEEDED"
        } else {
            "CHILD_PROCESS_TIMEOUT_CLEANUP_INCOMPLETE"
        }
    } else if input.output_limit_exceeded {
        "CHILD_OUTPUT_LIMIT_EXCEEDED"
    } else if let Some(_error) = input.launch_error {
        "CHILD_PROCESS_LAUNCH_FAILED"
    } else if completion_contract == "process_exit" {
        if !process_exit_contract_allowed(command) {
            "PROCESS_EXIT_CONTRACT_NOT_ALLOWLISTED"
        } else if !input.process_executed || !input.process_success {
            "CHILD_PROCESS_EXIT_FAILED"
        } else {
            "not_applicable"
        }
    } else if completion_contract == "typed_artifact" {
        let expected_path = input
            .gate
            .pointer("/expected_artifact/path")
            .and_then(Value::as_str);
        let expected_schema = input
            .gate
            .pointer("/expected_artifact/schema")
            .and_then(Value::as_str);
        match (expected_path, expected_schema) {
            (Some(path), Some(schema)) => match load_child_artifact(Path::new(path)) {
                ChildArtifactObservation::Missing => "CHILD_TYPED_ARTIFACT_MISSING",
                observed => {
                    let path = Path::new(path);
                    let loaded_artifact = match observed {
                        ChildArtifactObservation::Loaded { value, digest } => Ok((value, digest)),
                        _ => Err(()),
                    };
                    child_artifact = loaded_artifact.as_ref().ok().map(|(_, digest)| {
                        json!({
                            "path": path_str(path),
                            "schema": schema,
                            "sha256": digest,
                        })
                    });
                    let artifact_reused = input.preexisting_artifact_digest.is_some_and(|before| {
                        child_artifact
                            .as_ref()
                            .and_then(|artifact| artifact.get("sha256"))
                            .and_then(Value::as_str)
                            == Some(before)
                    });
                    if artifact_reused {
                        "CHILD_TYPED_ARTIFACT_NOT_REFRESHED"
                    } else {
                        match loaded_artifact.map(|(value, _)| value) {
                            Err(_) => "CHILD_TYPED_ARTIFACT_MALFORMED",
                            Ok(value)
                                if value.get("schema").and_then(Value::as_str) != Some(schema) =>
                            {
                                "CHILD_TYPED_ARTIFACT_SCHEMA_MISMATCH"
                            }
                            Ok(value) => {
                                if let Some(reason) = host_gate_receipt_identity_blocking_reason(
                                    &value, command, schema,
                                ) {
                                    reason
                                } else {
                                    let raw_verdict = value.pointer("/evidence_verdict");
                                    match raw_verdict
                                        .and_then(|raw| validate_evidence_verdict_v1(raw).ok())
                                    {
                                        None if raw_verdict.is_none() => {
                                            "CHILD_EVIDENCE_VERDICT_MISSING_OR_MALFORMED"
                                        }
                                        None => "CHILD_EVIDENCE_VERDICT_INVALID",
                                        Some(verdict) => {
                                            let observed_subject_digest =
                                                artifact_subject_digest(&value);
                                            if verdict.schema != EVIDENCE_VERDICT_V1_SCHEMA {
                                                "CHILD_EVIDENCE_VERDICT_SCHEMA_MISMATCH"
                                            } else if verdict.producer_schema != schema {
                                                "CHILD_PRODUCER_SCHEMA_MISMATCH"
                                            } else if value.get("run_id").and_then(Value::as_str)
                                                != Some(verdict.producer_run_id.as_str())
                                            {
                                                "CHILD_PRODUCER_RUN_ID_MISMATCH"
                                            } else if schema == HOST_GATE_SCHEMA
                                                && (value.get("verdict").and_then(Value::as_str)
                                                    != Some(verdict.verdict.as_str())
                                                    || value.get("status").and_then(Value::as_str)
                                                        != Some(verdict.status.as_str())
                                                    || value
                                                        .get("blocked")
                                                        .and_then(Value::as_bool)
                                                        != Some(verdict.blocked)
                                                    || value
                                                        .get("acceptance_eligible")
                                                        .and_then(Value::as_bool)
                                                        != Some(verdict.acceptance_eligible)
                                                    || value
                                                        .get("release_proof")
                                                        .and_then(Value::as_bool)
                                                        != Some(verdict.release_proof)
                                                    || value.get("role").and_then(Value::as_str)
                                                        != Some(verdict.role.as_str())
                                                    || value
                                                        .get("blocking_reason")
                                                        .and_then(Value::as_str)
                                                        != Some(verdict.blocking_reason.as_str()))
                                            {
                                                "CHILD_HOST_GATE_STATE_MISMATCH"
                                            } else if verdict.execution_nonce
                                                != input.execution_nonce
                                            {
                                                "CHILD_EXECUTION_NONCE_MISMATCH"
                                            } else if verdict.subject_digest
                                                != observed_subject_digest
                                            {
                                                "CHILD_SUBJECT_DIGEST_MISMATCH"
                                            } else if verdict.source_generation
                                                != input.expected_source_generation
                                            {
                                                "STALE_CHILD_SOURCE_GENERATION"
                                            } else if verdict.verdict_scope != expected_scope {
                                                "CHILD_EVIDENCE_VERDICT_SCOPE_MISMATCH"
                                            } else if verdict.evidence_class
                                                != expected_evidence_class
                                            {
                                                "CHILD_EVIDENCE_CLASS_MISMATCH"
                                            } else if verdict.lane != expected_lane {
                                                "CHILD_EVIDENCE_LANE_MISMATCH"
                                            } else if verdict.strictness != expected_strictness {
                                                "CHILD_EVIDENCE_STRICTNESS_MISMATCH"
                                            } else if schema == HOST_TEST_GATE_SCHEMA
                                                && if verdict.verdict != "pass" || verdict.blocked {
                                                    verdict.role != DIAGNOSTIC_ROLE
                                                } else {
                                                    verdict.role
                                                        != STRUCTURED_VERIFICATION_RECEIPT_ROLE
                                                }
                                            {
                                                "CHILD_EVIDENCE_ROLE_MISMATCH"
                                            } else {
                                                child_evidence_verdict =
                                                    serde_json::to_value(&verdict).ok();
                                                if verdict.verdict != "pass" || verdict.blocked {
                                                    if verdict.status != "awaiting_review"
                                                        || verdict.acceptance_eligible
                                                        || verdict.release_proof
                                                        || verdict.blocking_reason
                                                            == "not_applicable"
                                                    {
                                                        "CHILD_EVIDENCE_VERDICT_INVALID"
                                                    } else if !input.process_executed
                                                        || !input.process_success
                                                    {
                                                        "CHILD_PROCESS_EXIT_FAILED"
                                                    } else {
                                                        "CHILD_TYPED_ARTIFACT_BLOCKED"
                                                    }
                                                } else if verdict.status != "done"
                                                    || !verdict.acceptance_eligible
                                                    || verdict.release_proof
                                                    || verdict.role == DIAGNOSTIC_ROLE
                                                    || verdict.blocking_reason != "not_applicable"
                                                {
                                                    "CHILD_EVIDENCE_VERDICT_INVALID"
                                                } else if !input.process_executed
                                                    || !input.process_success
                                                {
                                                    "CHILD_PROCESS_EXIT_FAILED"
                                                } else {
                                                    "not_applicable"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            },
            _ => "CHILD_TYPED_ARTIFACT_EXPECTATION_MISSING",
        }
    } else {
        "CHILD_COMPLETION_CONTRACT_INVALID"
    };
    let accepted = blocking_reason == "not_applicable";
    let command_digest = format!("sha256:{}", sha256_text(command));
    let stdout_digest = format!(
        "sha256:{}",
        sha256_text(&String::from_utf8_lossy(input.stdout))
    );
    let stderr_digest = format!(
        "sha256:{}",
        sha256_text(&String::from_utf8_lossy(input.stderr))
    );
    let subject_digest = child_execution_subject_digest_v1(
        input.producer_run_id,
        input.execution_nonce,
        None,
        gate_id,
        &command_digest,
        input.plan_input_digest,
        completion_contract,
        input.expected_source_generation,
        input.process_code,
        input.process_success,
        input.deadline_exceeded,
        input.cleanup_complete,
        input.process_group_survived_leader_exit,
        input.process_group_quiescent,
        child_artifact
            .as_ref()
            .and_then(|artifact| artifact.get("sha256"))
            .and_then(Value::as_str),
        child_evidence_verdict
            .as_ref()
            .and_then(|verdict| verdict.get("subject_digest"))
            .and_then(Value::as_str),
        &stdout_digest,
        &stderr_digest,
    );
    let subject_digest = bind_candidate_execution_v1(&subject_digest, input.candidate_execution);
    let mut verdict = json!({
        "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
        "producer_run_id": input.producer_run_id,
        "execution_nonce": input.execution_nonce,
        "subject_digest": subject_digest,
        "work_item_id": null,
        "gate_id": gate_id,
        "command_digest": command_digest,
        "plan_input_digest": input.plan_input_digest,
        "completion_contract": completion_contract,
        "evidence_class": completion_contract,
        "expected_verdict_scope": expected_scope,
        "lane": "local_interactive",
        "strictness": "non_strict",
        "source_generation": input.expected_source_generation,
        "process_exit_code": input.process_code,
        "process_exit_success": input.process_success,
        "deadline_exceeded": input.deadline_exceeded,
        "timeout_cleanup_complete": input.cleanup_complete,
        "process_group_survived_leader_exit": input.process_group_survived_leader_exit,
        "process_group_quiescent": input.process_group_quiescent,
        "child_artifact": child_artifact,
        "child_evidence_verdict": child_evidence_verdict,
        "stdout_digest": stdout_digest,
        "stderr_digest": stderr_digest,
        "verdict": if accepted { "pass" } else { "blocked" },
        "status": if accepted { "done" } else { "awaiting_review" },
        "blocked": !accepted,
        "acceptance_eligible": accepted,
        "release_proof": false,
        "role": if accepted { "child_execution_verdict" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": blocking_reason,
    });
    if let Some(execution) = input.candidate_execution {
        verdict["candidate_execution"] = json!(execution);
    }
    verdict
}

pub fn artifact_subject_digest(value: &Value) -> String {
    let mut subject = value.clone();
    if let Some(object) = subject.as_object_mut() {
        object.remove("evidence_verdict");
        object.remove("typed_schema_valid");
        object.remove("typed_failure_reason");
    }
    sha256_json(&subject)
}

pub(crate) fn sha256_text(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!("{digest:x}")
}

pub(crate) fn sha256_json(value: &Value) -> String {
    format!("sha256:{}", sha256_text(&value.to_string()))
}

pub(crate) fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
#[path = "gate_plan_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "cross_package_inputs_tests.rs"]
mod cross_package_inputs;
