use anyhow::{Context, Result, bail};
use clap::{ArgAction, Subcommand};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::state::{
    GateDecision, ImprovementTelemetryRecord, JobEvent, JobRecord, JobState, MutationClass,
    unix_ms_now,
};

const DEFAULT_JOBS_DIR: &str = "out/improvementd/jobs";
const DEFAULT_EVENTS_DIR: &str = "out/improvementd/events";
const DEFAULT_TELEMETRY_DIR: &str = "out/improvementd/telemetry";
const DEFAULT_WORKTREES_DIR: &str = "out/improvementd/worktrees";
const DEFAULT_EVAL_DIR: &str = "out/improvementd/eval";
const DEFAULT_GATES_DIR: &str = "out/improvementd/gates";
const DEFAULT_APPROVALS_DIR: &str = "out/improvementd/approvals";
const DEFAULT_RELEASES_DIR: &str = "out/improvementd/releases";
const DEFAULT_ROLLBACKS_DIR: &str = "out/improvementd/rollbacks";
const DEFAULT_CANARY_ASSESSMENTS_DIR: &str = "out/improvementd/canary_assessments";
const DEFAULT_RELEASE_MEMORY_DIR: &str = "out/improvementd/release_memory";
const DEFAULT_DECISIONS_DIR: &str = "out/improvementd/decisions";
const DEFAULT_SEARCH_DIR: &str = "out/improvementd/search";
const DEFAULT_AUDITS_DIR: &str = "out/improvementd/audits";
const DEFAULT_WAYLAND_EVIDENCE_DIR: &str = "out/improvementd/wayland";
/// Names a private file with the key that signs approval records. There is no
/// default key: without the file nothing is recorded, verified or started.
const SIGNING_KEY_FILE_ENV: &str = "KAGIROI_IMPROVEMENTD_SIGNING_KEY_FILE";
const SIGNING_KEY_BYTES: std::ops::RangeInclusive<usize> = 32..=4096;
/// The actor `tools/mcp_bridge` writes. An AI may record what it decided, but
/// that never counts as the human review a canary asks for.
const AI_ACTOR: &str = "mcp-agent";
const GATE_POLICY_VERSION: &str = "v1";
#[derive(Debug, Subcommand)]
pub enum AdminCommand {
    /// Enqueue a minimal job record
    Enqueue {
        /// Job title
        #[arg(long)]
        title: String,
        /// Symptom search query
        #[arg(long = "symptom-query")]
        symptom_query: String,
        /// Mutation class
        #[arg(long = "mutation-class", default_value = "tooling_patch")]
        mutation_class: String,
        /// Target architecture
        #[arg(long = "target-arch")]
        target_arch: Option<String>,
        /// Priority (smaller = higher priority)
        #[arg(long, default_value_t = 100)]
        priority: u32,
    },
    /// Show persisted job record
    Status {
        /// Job id
        #[arg(long = "job-id")]
        job_id: String,
    },
    /// List persisted jobs
    List {
        /// Filter by state
        #[arg(long)]
        state: Option<String>,
        /// Maximum items
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Advance job state and append event ledger
    Advance {
        /// Job id
        #[arg(long = "job-id")]
        job_id: String,
        /// Target state (queued/context_collecting/running/completed/failed)
        #[arg(long = "to-state")]
        to_state: String,
        /// Event actor
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Event note
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Telemetry helpers
    Telemetry {
        #[command(subcommand)]
        command: TelemetryCommand,
    },
    /// Patch materialization helpers
    Patch {
        #[command(subcommand)]
        command: PatchCommand,
    },
    /// Typed policy preview
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    /// Eval helpers
    Eval {
        #[command(subcommand)]
        command: EvalCommand,
    },
    /// Gate report helpers
    Gate {
        #[command(subcommand)]
        command: GateCommand,
    },
    /// Approval helpers
    Approval {
        #[command(subcommand)]
        command: ApprovalCommand,
    },
    /// Release/canary helpers
    Release {
        #[command(subcommand)]
        command: ReleaseCommand,
    },
    /// Rollback helpers
    Rollback {
        #[command(subcommand)]
        command: RollbackCommand,
    },
    /// Decision policy/scoring helpers
    Decision {
        #[command(subcommand)]
        command: DecisionCommand,
    },
    /// Budgeted supervisor search helpers
    Search {
        #[command(subcommand)]
        command: SearchCommand,
    },
    /// Audit/hardening/go-no-go helpers
    Audit {
        #[command(subcommand)]
        command: AuditCommand,
    },
    /// Wayland hang recovery/RCA helpers
    Wayland {
        #[command(subcommand)]
        command: WaylandCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum TelemetryCommand {
    /// Append one telemetry JSONL record for a job
    Append {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long, default_value_t = 1)]
        version: u32,
        #[arg(long)]
        ts_ms: Option<u64>,
        #[arg(long, default_value_t = 1)]
        attempt: u32,
        #[arg(long, default_value = "discover")]
        phase: String,
        #[arg(long = "change-surface", default_value = "tooling")]
        change_surface: String,
        #[arg(long = "approval-mode", default_value = "manual")]
        approval_mode: String,
        #[arg(long, default_value_t = false)]
        blocked: bool,
        #[arg(long, default_value = "")]
        summary: String,
    },
    /// Tail telemetry records from JSONL
    Tail {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
}

#[derive(Debug, Subcommand)]
pub enum PatchCommand {
    /// Create detached worktree and apply patch file
    Materialize {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long, default_value = "HEAD")]
        baseline: String,
        #[arg(long, value_name = "PATH")]
        patch: PathBuf,
        #[arg(long = "worktree-root", value_name = "DIR", default_value = DEFAULT_WORKTREES_DIR)]
        worktree_root: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum PolicyCommand {
    /// Inspect changed paths and return typed policy decision
    Preview {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "worktree", value_name = "DIR")]
        worktree: PathBuf,
        #[arg(long = "path", action = ArgAction::Append)]
        paths: Vec<String>,
        #[arg(long = "eval-record", value_name = "PATH")]
        eval_record: Option<PathBuf>,
        #[arg(long = "enforce-eval", action = ArgAction::SetTrue)]
        enforce_eval: bool,
    },
}

#[derive(Debug, Subcommand)]
pub enum EvalCommand {
    /// Eval report helpers
    Report {
        #[command(subcommand)]
        command: EvalReportCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum EvalReportCommand {
    /// Get eval report by run-id or latest by job-id
    Get {
        #[arg(long = "job-id")]
        job_id: Option<String>,
        #[arg(long = "run-id")]
        run_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum GateCommand {
    /// Gate report helpers
    Report {
        #[command(subcommand)]
        command: GateReportCommand,
    },
    /// Summarize latest gate report for a job-id
    Explain {
        #[arg(long = "job-id")]
        job_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum GateReportCommand {
    /// Get latest gate report for a job-id
    GetLatest {
        #[arg(long = "job-id")]
        job_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ApprovalCommand {
    /// Record signed approval decision
    Record {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long)]
        decision: String,
        #[arg(long, default_value = "operator")]
        actor: String,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long = "gate-report", value_name = "PATH")]
        gate_report: Option<PathBuf>,
    },
    /// Verify signed approval record
    Verify {
        #[arg(long, value_name = "PATH")]
        approval: PathBuf,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReleaseCommand {
    /// Start canary release from a candidate manifest
    CanaryStart {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "candidate-manifest", value_name = "PATH")]
        candidate_manifest: PathBuf,
        #[arg(long, default_value = "canary-a")]
        ring: String,
        #[arg(long = "gate-report", value_name = "PATH")]
        gate_report: Option<PathBuf>,
        #[arg(long = "approval", value_name = "PATH")]
        approval: Option<PathBuf>,
    },
    /// Complete canary with pass/fail result
    CanaryComplete {
        #[arg(long = "release-id")]
        release_id: String,
        #[arg(long)]
        result: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Assess canary health report and optionally trigger rollback on failure
    CanaryAssess {
        #[arg(long = "release-id")]
        release_id: String,
        #[arg(long = "health-report", value_name = "PATH")]
        health_report: PathBuf,
        #[arg(long)]
        result: Option<String>,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long = "auto-rollback", action = ArgAction::SetTrue, default_value_t = false)]
        auto_rollback: bool,
        #[arg(long = "rollback-reason", default_value = "canary_assess_failed")]
        rollback_reason: String,
        #[arg(long = "target-baseline", default_value = "HEAD")]
        target_baseline: String,
    },
    /// Auto-promote low-risk candidate when gate/eval contracts are satisfied
    AutoPromote {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "candidate-manifest", value_name = "PATH")]
        candidate_manifest: PathBuf,
        #[arg(long = "gate-report", value_name = "PATH")]
        gate_report: Option<PathBuf>,
        #[arg(long = "eval-report", value_name = "PATH")]
        eval_report: Option<PathBuf>,
        #[arg(long = "promotion-min-score")]
        promotion_min_score: Option<i64>,
        #[arg(long, default_value = "auto-promote")]
        ring: String,
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Release status helpers
    Status {
        #[command(subcommand)]
        command: ReleaseStatusCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum ReleaseStatusCommand {
    /// Get release status by release-id or latest by job-id
    Get {
        #[arg(long = "release-id")]
        release_id: Option<String>,
        #[arg(long = "job-id")]
        job_id: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RollbackCommand {
    /// Record rollback receipt and update release state
    Execute {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "release-id")]
        release_id: Option<String>,
        #[arg(long)]
        reason: String,
        #[arg(long = "target-baseline", default_value = "HEAD")]
        target_baseline: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum DecisionCommand {
    /// Compute scorer-v1 decision score from gate/eval/release-memory
    Score {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "gate-report", value_name = "PATH")]
        gate_report: Option<PathBuf>,
        #[arg(long = "eval-report", value_name = "PATH")]
        eval_report: Option<PathBuf>,
    },
    /// Decision report helpers
    Report {
        #[command(subcommand)]
        command: DecisionReportCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum DecisionReportCommand {
    /// Get latest decision report by job-id
    GetLatest {
        #[arg(long = "job-id")]
        job_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum SearchCommand {
    /// Run budgeted multi-candidate supervisor queue and retain top-k
    Run {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "budget", default_value_t = 6)]
        budget: usize,
        #[arg(long = "top-k", default_value_t = 3)]
        top_k: usize,
        #[arg(long = "candidate", action = ArgAction::Append)]
        candidates: Vec<String>,
        #[arg(long = "decision-report", value_name = "PATH")]
        decision_report: Option<PathBuf>,
    },
    /// Search report helpers
    Report {
        #[command(subcommand)]
        command: SearchReportCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum SearchReportCommand {
    /// Get latest search report by job-id
    GetLatest {
        #[arg(long = "job-id")]
        job_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuditCommand {
    /// Build KPI dashboard + horizon + boundary red-team + go-no-go
    Run {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "decision-report", value_name = "PATH")]
        decision_report: Option<PathBuf>,
        #[arg(long = "search-report", value_name = "PATH")]
        search_report: Option<PathBuf>,
        #[arg(long = "horizon-days", default_value_t = 14)]
        horizon_days: u32,
        #[arg(long = "min-kpi-score", default_value_t = 70)]
        min_kpi_score: i64,
    },
    /// Audit report helpers
    Report {
        #[command(subcommand)]
        command: AuditReportCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum AuditReportCommand {
    /// Get latest audit report by job-id
    GetLatest {
        #[arg(long = "job-id")]
        job_id: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum WaylandCommand {
    /// Run Wayland hang RCA + auto-recovery chain
    RcaRun {
        #[arg(long = "job-id")]
        job_id: String,
        #[arg(long = "smoke-command")]
        smoke_command: Option<String>,
        #[arg(long = "pf-scan-command")]
        pf_scan_command: Option<String>,
        #[arg(long = "restart-command")]
        restart_command: Option<String>,
        #[arg(long = "bridge-probe-command")]
        bridge_probe_command: Option<String>,
        #[arg(long = "max-attempts", default_value_t = 2)]
        max_attempts: u32,
        #[arg(long = "timeout-ms", default_value_t = 180_000)]
        timeout_ms: u64,
        #[arg(
            long = "evidence-dir",
            value_name = "DIR",
            default_value = DEFAULT_WAYLAND_EVIDENCE_DIR
        )]
        evidence_dir: PathBuf,
    },
}

pub fn run(command: AdminCommand) -> Result<()> {
    match command {
        AdminCommand::Enqueue {
            title,
            symptom_query,
            mutation_class,
            target_arch,
            priority,
        } => enqueue(title, symptom_query, mutation_class, target_arch, priority),
        AdminCommand::Status { job_id } => status(job_id),
        AdminCommand::List { state, limit } => list_jobs(state, limit),
        AdminCommand::Advance {
            job_id,
            to_state,
            actor,
            note,
        } => advance_state(job_id, to_state, actor, note),
        AdminCommand::Telemetry { command } => run_telemetry(command),
        AdminCommand::Patch { command } => run_patch(command),
        AdminCommand::Policy { command } => run_policy(command),
        AdminCommand::Eval { command } => run_eval(command),
        AdminCommand::Gate { command } => run_gate(command),
        AdminCommand::Approval { command } => run_approval(command),
        AdminCommand::Release { command } => run_release(command),
        AdminCommand::Rollback { command } => run_rollback(command),
        AdminCommand::Decision { command } => run_decision(command),
        AdminCommand::Search { command } => run_search(command),
        AdminCommand::Audit { command } => run_audit(command),
        AdminCommand::Wayland { command } => run_wayland(command),
    }
}

fn enqueue(
    title: String,
    symptom_query: String,
    mutation_class: String,
    target_arch: Option<String>,
    priority: u32,
) -> Result<()> {
    let job_id = issue_job_id()?;
    let mutation_class = MutationClass::parse(mutation_class.as_str())?;
    let target_arch = target_arch
        .map(|raw| sanitize_line(raw.as_str(), 32))
        .transpose()?;
    let record = JobRecord::new(
        job_id.clone(),
        sanitize_line(title.as_str(), 160)?,
        sanitize_line(symptom_query.as_str(), 2048)?,
        mutation_class,
        target_arch,
        priority,
        JobState::Queued,
    );
    persist_job(&job_path(job_id.as_str())?, &record)?;
    append_event(
        job_id.as_str(),
        "improvementd".to_string(),
        JobState::Queued,
        JobState::Queued,
        "enqueued".to_string(),
    )?;
    println!("{}", serde_json::to_string_pretty(&record)?);
    Ok(())
}

fn status(job_id: String) -> Result<()> {
    let record = load_job(job_id.as_str())?;
    println!("{}", serde_json::to_string_pretty(&record)?);
    Ok(())
}

fn list_jobs(state: Option<String>, limit: usize) -> Result<()> {
    let filter_state = match state {
        Some(raw) => Some(JobState::parse(raw.as_str())?),
        None => None,
    };

    let mut records = Vec::new();
    let dir = Path::new(DEFAULT_JOBS_DIR);
    if dir.is_dir() {
        for entry in fs::read_dir(dir)
            .with_context(|| format!("failed to read jobs directory: {}", dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&path)
                .with_context(|| format!("failed to read job record: {}", path.display()))?;
            let mut record: JobRecord = serde_json::from_str(&raw)
                .with_context(|| format!("invalid job record JSON: {}", path.display()))?;
            if record.updated_at_unix_ms == 0 {
                record.updated_at_unix_ms = record.created_at_unix_ms;
            }
            if let Some(state) = filter_state.clone() {
                if record.state != state {
                    continue;
                }
            }
            records.push(record);
        }
    }

    records.sort_by_key(|item| Reverse(item.updated_at_unix_ms));
    let limited = records.into_iter().take(limit.max(1)).collect::<Vec<_>>();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "count": limited.len(),
            "jobs": limited
        }))?
    );
    Ok(())
}

fn advance_state(job_id: String, to_state: String, actor: String, note: String) -> Result<()> {
    let mut record = load_job(job_id.as_str())?;
    let target_state = JobState::parse(to_state.as_str())?;
    let source_state = record.state.clone();
    if !source_state.clone().can_transition_to(target_state.clone()) {
        bail!(
            "invalid state transition: {} -> {}",
            source_state.as_str(),
            target_state.as_str()
        );
    }

    record.state = target_state.clone();
    record.updated_at_unix_ms = unix_ms_now();
    persist_job(&job_path(job_id.as_str())?, &record)?;
    append_event(
        job_id.as_str(),
        sanitize_line(actor.as_str(), 64)?,
        source_state,
        target_state,
        sanitize_line(note.as_str(), 1024)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&record)?);
    Ok(())
}

fn run_telemetry(command: TelemetryCommand) -> Result<()> {
    match command {
        TelemetryCommand::Append {
            job_id,
            version,
            ts_ms,
            attempt,
            phase,
            change_surface,
            approval_mode,
            blocked,
            summary,
        } => telemetry_append(TelemetryAppendInput {
            job_id,
            version,
            ts_ms,
            attempt,
            phase,
            change_surface,
            approval_mode,
            blocked,
            summary,
        }),
        TelemetryCommand::Tail { job_id, limit } => telemetry_tail(job_id, limit),
    }
}

fn run_patch(command: PatchCommand) -> Result<()> {
    match command {
        PatchCommand::Materialize {
            job_id,
            baseline,
            patch,
            worktree_root,
        } => patch_materialize(job_id, baseline, patch, worktree_root),
    }
}

fn run_policy(command: PolicyCommand) -> Result<()> {
    match command {
        PolicyCommand::Preview {
            job_id,
            worktree,
            paths,
            eval_record,
            enforce_eval,
        } => policy_preview(job_id, worktree, paths, eval_record, enforce_eval),
    }
}

fn run_eval(command: EvalCommand) -> Result<()> {
    match command {
        EvalCommand::Report { command } => run_eval_report(command),
    }
}

fn run_eval_report(command: EvalReportCommand) -> Result<()> {
    match command {
        EvalReportCommand::Get { job_id, run_id } => eval_report_get(job_id, run_id),
    }
}

fn run_gate(command: GateCommand) -> Result<()> {
    match command {
        GateCommand::Report { command } => run_gate_report(command),
        GateCommand::Explain { job_id } => gate_explain(job_id),
    }
}

fn run_gate_report(command: GateReportCommand) -> Result<()> {
    match command {
        GateReportCommand::GetLatest { job_id } => gate_report_get_latest(job_id),
    }
}

fn run_approval(command: ApprovalCommand) -> Result<()> {
    match command {
        ApprovalCommand::Record {
            job_id,
            decision,
            actor,
            note,
            gate_report,
        } => approval_record(job_id, decision, actor, note, gate_report),
        ApprovalCommand::Verify { approval } => approval_verify(approval),
    }
}

fn run_release(command: ReleaseCommand) -> Result<()> {
    match command {
        ReleaseCommand::CanaryStart {
            job_id,
            candidate_manifest,
            ring,
            gate_report,
            approval,
        } => release_canary_start(job_id, candidate_manifest, ring, gate_report, approval),
        ReleaseCommand::CanaryComplete {
            release_id,
            result,
            note,
        } => release_canary_complete(release_id, result, note),
        ReleaseCommand::CanaryAssess {
            release_id,
            health_report,
            result,
            note,
            auto_rollback,
            rollback_reason,
            target_baseline,
        } => release_canary_assess(
            release_id,
            health_report,
            result,
            note,
            auto_rollback,
            rollback_reason,
            target_baseline,
        ),
        ReleaseCommand::AutoPromote {
            job_id,
            candidate_manifest,
            gate_report,
            eval_report,
            promotion_min_score,
            ring,
            note,
        } => release_auto_promote(
            job_id,
            candidate_manifest,
            gate_report,
            eval_report,
            promotion_min_score,
            ring,
            note,
        ),
        ReleaseCommand::Status { command } => run_release_status(command),
    }
}

fn run_release_status(command: ReleaseStatusCommand) -> Result<()> {
    match command {
        ReleaseStatusCommand::Get { release_id, job_id } => release_status_get(release_id, job_id),
    }
}

fn run_rollback(command: RollbackCommand) -> Result<()> {
    match command {
        RollbackCommand::Execute {
            job_id,
            release_id,
            reason,
            target_baseline,
        } => rollback_execute(job_id, release_id, reason, target_baseline),
    }
}

fn run_decision(command: DecisionCommand) -> Result<()> {
    match command {
        DecisionCommand::Score {
            job_id,
            gate_report,
            eval_report,
        } => decision_score(job_id, gate_report, eval_report),
        DecisionCommand::Report { command } => run_decision_report(command),
    }
}

fn run_decision_report(command: DecisionReportCommand) -> Result<()> {
    match command {
        DecisionReportCommand::GetLatest { job_id } => decision_report_get_latest(job_id),
    }
}

fn run_search(command: SearchCommand) -> Result<()> {
    match command {
        SearchCommand::Run {
            job_id,
            budget,
            top_k,
            candidates,
            decision_report,
        } => search_run(job_id, budget, top_k, candidates, decision_report),
        SearchCommand::Report { command } => run_search_report(command),
    }
}

fn run_search_report(command: SearchReportCommand) -> Result<()> {
    match command {
        SearchReportCommand::GetLatest { job_id } => search_report_get_latest(job_id),
    }
}

fn run_audit(command: AuditCommand) -> Result<()> {
    match command {
        AuditCommand::Run {
            job_id,
            decision_report,
            search_report,
            horizon_days,
            min_kpi_score,
        } => audit_run(
            job_id,
            decision_report,
            search_report,
            horizon_days,
            min_kpi_score,
        ),
        AuditCommand::Report { command } => run_audit_report(command),
    }
}

fn run_audit_report(command: AuditReportCommand) -> Result<()> {
    match command {
        AuditReportCommand::GetLatest { job_id } => audit_report_get_latest(job_id),
    }
}

fn run_wayland(command: WaylandCommand) -> Result<()> {
    match command {
        WaylandCommand::RcaRun {
            job_id,
            smoke_command,
            pf_scan_command,
            restart_command,
            bridge_probe_command,
            max_attempts,
            timeout_ms,
            evidence_dir,
        } => wayland_rca_run(WaylandRcaRunInput {
            job_id,
            smoke_command,
            pf_scan_command,
            restart_command,
            bridge_probe_command,
            max_attempts,
            timeout_ms,
            evidence_dir,
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WaylandCommandExecution {
    command: String,
    status_code: Option<i32>,
    success: bool,
    timed_out: bool,
    duration_ms: u128,
    stdout: String,
    stderr: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaylandSignatureKind {
    TokenRequiredForExec,
    WaylandListenerReadyTimeout,
    Pid4104Pf,
    WaitForSeqErrNotFound,
    ClientsSurfacesToplevelsStalled,
}

impl WaylandSignatureKind {
    fn code(self) -> &'static str {
        match self {
            WaylandSignatureKind::TokenRequiredForExec => "token_required_for_exec",
            WaylandSignatureKind::WaylandListenerReadyTimeout => "wayland_listener_ready_timeout",
            WaylandSignatureKind::Pid4104Pf => "pid_4104_pf",
            WaylandSignatureKind::WaitForSeqErrNotFound => "wait_for_seq_err_not_found",
            WaylandSignatureKind::ClientsSurfacesToplevelsStalled => {
                "clients_surfaces_toplevels_stalled"
            }
        }
    }

    fn signature(self) -> &'static str {
        match self {
            WaylandSignatureKind::TokenRequiredForExec => "token required for exec",
            WaylandSignatureKind::WaylandListenerReadyTimeout => "wayland listener ready timeout",
            WaylandSignatureKind::Pid4104Pf => "pid=4104 PF",
            WaylandSignatureKind::WaitForSeqErrNotFound => "wait_for_seq err=NotFound",
            WaylandSignatureKind::ClientsSurfacesToplevelsStalled => {
                "clients/surfaces/toplevels stalled"
            }
        }
    }

    fn hang_related(self) -> bool {
        matches!(
            self,
            WaylandSignatureKind::WaylandListenerReadyTimeout
                | WaylandSignatureKind::WaitForSeqErrNotFound
                | WaylandSignatureKind::ClientsSurfacesToplevelsStalled
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WaylandAttemptAssessment {
    status: &'static str,
    hang_related: bool,
    blocking_reason: String,
}

#[derive(Debug, Clone)]
struct WaylandRcaRunInput {
    job_id: String,
    smoke_command: Option<String>,
    pf_scan_command: Option<String>,
    restart_command: Option<String>,
    bridge_probe_command: Option<String>,
    max_attempts: u32,
    timeout_ms: u64,
    evidence_dir: PathBuf,
}

#[derive(Debug, Clone, Copy)]
struct WaylandReportContext<'a> {
    job_id: &'a str,
    max_attempts: u32,
    timeout_ms: u64,
    evidence_dir: &'a Path,
    started_at_unix_ms: u128,
}

fn wayland_rca_run(input: WaylandRcaRunInput) -> Result<()> {
    let WaylandRcaRunInput {
        job_id,
        smoke_command,
        pf_scan_command,
        restart_command,
        bridge_probe_command,
        max_attempts,
        timeout_ms,
        evidence_dir,
    } = input;
    let started_at_unix_ms = unix_ms_now();
    let report_job_id = sanitize_job_id_for_filename(job_id.trim());
    let mut report_context = WaylandReportContext {
        job_id: report_job_id.as_str(),
        max_attempts,
        timeout_ms,
        evidence_dir: evidence_dir.as_path(),
        started_at_unix_ms,
    };
    if max_attempts == 0 {
        return emit_wayland_report(
            WaylandReportContext {
                max_attempts: 1,
                timeout_ms: timeout_ms.max(1),
                ..report_context
            },
            "blocked",
            "invalid --max-attempts: must be >= 1".to_string(),
            Vec::new(),
            BTreeSet::new(),
        );
    }
    if timeout_ms == 0 {
        return emit_wayland_report(
            WaylandReportContext {
                timeout_ms: 1,
                ..report_context
            },
            "blocked",
            "invalid --timeout-ms: must be >= 1".to_string(),
            Vec::new(),
            BTreeSet::new(),
        );
    }

    let job_id = match sanitize_line(job_id.as_str(), 128) {
        Ok(job_id) => job_id,
        Err(error) => {
            return emit_wayland_report(
                report_context,
                "blocked",
                format!("invalid --job-id: {error:#}"),
                Vec::new(),
                BTreeSet::new(),
            );
        }
    };
    report_context.job_id = job_id.as_str();
    if let Err(error) = validate_job_id(job_id.as_str()) {
        return emit_wayland_report(
            report_context,
            "blocked",
            format!("invalid --job-id: {error:#}"),
            Vec::new(),
            BTreeSet::new(),
        );
    }

    let smoke_command = match normalize_wayland_command(smoke_command) {
        Ok(value) => value,
        Err(error) => {
            return emit_wayland_report(
                report_context,
                "blocked",
                format!("invalid --smoke-command: {error:#}"),
                Vec::new(),
                BTreeSet::new(),
            );
        }
    };
    let pf_scan_command = match normalize_wayland_command(pf_scan_command) {
        Ok(value) => value,
        Err(error) => {
            return emit_wayland_report(
                report_context,
                "blocked",
                format!("invalid --pf-scan-command: {error:#}"),
                Vec::new(),
                BTreeSet::new(),
            );
        }
    };
    let restart_command = match normalize_wayland_command(restart_command) {
        Ok(value) => value,
        Err(error) => {
            return emit_wayland_report(
                report_context,
                "blocked",
                format!("invalid --restart-command: {error:#}"),
                Vec::new(),
                BTreeSet::new(),
            );
        }
    };
    let bridge_probe_command = match normalize_wayland_command(bridge_probe_command) {
        Ok(value) => value,
        Err(error) => {
            return emit_wayland_report(
                report_context,
                "blocked",
                format!("invalid --bridge-probe-command: {error:#}"),
                Vec::new(),
                BTreeSet::new(),
            );
        }
    };

    let Some(smoke_command) = smoke_command else {
        return emit_wayland_report(
            report_context,
            "blocked",
            "missing required --smoke-command".to_string(),
            Vec::new(),
            BTreeSet::new(),
        );
    };
    let Some(pf_scan_command) = pf_scan_command else {
        return emit_wayland_report(
            report_context,
            "blocked",
            "missing required --pf-scan-command".to_string(),
            Vec::new(),
            BTreeSet::new(),
        );
    };

    let mut attempts = Vec::new();
    let mut signatures_seen = BTreeSet::new();
    let mut final_status = "fail".to_string();
    let mut final_blocking_reason = "not_applicable".to_string();

    for attempt in 1..=max_attempts {
        let bridge_probe_result = if let Some(command_text) = bridge_probe_command.as_ref() {
            match run_wayland_shell_command(command_text.as_str(), timeout_ms) {
                Ok(result) => Some(result),
                Err(error) => {
                    let reason = format!("bridge probe execution error: {error:#}");
                    attempts.push(json!({
                        "attempt": attempt,
                        "bridge_probe": {
                            "command": command_text,
                            "execution_error": reason,
                        },
                        "smoke": Value::Null,
                        "pf_scan": Value::Null,
                        "signatures": [],
                        "assessment": {
                            "status": "blocked",
                            "hang_related": false,
                            "blocking_reason": reason
                        },
                        "restart": Value::Null,
                        "retry_scheduled": false
                    }));
                    final_status = "blocked".to_string();
                    final_blocking_reason = format!("bridge probe execution error: {error:#}");
                    break;
                }
            }
        } else {
            None
        };

        if let Some(bridge_probe_result) = bridge_probe_result.as_ref() {
            if !bridge_probe_result.success {
                let reason = wayland_command_failure_reason("bridge probe", bridge_probe_result);
                attempts.push(json!({
                    "attempt": attempt,
                    "bridge_probe": wayland_command_execution_json(bridge_probe_result),
                    "smoke": Value::Null,
                    "pf_scan": Value::Null,
                    "signatures": [],
                    "assessment": {
                        "status": "blocked",
                        "hang_related": false,
                        "blocking_reason": reason
                    },
                    "restart": Value::Null,
                    "retry_scheduled": false
                }));
                final_status = "blocked".to_string();
                final_blocking_reason =
                    wayland_command_failure_reason("bridge probe", bridge_probe_result);
                break;
            }
        }

        let smoke_result = match run_wayland_shell_command(smoke_command.as_str(), timeout_ms) {
            Ok(result) => result,
            Err(error) => {
                let reason = format!("smoke command execution error: {error:#}");
                attempts.push(json!({
                    "attempt": attempt,
                    "bridge_probe": bridge_probe_result
                        .as_ref()
                        .map(wayland_command_execution_json)
                        .unwrap_or(Value::Null),
                    "smoke": {
                        "command": smoke_command,
                        "execution_error": reason
                    },
                    "pf_scan": Value::Null,
                    "signatures": [],
                    "assessment": {
                        "status": "blocked",
                        "hang_related": false,
                        "blocking_reason": reason
                    },
                    "restart": Value::Null,
                    "retry_scheduled": false
                }));
                final_status = "blocked".to_string();
                final_blocking_reason = format!("smoke command execution error: {error:#}");
                break;
            }
        };
        let pf_scan_result = match run_wayland_shell_command(pf_scan_command.as_str(), timeout_ms) {
            Ok(result) => result,
            Err(error) => {
                let reason = format!("pf scan execution error: {error:#}");
                attempts.push(json!({
                    "attempt": attempt,
                    "bridge_probe": bridge_probe_result
                        .as_ref()
                        .map(wayland_command_execution_json)
                        .unwrap_or(Value::Null),
                    "smoke": wayland_command_execution_json(&smoke_result),
                    "pf_scan": {
                        "command": pf_scan_command,
                        "execution_error": reason
                    },
                    "signatures": [],
                    "assessment": {
                        "status": "blocked",
                        "hang_related": false,
                        "blocking_reason": reason
                    },
                    "restart": Value::Null,
                    "retry_scheduled": false
                }));
                final_status = "blocked".to_string();
                final_blocking_reason = format!("pf scan execution error: {error:#}");
                break;
            }
        };

        let mut combined_logs = String::new();
        if let Some(bridge_probe_result) = bridge_probe_result.as_ref() {
            combined_logs.push_str(bridge_probe_result.stdout.as_str());
            combined_logs.push('\n');
            combined_logs.push_str(bridge_probe_result.stderr.as_str());
            combined_logs.push('\n');
        }
        combined_logs.push_str(smoke_result.stdout.as_str());
        combined_logs.push('\n');
        combined_logs.push_str(smoke_result.stderr.as_str());
        combined_logs.push('\n');
        combined_logs.push_str(pf_scan_result.stdout.as_str());
        combined_logs.push('\n');
        combined_logs.push_str(pf_scan_result.stderr.as_str());

        let signatures = classify_wayland_signatures(combined_logs.as_str());
        for signature in signatures.iter().copied() {
            signatures_seen.insert(signature.code().to_string());
        }
        let assessment = assess_wayland_attempt(&smoke_result, &pf_scan_result, &signatures);

        let mut restart_value = Value::Null;
        let mut retry_scheduled = false;
        if assessment.status == "fail" && assessment.hang_related && attempt < max_attempts {
            let Some(restart_command) = restart_command.as_ref() else {
                let reason =
                    "restart command is required for hang-related retry but --restart-command is missing"
                        .to_string();
                final_status = "blocked".to_string();
                final_blocking_reason = reason.clone();
                attempts.push(json!({
                    "attempt": attempt,
                    "bridge_probe": bridge_probe_result
                        .as_ref()
                        .map(wayland_command_execution_json)
                        .unwrap_or(Value::Null),
                    "smoke": wayland_command_execution_json(&smoke_result),
                    "pf_scan": wayland_command_execution_json(&pf_scan_result),
                    "signatures": wayland_signature_json(&signatures),
                    "assessment": {
                        "status": "blocked",
                        "hang_related": false,
                        "blocking_reason": reason
                    },
                    "restart": Value::Null,
                    "retry_scheduled": false
                }));
                break;
            };
            match run_wayland_shell_command(restart_command.as_str(), timeout_ms) {
                Ok(restart_result) => {
                    restart_value = wayland_command_execution_json(&restart_result);
                    if restart_result.success {
                        retry_scheduled = true;
                    } else {
                        final_status = "blocked".to_string();
                        final_blocking_reason =
                            wayland_command_failure_reason("restart", &restart_result);
                        attempts.push(json!({
                            "attempt": attempt,
                            "bridge_probe": bridge_probe_result
                                .as_ref()
                                .map(wayland_command_execution_json)
                                .unwrap_or(Value::Null),
                            "smoke": wayland_command_execution_json(&smoke_result),
                            "pf_scan": wayland_command_execution_json(&pf_scan_result),
                            "signatures": wayland_signature_json(&signatures),
                            "assessment": {
                                "status": "blocked",
                                "hang_related": false,
                                "blocking_reason": final_blocking_reason
                            },
                            "restart": restart_value,
                            "retry_scheduled": false
                        }));
                        break;
                    }
                }
                Err(error) => {
                    let reason = format!("restart command execution error: {error:#}");
                    final_status = "blocked".to_string();
                    final_blocking_reason = reason.clone();
                    attempts.push(json!({
                        "attempt": attempt,
                        "bridge_probe": bridge_probe_result
                            .as_ref()
                            .map(wayland_command_execution_json)
                            .unwrap_or(Value::Null),
                        "smoke": wayland_command_execution_json(&smoke_result),
                        "pf_scan": wayland_command_execution_json(&pf_scan_result),
                        "signatures": wayland_signature_json(&signatures),
                        "assessment": {
                            "status": "blocked",
                            "hang_related": false,
                            "blocking_reason": reason
                        },
                        "restart": Value::Null,
                        "retry_scheduled": false
                    }));
                    break;
                }
            }
        }

        attempts.push(json!({
            "attempt": attempt,
            "bridge_probe": bridge_probe_result
                .as_ref()
                .map(wayland_command_execution_json)
                .unwrap_or(Value::Null),
            "smoke": wayland_command_execution_json(&smoke_result),
            "pf_scan": wayland_command_execution_json(&pf_scan_result),
            "signatures": wayland_signature_json(&signatures),
            "assessment": {
                "status": assessment.status,
                "hang_related": assessment.hang_related,
                "blocking_reason": assessment.blocking_reason
            },
            "restart": restart_value,
            "retry_scheduled": retry_scheduled
        }));

        if assessment.status == "pass" {
            final_status = "pass".to_string();
            final_blocking_reason = "not_applicable".to_string();
            break;
        }
        if assessment.status == "blocked" {
            final_status = "blocked".to_string();
            final_blocking_reason = assessment.blocking_reason.clone();
            break;
        }
        if retry_scheduled {
            continue;
        }
        final_status = "fail".to_string();
        final_blocking_reason = "not_applicable".to_string();
        break;
    }

    emit_wayland_report(
        report_context,
        final_status.as_str(),
        final_blocking_reason,
        attempts,
        signatures_seen,
    )
}

fn normalize_wayland_command(value: Option<String>) -> Result<Option<String>> {
    match value {
        Some(raw) => {
            if raw.trim().is_empty() {
                Ok(None)
            } else {
                sanitize_line(raw.as_str(), 8192).map(Some)
            }
        }
        None => Ok(None),
    }
}

fn sanitize_job_id_for_filename(job_id: &str) -> String {
    let sanitized = job_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        "job".to_string()
    } else {
        sanitized
    }
}

fn wayland_report_path(evidence_dir: &Path, job_id: &str) -> PathBuf {
    let safe_job_id = sanitize_job_id_for_filename(job_id);
    evidence_dir.join(format!("wayland-{safe_job_id}-{}.json", unix_ms_now()))
}

fn emit_wayland_report(
    context: WaylandReportContext<'_>,
    status: &str,
    blocking_reason: String,
    attempts: Vec<Value>,
    signatures_seen: BTreeSet<String>,
) -> Result<()> {
    let WaylandReportContext {
        job_id,
        max_attempts,
        timeout_ms,
        evidence_dir,
        started_at_unix_ms,
    } = context;
    let signature_codes = signatures_seen.into_iter().collect::<Vec<String>>();
    let root_cause_top3 = if status == "pass" {
        Vec::new()
    } else {
        build_wayland_root_cause_top3(signature_codes.as_slice())
    };
    let mut report = json!({
        "job_id": job_id,
        "status": status,
        "blocked": status == "blocked",
        "blocking_reason": if status == "blocked" {
            if blocking_reason.trim().is_empty() {
                "unknown_blocking_reason".to_string()
            } else {
                blocking_reason
            }
        } else {
            "not_applicable".to_string()
        },
        "max_attempts": max_attempts,
        "timeout_ms": timeout_ms,
        "attempt_count": attempts.len(),
        "attempts": attempts,
        "signature_codes": signature_codes,
        "root_cause_top3": root_cause_top3,
        "started_at_unix_ms": started_at_unix_ms,
        "completed_at_unix_ms": unix_ms_now(),
        "report_path": Value::Null
    });

    let persist_result = (|| -> Result<PathBuf> {
        fs::create_dir_all(evidence_dir).with_context(|| {
            format!(
                "failed to create wayland evidence dir: {}",
                evidence_dir.display()
            )
        })?;
        let path = wayland_report_path(evidence_dir, job_id);
        fs::write(
            &path,
            format!("{}\n", serde_json::to_string_pretty(&report)?),
        )
        .with_context(|| format!("failed to write wayland report: {}", path.display()))?;
        Ok(path)
    })();

    match persist_result {
        Ok(path) => {
            report["report_path"] = json!(path.display().to_string());
        }
        Err(error) => {
            report["status"] = json!("blocked");
            report["blocked"] = json!(true);
            report["blocking_reason"] = json!(format!("evidence_write_failed: {error:#}"));
        }
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn build_wayland_root_cause_top3(signature_codes: &[String]) -> Vec<Value> {
    let has = |needle: &str| signature_codes.iter().any(|code| code == needle);
    let mut out = Vec::new();
    if has("clients_surfaces_toplevels_stalled") || has("wayland_listener_ready_timeout") {
        out.push(json!({
            "rank": 1,
            "hypothesis": "Wayland runtime dispatch が前進せず、clients/surfaces/toplevels が停滞している",
            "confidence": 0.86,
            "evidence": ["clients_surfaces_toplevels_stalled", "wayland_listener_ready_timeout"]
        }));
    }
    if has("wait_for_seq_err_not_found") {
        out.push(json!({
            "rank": out.len() + 1,
            "hypothesis": "RemoteOps completion 経路で wait_for_seq NotFound が連鎖し、応答欠落を誘発している",
            "confidence": 0.8,
            "evidence": ["wait_for_seq_err_not_found"]
        }));
    }
    if has("pid_4104_pf") {
        out.push(json!({
            "rank": out.len() + 1,
            "hypothesis": "app-low(pid=4104) のPFにより window生成フローが中断している",
            "confidence": 0.92,
            "evidence": ["pid_4104_pf"]
        }));
    }
    if has("token_required_for_exec") {
        out.push(json!({
            "rank": out.len() + 1,
            "hypothesis": "RemoteOps token の受け渡し不整合で exec が拒否され、検証が進行していない",
            "confidence": 0.76,
            "evidence": ["token_required_for_exec"]
        }));
    }
    if out.is_empty() {
        out.push(json!({
            "rank": 1,
            "hypothesis": "既知シグネチャ外の失敗。serial/remote_ops 応答履歴の突合が必要",
            "confidence": 0.5,
            "evidence": []
        }));
    }
    if out.len() > 3 {
        out.truncate(3);
    }
    for (idx, item) in out.iter_mut().enumerate() {
        item["rank"] = json!(idx + 1);
    }
    out
}

fn run_wayland_shell_command(
    command_text: &str,
    timeout_ms: u64,
) -> Result<WaylandCommandExecution> {
    let mut child = Command::new("sh")
        .arg("-lc")
        .arg(command_text)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn command: {command_text}"))?;

    let mut stdout_reader = child
        .stdout
        .take()
        .with_context(|| format!("failed to capture stdout pipe: {command_text}"))?;
    let mut stderr_reader = child
        .stderr
        .take()
        .with_context(|| format!("failed to capture stderr pipe: {command_text}"))?;

    let started = Instant::now();
    let stdout_thread = thread::spawn(move || -> Vec<u8> {
        let mut out = Vec::new();
        let _ = stdout_reader.read_to_end(&mut out);
        out
    });
    let stderr_thread = thread::spawn(move || -> Vec<u8> {
        let mut out = Vec::new();
        let _ = stderr_reader.read_to_end(&mut out);
        out
    });

    let mut timed_out = false;
    let timeout = Duration::from_millis(timeout_ms.max(1));
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("failed to wait command: {command_text}"))?
        {
            break status;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            child.kill().ok();
            break child
                .wait()
                .with_context(|| format!("failed to collect timed-out command: {command_text}"))?;
        }
        thread::sleep(Duration::from_millis(20));
    };

    let stdout = String::from_utf8_lossy(&stdout_thread.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&stderr_thread.join().unwrap_or_default()).to_string();
    Ok(WaylandCommandExecution {
        command: command_text.to_string(),
        status_code: status.code(),
        success: status.success() && !timed_out,
        timed_out,
        duration_ms: started.elapsed().as_millis(),
        stdout,
        stderr,
    })
}

fn wayland_command_execution_json(result: &WaylandCommandExecution) -> Value {
    json!({
        "command": result.command,
        "status_code": result.status_code,
        "success": result.success,
        "timed_out": result.timed_out,
        "duration_ms": result.duration_ms,
        "stdout": result.stdout,
        "stderr": result.stderr
    })
}

fn wayland_command_failure_reason(stage: &str, result: &WaylandCommandExecution) -> String {
    if result.timed_out {
        return format!("{stage} command timed out after {}ms", result.duration_ms);
    }
    if let Some(status_code) = result.status_code {
        return format!("{stage} command failed with exit code {status_code}");
    }
    format!("{stage} command failed")
}

fn classify_wayland_signatures(log_text: &str) -> Vec<WaylandSignatureKind> {
    let normalized = log_text.to_ascii_lowercase();
    let mut out = Vec::new();
    if normalized.contains("token required for exec") {
        out.push(WaylandSignatureKind::TokenRequiredForExec);
    }
    if normalized.contains("wayland listener ready timeout")
        || normalized.contains("wayland listener wait timeout")
        || log_text.contains("wayland listener ready 待機がタイムアウトしました")
    {
        out.push(WaylandSignatureKind::WaylandListenerReadyTimeout);
    }
    if normalized.contains("pid=4104 pf") {
        out.push(WaylandSignatureKind::Pid4104Pf);
    }
    if normalized.contains("wait_for_seq err=notfound") {
        out.push(WaylandSignatureKind::WaitForSeqErrNotFound);
    }
    if detect_clients_surfaces_toplevels_stall(log_text) {
        out.push(WaylandSignatureKind::ClientsSurfacesToplevelsStalled);
    }
    out
}

fn wayland_signature_json(signatures: &[WaylandSignatureKind]) -> Vec<Value> {
    signatures
        .iter()
        .map(|signature| {
            json!({
                "code": signature.code(),
                "signature": signature.signature(),
                "hang_related": signature.hang_related(),
            })
        })
        .collect()
}

fn detect_clients_surfaces_toplevels_stall(log_text: &str) -> bool {
    let mut previous: Option<(i64, i64, i64)> = None;
    let mut streak = 0usize;
    for line in log_text.lines() {
        let Some(counters) = parse_clients_surfaces_toplevels(line) else {
            continue;
        };
        if previous == Some(counters) {
            streak += 1;
        } else {
            previous = Some(counters);
            streak = 1;
        }
        if streak >= 3 {
            return true;
        }
    }
    false
}

fn parse_clients_surfaces_toplevels(line: &str) -> Option<(i64, i64, i64)> {
    let normalized = line.to_ascii_lowercase();
    let clients = extract_metric_value(normalized.as_str(), "clients")?;
    let surfaces = extract_metric_value(normalized.as_str(), "surfaces")?;
    let toplevels = extract_metric_value(normalized.as_str(), "toplevels")?;
    Some((clients, surfaces, toplevels))
}

fn extract_metric_value(line: &str, key: &str) -> Option<i64> {
    extract_metric_value_with_sep(line, key, '=')
        .or_else(|| extract_metric_value_with_sep(line, key, ':'))
}

fn extract_metric_value_with_sep(line: &str, key: &str, sep: char) -> Option<i64> {
    let pattern = format!("{key}{sep}");
    let index = line.find(pattern.as_str())?;
    let bytes = line.as_bytes();
    let mut cursor = index + pattern.len();
    while cursor < bytes.len() {
        let byte = bytes[cursor];
        if byte == b' ' || byte == b'\t' {
            cursor += 1;
            continue;
        }
        break;
    }
    let start = cursor;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if start == cursor {
        return None;
    }
    line[start..cursor].parse::<i64>().ok()
}

fn assess_wayland_attempt(
    smoke_result: &WaylandCommandExecution,
    pf_scan_result: &WaylandCommandExecution,
    signatures: &[WaylandSignatureKind],
) -> WaylandAttemptAssessment {
    let has_signatures = !signatures.is_empty();
    let hang_related = signatures.iter().any(|signature| signature.hang_related());
    let pf_scan_is_no_match = pf_scan_result.status_code == Some(1) && !pf_scan_result.timed_out;

    if !pf_scan_result.success && !pf_scan_is_no_match {
        return WaylandAttemptAssessment {
            status: "blocked",
            hang_related: false,
            blocking_reason: wayland_command_failure_reason("pf scan", pf_scan_result),
        };
    }
    if !smoke_result.success {
        if has_signatures {
            return WaylandAttemptAssessment {
                status: "fail",
                hang_related,
                blocking_reason: "not_applicable".to_string(),
            };
        }
        return WaylandAttemptAssessment {
            status: "blocked",
            hang_related: false,
            blocking_reason: wayland_command_failure_reason("smoke", smoke_result),
        };
    }
    if !has_signatures {
        return WaylandAttemptAssessment {
            status: "pass",
            hang_related: false,
            blocking_reason: "not_applicable".to_string(),
        };
    }
    WaylandAttemptAssessment {
        status: "fail",
        hang_related,
        blocking_reason: "not_applicable".to_string(),
    }
}

fn decision_score(
    job_id: String,
    gate_report: Option<PathBuf>,
    eval_report: Option<PathBuf>,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let report = build_decision_policy_report(job_id.as_str(), gate_report, eval_report)?;
    let path = decision_report_path(job_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create decision directory: {}", parent.display())
        })?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&report)?),
    )
    .with_context(|| format!("failed to write decision report: {}", path.display()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "decision_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn decision_report_get_latest(job_id: String) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let (path, report) = load_latest_json_report_for_job_from_dir_strict(
        Path::new(DEFAULT_DECISIONS_DIR),
        job_id.as_str(),
        "decision report",
    )?
    .with_context(|| format!("decision report not found for job-id: {job_id}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "decision_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn search_run(
    job_id: String,
    budget: usize,
    top_k: usize,
    candidates: Vec<String>,
    decision_report: Option<PathBuf>,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let report = build_search_report(job_id.as_str(), budget, top_k, candidates, decision_report)?;
    let path = search_report_path(job_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create search directory: {}", parent.display()))?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&report)?),
    )
    .with_context(|| format!("failed to write search report: {}", path.display()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "search_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn search_report_get_latest(job_id: String) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let (path, report) = load_latest_json_report_for_job_from_dir_strict(
        Path::new(DEFAULT_SEARCH_DIR),
        job_id.as_str(),
        "search report",
    )?
    .with_context(|| format!("search report not found for job-id: {job_id}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "search_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn audit_run(
    job_id: String,
    decision_report: Option<PathBuf>,
    search_report: Option<PathBuf>,
    horizon_days: u32,
    min_kpi_score: i64,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let report = build_audit_report(
        job_id.as_str(),
        decision_report,
        search_report,
        horizon_days,
        min_kpi_score,
    )?;
    let path = audit_report_path(job_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create audit directory: {}", parent.display()))?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&report)?),
    )
    .with_context(|| format!("failed to write audit report: {}", path.display()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "audit_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn audit_report_get_latest(job_id: String) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let (path, report) = load_latest_json_report_for_job_from_dir_strict(
        Path::new(DEFAULT_AUDITS_DIR),
        job_id.as_str(),
        "audit report",
    )?
    .with_context(|| format!("audit report not found for job-id: {job_id}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "audit_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

#[derive(Debug, Clone)]
struct ScorerInputContract {
    decision_class: String,
    approval_required: bool,
    auto_apply_eligible: bool,
    gate_risk_score: f64,
    eval_verdict: String,
    eval_score: i64,
    eval_min_score: i64,
}

#[derive(Debug, Clone)]
struct GoNoGoMachineVerdict {
    approved: bool,
    decision_class_ok: bool,
    approval_required_ok: bool,
    auto_apply_eligible_ok: bool,
    eval_verdict_ok: bool,
    score_threshold_ok: bool,
    reason_codes: Vec<String>,
}

fn value_at_path<'a>(doc: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = doc;
    for key in path {
        current = current.get(*key)?;
    }
    Some(current)
}

fn render_json_path(path: &[&str]) -> String {
    path.join(".")
}

fn strict_i64_from_value(value: &Value, field: &str, report_label: &str) -> Result<i64> {
    if let Some(parsed) = eval_i64_value(value) {
        return Ok(parsed);
    }
    if let Some(parsed) = value.as_f64() {
        if !parsed.is_finite() {
            bail!("{report_label} fail-closed: {field} must be finite number: {report_label}");
        }
        bail!("{report_label} fail-closed: {field} must be integer: {report_label}");
    }
    bail!("{report_label} fail-closed: {field} type mismatch: {report_label}");
}

fn require_i64_path(doc: &Value, path: &[&str], report_label: &str) -> Result<i64> {
    let field = render_json_path(path);
    let value = value_at_path(doc, path)
        .with_context(|| format!("{report_label} fail-closed: missing {field}: {report_label}"))?;
    strict_i64_from_value(value, field.as_str(), report_label)
}

fn require_bool_path(doc: &Value, path: &[&str], report_label: &str) -> Result<bool> {
    let field = render_json_path(path);
    value_at_path(doc, path)
        .and_then(|value| value.as_bool())
        .with_context(|| {
            format!("{report_label} fail-closed: missing or invalid {field}: {report_label}")
        })
}

fn require_string_path(doc: &Value, path: &[&str], report_label: &str) -> Result<String> {
    let field = render_json_path(path);
    value_at_path(doc, path)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .with_context(|| {
            format!("{report_label} fail-closed: missing or invalid {field}: {report_label}")
        })
}

fn optional_f64_path(doc: &Value, path: &[&str], report_label: &str) -> Result<Option<f64>> {
    let Some(value) = value_at_path(doc, path) else {
        return Ok(None);
    };
    let field = render_json_path(path);
    let parsed = value.as_f64().with_context(|| {
        format!(
            "{report_label} fail-closed: {field} type mismatch (expected number): {report_label}"
        )
    })?;
    if !parsed.is_finite() {
        bail!("{report_label} fail-closed: {field} must be finite: {report_label}");
    }
    Ok(Some(parsed))
}

fn strict_eval_verdict(report: &Value, eval_report_path: &Path) -> Result<String> {
    if let Some(value) = value_at_path(report, &["verdict"]).and_then(|value| value.as_str()) {
        let trimmed = value.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    if let Some(value) =
        value_at_path(report, &["summary", "verdict"]).and_then(|value| value.as_str())
    {
        let trimmed = value.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            return Ok(trimmed);
        }
    }
    bail!(
        "scorer input contract fail-closed: eval report missing verdict: {}",
        eval_report_path.display()
    );
}

fn strict_eval_score(report: &Value, eval_report_path: &Path) -> Result<i64> {
    if let Some(value) = value_at_path(report, &["score"]) {
        return strict_i64_from_value(
            value,
            "score",
            format!(
                "scorer input contract (eval report {})",
                eval_report_path.display()
            )
            .as_str(),
        );
    }
    if let Some(value) = value_at_path(report, &["summary", "score"]) {
        return strict_i64_from_value(
            value,
            "summary.score",
            format!(
                "scorer input contract (eval report {})",
                eval_report_path.display()
            )
            .as_str(),
        );
    }
    bail!(
        "scorer input contract fail-closed: eval report missing score: {}",
        eval_report_path.display()
    );
}

fn strict_eval_threshold_min_score(report: &Value, eval_report_path: &Path) -> Result<i64> {
    if let Some(value) = value_at_path(report, &["threshold", "min_score"]) {
        return strict_i64_from_value(
            value,
            "threshold.min_score",
            format!(
                "scorer input contract (eval report {})",
                eval_report_path.display()
            )
            .as_str(),
        );
    }
    if let Some(value) = value_at_path(report, &["summary", "threshold", "min_score"]) {
        return strict_i64_from_value(
            value,
            "summary.threshold.min_score",
            format!(
                "scorer input contract (eval report {})",
                eval_report_path.display()
            )
            .as_str(),
        );
    }
    bail!(
        "scorer input contract fail-closed: eval report missing threshold.min_score: {}",
        eval_report_path.display()
    );
}

fn validate_scorer_input_contract(
    gate_report_path: &Path,
    gate_report_doc: &Value,
    eval_report_path: &Path,
    eval_report_doc: &Value,
) -> Result<ScorerInputContract> {
    let decision_class = require_string_path(
        gate_report_doc,
        &["decision_class"],
        format!(
            "scorer input contract (gate report {})",
            gate_report_path.display()
        )
        .as_str(),
    )?
    .to_ascii_lowercase();
    if !matches!(
        decision_class.as_str(),
        "auto_apply" | "human_review" | "blocked"
    ) {
        bail!(
            "unsupported gate decision_class for scorer-v1: {}",
            decision_class
        );
    }
    let approval_required = require_bool_path(
        gate_report_doc,
        &["approval_required"],
        format!(
            "scorer input contract (gate report {})",
            gate_report_path.display()
        )
        .as_str(),
    )?;
    let auto_apply_eligible = require_bool_path(
        gate_report_doc,
        &["auto_apply_eligible"],
        format!(
            "scorer input contract (gate report {})",
            gate_report_path.display()
        )
        .as_str(),
    )?;
    let gate_risk_score = optional_f64_path(
        gate_report_doc,
        &["risk_score"],
        format!(
            "scorer input contract (gate report {})",
            gate_report_path.display()
        )
        .as_str(),
    )?
    .unwrap_or(match decision_class.as_str() {
        "auto_apply" => 0.2,
        "human_review" => 0.6,
        "blocked" => 1.0,
        _ => 1.0,
    })
    .clamp(0.0, 1.0);

    let eval_verdict = strict_eval_verdict(eval_report_doc, eval_report_path)?;
    let eval_score = strict_eval_score(eval_report_doc, eval_report_path)?;
    let eval_min_score = strict_eval_threshold_min_score(eval_report_doc, eval_report_path)?;
    Ok(ScorerInputContract {
        decision_class,
        approval_required,
        auto_apply_eligible,
        gate_risk_score,
        eval_verdict,
        eval_score,
        eval_min_score,
    })
}

fn evaluate_go_no_go_machine(
    decision_class: &str,
    approval_required: bool,
    auto_apply_eligible: bool,
    eval_verdict: &str,
    score: i64,
    min_score: i64,
) -> GoNoGoMachineVerdict {
    let decision_class_ok = decision_class == "auto_apply";
    let approval_required_ok = !approval_required;
    let auto_apply_eligible_ok = auto_apply_eligible;
    let eval_verdict_ok = eval_verdict.eq_ignore_ascii_case("pass");
    let score_threshold_ok = score >= min_score;
    let mut reason_codes = Vec::new();
    if !decision_class_ok {
        reason_codes.push("decision_class_not_auto_apply".to_string());
    }
    if !approval_required_ok {
        reason_codes.push("approval_required_true".to_string());
    }
    if !auto_apply_eligible_ok {
        reason_codes.push("auto_apply_not_eligible".to_string());
    }
    if !eval_verdict_ok {
        reason_codes.push("eval_verdict_not_pass".to_string());
    }
    if !score_threshold_ok {
        reason_codes.push("score_below_threshold_min_score".to_string());
    }
    GoNoGoMachineVerdict {
        approved: reason_codes.is_empty(),
        decision_class_ok,
        approval_required_ok,
        auto_apply_eligible_ok,
        eval_verdict_ok,
        score_threshold_ok,
        reason_codes,
    }
}

fn evaluate_rollback_required(
    rollback_triggered: bool,
    release_state: Option<&str>,
    canary_result: Option<&str>,
) -> bool {
    rollback_triggered
        || matches!(release_state, Some("rollback_required" | "rolled_back"))
        || matches!(canary_result, Some("fail"))
}

fn normalize_taxonomy_alias_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['_', '-'], ".")
}

fn taxonomy_unknown_reason(raw_taxonomy: &str, source: &str, reason: &str) -> String {
    let raw = raw_taxonomy.trim();
    let seed = if !raw.is_empty() {
        raw
    } else if !reason.trim().is_empty() {
        reason
    } else {
        source
    };
    let compact = seed
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>();
    let compact = compact.trim_matches('_');
    if compact.is_empty() {
        "taxonomy_unknown:unspecified".to_string()
    } else {
        format!("taxonomy_unknown:{compact}")
    }
}

fn canonicalize_failure_taxonomy(
    raw_taxonomy: &str,
    source: &str,
    reason: &str,
) -> (String, Option<String>) {
    let alias = normalize_taxonomy_alias_key(raw_taxonomy);
    let inferred = normalize_failure_taxonomy(source, reason).to_string();
    let canonical = match alias.as_str() {
        "stability.crash" | "crash" | "panic" | "kernel.panic" | "kernel.crash" => {
            "stability.crash".to_string()
        }
        "stability.timeout" | "timeout" | "hang" | "deadlock" => "stability.timeout".to_string(),
        "integrity.data" | "integrity.mismatch" | "data.corruption" | "corruption" => {
            "integrity.data".to_string()
        }
        "security.policy" | "policy" | "allowlist" | "unauthorized" => {
            "security.policy".to_string()
        }
        "runtime.network" | "network" | "dns" | "socket" => "runtime.network".to_string(),
        "quality.regression" | "regression" | "quality" | "threshold" => {
            "quality.regression".to_string()
        }
        "release.canary" | "canary" | "rollback" | "health" => "release.canary".to_string(),
        "unknown.other" => "unknown.other".to_string(),
        _ if !alias.is_empty() => inferred.clone(),
        _ => inferred.clone(),
    };
    let unknown_reason = if canonical == "unknown.other" {
        Some(taxonomy_unknown_reason(raw_taxonomy, source, reason))
    } else {
        None
    };
    (canonical, unknown_reason)
}

fn validate_scorer_output_contract(report: &Value, report_label: &str) -> Result<()> {
    let scorer_version = require_string_path(report, &["scorer_version"], report_label)?;
    if scorer_version != "v1" {
        bail!("{report_label} fail-closed: scorer_version must be v1: {report_label}");
    }
    let total_score = require_i64_path(report, &["total_score"], report_label)?;
    if !(0..=100).contains(&total_score) {
        bail!("{report_label} fail-closed: total_score out of range [0,100]: {report_label}");
    }
    let verdict = require_string_path(report, &["verdict"], report_label)?;
    if !matches!(verdict.as_str(), "go" | "review" | "no_go") {
        bail!("{report_label} fail-closed: invalid verdict={verdict}: {report_label}");
    }

    let decision_class = require_string_path(
        report,
        &["components", "gate", "decision_class"],
        report_label,
    )?;
    if !matches!(
        decision_class.as_str(),
        "auto_apply" | "human_review" | "blocked"
    ) {
        bail!(
            "{report_label} fail-closed: invalid components.gate.decision_class={decision_class}: {report_label}"
        );
    }
    let _ = require_bool_path(
        report,
        &["components", "gate", "approval_required"],
        report_label,
    )?;
    let _ = require_bool_path(
        report,
        &["components", "gate", "auto_apply_eligible"],
        report_label,
    )?;
    let gate_risk_score =
        require_i64_path(report, &["components", "gate", "penalty"], report_label)?;
    if gate_risk_score < 0 {
        bail!("{report_label} fail-closed: components.gate.penalty must be >= 0: {report_label}");
    }
    let risk_score = value_at_path(report, &["components", "gate", "risk_score"])
        .and_then(|value| value.as_f64())
        .with_context(|| {
            format!(
                "{report_label} fail-closed: missing or invalid components.gate.risk_score: {report_label}"
            )
        })?;
    if !risk_score.is_finite() {
        bail!(
            "{report_label} fail-closed: components.gate.risk_score must be finite: {report_label}"
        );
    }
    let _ = require_string_path(report, &["components", "eval", "verdict"], report_label)?;
    let _ = require_i64_path(report, &["components", "eval", "score"], report_label)?;
    let _ = require_i64_path(report, &["components", "eval", "min_score"], report_label)?;
    let _ = require_bool_path(report, &["go_no_go"], report_label)?;
    let _ = require_bool_path(report, &["go_no_go_machine", "approved"], report_label)?;
    let _ = require_bool_path(
        report,
        &["rollback_evaluator", "rollback_triggered"],
        report_label,
    )?;
    let _ = require_bool_path(
        report,
        &["rollback_evaluator", "rollback_required"],
        report_label,
    )?;
    value_at_path(report, &["failure_taxonomy", "counts"])
        .and_then(|value| value.as_object())
        .with_context(|| {
            format!(
                "{report_label} fail-closed: failure_taxonomy.counts must be object: {report_label}"
            )
        })?;
    Ok(())
}

fn build_decision_policy_report(
    job_id: &str,
    gate_report: Option<PathBuf>,
    eval_report: Option<PathBuf>,
) -> Result<Value> {
    let (gate_report_path, gate_report_doc) =
        resolve_gate_report_for_canary_start(job_id, gate_report)?;
    let (eval_report_path, eval, eval_report_doc) =
        resolve_eval_report_for_auto_promote(job_id, eval_report)?;
    let scorer_contract = validate_scorer_input_contract(
        gate_report_path.as_path(),
        &gate_report_doc,
        eval_report_path.as_path(),
        &eval_report_doc,
    )?;
    let gate_base_points = match scorer_contract.decision_class.as_str() {
        "auto_apply" => 45i64,
        "human_review" => 30i64,
        "blocked" => 5i64,
        _ => bail!(
            "unsupported gate decision_class for scorer-v1: {}",
            scorer_contract.decision_class
        ),
    };
    let gate_penalty = (scorer_contract.gate_risk_score * 20.0).round() as i64;
    let gate_points = (gate_base_points - gate_penalty).clamp(0, 45);

    let mut eval_points = if eval.pass { 30 } else { 5 };
    let delta = scorer_contract.eval_score - scorer_contract.eval_min_score;
    if delta >= 0 {
        eval_points += (delta / 5).clamp(0, 15);
    } else {
        eval_points -= ((-delta) / 4).clamp(0, 20);
    }
    if !eval.pass {
        eval_points = eval_points.min(10);
    }
    let eval_points = eval_points.clamp(0, 35);

    let latest_release = load_latest_release_for_job(job_id)?;
    let mut candidate_manifest_sha256 = if let Some(release) = latest_release.as_ref() {
        release_manifest_fingerprint(release)?
    } else {
        None
    };
    let mut prior_signals =
        extract_prior_failure_signals_for_job(job_id, candidate_manifest_sha256.as_deref())?;
    if candidate_manifest_sha256.is_none() {
        candidate_manifest_sha256 = prior_signals
            .iter()
            .find_map(|signal| signal.candidate_manifest_sha256.clone());
        if candidate_manifest_sha256.is_some() {
            prior_signals = extract_prior_failure_signals_for_job(
                job_id,
                candidate_manifest_sha256.as_deref(),
            )?;
        }
    }

    let blacklist_store = load_failure_blacklist_store()?;
    let blacklist_entry = candidate_manifest_sha256
        .as_ref()
        .and_then(|fingerprint| blacklist_store.entries.get(fingerprint).cloned());

    let mut taxonomy_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut taxonomy_unknown_reasons = BTreeSet::new();
    let mut canonical_prior_signals = Vec::with_capacity(prior_signals.len());
    for mut signal in prior_signals {
        let (canonical, unknown_reason) = canonicalize_failure_taxonomy(
            signal.taxonomy_class.as_str(),
            signal.source.as_str(),
            signal.reason.as_str(),
        );
        signal.taxonomy_class = canonical.clone();
        if let Some(reason) = unknown_reason {
            taxonomy_unknown_reasons.insert(reason);
        }
        let count = taxonomy_counts.entry(canonical).or_insert(0);
        *count = count.saturating_add(1);
        canonical_prior_signals.push(signal);
    }
    if let Some(entry) = blacklist_entry.as_ref() {
        let (taxonomy, unknown_reason) = canonicalize_failure_taxonomy(
            "",
            entry.last_source.as_str(),
            entry.last_reason.as_str(),
        );
        if let Some(reason) = unknown_reason {
            taxonomy_unknown_reasons.insert(reason);
        }
        let count = taxonomy_counts.entry(taxonomy).or_insert(0);
        *count = count.saturating_add(entry.count.max(1));
    }

    let severe_taxonomy_count = canonical_prior_signals
        .iter()
        .filter(|signal| {
            signal.taxonomy_class == "stability.crash" || signal.taxonomy_class == "integrity.data"
        })
        .count();
    let prior_penalty = i64::try_from(canonical_prior_signals.len())
        .unwrap_or(i64::MAX)
        .saturating_mul(2);
    let blacklist_penalty = blacklist_entry
        .as_ref()
        .map(|entry| {
            i64::try_from(entry.count)
                .unwrap_or(i64::MAX)
                .saturating_mul(4)
        })
        .unwrap_or(0);
    let severe_penalty = i64::try_from(severe_taxonomy_count)
        .unwrap_or(i64::MAX)
        .saturating_mul(3);
    let memory_penalty = prior_penalty
        .saturating_add(blacklist_penalty)
        .saturating_add(severe_penalty)
        .min(30);
    let memory_points = (20 - memory_penalty.min(20)).max(0);

    let total_score = gate_points
        .saturating_add(eval_points)
        .saturating_add(memory_points)
        .clamp(0, 100);
    let verdict =
        if scorer_contract.decision_class == "blocked" || !eval.pass || blacklist_entry.is_some() {
            "no_go".to_string()
        } else if total_score >= 80 {
            "go".to_string()
        } else if total_score >= 60 {
            "review".to_string()
        } else {
            "no_go".to_string()
        };
    let latest_canary_assessment = if let Some(release) = latest_release.as_ref() {
        load_latest_canary_assessment_reference(release)?
    } else {
        None
    };
    let rollback_triggered = latest_canary_assessment
        .as_ref()
        .and_then(|assessment| assessment.get("rollback_triggered"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let rollback_required = evaluate_rollback_required(
        rollback_triggered,
        latest_release
            .as_ref()
            .map(|release| release.state.as_str()),
        latest_canary_assessment
            .as_ref()
            .and_then(|assessment| assessment.get("result"))
            .and_then(|value| value.as_str()),
    );

    let go_no_go_machine = evaluate_go_no_go_machine(
        scorer_contract.decision_class.as_str(),
        scorer_contract.approval_required,
        scorer_contract.auto_apply_eligible,
        scorer_contract.eval_verdict.as_str(),
        scorer_contract.eval_score,
        scorer_contract.eval_min_score,
    );
    let go_no_go = go_no_go_machine.approved && verdict == "go" && !rollback_required;
    let go_no_go_reason_codes = {
        let mut reasons = go_no_go_machine.reason_codes.clone();
        if verdict != "go" {
            reasons.push("decision_policy_verdict_not_go".to_string());
        }
        if rollback_required {
            reasons.push("rollback_required".to_string());
        }
        reasons
    };

    let report = json!({
        "job_id": job_id,
        "scorer_version": "v1",
        "gate_report_path": gate_report_path.display().to_string(),
        "eval_report_path": eval_report_path.display().to_string(),
        "components": {
            "gate": {
                "decision_class": scorer_contract.decision_class,
                "approval_required": scorer_contract.approval_required,
                "auto_apply_eligible": scorer_contract.auto_apply_eligible,
                "risk_score": scorer_contract.gate_risk_score,
                "base_points": gate_base_points,
                "penalty": gate_penalty,
                "points": gate_points
            },
            "eval": {
                "path": eval.path,
                "pass": eval.pass,
                "verdict": scorer_contract.eval_verdict,
                "score": scorer_contract.eval_score,
                "min_score": scorer_contract.eval_min_score,
                "threshold_met": scorer_contract.eval_score >= scorer_contract.eval_min_score,
                "points": eval_points
            },
            "release_memory": {
                "failure_blacklist_path": failure_blacklist_path().display().to_string(),
                "prior_memory_path": prior_memory_path().display().to_string(),
                "candidate_manifest_sha256": candidate_manifest_sha256,
                "prior_failure_count": canonical_prior_signals.len(),
                "blacklist_hit": blacklist_entry.is_some(),
                "blacklist_entry": blacklist_entry,
                "penalty": memory_penalty,
                "points": memory_points
            }
        },
        "failure_taxonomy": {
            "counts": taxonomy_counts,
            "unknown_reasons": taxonomy_unknown_reasons.into_iter().collect::<Vec<_>>(),
            "samples": canonical_prior_signals.into_iter().take(20).collect::<Vec<_>>()
        },
        "latest_release": latest_release.as_ref().map(|release| json!({
            "release_id": release.release_id,
            "state": release.state
        })),
        "latest_canary_assessment": latest_canary_assessment,
        "rollback_evaluator": {
            "rollback_triggered": rollback_triggered,
            "rollback_required": rollback_required
        },
        "go_no_go_machine": {
            "approved": go_no_go_machine.approved,
            "reason_codes": go_no_go_machine.reason_codes,
            "decision_class_ok": go_no_go_machine.decision_class_ok,
            "approval_required_ok": go_no_go_machine.approval_required_ok,
            "auto_apply_eligible_ok": go_no_go_machine.auto_apply_eligible_ok,
            "eval_verdict_ok": go_no_go_machine.eval_verdict_ok,
            "score_threshold_ok": go_no_go_machine.score_threshold_ok,
            "score": scorer_contract.eval_score,
            "threshold_min_score": scorer_contract.eval_min_score
        },
        "total_score": total_score,
        "verdict": verdict,
        "go_no_go": go_no_go,
        "go_no_go_reason_codes": go_no_go_reason_codes,
        "created_at_unix_ms": unix_ms_now()
    });
    validate_scorer_output_contract(
        &report,
        format!("decision score output (job_id={job_id})").as_str(),
    )?;
    Ok(report)
}

fn build_search_report(
    job_id: &str,
    budget: usize,
    top_k: usize,
    candidates: Vec<String>,
    decision_report: Option<PathBuf>,
) -> Result<Value> {
    if budget == 0 {
        bail!("search run fail-closed: --budget must be >= 1");
    }
    if top_k == 0 {
        bail!("search run fail-closed: --top-k must be >= 1");
    }
    if top_k > budget {
        bail!("search run fail-closed: --top-k must be <= --budget");
    }
    let record = load_job(job_id)?;
    let (decision_path, decision_doc) = resolve_decision_report_for_job(job_id, decision_report)?;
    let decision_total_score = decision_doc
        .get("total_score")
        .and_then(eval_i64_value)
        .with_context(|| {
            format!(
                "search run fail-closed: decision report missing total_score: {}",
                decision_path.display()
            )
        })?;
    let taxonomy_classes = decision_doc
        .get("failure_taxonomy")
        .and_then(|value| value.get("counts"))
        .and_then(|value| value.as_object())
        .map(|items| {
            items
                .keys()
                .map(|raw| canonicalize_failure_taxonomy(raw.as_str(), "", "").0)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let seeds = if candidates.is_empty() {
        vec![record.symptom_query]
    } else {
        candidates
    }
    .into_iter()
    .map(|raw| sanitize_line(raw.as_str(), 2048))
    .collect::<Result<Vec<_>>>()?;
    if seeds.is_empty() {
        bail!("search run fail-closed: no candidate seed is available");
    }

    let mut queue = seeds
        .into_iter()
        .map(|query| SearchQueueItem {
            query,
            parent_id: None,
            depth: 0,
        })
        .collect::<VecDeque<_>>();
    let mut processed = Vec::new();
    let mut consumed = 0usize;
    let mut sequence_no = 0usize;
    let mut parallel_peak_inflight = 0usize;

    while consumed < budget && !queue.is_empty() {
        let inflight = queue.len().min(budget.saturating_sub(consumed)).min(3usize);
        parallel_peak_inflight = parallel_peak_inflight.max(inflight);
        let mut batch = Vec::with_capacity(inflight);
        for _ in 0..inflight {
            if let Some(item) = queue.pop_front() {
                batch.push(item);
            }
        }

        let mut expansions = Vec::new();
        for item in batch {
            sequence_no = sequence_no.saturating_add(1);
            let candidate_id = format!("cand-{sequence_no}");
            let (score, rationale) = score_search_candidate_v1(
                item.query.as_str(),
                decision_total_score,
                item.depth,
                taxonomy_classes.as_slice(),
            );
            processed.push(SearchCandidateRecord {
                candidate_id: candidate_id.clone(),
                parent_id: item.parent_id.clone(),
                query: item.query.clone(),
                score,
                rationale,
                depth: item.depth,
            });
            consumed = consumed.saturating_add(1);
            if consumed < budget {
                for next in generate_search_expansions(item.query.as_str()) {
                    expansions.push(SearchQueueItem {
                        query: next,
                        parent_id: Some(candidate_id.clone()),
                        depth: item.depth.saturating_add(1),
                    });
                }
            }
            if consumed >= budget {
                break;
            }
        }
        for next in expansions {
            queue.push_back(next);
        }
    }

    processed.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.candidate_id.cmp(&right.candidate_id))
    });
    let retained = processed
        .iter()
        .take(top_k.min(processed.len()))
        .cloned()
        .collect::<Vec<_>>();
    let budget_used = processed.len();
    let top_k_selected = retained.len();
    let budget_exhausted = budget_used >= budget;

    Ok(json!({
        "job_id": job_id,
        "search_version": "v1",
        "decision_report_path": decision_path.display().to_string(),
        "decision_total_score": decision_total_score,
        "supervisor": {
            "budget": budget,
            "budget_used": budget_used,
            "budget_exhausted": budget_exhausted,
            "parallel_peak_inflight": parallel_peak_inflight.max(1),
            "processed": processed.len(),
            "remaining_queue": queue.len(),
            "top_k_selected": top_k_selected
        },
        "retained_top_k": retained,
        "processed_candidates": processed,
        "created_at_unix_ms": unix_ms_now()
    }))
}

fn build_audit_report(
    job_id: &str,
    decision_report: Option<PathBuf>,
    search_report: Option<PathBuf>,
    horizon_days: u32,
    min_kpi_score: i64,
) -> Result<Value> {
    if horizon_days == 0 {
        bail!("audit run fail-closed: --horizon-days must be >= 1");
    }
    if !(0..=100).contains(&min_kpi_score) {
        bail!("audit run fail-closed: --min-kpi-score must be in [0, 100]");
    }

    let (decision_path, decision_doc) = resolve_decision_report_for_job(job_id, decision_report)?;
    let (search_path, search_doc) = resolve_search_report_for_job(job_id, search_report)?;

    let decision_total_score = decision_doc
        .get("total_score")
        .and_then(eval_i64_value)
        .with_context(|| {
            format!(
                "audit run fail-closed: decision report missing total_score: {}",
                decision_path.display()
            )
        })?;
    let decision_verdict = decision_doc
        .get("verdict")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .with_context(|| {
            format!(
                "audit run fail-closed: decision report missing verdict: {}",
                decision_path.display()
            )
        })?
        .to_string();
    let release_memory_penalty = decision_doc
        .get("components")
        .and_then(|value| value.get("release_memory"))
        .and_then(|value| value.get("penalty"))
        .and_then(eval_i64_value)
        .unwrap_or(0);
    let taxonomy_count = decision_doc
        .get("failure_taxonomy")
        .and_then(|value| value.get("counts"))
        .and_then(|value| value.as_object())
        .map(|items| items.len())
        .unwrap_or(0);
    let gate_decision_class = require_string_path(
        &decision_doc,
        &["components", "gate", "decision_class"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let gate_approval_required = require_bool_path(
        &decision_doc,
        &["components", "gate", "approval_required"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let gate_auto_apply_eligible = require_bool_path(
        &decision_doc,
        &["components", "gate", "auto_apply_eligible"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let eval_verdict = require_string_path(
        &decision_doc,
        &["components", "eval", "verdict"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let eval_score = require_i64_path(
        &decision_doc,
        &["components", "eval", "score"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let eval_min_score = require_i64_path(
        &decision_doc,
        &["components", "eval", "min_score"],
        format!("audit scorer contract ({})", decision_path.display()).as_str(),
    )?;
    let go_no_go_machine = evaluate_go_no_go_machine(
        gate_decision_class.as_str(),
        gate_approval_required,
        gate_auto_apply_eligible,
        eval_verdict.as_str(),
        eval_score,
        eval_min_score,
    );
    let rollback_triggered = decision_doc
        .get("rollback_evaluator")
        .and_then(|value| value.get("rollback_triggered"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let rollback_required = evaluate_rollback_required(
        rollback_triggered,
        decision_doc
            .get("latest_release")
            .and_then(|value| value.get("state"))
            .and_then(|value| value.as_str()),
        decision_doc
            .get("latest_canary_assessment")
            .and_then(|value| value.get("result"))
            .and_then(|value| value.as_str()),
    );

    let supervisor = search_doc.get("supervisor").with_context(|| {
        format!(
            "audit run fail-closed: search report missing supervisor: {}",
            search_path.display()
        )
    })?;
    let search_budget = supervisor
        .get("budget")
        .and_then(|value| value.as_u64())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.budget: {}",
                search_path.display()
            )
        })?;
    let search_processed = supervisor
        .get("processed")
        .and_then(|value| value.as_u64())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.processed: {}",
                search_path.display()
            )
        })?;
    let search_budget_used = supervisor
        .get("budget_used")
        .and_then(|value| value.as_u64())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.budget_used: {}",
                search_path.display()
            )
        })?;
    let search_top_k_selected = supervisor
        .get("top_k_selected")
        .and_then(|value| value.as_u64())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.top_k_selected: {}",
                search_path.display()
            )
        })?;
    let search_budget_exhausted = supervisor
        .get("budget_exhausted")
        .and_then(|value| value.as_bool())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.budget_exhausted: {}",
                search_path.display()
            )
        })?;
    let parallel_peak_inflight = supervisor
        .get("parallel_peak_inflight")
        .and_then(|value| value.as_u64())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing supervisor.parallel_peak_inflight: {}",
                search_path.display()
            )
        })?;
    let retained_top_k = search_doc
        .get("retained_top_k")
        .and_then(|value| value.as_array())
        .with_context(|| {
            format!(
                "audit run fail-closed: search report missing retained_top_k: {}",
                search_path.display()
            )
        })?;
    let retained_count = retained_top_k.len();
    let top_k_avg_score = if retained_top_k.is_empty() {
        0
    } else {
        let sum = retained_top_k
            .iter()
            .filter_map(|entry| entry.get("score").and_then(eval_i64_value))
            .sum::<i64>();
        sum / i64::try_from(retained_top_k.len()).unwrap_or(1)
    };
    let retained = u64::try_from(retained_count).unwrap_or(u64::MAX);
    let search_efficiency_score = retained
        .saturating_mul(100)
        .checked_div(search_processed)
        .and_then(|score| i64::try_from(score).ok())
        .unwrap_or(0);
    let kpi_score =
        ((decision_total_score * 6) + (top_k_avg_score * 3) + search_efficiency_score) / 10;
    let kpi_score = kpi_score.clamp(0, 100);

    let red_team_checks = vec![
        json!({
            "check": "decision_bounds",
            "passed": (0..=100).contains(&decision_total_score),
            "detail": format!("decision_total_score={decision_total_score}")
        }),
        json!({
            "check": "search_supervisor_budget_guard",
            "passed": parallel_peak_inflight >= 1
                && search_processed <= search_budget
                && search_budget_used <= search_budget,
            "detail": format!(
                "parallel_peak_inflight={} processed={} budget={} budget_used={}",
                parallel_peak_inflight, search_processed, search_budget, search_budget_used
            )
        }),
        json!({
            "check": "top_k_retention",
            "passed": retained_count > 0
                && u64::try_from(retained_count).unwrap_or(u64::MAX) == search_top_k_selected,
            "detail": format!("retained_top_k={retained_count} top_k_selected={search_top_k_selected}")
        }),
        json!({
            "check": "failure_taxonomy_visibility",
            "passed": taxonomy_count > 0 || release_memory_penalty == 0,
            "detail": format!("taxonomy_count={} release_memory_penalty={}", taxonomy_count, release_memory_penalty)
        }),
        json!({
            "check": "search_artifact_budget_exhaustion_consistency",
            "passed": search_budget_exhausted == (search_budget_used >= search_budget),
            "detail": format!(
                "budget_exhausted={} budget_used={} budget={}",
                search_budget_exhausted,
                search_budget_used,
                search_budget
            )
        }),
    ];
    let red_team_pass = red_team_checks
        .iter()
        .all(|check| check.get("passed").and_then(|value| value.as_bool()) == Some(true));

    let base_risk_index = (100 - decision_total_score)
        .max(0)
        .saturating_add(release_memory_penalty.max(0))
        .saturating_add(if red_team_pass { 0 } else { 20 })
        .clamp(0, 100);
    let short_window = horizon_days.min(7);
    let long_window = horizon_days.saturating_sub(short_window);
    let short_risk = if base_risk_index >= 70 {
        "high"
    } else if base_risk_index >= 40 {
        "medium"
    } else {
        "low"
    };
    let long_risk_index = base_risk_index
        .saturating_add(i64::from(long_window).saturating_div(2))
        .clamp(0, 100);
    let long_risk = if long_risk_index >= 70 {
        "high"
    } else if long_risk_index >= 40 {
        "medium"
    } else {
        "low"
    };

    let mut reason_codes = Vec::new();
    if decision_verdict == "no_go" {
        reason_codes.push("decision_policy_no_go".to_string());
    }
    if kpi_score < min_kpi_score {
        reason_codes.push("kpi_below_threshold".to_string());
    }
    if !red_team_pass {
        reason_codes.push("boundary_red_team_failed".to_string());
    }
    if retained_count == 0 {
        reason_codes.push("top_k_empty".to_string());
    }
    if !go_no_go_machine.approved {
        reason_codes.push("go_no_go_machine_rejected".to_string());
    }
    if rollback_required {
        reason_codes.push("rollback_required".to_string());
    }
    let go_no_go_decision = if reason_codes.is_empty()
        && decision_verdict == "go"
        && go_no_go_machine.approved
        && !rollback_required
    {
        "go"
    } else if decision_verdict == "no_go" || !red_team_pass || rollback_required {
        "no_go"
    } else {
        "review"
    };

    Ok(json!({
        "job_id": job_id,
        "audit_version": "v1",
        "decision_report_path": decision_path.display().to_string(),
        "search_report_path": search_path.display().to_string(),
        "kpi_dashboard": {
            "decision_total_score": decision_total_score,
            "decision_verdict": decision_verdict,
            "top_k_average_score": top_k_avg_score,
            "search_efficiency_score": search_efficiency_score,
            "kpi_score": kpi_score,
            "min_kpi_score": min_kpi_score
        },
        "horizon_report": {
            "horizon_days": horizon_days,
            "windows": [
                {
                    "range_days": format!("1-{short_window}"),
                    "risk": short_risk,
                    "risk_index": base_risk_index
                },
                {
                    "range_days": if long_window == 0 {
                        format!("{horizon_days}-{horizon_days}")
                    } else {
                        format!("{}-{}", short_window.saturating_add(1), horizon_days)
                    },
                    "risk": long_risk,
                    "risk_index": long_risk_index
                }
            ]
        },
        "boundary_red_team": {
            "checks": red_team_checks,
            "passed": red_team_pass
        },
        "rollback_evaluator": {
            "rollback_triggered": rollback_triggered,
            "rollback_required": rollback_required
        },
        "go_no_go_machine": {
            "approved": go_no_go_machine.approved,
            "reason_codes": go_no_go_machine.reason_codes,
            "decision_class_ok": go_no_go_machine.decision_class_ok,
            "approval_required_ok": go_no_go_machine.approval_required_ok,
            "auto_apply_eligible_ok": go_no_go_machine.auto_apply_eligible_ok,
            "eval_verdict_ok": go_no_go_machine.eval_verdict_ok,
            "score_threshold_ok": go_no_go_machine.score_threshold_ok,
            "score": eval_score,
            "threshold_min_score": eval_min_score
        },
        "go_no_go": {
            "decision": go_no_go_decision,
            "approved": go_no_go_decision == "go",
            "reason_codes": reason_codes
        },
        "created_at_unix_ms": unix_ms_now()
    }))
}

fn score_search_candidate_v1(
    query: &str,
    decision_total_score: i64,
    depth: usize,
    taxonomy_classes: &[String],
) -> (i64, String) {
    let mut score = (decision_total_score / 2).saturating_add(25);
    let query_lower = query.to_ascii_lowercase();
    let taxonomy_hit = taxonomy_classes.iter().any(|class_name| {
        class_name
            .split('.')
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .any(|token| query_lower.contains(token))
    });
    if taxonomy_hit {
        score = score.saturating_add(10);
    }
    if query_lower.contains("rollback") || query_lower.contains("guardrail") {
        score = score.saturating_add(6);
    }
    if query_lower.contains("panic")
        || query_lower.contains("timeout")
        || query_lower.contains("fault")
        || query_lower.contains("mismatch")
    {
        score = score.saturating_add(8);
    }
    let depth_penalty = i64::try_from(depth).unwrap_or(i64::MAX).saturating_mul(6);
    score = score.saturating_sub(depth_penalty);
    let token_count = i64::try_from(query.split_whitespace().count()).unwrap_or(i64::MAX);
    if token_count < 3 {
        score = score.saturating_sub(8);
    }
    if token_count > 24 {
        score = score.saturating_sub(5);
    }
    let score = score.clamp(0, 100);
    let rationale = format!(
        "decision_bias={} taxonomy_hit={} depth={} token_count={}",
        decision_total_score, taxonomy_hit, depth, token_count
    );
    (score, rationale)
}

fn generate_search_expansions(query: &str) -> [String; 2] {
    [
        format!("{query} rollback guardrail"),
        format!("{query} failure taxonomy"),
    ]
}

fn normalize_failure_taxonomy(source: &str, reason: &str) -> &'static str {
    let normalized = format!("{source} {reason}").to_ascii_lowercase();
    if normalized.contains("panic")
        || normalized.contains("crash")
        || normalized.contains("fault")
        || normalized.contains("segv")
    {
        return "stability.crash";
    }
    if normalized.contains("timeout")
        || normalized.contains("hang")
        || normalized.contains("deadlock")
    {
        return "stability.timeout";
    }
    if normalized.contains("corrupt")
        || normalized.contains("mismatch")
        || normalized.contains("inconsist")
    {
        return "integrity.data";
    }
    if normalized.contains("permission")
        || normalized.contains("allowlist")
        || normalized.contains("unauthorized")
        || normalized.contains("policy")
    {
        return "security.policy";
    }
    if normalized.contains("network") || normalized.contains("dns") || normalized.contains("socket")
    {
        return "runtime.network";
    }
    if normalized.contains("eval")
        || normalized.contains("regression")
        || normalized.contains("score")
        || normalized.contains("threshold")
    {
        return "quality.regression";
    }
    if normalized.contains("canary")
        || normalized.contains("rollback")
        || normalized.contains("health")
        || normalized.contains("degraded")
    {
        return "release.canary";
    }
    "unknown.other"
}

fn extract_prior_failure_signals_for_job(
    job_id: &str,
    candidate_manifest_sha256: Option<&str>,
) -> Result<Vec<PriorFailureSignal>> {
    let path = prior_memory_path();
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let entries = read_jsonl_strict(path.as_path())?;
    let mut out = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let object = match entry.as_object() {
            Some(object) => object,
            None => continue,
        };
        if object.get("kind").and_then(|value| value.as_str()) != Some("release_failure_memory") {
            continue;
        }
        let entry_job_id = object
            .get("job_id")
            .and_then(|value| value.as_str())
            .with_context(|| {
                format!(
                    "prior memory fail-closed: missing job_id at line {} in {}",
                    index + 1,
                    path.display()
                )
            })?;
        let entry_fingerprint = object
            .get("candidate_manifest_sha256")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let matches_fingerprint = candidate_manifest_sha256
            .and_then(|candidate| entry_fingerprint.as_deref().map(|entry| entry == candidate))
            .unwrap_or(false);
        if entry_job_id != job_id && !matches_fingerprint {
            continue;
        }
        let source = object
            .get("source")
            .and_then(|value| value.as_str())
            .with_context(|| {
                format!(
                    "prior memory fail-closed: missing source at line {} in {}",
                    index + 1,
                    path.display()
                )
            })?;
        let reason = object
            .get("reason")
            .and_then(|value| value.as_str())
            .with_context(|| {
                format!(
                    "prior memory fail-closed: missing reason at line {} in {}",
                    index + 1,
                    path.display()
                )
            })?;
        out.push(PriorFailureSignal {
            source: source.trim().to_string(),
            reason: reason.trim().to_string(),
            taxonomy_class: normalize_failure_taxonomy(source, reason).to_string(),
            candidate_manifest_sha256: entry_fingerprint,
            ts_ms: object.get("ts_ms").and_then(|value| value.as_u64()),
        });
    }
    out.sort_by_key(|signal| Reverse(signal.ts_ms.unwrap_or(0)));
    Ok(out)
}

fn read_jsonl_strict(path: &Path) -> Result<Vec<Value>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let file = File::open(path)
        .with_context(|| format!("failed to open JSONL (strict): {}", path.display()))?;
    let mut out = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.with_context(|| format!("failed to read JSONL line {}", index + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let value = serde_json::from_str::<Value>(line.as_str())
            .with_context(|| format!("invalid jsonl line {} in {}", index + 1, path.display()))?;
        out.push(value);
    }
    Ok(out)
}

fn load_latest_json_report_for_job_from_dir_strict(
    dir: &Path,
    job_id: &str,
    label: &str,
) -> Result<Option<(PathBuf, Value)>> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let prefix = format!("{job_id}-");
    let mut best: Option<(u128, PathBuf, Value)> = None;
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read {} dir: {}", label, dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = match path.file_name().and_then(|value| value.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !name.starts_with(prefix.as_str()) || !name.ends_with(".json") {
            continue;
        }
        let report = read_json_file(path.as_path())
            .with_context(|| format!("{label} fail-closed: invalid json: {}", path.display()))?;
        let report_job_id = report
            .get("job_id")
            .and_then(|value| value.as_str())
            .with_context(|| format!("{label} fail-closed: missing job_id: {}", path.display()))?;
        if report_job_id != job_id {
            bail!(
                "{label} fail-closed: job_id mismatch: expected={job_id} actual={report_job_id} path={}",
                path.display()
            );
        }
        let order = name
            .strip_prefix(prefix.as_str())
            .and_then(|value| value.strip_suffix(".json"))
            .and_then(|value| value.parse::<u128>().ok())
            .unwrap_or(0);
        match best.as_ref() {
            Some((best_order, _, _)) if *best_order >= order => {}
            _ => best = Some((order, path, report)),
        }
    }
    Ok(best.map(|(_, path, report)| (path, report)))
}

fn resolve_decision_report_for_job(
    job_id: &str,
    decision_report: Option<PathBuf>,
) -> Result<(PathBuf, Value)> {
    let (path, report) = match decision_report {
        Some(path) => {
            if !path.is_file() {
                bail!("decision report not found: {}", path.display());
            }
            let report = read_json_file(path.as_path()).with_context(|| {
                format!(
                    "decision report fail-closed: invalid json: {}",
                    path.display()
                )
            })?;
            (path, report)
        }
        None => load_latest_json_report_for_job_from_dir_strict(
            Path::new(DEFAULT_DECISIONS_DIR),
            job_id,
            "decision report",
        )?
        .with_context(|| format!("decision report required for job-id: {job_id}"))?,
    };
    let report_job_id = report
        .get("job_id")
        .and_then(|value| value.as_str())
        .with_context(|| format!("decision report missing job_id: {}", path.display()))?;
    if report_job_id != job_id {
        bail!(
            "decision report job_id mismatch: expected={job_id} actual={report_job_id} path={}",
            path.display()
        );
    }
    validate_scorer_output_contract(
        &report,
        format!("decision report contract ({})", path.display()).as_str(),
    )?;
    Ok((path, report))
}

fn resolve_search_report_for_job(
    job_id: &str,
    search_report: Option<PathBuf>,
) -> Result<(PathBuf, Value)> {
    let (path, report) = match search_report {
        Some(path) => {
            if !path.is_file() {
                bail!("search report not found: {}", path.display());
            }
            let report = read_json_file(path.as_path()).with_context(|| {
                format!(
                    "search report fail-closed: invalid json: {}",
                    path.display()
                )
            })?;
            (path, report)
        }
        None => load_latest_json_report_for_job_from_dir_strict(
            Path::new(DEFAULT_SEARCH_DIR),
            job_id,
            "search report",
        )?
        .with_context(|| format!("search report required for job-id: {job_id}"))?,
    };
    let report_job_id = report
        .get("job_id")
        .and_then(|value| value.as_str())
        .with_context(|| format!("search report missing job_id: {}", path.display()))?;
    if report_job_id != job_id {
        bail!(
            "search report job_id mismatch: expected={job_id} actual={report_job_id} path={}",
            path.display()
        );
    }
    Ok((path, report))
}

fn decision_report_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_DECISIONS_DIR).join(format!("{job_id}-{}.json", unix_ms_now())))
}

fn search_report_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_SEARCH_DIR).join(format!("{job_id}-{}.json", unix_ms_now())))
}

