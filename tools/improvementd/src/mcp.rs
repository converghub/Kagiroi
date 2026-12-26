use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::path::PathBuf;

use crate::adapters;
use crate::episode::{EpisodeContractV1, evaluate_episode_contract};

struct CapabilityEntry {
    name: &'static str,
    method: &'static str,
    description: &'static str,
    phase: &'static str,
}

#[derive(Debug, Subcommand)]
pub enum McpCommand {
    /// Health check endpoint
    Ping,
    /// List supported MCP capabilities
    Capabilities,
    /// Validate a declarative episode contract JSON file
    EpisodeValidate {
        /// Episode contract JSON file
        #[arg(long, value_name = "PATH")]
        input: PathBuf,
        /// Validation clock in milliseconds since epoch
        #[arg(long, default_value_t = 0)]
        now_ms: u64,
    },
}

pub fn run(command: McpCommand) -> Result<()> {
    match command {
        McpCommand::Ping => {
            adapters::print_ping();
            Ok(())
        }
        McpCommand::Capabilities => {
            println!("{}", serde_json::to_string(&capabilities_payload())?);
            Ok(())
        }
        McpCommand::EpisodeValidate { input, now_ms } => {
            let raw = std::fs::read_to_string(input)?;
            let contract: EpisodeContractV1 = serde_json::from_str(&raw)?;
            let report = evaluate_episode_contract(&contract, now_ms);
            println!("{}", serde_json::to_string(&report)?);
            Ok(())
        }
    }
}

fn capabilities_payload() -> Value {
    let subcommands = capability_entries()
        .iter()
        .map(|entry| {
            json!({
                "name": entry.name,
                "method": entry.method,
                "description": entry.description,
                "phase": entry.phase
            })
        })
        .collect::<Vec<_>>();
    json!({
        "ok": true,
        "service": "improvementd",
        "method": "mcp.capabilities",
        "result": {
            "subcommands": subcommands
        }
    })
}

fn capability_entries() -> &'static [CapabilityEntry] {
    &[
        CapabilityEntry {
            name: "ping",
            method: "mcp.ping",
            description: "Health check endpoint",
            phase: "foundation",
        },
        CapabilityEntry {
            name: "capabilities",
            method: "mcp.capabilities",
            description: "List supported MCP capabilities",
            phase: "foundation",
        },
        CapabilityEntry {
            name: "episode.validate",
            method: "mcp.episode.validate",
            description: "Validate declarative episode contract before mutation",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.eval.report.get",
            method: "admin.eval.report.get",
            description: "Load eval report by job-id or run-id",
            phase: "analysis_loop",
        },
        CapabilityEntry {
            name: "admin.gate.report.get_latest",
            method: "admin.gate.report.get_latest",
            description: "Load latest gate report for a job-id",
            phase: "analysis_loop",
        },
        CapabilityEntry {
            name: "admin.gate.explain",
            method: "admin.gate.explain",
            description: "Explain gate decision in fail-closed form",
            phase: "analysis_loop",
        },
        CapabilityEntry {
            name: "admin.approval.record",
            method: "admin.approval.record",
            description: "Record signed approval decision",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.approval.verify",
            method: "admin.approval.verify",
            description: "Verify signed approval decision",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.release.canary_start",
            method: "admin.release.canary_start",
            description: "Start canary release from candidate manifest",
            phase: "improvement_loop",
        },
        CapabilityEntry {
            name: "admin.release.canary_assess",
            method: "admin.release.canary_assess",
            description: "Assess canary health and optionally auto-rollback",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.release.auto_promote",
            method: "admin.release.auto_promote",
            description: "Auto-promote low-risk candidate after gate/eval checks",
            phase: "improvement_loop",
        },
        CapabilityEntry {
            name: "admin.release.status.get",
            method: "admin.release.status.get",
            description: "Load release status including canary and rollback state",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.rollback.execute",
            method: "admin.rollback.execute",
            description: "Record rollback receipt and update release state",
            phase: "governance",
        },
        CapabilityEntry {
            name: "admin.decision.score",
            method: "admin.decision.score",
            description: "Build fail-closed decision report from gate/eval inputs",
            phase: "analysis_loop",
        },
        CapabilityEntry {
            name: "admin.search.run",
            method: "admin.search.run",
            description: "Rank candidate changes under bounded search budget",
            phase: "analysis_loop",
        },
        CapabilityEntry {
            name: "admin.audit.run",
            method: "admin.audit.run",
            description: "Build audit report from decision and search artifacts",
            phase: "governance",
        },
    ]
}

#[test]
fn eval_cli_and_capabilities_both_limit_access_to_reports() {
    use clap::Parser;

    let parse = |args: &[&str]| {
        crate::Cli::try_parse_from(
            ["improvementd", "admin", "eval"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    assert!(parse(&["report", "get", "--job-id", "job-a"]).is_ok());
    assert!(parse(&["report", "get", "--run-id", "run-a"]).is_ok());
    assert_eq!(
        parse(&["run", "--job-id", "job-a", "--manifest", "input.json"])
            .unwrap_err()
            .kind(),
        clap::error::ErrorKind::InvalidSubcommand
    );
    let eval = capability_entries()
        .iter()
        .filter(|entry| entry.name.starts_with("admin.eval."))
        .map(|entry| (entry.name, entry.method))
        .collect::<Vec<_>>();
    assert_eq!(eval, [("admin.eval.report.get", "admin.eval.report.get")]);
}
