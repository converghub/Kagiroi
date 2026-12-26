pub mod adapters;
pub mod api;
pub mod artifact_store;
pub mod config;
pub mod db;
pub mod episode;
pub mod keim;
pub mod mcp;
pub mod research_to_pr;
pub mod state;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::config::{DEFAULT_ARTIFACTS_DIR, DEFAULT_DB_PATH, ServeConfig};

#[derive(Debug, Parser)]
#[command(author, version, about = "improvement daemon scaffold")]
pub struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Initialize runtime directories and SQLite file
    Serve {
        /// Validate setup without writing files/directories
        #[arg(long)]
        dry_run: bool,
        /// SQLite file path
        #[arg(long, value_name = "PATH", default_value = DEFAULT_DB_PATH)]
        db: PathBuf,
        /// Artifact store directory
        #[arg(long, value_name = "DIR", default_value = DEFAULT_ARTIFACTS_DIR)]
        artifacts_dir: PathBuf,
    },
    /// MCP-facing helpers
    Mcp {
        #[command(subcommand)]
        command: mcp::McpCommand,
    },
    /// Admin-facing job helpers
    Admin {
        #[command(subcommand)]
        command: api::AdminCommand,
    },
}

pub fn run_cli() -> Result<()> {
    run(Cli::parse())
}

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Serve {
            dry_run,
            db,
            artifacts_dir,
        } => {
            let config = ServeConfig::new(dry_run, db, artifacts_dir);
            run_serve(config)
        }
        Command::Mcp { command } => mcp::run(command),
        Command::Admin { command } => api::run(command),
    }
}

fn run_serve(config: ServeConfig) -> Result<()> {
    let state = state::ImprovementState::new(config);
    artifact_store::ensure_artifact_store(&state.config.artifacts_dir, state.config.dry_run)?;
    db::ensure_sqlite_file(&state.config.db, state.config.dry_run)?;
    adapters::print_serve_result(
        state.config.dry_run,
        &state.config.db,
        &state.config.artifacts_dir,
    );
    Ok(())
}
