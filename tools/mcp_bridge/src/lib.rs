use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

mod probe_args;
mod repository_paths;

use probe_args::{ProbeRemoteOpsArgs, parse_probe_remote_ops_args};
use remoteops_auth_protocol::{
    REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE, RemoteOpsSecurityFloorReportV1,
};

const TOOL_EVIDENCE: &str = "kagiroi.evidence_snapshot";
const TOOL_INTENT_COMPILE: &str = "kagiroi.intent.compile";
const TOOL_CAPABILITY_DIFF: &str = "kagiroi.capability.diff";
const TOOL_SKILL_VALIDATE: &str = "kagiroi.skill.validate";
const TOOL_EXECPLAN_APPEND: &str = "kagiroi.execplan.append";
const TOOL_EXECPLAN_AUDIT: &str = "kagiroi.execplan.audit";
const TOOL_IMPROVE_JOB_CREATE: &str = "kagiroi.improve.job.create";
const TOOL_IMPROVE_JOB_GET: &str = "kagiroi.improve.job.get";
const TOOL_IMPROVE_JOB_LIST: &str = "kagiroi.improve.job.list";
const TOOL_IMPROVE_JOB_ADVANCE: &str = "kagiroi.improve.job.advance";
const TOOL_IMPROVE_POLICY_PREVIEW: &str = "kagiroi.improve.policy.preview";
const TOOL_EVAL_REPORT_GET: &str = "kagiroi.eval.report.get";
const TOOL_GATE_CHECK: &str = "kagiroi.gate.check";
const TOOL_GATE_REPORT_GET: &str = "kagiroi.gate.report.get";
const TOOL_GATE_EXPLAIN: &str = "kagiroi.gate.explain";
const TOOL_APPROVAL_RECORD: &str = "kagiroi.approval.record";
const TOOL_APPROVAL_VERIFY: &str = "kagiroi.approval.verify";
const TOOL_RELEASE_CANARY: &str = "kagiroi.release.canary";
const TOOL_RELEASE_CANARY_ASSESS: &str = "kagiroi.release.canary.assess";
const TOOL_RELEASE_CANARY_COMPLETE: &str = "kagiroi.release.canary.complete";
const TOOL_RELEASE_STATUS: &str = "kagiroi.release.status";
const TOOL_RELEASE_PROMOTE: &str = "kagiroi.release.promote";
const TOOL_RELEASE_ROLLBACK: &str = "kagiroi.release.rollback";
const TOOL_DECISION_SCORE: &str = "kagiroi.decision.score";
const TOOL_DECISION_MEMORY_SEARCH: &str = "kagiroi.decision.memory.search";
const TOOL_SEARCH_CANDIDATES: &str = "kagiroi.search.candidates";
const TOOL_AUDIT_KPI_DASHBOARD: &str = "kagiroi.audit.kpi.dashboard";
const TOOL_AUDIT_HORIZON_REPORT: &str = "kagiroi.audit.horizon.report";
const TOOL_AUDIT_BOUNDARY_REDTEAM: &str = "kagiroi.audit.boundary.redteam";
const TOOL_AUDIT_GO_NO_GO: &str = "kagiroi.audit.go_no_go";
/// Who improvementd records for everything done through this bridge. Its callers
/// are AIs, so a caller never chooses a name that could read as a person's;
/// improvementd does not count this one as a human review.
const AI_ACTOR: &str = "mcp-agent";
const PROTOCOL_VERSION: &str = "2024-11-05";
const EXECPLAN_RECORD_MARKER: &str = "<!-- KAGIROI_EXECPLAN_RECORD v1 -->";
const EXECPLAN_DIR: &str = ".agents";
/// Everything a run leaves behind: serial logs, screenshots, reports.
const EVIDENCE_DIR: &str = "out";
pub enum BridgeRunMode {
    Stdio,
    Probe(ProbeCliResponse),
}

pub struct ProbeCliResponse {
    pub ok: bool,
    pub output: RemoteOpsSecurityFloorReportV1,
}

impl ProbeCliResponse {
    pub const fn output_bytes(&self) -> &'static [u8] {
        self.output.canonical_json_bytes()
    }
}

pub fn run_with_args<I, S>(args: I) -> Result<BridgeRunMode>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let argv: Vec<String> = args
        .into_iter()
        .map(|arg| arg.as_ref().to_string())
        .collect();
    match parse_probe_remote_ops_args(&argv) {
        Ok(None) => {
            run_stdio()?;
            Ok(BridgeRunMode::Stdio)
        }
        Ok(Some(probe_args)) => Ok(BridgeRunMode::Probe(run_probe_remote_ops_cli(&probe_args))),
        Err(err) => {
            if argv.iter().any(|arg| arg == "--probe-remote-ops") {
                let _ = err;
                Ok(BridgeRunMode::Probe(ProbeCliResponse {
                    ok: false,
                    output: RemoteOpsSecurityFloorReportV1::canonical(),
                }))
            } else {
                Err(err)
            }
        }
    }
}

pub fn run_stdio() -> Result<()> {
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        handle_request(&req)?;
    }
    Ok(())
}

fn run_probe_remote_ops_cli(args: &ProbeRemoteOpsArgs) -> ProbeCliResponse {
    let _ = args;
    ProbeCliResponse {
        ok: false,
        output: RemoteOpsSecurityFloorReportV1::canonical(),
    }
}

fn handle_request(req: &Value) -> Result<()> {
    let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let id = req.get("id").cloned();

    match method {
        "initialize" => {
            rpc_result(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {"tools": {}},
                    // Component version of this crate; not the product version.
                    "serverInfo": {"name": "mcp-kagiroi-bridge", "version": env!("CARGO_PKG_VERSION")}
                }),
            )?;
        }
        "tools/list" => {
            rpc_result(id, json!({ "tools": build_tool_schemas() }))?;
        }
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(Value::Null);
            let resp = match handle_tools_call(&params) {
                Ok(v) => v,
                Err(err) => json!({
                    "content": [{"type": "text", "text": err.to_string()}],
                    "isError": true
                }),
            };
            rpc_result(id, resp)?;
        }
        "shutdown" => {
            rpc_result(id, json!({}))?;
        }
        "notifications/initialized" => {}
        _ => {
            if id.is_some() {
                rpc_error(id, -32601, &format!("Method not found: {}", method))?;
            }
        }
    }
    Ok(())
}

fn tool_schema_evidence() -> Value {
    json!({
        "name": TOOL_EVIDENCE,
        "description": "Collect local diagnostic evidence (screendumps/log scans).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "screendump_prefix": { "type": "string" },
                "screendump_dir": { "type": "string", "default": "out/screenshots" },
                "max_frames": { "type": "integer", "default": 8 },
                "require_screendump": { "type": "boolean", "default": true },
                "serial_log": { "type": "string", "default": "out/logs/serial.log" },
                "serial_fifo_dir": { "type": "string", "default": "out/logs" },
                "require_logs": { "type": "boolean", "default": true },
                "max_log_samples": { "type": "integer", "default": 6 },
                "error_patterns": { "type": "array", "items": { "type": "string" } },
                "ring_dma_patterns": { "type": "array", "items": { "type": "string" } },
                "input_patterns": { "type": "array", "items": { "type": "string" } },
                "dirty_patterns": { "type": "array", "items": { "type": "string" } },
                "fail_on_log_errors": { "type": "boolean", "default": false },
                "fail_on_ring_dma": { "type": "boolean", "default": false },
                "fail_on_present_fail": { "type": "boolean", "default": false }
            }
        }
    })
}

fn tool_schema_intent_compile() -> Value {
    json!({
        "name": TOOL_INTENT_COMPILE,
        "description": "Compile a conversational request into IntentSpec v1.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": { "type": "string" },
                "constraints": { "type": "array", "items": { "type": "string" } },
                "mode": { "type": "string", "default": "observe_propose" },
                "audience": { "type": "string", "default": "kagiroi-dev" }
            },
            "required": ["prompt"]
        }
    })
}

fn tool_schema_capability_diff() -> Value {
    json!({
        "name": TOOL_CAPABILITY_DIFF,
        "description": "Diff requested capabilities against bridge/runtime capability catalog.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "intent_spec": { "type": "object" },
                "required_capabilities": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_skill_validate() -> Value {
    json!({
        "name": TOOL_SKILL_VALIDATE,
        "description": "Validate SkillPlan shape and safety constraints.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "skill_plan": { "type": "object" },
                "mode": { "type": "string", "default": "observe_propose" }
            },
            "required": ["skill_plan"]
        }
    })
}

fn tool_schema_execplan_append() -> Value {
    json!({
        "name": TOOL_EXECPLAN_APPEND,
        "description": "Append an approved record to ExecPlan (mandatory governance trace).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "execplan_path": { "type": "string" },
                "allow_create": { "type": "boolean", "default": false },
                "approval_id": { "type": "string" },
                "decision": { "type": "string", "default": "approved" },
                "intent_id": { "type": "string" },
                "title": { "type": "string" },
                "summary": { "type": "string" },
                "author": { "type": "string", "default": "mcp-autonomy" },
                "changes": { "type": "array", "items": { "type": "string" } },
                "verification": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["approval_id", "title", "summary"]
        }
    })
}

fn tool_schema_execplan_audit() -> Value {
    json!({
        "name": TOOL_EXECPLAN_AUDIT,
        "description": "Audit ExecPlan approval records and detect missing IDs.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "execplan_path": { "type": "string" },
                "approval_ids": { "type": "array", "items": { "type": "string" } },
                "strict": { "type": "boolean", "default": false }
            }
        }
    })
}