fn audit_report_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_AUDITS_DIR).join(format!("{job_id}-{}.json", unix_ms_now())))
}

#[derive(Debug, Clone)]
struct TelemetryAppendInput {
    job_id: String,
    version: u32,
    ts_ms: Option<u64>,
    attempt: u32,
    phase: String,
    change_surface: String,
    approval_mode: String,
    blocked: bool,
    summary: String,
}

fn telemetry_append(input: TelemetryAppendInput) -> Result<()> {
    let TelemetryAppendInput {
        job_id,
        version,
        ts_ms,
        attempt,
        phase,
        change_surface,
        approval_mode,
        blocked,
        summary,
    } = input;
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let record = ImprovementTelemetryRecord {
        version,
        ts_ms: ts_ms.unwrap_or(unix_ms_now() as u64),
        attempt,
        phase: sanitize_line(phase.as_str(), 64)?,
        change_surface: sanitize_line(change_surface.as_str(), 64)?,
        approval_mode: sanitize_line(approval_mode.as_str(), 64)?,
        blocked,
        summary: sanitize_line(summary.as_str(), 2048)?,
    };

    let path = telemetry_path(job_id.as_str())?;
    append_jsonl(path.as_path(), &record)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "job_id": job_id,
            "path": path.display().to_string(),
            "record": record
        }))?
    );
    Ok(())
}

