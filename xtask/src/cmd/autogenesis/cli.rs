use super::*;

#[derive(Clone, Debug, Subcommand)]
pub enum AutogenesisCommand {
    /// Run one source-generation-bound local development cycle.
    Dev(DevelopmentCycleArgs),
    /// Project the product goal and active execution goal into a typed current-goal artifact.
    #[command(name = "goal-current")]
    GoalCurrent(GoalCurrentArgs),
    /// Run one typed, source-generation-bound local host verification gate.
    #[command(name = "host-gate")]
    HostGate(HostGateArgs),
    /// Print the checkout this process resolved and what it derives from it
    /// (diagnostic; #195 relocation check).
    #[command(name = "workspace-context", hide = true)]
    WorkspaceContext,
    /// Check whether the Autogenesis fast path is ready for this workspace.
    Preflight(PreflightArgs),
    /// Start a target and run one live check on it.
    DevLoop(DevLoopArgs),
    /// Classify changed paths into minimal scenarios and baseline invalidation.
    Impact(ImpactArgs),
    /// Plan or run only the invalidated build/test/verify gates.
    #[command(name = "gate-plan")]
    GatePlan(GatePlanArgs),
    /// Start, stop or reclaim the QEMU target that the live check runs on.
    #[command(subcommand)]
    Target(TargetCommand),
}

#[path = "development_cycle_cli.rs"]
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

#[derive(Clone, Debug, Subcommand)]
pub enum TargetCommand {
    /// Build the Kernel and start a QEMU target for the live check.
    Start(TargetStartArgs),
    /// Stop or close a target session.
    Stop(TargetStopArgs),
    /// Reclaim the owned RAM and vmstate of a target whose process is gone.
    Reclaim(TargetReclaimArgs),
}

#[derive(Clone, Debug, Args)]
pub struct TargetStartArgs {
    /// QEMU controller profile.
    #[arg(long, default_value = "qemu-aarch64-virt")]
    pub profile: String,
    /// Snapshot backend used by the fast target.
    #[arg(long = "snapshot-backend", default_value = "qmp-snapshot-job")]
    pub snapshot_backend: String,
    /// Baseline phase snapshotted after target start.
    #[arg(long = "baseline-phase", default_value = "dawn-ready")]
    pub baseline_phase: String,
    /// Artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/live-target"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero unless a verified live target is attached.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct TargetStopArgs {
    /// Target session descriptor.
    #[arg(long, value_name = "PATH")]
    pub target: PathBuf,
    /// Artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/live-target"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero unless shutdown receipt is live.
    #[arg(long)]
    pub strict: bool,
}

#[derive(Clone, Debug, Args)]
pub struct TargetReclaimArgs {
    /// Target session descriptor whose process is no longer live.
    #[arg(long, value_name = "PATH")]
    pub target: PathBuf,
    /// Artifact directory for the reclaim receipt.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/target-reclaim"
    )]
    pub artifact_dir: PathBuf,
    /// Exit nonzero unless the owned resources were reclaimed.
    #[arg(long)]
    pub strict: bool,
}

/// The checkout this process resolved at run time and the paths and
/// identities it derives from it: the cargo target and home, the checkout
/// broker's source generation and the Git head. A diagnostic of the tool's
/// relocation (#195); it grants nothing.
fn run_workspace_context() -> Result<()> {
    let root = crate::env::env_utils::try_workspace_root()?;
    let report = json!({
        "schema": "kagiroi.xtask.workspace_context.v1",
        "root": root,
        "cargo_target_dir": crate::paths::out_paths::resolve_cargo_target_dir(),
        "cargo_home": std::env::var_os("CARGO_HOME").map(PathBuf::from),
        "source_generation": super::development_cycle::workspace_generation()?,
        "git_head": super::artifact::capture("git", &["rev-parse", "HEAD"])?.trim(),
        // Where the context came from (descriptor or the retained legacy
        // start directory) and its bindings (#239 K3-2b).
        "source_context": crate::env::workspace_context::context()
            .map(|context| context.summary())
            .map_err(|reason| anyhow::anyhow!("XTASK_WORKSPACE_ROOT_UNRESOLVED: {reason}"))?,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}

pub fn run(command: AutogenesisCommand) -> Result<()> {
    match command {
        AutogenesisCommand::Dev(args) => run_development_cycle(&args),
        AutogenesisCommand::GoalCurrent(args) => run_goal_current(&args),
        AutogenesisCommand::HostGate(args) => {
            run_host_gate(&args.gate_id, &args.artifact_dir, args.strict)
        }
        AutogenesisCommand::WorkspaceContext => run_workspace_context(),
        AutogenesisCommand::Preflight(args) => run_preflight(&args),
        AutogenesisCommand::DevLoop(args) => run_dev_loop(&args),
        AutogenesisCommand::Impact(args) => run_impact(&args),
        AutogenesisCommand::GatePlan(args) => run_gate_plan(&args),
        AutogenesisCommand::Target(command) => run_target(&command),
    }
}