fn tool_schema_improve_job_create() -> Value {
    json!({
        "name": TOOL_IMPROVE_JOB_CREATE,
        "description": "Proxy `improvementd admin enqueue ...` and return structured output/error.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "enqueue_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_improve_job_get() -> Value {
    json!({
        "name": TOOL_IMPROVE_JOB_GET,
        "description": "Proxy `improvementd admin status --job-id ...` and return structured output/error.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "status_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

fn tool_schema_improve_job_list() -> Value {
    json!({
        "name": TOOL_IMPROVE_JOB_LIST,
        "description": "Proxy `improvementd admin list ...` and return structured output/error.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "state": { "type": "string" },
                "limit": { "type": "integer", "default": 20 },
                "list_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_improve_job_advance() -> Value {
    json!({
        "name": TOOL_IMPROVE_JOB_ADVANCE,
        "description": "Proxy `improvementd admin advance --job-id ... --to-state ...`. The recorded actor is always `mcp-agent`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "to_state": { "type": "string" },
                "note": { "type": "string", "default": "" },
                "advance_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "to_state"]
        }
    })
}

fn tool_schema_improve_policy_preview() -> Value {
    json!({
        "name": TOOL_IMPROVE_POLICY_PREVIEW,
        "description": "Proxy `improvementd admin policy preview --job-id ... --worktree ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "worktree": { "type": "string" },
                "paths": { "type": "array", "items": { "type": "string" } },
                "preview_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "worktree"]
        }
    })
}

fn tool_schema_eval_report_get() -> Value {
    json!({
        "name": TOOL_EVAL_REPORT_GET,
        "description": "Proxy `improvementd admin eval report get --job-id ...` or `--run-id ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "run_id": { "type": "string" },
                "eval_report_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_gate_check() -> Value {
    json!({
        "name": TOOL_GATE_CHECK,
        "description": "Proxy `improvementd admin policy preview --job-id ... --worktree ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "worktree": { "type": "string" },
                "paths": { "type": "array", "items": { "type": "string" } },
                "enforce_eval": { "type": "boolean", "default": false },
                "eval_record": { "type": "string" },
                "gate_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "worktree"]
        }
    })
}

fn tool_schema_gate_report_get() -> Value {
    json!({
        "name": TOOL_GATE_REPORT_GET,
        "description": "Proxy `improvementd admin gate report get-latest --job-id ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "gate_report_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

fn tool_schema_gate_explain() -> Value {
    json!({
        "name": TOOL_GATE_EXPLAIN,
        "description": "Proxy `improvementd admin gate explain --job-id ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "gate_explain_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

fn tool_schema_approval_record() -> Value {
    json!({
        "name": TOOL_APPROVAL_RECORD,
        "description": "Proxy `improvementd admin approval record ...`. The recorded actor is always `mcp-agent`, which does not count as a human review.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "decision": { "type": "string", "enum": ["approved", "rejected"] },
                "note": { "type": "string", "default": "" },
                "gate_report": { "type": "string" },
                "approval_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "decision"]
        }
    })
}

fn tool_schema_approval_verify() -> Value {
    json!({
        "name": TOOL_APPROVAL_VERIFY,
        "description": "Proxy `improvementd admin approval verify --approval ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "approval": { "type": "string" },
                "approval_verify_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["approval"]
        }
    })
}

fn tool_schema_release_canary() -> Value {
    json!({
        "name": TOOL_RELEASE_CANARY,
        "description": "Proxy `improvementd admin release canary-start ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "candidate_manifest": { "type": "string" },
                "ring": { "type": "string", "default": "canary-a" },
                "gate_report": { "type": "string" },
                "approval": { "type": "string" },
                "release_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "candidate_manifest"]
        }
    })
}

fn tool_schema_release_canary_assess() -> Value {
    json!({
        "name": TOOL_RELEASE_CANARY_ASSESS,
        "description": "Proxy `improvementd admin release canary-assess ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "release_id": { "type": "string" },
                "canary_report": { "type": "string" },
                "assessment_report": { "type": "string" },
                "canary_health_report": { "type": "string" },
                "canary_assess_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["release_id"]
        }
    })
}

fn tool_schema_release_canary_complete() -> Value {
    json!({
        "name": TOOL_RELEASE_CANARY_COMPLETE,
        "description": "Proxy `improvementd admin release canary-complete --release-id ... --result ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "release_id": { "type": "string" },
                "result": { "type": "string" },
                "note": { "type": "string" },
                "canary_complete_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["release_id", "result"]
        }
    })
}

fn tool_schema_release_status() -> Value {
    json!({
        "name": TOOL_RELEASE_STATUS,
        "description": "Proxy `improvementd admin release status get --release-id ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "release_id": { "type": "string" },
                "job_id": { "type": "string" },
                "release_status_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_release_promote() -> Value {
    json!({
        "name": TOOL_RELEASE_PROMOTE,
        "description": "Proxy `improvementd admin release auto-promote ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "candidate_manifest": { "type": "string" },
                "gate_report": { "type": "string" },
                "eval_report": { "type": "string" },
                "ring": { "type": "string", "default": "auto-promote" },
                "promotion_min_score": { "type": "integer" },
                "note": { "type": "string" },
                "promote_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "candidate_manifest"]
        }
    })
}

fn tool_schema_release_rollback() -> Value {
    json!({
        "name": TOOL_RELEASE_ROLLBACK,
        "description": "Proxy `improvementd admin rollback execute ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "release_id": { "type": "string" },
                "reason": { "type": "string" },
                "target_baseline": { "type": "string", "default": "HEAD" },
                "rollback_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id", "reason"]
        }
    })
}

fn tool_schema_decision_score() -> Value {
    json!({
        "name": TOOL_DECISION_SCORE,
        "description": "Proxy `improvementd admin decision score ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "baseline_manifest": { "type": "string" },
                "candidate_manifest": { "type": "string" },
                "eval_report": { "type": "string" },
                "gate_report": { "type": "string" },
                "approval": { "type": "string" },
                "decision_score_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

fn tool_schema_decision_memory_search() -> Value {
    json!({
        "name": TOOL_DECISION_MEMORY_SEARCH,
        "description": "Proxy `improvementd admin decision memory search ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": { "type": "string" },
                "limit": { "type": "integer", "default": 20 },
                "decision_memory_search_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["query"]
        }
    })
}

fn tool_schema_search_candidates() -> Value {
    json!({
        "name": TOOL_SEARCH_CANDIDATES,
        "description": "Proxy `improvementd admin search candidates ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "budget": { "type": "integer" },
                "top_k": { "type": "integer" },
                "search_candidates_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

fn tool_schema_audit_kpi_dashboard() -> Value {
    json!({
        "name": TOOL_AUDIT_KPI_DASHBOARD,
        "description": "Proxy `improvementd admin audit kpi dashboard ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "window_days": { "type": "integer" },
                "out": { "type": "string" },
                "kpi_dashboard_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_audit_horizon_report() -> Value {
    json!({
        "name": TOOL_AUDIT_HORIZON_REPORT,
        "description": "Proxy `improvementd admin audit horizon report ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "horizon_days": { "type": "integer" },
                "out": { "type": "string" },
                "horizon_report_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_audit_boundary_redteam() -> Value {
    json!({
        "name": TOOL_AUDIT_BOUNDARY_REDTEAM,
        "description": "Proxy `improvementd admin audit boundary redteam ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "seed": { "type": "integer" },
                "out": { "type": "string" },
                "boundary_redteam_args": { "type": "array", "items": { "type": "string" } }
            }
        }
    })
}

fn tool_schema_audit_go_no_go() -> Value {
    json!({
        "name": TOOL_AUDIT_GO_NO_GO,
        "description": "Proxy `improvementd admin audit go-no-go ...`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "job_id": { "type": "string" },
                "kpi_report": { "type": "string" },
                "horizon_report": { "type": "string" },
                "redteam_report": { "type": "string" },
                "go_no_go_args": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["job_id"]
        }
    })
}

#[derive(Clone, Copy)]
struct ToolRegistration {
    name: &'static str,
    schema: fn() -> Value,
    handler: fn(&Value) -> Result<Value>,
}

const TOOL_REGISTRATIONS: &[ToolRegistration] = &[
    ToolRegistration {
        name: TOOL_IMPROVE_JOB_CREATE,
        schema: tool_schema_improve_job_create,
        handler: handle_improve_job_create_call,
    },
    ToolRegistration {
        name: TOOL_IMPROVE_JOB_GET,
        schema: tool_schema_improve_job_get,
        handler: handle_improve_job_get_call,
    },
    ToolRegistration {
        name: TOOL_IMPROVE_JOB_LIST,
        schema: tool_schema_improve_job_list,
        handler: handle_improve_job_list_call,
    },
    ToolRegistration {
        name: TOOL_IMPROVE_JOB_ADVANCE,
        schema: tool_schema_improve_job_advance,
        handler: handle_improve_job_advance_call,
    },
    ToolRegistration {
        name: TOOL_IMPROVE_POLICY_PREVIEW,
        schema: tool_schema_improve_policy_preview,
        handler: handle_improve_policy_preview_call,
    },
    ToolRegistration {
        name: TOOL_EVAL_REPORT_GET,
        schema: tool_schema_eval_report_get,
        handler: handle_eval_report_get_call,
    },
    ToolRegistration {
        name: TOOL_GATE_CHECK,
        schema: tool_schema_gate_check,
        handler: handle_gate_check_call,
    },
    ToolRegistration {
        name: TOOL_GATE_REPORT_GET,
        schema: tool_schema_gate_report_get,
        handler: handle_gate_report_get_call,
    },
    ToolRegistration {
        name: TOOL_GATE_EXPLAIN,
        schema: tool_schema_gate_explain,
        handler: handle_gate_explain_call,
    },
    ToolRegistration {
        name: TOOL_APPROVAL_RECORD,
        schema: tool_schema_approval_record,
        handler: handle_approval_record_call,
    },
    ToolRegistration {
        name: TOOL_APPROVAL_VERIFY,
        schema: tool_schema_approval_verify,
        handler: handle_approval_verify_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_CANARY,
        schema: tool_schema_release_canary,
        handler: handle_release_canary_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_CANARY_ASSESS,
        schema: tool_schema_release_canary_assess,
        handler: handle_release_canary_assess_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_CANARY_COMPLETE,
        schema: tool_schema_release_canary_complete,
        handler: handle_release_canary_complete_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_STATUS,
        schema: tool_schema_release_status,
        handler: handle_release_status_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_PROMOTE,
        schema: tool_schema_release_promote,
        handler: handle_release_promote_call,
    },
    ToolRegistration {
        name: TOOL_RELEASE_ROLLBACK,
        schema: tool_schema_release_rollback,
        handler: handle_release_rollback_call,
    },
    ToolRegistration {
        name: TOOL_DECISION_SCORE,
        schema: tool_schema_decision_score,
        handler: handle_decision_score_call,
    },
    ToolRegistration {
        name: TOOL_DECISION_MEMORY_SEARCH,
        schema: tool_schema_decision_memory_search,
        handler: handle_decision_memory_search_call,
    },
    ToolRegistration {
        name: TOOL_SEARCH_CANDIDATES,
        schema: tool_schema_search_candidates,
        handler: handle_search_candidates_call,
    },
    ToolRegistration {
        name: TOOL_AUDIT_KPI_DASHBOARD,
        schema: tool_schema_audit_kpi_dashboard,
        handler: handle_audit_kpi_dashboard_call,
    },
    ToolRegistration {
        name: TOOL_AUDIT_HORIZON_REPORT,
        schema: tool_schema_audit_horizon_report,
        handler: handle_audit_horizon_report_call,
    },
    ToolRegistration {
        name: TOOL_AUDIT_BOUNDARY_REDTEAM,
        schema: tool_schema_audit_boundary_redteam,
        handler: handle_audit_boundary_redteam_call,
    },
    ToolRegistration {
        name: TOOL_AUDIT_GO_NO_GO,
        schema: tool_schema_audit_go_no_go,
        handler: handle_audit_go_no_go_call,
    },
    ToolRegistration {
        name: TOOL_EVIDENCE,
        schema: tool_schema_evidence,
        handler: handle_evidence_call,
    },
    ToolRegistration {
        name: TOOL_INTENT_COMPILE,
        schema: tool_schema_intent_compile,
        handler: handle_intent_compile_call,
    },
    ToolRegistration {
        name: TOOL_CAPABILITY_DIFF,
        schema: tool_schema_capability_diff,
        handler: handle_capability_diff_call,
    },
    ToolRegistration {
        name: TOOL_SKILL_VALIDATE,
        schema: tool_schema_skill_validate,
        handler: handle_skill_validate_call,
    },
    ToolRegistration {
        name: TOOL_EXECPLAN_APPEND,
        schema: tool_schema_execplan_append,
        handler: handle_execplan_append_call,
    },
    ToolRegistration {
        name: TOOL_EXECPLAN_AUDIT,
        schema: tool_schema_execplan_audit,
        handler: handle_execplan_audit_call,
    },
];

fn build_tool_schemas() -> Vec<Value> {
    TOOL_REGISTRATIONS
        .iter()
        .map(|registration| (registration.schema)())
        .collect()
}

fn handle_tools_call(params: &Value) -> Result<Value> {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    match TOOL_REGISTRATIONS
        .iter()
        .find(|registration| registration.name == name)
    {
        Some(registration) => (registration.handler)(&args),
        None => Ok(json!({
            "content": [{"type": "text", "text": format!("unknown tool: {}", name)}],
            "isError": true
        })),
    }
}

fn handle_improve_job_create_call(args: &Value) -> Result<Value> {
    let mut command_args = vec!["admin".to_string(), "enqueue".to_string()];
    if let Some(extra) = get_string_list(args, "enqueue_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_IMPROVE_JOB_CREATE, command_args)
}

fn handle_improve_job_get_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_IMPROVE_JOB_GET,
                "error": {
                    "kind": "invalid_arguments",
                    "message": "job_id required"
                }
            }),
            true,
        );
    };
    let job_id = sanitize_line(raw_job_id, 128)?;
    let mut command_args = vec![
        "admin".to_string(),
        "status".to_string(),
        "--job-id".to_string(),
        job_id,
    ];
    if let Some(extra) = get_string_list(args, "status_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_IMPROVE_JOB_GET, command_args)
}

fn handle_improve_job_list_call(args: &Value) -> Result<Value> {
    let mut command_args = vec!["admin".to_string(), "list".to_string()];
    if let Some(state) = args.get("state").and_then(|v| v.as_str()) {
        command_args.push("--state".to_string());
        command_args.push(sanitize_line(state, 64)?);
    }
    if let Some(limit) = args.get("limit").and_then(|v| v.as_u64()) {
        command_args.push("--limit".to_string());
        command_args.push(limit.max(1).to_string());
    }
    if let Some(extra) = get_string_list(args, "list_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_IMPROVE_JOB_LIST, command_args)
}

/// The answer to a call that tries to name the actor itself, directly or in
/// the arguments handed on to improvementd.
fn actor_refusal(tool: &str, args: &Value, extra_key: &str) -> Option<Result<Value>> {
    let in_extra = get_string_list(args, extra_key)
        .is_some_and(|extra| extra.iter().any(|arg| arg.starts_with("--actor")));
    (in_extra || args.get("actor").is_some()).then(|| {
        tool_json_response(
            json!({
                "ok": false,
                "tool": tool,
                "error": {
                    "kind": "invalid_arguments",
                    "message": format!("actor cannot be chosen, it is always {AI_ACTOR}")
                }
            }),
            true,
        )
    })
}

fn handle_improve_job_advance_call(args: &Value) -> Result<Value> {
    if let Some(refusal) = actor_refusal(TOOL_IMPROVE_JOB_ADVANCE, args, "advance_args") {
        return refusal;
    }
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_IMPROVE_JOB_ADVANCE,
                "error": {
                    "kind": "invalid_arguments",
                    "message": "job_id required"
                }
            }),
            true,
        );
    };
    let Some(raw_to_state) = args.get("to_state").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_IMPROVE_JOB_ADVANCE,
                "error": {
                    "kind": "invalid_arguments",
                    "message": "to_state required"
                }
            }),
            true,
        );
    };
    let job_id = sanitize_line(raw_job_id, 128)?;
    let to_state = sanitize_line(raw_to_state, 64)?;
    let note = args
        .get("note")
        .and_then(|v| v.as_str())
        .map(|v| sanitize_line(v, 1024))
        .transpose()?
        .unwrap_or_default();
    let mut command_args = vec![
        "admin".to_string(),
        "advance".to_string(),
        "--job-id".to_string(),
        job_id,
        "--to-state".to_string(),
        to_state,
        "--actor".to_string(),
        AI_ACTOR.to_string(),
        "--note".to_string(),
        note,
    ];
    if let Some(extra) = get_string_list(args, "advance_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_IMPROVE_JOB_ADVANCE, command_args)
}

fn handle_improve_policy_preview_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_IMPROVE_POLICY_PREVIEW,
                "error": {
                    "kind": "invalid_arguments",
                    "message": "job_id required"
                }
            }),
            true,
        );
    };
    let Some(raw_worktree) = args.get("worktree").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_IMPROVE_POLICY_PREVIEW,
                "error": {
                    "kind": "invalid_arguments",
                    "message": "worktree required"
                }
            }),
            true,
        );
    };
    let job_id = sanitize_line(raw_job_id, 128)?;
    let worktree = sanitize_line(raw_worktree, 1024)?;
    let mut command_args = vec![
        "admin".to_string(),
        "policy".to_string(),
        "preview".to_string(),
        "--job-id".to_string(),
        job_id,
        "--worktree".to_string(),
        worktree,
    ];
    if let Some(paths) = args.get("paths").and_then(|v| v.as_array()) {
        for item in paths {
            let Some(path) = item.as_str() else {
                continue;
            };
            command_args.push("--path".to_string());
            command_args.push(sanitize_line(path, 512)?);
        }
    }
    if let Some(extra) = get_string_list(args, "preview_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_IMPROVE_POLICY_PREVIEW, command_args)
}