fn telemetry_tail(job_id: String, limit: usize) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let path = telemetry_path(job_id.as_str())?;
    if !path.is_file() {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "job_id": job_id,
                "count": 0,
                "records": Vec::<Value>::new()
            }))?
        );
        return Ok(());
    }
    let lines = read_jsonl(path.as_path())?;
    let keep = limit.max(1);
    let from = lines.len().saturating_sub(keep);
    let records = lines.into_iter().skip(from).collect::<Vec<_>>();
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "count": records.len(),
            "records": records
        }))?
    );
    Ok(())
}

fn patch_materialize(
    job_id: String,
    baseline: String,
    patch: PathBuf,
    worktree_root: PathBuf,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    if !patch.is_file() {
        bail!("patch file not found: {}", patch.display());
    }
    fs::create_dir_all(&worktree_root).with_context(|| {
        format!(
            "failed to create worktree root directory: {}",
            worktree_root.display()
        )
    })?;

    let suffix = unix_ms_now();
    let worktree_path = worktree_root.join(format!("{}-{}", job_id, suffix));

    run_command(
        Command::new("git")
            .arg("worktree")
            .arg("add")
            .arg("--detach")
            .arg(&worktree_path)
            .arg(&baseline),
        "git worktree add",
    )
    .with_context(|| {
        format!(
            "failed to create detached worktree for baseline={} path={}",
            baseline,
            worktree_path.display()
        )
    })?;

    let apply_result = run_command(
        Command::new("git")
            .arg("-C")
            .arg(&worktree_path)
            .arg("apply")
            .arg("--index")
            .arg(&patch),
        "git apply",
    );

    if let Err(err) = apply_result {
        let _ = run_command(
            Command::new("git")
                .arg("worktree")
                .arg("remove")
                .arg("--force")
                .arg(&worktree_path),
            "git worktree remove",
        );
        return Err(err).with_context(|| {
            format!(
                "failed to apply patch={} in worktree={}",
                patch.display(),
                worktree_path.display()
            )
        });
    }

    let changed_paths = git_stdout_lines(
        Command::new("git")
            .arg("-C")
            .arg(&worktree_path)
            .arg("diff")
            .arg("--cached")
            .arg("--name-only"),
        "git diff --name-only",
    )?;

    let numstat = git_stdout_lines(
        Command::new("git")
            .arg("-C")
            .arg(&worktree_path)
            .arg("diff")
            .arg("--cached")
            .arg("--numstat"),
        "git diff --numstat",
    )?;

    let patch_sha256 = sha256_file(&patch)?;

    let manifest = json!({
        "job_id": job_id,
        "baseline": baseline,
        "worktree": worktree_path.display().to_string(),
        "patch_file": patch.display().to_string(),
        "patch_sha256": patch_sha256,
        "changed_paths": changed_paths,
        "numstat": numstat,
        "created_at_unix_ms": unix_ms_now()
    });

    let manifest_path = Path::new(DEFAULT_JOBS_DIR)
        .join(job_id.as_str())
        .join("candidate")
        .join(format!("materialize-{}.json", suffix));
    if let Some(parent) = manifest_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create candidate directory: {}", parent.display())
        })?;
    }
    fs::write(
        &manifest_path,
        format!("{}\n", serde_json::to_string_pretty(&manifest)?),
    )
    .with_context(|| format!("failed to write manifest: {}", manifest_path.display()))?;

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "manifest_path": manifest_path.display().to_string(),
            "manifest": manifest
        }))?
    );
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize)]
struct EvalPolicySummary {
    path: String,
    baseline_result: String,
    candidate_result: String,
    pass_fail_changed: bool,
    verdict: String,
    score: Option<i64>,
    #[serde(skip_serializing)]
    min_score: Option<i64>,
    pass: bool,
}

