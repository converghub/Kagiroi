//! Existing cycle contract compiled without the xtask command/application graph.
//! Source-shared modules retain their existing verifier and receipt semantics.
use crate::cli::*;
use crate::paths::out_paths;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[path = "../../../xtask/src/cmd/autogenesis/artifact.rs"]
mod artifact;
#[path = "../../../xtask/src/cmd/autogenesis/shared_constants.rs"]
mod constants;
#[path = "../../../xtask/src/cmd/autogenesis/development_cycle.rs"]
mod development_cycle;
#[path = "../../../xtask/src/cmd/autogenesis/gate_plan.rs"]
mod gate_plan;
#[path = "../../../xtask/src/cmd/autogenesis/goal_current.rs"]
mod goal_current;
#[path = "../../../xtask/src/cmd/autogenesis/host_gate.rs"]
mod host_gate;
#[path = "../../../xtask/src/cmd/autogenesis/impact.rs"]
mod impact;
#[path = "../../../xtask/src/cmd/autogenesis/impact_inputs.rs"]
mod impact_inputs;
use crate::worker::run_preflight;
use artifact::*;
use constants::*;
pub(crate) use development_cycle::run_development_cycle;
use development_cycle::workspace_generation;
use impact::*;
use impact_inputs::*;

pub(super) fn scenario_selection_report_value(impact: &Value, requested: &str) -> Value {
    kagiroi_gate_plan_report::scenario_selection_report_value(impact, requested)
}

pub(super) fn baseline_invalidation_from_impact_engine_value(impact: &Value) -> Value {
    kagiroi_gate_plan_report::baseline_invalidation_value(
        impact,
        &git_provenance_from_sources(&[impact]),
    )
}

/// The standalone controller runs live operations in the verified xtask worker.
fn run_dev_loop_with_cycle_gates(
    args: &DevLoopArgs,
    _in_process_gates: Option<(&Value, &Path)>,
) -> Result<()> {
    // The worker CLI has no gate-receipt handoff. Its own dev-loop produces the
    // raw closeout and refuses paths that need a gate it could not verify.
    crate::worker::run_dev_loop(args)
}

// The small controller has no live selector. A missing hint preserves
// the launcher's conservative standalone preparation.
#[cfg(unix)]
fn guest_preparations(_impact: &Value) -> Value {
    Value::Null
}

/// Live paths are selected only by the worker, against each requirement's own
/// target. Without a preselection here the cycle skips no requirement.
fn dev_loop_live_preselection(
    args: &DevLoopArgs,
    _git: &Value,
    _in_process_gates: Option<(&Value, &Path)>,
    _merge_generation: Option<&str>,
) -> Value {
    json!({
        "scenario": args.scenario,
        "path": "not_selected",
        "preselection": true,
        "target_started": false,
        "structurally_unsupported": false,
        "release_proof": false,
        "acceptance_eligible": false,
        "blocking_reason": "LIVE_PRESELECTION_UNAVAILABLE_IN_CONTROLLER",
    })
}

pub(crate) fn run_gate_plan(args: &crate::cli::GatePlanArgs) -> Result<()> {
    gate_plan::run_gate_plan(args)
}
pub(crate) fn run_goal_current(args: &crate::cli::GoalCurrentArgs) -> Result<()> {
    goal_current::run_goal_current(args)
}
pub(crate) fn run_impact(args: &crate::cli::ImpactArgs) -> Result<()> {
    impact::run_impact(args)
}
mod schema {
    pub(crate) use autogenesis_core::schema::*;
}
pub(crate) mod target_run {
    pub(super) use crate::worker::{
        reclaim_dead_target_owned_resources, target_owner_manifest_classification,
    };
}
pub(crate) mod target_runtime {
    pub(super) use crate::target_files::*;
}

pub(crate) fn controller_host_gate(args: &crate::cli::HostGateArgs) -> Result<()> {
    use autogenesis_core::gate_executor::{ExecutorKind, host_executor_kind};
    match host_executor_kind(&args.gate_id).map_err(|reason| anyhow::anyhow!(reason))? {
        ExecutorKind::ControllerHostGate => {
            let root = crate::env::env_utils::try_workspace_root()?;
            // The spawning parent already borrowed HostGate. Adoption neither
            // requests another root nor adds another host budget charge.
            let _admission = kagiroi_broker::host_admission::adopt_parent_from_inherited_fd(&root)
                .context("CONTROLLER_HOST_GATE_ADMISSION_HANDOFF_INVALID")?;
            host_gate::run_host_gate(&args.gate_id, &args.artifact_dir, args.strict)
        }
        ExecutorKind::VerifiedXtaskWorker => crate::worker::worker_host_gate(args),
        _ => bail!("CONTROLLER_HOST_GATE_EXECUTOR_INVALID"),
    }
}

fn state_domain_specs() -> &'static [(&'static str, &'static str)] {
    &[
        ("boot", "DiagnosticsOS"),
        ("faults", "DiagnosticsOS"),
        ("scheduler", "KernelStateBridge"),
        ("memory", "KernelStateBridge"),
        ("capabilities", "CapabilityRegistry"),
        ("process", "OrchestratorOS"),
        ("libos", "OrchestratorOS"),
        ("display", "DisplayOS"),
        ("input", "DisplayOS"),
        ("storage", "StorageOS"),
        ("network", "NetworkOS"),
        ("diagnostics", "DiagnosticsOS"),
        ("resident", "ResidentIntelligence"),
        ("evidence.frontier", "DiagnosticsOS"),
        ("action.frontier", "OrchestratorOS"),
    ]
}

// QEMU children belong to the verified live worker, never to this controller.
// An unreaped worker child therefore remains conservatively live here.
fn process_is_live(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    (unsafe { libc::kill(pid, 0) == 0 })
        || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}