fn handle_eval_report_get_call(args: &Value) -> Result<Value> {
    let job_id = args
        .get("job_id")
        .and_then(|v| v.as_str())
        .map(|v| sanitize_line(v, 128))
        .transpose()?;
    let run_id = args
        .get("run_id")
        .and_then(|v| v.as_str())
        .map(|v| sanitize_line(v, 128))
        .transpose()?;
    if job_id.is_none() && run_id.is_none() {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_EVAL_REPORT_GET,
                "error": { "kind": "invalid_arguments", "message": "job_id or run_id required" }
            }),
            true,
        );
    }
    let mut command_args = vec![
        "admin".to_string(),
        "eval".to_string(),
        "report".to_string(),
        "get".to_string(),
    ];
    if let Some(job_id) = job_id {
        command_args.push("--job-id".to_string());
        command_args.push(job_id);
    }
    if let Some(run_id) = run_id {
        command_args.push("--run-id".to_string());
        command_args.push(run_id);
    }
    if let Some(extra) = get_string_list(args, "eval_report_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_EVAL_REPORT_GET, command_args)
}

fn handle_gate_check_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_GATE_CHECK,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let Some(raw_worktree) = args.get("worktree").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_GATE_CHECK,
                "error": { "kind": "invalid_arguments", "message": "worktree required" }
            }),
            true,
        );
    };
    let mut command_args = vec![
        "admin".to_string(),
        "policy".to_string(),
        "preview".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
        "--worktree".to_string(),
        sanitize_line(raw_worktree, 1024)?,
    ];
    if let Some(paths) = args.get("paths").and_then(|v| v.as_array()) {
        for item in paths {
            let Some(path) = item.as_str() else {
                continue;
            };
            command_args.push("--path".to_string());
            command_args.push(sanitize_line(path, 512)?);
        }
    }
    if args
        .get("enforce_eval")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        command_args.push("--enforce-eval".to_string());
    }
    if let Some(eval_record) = args.get("eval_record").and_then(|v| v.as_str()) {
        command_args.push("--eval-record".to_string());
        command_args.push(sanitize_line(eval_record, 1024)?);
    }
    if let Some(extra) = get_string_list(args, "gate_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_GATE_CHECK, command_args)
}

fn handle_gate_report_get_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_GATE_REPORT_GET,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let mut command_args = vec![
        "admin".to_string(),
        "gate".to_string(),
        "report".to_string(),
        "get-latest".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
    ];
    if let Some(extra) = get_string_list(args, "gate_report_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_GATE_REPORT_GET, command_args)
}

fn handle_gate_explain_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_GATE_EXPLAIN,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let mut command_args = vec![
        "admin".to_string(),
        "gate".to_string(),
        "explain".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
    ];
    if let Some(extra) = get_string_list(args, "gate_explain_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_GATE_EXPLAIN, command_args)
}

fn handle_approval_record_call(args: &Value) -> Result<Value> {
    if let Some(refusal) = actor_refusal(TOOL_APPROVAL_RECORD, args, "approval_args") {
        return refusal;
    }
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_APPROVAL_RECORD,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let Some(raw_decision) = args.get("decision").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_APPROVAL_RECORD,
                "error": { "kind": "invalid_arguments", "message": "decision required" }
            }),
            true,
        );
    };
    let note = args.get("note").and_then(|v| v.as_str()).unwrap_or("");
    let note = if note.trim().is_empty() {
        "".to_string()
    } else {
        sanitize_line(note, 1024)?
    };
    let mut command_args = vec![
        "admin".to_string(),
        "approval".to_string(),
        "record".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
        "--decision".to_string(),
        sanitize_line(raw_decision, 24)?,
        "--actor".to_string(),
        AI_ACTOR.to_string(),
        "--note".to_string(),
        note,
    ];
    if let Some(gate_report) = args.get("gate_report").and_then(|v| v.as_str()) {
        command_args.push("--gate-report".to_string());
        command_args.push(sanitize_line(gate_report, 1024)?);
    }
    if let Some(extra) = get_string_list(args, "approval_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_APPROVAL_RECORD, command_args)
}

fn handle_approval_verify_call(args: &Value) -> Result<Value> {
    let Some(raw_approval) = args.get("approval").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_APPROVAL_VERIFY,
                "error": { "kind": "invalid_arguments", "message": "approval required" }
            }),
            true,
        );
    };
    let mut command_args = vec![
        "admin".to_string(),
        "approval".to_string(),
        "verify".to_string(),
        "--approval".to_string(),
        sanitize_line(raw_approval, 1024)?,
    ];
    if let Some(extra) = get_string_list(args, "approval_verify_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_APPROVAL_VERIFY, command_args)
}

fn handle_release_canary_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_CANARY,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let Some(raw_manifest) = args.get("candidate_manifest").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_CANARY,
                "error": { "kind": "invalid_arguments", "message": "candidate_manifest required" }
            }),
            true,
        );
    };
    let ring = args
        .get("ring")
        .and_then(|v| v.as_str())
        .unwrap_or("canary-a");
    let command_args = build_release_canary_command_args(args, raw_job_id, raw_manifest, ring)?;
    invoke_improvementd_proxy(TOOL_RELEASE_CANARY, command_args)
}

fn build_release_canary_command_args(
    args: &Value,
    raw_job_id: &str,
    raw_manifest: &str,
    ring: &str,
) -> Result<Vec<String>> {
    let mut command_args = vec![
        "admin".to_string(),
        "release".to_string(),
        "canary-start".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
        "--candidate-manifest".to_string(),
        sanitize_line(raw_manifest, 1024)?,
        "--ring".to_string(),
        sanitize_line(ring, 64)?,
    ];
    if let Some(gate_report) = args.get("gate_report").and_then(|v| v.as_str()) {
        command_args.push("--gate-report".to_string());
        command_args.push(sanitize_line(gate_report, 1024)?);
    }
    if let Some(approval) = args.get("approval").and_then(|v| v.as_str()) {
        command_args.push("--approval".to_string());
        command_args.push(sanitize_line(approval, 1024)?);
    }
    if let Some(extra) = get_string_list(args, "release_args") {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_release_canary_assess_call(args: &Value) -> Result<Value> {
    let command_args = match build_release_canary_assess_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_RELEASE_CANARY_ASSESS,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_RELEASE_CANARY_ASSESS, command_args)
}

fn build_release_canary_assess_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_release_id) = args.get("release_id").and_then(|v| v.as_str()) else {
        return Err(anyhow!("release_id required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "release".to_string(),
        "canary-assess".to_string(),
        "--release-id".to_string(),
        sanitize_line(raw_release_id, 128)?,
    ];
    let canary_report = args.get("canary_report").and_then(|v| v.as_str());
    let assessment_report = args.get("assessment_report").and_then(|v| v.as_str());
    let legacy_canary_health_report = args.get("canary_health_report").and_then(|v| v.as_str());
    if let Some(health_report) = canary_report
        .or(assessment_report)
        .or(legacy_canary_health_report)
    {
        command_args.push("--health-report".to_string());
        command_args.push(sanitize_line(health_report, 1024)?);
    }
    if let Some(extra) = get_string_list(args, "canary_assess_args") {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_release_canary_complete_call(args: &Value) -> Result<Value> {
    let Some(raw_release_id) = args.get("release_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_CANARY_COMPLETE,
                "error": { "kind": "invalid_arguments", "message": "release_id required" }
            }),
            true,
        );
    };
    let Some(raw_result) = args.get("result").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_CANARY_COMPLETE,
                "error": { "kind": "invalid_arguments", "message": "result required" }
            }),
            true,
        );
    };
    let mut command_args = vec![
        "admin".to_string(),
        "release".to_string(),
        "canary-complete".to_string(),
        "--release-id".to_string(),
        sanitize_line(raw_release_id, 128)?,
        "--result".to_string(),
        sanitize_line(raw_result, 64)?,
    ];
    if let Some(note) = args.get("note").and_then(|v| v.as_str()) {
        if !note.trim().is_empty() {
            command_args.push("--note".to_string());
            command_args.push(sanitize_line(note, 1024)?);
        }
    }
    if let Some(extra) = get_string_list(args, "canary_complete_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_RELEASE_CANARY_COMPLETE, command_args)
}

fn handle_release_status_call(args: &Value) -> Result<Value> {
    let release_id = args
        .get("release_id")
        .and_then(|v| v.as_str())
        .map(|v| sanitize_line(v, 128))
        .transpose()?;
    let job_id = args
        .get("job_id")
        .and_then(|v| v.as_str())
        .map(|v| sanitize_line(v, 128))
        .transpose()?;
    if release_id.is_none() && job_id.is_none() {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_STATUS,
                "error": { "kind": "invalid_arguments", "message": "release_id or job_id required" }
            }),
            true,
        );
    }
    let mut command_args = vec![
        "admin".to_string(),
        "release".to_string(),
        "status".to_string(),
        "get".to_string(),
    ];
    if let Some(release_id) = release_id {
        command_args.push("--release-id".to_string());
        command_args.push(release_id);
    }
    if let Some(job_id) = job_id {
        command_args.push("--job-id".to_string());
        command_args.push(job_id);
    }
    if let Some(extra) = get_string_list(args, "release_status_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_RELEASE_STATUS, command_args)
}

fn handle_release_promote_call(args: &Value) -> Result<Value> {
    let command_args = match build_release_promote_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_RELEASE_PROMOTE,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_RELEASE_PROMOTE, command_args)
}

fn build_release_promote_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return Err(anyhow!("job_id required"));
    };
    let Some(raw_manifest) = args.get("candidate_manifest").and_then(|v| v.as_str()) else {
        return Err(anyhow!("candidate_manifest required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "release".to_string(),
        "auto-promote".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
        "--candidate-manifest".to_string(),
        sanitize_line(raw_manifest, 1024)?,
    ];
    if let Some(gate_report) = args.get("gate_report").and_then(|v| v.as_str()) {
        command_args.push("--gate-report".to_string());
        command_args.push(sanitize_line(gate_report, 1024)?);
    }
    if let Some(eval_report) = args.get("eval_report").and_then(|v| v.as_str()) {
        command_args.push("--eval-report".to_string());
        command_args.push(sanitize_line(eval_report, 1024)?);
    }
    if let Some(ring) = args.get("ring").and_then(|v| v.as_str()) {
        command_args.push("--ring".to_string());
        command_args.push(sanitize_line(ring, 64)?);
    }
    if let Some(raw_promotion_min_score) = args.get("promotion_min_score") {
        let Some(promotion_min_score) = raw_promotion_min_score.as_i64() else {
            return Err(anyhow!("promotion_min_score must be integer"));
        };
        command_args.push("--promotion-min-score".to_string());
        command_args.push(promotion_min_score.to_string());
    }
    if let Some(note) = args.get("note").and_then(|v| v.as_str()) {
        if !note.trim().is_empty() {
            command_args.push("--note".to_string());
            command_args.push(sanitize_line(note, 1024)?);
        }
    }
    if let Some(extra) = get_string_list(args, "promote_args") {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_release_rollback_call(args: &Value) -> Result<Value> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_ROLLBACK,
                "error": { "kind": "invalid_arguments", "message": "job_id required" }
            }),
            true,
        );
    };
    let Some(raw_reason) = args.get("reason").and_then(|v| v.as_str()) else {
        return tool_json_response(
            json!({
                "ok": false,
                "tool": TOOL_RELEASE_ROLLBACK,
                "error": { "kind": "invalid_arguments", "message": "reason required" }
            }),
            true,
        );
    };
    let target_baseline = args
        .get("target_baseline")
        .and_then(|v| v.as_str())
        .unwrap_or("HEAD");
    let mut command_args = vec![
        "admin".to_string(),
        "rollback".to_string(),
        "execute".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
        "--reason".to_string(),
        sanitize_line(raw_reason, 1024)?,
        "--target-baseline".to_string(),
        sanitize_line(target_baseline, 128)?,
    ];
    if let Some(release_id) = args.get("release_id").and_then(|v| v.as_str()) {
        command_args.push("--release-id".to_string());
        command_args.push(sanitize_line(release_id, 128)?);
    }
    if let Some(extra) = get_string_list(args, "rollback_args") {
        command_args.extend(extra);
    }
    invoke_improvementd_proxy(TOOL_RELEASE_ROLLBACK, command_args)
}