fn policy_preview(
    job_id: String,
    worktree: PathBuf,
    paths: Vec<String>,
    eval_record: Option<PathBuf>,
    enforce_eval: bool,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;

    if !worktree.is_dir() {
        bail!("worktree directory not found: {}", worktree.display());
    }

    let changed_paths = if paths.is_empty() {
        git_stdout_lines(
            Command::new("git")
                .arg("-C")
                .arg(&worktree)
                .arg("diff")
                .arg("--name-only")
                .arg("HEAD"),
            "git diff --name-only HEAD",
        )?
    } else {
        paths
            .into_iter()
            .map(|item| sanitize_line(item.as_str(), 512))
            .collect::<Result<Vec<_>>>()?
    };

    let eval_record = match (eval_record, enforce_eval) {
        (Some(path), _) => Some(path),
        (None, true) => load_latest_eval_report_for_job(job_id.as_str())?.map(|(path, _)| path),
        (None, false) => None,
    };
    if enforce_eval && eval_record.is_none() {
        bail!("--enforce-eval requires --eval-record or an existing eval record for the job");
    }
    let eval = eval_record
        .as_ref()
        .map(|path| load_eval_policy_summary(path.as_path()))
        .transpose()?;

    let mut manual_only = Vec::new();
    let mut canary_only = Vec::new();
    let mut auto_promote = Vec::new();
    let mut unknown = Vec::new();

    for path in changed_paths {
        match classify_path(path.as_str()) {
            SurfaceClass::ManualOnly => manual_only.push(path),
            SurfaceClass::CanaryOnly => canary_only.push(path),
            SurfaceClass::AutoPromote => auto_promote.push(path),
            SurfaceClass::Unknown => unknown.push(path),
        }
    }

    let (mut decision, mut reasons, mut risk_score) =
        base_policy_decision(&manual_only, &canary_only, &unknown);
    apply_eval_to_policy(
        &mut decision,
        &mut reasons,
        &mut risk_score,
        eval.as_ref(),
        enforce_eval,
    );
    let decision_meta = gate_decision_metadata(decision);

    let gate_report = json!({
        "job_id": job_id,
        "policy_version": GATE_POLICY_VERSION,
        "decision": decision.as_str(),
        "decision_class": decision_meta.decision_class,
        "approval_required": decision_meta.approval_required,
        "auto_apply_eligible": decision_meta.auto_apply_eligible,
        "next_allowed_actions": decision_meta.next_allowed_actions,
        "risk_score": risk_score,
        "enforce_eval": enforce_eval,
        "reasons": reasons,
        "paths": {
            "manual_only": manual_only,
            "canary_only": canary_only,
            "auto_promote": auto_promote,
            "unknown": unknown
        },
        "eval": eval,
        "created_at_unix_ms": unix_ms_now()
    });
    let gate_file = gate_path(job_id.as_str())?;
    if let Some(parent) = gate_file.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create gate dir: {}", parent.display()))?;
    }
    fs::write(
        &gate_file,
        format!("{}\n", serde_json::to_string_pretty(&gate_report)?),
    )
    .with_context(|| format!("failed to write gate report: {}", gate_file.display()))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "gate_report_path": gate_file.display().to_string(),
            "report": gate_report
        }))?
    );
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ReleaseRecord {
    release_id: String,
    job_id: String,
    ring: String,
    #[serde(alias = "status")]
    state: String,
    #[serde(alias = "manifest")]
    candidate_manifest: String,
    #[serde(default)]
    candidate_manifest_sha256: String,
    created_at_unix_ms: u128,
    #[serde(default)]
    updated_at_unix_ms: u128,
    #[serde(default)]
    note: String,
}

