//! Command-line contract used by xtask and the standalone development controller.
use clap::Args;
use std::path::PathBuf;

#[derive(Clone, Debug, Args)]
pub struct DevelopmentCycleArgs {
    /// Select gates from the current working-tree delta.
    #[arg(long)]
    pub changed: bool,
    /// Git base revision used for impact selection.
    #[arg(long = "base", default_value = "HEAD")]
    pub base: String,
    /// Product goal SSOT containing the active execution-goal pointer.
    #[arg(long = "goal", value_name = "PATH", default_value = "docs/goal.md")]
    pub goal: PathBuf,
    /// Development-cycle artifact directory.
    #[arg(
        long = "artifact-dir",
        value_name = "DIR",
        default_value = "out/reactor/development-cycle-v1"
    )]
    pub artifact_dir: PathBuf,
    /// Optional persistent target session descriptor.
    #[arg(long = "target", value_name = "PATH")]
    pub target: Option<PathBuf>,
    /// Start a persistent target when a live-required change has no healthy target.
    #[arg(long = "ensure-target")]
    pub ensure_target: bool,
    /// Enforce the complete merge gate inventory in this cycle before its live phase.
    #[arg(
        long,
        requires = "changed",
        conflicts_with = "isolated_candidate_execution"
    )]
    pub merge_gates: bool,
    /// Report pre-execution coverage gaps separately for a local merge.
    #[arg(long, hide = true, requires_all = ["merge_gates", "ensure_target"], conflicts_with_all = ["strict", "plan_only", "no_live", "allow_blocked_exit_zero", "target"])]
    pub local_merge_warnings: bool,
    /// Private scheduler rendezvous for this invocation, requested only at the live phase.
    #[arg(long, hide = true, requires = "ensure_target", conflicts_with_all = ["no_live", "plan_only", "isolated_candidate_execution"])]
    pub guest_slot_ticket: Option<String>,
    /// Baseline restored by the live fast path.
    #[arg(long = "baseline", default_value = "dawn-ready")]
    pub baseline: String,
    /// Dev-hotload strategy for service-local changes.
    #[arg(long = "hotload", default_value = "changed")]
    pub hotload: String,
    /// Write the deterministic plan without executing invalidated gates.
    #[arg(long = "plan-only")]
    pub plan_only: bool,
    /// Disable live verification even when impact classification requires it.
    #[arg(long = "no-live")]
    pub no_live: bool,
    /// Apply cleanup only to dead target resources with a matching owner manifest.
    /// Without this flag the cycle performs a read-only orphan scan.
    #[arg(long = "apply-owned-orphan-cleanup")]
    pub apply_owned_orphan_cleanup: bool,
    /// Compatibility flag; normal development-cycle execution is fail-closed by default.
    #[arg(long)]
    pub strict: bool,
    /// Diagnostic-only escape hatch: keep a typed blocked artifact but return exit zero.
    /// This never changes the artifact verdict and is ignored when --strict is present.
    #[arg(long = "allow-blocked-exit-zero")]
    pub allow_blocked_exit_zero: bool,
    /// Run candidate-executing gates isolated instead of on the host: direct
    /// `cargo test|check` gates in the Rust/Cargo Seatbelt domain on a private
    /// copy of the index tree; any other gate is blocked as not isolatable.
    /// Used with the checkout's sealed base-built xtask when the working tree
    /// holds a candidate applied as data. No host fallback.
    #[arg(long = "isolated-candidate-execution", value_enum)]
    pub isolated_candidate_execution: Option<CandidateExecution>,
    /// Execute every planned gate even when this lane already recorded a
    /// pass of it on the same source generation (no same-lane gate reuse).
    #[arg(long = "no-gate-reuse")]
    pub no_gate_reuse: bool,
}

/// Isolated candidate gate execution (`--isolated-candidate-execution`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum CandidateExecution {
    /// Direct cargo test|check gates in the Rust/Cargo Seatbelt domain.
    SeatbeltCargo,
}