fn handle_decision_score_call(args: &Value) -> Result<Value> {
    let command_args = match build_decision_score_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_DECISION_SCORE,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_DECISION_SCORE, command_args)
}

fn build_decision_score_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return Err(anyhow!("job_id required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "decision".to_string(),
        "score".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
    ];
    if let Some(raw_baseline_manifest) = args.get("baseline_manifest").and_then(|v| v.as_str()) {
        command_args.push("--baseline-manifest".to_string());
        command_args.push(sanitize_line(raw_baseline_manifest, 1024)?);
    }
    if let Some(raw_candidate_manifest) = args.get("candidate_manifest").and_then(|v| v.as_str()) {
        command_args.push("--candidate-manifest".to_string());
        command_args.push(sanitize_line(raw_candidate_manifest, 1024)?);
    }
    if let Some(raw_eval_report) = args.get("eval_report").and_then(|v| v.as_str()) {
        command_args.push("--eval-report".to_string());
        command_args.push(sanitize_line(raw_eval_report, 1024)?);
    }
    if let Some(raw_gate_report) = args.get("gate_report").and_then(|v| v.as_str()) {
        command_args.push("--gate-report".to_string());
        command_args.push(sanitize_line(raw_gate_report, 1024)?);
    }
    if let Some(raw_approval) = args.get("approval").and_then(|v| v.as_str()) {
        command_args.push("--approval".to_string());
        command_args.push(sanitize_line(raw_approval, 1024)?);
    }
    if let Some(extra) = collect_passthrough_args(args, "decision_score_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_decision_memory_search_call(args: &Value) -> Result<Value> {
    let command_args = match build_decision_memory_search_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_DECISION_MEMORY_SEARCH,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_DECISION_MEMORY_SEARCH, command_args)
}

fn build_decision_memory_search_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_query) = args.get("query").and_then(|v| v.as_str()) else {
        return Err(anyhow!("query required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "decision".to_string(),
        "memory".to_string(),
        "search".to_string(),
        "--query".to_string(),
        sanitize_line(raw_query, 512)?,
    ];
    if let Some(raw_limit) = args.get("limit") {
        let Some(limit) = raw_limit.as_u64() else {
            return Err(anyhow!("limit must be integer"));
        };
        command_args.push("--limit".to_string());
        command_args.push(limit.max(1).to_string());
    }
    if let Some(extra) = collect_passthrough_args(args, "decision_memory_search_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_search_candidates_call(args: &Value) -> Result<Value> {
    let command_args = match build_search_candidates_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_SEARCH_CANDIDATES,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_SEARCH_CANDIDATES, command_args)
}

fn build_search_candidates_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return Err(anyhow!("job_id required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "search".to_string(),
        "candidates".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
    ];
    if let Some(raw_budget) = args.get("budget") {
        let Some(budget) = raw_budget.as_u64() else {
            return Err(anyhow!("budget must be integer"));
        };
        command_args.push("--budget".to_string());
        command_args.push(budget.max(1).to_string());
    }
    if let Some(raw_top_k) = args.get("top_k") {
        let Some(top_k) = raw_top_k.as_u64() else {
            return Err(anyhow!("top_k must be integer"));
        };
        command_args.push("--top-k".to_string());
        command_args.push(top_k.max(1).to_string());
    }
    if let Some(extra) = collect_passthrough_args(args, "search_candidates_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_audit_kpi_dashboard_call(args: &Value) -> Result<Value> {
    let command_args = match build_audit_kpi_dashboard_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_AUDIT_KPI_DASHBOARD,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_AUDIT_KPI_DASHBOARD, command_args)
}

fn build_audit_kpi_dashboard_command_args(args: &Value) -> Result<Vec<String>> {
    let mut command_args = vec![
        "admin".to_string(),
        "audit".to_string(),
        "kpi".to_string(),
        "dashboard".to_string(),
    ];
    if let Some(raw_window_days) = args.get("window_days") {
        let Some(window_days) = raw_window_days.as_u64() else {
            return Err(anyhow!("window_days must be integer"));
        };
        command_args.push("--window-days".to_string());
        command_args.push(window_days.max(1).to_string());
    }
    if let Some(raw_out) = args.get("out").and_then(|v| v.as_str()) {
        command_args.push("--out".to_string());
        command_args.push(sanitize_line(raw_out, 1024)?);
    }
    if let Some(extra) = collect_passthrough_args(args, "kpi_dashboard_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_audit_horizon_report_call(args: &Value) -> Result<Value> {
    let command_args = match build_audit_horizon_report_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_AUDIT_HORIZON_REPORT,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_AUDIT_HORIZON_REPORT, command_args)
}

fn build_audit_horizon_report_command_args(args: &Value) -> Result<Vec<String>> {
    let mut command_args = vec![
        "admin".to_string(),
        "audit".to_string(),
        "horizon".to_string(),
        "report".to_string(),
    ];
    if let Some(raw_horizon_days) = args.get("horizon_days") {
        let Some(horizon_days) = raw_horizon_days.as_u64() else {
            return Err(anyhow!("horizon_days must be integer"));
        };
        command_args.push("--horizon-days".to_string());
        command_args.push(horizon_days.max(1).to_string());
    }
    if let Some(raw_out) = args.get("out").and_then(|v| v.as_str()) {
        command_args.push("--out".to_string());
        command_args.push(sanitize_line(raw_out, 1024)?);
    }
    if let Some(extra) = collect_passthrough_args(args, "horizon_report_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_audit_boundary_redteam_call(args: &Value) -> Result<Value> {
    let command_args = match build_audit_boundary_redteam_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_AUDIT_BOUNDARY_REDTEAM,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_AUDIT_BOUNDARY_REDTEAM, command_args)
}

fn build_audit_boundary_redteam_command_args(args: &Value) -> Result<Vec<String>> {
    let mut command_args = vec![
        "admin".to_string(),
        "audit".to_string(),
        "boundary".to_string(),
        "redteam".to_string(),
    ];
    if let Some(raw_seed) = args.get("seed") {
        let Some(seed) = raw_seed.as_i64() else {
            return Err(anyhow!("seed must be integer"));
        };
        command_args.push("--seed".to_string());
        command_args.push(seed.to_string());
    }
    if let Some(raw_out) = args.get("out").and_then(|v| v.as_str()) {
        command_args.push("--out".to_string());
        command_args.push(sanitize_line(raw_out, 1024)?);
    }
    if let Some(extra) = collect_passthrough_args(args, "boundary_redteam_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn handle_audit_go_no_go_call(args: &Value) -> Result<Value> {
    let command_args = match build_audit_go_no_go_command_args(args) {
        Ok(command_args) => command_args,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": TOOL_AUDIT_GO_NO_GO,
                    "error": { "kind": "invalid_arguments", "message": err.to_string() }
                }),
                true,
            );
        }
    };
    invoke_improvementd_proxy(TOOL_AUDIT_GO_NO_GO, command_args)
}

fn build_audit_go_no_go_command_args(args: &Value) -> Result<Vec<String>> {
    let Some(raw_job_id) = args.get("job_id").and_then(|v| v.as_str()) else {
        return Err(anyhow!("job_id required"));
    };
    let mut command_args = vec![
        "admin".to_string(),
        "audit".to_string(),
        "go-no-go".to_string(),
        "--job-id".to_string(),
        sanitize_line(raw_job_id, 128)?,
    ];
    if let Some(raw_kpi_report) = args.get("kpi_report").and_then(|v| v.as_str()) {
        command_args.push("--kpi-report".to_string());
        command_args.push(sanitize_line(raw_kpi_report, 1024)?);
    }
    if let Some(raw_horizon_report) = args.get("horizon_report").and_then(|v| v.as_str()) {
        command_args.push("--horizon-report".to_string());
        command_args.push(sanitize_line(raw_horizon_report, 1024)?);
    }
    if let Some(raw_redteam_report) = args.get("redteam_report").and_then(|v| v.as_str()) {
        command_args.push("--redteam-report".to_string());
        command_args.push(sanitize_line(raw_redteam_report, 1024)?);
    }
    if let Some(extra) = collect_passthrough_args(args, "go_no_go_args")? {
        command_args.extend(extra);
    }
    Ok(command_args)
}

fn invoke_improvementd_proxy(tool: &str, command_args: Vec<String>) -> Result<Value> {
    let bin = std::env::var("KAGIROI_IMPROVEMENTD_BIN")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "improvementd".to_string());
    let output = match Command::new(bin.as_str())
        .args(command_args.iter())
        .output()
    {
        Ok(output) => output,
        Err(err) => {
            return tool_json_response(
                json!({
                    "ok": false,
                    "tool": tool,
                    "command": { "bin": bin, "args": command_args },
                    "error": {
                        "kind": "improvementd_spawn_failed",
                        "message": err.to_string()
                    }
                }),
                true,
            );
        }
    };

    let exit_code = output.status.code();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout_json = if stdout.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(stdout.as_str()).unwrap_or(Value::Null)
    };

    if output.status.success() {
        return tool_json_response(
            json!({
                "ok": true,
                "tool": tool,
                "command": { "bin": bin, "args": command_args },
                "exit_code": exit_code,
                "stdout": stdout,
                "stderr": stderr,
                "stdout_json": stdout_json
            }),
            false,
        );
    }

    tool_json_response(
        json!({
            "ok": false,
            "tool": tool,
            "command": { "bin": bin, "args": command_args },
            "error": {
                "kind": "improvementd_command_failed",
                "message": "improvementd command exited with non-zero status",
                "exit_code": exit_code,
                "stdout": stdout,
                "stderr": stderr,
                "stdout_json": stdout_json
            }
        }),
        true,
    )
}

fn handle_evidence_call(args: &Value) -> Result<Value> {
    evidence_in(&repository_paths::repository_root()?, args)
}