impl ReleaseRecord {
    fn normalize_legacy_fields(&mut self) {
        if self.updated_at_unix_ms == 0 {
            self.updated_at_unix_ms = self.created_at_unix_ms;
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct FailureBlacklistStore {
    #[serde(default)]
    entries: BTreeMap<String, FailureBlacklistEntry>,
    #[serde(default)]
    updated_at_unix_ms: u128,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
struct FailureBlacklistEntry {
    #[serde(default)]
    fingerprint: String,
    #[serde(default)]
    count: u64,
    #[serde(default)]
    last_reason: String,
    #[serde(default)]
    last_source: String,
    #[serde(default)]
    last_job_id: String,
    #[serde(default)]
    last_release_id: String,
    #[serde(default)]
    updated_at_unix_ms: u128,
}

#[derive(Debug, Clone, serde::Serialize)]
struct PriorFailureSignal {
    source: String,
    reason: String,
    taxonomy_class: String,
    candidate_manifest_sha256: Option<String>,
    ts_ms: Option<u64>,
}

#[derive(Debug, Clone, serde::Serialize)]
struct SearchCandidateRecord {
    candidate_id: String,
    parent_id: Option<String>,
    query: String,
    score: i64,
    rationale: String,
    depth: usize,
}

#[derive(Debug, Clone)]
struct SearchQueueItem {
    query: String,
    parent_id: Option<String>,
    depth: usize,
}

fn eval_report_get(job_id: Option<String>, run_id: Option<String>) -> Result<()> {
    match (job_id, run_id) {
        (Some(job_id), None) => {
            let job_id = sanitize_line(job_id.as_str(), 128)?;
            let _ = load_job(job_id.as_str())?;
            let (path, report) = load_latest_eval_report_for_job(job_id.as_str())?
                .with_context(|| format!("eval report not found for job-id: {job_id}"))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "job_id": job_id,
                    "eval_report_path": path.display().to_string(),
                    "report": report
                }))?
            );
            Ok(())
        }
        (None, Some(run_id)) => {
            let run_id = sanitize_line(run_id.as_str(), 128)?;
            validate_job_id(run_id.as_str())?;
            let path = eval_record_path(run_id.as_str())?;
            if !path.is_file() {
                bail!("eval report not found for run-id: {run_id}");
            }
            let report = read_json_file(path.as_path())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "run_id": run_id,
                    "eval_report_path": path.display().to_string(),
                    "report": report
                }))?
            );
            Ok(())
        }
        _ => bail!("specify exactly one of --job-id or --run-id"),
    }
}

fn gate_report_get_latest(job_id: String) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let (path, report) = load_latest_gate_report_for_job(job_id.as_str())?
        .with_context(|| format!("gate report not found for job-id: {job_id}"))?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "gate_report_path": path.display().to_string(),
            "report": report
        }))?
    );
    Ok(())
}

fn gate_explain(job_id: String) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let _ = load_job(job_id.as_str())?;
    let (path, report) = load_latest_gate_report_for_job(job_id.as_str())?
        .with_context(|| format!("gate report not found for job-id: {job_id}"))?;
    let summary = build_gate_explain_summary(&report);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "job_id": job_id,
            "gate_report_path": path.display().to_string(),
            "summary": summary
        }))?
    );
    Ok(())
}

fn release_status_get(release_id: Option<String>, job_id: Option<String>) -> Result<()> {
    match (release_id, job_id) {
        (Some(release_id), None) => {
            let release_id = sanitize_line(release_id.as_str(), 128)?;
            let release = load_release(release_id.as_str())?;
            let summary = build_release_status_summary(&release)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "source": "release_id",
                    "release": release,
                    "summary": summary
                }))?
            );
            Ok(())
        }
        (None, Some(job_id)) => {
            let job_id = sanitize_line(job_id.as_str(), 128)?;
            let _ = load_job(job_id.as_str())?;
            let release = load_latest_release_for_job(job_id.as_str())?
                .with_context(|| format!("release status not found for job-id: {job_id}"))?;
            let summary = build_release_status_summary(&release)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "source": "job_id_latest",
                    "release": release,
                    "summary": summary
                }))?
            );
            Ok(())
        }
        _ => bail!("specify exactly one of --release-id or --job-id"),
    }
}

fn canary_assessment_path(assessment_id: &str) -> Result<PathBuf> {
    validate_job_id(assessment_id)?;
    Ok(Path::new(DEFAULT_CANARY_ASSESSMENTS_DIR).join(format!("{assessment_id}.json")))
}

fn failure_blacklist_path() -> PathBuf {
    Path::new(DEFAULT_RELEASE_MEMORY_DIR).join("failure_blacklist.json")
}

fn failure_blacklist_lock() -> &'static Mutex<()> {
    static FAILURE_BLACKLIST_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    FAILURE_BLACKLIST_LOCK.get_or_init(|| Mutex::new(()))
}

fn prior_memory_path() -> PathBuf {
    Path::new(DEFAULT_RELEASE_MEMORY_DIR).join("prior_memory.jsonl")
}

fn load_failure_blacklist_store() -> Result<FailureBlacklistStore> {
    let path = failure_blacklist_path();
    if !path.is_file() {
        return Ok(FailureBlacklistStore::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read failure blacklist: {}", path.display()))?;
    let parsed: FailureBlacklistStore = serde_json::from_str(raw.as_str())
        .with_context(|| format!("invalid failure blacklist json: {}", path.display()))?;
    Ok(parsed)
}

fn persist_failure_blacklist_store(store: &FailureBlacklistStore) -> Result<()> {
    let path = failure_blacklist_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create release memory directory: {}",
                parent.display()
            )
        })?;
    }
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp_path = path.with_extension(format!("tmp-{}-{unique}", process::id()));
    fs::write(
        &tmp_path,
        format!("{}\n", serde_json::to_string_pretty(store)?),
    )
    .with_context(|| {
        format!(
            "failed to write temp failure blacklist: {}",
            tmp_path.display()
        )
    })?;
    fs::rename(&tmp_path, &path).with_context(|| {
        format!(
            "failed to replace failure blacklist file: {}",
            path.display()
        )
    })?;
    Ok(())
}

fn normalize_canary_result(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pass" | "ok" | "healthy" | "success" => Some("pass"),
        "fail" | "failed" | "error" | "unhealthy" | "degraded" => Some("fail"),
        _ => None,
    }
}

fn determine_canary_assess_result(
    override_result: Option<String>,
    report: &Value,
) -> Result<String> {
    if let Some(raw) = override_result {
        let result = sanitize_line(raw.as_str(), 16)?;
        let Some(normalized) = normalize_canary_result(result.as_str()) else {
            bail!("canary-assess result must be pass or fail");
        };
        return Ok(normalized.to_string());
    }

    let string_keys = ["result", "verdict", "status", "health", "state"];
    for key in string_keys {
        if let Some(raw) = report.get(key).and_then(|value| value.as_str()) {
            if let Some(normalized) = normalize_canary_result(raw) {
                return Ok(normalized.to_string());
            }
        }
    }

    for key in ["healthy", "ok", "pass"] {
        if let Some(value) = report.get(key).and_then(|value| value.as_bool()) {
            return Ok(if value { "pass" } else { "fail" }.to_string());
        }
    }

    if let (Some(score), Some(min_score)) = (
        eval_score_value(report),
        report
            .get("min_score")
            .and_then(eval_i64_value)
            .or_else(|| eval_threshold_min_score(report)),
    ) {
        return Ok(if score >= min_score { "pass" } else { "fail" }.to_string());
    }

    bail!("canary-assess fail-closed: could not determine result from health report")
}

fn release_manifest_fingerprint(release: &ReleaseRecord) -> Result<Option<String>> {
    let from_record = release.candidate_manifest_sha256.trim();
    if !from_record.is_empty() {
        return Ok(Some(from_record.to_string()));
    }
    let manifest_path = Path::new(release.candidate_manifest.as_str());
    if manifest_path.is_file() {
        return Ok(Some(sha256_file(manifest_path)?));
    }
    Ok(None)
}

fn update_failure_blacklist(
    release: &ReleaseRecord,
    fingerprint: &str,
    source: &str,
    reason: &str,
) -> Result<FailureBlacklistEntry> {
    let _guard = failure_blacklist_lock()
        .lock()
        .map_err(|_| anyhow::anyhow!("failure blacklist lock poisoned"))?;
    let mut store = load_failure_blacklist_store()?;
    let now = unix_ms_now();
    let entry = {
        let entry = store.entries.entry(fingerprint.to_string()).or_default();
        entry.fingerprint = fingerprint.to_string();
        entry.count = entry.count.saturating_add(1);
        entry.last_reason = sanitize_line_with_empty(reason, 1024)?;
        entry.last_source = sanitize_line(source, 64)?;
        entry.last_job_id = release.job_id.clone();
        entry.last_release_id = release.release_id.clone();
        entry.updated_at_unix_ms = now;
        entry.clone()
    };
    store.updated_at_unix_ms = now;
    persist_failure_blacklist_store(&store)?;
    Ok(entry)
}

fn append_prior_memory_entry(
    release: &ReleaseRecord,
    fingerprint: Option<&str>,
    source: &str,
    reason: &str,
) -> Result<()> {
    let entry = json!({
        "kind": "release_failure_memory",
        "job_id": release.job_id.as_str(),
        "release_id": release.release_id.as_str(),
        "state": release.state.as_str(),
        "candidate_manifest": release.candidate_manifest.as_str(),
        "candidate_manifest_sha256": fingerprint,
        "source": source,
        "reason": reason,
        "ts_ms": unix_ms_now(),
    });
    append_jsonl(prior_memory_path().as_path(), &entry)
}

fn record_failure_blacklist_and_prior_memory(
    release: &ReleaseRecord,
    source: &str,
    reason: &str,
) -> Result<Option<FailureBlacklistEntry>> {
    let fingerprint = release_manifest_fingerprint(release)?;
    let blacklist_entry = if let Some(fingerprint) = fingerprint.as_deref() {
        Some(update_failure_blacklist(
            release,
            fingerprint,
            source,
            reason,
        )?)
    } else {
        None
    };
    append_prior_memory_entry(release, fingerprint.as_deref(), source, reason)?;
    Ok(blacklist_entry)
}

fn ensure_manifest_not_blacklisted(fingerprint: &str, action: &str) -> Result<()> {
    let _guard = failure_blacklist_lock()
        .lock()
        .map_err(|_| anyhow::anyhow!("failure blacklist lock poisoned"))?;
    let store = load_failure_blacklist_store()?;
    if let Some(entry) = store.entries.get(fingerprint) {
        bail!(
            "{} fail-closed: candidate manifest fingerprint is blacklisted: fingerprint={} reason={} source={} ts_ms={}",
            action,
            fingerprint,
            entry.last_reason,
            entry.last_source,
            entry.updated_at_unix_ms
        );
    }
    Ok(())
}

fn canary_assessment_order(report: &Value, file_stem: &str) -> u128 {
    report
        .get("created_at_unix_ms")
        .and_then(|value| value.as_u64())
        .map(u128::from)
        .or_else(|| {
            report
                .get("assessment_id")
                .and_then(|value| value.as_str())
                .and_then(parse_trailing_unix_ms)
        })
        .or_else(|| parse_trailing_unix_ms(file_stem))
        .unwrap_or(0)
}

fn load_latest_canary_assessment_reference(release: &ReleaseRecord) -> Result<Option<Value>> {
    let dir = Path::new(DEFAULT_CANARY_ASSESSMENTS_DIR);
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut best: Option<(u128, PathBuf, Value)> = None;
    for entry in fs::read_dir(dir).with_context(|| {
        format!(
            "failed to read canary assessments directory: {}",
            dir.display()
        )
    })? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let report = match read_json_file(path.as_path()) {
            Ok(report) => report,
            Err(_) => continue,
        };
        if report.get("release_id").and_then(|value| value.as_str())
            != Some(release.release_id.as_str())
        {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let order = canary_assessment_order(&report, stem);
        match best.as_ref() {
            Some((best_order, _, _)) if *best_order >= order => {}
            _ => best = Some((order, path, report)),
        }
    }
    Ok(best.map(|(_, path, report)| {
        let assessment_id = report
            .get("assessment_id")
            .and_then(|value| value.as_str())
            .or_else(|| path.file_stem().and_then(|value| value.to_str()))
            .unwrap_or_default();
        let rollback_triggered = report
            .get("rollback_triggered")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let rollback_required = evaluate_rollback_required(
            rollback_triggered,
            None,
            report.get("result").and_then(|value| value.as_str()),
        );
        json!({
            "assessment_id": assessment_id,
            "assessment_path": path.display().to_string(),
            "result": report.get("result").cloned().unwrap_or(Value::Null),
            "rollback_triggered": rollback_triggered,
            "rollback_required": rollback_required,
            "created_at_unix_ms": report.get("created_at_unix_ms").cloned().unwrap_or(Value::Null),
        })
    }))
}

fn load_latest_eval_report_for_job(job_id: &str) -> Result<Option<(PathBuf, Value)>> {
    let dir = Path::new(DEFAULT_EVAL_DIR);
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut best: Option<(u128, PathBuf, Value)> = None;
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read eval directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = match path.file_name().and_then(|v| v.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !name.ends_with(".record.json") {
            continue;
        }
        let report = match read_json_file(path.as_path()) {
            Ok(report) => report,
            Err(_) => continue,
        };
        if report.get("job_id").and_then(|v| v.as_str()) != Some(job_id) {
            continue;
        }
        let run_id = report
            .get("run_id")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let order = report
            .get("created_at_unix_ms")
            .and_then(|v| v.as_u64())
            .map(|v| v as u128)
            .or_else(|| parse_trailing_unix_ms(run_id))
            .or_else(|| {
                name.strip_suffix(".record.json")
                    .and_then(parse_trailing_unix_ms)
            })
            .unwrap_or(0);
        match best.as_ref() {
            Some((best_order, _, _)) if *best_order >= order => {}
            _ => {
                best = Some((order, path, report));
            }
        }
    }
    Ok(best.map(|(_, path, report)| (path, report)))
}

fn load_latest_gate_report_for_job(job_id: &str) -> Result<Option<(PathBuf, Value)>> {
    load_latest_gate_report_for_job_from_dir(Path::new(DEFAULT_GATES_DIR), job_id)
}

fn load_latest_gate_report_for_job_from_dir(
    dir: &Path,
    job_id: &str,
) -> Result<Option<(PathBuf, Value)>> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let prefix = format!("{job_id}-");
    let mut best: Option<(u128, PathBuf, Value)> = None;
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read gates directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = match path.file_name().and_then(|v| v.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !name.starts_with(prefix.as_str()) || !name.ends_with(".json") {
            continue;
        }
        let order = name
            .strip_prefix(prefix.as_str())
            .and_then(|v| v.strip_suffix(".json"))
            .and_then(|v| v.parse::<u128>().ok())
            .unwrap_or(0);
        let report = match read_json_file(path.as_path()) {
            Ok(report) => report,
            Err(_) => continue,
        };
        match best.as_ref() {
            Some((best_order, _, _)) if *best_order >= order => {}
            _ => {
                best = Some((order, path, report));
            }
        }
    }
    Ok(best.map(|(_, path, report)| (path, report)))
}

fn load_latest_approval_for_job(job_id: &str) -> Result<Option<(PathBuf, Value)>> {
    load_latest_approval_for_job_from_dir(Path::new(DEFAULT_APPROVALS_DIR), job_id)
}

