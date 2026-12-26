// CLI values share the original DevelopmentCycle grammar.
use clap::Args;
use std::path::PathBuf;

#[path = "../../../xtask/src/cmd/autogenesis/development_cycle_cli.rs"]
mod development_cycle_cli;
pub use development_cycle_cli::{CandidateExecution, DevelopmentCycleArgs};

#[derive(Clone, Debug, Args)]
pub struct GoalCurrentArgs {
    /// Product goal SSOT containing the explicit active execution-goal pointer.
    #[arg(long = "goal", value_name = "PATH", default_value = "docs/goal.md")]
    pub goal: PathBuf,
    /// GoalCurrentV1 output path.
    #[arg(
        long = "out",
        value_name = "PATH",
        default_value = "out/reactor/development-cycle-v1/goal-current.json"
    )]
    pub out: PathBuf,
    /// Exit nonzero unless both product and execution goal projections are complete.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct HostGateArgs {
    /// Stable host gate id: doc-index, doc-lint,
    /// boundary-policy, boundary-wiring-development,
    /// kernel-source-inventory (raw source, macro and backflow checks only),
    /// mac-vz-containerization-controller-static (refusals of the boundary VM launcher),
    /// lean-diagnostic-admission (host checks only; no Lean/runtime execution),
    /// build-process-custodian-protocol, parallel-workspace, build-orchestration, or
    /// runtime-env-no-rebuild.
    #[arg(long = "gate-id")]
    pub gate_id: String,
    /// Directory receiving the typed host-gate receipt.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/host-gates"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero after writing a blocked receipt.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct PreflightArgs {
    /// Autogenesis mode being prepared.
    #[arg(long = "mode", default_value = "fast-interactive")]
    pub mode: String,
    /// Optional target session descriptor to validate.
    #[arg(long = "target", value_name = "PATH")]
    pub target: Option<PathBuf>,
    /// Baseline phase expected by the fast loop.
    #[arg(long = "baseline", default_value = "dawn-ready")]
    pub baseline: String,
    /// Artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/preflight"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero unless the fast path is fully ready.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct DevLoopArgs {
    /// Recompute a standalone scenario's changes against this full ancestor commit.
    #[arg(long, value_name = "OID", conflicts_with = "hotload_service")]
    pub base_commit: Option<String>,
    /// Optional target session descriptor to reuse.
    #[arg(long = "target", value_name = "PATH")]
    pub target: Option<PathBuf>,
    /// Start a persistent target when --target is missing or unhealthy.
    #[arg(long = "ensure-target")]
    pub ensure_target: bool,
    /// Baseline phase restored before verification.
    #[arg(long = "baseline", default_value = "dawn-ready")]
    pub baseline: String,
    /// Scenario whose live check runs.
    #[arg(long = "scenario", default_value = "boot-to-dawn-screen")]
    pub scenario: String,
    /// Artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/review/v3.4/self-improve-1"
    )]
    pub artifact_dir: PathBuf,
    /// Dev-hotload strategy for speed-path iteration.
    #[arg(long = "hotload", default_value = "off")]
    pub hotload: String,
    /// Explicit service to build as a dev-hotload capsule.
    #[arg(long = "hotload-service", value_name = "SERVICE")]
    pub hotload_service: Option<String>,
    /// Accept only a receipt the guest wrote in this run; without it the loop stays blocked.
    #[arg(long = "hotload-require-guest-receipt")]
    pub hotload_require_guest_receipt: bool,
    /// Exit nonzero unless the live check is accepted.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct ImpactArgs {
    /// Git base revision used to compute changed paths.
    #[arg(long = "base", default_value = "HEAD")]
    pub base: String,
    /// Impact artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/impact"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero unless path classification and minimal verification are complete.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct GatePlanArgs {
    /// A short development sample, the gates a merge needs for this change,
    /// or the exhaustive local gate set.
    #[arg(long, value_parser = ["development", "merge", "exhaustive"])]
    pub verification_stage: Option<String>,
    /// Git base revision used to compute changed paths.
    #[arg(long = "base", default_value = "HEAD")]
    pub base: String,
    /// Optional persistent target descriptor bound into typed Autogenesis child gates.
    #[arg(long = "target", value_name = "PATH")]
    pub target: Option<PathBuf>,
    /// Add the complete local gate set instead of only impact-selected gates.
    #[arg(long)]
    pub full: bool,
    /// Gate-plan artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/gate-plan"
    )]
    pub artifact_dir: PathBuf,
    /// Execute invalidated gates after writing the deterministic plan.
    #[arg(long = "run-invalidated")]
    pub run_invalidated: bool,
    /// Exit nonzero unless the plan is complete and executed invalidated gates pass.
    #[arg(long)]
    pub strict: bool,
    /// Execute candidate-executing gates isolated (see `dev`).
    #[arg(long = "isolated-candidate-execution", value_enum)]
    pub isolated_candidate_execution: Option<CandidateExecution>,
}