fn evidence_in(root: &Path, args: &Value) -> Result<Value> {
    let screendump_dir = args
        .get("screendump_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("out/screenshots");
    let screendump_prefix = args.get("screendump_prefix").and_then(|v| v.as_str());
    let max_frames = clamp_usize(
        args.get("max_frames").and_then(|v| v.as_u64()).unwrap_or(8),
        1,
        32,
    );
    let require_screendump = args
        .get("require_screendump")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let serial_log_path = args
        .get("serial_log")
        .and_then(|v| v.as_str())
        .unwrap_or("out/logs/serial.log");
    let serial_fifo_dir = args
        .get("serial_fifo_dir")
        .and_then(|v| v.as_str())
        .unwrap_or("out/logs");
    let require_logs = args
        .get("require_logs")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let max_log_samples = clamp_usize(
        args.get("max_log_samples")
            .and_then(|v| v.as_u64())
            .unwrap_or(6),
        1,
        20,
    );

    let error_patterns = get_string_list(args, "error_patterns").unwrap_or_else(|| {
        vec![
            "PANIC".to_string(),
            "ERROR".to_string(),
            "PAGE FAULT".to_string(),
            "failed".to_string(),
            "EXC".to_string(),
        ]
    });
    let ring_dma_patterns = get_string_list(args, "ring_dma_patterns").unwrap_or_else(|| {
        vec![
            "[BOOTCHK][ERROR]".to_string(),
            "ring corrupt".to_string(),
            "mismatch".to_string(),
            "inconsist".to_string(),
        ]
    });
    let input_patterns = get_string_list(args, "input_patterns").unwrap_or_else(|| {
        vec![
            "[GUI] input mouse".to_string(),
            "[GUI] input key".to_string(),
            "[VINPUT] init ok".to_string(),
        ]
    });
    let dirty_patterns = get_string_list(args, "dirty_patterns").unwrap_or_else(|| {
        vec![
            "mark_dirty tag=input".to_string(),
            "renderq enqueue reason=input".to_string(),
            "cursor-init".to_string(),
        ]
    });
    let fail_on_log_errors = args
        .get("fail_on_log_errors")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let fail_on_ring_dma = args
        .get("fail_on_ring_dma")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let fail_on_present_fail = args
        .get("fail_on_present_fail")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // The patterns are the caller's too, so a log outside out/ would hand back
    // whichever lines of any file the caller asked for.
    let evidence_path =
        |raw: &str| repository_paths::resolve_below(root, EVIDENCE_DIR, Path::new(raw));
    let screendump_dir = evidence_path(screendump_dir)?;
    let screendump_prefix = screendump_prefix.map(evidence_path).transpose()?;
    let (screendump_summary, screendump_err) =
        collect_screendump_summary(screendump_prefix, &screendump_dir, max_frames);

    let (log_summary, log_errs) = collect_log_summary(
        &evidence_path(serial_log_path)?,
        &evidence_path(serial_fifo_dir)?,
        &error_patterns,
        &ring_dma_patterns,
        &input_patterns,
        &dirty_patterns,
        max_log_samples,
    );

    let mut hard_errors = Vec::new();
    if require_screendump {
        if let Some(err) = screendump_err {
            hard_errors.push(err);
        }
    }
    if require_logs {
        hard_errors.extend(log_errs);
    }
    if fail_on_log_errors
        && log_summary
            .get("error_hits")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
    {
        hard_errors.push("log_errors_detected".to_string());
    }
    if fail_on_ring_dma
        && log_summary
            .get("ring_dma_hits")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
    {
        hard_errors.push("ring_dma_anomaly_detected".to_string());
    }
    if fail_on_present_fail {
        let present_failed = log_summary
            .get("present_failed_hits")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let submit_budget = log_summary
            .get("submit_budget_hits")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        if present_failed + submit_budget > 0 {
            hard_errors.push("present_fail_detected".to_string());
        }
    }

    let out = json!({
        "ok": hard_errors.is_empty(),
        "errors": hard_errors,
        "screendump": screendump_summary,
        "logs": log_summary
    });
    let text = serde_json::to_string(&out)?;
    Ok(json!({
        "content": [{"type": "text", "text": text}],
        "isError": !out["ok"].as_bool().unwrap_or(true)
    }))
}

fn handle_intent_compile_call(args: &Value) -> Result<Value> {
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("prompt required"))?;
    let constraints = get_string_list(args, "constraints").unwrap_or_default();
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("observe_propose");
    let audience = args
        .get("audience")
        .and_then(|v| v.as_str())
        .unwrap_or("kagiroi-dev");
    let intent = build_intent_spec(prompt, constraints, mode, audience);
    tool_json_response(intent, false)
}

fn handle_capability_diff_call(args: &Value) -> Result<Value> {
    let mut required = Vec::new();
    if let Some(spec) = args.get("intent_spec") {
        if let Some(arr) = spec
            .get("requested_capabilities")
            .and_then(|v| v.as_array())
        {
            for item in arr {
                if let Some(s) = item.as_str() {
                    required.push(s.to_string());
                }
            }
        }
    }
    if let Some(extra) = get_string_list(args, "required_capabilities") {
        required.extend(extra);
    }
    required.sort();
    required.dedup();

    let mut available = Vec::new();
    let mut missing = Vec::new();
    for cap in &required {
        if let Some((state, source)) = lookup_capability_state(cap) {
            if state == "available" {
                available.push(cap.clone());
            } else {
                missing.push(json!({
                    "capability": cap,
                    "reason": state,
                    "source": source,
                    "blocking_reason": if state == "blocked" {
                        REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE
                    } else {
                        state
                    }
                }));
            }
        } else {
            missing.push(json!({
                "capability": cap,
                "reason": "unknown_capability",
                "source": "bridge_catalog_v1"
            }));
        }
    }

    let mut recommendations = Vec::new();
    for miss in &missing {
        let cap = miss
            .get("capability")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        recommendations.push(json!({
            "capability": cap,
            "priority": "high",
            "action": if miss.get("reason").and_then(Value::as_str) == Some("blocked") {
                "activate_remoteops_authenticated_transport_v1".to_string()
            } else {
                format!("implement_or_enable_{}", cap.replace('.', "_"))
            },
            "blocking_reason": miss.get("blocking_reason").cloned().unwrap_or(Value::Null)
        }));
    }
    let out = json!({
        "v": 1,
        "mode": "observe_propose",
        "required": required,
        "available": available,
        "missing": missing,
        "catalog": capability_catalog_json(),
        "recommendations": recommendations
    });
    tool_json_response(out, false)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SkillActionNamespaceV1 {
    RemoteOps,
    Other,
    Invalid,
}

/// Parse the action namespace before any argument list. Namespace segments are
/// ASCII case-insensitive and `_`/`-` insensitive, so retired spellings cannot
/// bypass the inactive RemoteOps floor. Non-ASCII/confusable or malformed
/// namespace syntax fails closed instead of being normalized implicitly.
fn parse_skill_action_namespace_v1(action: &str) -> SkillActionNamespaceV1 {
    let action = action.trim();
    if action.is_empty() {
        return SkillActionNamespaceV1::Invalid;
    }
    let namespace = action.split_once('(').map_or(action, |(prefix, _)| prefix);
    if namespace.is_empty()
        || !namespace.is_ascii()
        || namespace.bytes().any(|byte| {
            !(byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':' | b'/'))
        })
    {
        return SkillActionNamespaceV1::Invalid;
    }

    let mut saw_segment = false;
    for segment in namespace.split(['.', ':', '/']) {
        if segment.is_empty() {
            return SkillActionNamespaceV1::Invalid;
        }
        saw_segment = true;
        let normalized: String = segment
            .bytes()
            .filter(|byte| !matches!(byte, b'_' | b'-'))
            .map(|byte| byte.to_ascii_lowercase() as char)
            .collect();
        if normalized == "remoteops" {
            return SkillActionNamespaceV1::RemoteOps;
        }
    }
    if saw_segment {
        SkillActionNamespaceV1::Other
    } else {
        SkillActionNamespaceV1::Invalid
    }
}

fn handle_skill_validate_call(args: &Value) -> Result<Value> {
    let plan = args
        .get("skill_plan")
        .and_then(|v| v.as_object())
        .ok_or_else(|| anyhow!("skill_plan required"))?;
    let mode = args
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("observe_propose");

    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if plan.get("v").is_none() {
        errors.push("missing_field:v".to_string());
    }
    if plan.get("skill_id").and_then(|v| v.as_str()).is_none() {
        errors.push("missing_field:skill_id".to_string());
    }
    let stages = plan.get("stages").and_then(|v| v.as_array());
    if stages.map(|arr| arr.is_empty()).unwrap_or(true) {
        errors.push("missing_or_empty:stages".to_string());
    }

    if let Some(stages) = stages {
        for (idx, stage) in stages.iter().enumerate() {
            let actions = stage.get("actions").and_then(|v| v.as_array());
            if actions.map(|arr| arr.is_empty()).unwrap_or(true) {
                errors.push(format!("stage_{}_missing_actions", idx));
                continue;
            }
            if let Some(actions) = actions {
                for action in actions {
                    let Some(action) = action.as_str() else {
                        errors.push(format!("stage_{}_action_must_be_string", idx));
                        continue;
                    };
                    match parse_skill_action_namespace_v1(action) {
                        SkillActionNamespaceV1::RemoteOps => {
                            if !errors
                                .iter()
                                .any(|error| error == REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE)
                            {
                                errors
                                    .push(REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE.to_string());
                            }
                            continue;
                        }
                        SkillActionNamespaceV1::Invalid => {
                            errors.push(format!("stage_{}_action_namespace_noncanonical", idx));
                            continue;
                        }
                        SkillActionNamespaceV1::Other => {}
                    }
                    if mode == "observe_propose"
                        && (action.contains("fs_put")
                            || action.contains("import")
                            || action.contains("commit")
                            || action.contains("delete")
                            || action.contains("write"))
                    {
                        errors.push(format!("stage_{}_mutation_not_allowed", idx));
                    }
                }
            }
        }
    }

    let execplan_required = plan
        .get("execplan")
        .and_then(|v| v.get("required"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !execplan_required {
        errors.push("execplan.required must be true".to_string());
    }
    let append_tool = plan
        .get("execplan")
        .and_then(|v| v.get("append_tool"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if append_tool != TOOL_EXECPLAN_APPEND {
        warnings.push("execplan.append_tool should be kagiroi.execplan.append".to_string());
    }

    let ok = errors.is_empty();
    let out = json!({
        "v": 1,
        "ok": ok,
        "mode": mode,
        "errors": errors,
        "warnings": warnings
    });
    tool_json_response(out, !ok)
}

fn handle_execplan_append_call(args: &Value) -> Result<Value> {
    execplan_append_in(&repository_paths::repository_root()?, args)
}

fn execplan_append_in(root: &Path, args: &Value) -> Result<Value> {
    let approval_id = sanitize_line(
        args.get("approval_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("approval_id required"))?,
        128,
    )?;
    let decision = sanitize_line(
        args.get("decision")
            .and_then(|v| v.as_str())
            .unwrap_or("approved"),
        32,
    )?;
    let title = sanitize_line(
        args.get("title")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("title required"))?,
        160,
    )?;
    let summary = sanitize_line(
        args.get("summary")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow!("summary required"))?,
        500,
    )?;
    let intent_id = args
        .get("intent_id")
        .and_then(|v| v.as_str())
        .map(|s| sanitize_line(s, 128))
        .transpose()?;
    let author = sanitize_line(
        args.get("author")
            .and_then(|v| v.as_str())
            .unwrap_or("mcp-autonomy"),
        64,
    )?;
    let changes = sanitize_line_list(get_string_list(args, "changes").unwrap_or_default(), 240)?;
    let verification = sanitize_line_list(
        get_string_list(args, "verification").unwrap_or_default(),
        240,
    )?;
    let allow_create = args
        .get("allow_create")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let execplan_path = resolve_execplan_path(root, args)?;
    let existing = repository_paths::read_record(&execplan_path)?;
    if existing.is_none() && !allow_create {
        return Err(anyhow!("execplan file not found; set allow_create=true"));
    }

    if existing
        .as_deref()
        .is_some_and(|text| find_approval_id(text, approval_id.as_str()).is_some())
    {
        let out = json!({
            "ok": true,
            "already_recorded": true,
            "execplan_path": execplan_path.to_string_lossy(),
            "approval_id": approval_id
        });
        return tool_json_response(out, false);
    }

    let record = build_execplan_record(ExecPlanRecordInput {
        approval_id: approval_id.as_str(),
        decision: decision.as_str(),
        intent_id: intent_id.as_deref(),
        title: title.as_str(),
        summary: summary.as_str(),
        author: author.as_str(),
        changes: &changes,
        verification: &verification,
    });
    match existing {
        Some(text) => {
            let line_end = if text.ends_with('\n') { "" } else { "\n" };
            repository_paths::append_record(&execplan_path, &format!("{line_end}\n{record}"))?;
        }
        None => {
            repository_paths::create_record(&execplan_path, &format!("# ExecPlan\n\n\n{record}"))?
        }
    }

    let out = json!({
        "ok": true,
        "already_recorded": false,
        "execplan_path": execplan_path.to_string_lossy(),
        "approval_id": approval_id,
        "record_hash": short_hash(record.as_bytes())
    });
    tool_json_response(out, false)
}

fn handle_execplan_audit_call(args: &Value) -> Result<Value> {
    execplan_audit_in(&repository_paths::repository_root()?, args)
}

fn execplan_audit_in(root: &Path, args: &Value) -> Result<Value> {
    let approval_ids = sanitize_line_list(
        get_string_list(args, "approval_ids").unwrap_or_default(),
        128,
    )?;
    let strict = args
        .get("strict")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let paths = if let Some(path) = args.get("execplan_path").and_then(|v| v.as_str()) {
        vec![execplan_path_in(root, path)?]
    } else {
        collect_execplan_paths(root)
    };
    let mut records = Vec::new();
    for path in &paths {
        if let Ok(text) = fs::read_to_string(path) {
            records.extend(parse_execplan_approval_records(path, &text));
        }
    }

    let mut missing = Vec::new();
    for id in &approval_ids {
        if !records.iter().any(|row| row.approval_id == *id) {
            missing.push(id.clone());
        }
    }
    let ok = missing.is_empty();
    let out = json!({
        "v": 1,
        "ok": ok,
        "strict": strict,
        "files": paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>(),
        "records": records.iter().map(|r| {
            json!({
                "approval_id": r.approval_id,
                "decision": r.decision,
                "path": r.path,
                "line": r.line
            })
        }).collect::<Vec<_>>(),
        "missing": missing
    });
    tool_json_response(out, strict && !ok)
}

fn tool_json_response(payload: Value, is_error: bool) -> Result<Value> {
    Ok(json!({
        "content": [{"type": "text", "text": serde_json::to_string(&payload)?}],
        "isError": is_error
    }))
}

fn build_intent_spec(
    prompt: &str,
    mut constraints: Vec<String>,
    mode: &str,
    audience: &str,
) -> Value {
    let mut requested_capabilities = infer_capabilities(prompt);
    requested_capabilities.sort();
    requested_capabilities.dedup();
    if constraints.is_empty() {
        constraints.push("明示的な権限境界を維持".to_string());
        constraints.push("status:error/event.errorを必ず伝搬".to_string());
    }
    let goal = first_non_empty_line(prompt, 160);
    let risk = infer_intent_risk(prompt);
    let now_ms = now_unix_ms();
    json!({
        "v": 1,
        "intent_id": format!("intent-{}", short_hash(prompt.as_bytes())),
        "goal": goal,
        "raw_prompt": prompt,
        "requested_capabilities": requested_capabilities,
        "constraints": constraints,
        "mode": mode,
        "audience": audience,
        "risk": risk,
        "created_unix_ms": now_ms
    })
}

fn infer_capabilities(prompt: &str) -> Vec<String> {
    let lower = prompt.to_lowercase();
    let mut out = Vec::new();
    if matches_any(
        prompt,
        &lower,
        &["mcp", "remoteops", "remote ops", "観測", "monitor"],
    ) {
        out.push("remoteops.authenticated_transport.v1".to_string());
    }
    if matches_any(
        prompt,
        &lower,
        &["自律", "autonomous", "自動", "agent", "loop"],
    ) {
        out.push("autonomy.intent.compile".to_string());
        out.push("autonomy.skill.validate".to_string());
    }
    if matches_any(prompt, &lower, &["diag", "診断", "原因", "error"]) {
        out.push("remoteops.authenticated_transport.v1".to_string());
    }
    if matches_any(prompt, &lower, &["verify", "検証", "test", "ci"]) {
        out.push("remoteops.authenticated_transport.v1".to_string());
    }
    if matches_any(prompt, &lower, &["execplan", "承認", "approval", "監査"]) {
        out.push("governance.execplan.append".to_string());
        out.push("governance.execplan.audit".to_string());
    }
    if matches_any(prompt, &lower, &["fps", "gpu", "描画", "compositor"]) {
        out.push("graphics.performance.observe".to_string());
    }
    if matches_any(prompt, &lower, &["elf", "kex", "cas", "import"]) {
        out.push("importer.kex.cas".to_string());
    }
    if out.is_empty() {
        out.push("autonomy.general".to_string());
    }
    out
}

fn infer_intent_risk(prompt: &str) -> &'static str {
    let lower = prompt.to_lowercase();
    if matches_any(
        prompt,
        &lower,
        &[
            "auto apply",
            "自動適用",
            "commit",
            "delete",
            "rm ",
            "fs_put",
            "import",
        ],
    ) {
        "high"
    } else if matches_any(
        prompt,
        &lower,
        &["実装", "implement", "変更", "modify", "patch"],
    ) {
        "medium"
    } else {
        "low"
    }
}

fn first_non_empty_line(input: &str, max_len: usize) -> String {
    let line = input
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or(input)
        .trim();
    if line.len() <= max_len {
        line.to_string()
    } else {
        line[..max_len].to_string()
    }
}

fn matches_any(raw: &str, lower: &str, terms: &[&str]) -> bool {
    terms.iter().any(|term| {
        let term_lower = term.to_lowercase();
        raw.contains(term) || lower.contains(&term_lower)
    })
}

fn now_unix_ms() -> u64 {
    match SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) {
        Ok(v) => v.as_millis().min(u64::MAX as u128) as u64,
        Err(_) => 0,
    }
}

fn short_hash(bytes: &[u8]) -> String {
    let hash = blake3::hash(bytes);
    hash.to_hex().to_string()[..12].to_string()
}

fn capability_catalog_json() -> Vec<Value> {
    capability_catalog()
        .iter()
        .map(|(id, state, source)| {
            json!({
                "capability": id,
                "state": state,
                "source": source,
                "blocking_reason": if *state == "blocked" {
                    REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE
                } else {
                    "not_applicable"
                }
            })
        })
        .collect()
}

fn capability_catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        (
            "remoteops.authenticated_transport.v1",
            "blocked",
            "remoteops_auth_protocol",
        ),
        (
            "bridge.evidence_snapshot",
            "available",
            "mcp-kagiroi-bridge",
        ),
        ("autonomy.intent.compile", "available", "mcp-kagiroi-bridge"),
        (
            "autonomy.capability.diff",
            "available",
            "mcp-kagiroi-bridge",
        ),
        ("autonomy.skill.validate", "available", "mcp-kagiroi-bridge"),
        (
            "governance.execplan.append",
            "available",
            "mcp-kagiroi-bridge",
        ),
        (
            "governance.execplan.audit",
            "available",
            "mcp-kagiroi-bridge",
        ),
        ("mutation.apply_patch", "planned", "future_stage"),
    ]
}

