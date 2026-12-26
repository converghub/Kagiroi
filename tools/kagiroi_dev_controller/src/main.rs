//! Small trusted controller for canonical development cycles (Issue #195).
#![recursion_limit = "512"]
#![allow(dead_code, unused_imports)]
use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
mod cli;
mod cmd;
mod env;
mod paths;
mod shared;
mod target_files;
mod util;
mod worker;
#[derive(Parser)]
#[command(name = "kagiroi-dev-controller", version)]
struct Controller {
    #[command(subcommand)]
    command: ControllerCommand,
}
#[derive(Subcommand)]
enum ControllerCommand {
    Dev(cli::DevelopmentCycleArgs),
    GatePlan(cli::GatePlanArgs),
    GoalCurrent(cli::GoalCurrentArgs),
    Impact(cli::ImpactArgs),
    /// Observe the runtime checkout without a build-origin fallback.
    Context,
    #[command(name = "autogenesis")]
    Autogenesis {
        #[command(subcommand)]
        command: AutogenesisCommand,
    },
}
#[derive(Subcommand)]
enum AutogenesisCommand {
    HostGate(cli::HostGateArgs),
}
fn run() -> Result<()> {
    // First, while this is the only thread: resolve the handed-over source
    // context, remove the handoff variable, and stop on a refusal before any
    // command is dispatched (#239 K3-2b).
    env::env_utils::resolve_source_context_at_entry()?;
    kagiroi_broker::signals::keep_child_exit_status();
    kagiroi_broker::signals::install();
    let args = Controller::parse();
    let root = env::env_utils::try_workspace_root()?;
    std::env::set_current_dir(&root).context("enter resolved controller checkout")?;
    match args.command {
        ControllerCommand::Autogenesis {
            command: AutogenesisCommand::HostGate(args),
        } => shared::controller_host_gate(&args),
        ControllerCommand::Dev(args) => shared::run_development_cycle(&args),
        ControllerCommand::GatePlan(args) => shared::run_gate_plan(&args),
        ControllerCommand::GoalCurrent(args) => shared::run_goal_current(&args),
        ControllerCommand::Impact(args) => shared::run_impact(&args),
        ControllerCommand::Context => {
            println!(
                "{}",
                serde_json::json!({"schema":"kagiroi.dev_controller.context.v1","workspace_root":root,"source_context":env::env_utils::source_context_summary()?,"tool_kind":"dev_controller","acceptance_eligible":false,"release_proof":false})
            );
            Ok(())
        }
    }
}
fn main() {
    if let Err(error) = run() {
        eprintln!("development_controller_blocked={error:#}");
        std::process::exit(1);
    }
}