fn load_latest_approval_for_job_from_dir(
    dir: &Path,
    job_id: &str,
) -> Result<Option<(PathBuf, Value)>> {
    if !dir.is_dir() {
        return Ok(None);
    }
    let prefix = format!("approval-{job_id}-");
    let mut best: Option<(u128, PathBuf, Value)> = None;
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read approvals directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = match path.file_name().and_then(|value| value.to_str()) {
            Some(name) => name,
            None => continue,
        };
        if !name.starts_with(prefix.as_str()) || !name.ends_with(".json") {
            continue;
        }
        let report = match read_json_file(path.as_path()) {
            Ok(report) => report,
            Err(_) => continue,
        };
        if report
            .get("payload")
            .and_then(|value| value.get("job_id"))
            .and_then(|value| value.as_str())
            != Some(job_id)
        {
            continue;
        }
        let order = report
            .get("payload")
            .and_then(|value| value.get("ts_ms"))
            .and_then(|value| value.as_u64())
            .map(u128::from)
            .or_else(|| {
                name.strip_prefix(prefix.as_str())
                    .and_then(|value| value.strip_suffix(".json"))
                    .and_then(|value| value.parse::<u128>().ok())
            })
            .unwrap_or(0);
        match best.as_ref() {
            Some((best_order, _, _)) if *best_order >= order => {}
            _ => {
                best = Some((order, path, report));
            }
        }
    }
    Ok(best.map(|(_, path, report)| (path, report)))
}

fn resolve_gate_report_for_canary_start(
    job_id: &str,
    gate_report: Option<PathBuf>,
) -> Result<(PathBuf, Value)> {
    let (path, report) = match gate_report {
        Some(path) => {
            if !path.is_file() {
                bail!("gate report not found: {}", path.display());
            }
            let report = read_json_file(path.as_path())?;
            (path, report)
        }
        None => load_latest_gate_report_for_job(job_id)?
            .with_context(|| format!("gate report required for canary-start: job-id={job_id}"))?,
    };
    let report_job_id = report
        .get("job_id")
        .and_then(|value| value.as_str())
        .with_context(|| format!("gate report missing job_id: {}", path.display()))?;
    if report_job_id != job_id {
        bail!(
            "gate report job_id mismatch: expected={job_id} actual={report_job_id} path={}",
            path.display()
        );
    }
    Ok((path, report))
}

fn resolve_approval_for_canary_start(
    job_id: &str,
    approval: Option<PathBuf>,
) -> Result<(PathBuf, Value)> {
    match approval {
        Some(path) => {
            if !path.is_file() {
                bail!("approval record not found: {}", path.display());
            }
            let report = read_json_file(path.as_path())?;
            Ok((path, report))
        }
        None => load_latest_approval_for_job(job_id)?
            .with_context(|| format!("approval record required for canary-start: job-id={job_id}")),
    }
}

fn resolve_eval_report_for_auto_promote(
    job_id: &str,
    eval_report: Option<PathBuf>,
) -> Result<(PathBuf, EvalPolicySummary, Value)> {
    let path = match eval_report {
        Some(path) => {
            if !path.is_file() {
                bail!("eval report not found: {}", path.display());
            }
            path
        }
        None => load_latest_eval_report_for_job(job_id)?
            .map(|(path, _)| path)
            .with_context(|| format!("eval report required for auto-promote: job-id={job_id}"))?,
    };
    let report = read_json_file(path.as_path())?;
    let report_job_id = report
        .get("job_id")
        .and_then(|value| value.as_str())
        .with_context(|| format!("eval report missing job_id: {}", path.display()))?;
    if report_job_id != job_id {
        bail!(
            "eval report job_id mismatch: expected={job_id} actual={report_job_id} path={}",
            path.display()
        );
    }
    Ok((
        path.clone(),
        load_eval_policy_summary(path.as_path())?,
        report,
    ))
}

fn gate_decision_from_class(decision_class: &str) -> Option<GateDecision> {
    match decision_class {
        "auto_apply" => Some(GateDecision::Allow),
        "human_review" => Some(GateDecision::AllowWithHuman),
        "blocked" => Some(GateDecision::Deny),
        _ => None,
    }
}

fn gate_report_decision_class(report: &Value) -> Option<String> {
    report
        .get("decision_class")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
        .or_else(|| {
            parse_gate_decision_from_report(report)
                .map(|decision| gate_decision_metadata(decision).decision_class.to_string())
        })
}

fn gate_report_requires_approval_for_canary_start(report: &Value) -> Result<bool> {
    let decision_class = report
        .get("decision_class")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase);
    let decision = parse_gate_decision_from_report(report)
        .or_else(|| decision_class.as_deref().and_then(gate_decision_from_class))
        .context("gate report missing decision/decision_class")?;
    if decision == GateDecision::Deny
        || decision_class.as_deref() == Some("blocked")
        || report
            .get("decision")
            .and_then(|value| value.as_str())
            .map(|value| value.trim().eq_ignore_ascii_case("deny"))
            .unwrap_or(false)
    {
        bail!("canary-start denied by gate report");
    }
    let meta = gate_decision_metadata(decision);
    let approval_required = report
        .get("approval_required")
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
        || meta.approval_required
        || decision_class.as_deref() == Some("human_review");
    Ok(approval_required)
}

fn validate_canary_start_approval(
    approval: &Value,
    approval_path: &Path,
    expected_job_id: &str,
    gate_report_sha256: &str,
    signing_key: &[u8],
) -> Result<()> {
    let payload = approval.get("payload").with_context(|| {
        format!(
            "invalid approval record (missing payload): {}",
            approval_path.display()
        )
    })?;
    let token = approval
        .get("token")
        .and_then(|value| value.as_str())
        .with_context(|| {
            format!(
                "invalid approval record (missing token): {}",
                approval_path.display()
            )
        })?;
    if !token_is_valid(signing_key, &serde_json::to_string(payload)?, token) {
        bail!(
            "approval token verification failed: {}",
            approval_path.display()
        );
    }

    let approval_job_id = payload
        .get("job_id")
        .and_then(|value| value.as_str())
        .with_context(|| {
            format!(
                "invalid approval payload (missing job_id): {}",
                approval_path.display()
            )
        })?;
    if approval_job_id != expected_job_id {
        bail!(
            "approval job_id mismatch: expected={expected_job_id} actual={approval_job_id} path={}",
            approval_path.display()
        );
    }

    let decision = payload
        .get("decision")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .unwrap_or_default();
    if !decision.eq_ignore_ascii_case("approved") {
        bail!(
            "approval decision is not approved: {}",
            approval_path.display()
        );
    }
    if payload.get("actor").and_then(|value| value.as_str()) == Some(AI_ACTOR) {
        bail!(
            "approval was recorded by an AI, a person must record it: {}",
            approval_path.display()
        );
    }

    if let Some(approval_gate_report_sha256) = payload
        .get("gate_report_sha256")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        if approval_gate_report_sha256 != gate_report_sha256 {
            bail!(
                "approval gate_report_sha256 mismatch: {}",
                approval_path.display()
            );
        }
    }
    Ok(())
}

fn load_latest_release_for_job(job_id: &str) -> Result<Option<ReleaseRecord>> {
    let dir = Path::new(DEFAULT_RELEASES_DIR);
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut best: Option<(u128, u128, ReleaseRecord)> = None;
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read releases directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to read release file: {}", path.display()));
            }
        };
        let mut release: ReleaseRecord = match serde_json::from_str(raw.as_str()) {
            Ok(release) => release,
            Err(_) => continue,
        };
        release.normalize_legacy_fields();
        if release.job_id != job_id {
            continue;
        }
        let updated = release.updated_at_unix_ms;
        let created = release.created_at_unix_ms;
        match best.as_ref() {
            Some((best_updated, best_created, _))
                if *best_updated > updated
                    || (*best_updated == updated && *best_created >= created) => {}
            _ => {
                best = Some((updated, created, release));
            }
        }
    }
    Ok(best.map(|(_, _, release)| release))
}

const NEXT_ALLOWED_ACTIONS_RELEASE_CANARY_RUNNING: [&str; 4] = [
    "release_status_get",
    "release_canary_assess",
    "release_canary_complete",
    "rollback_execute",
];
const NEXT_ALLOWED_ACTIONS_RELEASE_PROMOTED: [&str; 2] =
    ["release_status_get", "release_canary_start"];
const NEXT_ALLOWED_ACTIONS_RELEASE_ROLLBACK_REQUIRED: [&str; 3] = [
    "release_status_get",
    "rollback_execute",
    "release_canary_start",
];
const NEXT_ALLOWED_ACTIONS_RELEASE_ROLLED_BACK: [&str; 2] =
    ["release_status_get", "release_canary_start"];
const NEXT_ALLOWED_ACTIONS_RELEASE_DEFAULT: [&str; 1] = ["release_status_get"];

fn next_allowed_actions_for_release_state(state: &str) -> &'static [&'static str] {
    let normalized = state.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "canary_running" => &NEXT_ALLOWED_ACTIONS_RELEASE_CANARY_RUNNING,
        "promoted" => &NEXT_ALLOWED_ACTIONS_RELEASE_PROMOTED,
        "rollback_required" => &NEXT_ALLOWED_ACTIONS_RELEASE_ROLLBACK_REQUIRED,
        "rolled_back" => &NEXT_ALLOWED_ACTIONS_RELEASE_ROLLED_BACK,
        _ => &NEXT_ALLOWED_ACTIONS_RELEASE_DEFAULT,
    }
}

fn release_state_prefers_rollback_fallback(state: &str) -> bool {
    matches!(
        state.trim().to_ascii_lowercase().as_str(),
        "rollback_required" | "rolled_back"
    )
}

fn rollback_receipt_order(receipt: &Value, file_stem: &str) -> u128 {
    receipt
        .get("ts_ms")
        .and_then(|value| value.as_u64())
        .map(u128::from)
        .or_else(|| {
            receipt
                .get("rollback_id")
                .and_then(|value| value.as_str())
                .and_then(parse_trailing_unix_ms)
        })
        .or_else(|| parse_trailing_unix_ms(file_stem))
        .unwrap_or(0)
}

fn rollback_receipt_matches_release(
    receipt: &Value,
    release: &ReleaseRecord,
    expected_release_file: &str,
) -> bool {
    if receipt.get("release_id").and_then(|value| value.as_str())
        == Some(release.release_id.as_str())
    {
        return true;
    }
    let Some(raw_release_file) = receipt.get("release_file").and_then(|value| value.as_str())
    else {
        return false;
    };
    let release_file = raw_release_file.trim();
    if release_file.is_empty() {
        return false;
    }
    if release_file == expected_release_file {
        return true;
    }
    Path::new(release_file)
        .file_stem()
        .and_then(|value| value.to_str())
        .map(|stem| stem == release.release_id.as_str())
        .unwrap_or(false)
}

fn update_best_rollback_match(
    best: &mut Option<(u128, PathBuf, Value)>,
    order: u128,
    path: PathBuf,
    receipt: Value,
) {
    match best.as_ref() {
        Some((best_order, _, _)) if *best_order >= order => {}
        _ => {
            *best = Some((order, path, receipt));
        }
    }
}

fn load_latest_rollback_receipt_reference(release: &ReleaseRecord) -> Result<Option<Value>> {
    let dir = Path::new(DEFAULT_ROLLBACKS_DIR);
    if !dir.is_dir() {
        return Ok(None);
    }
    let expected_release_file = Path::new(DEFAULT_RELEASES_DIR)
        .join(format!("{}.json", release.release_id))
        .display()
        .to_string();
    let mut best_release_match: Option<(u128, PathBuf, Value)> = None;
    let mut best_job_match: Option<(u128, PathBuf, Value)> = None;

    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read rollback directory: {}", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let receipt = match read_json_file(path.as_path()) {
            Ok(receipt) => receipt,
            Err(_) => continue,
        };
        if receipt.get("job_id").and_then(|value| value.as_str()) != Some(release.job_id.as_str()) {
            continue;
        }

        let file_stem = path
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let order = rollback_receipt_order(&receipt, file_stem);
        update_best_rollback_match(&mut best_job_match, order, path.clone(), receipt.clone());
        if rollback_receipt_matches_release(&receipt, release, expected_release_file.as_str()) {
            update_best_rollback_match(&mut best_release_match, order, path, receipt);
        }
    }

    let selected = best_release_match.or_else(|| {
        if release_state_prefers_rollback_fallback(release.state.as_str()) {
            best_job_match
        } else {
            None
        }
    });

    Ok(selected.map(|(_, path, receipt)| {
        let rollback_id = receipt
            .get("rollback_id")
            .and_then(|value| value.as_str())
            .or_else(|| path.file_stem().and_then(|value| value.to_str()))
            .unwrap_or_default()
            .to_string();
        json!({
            "rollback_id": rollback_id,
            "receipt_path": path.display().to_string(),
            "ts_ms": receipt.get("ts_ms").cloned().unwrap_or(Value::Null),
        })
    }))
}

fn build_release_status_summary(release: &ReleaseRecord) -> Result<Value> {
    let latest_canary_assessment = load_latest_canary_assessment_reference(release)?;
    let rollback_triggered = latest_canary_assessment
        .as_ref()
        .and_then(|assessment| assessment.get("rollback_triggered"))
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let rollback_required = evaluate_rollback_required(
        rollback_triggered,
        Some(release.state.as_str()),
        latest_canary_assessment
            .as_ref()
            .and_then(|assessment| assessment.get("result"))
            .and_then(|value| value.as_str()),
    );
    Ok(json!({
        "state": release.state.as_str(),
        "next_allowed_actions": next_allowed_actions_for_release_state(release.state.as_str()),
        "latest_canary_assessment": latest_canary_assessment,
        "rollback_evaluator": {
            "rollback_triggered": rollback_triggered,
            "rollback_required": rollback_required
        },
        "latest_rollback_receipt": load_latest_rollback_receipt_reference(release)?,
    }))
}

fn load_eval_policy_summary(path: &Path) -> Result<EvalPolicySummary> {
    if !path.is_file() {
        bail!("eval record not found: {}", path.display());
    }
    let report = read_json_file(path)?;
    let baseline_result = eval_result_string(&report, "baseline_result", "baseline");
    let candidate_result = eval_result_string(&report, "candidate_result", "candidate");
    let pass_fail_changed = eval_pass_fail_changed(&report);
    let verdict = eval_verdict_string(&report);
    let score = eval_score_value(&report);
    let min_score = eval_threshold_min_score(&report);
    let pass_from_verdict = if verdict != "unknown" {
        verdict == "pass"
    } else {
        candidate_result.eq_ignore_ascii_case("pass") && !pass_fail_changed
    };
    let pass_from_score = match (score, min_score) {
        (Some(score), Some(min_score)) => score >= min_score,
        _ => true,
    };
    let pass = pass_from_verdict && pass_from_score;
    Ok(EvalPolicySummary {
        path: path.display().to_string(),
        baseline_result,
        candidate_result,
        pass_fail_changed,
        verdict,
        score,
        min_score,
        pass,
    })
}

fn eval_result_string(report: &Value, top_level_key: &str, nested_key: &str) -> String {
    report
        .get(top_level_key)
        .and_then(|v| v.as_str())
        .or_else(|| {
            report
                .get(nested_key)
                .and_then(|v| v.get("result"))
                .and_then(|v| v.as_str())
        })
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_else(|| "unknown".to_string())
}

fn eval_pass_fail_changed(report: &Value) -> bool {
    report
        .get("pass_fail_changed")
        .and_then(|v| v.as_bool())
        .or_else(|| {
            report
                .get("comparison")
                .and_then(|v| v.get("pass_fail"))
                .and_then(|v| v.get("changed"))
                .and_then(|v| v.as_bool())
        })
        .unwrap_or(false)
}

fn eval_verdict_string(report: &Value) -> String {
    report
        .get("verdict")
        .and_then(|v| v.as_str())
        .or_else(|| {
            report
                .get("summary")
                .and_then(|v| v.get("verdict"))
                .and_then(|v| v.as_str())
        })
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_else(|| "unknown".to_string())
}

fn eval_score_value(report: &Value) -> Option<i64> {
    report.get("score").and_then(eval_i64_value).or_else(|| {
        report
            .get("summary")
            .and_then(|v| v.get("score"))
            .and_then(eval_i64_value)
    })
}

fn eval_threshold_min_score(report: &Value) -> Option<i64> {
    report
        .get("threshold")
        .and_then(|v| v.get("min_score"))
        .and_then(eval_i64_value)
        .or_else(|| {
            report
                .get("summary")
                .and_then(|v| v.get("threshold"))
                .and_then(|v| v.get("min_score"))
                .and_then(eval_i64_value)
        })
}

fn eval_i64_value(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|raw| i64::try_from(raw).ok()))
}

fn push_reason_once(reasons: &mut Vec<String>, reason: &str) {
    if !reasons.iter().any(|item| item == reason) {
        reasons.push(reason.to_string());
    }
}

#[derive(Debug, Clone, Copy)]
struct GateDecisionMetadata {
    decision_class: &'static str,
    approval_required: bool,
    auto_apply_eligible: bool,
    next_allowed_actions: &'static [&'static str],
}

const NEXT_ALLOWED_ACTIONS_AUTO_APPLY: [&str; 4] = [
    "gate_explain",
    "release_auto_promote",
    "release_canary_start",
    "release_status_get",
];
const NEXT_ALLOWED_ACTIONS_HUMAN_REVIEW: [&str; 3] =
    ["gate_explain", "approval_record", "release_canary_start"];
const NEXT_ALLOWED_ACTIONS_BLOCKED: [&str; 3] =
    ["gate_explain", "patch_materialize", "policy_preview"];

fn next_allowed_actions_for_decision_class(decision_class: &str) -> &'static [&'static str] {
    match decision_class {
        "auto_apply" => &NEXT_ALLOWED_ACTIONS_AUTO_APPLY,
        "human_review" => &NEXT_ALLOWED_ACTIONS_HUMAN_REVIEW,
        "blocked" => &NEXT_ALLOWED_ACTIONS_BLOCKED,
        _ => &[],
    }
}

fn gate_decision_metadata(decision: GateDecision) -> GateDecisionMetadata {
    match decision {
        GateDecision::Allow => GateDecisionMetadata {
            decision_class: "auto_apply",
            approval_required: false,
            auto_apply_eligible: true,
            next_allowed_actions: &NEXT_ALLOWED_ACTIONS_AUTO_APPLY,
        },
        GateDecision::AllowWithHuman => GateDecisionMetadata {
            decision_class: "human_review",
            approval_required: true,
            auto_apply_eligible: false,
            next_allowed_actions: &NEXT_ALLOWED_ACTIONS_HUMAN_REVIEW,
        },
        GateDecision::Deny => GateDecisionMetadata {
            decision_class: "blocked",
            approval_required: false,
            auto_apply_eligible: false,
            next_allowed_actions: &NEXT_ALLOWED_ACTIONS_BLOCKED,
        },
    }
}

fn parse_gate_decision_from_report(report: &Value) -> Option<GateDecision> {
    report
        .get("decision")
        .and_then(|value| value.as_str())
        .and_then(|raw| GateDecision::parse(raw).ok())
}

fn path_bucket_count(report: &Value, bucket: &str) -> usize {
    report
        .get("paths")
        .and_then(|paths| paths.get(bucket))
        .and_then(|items| items.as_array())
        .map(|items| items.len())
        .unwrap_or(0)
}

fn build_gate_explain_summary(report: &Value) -> Value {
    let decision = parse_gate_decision_from_report(report);
    let fallback_meta = decision.map(gate_decision_metadata);

    let decision_text = decision
        .map(|parsed| parsed.as_str().to_string())
        .or_else(|| {
            report
                .get("decision")
                .and_then(|value| value.as_str())
                .map(|raw| raw.to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let decision_class = report
        .get("decision_class")
        .and_then(|value| value.as_str())
        .map(|raw| raw.to_string())
        .or_else(|| fallback_meta.map(|meta| meta.decision_class.to_string()))
        .unwrap_or_else(|| "unknown".to_string());
    let approval_required = report
        .get("approval_required")
        .and_then(|value| value.as_bool())
        .or_else(|| fallback_meta.map(|meta| meta.approval_required))
        .unwrap_or(false);
    let auto_apply_eligible = report
        .get("auto_apply_eligible")
        .and_then(|value| value.as_bool())
        .or_else(|| fallback_meta.map(|meta| meta.auto_apply_eligible))
        .unwrap_or(false);
    let next_allowed_actions = next_allowed_actions_for_decision_class(decision_class.as_str());
    let reasons = report
        .get("reasons")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let reason_count = reasons.as_array().map(|items| items.len()).unwrap_or(0);

    json!({
        "policy_version": report
            .get("policy_version")
            .cloned()
            .unwrap_or_else(|| Value::String(GATE_POLICY_VERSION.to_string())),
        "decision": decision_text,
        "decision_class": decision_class,
        "approval_required": approval_required,
        "auto_apply_eligible": auto_apply_eligible,
        "next_allowed_actions": next_allowed_actions,
        "risk_score": report.get("risk_score").cloned().unwrap_or(Value::Null),
        "reason_count": reason_count,
        "reasons": reasons,
        "path_counts": {
            "manual_only": path_bucket_count(report, "manual_only"),
            "canary_only": path_bucket_count(report, "canary_only"),
            "auto_promote": path_bucket_count(report, "auto_promote"),
            "unknown": path_bucket_count(report, "unknown"),
        },
        "created_at_unix_ms": report.get("created_at_unix_ms").cloned().unwrap_or(Value::Null)
    })
}

fn base_policy_decision(
    manual_only: &[String],
    canary_only: &[String],
    unknown: &[String],
) -> (GateDecision, Vec<String>, f64) {
    if !manual_only.is_empty() {
        return (
            GateDecision::Deny,
            vec!["manual_only_surface_touched".to_string()],
            1.0f64,
        );
    }
    if !canary_only.is_empty() || !unknown.is_empty() {
        return (
            GateDecision::AllowWithHuman,
            vec!["requires_human_or_canary".to_string()],
            0.6f64,
        );
    }
    (
        GateDecision::Allow,
        vec!["auto_promote_surface_only".to_string()],
        0.2f64,
    )
}

fn apply_eval_to_policy(
    decision: &mut GateDecision,
    reasons: &mut Vec<String>,
    risk_score: &mut f64,
    eval: Option<&EvalPolicySummary>,
    enforce_eval: bool,
) {
    if let Some(eval) = eval {
        if !eval.pass {
            if eval.verdict == "fail" {
                push_reason_once(reasons, "eval_verdict_failed");
            }
            if eval.pass_fail_changed {
                push_reason_once(reasons, "eval_pass_fail_changed");
            }
            if let (Some(score), Some(min_score)) = (eval.score, eval.min_score) {
                if score < min_score {
                    push_reason_once(reasons, "eval_score_below_threshold");
                }
            }
            push_reason_once(reasons, "eval_failed");
        }
        if enforce_eval && !eval.pass {
            *decision = GateDecision::Deny;
            *risk_score = 1.0;
        }
    }
}

fn parse_trailing_unix_ms(value: &str) -> Option<u128> {
    value.rsplit('-').next()?.parse::<u128>().ok()
}

fn read_json_file(path: &Path) -> Result<Value> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read json file: {}", path.display()))?;
    serde_json::from_str(raw.as_str())
        .with_context(|| format!("invalid json file: {}", path.display()))
}

fn approval_record(
    job_id: String,
    decision: String,
    actor: String,
    note: String,
    gate_report: Option<PathBuf>,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let record = load_job(job_id.as_str())?;
    let decision = sanitize_line(decision.as_str(), 24)?;
    if decision != "approved" && decision != "rejected" {
        bail!("decision must be approved or rejected");
    }
    let actor = sanitize_line(actor.as_str(), 64)?;
    let note = sanitize_line_with_empty(note.as_str(), 1024)?;
    let signing_key = signing_key()?;

    let gate_report_path = gate_report
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let gate_report_sha256 = if let Some(path) = gate_report.as_ref() {
        if path.is_file() {
            sha256_file(path.as_path())?
        } else {
            "".to_string()
        }
    } else {
        "".to_string()
    };

    let payload = json!({
        "job_id": job_id,
        "decision": decision,
        "actor": actor,
        "note": note,
        "gate_report_path": gate_report_path,
        "gate_report_sha256": gate_report_sha256,
        "ts_ms": unix_ms_now()
    });
    let payload_raw = serde_json::to_string(&payload)?;
    let token = sign_payload(&signing_key, payload_raw.as_str());
    let approval_id = format!("approval-{}-{}", job_id, unix_ms_now());
    let approval_doc = json!({
        "approval_id": approval_id,
        "token": token,
        "payload": payload
    });
    let path = approval_path(approval_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create approvals dir: {}", parent.display()))?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&approval_doc)?),
    )
    .with_context(|| format!("failed to write approval: {}", path.display()))?;

    append_event(
        job_id.as_str(),
        actor,
        record.state.clone(),
        record.state,
        format!("approval_recorded:{approval_id}"),
    )?;

    println!("{}", serde_json::to_string_pretty(&approval_doc)?);
    Ok(())
}

fn approval_verify(approval: PathBuf) -> Result<()> {
    if !approval.is_file() {
        bail!("approval record not found: {}", approval.display());
    }
    let raw = fs::read_to_string(&approval)
        .with_context(|| format!("failed to read approval: {}", approval.display()))?;
    let doc: Value = serde_json::from_str(raw.as_str())
        .with_context(|| format!("invalid approval json: {}", approval.display()))?;
    let payload = doc.get("payload").context("missing payload")?;
    let token = doc
        .get("token")
        .and_then(|v| v.as_str())
        .context("missing token")?;
    let valid = token_is_valid(&signing_key()?, &serde_json::to_string(payload)?, token);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "approval": approval.display().to_string(),
            "valid": valid
        }))?
    );
    Ok(())
}