fn lookup_capability_state(cap: &str) -> Option<(&'static str, &'static str)> {
    for (id, state, source) in capability_catalog() {
        if id == cap {
            return Some((state, source));
        }
    }
    None
}

fn sanitize_line(input: &str, max_len: usize) -> Result<String> {
    let mut out = input.trim().to_string();
    if out.is_empty() {
        return Err(anyhow!("empty value"));
    }
    out = out.replace(['\n', '\r'], " ");
    out = out.chars().filter(|c| !c.is_control()).collect::<String>();
    if out.chars().count() > max_len {
        out = out.chars().take(max_len).collect::<String>();
    }
    Ok(out)
}

fn sanitize_line_list(items: Vec<String>, max_len: usize) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for item in items {
        out.push(sanitize_line(item.as_str(), max_len)?);
    }
    Ok(out)
}

fn execplan_path_in(root: &Path, raw: &str) -> Result<PathBuf> {
    repository_paths::resolve_below(root, EXECPLAN_DIR, Path::new(&sanitize_line(raw, 256)?))
}

fn resolve_execplan_path(root: &Path, args: &Value) -> Result<PathBuf> {
    if let Some(raw) = args.get("execplan_path").and_then(|v| v.as_str()) {
        return execplan_path_in(root, raw);
    }
    if let Ok(raw) = std::env::var("KAGIROI_EXECPLAN_PATH") {
        return execplan_path_in(root, &raw);
    }
    find_latest_execplan_path(root).ok_or_else(|| anyhow!("execplan_path required"))
}

fn find_latest_execplan_path(root: &Path) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for path in collect_execplan_paths(root) {
        let modified = fs::metadata(path.as_path())
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        match best.as_ref() {
            None => best = Some((modified, path)),
            Some((best_mtime, _)) if modified > *best_mtime => best = Some((modified, path)),
            _ => {}
        }
    }
    best.map(|(_, path)| path)
}

fn collect_execplan_paths(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let base = root.join(EXECPLAN_DIR);
    // A linked `.agents` leads out of the repository; links below it are not
    // followed because a directory entry is typed without following it.
    if fs::symlink_metadata(&base).is_ok_and(|found| found.is_dir()) {
        collect_execplan_paths_rec(&base, &mut out);
    }
    out.sort();
    out
}

fn collect_execplan_paths_rec(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(v) => v,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(v) => v,
            Err(_) => continue,
        };
        if file_type.is_dir() {
            collect_execplan_paths_rec(path.as_path(), out);
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        let is_execplan = name.starts_with("ExecPlan-") && name.ends_with(".md");
        let is_plan = name == "PLAN.md";
        if is_execplan || is_plan {
            out.push(path);
        }
    }
}

fn find_approval_id(text: &str, approval_id: &str) -> Option<usize> {
    let needle = format!("- Approval ID: {}", approval_id);
    text.lines().enumerate().find_map(|(idx, line)| {
        if line.trim() == needle {
            Some(idx + 1)
        } else {
            None
        }
    })
}

struct ExecPlanRecordInput<'a> {
    approval_id: &'a str,
    decision: &'a str,
    intent_id: Option<&'a str>,
    title: &'a str,
    summary: &'a str,
    author: &'a str,
    changes: &'a [String],
    verification: &'a [String],
}

fn build_execplan_record(input: ExecPlanRecordInput<'_>) -> String {
    let mut out = String::new();
    out.push_str(EXECPLAN_RECORD_MARKER);
    out.push('\n');
    out.push_str("## Approval Record\n");
    out.push_str(&format!("- Approval ID: {}\n", input.approval_id));
    out.push_str(&format!("- Decision: {}\n", input.decision));
    if let Some(intent_id) = input.intent_id {
        out.push_str(&format!("- Intent ID: {}\n", intent_id));
    }
    out.push_str(&format!("- Title: {}\n", input.title));
    out.push_str(&format!("- Summary: {}\n", input.summary));
    out.push_str(&format!("- Author: {}\n", input.author));
    out.push_str(&format!("- Recorded At UnixMs: {}\n", now_unix_ms()));
    out.push_str("- Changes:\n");
    if input.changes.is_empty() {
        out.push_str("  - (none)\n");
    } else {
        for line in input.changes {
            out.push_str(&format!("  - {}\n", line));
        }
    }
    out.push_str("- Verification:\n");
    if input.verification.is_empty() {
        out.push_str("  - (none)\n");
    } else {
        for line in input.verification {
            out.push_str(&format!("  - {}\n", line));
        }
    }
    out
}

#[derive(Clone, Debug)]
struct ExecPlanApprovalRecord {
    approval_id: String,
    decision: String,
    path: String,
    line: usize,
}

