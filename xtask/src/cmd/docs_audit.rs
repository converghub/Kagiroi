//! Check doc-index drift and doc-lint together in one authority-free flight.
//!
//! Each broker flight carries a fixed custody cost, so running the docs gate
//! set as separate flights is dominated by that overhead. This command runs
//! the same checks concurrently inside one process. It never writes tracked
//! files (doc-index is compared, not regenerated), so the broker source
//! invariant still holds. The report is a diagnostic observation:
//! `acceptance_eligible=false`, `release_proof=false`. It does not replace the
//! canonical gate set in workflow-gates.md for closeout.

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::json;

use crate::cmd::doc_governance;

pub const AUDIT_SCHEMA: &str = "kagiroi.docs_audit.v1";

#[derive(Clone, Debug, clap::Subcommand)]
pub enum DocsCommand {
    /// doc-index の差分と doc-lint を並行して調べます
    Audit {
        /// JSON 形式の診断レポートの出力先
        #[arg(long, value_name = "PATH")]
        report: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Serialize)]
struct PhaseReport {
    id: &'static str,
    status: &'static str,
    duration_ms: u128,
    summary: String,
}

fn timed<F>(id: &'static str, operation: F) -> PhaseReport
where
    F: FnOnce() -> Result<String>,
{
    let started = Instant::now();
    let outcome = operation();
    let duration_ms = started.elapsed().as_millis();
    match outcome {
        Ok(summary) => PhaseReport {
            id,
            status: "done",
            duration_ms,
            summary,
        },
        Err(error) => PhaseReport {
            id,
            status: "failed",
            duration_ms,
            summary: format!("{error:#}"),
        },
    }
}

pub fn run(report_path: Option<&Path>) -> Result<()> {
    let started = Instant::now();
    let phases = std::thread::scope(|scope| {
        let index = scope.spawn(|| {
            timed("doc-index-current", || {
                doc_governance::check_doc_index_current()
                    .map(|count| format!("{count} docs; generated outputs are current"))
            })
        });
        let lint = scope.spawn(|| {
            timed("doc-lint", || {
                doc_governance::run_doc_lint()
                    .map(|(docs, edges)| format!("{docs} docs, {edges} governed dependency edges"))
            })
        });
        let join = |handle: std::thread::ScopedJoinHandle<'_, PhaseReport>, id| {
            handle.join().unwrap_or_else(|_| PhaseReport {
                id,
                status: "failed",
                duration_ms: 0,
                summary: "phase panicked".to_string(),
            })
        };
        vec![join(index, "doc-index-current"), join(lint, "doc-lint")]
    });

    let failed = phases
        .iter()
        .filter(|phase| phase.status == "failed")
        .map(|phase| phase.id)
        .collect::<Vec<_>>();
    let report = json!({
        "schema": AUDIT_SCHEMA,
        "role": "diagnostic_observation",
        "status": if failed.is_empty() { "done" } else { "failed" },
        "total_ms": started.elapsed().as_millis(),
        "phases": phases,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let rendered = serde_json::to_string_pretty(&report)?;
    if let Some(path) = report_path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, format!("{rendered}\n"))?;
    }
    println!("{rendered}");
    for phase in &phases {
        if phase.status == "failed" {
            eprintln!("[docs audit] {} failed:\n{}", phase.id, phase.summary);
        }
    }
    if !failed.is_empty() {
        bail!("docs audit failed: {}", failed.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timed_phase_keeps_failure_detail() {
        let phase = timed("doc-lint", || bail!("doc-lint failed:\nmissing owner"));
        assert_eq!(phase.status, "failed");
        assert!(phase.summary.contains("missing owner"));
    }

    #[test]
    fn timed_phase_reports_success_summary() {
        let phase = timed("doc-index-current", || Ok("3 docs".to_string()));
        assert_eq!(phase.status, "done");
        assert_eq!(phase.summary, "3 docs");
    }
}