fn release_canary_start(
    job_id: String,
    candidate_manifest: PathBuf,
    ring: String,
    gate_report: Option<PathBuf>,
    approval: Option<PathBuf>,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let record = load_job(job_id.as_str())?;
    if !candidate_manifest.is_file() {
        bail!(
            "candidate manifest not found: {}",
            candidate_manifest.display()
        );
    }
    let manifest_sha256 = sha256_file(candidate_manifest.as_path())?;
    ensure_manifest_not_blacklisted(manifest_sha256.as_str(), "canary-start")?;
    let (gate_report_path, gate_report_doc) =
        resolve_gate_report_for_canary_start(job_id.as_str(), gate_report)?;
    let gate_report_sha256 = sha256_file(gate_report_path.as_path())?;
    let approval_required = gate_report_requires_approval_for_canary_start(&gate_report_doc)?;
    if approval_required {
        let (approval_path, approval_doc) =
            resolve_approval_for_canary_start(job_id.as_str(), approval)?;
        validate_canary_start_approval(
            &approval_doc,
            approval_path.as_path(),
            job_id.as_str(),
            gate_report_sha256.as_str(),
            &signing_key()?,
        )?;
    }

    let release_id = format!("release-{}-{}", job_id, unix_ms_now());
    let now = unix_ms_now();
    let release = ReleaseRecord {
        release_id: release_id.clone(),
        job_id: job_id.clone(),
        ring: sanitize_line(ring.as_str(), 64)?,
        state: "canary_running".to_string(),
        candidate_manifest: candidate_manifest.display().to_string(),
        candidate_manifest_sha256: manifest_sha256,
        created_at_unix_ms: now,
        updated_at_unix_ms: now,
        note: String::new(),
    };
    persist_release(&release)?;
    append_event(
        job_id.as_str(),
        "improvementd".to_string(),
        record.state.clone(),
        record.state,
        format!("release_canary_start:{release_id}"),
    )?;
    println!("{}", serde_json::to_string_pretty(&release)?);
    Ok(())
}

fn release_canary_complete(release_id: String, result: String, note: String) -> Result<()> {
    let release_id = sanitize_line(release_id.as_str(), 128)?;
    let result = sanitize_line(result.as_str(), 16)?;
    if result != "pass" && result != "fail" {
        bail!("result must be pass or fail");
    }
    let mut release = load_release(release_id.as_str())?;
    if release.state != "canary_running" {
        bail!(
            "canary-complete requires canary_running state, got {}",
            release.state
        );
    }
    release.state = if result == "pass" {
        "promoted".to_string()
    } else {
        "rollback_required".to_string()
    };
    release.note = sanitize_line_with_empty(note.as_str(), 1024)?;
    release.updated_at_unix_ms = unix_ms_now();
    persist_release(&release)?;
    if result == "fail" {
        let failure_reason = if release.note.is_empty() {
            "canary_complete_failed".to_string()
        } else {
            release.note.clone()
        };
        let _ = record_failure_blacklist_and_prior_memory(
            &release,
            "canary_complete",
            failure_reason.as_str(),
        )?;
    }
    let record = load_job(release.job_id.as_str())?;
    append_event(
        release.job_id.as_str(),
        "improvementd".to_string(),
        record.state.clone(),
        record.state,
        format!("release_canary_complete:{}:{}", release.release_id, result),
    )?;
    println!("{}", serde_json::to_string_pretty(&release)?);
    Ok(())
}

fn release_canary_assess(
    release_id: String,
    health_report: PathBuf,
    result: Option<String>,
    note: String,
    auto_rollback: bool,
    rollback_reason: String,
    target_baseline: String,
) -> Result<()> {
    let release_id = sanitize_line(release_id.as_str(), 128)?;
    if !health_report.is_file() {
        bail!("health report not found: {}", health_report.display());
    }
    let health_report_doc = read_json_file(health_report.as_path())?;
    let result = determine_canary_assess_result(result, &health_report_doc)?;

    let mut release = load_release(release_id.as_str())?;
    if release.state != "canary_running" {
        bail!(
            "canary-assess requires canary_running state, got {}",
            release.state
        );
    }

    release.state = if result == "pass" {
        "promoted".to_string()
    } else {
        "rollback_required".to_string()
    };
    release.note = sanitize_line_with_empty(note.as_str(), 1024)?;
    release.updated_at_unix_ms = unix_ms_now();
    persist_release(&release)?;
    let record = load_job(release.job_id.as_str())?;
    append_event(
        release.job_id.as_str(),
        "improvementd".to_string(),
        record.state.clone(),
        record.state,
        format!("release_canary_assess:{}:{}", release.release_id, result),
    )?;

    let rollback_reason = sanitize_line(rollback_reason.as_str(), 1024)?;
    let target_baseline = sanitize_line(target_baseline.as_str(), 128)?;
    let reason_for_memory = if release.note.is_empty() {
        "canary_assess_failed".to_string()
    } else {
        release.note.clone()
    };
    let blacklist_entry = if result == "fail" {
        record_failure_blacklist_and_prior_memory(
            &release,
            "canary_assess",
            reason_for_memory.as_str(),
        )?
    } else {
        None
    };
    let rollback_receipt = if result == "fail" && auto_rollback {
        Some(rollback_execute_internal(
            release.job_id.clone(),
            Some(release.release_id.clone()),
            rollback_reason,
            target_baseline,
        )?)
    } else {
        None
    };

    let assessment_id = format!("assess-{}-{}", release.job_id, unix_ms_now());
    let assessment_path = canary_assessment_path(assessment_id.as_str())?;
    if let Some(parent) = assessment_path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create canary assessment directory: {}",
                parent.display()
            )
        })?;
    }
    let health_report_sha256 = sha256_file(health_report.as_path())?;
    let min_score = health_report_doc
        .get("min_score")
        .and_then(eval_i64_value)
        .or_else(|| eval_threshold_min_score(&health_report_doc));
    let assessment = json!({
        "assessment_id": assessment_id,
        "job_id": release.job_id,
        "release_id": release.release_id,
        "result": result,
        "note": release.note,
        "health_report_path": health_report.display().to_string(),
        "health_report_sha256": health_report_sha256,
        "score": eval_score_value(&health_report_doc),
        "min_score": min_score,
        "auto_rollback": auto_rollback,
        "rollback_triggered": rollback_receipt.is_some(),
        "rollback_receipt": rollback_receipt.clone(),
        "blacklist_entry": blacklist_entry,
        "health_report": health_report_doc,
        "created_at_unix_ms": unix_ms_now(),
    });
    fs::write(
        &assessment_path,
        format!("{}\n", serde_json::to_string_pretty(&assessment)?),
    )
    .with_context(|| {
        format!(
            "failed to write canary assessment: {}",
            assessment_path.display()
        )
    })?;

    println!("{}", serde_json::to_string_pretty(&assessment)?);
    Ok(())
}

fn release_auto_promote(
    job_id: String,
    candidate_manifest: PathBuf,
    gate_report: Option<PathBuf>,
    eval_report: Option<PathBuf>,
    promotion_min_score: Option<i64>,
    ring: String,
    note: String,
) -> Result<()> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let record = load_job(job_id.as_str())?;
    if !candidate_manifest.is_file() {
        bail!(
            "candidate manifest not found: {}",
            candidate_manifest.display()
        );
    }
    let manifest_sha256 = sha256_file(candidate_manifest.as_path())?;
    ensure_manifest_not_blacklisted(manifest_sha256.as_str(), "auto-promote")?;
    if let Some(min_score) = promotion_min_score {
        if min_score < 0 {
            bail!("promotion-min-score must be >= 0");
        }
    }
    let (gate_report_path, gate_report_doc) =
        resolve_gate_report_for_canary_start(job_id.as_str(), gate_report)?;
    let decision_class = gate_report_decision_class(&gate_report_doc).with_context(|| {
        format!(
            "gate report missing decision/decision_class: {}",
            gate_report_path.display()
        )
    })?;
    if decision_class != "auto_apply" {
        bail!(
            "auto-promote requires gate decision_class=auto_apply: actual={} path={}",
            decision_class,
            gate_report_path.display()
        );
    }
    let approval_required = gate_report_requires_approval_for_canary_start(&gate_report_doc)
        .with_context(|| {
            format!(
                "auto-promote gate validation failed: {}",
                gate_report_path.display()
            )
        })?;
    if approval_required {
        bail!(
            "auto-promote requires gate approval_required=false: path={}",
            gate_report_path.display()
        );
    }
    let auto_apply_eligible = gate_report_doc
        .get("auto_apply_eligible")
        .and_then(|value| value.as_bool())
        .unwrap_or(decision_class == "auto_apply");
    if !auto_apply_eligible {
        bail!(
            "auto-promote requires gate auto_apply_eligible=true: path={}",
            gate_report_path.display()
        );
    }
    let (eval_report_path, eval, eval_report_doc) =
        resolve_eval_report_for_auto_promote(job_id.as_str(), eval_report)?;
    if let Some(min_score) = promotion_min_score {
        let score = strict_eval_score(&eval_report_doc, eval_report_path.as_path()).with_context(
            || {
                format!(
                    "auto-promote fail-closed: eval score missing/invalid for promotion_min_score={} path={}",
                    min_score,
                    eval_report_path.display()
                )
            },
        )?;
        let threshold_min_score =
            strict_eval_threshold_min_score(&eval_report_doc, eval_report_path.as_path())
                .with_context(|| {
                    format!(
                        "auto-promote fail-closed: threshold.min_score missing/invalid for promotion_min_score={} path={}",
                        min_score,
                        eval_report_path.display()
                    )
                })?;
        if score < threshold_min_score {
            bail!(
                "auto-promote fail-closed: eval score below threshold.min_score: score={} threshold_min_score={} path={}",
                score,
                threshold_min_score,
                eval_report_path.display()
            );
        }
        if score < min_score {
            bail!(
                "auto-promote fail-closed: eval score below promotion_min_score: score={} required={} path={}",
                score,
                min_score,
                eval_report_path.display()
            );
        }
        let eval_min_score = eval.min_score.with_context(|| {
            format!(
                "auto-promote fail-closed: eval min_score missing for promotion_min_score={} path={}",
                min_score,
                eval_report_path.display()
            )
        })?;
        if eval_min_score != threshold_min_score {
            bail!(
                "auto-promote fail-closed: eval min_score mismatch with threshold.min_score: min_score={} threshold_min_score={} path={}",
                eval_min_score,
                threshold_min_score,
                eval_report_path.display()
            );
        }
    }
    if !eval.pass {
        bail!(
            "auto-promote requires eval pass: verdict={} score={:?} min_score={:?} path={}",
            eval.verdict,
            eval.score,
            eval.min_score,
            eval_report_path.display()
        );
    }

    let release_id = format!("release-{}-{}", job_id, unix_ms_now());
    let now = unix_ms_now();
    let release = ReleaseRecord {
        release_id: release_id.clone(),
        job_id: job_id.clone(),
        ring: sanitize_line(ring.as_str(), 64)?,
        state: "promoted".to_string(),
        candidate_manifest: candidate_manifest.display().to_string(),
        candidate_manifest_sha256: manifest_sha256,
        created_at_unix_ms: now,
        updated_at_unix_ms: now,
        note: sanitize_line_with_empty(note.as_str(), 1024)?,
    };
    persist_release(&release)?;
    append_event(
        job_id.as_str(),
        "improvementd".to_string(),
        record.state.clone(),
        record.state,
        format!("release_auto_promote:{release_id}"),
    )?;
    println!("{}", serde_json::to_string_pretty(&release)?);
    Ok(())
}

fn rollback_execute(
    job_id: String,
    release_id: Option<String>,
    reason: String,
    target_baseline: String,
) -> Result<()> {
    let receipt = rollback_execute_internal(job_id, release_id, reason, target_baseline)?;
    println!("{}", serde_json::to_string_pretty(&receipt)?);
    Ok(())
}

fn rollback_execute_internal(
    job_id: String,
    release_id: Option<String>,
    reason: String,
    target_baseline: String,
) -> Result<Value> {
    let job_id = sanitize_line(job_id.as_str(), 128)?;
    let record = load_job(job_id.as_str())?;
    let reason = sanitize_line(reason.as_str(), 1024)?;
    let target_baseline = sanitize_line(target_baseline.as_str(), 128)?;
    let rollback_id = format!("rollback-{}-{}", job_id, unix_ms_now());
    let selected_release = match release_id {
        Some(release_id) => {
            let release_id = sanitize_line(release_id.as_str(), 128)?;
            Some(load_release(release_id.as_str())?)
        }
        None => load_latest_release_for_job(job_id.as_str())?,
    };
    let mut release_id_for_receipt = String::new();
    let mut release_path = String::new();
    let mut selected_release_for_memory: Option<ReleaseRecord> = None;
    if let Some(mut release) = selected_release {
        if release.job_id != job_id {
            bail!(
                "release {} does not belong to job {}",
                release.release_id,
                job_id
            );
        }
        if release.state == "rolled_back" {
            bail!("release {} is already rolled_back", release.release_id);
        }
        release.state = "rolled_back".to_string();
        release.updated_at_unix_ms = unix_ms_now();
        persist_release(&release)?;
        release_id_for_receipt = release.release_id.clone();
        release_path = release_file_path(release.release_id.as_str())?
            .display()
            .to_string();
        selected_release_for_memory = Some(release);
    }
    let mut blacklist_entry = Value::Null;
    if let Some(release) = selected_release_for_memory.as_ref() {
        if let Some(entry) =
            record_failure_blacklist_and_prior_memory(release, "rollback_execute", reason.as_str())?
        {
            blacklist_entry = serde_json::to_value(entry)?;
        }
    }
    let mut receipt = json!({
        "rollback_id": rollback_id,
        "job_id": job_id,
        "release_id": release_id_for_receipt,
        "release_file": release_path,
        "reason": reason,
        "target_baseline": target_baseline,
        "ts_ms": unix_ms_now(),
        "blacklist_entry": blacklist_entry
    });
    let path = rollback_path(rollback_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create rollback dir: {}", parent.display()))?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&receipt)?),
    )
    .with_context(|| format!("failed to write rollback receipt: {}", path.display()))?;
    if let Some(object) = receipt.as_object_mut() {
        object.insert(
            "receipt_path".to_string(),
            Value::String(path.display().to_string()),
        );
    }
    append_event(
        job_id.as_str(),
        "improvementd".to_string(),
        record.state.clone(),
        record.state,
        format!("rollback_execute:{rollback_id}"),
    )?;
    Ok(receipt)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SurfaceClass {
    ManualOnly,
    CanaryOnly,
    AutoPromote,
    Unknown,
}

fn classify_path(path: &str) -> SurfaceClass {
    const MANUAL_ONLY: [&str; 6] = [
        "kernel/",
        "abi/",
        "boot/",
        "gen/kernel_",
        "gen/abi_",
        "gen/boot_",
    ];
    const CANARY_ONLY: [&str; 4] = [
        "libraryOS/linux_compat/",
        "libraryOS/networkos/",
        "libraryOS/storageos/",
        "libraryOS/displayos/",
    ];
    const AUTO_PROMOTE: [&str; 7] = [
        "docs/",
        "tests/",
        "xtask/",
        "tools/mcp_bridge/",
        "libraryOS/diagnosticsos/",
        "libraryOS/orchestratoros/",
        "libraryOS/kagiroi_rt/",
    ];

    if MANUAL_ONLY.iter().any(|prefix| path.starts_with(prefix)) {
        return SurfaceClass::ManualOnly;
    }
    if CANARY_ONLY.iter().any(|prefix| path.starts_with(prefix)) {
        return SurfaceClass::CanaryOnly;
    }
    if AUTO_PROMOTE.iter().any(|prefix| path.starts_with(prefix)) {
        return SurfaceClass::AutoPromote;
    }
    SurfaceClass::Unknown
}

fn append_event(
    job_id: &str,
    actor: String,
    from_state: JobState,
    to_state: JobState,
    note: String,
) -> Result<()> {
    let path = event_path(job_id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create events dir: {}", parent.display()))?;
    }
    let seq_no = if path.is_file() {
        let reader = BufReader::new(
            File::open(&path)
                .with_context(|| format!("failed to open event log: {}", path.display()))?,
        );
        reader.lines().count() as u64 + 1
    } else {
        1
    };
    let event = JobEvent::new(
        seq_no,
        job_id.to_string(),
        actor,
        from_state,
        to_state,
        note,
    );
    append_jsonl(path.as_path(), &event)
}

fn load_job(job_id: &str) -> Result<JobRecord> {
    let path = job_path(job_id)?;
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read job record: {}", path.display()))?;
    let mut record: JobRecord = serde_json::from_str(&raw)
        .with_context(|| format!("invalid job record JSON: {}", path.display()))?;
    if record.updated_at_unix_ms == 0 {
        record.updated_at_unix_ms = record.created_at_unix_ms;
    }
    Ok(record)
}

fn persist_job(path: &Path, record: &JobRecord) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create jobs directory: {}", parent.display()))?;
    }
    let payload = serde_json::to_string_pretty(record)?;
    fs::write(path, payload)
        .with_context(|| format!("failed to write job record: {}", path.display()))?;
    Ok(())
}

fn append_jsonl<T: serde::Serialize>(path: &Path, record: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory: {}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("failed to open append file: {}", path.display()))?;
    // The record and its newline go out in one write. Written separately,
    // two concurrent appenders interleave as `A B \n \n`: both records end up
    // on one line that no reader can parse (#195: prior_memory.jsonl lost the
    // records of a release this way while tests appended in parallel).
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    file.write_all(&line)?;
    Ok(())
}

fn read_jsonl(path: &Path) -> Result<Vec<Value>> {
    let file =
        File::open(path).with_context(|| format!("failed to open JSONL: {}", path.display()))?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(&line) {
            out.push(value);
        }
    }
    Ok(out)
}

fn job_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_JOBS_DIR).join(format!("{job_id}.json")))
}

fn event_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_EVENTS_DIR).join(format!("{job_id}.jsonl")))
}

fn telemetry_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_TELEMETRY_DIR).join(format!("{job_id}.jsonl")))
}

fn eval_record_path(run_id: &str) -> Result<PathBuf> {
    validate_job_id(run_id)?;
    Ok(Path::new(DEFAULT_EVAL_DIR).join(format!("{run_id}.record.json")))
}

fn gate_path(job_id: &str) -> Result<PathBuf> {
    validate_job_id(job_id)?;
    Ok(Path::new(DEFAULT_GATES_DIR).join(format!("{job_id}-{}.json", unix_ms_now())))
}

fn approval_path(approval_id: &str) -> Result<PathBuf> {
    validate_job_id(approval_id)?;
    Ok(Path::new(DEFAULT_APPROVALS_DIR).join(format!("{approval_id}.json")))
}

fn release_file_path(release_id: &str) -> Result<PathBuf> {
    validate_job_id(release_id)?;
    Ok(Path::new(DEFAULT_RELEASES_DIR).join(format!("{release_id}.json")))
}

fn rollback_path(rollback_id: &str) -> Result<PathBuf> {
    validate_job_id(rollback_id)?;
    Ok(Path::new(DEFAULT_ROLLBACKS_DIR).join(format!("{rollback_id}.json")))
}

fn validate_job_id(job_id: &str) -> Result<()> {
    if job_id.is_empty() {
        bail!("job id must not be empty");
    }
    if !job_id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        bail!("job id contains unsupported characters");
    }
    Ok(())
}

fn sanitize_line(input: &str, max_len: usize) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        bail!("value must not be empty");
    }
    if trimmed.len() > max_len {
        bail!("value too long: {} > {}", trimmed.len(), max_len);
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        bail!("value must be single-line");
    }
    Ok(trimmed.to_string())
}

fn sanitize_line_with_empty(input: &str, max_len: usize) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.len() > max_len {
        bail!("value too long: {} > {}", trimmed.len(), max_len);
    }
    if trimmed.contains('\n') || trimmed.contains('\r') {
        bail!("value must be single-line");
    }
    Ok(trimmed.to_string())
}

fn issue_job_id() -> Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system time is before UNIX_EPOCH")?;
    let pid = process::id();
    Ok(format!(
        "job-{}-{}-{pid}",
        now.as_secs(),
        now.subsec_nanos()
    ))
}

fn run_command(command: &mut Command, label: &str) -> Result<()> {
    let output = command
        .output()
        .with_context(|| format!("failed to spawn command: {label}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    bail!(
        "command failed ({label}): status={:?} stdout={} stderr={}",
        output.status.code(),
        stdout,
        stderr
    )
}

fn git_stdout_lines(command: &mut Command, label: &str) -> Result<Vec<String>> {
    let output = command
        .output()
        .with_context(|| format!("failed to spawn command: {label}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        bail!(
            "command failed ({label}): status={:?} stdout={} stderr={}",
            output.status.code(),
            stdout,
            stderr
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.to_string())
        .collect())
}

fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)
        .with_context(|| format!("failed to read file for sha256: {}", path.display()))?;
    Ok(hex(&Sha256::digest(bytes)))
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|byte| [hex_digit(byte >> 4), hex_digit(byte & 0x0f)])
        .collect()
}

fn signing_key() -> Result<Vec<u8>> {
    let path = std::env::var_os(SIGNING_KEY_FILE_ENV)
        .filter(|path| !path.is_empty())
        .with_context(|| {
            format!(
                "approval signing key is not set: {SIGNING_KEY_FILE_ENV} must name a private key file (see tools/improvementd/README.md)"
            )
        })?;
    read_signing_key(Path::new(&path))
}

/// The key itself never appears in an error.
fn read_signing_key(path: &Path) -> Result<Vec<u8>> {
    let refused = |reason: &str| format!("approval signing key {reason}: {}", path.display());
    let named = fs::symlink_metadata(path).with_context(|| refused("file is not readable"))?;
    if !named.is_file() {
        bail!(refused("must be a regular file, not a link"));
    }
    let file = File::open(path).with_context(|| refused("file is not readable"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        if (opened.dev(), opened.ino()) != (named.dev(), named.ino()) {
            bail!(refused("file changed while it was opened"));
        }
        if opened.mode() & 0o077 != 0 {
            bail!(refused("file must be private (chmod 600)"));
        }
    }
    let mut key = Vec::new();
    file.take(*SIGNING_KEY_BYTES.end() as u64 + 1)
        .read_to_end(&mut key)
        .with_context(|| refused("file is not readable"))?;
    key.truncate(key.trim_ascii_end().len());
    if !SIGNING_KEY_BYTES.contains(&key.len()) {
        bail!(refused("must be 32 to 4096 bytes"));
    }
    Ok(key)
}

fn payload_mac(signing_key: &[u8], payload: &str) -> Hmac<Sha256> {
    let mut mac =
        <Hmac<Sha256> as Mac>::new_from_slice(signing_key).expect("HMAC takes a key of any length");
    mac.update(payload.as_bytes());
    mac
}

fn sign_payload(signing_key: &[u8], payload: &str) -> String {
    hex(&payload_mac(signing_key, payload).finalize().into_bytes())
}

/// Compared in constant time.
fn token_is_valid(signing_key: &[u8], payload: &str, token: &str) -> bool {
    let digit = |c: u8| (c as char).to_digit(16).map(|value| value as u8);
    let Some(token) = token
        .as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(digit(*high)? << 4 | digit(*low)?),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()
    else {
        return false;
    };
    payload_mac(signing_key, payload)
        .verify_slice(&token)
        .is_ok()
}

fn persist_release(record: &ReleaseRecord) -> Result<()> {
    let path = release_file_path(record.release_id.as_str())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create releases dir: {}", parent.display()))?;
    }
    fs::write(
        &path,
        format!("{}\n", serde_json::to_string_pretty(record)?),
    )
    .with_context(|| format!("failed to write release file: {}", path.display()))?;
    Ok(())
}