fn parse_execplan_approval_records(path: &Path, text: &str) -> Vec<ExecPlanApprovalRecord> {
    let mut out: Vec<ExecPlanApprovalRecord> = Vec::new();
    let mut pending_decision = String::new();
    let mut last_record_idx: Option<usize> = None;
    for (idx, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if let Some(value) = line.strip_prefix("- Decision: ") {
            let decision = value.trim().to_string();
            pending_decision = decision.clone();
            if let Some(record_idx) = last_record_idx {
                if let Some(record) = out.get_mut(record_idx) {
                    if record.decision == "unknown" {
                        record.decision = decision;
                    }
                }
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("- Approval ID: ") {
            let approval_id = value.trim().to_string();
            if approval_id.is_empty() {
                continue;
            }
            out.push(ExecPlanApprovalRecord {
                approval_id,
                decision: if pending_decision.is_empty() {
                    "unknown".to_string()
                } else {
                    pending_decision.clone()
                },
                path: path.to_string_lossy().to_string(),
                line: idx + 1,
            });
            last_record_idx = Some(out.len().saturating_sub(1));
        }
    }
    out
}

fn collect_screendump_summary(
    prefix_opt: Option<PathBuf>,
    dir: &Path,
    max_frames: usize,
) -> (Value, Option<String>) {
    let prefix = if let Some(prefix) = prefix_opt {
        prefix
    } else {
        match find_latest_screendump_prefix(dir) {
            Some(p) => p,
            None => {
                return (
                    json!({ "found": false, "frames": 0 }),
                    Some("screendump_missing".to_string()),
                );
            }
        }
    };
    let (base_dir, base_name) = split_prefix(&prefix);
    let frames = gather_screendump_frames(&base_dir, &base_name);
    if frames.is_empty() {
        return (
            json!({ "found": false, "prefix": prefix.to_string_lossy(), "frames": 0 }),
            Some("screendump_missing".to_string()),
        );
    }

    let mut hashes = Vec::new();
    let mut samples = Vec::new();
    let mut unique = HashSet::new();
    for (idx, path) in frames.iter().enumerate() {
        if let Ok((hash, bytes)) = hash_file(path) {
            unique.insert(hash.clone());
            if idx < max_frames {
                samples.push(json!({
                    "file": path.to_string_lossy(),
                    "bytes": bytes,
                    "hash": hash
                }));
            }
            hashes.push(hash);
        }
    }
    let unique_hashes: Vec<String> = unique.into_iter().collect();
    let summary = json!({
        "found": true,
        "prefix": format!("{}/{}", base_dir.to_string_lossy(), base_name),
        "frames": frames.len(),
        "unique_hashes": unique_hashes.len(),
        "all_same": unique_hashes.len() <= 1,
        "samples": samples,
        "unique_hashes_list": unique_hashes
    });
    (summary, None)
}

fn collect_log_summary(
    serial_log: &Path,
    serial_fifo_dir: &Path,
    error_patterns: &[String],
    ring_dma_patterns: &[String],
    input_patterns: &[String],
    dirty_patterns: &[String],
    max_samples: usize,
) -> (Value, Vec<String>) {
    let mut errors = Vec::new();
    let mut texts = Vec::new();

    if serial_log.exists() {
        if let Ok(text) = read_text_lossy(serial_log) {
            texts.push(("serial.log".to_string(), text));
        } else {
            errors.push("serial_log_read_failed".to_string());
        }
    } else {
        errors.push("serial_log_missing".to_string());
    }

    let fifo_path = latest_serial_fifo(serial_fifo_dir);
    if let Some(path) = fifo_path.as_ref() {
        if let Ok(text) = read_text_lossy(path) {
            texts.push((path.to_string_lossy().to_string(), text));
        } else {
            errors.push("serial_fifo_read_failed".to_string());
        }
    } else {
        errors.push("serial_fifo_missing".to_string());
    }

    let mut error_hits = 0usize;
    let mut error_samples = Vec::new();
    let mut ring_hits = 0usize;
    let mut ring_samples = Vec::new();
    let mut input_hits = 0usize;
    let mut input_samples = Vec::new();
    let mut dirty_hits = 0usize;
    let mut dirty_samples = Vec::new();
    let mut present_failed_hits = 0usize;
    let mut submit_budget_hits = 0usize;

    for (_name, text) in &texts {
        let (hits, samples) = scan_lines(
            text,
            error_patterns,
            max_samples.saturating_sub(error_samples.len()),
        );
        error_hits = error_hits.saturating_add(hits);
        error_samples.extend(samples);

        let (rhits, rsamples) = scan_lines(
            text,
            ring_dma_patterns,
            max_samples.saturating_sub(ring_samples.len()),
        );
        ring_hits = ring_hits.saturating_add(rhits);
        ring_samples.extend(rsamples);

        let (ihits, isamples) = scan_lines(
            text,
            input_patterns,
            max_samples.saturating_sub(input_samples.len()),
        );
        input_hits = input_hits.saturating_add(ihits);
        input_samples.extend(isamples);

        let (dhits, dsamples) = scan_lines(
            text,
            dirty_patterns,
            max_samples.saturating_sub(dirty_samples.len()),
        );
        dirty_hits = dirty_hits.saturating_add(dhits);
        dirty_samples.extend(dsamples);

        present_failed_hits =
            present_failed_hits.saturating_add(count_lines_containing(text, "present failed"));
        submit_budget_hits = submit_budget_hits
            .saturating_add(count_lines_containing(text, "submit budget exceeded"));
    }

    let summary = json!({
        "serial_log": serial_log.to_string_lossy(),
        "serial_fifo": fifo_path.map(|p| p.to_string_lossy().to_string()),
        "error_patterns": error_patterns,
        "error_hits": error_hits,
        "error_samples": error_samples,
        "ring_dma_patterns": ring_dma_patterns,
        "ring_dma_hits": ring_hits,
        "ring_dma_samples": ring_samples,
        "input_patterns": input_patterns,
        "input_hits": input_hits,
        "input_samples": input_samples,
        "dirty_patterns": dirty_patterns,
        "dirty_hits": dirty_hits,
        "dirty_samples": dirty_samples,
        "present_failed_hits": present_failed_hits,
        "submit_budget_hits": submit_budget_hits,
        "errors_present": error_hits > 0,
        "ring_dma_present": ring_hits > 0,
        "present_fail_present": present_failed_hits + submit_budget_hits > 0
    });
    (summary, errors)
}

fn find_latest_screendump_prefix(dir: &Path) -> Option<PathBuf> {
    let mut latest: Option<(SystemTime, String)> = None;
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(base) = parse_screendump_base(&name) else {
            continue;
        };
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        match latest.as_ref() {
            None => latest = Some((mtime, base)),
            Some((best_time, _)) if mtime > *best_time => latest = Some((mtime, base)),
            _ => {}
        }
    }
    latest.map(|(_, base)| dir.join(base))
}

fn parse_screendump_base(name: &str) -> Option<String> {
    if !name.ends_with(".png") {
        return None;
    }
    let stem = name.strip_suffix(".png")?;
    let dash = stem.rfind('-')?;
    let suffix = &stem[dash + 1..];
    if suffix.len() != 3 || !suffix.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let base = &stem[..dash];
    if base.is_empty() {
        return None;
    }
    Some(base.to_string())
}

fn split_prefix(prefix: &Path) -> (PathBuf, String) {
    let dir = prefix.parent().unwrap_or_else(|| Path::new("."));
    let base = prefix
        .file_name()
        .map(|v| v.to_string_lossy().to_string())
        .unwrap_or_else(|| "scanout".to_string());
    (dir.to_path_buf(), base)
}

fn gather_screendump_frames(dir: &Path, base: &str) -> Vec<PathBuf> {
    let mut frames = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(v) => v,
        Err(_) => return frames,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(base) {
            continue;
        }
        if parse_screendump_base(&name).as_deref() != Some(base) {
            continue;
        }
        frames.push(entry.path());
    }
    frames.sort();
    frames
}

fn hash_file(path: &Path) -> Result<(String, u64)> {
    let data = fs::read(path)?;
    let hash = blake3::hash(&data);
    let hex = hash.to_hex().to_string();
    Ok((hex.chars().take(16).collect(), data.len() as u64))
}

fn read_text_lossy(path: &Path) -> Result<String> {
    let data = fs::read(path)?;
    let mut out = String::from_utf8_lossy(&data).to_string();
    out.retain(|c| c != '\0');
    Ok(out)
}

fn scan_lines(text: &str, patterns: &[String], max_samples: usize) -> (usize, Vec<String>) {
    let mut hits = 0usize;
    let mut samples = Vec::new();
    for line in text.lines() {
        if patterns
            .iter()
            .any(|p| line_matches_pattern(line, p.as_str()))
        {
            hits = hits.saturating_add(1);
            if samples.len() < max_samples {
                samples.push(line.to_string());
            }
        }
    }
    (hits, samples)
}

fn line_matches_pattern(line: &str, pattern: &str) -> bool {
    if !line.contains(pattern) {
        return false;
    }
    let upper = line.to_ascii_uppercase();
    if upper.contains("[STORAGEOS] SELECT_RUNTIME FAILED NS=0 RUNTIMES=0 CONTEXTS=0 DEVICES=0")
        || (upper.contains("[STORAGEOS] COMPLETION ERROR") && upper.contains("ERR=NOTFOUND"))
    {
        return false;
    }
    if pattern.eq_ignore_ascii_case("failed")
        && (upper.contains("FAILED=0") || upper.contains("FAILURES=0") || upper.contains("FAIL=0"))
    {
        return false;
    }
    if pattern.eq_ignore_ascii_case("error")
        && upper.contains("ERROR=0")
        && !upper.contains("[ERROR]")
    {
        return false;
    }
    true
}

fn count_lines_containing(text: &str, needle: &str) -> usize {
    text.lines().filter(|line| line.contains(needle)).count()
}

fn latest_serial_fifo(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("serial.fifo-") || !name.ends_with(".log") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        match best.as_ref() {
            None => best = Some((mtime, entry.path())),
            Some((best_time, _)) if mtime > *best_time => best = Some((mtime, entry.path())),
            _ => {}
        }
    }
    best.map(|(_, path)| path)
}