fn load_release(release_id: &str) -> Result<ReleaseRecord> {
    let path = release_file_path(release_id)?;
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read release file: {}", path.display()))?;
    let mut release: ReleaseRecord = serde_json::from_str(raw.as_str())
        .with_context(|| format!("invalid release JSON: {}", path.display()))?;
    release.normalize_legacy_fields();
    Ok(release)
}

fn hex_digit(v: u8) -> char {
    match v {
        0..=9 => (b'0' + v) as char,
        10..=15 => (b'a' + (v - 10)) as char,
        _ => '0',
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_CANARY_ASSESSMENTS_DIR, DEFAULT_EVAL_DIR, DEFAULT_GATES_DIR,
        DEFAULT_RELEASE_MEMORY_DIR, DEFAULT_ROLLBACKS_DIR, GateDecision, JobRecord, JobState,
        MutationClass, ReleaseRecord, base_policy_decision, event_path, job_path,
        load_latest_release_for_job, load_release, persist_job, persist_release, read_jsonl,
        read_signing_key, release_auto_promote, release_canary_assess, release_canary_start,
        release_file_path, rollback_execute, sign_payload, token_is_valid,
        validate_canary_start_approval,
    };
    use serde_json::json;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A name part no other test call shares (#195). The wall clock alone is
    /// not one: macOS reports it in whole microseconds, so tests running in
    /// parallel drew the same value, shared `candidate-manifest-<nonce>.json`,
    /// overwrote or removed each other's manifest, and a test that blacklists
    /// its manifest's digest blacklisted the `{}` manifest of every other test.
    /// The counter separates calls in this process, the process id other test
    /// processes sharing the temp directory, the clock earlier runs.
    fn test_nonce() -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let call = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        format!("{}-{call}-{nanos}", std::process::id())
    }

    fn test_job_id(label: &str) -> String {
        format!("job-{label}-{}", test_nonce())
    }

    fn test_release_id(job_id: &str, label: &str) -> String {
        format!("release-{job_id}-{label}-{}", test_nonce())
    }

    fn persist_test_job(job_id: &str) {
        let record = JobRecord::new(
            job_id.to_string(),
            "test".to_string(),
            "symptom".to_string(),
            MutationClass::ToolingPatch,
            None,
            1,
            JobState::Queued,
        );
        let path = job_path(job_id).expect("job path");
        persist_job(path.as_path(), &record).expect("persist job");
    }

    fn persist_test_release(
        release_id: &str,
        job_id: &str,
        state: &str,
        created_at_unix_ms: u128,
        updated_at_unix_ms: u128,
    ) {
        let candidate_manifest = std::env::temp_dir().join(format!(
            "improvementd-test-candidate-missing-{job_id}-{}-{}.json",
            release_id,
            test_nonce()
        ));
        let record = ReleaseRecord {
            release_id: release_id.to_string(),
            job_id: job_id.to_string(),
            ring: "canary-a".to_string(),
            state: state.to_string(),
            candidate_manifest: candidate_manifest.display().to_string(),
            candidate_manifest_sha256: String::new(),
            created_at_unix_ms,
            updated_at_unix_ms,
            note: String::new(),
        };
        persist_release(&record).expect("persist release");
    }

    fn write_test_gate_report(job_id: &str, report: serde_json::Value) -> PathBuf {
        let dir = Path::new(DEFAULT_GATES_DIR);
        fs::create_dir_all(dir).expect("create gate dir");
        let path = dir.join(format!("{job_id}-{}.json", test_nonce()));
        fs::write(&path, format!("{}\n", report)).expect("write gate report");
        path
    }

    fn write_test_eval_report(job_id: &str, report: serde_json::Value) -> PathBuf {
        let dir = Path::new(DEFAULT_EVAL_DIR);
        fs::create_dir_all(dir).expect("create eval dir");
        let path = dir.join(format!("eval-{job_id}-{}.record.json", test_nonce()));
        fs::write(&path, format!("{}\n", report)).expect("write eval report");
        path
    }

    fn write_test_health_report(job_id: &str, report: serde_json::Value) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "improvementd-health-{job_id}-{}.json",
            test_nonce()
        ));
        fs::write(&path, format!("{}\n", report)).expect("write health report");
        path
    }

    fn failure_blacklist_file_path() -> PathBuf {
        Path::new(DEFAULT_RELEASE_MEMORY_DIR).join("failure_blacklist.json")
    }

    fn prior_memory_file_path() -> PathBuf {
        Path::new(DEFAULT_RELEASE_MEMORY_DIR).join("prior_memory.jsonl")
    }

    fn rollback_receipt_paths_for_job(job_id: &str) -> Vec<PathBuf> {
        let dir = Path::new(DEFAULT_ROLLBACKS_DIR);
        if !dir.is_dir() {
            return Vec::new();
        }
        let prefix = format!("rollback-{job_id}-");
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).expect("read rollback dir") {
            let path = entry.expect("rollback entry").path();
            let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                continue;
            };
            if name.starts_with(prefix.as_str()) && name.ends_with(".json") {
                out.push(path);
            }
        }
        out
    }

    fn canary_assessment_paths_for_job(job_id: &str) -> Vec<PathBuf> {
        let dir = Path::new(DEFAULT_CANARY_ASSESSMENTS_DIR);
        if !dir.is_dir() {
            return Vec::new();
        }
        let prefix = format!("assess-{job_id}-");
        let mut out = Vec::new();
        for entry in fs::read_dir(dir).expect("read canary assessments dir") {
            let path = entry.expect("canary assessment entry").path();
            let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                continue;
            };
            if name.starts_with(prefix.as_str()) && name.ends_with(".json") {
                out.push(path);
            }
        }
        out
    }

    fn remove_file_if_exists(path: PathBuf) {
        fs::remove_file(path).ok();
    }

    #[test]
    fn base_policy_decision_prioritizes_manual_surface_over_canary() {
        let manual_paths = vec!["kernel/src/syscall.rs".to_string()];
        let canary_paths = vec!["libraryOS/displayos/src/input.rs".to_string()];
        let unknown_paths = vec!["tools/experimental/src/driver.rs".to_string()];

        let (decision, reasons, risk_score) =
            base_policy_decision(&manual_paths, &canary_paths, &unknown_paths);
        assert_eq!(decision, GateDecision::Deny);
        assert_eq!(reasons, vec!["manual_only_surface_touched".to_string()]);
        assert_eq!(risk_score, 1.0);
    }

    // #195: every release appends to the one prior-memory JSONL file. Records
    // appended at the same time each stay on a line of their own.
    #[test]
    fn append_jsonl_keeps_concurrent_records_on_their_own_lines() {
        let path = std::env::temp_dir().join(format!("improvementd-append-{}.jsonl", test_nonce()));
        let writers: Vec<_> = (0..8)
            .map(|writer| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for index in 0..200 {
                        let record =
                            json!({"writer": writer, "index": index, "pad": "x".repeat(200)});
                        super::append_jsonl(path.as_path(), &record).expect("append");
                    }
                })
            })
            .collect();
        for writer in writers {
            writer.join().expect("writer");
        }
        let records = super::read_jsonl_strict(path.as_path());
        fs::remove_file(&path).ok();
        assert_eq!(records.expect("every line is one record").len(), 8 * 200);
    }

    #[test]
    fn validate_canary_start_approval_checks_token_decision_and_gate_binding() {
        const KEY: &[u8] = b"a key only this test knows, 32 bytes or more";
        let signed_doc = |payload: serde_json::Value| {
            let token = sign_payload(
                KEY,
                serde_json::to_string(&payload)
                    .expect("payload json")
                    .as_str(),
            );
            json!({
                "approval_id": "approval-job-demo-1",
                "token": token,
                "payload": payload
            })
        };

        let payload = json!({
            "job_id": "job-demo",
            "decision": "approved",
            "gate_report_sha256": "abc123",
            "ts_ms": 100
        });
        let doc = signed_doc(payload.clone());
        validate_canary_start_approval(
            &doc,
            Path::new("approval-job-demo-1.json"),
            "job-demo",
            "abc123",
            KEY,
        )
        .expect("approved");

        let rejected = signed_doc(json!({
            "job_id": "job-demo",
            "decision": "rejected",
            "gate_report_sha256": "abc123",
            "ts_ms": 101
        }));
        assert!(
            validate_canary_start_approval(
                &rejected,
                Path::new("approval-job-demo-2.json"),
                "job-demo",
                "abc123",
                KEY,
            )
            .is_err()
        );

        let mismatched_gate = signed_doc(json!({
            "job_id": "job-demo",
            "decision": "approved",
            "gate_report_sha256": "different",
            "ts_ms": 102
        }));
        assert!(
            validate_canary_start_approval(
                &mismatched_gate,
                Path::new("approval-job-demo-3.json"),
                "job-demo",
                "abc123",
                KEY,
            )
            .is_err()
        );

        let mut by_ai = payload.clone();
        by_ai["actor"] = json!("mcp-agent");
        let error = validate_canary_start_approval(
            &signed_doc(by_ai),
            Path::new("approval-job-demo-5.json"),
            "job-demo",
            "abc123",
            KEY,
        )
        .expect_err("an AI's own record is not a human review");
        assert!(format!("{error:#}").contains("recorded by an AI"));

        // Signed with the text that used to be the built-in default.
        assert!(
            validate_canary_start_approval(
                &doc,
                Path::new("approval-job-demo-6.json"),
                "job-demo",
                "abc123",
                b"development-signing-key",
            )
            .is_err()
        );

        let mut invalid_token = signed_doc(payload);
        invalid_token["token"] = json!("broken-token");
        assert!(
            validate_canary_start_approval(
                &invalid_token,
                Path::new("approval-job-demo-4.json"),
                "job-demo",
                "abc123",
                KEY,
            )
            .is_err()
        );
    }

    // RFC 4231, test case 2.
    #[test]
    fn a_token_is_hmac_sha256_of_the_payload() {
        let (key, payload) = (b"Jefe", "what do ya want for nothing?");
        let token = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        assert_eq!(sign_payload(key, payload), token);
        assert!(token_is_valid(key, payload, token));
        for wrong in ["", "5b", &token[1..], &token[..62], "zz", "\u{3042}"] {
            assert!(!token_is_valid(key, payload, wrong), "{wrong}");
        }
        assert!(!token_is_valid(b"jefe", payload, token));
    }

    #[cfg(unix)]
    #[test]
    fn the_signing_key_comes_only_from_a_private_file() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = std::env::temp_dir().join(format!("improvementd-key-{}", test_nonce()));
        fs::create_dir(&dir).expect("key dir");
        let key = "0123456789abcdef0123456789abcdef";
        let file = |name: &str, content: &str, mode: u32| {
            let path = dir.join(name);
            fs::write(&path, content).expect("key file");
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("mode");
            path
        };
        let good = file("good", &format!("{key}\n"), 0o600);
        assert_eq!(read_signing_key(&good).expect("key"), key.as_bytes());
        symlink(&good, dir.join("link")).expect("link");
        for (path, reason) in [
            (file("shared", key, 0o640), "private"),
            (file("short", "short", 0o600), "32 to 4096"),
            (file("long", &"x".repeat(5000), 0o600), "32 to 4096"),
            (dir.join("link"), "not a link"),
            (dir.clone(), "regular file"),
            (dir.join("missing"), "not readable"),
        ] {
            let error = format!("{:#}", read_signing_key(&path).expect_err(reason));
            assert!(error.contains(reason), "{error}");
            assert!(!error.contains(key), "{error}");
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn release_canary_start_requires_approval_when_gate_requires_human_review() {
        let job_id = test_job_id("canary-approval-required");
        persist_test_job(job_id.as_str());
        let candidate_manifest =
            std::env::temp_dir().join(format!("candidate-manifest-{}.json", test_nonce()));
        fs::write(&candidate_manifest, "{}\n").expect("write candidate manifest");
        let gate_report = write_test_gate_report(
            job_id.as_str(),
            json!({
                "job_id": job_id,
                "decision": "allow_with_human",
                "decision_class": "human_review",
                "approval_required": true
            }),
        );

        let err = release_canary_start(
            job_id.clone(),
            candidate_manifest.clone(),
            "canary-a".to_string(),
            Some(gate_report.clone()),
            None,
        )
        .expect_err("approval must be required");
        assert!(format!("{err:#}").contains("approval record required"));

        remove_file_if_exists(job_path(job_id.as_str()).expect("job path"));
        remove_file_if_exists(candidate_manifest);
        remove_file_if_exists(gate_report);
    }

    #[test]
    fn release_canary_assess_fail_with_auto_rollback_records_memory() {
        let job_id = test_job_id("canary-assess-fail");
        persist_test_job(job_id.as_str());
        let candidate_manifest =
            std::env::temp_dir().join(format!("candidate-manifest-{}.json", test_nonce()));
        fs::write(
            &candidate_manifest,
            format!("{{\"candidate\":\"{job_id}\"}}\n"),
        )
        .expect("write candidate manifest");
        let gate_report = write_test_gate_report(
            job_id.as_str(),
            json!({
                "job_id": job_id,
                "decision": "allow",
                "decision_class": "auto_apply",
                "approval_required": false
            }),
        );
        release_canary_start(
            job_id.clone(),
            candidate_manifest.clone(),
            "canary-a".to_string(),
            Some(gate_report.clone()),
            None,
        )
        .expect("start canary");
        let release = load_latest_release_for_job(job_id.as_str())
            .expect("load release")
            .expect("release exists");
        let health_report = write_test_health_report(
            job_id.as_str(),
            json!({
                "status": "unhealthy",
                "score": 12,
                "min_score": 80
            }),
        );

        release_canary_assess(
            release.release_id.clone(),
            health_report.clone(),
            None,
            "health check failed".to_string(),
            true,
            "auto rollback by canary-assess".to_string(),
            "HEAD".to_string(),
        )
        .expect("canary assess with rollback");

        let updated = load_release(release.release_id.as_str()).expect("load updated release");
        assert_eq!(updated.state, "rolled_back");

        let assessments = canary_assessment_paths_for_job(job_id.as_str());
        assert!(!assessments.is_empty());
        let mut found_assessment = false;
        for path in assessments.iter() {
            let raw = fs::read_to_string(path).expect("read assessment");
            let doc: serde_json::Value = serde_json::from_str(raw.as_str()).expect("json");
            if doc["release_id"].as_str() == Some(release.release_id.as_str()) {
                found_assessment = true;
                assert!(
                    doc["assessment_id"]
                        .as_str()
                        .map(|value| value.starts_with("assess-"))
                        .unwrap_or(false)
                );
                assert_eq!(doc["result"].as_str(), Some("fail"));
                assert_eq!(doc["score"].as_i64(), Some(12));
                assert_eq!(doc["min_score"].as_i64(), Some(80));
                assert_eq!(doc["rollback_triggered"].as_bool(), Some(true));
                assert!(doc["rollback_receipt"].is_object());
                assert_eq!(
                    doc["blacklist_entry"]["fingerprint"].as_str(),
                    Some(release.candidate_manifest_sha256.as_str())
                );
            }
        }
        assert!(found_assessment);

        let blacklist_path = failure_blacklist_file_path();
        let blacklist_raw = fs::read_to_string(&blacklist_path).expect("read blacklist");
        let blacklist: serde_json::Value =
            serde_json::from_str(blacklist_raw.as_str()).expect("blacklist json");
        assert!(
            blacklist["entries"]
                .get(release.candidate_manifest_sha256.as_str())
                .is_some()
        );

        let prior_memory =
            read_jsonl(prior_memory_file_path().as_path()).expect("read prior memory");
        assert!(prior_memory.iter().any(|entry| {
            entry["release_id"].as_str() == Some(release.release_id.as_str())
                && entry["source"].as_str() == Some("canary_assess")
        }));
        assert!(prior_memory.iter().any(|entry| {
            entry["release_id"].as_str() == Some(release.release_id.as_str())
                && entry["source"].as_str() == Some("rollback_execute")
        }));

        for receipt_path in rollback_receipt_paths_for_job(job_id.as_str()) {
            remove_file_if_exists(receipt_path);
        }
        for assessment_path in canary_assessment_paths_for_job(job_id.as_str()) {
            remove_file_if_exists(assessment_path);
        }
        remove_file_if_exists(job_path(job_id.as_str()).expect("job path"));
        remove_file_if_exists(event_path(job_id.as_str()).expect("event path"));
        remove_file_if_exists(
            release_file_path(release.release_id.as_str()).expect("release path"),
        );
        remove_file_if_exists(candidate_manifest);
        remove_file_if_exists(gate_report);
        remove_file_if_exists(health_report);
    }

    #[test]
    fn release_auto_promote_promotes_and_appends_event_when_gate_and_eval_pass() {
        let job_id = test_job_id("auto-promote-ok");
        persist_test_job(job_id.as_str());
        let candidate_manifest =
            std::env::temp_dir().join(format!("candidate-manifest-{}.json", test_nonce()));
        fs::write(&candidate_manifest, "{}\n").expect("write candidate manifest");
        let gate_report = write_test_gate_report(
            job_id.as_str(),
            json!({
                "job_id": job_id,
                "decision": "allow",
                "decision_class": "auto_apply",
                "approval_required": false
            }),
        );
        let eval_report = write_test_eval_report(
            job_id.as_str(),
            json!({
                "run_id": format!("eval-{job_id}-{}", test_nonce()),
                "job_id": job_id,
                "baseline_result": "pass",
                "candidate_result": "pass",
                "pass_fail_changed": false,
                "verdict": "pass",
                "score": 90,
                "threshold": { "min_score": 70 }
            }),
        );

        release_auto_promote(
            job_id.clone(),
            candidate_manifest.clone(),
            Some(gate_report.clone()),
            Some(eval_report.clone()),
            None,
            "auto-promote".to_string(),
            String::new(),
        )
        .expect("auto promote");

        let release = load_latest_release_for_job(job_id.as_str())
            .expect("load release")
            .expect("release exists");
        assert_eq!(release.state, "promoted");
        assert_eq!(release.ring, "auto-promote");
        assert_eq!(
            release.candidate_manifest,
            candidate_manifest.display().to_string()
        );
        let events = read_jsonl(event_path(job_id.as_str()).expect("event path").as_path())
            .expect("read events");
        let expected_note = format!("release_auto_promote:{}", release.release_id);
        assert!(
            events
                .iter()
                .any(|event| event["note"].as_str() == Some(expected_note.as_str()))
        );

        remove_file_if_exists(job_path(job_id.as_str()).expect("job path"));
        remove_file_if_exists(event_path(job_id.as_str()).expect("event path"));
        remove_file_if_exists(
            release_file_path(release.release_id.as_str()).expect("release path"),
        );
        remove_file_if_exists(candidate_manifest);
        remove_file_if_exists(gate_report);
        remove_file_if_exists(eval_report);
    }

    #[test]
    fn release_auto_promote_requires_auto_apply_gate_decision_class() {
        let job_id = test_job_id("auto-promote-gate");
        persist_test_job(job_id.as_str());
        let candidate_manifest =
            std::env::temp_dir().join(format!("candidate-manifest-{}.json", test_nonce()));
        fs::write(&candidate_manifest, "{}\n").expect("write candidate manifest");
        let gate_report = write_test_gate_report(
            job_id.as_str(),
            json!({
                "job_id": job_id,
                "decision": "allow_with_human",
                "decision_class": "human_review",
                "approval_required": true
            }),
        );
        let eval_report = write_test_eval_report(
            job_id.as_str(),
            json!({
                "run_id": format!("eval-{job_id}-{}", test_nonce()),
                "job_id": job_id,
                "baseline_result": "pass",
                "candidate_result": "pass",
                "pass_fail_changed": false,
                "verdict": "pass"
            }),
        );

        let err = release_auto_promote(
            job_id.clone(),
            candidate_manifest.clone(),
            Some(gate_report.clone()),
            Some(eval_report.clone()),
            None,
            "auto-promote".to_string(),
            String::new(),
        )
        .expect_err("human_review gate must be rejected");
        assert!(format!("{err:#}").contains("decision_class=auto_apply"));
        assert!(
            load_latest_release_for_job(job_id.as_str())
                .expect("load release")
                .is_none()
        );

        remove_file_if_exists(job_path(job_id.as_str()).expect("job path"));
        remove_file_if_exists(event_path(job_id.as_str()).expect("event path"));
        remove_file_if_exists(candidate_manifest);
        remove_file_if_exists(gate_report);
        remove_file_if_exists(eval_report);
    }

    #[test]
    fn release_auto_promote_requires_eval_pass() {
        let job_id = test_job_id("auto-promote-eval");
        persist_test_job(job_id.as_str());
        let candidate_manifest =
            std::env::temp_dir().join(format!("candidate-manifest-{}.json", test_nonce()));
        fs::write(&candidate_manifest, "{}\n").expect("write candidate manifest");
        let gate_report = write_test_gate_report(
            job_id.as_str(),
            json!({
                "job_id": job_id,
                "decision": "allow",
                "decision_class": "auto_apply",
                "approval_required": false
            }),
        );
        let eval_report = write_test_eval_report(
            job_id.as_str(),
            json!({
                "run_id": format!("eval-{job_id}-{}", test_nonce()),
                "job_id": job_id,
                "baseline_result": "pass",
                "candidate_result": "fail",
                "pass_fail_changed": true,
                "verdict": "fail",
                "score": 10,
                "threshold": { "min_score": 70 }
            }),
        );

        let err = release_auto_promote(
            job_id.clone(),
            candidate_manifest.clone(),
            Some(gate_report.clone()),
            Some(eval_report.clone()),
            None,
            "auto-promote".to_string(),
            String::new(),
        )
        .expect_err("failing eval must be rejected");
        assert!(format!("{err:#}").contains("requires eval pass"));
        assert!(
            load_latest_release_for_job(job_id.as_str())
                .expect("load release")
                .is_none()
        );

        remove_file_if_exists(job_path(job_id.as_str()).expect("job path"));
        remove_file_if_exists(event_path(job_id.as_str()).expect("event path"));
        remove_file_if_exists(candidate_manifest);
        remove_file_if_exists(gate_report);
        remove_file_if_exists(eval_report);
    }

    #[test]
    fn rollback_execute_rejects_release_for_other_job() {
        let release_owner_job = test_job_id("owner");
        let rollback_job = test_job_id("requester");
        let release_id = test_release_id(release_owner_job.as_str(), "foreign");
        persist_test_job(release_owner_job.as_str());
        persist_test_job(rollback_job.as_str());
        persist_test_release(
            release_id.as_str(),
            release_owner_job.as_str(),
            "canary_running",
            1,
            2,
        );

        let err = rollback_execute(
            rollback_job.clone(),
            Some(release_id.clone()),
            "reason".to_string(),
            "HEAD".to_string(),
        )
        .expect_err("foreign release must fail");
        assert!(format!("{err:#}").contains("does not belong to job"));

        let release = load_release(release_id.as_str()).expect("load release");
        assert_eq!(release.state, "canary_running");

        remove_file_if_exists(job_path(release_owner_job.as_str()).expect("job path"));
        remove_file_if_exists(job_path(rollback_job.as_str()).expect("job path"));
        remove_file_if_exists(release_file_path(release_id.as_str()).expect("release path"));
    }
}