fn get_string_list(args: &Value, key: &str) -> Option<Vec<String>> {
    let arr = args.get(key)?.as_array()?;
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            out.push(s.to_string());
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

fn collect_passthrough_args(args: &Value, key: &str) -> Result<Option<Vec<String>>> {
    let Some(raw_value) = args.get(key) else {
        return Ok(None);
    };
    let arr = raw_value
        .as_array()
        .ok_or_else(|| anyhow!("{key} must be an array of strings"))?;
    let mut out = Vec::new();
    for item in arr {
        let raw = item
            .as_str()
            .ok_or_else(|| anyhow!("{key} must contain only strings"))?;
        out.push(sanitize_line(raw, 256)?);
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

fn clamp_usize(value: u64, min: usize, max: usize) -> usize {
    let value = value as usize;
    value.clamp(min, max)
}

fn rpc_result(id: Option<Value>, result: Value) -> Result<()> {
    let mut out = io::stdout();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "result": result
    });
    writeln!(out, "{}", serde_json::to_string(&payload)?)?;
    out.flush()?;
    Ok(())
}

fn rpc_error(id: Option<Value>, code: i64, message: &str) -> Result<()> {
    let mut out = io::stdout();
    let payload = json!({
        "jsonrpc": "2.0",
        "id": id.unwrap_or(Value::Null),
        "error": { "code": code, "message": message }
    });
    writeln!(out, "{}", serde_json::to_string(&payload)?)?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_payload(resp: &Value) -> Value {
        let text = resp
            .get("content")
            .and_then(|v| v.get(0))
            .and_then(|v| v.get("text"))
            .and_then(|v| v.as_str())
            .expect("content text");
        serde_json::from_str(text).expect("json payload")
    }

    /// A repository and a file beside it, as a home directory would hold them.
    struct Checkout {
        home: PathBuf,
        root: PathBuf,
        shell_profile: PathBuf,
    }

    impl Checkout {
        fn new(name: &str) -> Self {
            let home = std::env::temp_dir()
                .canonicalize()
                .expect("temporary directory")
                .join(format!("mcp-bridge-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&home);
            let root = home.join("checkout");
            fs::create_dir_all(root.join(".agents/plans")).expect("plans");
            fs::create_dir_all(root.join("out/logs")).expect("logs");
            let shell_profile = home.join(".zshrc");
            fs::write(&shell_profile, "export TOKEN=private\n").expect("profile");
            Self {
                home,
                root,
                shell_profile,
            }
        }

        fn append(&self, path: &str, allow_create: bool) -> Result<Value> {
            execplan_append_in(
                &self.root,
                &json!({
                    "approval_id": "a-1",
                    "title": "title",
                    "summary": "summary",
                    "execplan_path": path,
                    "allow_create": allow_create,
                }),
            )
        }
    }

    impl Drop for Checkout {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.home);
        }
    }

    #[test]
    fn a_record_goes_only_into_the_plans_of_this_repository() {
        let checkout = Checkout::new("escape");
        let home = checkout.home.display().to_string();
        fs::create_dir_all(checkout.home.join(".agents")).expect("other plans");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let plans = checkout.root.join(".agents");
            symlink(&checkout.home, plans.join("elsewhere")).expect("directory link");
            symlink(&checkout.shell_profile, plans.join("PLAN.md")).expect("file link");
            symlink(checkout.home.join("new"), plans.join("dangling.md")).expect("dangling link");
        }
        for path in [
            format!("{home}/.agents/../.zshrc"),
            format!("{home}/.agents/new.md"),
            format!("{home}/checkout/.agents/../../.zshrc"),
            format!("{home}/.zshrc"),
            ".agents/../../.zshrc".to_string(),
            "../.agents/new.md".to_string(),
            ".agents".to_string(),
            "docs/new.md".to_string(),
            "docs/.agents/new.md".to_string(),
            ".agents/elsewhere/.zshrc".to_string(),
            ".agents/elsewhere/new.md".to_string(),
            ".agents/PLAN.md".to_string(),
            ".agents/dangling.md".to_string(),
        ] {
            assert!(checkout.append(&path, true).is_err(), "{path}");
            let audit = json!({ "execplan_path": path });
            assert!(execplan_audit_in(&checkout.root, &audit).is_err(), "{path}");
        }
        assert_eq!(
            fs::read_to_string(&checkout.shell_profile).expect("profile"),
            "export TOKEN=private\n"
        );
        assert!(!checkout.home.join("new").exists());
        assert!(!checkout.home.join("new.md").exists());
        assert!(!checkout.home.join(".agents/new.md").exists());
        // The links are not searched for the newest plan either.
        assert_eq!(collect_execplan_paths(&checkout.root), [] as [PathBuf; 0]);
    }

    #[test]
    fn a_record_is_added_after_what_the_plan_already_says() {
        let checkout = Checkout::new("append");
        let plan = checkout.root.join(".agents/plans/ExecPlan-a.md");
        assert!(
            checkout
                .append(".agents/plans/ExecPlan-a.md", false)
                .is_err()
        );
        assert!(!plan.exists());
        checkout
            .append(".agents/plans/ExecPlan-a.md", true)
            .expect("new plan");
        let made = fs::read_to_string(&plan).expect("plan");
        assert!(made.starts_with("# ExecPlan\n\n\n<!-- KAGIROI_EXECPLAN_RECORD v1 -->\n"));

        fs::write(&plan, "# My plan\nno line end").expect("own plan");
        checkout
            .append(&plan.display().to_string(), false)
            .expect("existing plan");
        let text = fs::read_to_string(&plan).expect("plan");
        assert!(
            text.starts_with("# My plan\nno line end\n\n<!-- KAGIROI_EXECPLAN_RECORD v1 -->\n")
        );

        let again = text_payload(
            &checkout
                .append(".agents/plans/ExecPlan-a.md", false)
                .unwrap(),
        );
        assert_eq!(again["already_recorded"], true);
        assert_eq!(fs::read_to_string(&plan).expect("plan"), text);
        let audit = json!({ "approval_ids": ["a-1"], "strict": true });
        let audit = text_payload(&execplan_audit_in(&checkout.root, &audit).unwrap());
        assert_eq!(audit["ok"], true);
    }

    #[test]
    fn a_plan_that_cannot_be_read_is_not_replaced() {
        let checkout = Checkout::new("unreadable");
        let plan = checkout.root.join(".agents/ExecPlan-b.md");
        let bytes = b"\xff\xfe not UTF-8";
        fs::write(&plan, bytes).expect("plan");
        assert!(checkout.append(".agents/ExecPlan-b.md", true).is_err());
        assert_eq!(fs::read(&plan).expect("plan"), bytes);
    }

    #[test]
    fn evidence_quotes_only_what_a_run_left_in_out() {
        let checkout = Checkout::new("evidence");
        fs::write(checkout.root.join("out/logs/serial.log"), "[ERROR] boot\n").expect("log");
        let read = |field: &str, path: &str| {
            let mut args = json!({
                "error_patterns": ["TOKEN", "ERROR"],
                "require_screendump": false,
            });
            args[field] = json!(path);
            evidence_in(&checkout.root, &args)
        };
        let logs = text_payload(&read("serial_log", "out/logs/serial.log").unwrap());
        assert_eq!(logs["logs"]["error_samples"], json!(["[ERROR] boot"]));

        let profile = checkout.shell_profile.display().to_string();
        let home = checkout.home.display().to_string();
        for (field, path) in [
            ("serial_log", profile.as_str()),
            ("serial_log", "out/../../.zshrc"),
            ("serial_fifo_dir", home.as_str()),
            ("screendump_dir", home.as_str()),
            ("screendump_prefix", profile.as_str()),
        ] {
            assert!(read(field, path).is_err(), "{field}={path}");
        }
    }

    // Whether improvementd is installed or not, the answer names what was asked of it.
    #[test]
    fn records_made_through_the_bridge_name_the_ai() {
        for (name, arguments) in [
            (
                TOOL_APPROVAL_RECORD,
                json!({"job_id": "no-such-job", "decision": "approved"}),
            ),
            (
                TOOL_IMPROVE_JOB_ADVANCE,
                json!({"job_id": "no-such-job", "to_state": "none"}),
            ),
        ] {
            let call = json!({"name": name, "arguments": arguments});
            let payload = text_payload(&handle_tools_call(&call).expect("tool response"));
            let args = payload["command"]["args"].as_array().expect("command");
            let at = args.iter().position(|arg| arg == "--actor").expect("actor");
            assert_eq!(args[at + 1], "mcp-agent", "{name}");
        }
    }

    #[test]
    fn release_canary_build_command_args_forwards_gate_report_and_approval() {
        let args = json!({
            "gate_report": "artifacts/gate.json",
            "approval": "approval-123",
            "release_args": ["--dry-run", "--verbose"]
        });
        let command_args =
            build_release_canary_command_args(&args, "job-1", "manifest.json", "canary-a")
                .expect("command args");
        assert_eq!(
            command_args,
            vec![
                "admin",
                "release",
                "canary-start",
                "--job-id",
                "job-1",
                "--candidate-manifest",
                "manifest.json",
                "--ring",
                "canary-a",
                "--gate-report",
                "artifacts/gate.json",
                "--approval",
                "approval-123",
                "--dry-run",
                "--verbose"
            ]
        );
    }

    #[test]
    fn a_call_without_valid_arguments_is_refused_before_any_command_runs() {
        let manifest = "out/candidate.json";
        for (tool, arguments, reason) in [
            (TOOL_EVAL_REPORT_GET, json!({}), "job_id or run_id"),
            (
                TOOL_EVAL_REPORT_GET,
                json!({"run_id": false}),
                "job_id or run_id",
            ),
            (
                TOOL_APPROVAL_RECORD,
                json!({"job_id": "j", "decision": true}),
                "decision",
            ),
            (
                TOOL_APPROVAL_RECORD,
                json!({"job_id": "j", "decision": "approved", "actor": "operator"}),
                "actor",
            ),
            (
                TOOL_APPROVAL_RECORD,
                json!({"job_id": "j", "decision": "approved", "approval_args": ["--actor=operator"]}),
                "actor",
            ),
            (
                TOOL_IMPROVE_JOB_ADVANCE,
                json!({"job_id": "j", "to_state": "s", "advance_args": ["--actor", "operator"]}),
                "actor",
            ),
            (TOOL_APPROVAL_VERIFY, json!({}), "approval"),
            (
                TOOL_RELEASE_CANARY,
                json!({"job_id": "j"}),
                "candidate_manifest",
            ),
            (TOOL_RELEASE_ROLLBACK, json!({"job_id": "j"}), "reason"),
            (
                TOOL_RELEASE_PROMOTE,
                json!({"job_id": 1, "candidate_manifest": manifest}),
                "job_id",
            ),
            (
                TOOL_RELEASE_PROMOTE,
                json!({"job_id": "j", "candidate_manifest": manifest, "promotion_min_score": "70"}),
                "promotion_min_score",
            ),
        ] {
            let call = json!({"name": tool, "arguments": arguments});
            let response = handle_tools_call(&call).expect("tool response");
            let payload = text_payload(&response);
            assert_eq!(response["isError"], true, "{call}");
            assert_eq!(payload["ok"], false, "{call}");
            assert_eq!(payload["error"]["kind"], "invalid_arguments", "{call}");
            let message = payload["error"]["message"].as_str().expect("message");
            assert!(message.starts_with(reason), "{call}: {message}");
        }
    }

    #[test]
    fn probe_remote_ops_accepts_only_the_authority_free_floor_flag() {
        let canonical = vec!["--probe-remote-ops".to_string()];
        assert_eq!(
            parse_probe_remote_ops_args(&canonical)
                .expect("canonical probe")
                .expect("probe mode"),
            ProbeRemoteOpsArgs
        );

        for retired in [
            vec!["--probe-remote-ops", "--host", "127.0.0.1"],
            vec!["--probe-remote-ops", "--port", "11000"],
            vec!["--probe-remote-ops", "--timeout-ms", "2500"],
            vec!["--probe-remote-ops", "--verb", "status"],
            vec!["--probe-remote-ops", "--token", "must-not-be-reflected"],
        ] {
            let args = retired.into_iter().map(str::to_string).collect::<Vec<_>>();
            let error =
                parse_probe_remote_ops_args(&args).expect_err("retired transport args must fail");
            assert!(
                error
                    .to_string()
                    .starts_with("retired RemoteOps probe argument:")
            );
            assert!(!error.to_string().contains("must-not-be-reflected"));
        }
    }

    #[test]
    fn eval_registration_keeps_report_lookup_and_refuses_new_runs() {
        let schemas = build_tool_schemas();
        let eval = schemas
            .iter()
            .filter_map(|s| s["name"].as_str())
            .filter(|name| name.starts_with("kagiroi.eval."))
            .collect::<Vec<_>>();
        assert_eq!(eval, ["kagiroi.eval.report.get"]);
        let retired = handle_tools_call(&json!({"name": "kagiroi.eval.run", "arguments": {}}))
            .expect("unknown tool response");
        assert_eq!(retired["isError"], true);
        assert_eq!(
            retired["content"][0]["text"],
            "unknown tool: kagiroi.eval.run"
        );
    }

    #[test]
    fn retired_remoteops_and_hidden_skill_tools_are_unknown() {
        for name in [
            "kagiroi.remote_ops",
            "kagiroi.obs.catalog",
            "kagiroi.obs.snapshot.full",
            "kagiroi.obs.delta.since",
            "kagiroi.obs.timeline.open",
            "kagiroi.obs.timeline.pull",
            "kagiroi.obs.timeline.close",
            "kagiroi.obs.causal.explain",
            "kagiroi.obs.replay.verify",
            "kagiroi.skill.plan",
        ] {
            let response = handle_tools_call(&json!({
                "name": name,
                "arguments": {
                    "host": "127.0.0.1",
                    "port": 11000,
                    "token": "must-not-be-consumed"
                }
            }))
            .expect("unknown tool response");
            assert_eq!(response.get("isError").and_then(Value::as_bool), Some(true));
            let expected = format!("unknown tool: {name}");
            assert_eq!(
                response.pointer("/content/0/text").and_then(Value::as_str),
                Some(expected.as_str())
            );
        }
    }

    #[test]
    fn skill_validate_rejects_every_retired_remoteops_action_at_the_floor() {
        for action in [
            "kagiroi.remote_ops(method=exec,verb=dump_metrics)",
            "remote_ops.query.snapshot",
            "remoteops.query.snapshot",
            "kagiroi.remoteops.query.snapshot",
            "KAGIROI.REMOTE-OPS/query",
            "ReMoTe_OpS:query",
        ] {
            let response = handle_skill_validate_call(&json!({
                "mode": "execute",
                "skill_plan": {
                    "v": 1,
                    "skill_id": "retired-remoteops-action",
                    "stages": [{"actions": [action]}],
                    "execplan": {
                        "required": true,
                        "append_tool": TOOL_EXECPLAN_APPEND
                    }
                }
            }))
            .expect("validation response");
            let payload = text_payload(&response);
            assert_eq!(payload.get("ok").and_then(Value::as_bool), Some(false));
            assert!(
                payload
                    .get("errors")
                    .and_then(Value::as_array)
                    .is_some_and(|errors| errors.iter().any(|error| {
                        error.as_str() == Some(REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE)
                    }))
            );
        }

        for action in [
            "kagiroi．remote_ops.query",
            "remote ops.query",
            "kagiroi..remote_ops.query",
            "remote%5fops.query",
        ] {
            let response = handle_skill_validate_call(&json!({
                "mode": "execute",
                "skill_plan": {
                    "v": 1,
                    "skill_id": "noncanonical-remoteops-alias",
                    "stages": [{"actions": [action]}],
                    "execplan": {
                        "required": true,
                        "append_tool": TOOL_EXECPLAN_APPEND
                    }
                }
            }))
            .expect("validation response");
            let payload = text_payload(&response);
            assert_eq!(payload.get("ok").and_then(Value::as_bool), Some(false));
            assert!(
                payload
                    .get("errors")
                    .and_then(Value::as_array)
                    .is_some_and(|errors| errors.iter().any(|error| {
                        error.as_str() == Some("stage_0_action_namespace_noncanonical")
                    }))
            );
        }
    }

    #[test]
    fn skill_validate_requires_every_action_to_be_a_canonical_string() {
        for action in [
            json!({"namespace": "remoteops", "method": "query"}),
            json!(["remoteops.query"]),
            Value::Null,
            json!(7),
            json!(true),
        ] {
            let response = handle_skill_validate_call(&json!({
                "mode": "execute",
                "skill_plan": {
                    "v": 1,
                    "skill_id": "typed-action-required",
                    "stages": [{"actions": [action]}],
                    "execplan": {
                        "required": true,
                        "append_tool": TOOL_EXECPLAN_APPEND
                    }
                }
            }))
            .expect("validation response");
            let payload = text_payload(&response);
            assert_eq!(payload.get("ok").and_then(Value::as_bool), Some(false));
            assert!(
                payload
                    .get("errors")
                    .and_then(Value::as_array)
                    .is_some_and(|errors| errors
                        .iter()
                        .any(|error| { error.as_str() == Some("stage_0_action_must_be_string") }))
            );
        }
    }

    #[test]
    fn capability_diff_exposes_only_the_canonical_remoteops_floor() {
        let catalog = capability_catalog_json();
        let remote = catalog
            .iter()
            .filter(|entry| {
                entry
                    .get("capability")
                    .and_then(Value::as_str)
                    .is_some_and(|capability| capability.contains("remote"))
            })
            .collect::<Vec<_>>();
        assert_eq!(remote.len(), 1);
        assert_eq!(
            remote[0].get("capability").and_then(Value::as_str),
            Some("remoteops.authenticated_transport.v1")
        );
        assert_eq!(
            remote[0].get("blocking_reason").and_then(Value::as_str),
            Some(REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE)
        );

        let response = handle_capability_diff_call(&json!({
            "required_capabilities": ["remoteops.authenticated_transport.v1"]
        }))
        .expect("capability diff");
        let payload = text_payload(&response);
        assert!(payload.get("remote_probe").is_none());
        assert_eq!(
            payload
                .pointer("/missing/0/blocking_reason")
                .and_then(Value::as_str),
            Some(REMOTEOPS_AUTHENTICATED_TRANSPORT_NOT_ACTIVE)
        );
    }
}
