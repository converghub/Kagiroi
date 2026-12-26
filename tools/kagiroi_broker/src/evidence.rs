//! Renderers for every record the authority-free flight publishes, with the
//! byte layout of the bash `printf` templates (or `json.dumps(...,
//! sort_keys=True, separators=(",", ":"))` where bash uses Python).
//!
//! Every record is `role`-scoped diagnostic evidence: `acceptance_eligible`
//! and `release_proof` are always false.

use crate::fsio::{canonical_json, json_escape};
use serde_json::{Value, json};

pub const CAPTURED_STDOUT_NOT_REQUIRED: &str = "{\"schema\":\"kagiroi.build_singleflight.captured_stdout.v1\",\"contract\":\"BuildSingleflightCapturedStdoutV1\",\"required\":false,\"path\":\"\",\"digest\":\"\",\"byte_len\":0,\"complete\":false,\"release_proof\":false}";
pub const CAPTURED_PRODUCER_NOT_REQUIRED: &str = "{\"schema\":\"kagiroi.build_singleflight.captured_stdout_producer.v1\",\"contract\":\"BuildSingleflightCapturedStdoutProducerV1\",\"required\":false,\"cargo_tool_identity\":{\"schema\":\"kagiroi.build_flight_broker.cargo_tool_identity.v1\",\"trusted\":false},\"cargo_tool_identity_digest\":\"\",\"singleflight_path\":\"\",\"singleflight_digest\":\"\",\"absolute_exec\":false,\"pre_execution_verified\":false,\"post_execution_verified\":false,\"complete\":false,\"release_proof\":false}";
pub const CAPTURED_TRANSACTION_NOT_REQUIRED: &str = "{\"schema\":\"kagiroi.build_flight_broker.captured_stdout_transaction.v2\",\"contract\":\"BuildFlightBrokerV1.CapturedStdoutTransactionV2\",\"required\":false,\"state\":\"not_applicable\",\"canonical_path\":\"\",\"immutable_payload_path\":\"\",\"immutable_payload_digest\":\"\",\"stage_path\":\"\",\"old_state\":{\"kind\":\"not_observed\"},\"rollback_anchor_path\":\"\",\"quarantine_path\":\"\",\"journal_path\":\"\",\"terminal_commit_path\":\"\",\"transaction_identity\":\"\",\"terminal_commit_digest\":\"\",\"staged_digest\":\"\",\"staged_byte_len\":0,\"published\":false,\"rollback_complete\":true,\"rollback_anchor_retained_until_terminal_commit\":false,\"rollback_anchor_cleanup_complete\":true,\"rollback_owner_evidence\":{\"contract\":\"BuildFlightBrokerV1.RollbackOwnerEvidenceV1\",\"state\":\"not_applicable\",\"process_custody_root\":\"\",\"terminal_path\":\"\",\"terminal_digest\":\"\",\"non_custody_cleanup_complete\":true,\"complete\":true,\"acceptance_eligible\":false,\"release_proof\":false},\"complete\":false,\"acceptance_eligible\":false,\"release_proof\":false}";
pub const CARGO_TOOL_UNTRUSTED: &str =
    "{\"schema\":\"kagiroi.build_flight_broker.cargo_tool_identity.v1\",\"trusted\":false}";
pub const SECRET_AUTHORITY_ABSENT: &str = "{\"acceptance_eligible\":false,\"authority_free_build\":true,\"build_script_projection\":false,\"cargo_projection\":false,\"content_sha256_persisted\":false,\"contract\":\"remoteops.secret_file_authority.v1\",\"delegation_scope\":\"not_applicable\",\"exact_runtime_consumer\":\"not_applicable\",\"identity_in_semantic_flight\":false,\"joiner_projection\":false,\"linker_projection\":false,\"owner_projection\":\"not_applicable\",\"present\":false,\"projection_contract\":\"not_applicable\",\"projection_eligible\":false,\"queued_projection\":false,\"raw_secret_present\":false,\"release_proof\":false,\"rustc_projection\":false,\"secret_identity\":\"\",\"secret_reference_key\":\"KAGIROI_REMOTE_OPS_TOKEN_FILE\",\"singleflight_projection\":false,\"token_path_persisted\":false,\"validated\":false}";
const QEMU_NOT_APPLICABLE: &str = "{\"required\":false,\"contract\":\"not_applicable\"}";

/// Text of a byte string inside a JSON literal (bash `json_escape`).
pub fn text(bytes: &[u8]) -> String {
    json_escape(&String::from_utf8_lossy(bytes))
}

fn bool_text(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn command_array(command: &[Vec<u8>]) -> String {
    let mut out = String::from("[");
    for (index, item) in command.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&text(item));
        out.push('"');
    }
    out.push(']');
    out
}

/// Per-flight identity shared by every receipt.
#[derive(Debug, Clone)]
pub struct FlightIdentity {
    pub action_id: String,
    pub invocation_digest: String,
    pub semantic_env_digest: String,
    pub execution_class: String,
    pub worktree_identity: String,
    pub scope_digest: String,
    pub git_common_identity: String,
    /// Canonical `semantic_env_contract_json`.
    pub semantic_env_json: String,
    pub source_before: String,
    pub command: Vec<Vec<u8>>,
}

/// The three captured-stdout JSON strings, as currently held by bash.
#[derive(Debug, Clone)]
pub struct CaptureJson {
    pub stdout: String,
    pub producer: String,
    pub transaction: String,
}

impl Default for CaptureJson {
    fn default() -> Self {
        CaptureJson {
            stdout: CAPTURED_STDOUT_NOT_REQUIRED.to_string(),
            producer: CAPTURED_PRODUCER_NOT_REQUIRED.to_string(),
            transaction: CAPTURED_TRANSACTION_NOT_REQUIRED.to_string(),
        }
    }
}

/// `scheduler_wait_v1`.
#[derive(Debug, Clone)]
pub struct SchedulerWait {
    pub flight_id: String,
    pub owner_pid: i64,
    pub owner_epoch: u64,
    pub owner_nonce: String,
    pub last_observed_owner_state: String,
    pub terminal_frontier_observed: bool,
    pub terminal_complete_queue_reentry_observed: bool,
    pub terminal_complete_successor_requeue_completed: bool,
    pub owner_liveness: String,
    pub wait_phase: String,
    pub deadline_kind: String,
    pub recovery_attempted: bool,
    pub recovery_complete: bool,
}

impl Default for SchedulerWait {
    fn default() -> Self {
        SchedulerWait {
            flight_id: "not_applicable".into(),
            owner_pid: 0,
            owner_epoch: 0,
            owner_nonce: "none".into(),
            last_observed_owner_state: "not_observed".into(),
            terminal_frontier_observed: false,
            terminal_complete_queue_reentry_observed: false,
            terminal_complete_successor_requeue_completed: false,
            owner_liveness: "not_observed".into(),
            wait_phase: "scheduler_queue".into(),
            deadline_kind: "monotonic_queue_budget".into(),
            recovery_attempted: false,
            recovery_complete: false,
        }
    }
}

/// Request timing facts (`preflight_ms`, queue start, ownership/join).
#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    pub preflight_ms: u64,
    pub queue_started_mono_ms: u64,
    pub owner_acquired_mono_ms: u64,
    pub join_detected_mono_ms: u64,
}

/// Diagnostic phase timing of one native owner, rendered as
/// `execution.phase_timing_v1` of its BuildFlightBrokerV1 result (plan
/// §12.29). Monotonic milliseconds; `None` for a phase the owner did not
/// reach. Nothing reads it back: no verdict, adoption, recovery, reader or
/// acceptance depends on it, and bash renders no such field. The result
/// bytes are fixed before publication, so the publication chain, the
/// retirement and the process exit after the render are not in it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhaseTiming {
    /// Request start -> this render.
    pub render_elapsed_ms: u64,
    /// The unguarded-process scan (`ps` snapshot and scanner).
    pub guard_scan_ms: Option<u64>,
    /// Owner acquisition -> the wrapped command executed (exact grant).
    pub launch_ms: Option<u64>,
    /// Executed -> the leader's exit observed (`waitid` with `WNOWAIT`).
    pub child_ms: Option<u64>,
    /// Exit observed -> session drained and leader reaped.
    pub drain_ms: Option<u64>,
    /// Supervision finished -> this render.
    pub post_child_ms: Option<u64>,
    /// `fsio::sync_file` calls of this process before this render.
    pub durable_sync_count: u64,
    /// Their total duration.
    pub durable_sync_ms: u64,
    /// They were plain `fsync`s of a test process
    /// (`fsio::SyncStrength::PlainFsyncTestOnly`), rendered as
    /// `"durable_sync":"plain_fsync_test_only"`; a production owner renders
    /// no such field.
    pub plain_fsync_test_only: bool,
}

impl PhaseTiming {
    fn json(&self) -> String {
        let ms = |value: Option<u64>| value.map_or_else(|| "null".to_string(), |v| v.to_string());
        let weakened = if self.plain_fsync_test_only {
            ",\"durable_sync\":\"plain_fsync_test_only\""
        } else {
            ""
        };
        format!(
            "{{\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"clock\":\"monotonic_ms\",\"render_elapsed_ms\":{},\"guard_scan_ms\":{},\"launch_ms\":{},\"child_ms\":{},\"drain_ms\":{},\"post_child_ms\":{},\"durable_sync_count\":{},\"durable_sync_ms\":{}{weakened}}}",
            self.render_elapsed_ms,
            ms(self.guard_scan_ms),
            ms(self.launch_ms),
            ms(self.child_ms),
            ms(self.drain_ms),
            ms(self.post_child_ms),
            self.durable_sync_count,
            self.durable_sync_ms
        )
    }
}

/// Arguments of `render_broker_receipt`.
#[derive(Debug, Clone)]
pub struct ReceiptArgs {
    pub role: String,
    pub status: String,
    pub blocked: bool,
    pub reason: String,
    pub exit_code: i32,
    pub epoch: u64,
    pub owner_pid: i64,
    pub owner_nonce: String,
    pub source_after: String,
    pub source_stable: bool,
    pub child_path: String,
    pub child_digest: String,
    pub child_verified: bool,
    pub wrapper_exit: Option<i32>,
    pub owner_terminal_path: String,
    pub owner_terminal_digest: String,
    pub owner_adoption_snapshot_digest: String,
    pub stale_recovered: bool,
    pub wait_ms: u64,
}

/// Fields bash fills from owner-scoped globals.
#[derive(Debug, Clone, Default)]
pub struct OwnerScope {
    /// `docgen_stage_publish_receipt` (set only once a lease is owned).
    pub docgen_stage_publish_path: String,
    pub docgen: crate::docgen::Evidence,
    pub devcycle: crate::devcycle::Evidence,
    /// The native diagnostic `execution.publication_failure_v1`, set only for
    /// the owner's receipt after its publication chain failed. `None`
    /// renders the bash bytes.
    pub publication_failure: Option<crate::publication_failure::PublicationFailure>,
}

impl OwnerScope {
    pub fn source_transition(&self) -> &Value {
        if self.devcycle.parent["required"] == true {
            &self.devcycle.transition
        } else {
            &self.docgen.transition
        }
    }
}

/// `render_broker_receipt`. `phase` adds the native diagnostic
/// `execution.phase_timing_v1`; `None` renders the bash bytes.
#[allow(clippy::too_many_arguments)]
pub fn broker_receipt(
    identity: &FlightIdentity,
    capture: &CaptureJson,
    wait: &SchedulerWait,
    timing: &Timing,
    owner: &OwnerScope,
    args: &ReceiptArgs,
    phase: Option<&PhaseTiming>,
    generated_at: &str,
) -> Vec<u8> {
    let mut out = String::new();
    let push = |out: &mut String, line: String| {
        out.push_str(&line);
        out.push('\n');
    };
    push(&mut out, "{".into());
    push(
        &mut out,
        "  \"schema\":\"kagiroi.build_flight_broker.v1\",".into(),
    );
    push(&mut out, "  \"contract\":\"BuildFlightBrokerV1\",".into());
    push(&mut out, format!("  \"generatedAt\":\"{generated_at}\","));
    push(
        &mut out,
        format!("  \"status\":\"{}\",", json_escape(&args.status)),
    );
    push(
        &mut out,
        format!("  \"blocked\":{},", bool_text(args.blocked)),
    );
    push(
        &mut out,
        format!("  \"blocking_reason\":\"{}\",", json_escape(&args.reason)),
    );
    push(
        &mut out,
        "  \"verdict_scope\":\"local_development_cycle\",".into(),
    );
    push(&mut out, "  \"acceptance_eligible\":false,".into());
    push(&mut out, "  \"release_proof\":false,".into());
    push(
        &mut out,
        format!(
            "  \"action_identity\":{{\"algorithm\":\"sha256\",\"digest\":\"{}\",\"invocation_digest\":\"{}\",\"semantic_env_digest\":\"{}\",\"semantic_env_in_identity\":true,\"execution_class\":\"{}\",\"execution_class_in_identity\":true,\"qemu_guest_projection_digest\":\"\",\"qemu_guest_projection_in_identity\":false,\"secret_authority_in_identity\":false,\"worktree_identity_digest\":\"{}\",\"worktree_identity_in_action\":true,\"captured_stdout_in_identity\":true,\"captured_stdout_producer_in_identity\":true,\"raw_argv_persisted\":false,\"sensitive_argv_in_identity\":false}},",
            identity.action_id,
            identity.invocation_digest,
            identity.semantic_env_digest,
            identity.execution_class,
            identity.worktree_identity
        ),
    );
    push(
        &mut out,
        format!(
            "  \"docgen_cargo_tool_identity\":{},",
            canonical_json(&owner.docgen.tool)
        ),
    );
    push(
        &mut out,
        format!(
            "  \"remote_ops_exact_consumer\":{{\"eligible\":false,\"kind\":\"not_applicable\",\"authority_free_build\":true,\"singleflight_fd_inheritance\":false,\"cargo_fd_inheritance\":false,\"tool_identity\":{CARGO_TOOL_UNTRUSTED}}},"
        ),
    );
    push(
        &mut out,
        "  \"remote_ops_exact_consumer_grant\":{\"verified\":false,\"terminal_valid\":false,\"terminal_status\":\"not_applicable\",\"blocking_reason\":\"not_applicable\",\"projection_state\":\"not_applicable\",\"cleanup_valid\":true,\"server_exit_code\":0,\"result_path\":\"\",\"result_digest\":\"\",\"exec_pid\":0,\"cancellation_requested\":false,\"cancellation_authenticated\":false,\"cancellation_reason\":\"not_applicable\",\"acceptance_eligible\":false,\"release_proof\":false},".into(),
    );
    push(
        &mut out,
        format!("  \"secret_authority\":{SECRET_AUTHORITY_ABSENT},"),
    );
    push(
        &mut out,
        format!(
            "  \"request_metadata\":{{\"scope_digest\":\"{}\",\"scope_in_action_identity\":false,\"git_common_identity_digest\":\"{}\",\"shared_coordination_state\":true,\"execution_class\":\"{}\",\"execution_class_in_action_identity\":true,\"qemu_guest_contained_local_actual\":{QEMU_NOT_APPLICABLE},\"qemu_guest_consumer_failure\":{QEMU_NOT_APPLICABLE},\"semantic_env\":{},\"scheduler_wait_v1\":{{\"flight_id\":\"{}\",\"owner_pid\":{},\"owner_epoch\":{},\"owner_nonce\":\"{}\",\"last_observed_owner_state\":\"{}\",\"terminal_frontier_observed\":{},\"terminal_complete_queue_reentry_observed\":{},\"terminal_complete_successor_requeue_completed\":{},\"owner_liveness\":\"{}\",\"wait_phase\":\"{}\",\"deadline_kind\":\"{}\",\"recovery_attempted\":{},\"recovery_complete\":{}}}}},",
            identity.scope_digest,
            identity.git_common_identity,
            identity.execution_class,
            identity.semantic_env_json,
            wait.flight_id,
            wait.owner_pid,
            wait.owner_epoch,
            json_escape(&wait.owner_nonce),
            json_escape(&wait.last_observed_owner_state),
            bool_text(wait.terminal_frontier_observed),
            bool_text(wait.terminal_complete_queue_reentry_observed),
            bool_text(wait.terminal_complete_successor_requeue_completed),
            json_escape(&wait.owner_liveness),
            json_escape(&wait.wait_phase),
            json_escape(&wait.deadline_kind),
            bool_text(wait.recovery_attempted),
            bool_text(wait.recovery_complete)
        ),
    );
    let unchanged = args.source_after == identity.source_before;
    push(
        &mut out,
        format!(
            "  \"source_generation\":{{\"algorithm\":\"sha256\",\"before\":\"{}\",\"after\":\"{}\",\"unchanged\":{},\"stable\":{},\"continuity_accepted\":{}}},",
            identity.source_before,
            args.source_after,
            bool_text(unchanged),
            bool_text(args.source_stable),
            bool_text(args.source_stable)
        ),
    );
    push(
        &mut out,
        format!(
            "  \"authorized_source_transition\":{},",
            canonical_json(owner.source_transition())
        ),
    );
    let mut stage = owner.docgen.stage.clone();
    if stage["path"] == "" {
        stage["path"] = json!(owner.docgen_stage_publish_path);
    }
    push(
        &mut out,
        format!("  \"docgen_stage_publish\":{},", canonical_json(&stage)),
    );
    push(
        &mut out,
        format!(
            "  \"development_cycle_parent_observation\":{{\"required\":{},\"accepted\":false,\"path\":\"{}\",\"digest\":\"{}\"}},",
            owner.devcycle.parent["required"],
            json_escape(owner.devcycle.parent["path"].as_str().unwrap_or("")),
            json_escape(owner.devcycle.parent["digest"].as_str().unwrap_or(""))
        ),
    );
    // The V1 record is shared with readers of older receipts.
    push(&mut out, r#"  "feedback_only_broker_observation":{"required":false,"accepted":false,"path":"","digest":""},"#.to_string());
    push(
        &mut out,
        format!(
            "  \"lease\":{{\"epoch\":{},\"owner_pid\":{},\"owner_nonce\":\"{}\",\"fenced\":true}},",
            args.epoch, args.owner_pid, args.owner_nonce
        ),
    );
    let preflight = timing.preflight_ms as i64;
    let wait_ms = args.wait_ms as i64;
    let mut queue_wait = (wait_ms - preflight).max(0);
    let mut join_wait = "null".to_string();
    if args.role == "owner" && timing.owner_acquired_mono_ms > 0 {
        queue_wait = timing.owner_acquired_mono_ms as i64 - timing.queue_started_mono_ms as i64;
    } else if args.role == "joiner" && timing.join_detected_mono_ms > 0 {
        queue_wait = timing.join_detected_mono_ms as i64 - timing.queue_started_mono_ms as i64;
        join_wait = (wait_ms - preflight - queue_wait).max(0).to_string();
    }
    let wrapper = args
        .wrapper_exit
        .map_or_else(|| "null".to_string(), |code| code.to_string());
    let phase = phase.map_or_else(String::new, |phase| {
        format!(",\"phase_timing_v1\":{}", phase.json())
    });
    let publication_failure = owner
        .publication_failure
        .as_ref()
        .map_or_else(String::new, |failure| {
            format!(",\"publication_failure_v1\":{}", failure.json())
        });
    push(
        &mut out,
        format!(
            "  \"execution\":{{\"role\":\"{}\",\"pid\":{},\"preflight_ms\":{},\"queue_wait_ms\":{},\"join_wait_ms\":{},\"request_elapsed_ms\":{},\"wrapper_exit_code\":{},\"exit_code\":{}{phase}{publication_failure}}},",
            args.role,
            std::process::id(),
            preflight,
            queue_wait,
            join_wait,
            wait_ms,
            wrapper,
            args.exit_code
        ),
    );
    push(
        &mut out,
        format!(
            "  \"artifact_writer\":{{\"required\":{},\"path_digest\":\"{}\",\"lease_bound\":{}}},",
            owner.devcycle.writer["required"],
            json_escape(owner.devcycle.writer["path_digest"].as_str().unwrap_or("")),
            owner.devcycle.writer["lease_bound"]
        ),
    );
    push(
        &mut out,
        format!("  \"command\":{},", command_array(&identity.command)),
    );
    push(
        &mut out,
        "  \"command_redaction_v1\":{\"strategy\":\"sensitive-argv-v1\",\"applied\":false},".into(),
    );
    push(
        &mut out,
        format!("  \"captured_stdout_v1\":{},", capture.stdout),
    );
    push(
        &mut out,
        format!("  \"captured_stdout_producer_v1\":{},", capture.producer),
    );
    push(
        &mut out,
        format!(
            "  \"captured_stdout_transaction_v2\":{},",
            capture.transaction
        ),
    );
    push(
        &mut out,
        format!(
            "  \"child_receipt\":{{\"path\":\"{}\",\"digest\":\"{}\",\"verified\":{}}},",
            json_escape(&args.child_path),
            args.child_digest,
            bool_text(args.child_verified)
        ),
    );
    push(
        &mut out,
        format!(
            "  \"owner_terminal\":{{\"path\":\"{}\",\"digest\":\"{}\",\"adoption_snapshot_digest\":\"{}\"}},",
            json_escape(&args.owner_terminal_path),
            args.owner_terminal_digest,
            args.owner_adoption_snapshot_digest
        ),
    );
    push(
        &mut out,
        format!(
            "  \"stale_owner_recovered\":{},",
            bool_text(args.stale_recovered)
        ),
    );
    push(&mut out, "  \"publication_complete\":false".into());
    push(&mut out, "}".into());
    out.into_bytes()
}

/// The preflight rejection receipt (BuildFlightBrokerV1, role rejected).
pub fn rejection_receipt(
    identity: &FlightIdentity,
    capture: &CaptureJson,
    reason: &str,
    exit_code: i32,
    preflight_ms: u64,
    generated_at: &str,
) -> Vec<u8> {
    let mut out = String::new();
    let mut push = |line: String| {
        out.push_str(&line);
        out.push('\n');
    };
    push("{".into());
    push("  \"schema\":\"kagiroi.build_flight_broker.v1\",".into());
    push("  \"contract\":\"BuildFlightBrokerV1\",".into());
    push(format!("  \"generatedAt\":\"{generated_at}\","));
    push("  \"status\":\"awaiting_review\",".into());
    push("  \"blocked\":true,".into());
    push(format!("  \"blocking_reason\":\"{reason}\","));
    push("  \"verdict_scope\":\"local_development_cycle\",".into());
    push("  \"acceptance_eligible\":false,".into());
    push("  \"release_proof\":false,".into());
    push(format!(
        "  \"action_identity\":{{\"algorithm\":\"sha256\",\"digest\":\"{}\",\"invocation_digest\":\"{}\",\"semantic_env_digest\":\"{}\",\"semantic_env_in_identity\":true,\"execution_class\":\"{}\",\"execution_class_in_identity\":true,\"qemu_guest_projection_digest\":\"\",\"qemu_guest_projection_in_identity\":false,\"secret_authority_in_identity\":false,\"worktree_identity_digest\":\"{}\",\"worktree_identity_in_action\":true,\"captured_stdout_in_identity\":true,\"captured_stdout_producer_in_identity\":true,\"raw_argv_persisted\":false,\"sensitive_argv_in_identity\":false}},",
        identity.action_id,
        identity.invocation_digest,
        identity.semantic_env_digest,
        identity.execution_class,
        identity.worktree_identity
    ));
    push(format!(
        "  \"docgen_cargo_tool_identity\":{CARGO_TOOL_UNTRUSTED},"
    ));
    push(format!(
        "  \"remote_ops_exact_consumer\":{{\"eligible\":false,\"kind\":\"not_applicable\",\"authority_free_build\":true,\"singleflight_fd_inheritance\":false,\"cargo_fd_inheritance\":false,\"tool_identity\":{CARGO_TOOL_UNTRUSTED}}},"
    ));
    push("  \"remote_ops_exact_consumer_grant\":{\"verified\":false,\"terminal_valid\":false,\"terminal_status\":\"not_applicable\",\"blocking_reason\":\"not_applicable\",\"projection_state\":\"not_applicable\",\"cleanup_valid\":true,\"server_exit_code\":null,\"result_path\":\"\",\"result_digest\":\"\",\"exec_pid\":0,\"cancellation_requested\":false,\"cancellation_authenticated\":false,\"cancellation_reason\":\"not_applicable\",\"acceptance_eligible\":false,\"release_proof\":false},".into());
    push(format!("  \"secret_authority\":{SECRET_AUTHORITY_ABSENT},"));
    push(format!(
        "  \"request_metadata\":{{\"scope_digest\":\"{}\",\"scope_in_action_identity\":false,\"git_common_identity_digest\":\"{}\",\"shared_coordination_state\":true,\"execution_class\":\"{}\",\"execution_class_in_action_identity\":true,\"qemu_guest_contained_local_actual\":{QEMU_NOT_APPLICABLE},\"qemu_guest_consumer_failure\":{QEMU_NOT_APPLICABLE},\"semantic_env\":{}}},",
        identity.scope_digest,
        identity.git_common_identity,
        identity.execution_class,
        identity.semantic_env_json
    ));
    push(format!(
        "  \"source_generation\":{{\"algorithm\":\"sha256\",\"before\":\"{0}\",\"after\":\"{0}\",\"stable\":true}},",
        identity.source_before
    ));
    push(
        "  \"lease\":{\"epoch\":0,\"owner_pid\":0,\"owner_nonce\":\"none\",\"fenced\":false},"
            .into(),
    );
    push(format!(
        "  \"execution\":{{\"role\":\"rejected\",\"pid\":{},\"preflight_ms\":{preflight_ms},\"queue_wait_ms\":0,\"join_wait_ms\":null,\"request_elapsed_ms\":{preflight_ms},\"wrapper_exit_code\":{exit_code},\"exit_code\":{exit_code}}},",
        std::process::id()
    ));
    push(format!(
        "  \"command\":{},",
        command_array(&identity.command)
    ));
    push("  \"command_redaction_v1\":{\"strategy\":\"sensitive-argv-v1\",\"applied\":false,\"execution_rejected\":true,\"remediation\":\"pass credentials through a protected file reference\"},".into());
    push(format!("  \"captured_stdout_v1\":{},", capture.stdout));
    push(format!(
        "  \"captured_stdout_producer_v1\":{},",
        capture.producer
    ));
    push(format!(
        "  \"captured_stdout_transaction_v2\":{},",
        capture.transaction
    ));
    push("  \"child_receipt\":{\"path\":\"\",\"digest\":\"\",\"verified\":false},".into());
    push(
        "  \"owner_terminal\":{\"path\":\"\",\"digest\":\"\",\"adoption_snapshot_digest\":\"\"},"
            .into(),
    );
    push("  \"stale_owner_recovered\":false,".into());
    push("  \"publication_complete\":false".into());
    push("}".into());
    out.into_bytes()
}

/// `emit_request_terminal` / `emit_preflight_rejected_terminal` payload.
#[derive(Debug, Clone)]
pub struct RequestTerminal {
    pub role: String,
    pub action_id: String,
    pub source_generation: String,
    pub epoch: u64,
    pub nonce: String,
    pub diagnostic: Option<(String, String)>,
    pub adopted: Option<(String, String)>,
    pub status: String,
    pub blocked: bool,
    pub reason: String,
    pub exit_code: i32,
}

pub fn request_terminal(terminal: &RequestTerminal) -> Vec<u8> {
    let diagnostics = match &terminal.diagnostic {
        Some((path, digest)) => format!(
            "[{{\"path\":\"{}\",\"digest\":\"{digest}\",\"acceptance_eligible\":false,\"release_proof\":false}}]",
            json_escape(path)
        ),
        None => "[]".into(),
    };
    let adopted = match &terminal.adopted {
        Some((path, digest)) => format!(
            "{{\"required\":true,\"path\":\"{}\",\"digest\":\"{digest}\"}}",
            json_escape(path)
        ),
        None => "{\"required\":false,\"path\":\"\",\"digest\":\"\"}".into(),
    };
    format!(
        "{{\"schema\":\"kagiroi.build_flight_broker.terminal.v2\",\"contract\":\"BuildFlightBrokerTerminalV2\",\"role\":\"{}\",\"action_id\":\"{}\",\"source_generation\":\"{}\",\"lease_epoch\":{},\"owner_nonce\":\"{}\",\"owner_artifacts\":{{\"required\":false,\"result_path\":\"\",\"result_digest\":\"\",\"publication_path\":\"\",\"publication_digest\":\"\"}},\"adopted_owner_terminal\":{adopted},\"diagnostics\":{diagnostics},\"snapshot_manifest\":{{\"required\":false,\"path\":\"\",\"digest\":\"\"}},\"captured_stdout_control_terminal\":{{\"required\":false,\"path\":\"\",\"digest\":\"\",\"transaction_identity\":\"\"}},\"wrapper_capsule_custody\":{{\"required\":false,\"terminal_path\":\"\",\"terminal_digest\":\"\"}},\"process_custody\":{{\"required\":false,\"terminal_path\":\"\",\"terminal_digest\":\"\"}},\"verdict\":{{\"status\":\"{}\",\"blocked\":{},\"blocking_reason\":\"{}\",\"exit_code\":{},\"acceptance_eligible\":false}},\"complete\":true,\"acceptance_eligible\":false,\"release_proof\":false}}\n",
        terminal.role,
        terminal.action_id,
        terminal.source_generation,
        terminal.epoch,
        json_escape(&terminal.nonce),
        json_escape(&terminal.status),
        bool_text(terminal.blocked),
        json_escape(&terminal.reason),
        terminal.exit_code
    )
    .into_bytes()
}

/// `write_flight_publication` (BuildFlightBrokerPublicationV2).
pub struct Publication<'a> {
    pub snapshot: Option<&'a Value>,
    pub action_id: &'a str,
    pub source_generation: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub result_path: &'a str,
    pub result_digest_hex: &'a str,
    pub terminal_path: &'a str,
    pub transition: &'a Value,
}

pub fn publication(value: &Publication<'_>) -> Vec<u8> {
    let snapshot_required = value.snapshot.is_some();
    let snapshot_path = value
        .snapshot
        .and_then(|v| v["path"].as_str())
        .unwrap_or("");
    let snapshot_digest = value
        .snapshot
        .and_then(|v| v["digest"].as_str())
        .unwrap_or("");
    format!(
        "{{\"schema\":\"kagiroi.build_flight_broker.publication.v2\",\"contract\":\"BuildFlightBrokerPublicationV2\",\"role\":\"provisional\",\"action_id\":\"{}\",\"source_generation\":\"{}\",\"authorized_transition_contract\":\"{}\",\"authorized_transition_digest\":\"{}\",\"lease_epoch\":{},\"owner_nonce\":\"{}\",\"result_path\":\"{}\",\"result_digest\":\"sha256:{}\",\"snapshot_required\":{snapshot_required},\"snapshot_manifest_path\":\"{}\",\"snapshot_manifest_digest\":\"{}\",\"terminal_path\":\"{}\",\"complete\":false,\"acceptance_eligible\":false,\"release_proof\":false}}\n",
        value.action_id,
        value.source_generation,
        json_escape(value.transition["contract"].as_str().unwrap_or("not_applicable")),
        json_escape(value.transition["receipt_digest"].as_str().unwrap_or("")),
        value.epoch,
        value.nonce,
        json_escape(value.result_path),
        value.result_digest_hex,
        json_escape(snapshot_path),
        json_escape(snapshot_digest),
        json_escape(value.terminal_path)
    )
    .into_bytes()
}

/// Owner TerminalV2 (`materialize_owner_terminal_from_active`).
pub struct OwnerTerminal<'a> {
    pub snapshot: Option<&'a Value>,
    pub capture_references: Option<(&'a Value, &'a Value)>,
    pub action_id: &'a str,
    pub source_generation: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub result_path: &'a str,
    pub result_digest: &'a str,
    pub publication_path: &'a str,
    pub publication_digest: &'a str,
    pub diagnostics: Vec<(String, String)>,
    pub custody_terminal_path: &'a str,
    pub custody_terminal_digest: &'a str,
    pub status: &'a str,
    pub blocked: bool,
    pub reason: &'a str,
    pub exit_code: i32,
}

pub fn owner_terminal(value: &OwnerTerminal<'_>) -> Vec<u8> {
    let diagnostics: Vec<Value> = value
        .diagnostics
        .iter()
        .map(|(path, digest)| {
            json!({"path": path, "digest": digest, "acceptance_eligible": false, "release_proof": false})
        })
        .collect();
    let mut terminal = json!({
        "schema": "kagiroi.build_flight_broker.terminal.v2",
        "contract": "BuildFlightBrokerTerminalV2",
        "role": "owner",
        "action_id": value.action_id,
        "source_generation": value.source_generation,
        "lease_epoch": value.epoch,
        "owner_nonce": value.nonce,
        "owner_artifacts": {
            "required": true,
            "result_path": value.result_path,
            "result_digest": value.result_digest,
            "publication_path": value.publication_path,
            "publication_digest": value.publication_digest,
        },
        "adopted_owner_terminal": {"required": false, "path": "", "digest": ""},
        "diagnostics": diagnostics,
        "snapshot_manifest": {"required": false, "path": "", "digest": ""},
        "captured_stdout_control_terminal": {
            "required": false, "path": "", "digest": "", "transaction_identity": "",
        },
        "wrapper_capsule_custody": {"required": false, "terminal_path": "", "terminal_digest": ""},
        "process_custody": {
            "required": true,
            "terminal_path": value.custody_terminal_path,
            "terminal_digest": value.custody_terminal_digest,
        },
        "verdict": {
            "status": value.status,
            "blocked": value.blocked,
            "blocking_reason": value.reason,
            "exit_code": value.exit_code,
            "acceptance_eligible": false,
        },
        "complete": true,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    if let Some((capture, capsule)) = value.capture_references {
        terminal["captured_stdout_control_terminal"] = capture.clone();
        terminal["wrapper_capsule_custody"] = capsule.clone();
    }
    if let Some(snapshot) = value.snapshot {
        terminal["snapshot_manifest"] = snapshot.clone();
    }
    let mut payload = canonical_json(&terminal).into_bytes();
    payload.push(b'\n');
    payload
}

/// NativeSamePosixSessionDiagnosticV1 of a successful owner.
pub struct NativeDiagnostic<'a> {
    pub platform: &'a str,
    pub replacement_contract: &'a str,
    pub execution_class: &'a str,
    pub action_id: &'a str,
    pub epoch: u64,
    pub nonce: &'a str,
    pub custody_terminal_path: &'a str,
    pub custody_terminal_digest: &'a str,
}

pub fn native_diagnostic(value: &NativeDiagnostic<'_>) -> Vec<u8> {
    let diagnostic = json!({
        "schema": "kagiroi.build_flight_broker.native_execution_diagnostic.v1",
        "contract": "NativeSamePosixSessionDiagnosticV1",
        "role": "diagnostic_fallback",
        "platform": value.platform,
        "execution_backend": "native_same_posix_session",
        "containment_scope": "same_posix_session",
        "execution_class": value.execution_class,
        "descendant_lifetime_complete": false,
        "escape_observation_complete": false,
        "non_eligibility_reason": "native_same_posix_session_not_os_containment",
        "current_caller": "BuildFlightBrokerV1.BuildSingleflightV1",
        "replacement_contract": value.replacement_contract,
        "action_id": value.action_id,
        "lease_epoch": value.epoch,
        "owner_nonce": value.nonce,
        "process_custody_terminal_path": value.custody_terminal_path,
        "process_custody_terminal_digest": value.custody_terminal_digest,
        "complete": true,
        "acceptance_eligible": false,
        "local_acceptance_eligible": false,
        "governed_conversion_input_eligible": false,
        "release_proof": false,
    });
    let mut payload = canonical_json(&diagnostic).into_bytes();
    payload.push(b'\n');
    payload
}

/// `write_flight_meta`.
pub fn flight_meta(
    pid: u32,
    pid_identity: &str,
    epoch: u64,
    nonce: &str,
    action_id: &str,
    source: &str,
) -> Vec<u8> {
    format!(
        "{{\n  \"schema\":\"kagiroi.build_flight_broker.flight.v1\",\n  \"status\":\"running\",\n  \"pid\":{pid},\n  \"pid_identity\":\"{pid_identity}\",\n  \"lease_epoch\":{epoch},\n  \"owner_nonce\":\"{nonce}\",\n  \"action_id\":\"{action_id}\",\n  \"source_generation\":\"{source}\"\n}}\n"
    )
    .into_bytes()
}

/// `kagiroi.build_flight_broker.child_receipt_set.v1`.
pub fn child_receipt_set(scope: &str, paths: &[String]) -> Vec<u8> {
    let value = json!({
        "schema": "kagiroi.build_flight_broker.child_receipt_set.v1",
        "scope": scope,
        "paths": paths,
        "terminal": true,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let mut payload = canonical_json(&value).into_bytes();
    payload.push(b'\n');
    payload
}

/// `publish_invalid_active_diagnostic` record.
pub fn active_invalid(reason: &str, active_path: &str, digest: &str, preserved: bool) -> Vec<u8> {
    format!(
        "{{\"schema\":\"kagiroi.build_flight_broker.active_invalid.v2\",\"status\":\"awaiting_review\",\"blocked\":true,\"blocking_reason\":\"{reason}\",\"active_path\":\"{}\",\"active_digest\":\"{digest}\",\"active_preserved\":{},\"acceptance_eligible\":false,\"release_proof\":false}}\n",
        json_escape(active_path),
        bool_text(preserved)
    )
    .into_bytes()
}

/// The rejection of a DevelopmentCycle whose current pointer cannot be read.
pub fn pointer_rejection(reason: &str, exit_code: i32, detail: &Value) -> Vec<u8> {
    let value = json!({
        "schema": "kagiroi.build_flight_broker.development_pointer_rejection.v1",
        "status": "awaiting_review",
        "blocked": true,
        "blocking_reason": reason,
        "exit_code": exit_code,
        "detail": detail,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
    });
    format!("{}\n", crate::fsio::canonical_json(&value)).into_bytes()
}

/// `kagiroi.build_singleflight.shared_repository_lock.v1` meta record.
pub fn singleflight_lock_meta(pid: u32, token: &str, scope: &str, evidence: &str) -> Vec<u8> {
    format!(
        "{{\"schema\":\"kagiroi.build_singleflight.shared_repository_lock.v1\",\"pid\":{pid},\"owner_token\":\"{token}\",\"scope\":\"{}\",\"evidence\":\"{}\"}}\n",
        json_escape(scope),
        json_escape(evidence)
    )
    .into_bytes()
}

/// `active-retirement.pending.json` payload.
pub fn retirement_pending(
    epoch: u64,
    nonce: &str,
    pid: i64,
    pid_identity: &str,
    action: &str,
    active_digest: &str,
    retirement_path: &str,
) -> Vec<u8> {
    let value = json!({
        "schema": "kagiroi.build_flight_broker.active_retirement_pending.v1",
        "contract": "BuildFlightBrokerV1.ActiveRetirementPendingV1",
        "lease_epoch": epoch,
        "owner_nonce": nonce,
        "owner_pid": pid,
        "owner_pid_identity": pid_identity,
        "action_id": action,
        "active_digest": active_digest,
        "retirement_path": retirement_path,
        "active_parent_fsync_pending": true,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let mut payload = canonical_json(&value).into_bytes();
    payload.push(b'\n');
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity() -> FlightIdentity {
        FlightIdentity {
            action_id: "a".repeat(64),
            invocation_digest: "i".repeat(64),
            semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
            execution_class: "authority-free-local-diagnostic".into(),
            worktree_identity: "w".repeat(64),
            scope_digest: "s".repeat(64),
            git_common_identity: "g".repeat(64),
            semantic_env_json: "{\"valid\":true}".into(),
            source_before: "b".repeat(64),
            command: vec![b"cargo".to_vec(), b"x\"y".to_vec()],
        }
    }

    #[test]
    fn receipts_parse_as_json_with_bash_fields() {
        let args = ReceiptArgs {
            role: "owner".into(),
            status: "done".into(),
            blocked: false,
            reason: "not_applicable".into(),
            exit_code: 0,
            epoch: 1,
            owner_pid: 9,
            owner_nonce: "n".repeat(64),
            source_after: "b".repeat(64),
            source_stable: true,
            child_path: "/c".into(),
            child_digest: "d".repeat(64),
            child_verified: true,
            wrapper_exit: Some(0),
            owner_terminal_path: String::new(),
            owner_terminal_digest: String::new(),
            owner_adoption_snapshot_digest: String::new(),
            stale_recovered: false,
            wait_ms: 10,
        };
        let payload = broker_receipt(
            &identity(),
            &CaptureJson::default(),
            &SchedulerWait::default(),
            &Timing::default(),
            &OwnerScope::default(),
            &args,
            None,
            "2026-10-25T00:00:00Z",
        );
        let value: Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(value["command"][1], "x\"y");
        assert_eq!(value["source_generation"]["unchanged"], true);
        assert_eq!(value["execution"]["join_wait_ms"], Value::Null);
        assert!(value["execution"].get("phase_timing_v1").is_none());
        assert_eq!(value["request_metadata"]["semantic_env"]["valid"], true);
        // The native diagnostic phase timing only extends `execution`; every
        // other byte stays the bash rendering.
        let phase = PhaseTiming {
            render_elapsed_ms: 900,
            guard_scan_ms: Some(30),
            launch_ms: Some(140),
            child_ms: Some(150),
            drain_ms: Some(2),
            post_child_ms: None,
            durable_sync_count: 41,
            durable_sync_ms: 330,
            plain_fsync_test_only: false,
        };
        let timed = broker_receipt(
            &identity(),
            &CaptureJson::default(),
            &SchedulerWait::default(),
            &Timing::default(),
            &OwnerScope::default(),
            &args,
            Some(&phase),
            "2026-10-25T00:00:00Z",
        );
        let timed_value: Value = serde_json::from_slice(&timed).unwrap();
        let mut stripped = timed_value.clone();
        let diagnostic = stripped["execution"]
            .as_object_mut()
            .unwrap()
            .remove("phase_timing_v1")
            .unwrap();
        assert_eq!(stripped, value);
        assert_eq!(
            diagnostic,
            serde_json::json!({"role":"diagnostic_fallback","acceptance_eligible":false,
                "release_proof":false,"clock":"monotonic_ms","render_elapsed_ms":900,
                "guard_scan_ms":30,"launch_ms":140,"child_ms":150,"drain_ms":2,
                "post_child_ms":null,"durable_sync_count":41,"durable_sync_ms":330})
        );
        // A test process's plain-fsync owner says so; the production
        // rendering above has no such field.
        let weakened = PhaseTiming {
            plain_fsync_test_only: true,
            ..phase
        };
        let weakened: Value = serde_json::from_str(&weakened.json()).unwrap();
        assert_eq!(weakened["durable_sync"], "plain_fsync_test_only");
        let mut without = weakened.clone();
        without.as_object_mut().unwrap().remove("durable_sync");
        assert_eq!(without, diagnostic);
        let plain = String::from_utf8(payload.clone()).unwrap();
        let timed_text = String::from_utf8(timed).unwrap();
        assert_eq!(
            timed_text.replace(&format!(",\"phase_timing_v1\":{}", phase.json()), ""),
            plain
        );
        let rejection = rejection_receipt(
            &identity(),
            &CaptureJson::default(),
            "direct_cargo_subcommand_unsupported",
            64,
            5,
            "2026-10-25T00:00:00Z",
        );
        let value: Value = serde_json::from_slice(&rejection).unwrap();
        assert_eq!(value["execution"]["role"], "rejected");
        assert_eq!(
            value["remote_ops_exact_consumer_grant"]["server_exit_code"],
            Value::Null
        );
    }

    /// The diagnostic `execution.publication_failure_v1` only extends
    /// `execution` of the failure receipt. Without it the receipt keeps the
    /// exact bytes this renderer produced before the field existed (the
    /// digest below was taken from master 24b9ac75f with the pid fixed).
    #[test]
    fn publication_failure_only_extends_execution_and_absence_keeps_the_bytes() {
        use crate::publication_failure::{PublicationFailure, Stage, Step};
        let args = ReceiptArgs {
            role: "owner".into(),
            status: "awaiting_review".into(),
            blocked: true,
            reason: "captured_stdout_publication_incomplete".into(),
            exit_code: 73,
            epoch: 1,
            owner_pid: 9,
            owner_nonce: "n".repeat(64),
            source_after: "b".repeat(64),
            source_stable: true,
            child_path: "/c".into(),
            child_digest: "d".repeat(64),
            child_verified: true,
            wrapper_exit: Some(0),
            owner_terminal_path: String::new(),
            owner_terminal_digest: String::new(),
            owner_adoption_snapshot_digest: String::new(),
            stale_recovered: false,
            wait_ms: 10,
        };
        let render = |owner: &OwnerScope| {
            String::from_utf8(broker_receipt(
                &identity(),
                &CaptureJson::default(),
                &SchedulerWait::default(),
                &Timing::default(),
                owner,
                &args,
                None,
                "2026-10-25T00:00:00Z",
            ))
            .unwrap()
            .replace(&format!("\"pid\":{},", std::process::id()), "\"pid\":0,")
        };
        let plain = render(&OwnerScope::default());
        assert!(!plain.contains("publication_failure_v1"));
        assert_eq!(
            crate::fsio::sha256_label(plain.as_bytes()),
            "sha256:f4c98706abe71ed6c1597cfd15c93559d01e4897a0bb16180c13494900967026",
            "{plain}"
        );
        let failure = PublicationFailure::observed(
            Step::DiagnosticPublish,
            Stage::FenceCheckNamespace,
            &std::io::Error::other("native_publication_unknown_reservation_entry"),
        );
        let failed = render(&OwnerScope {
            publication_failure: Some(failure.clone()),
            ..OwnerScope::default()
        });
        assert_eq!(
            failed.replace(
                &format!(",\"publication_failure_v1\":{}", failure.json()),
                ""
            ),
            plain
        );
        let value: Value = serde_json::from_str(&failed).unwrap();
        assert_eq!(
            value["execution"]["publication_failure_v1"]["stage"],
            "fence_check_namespace"
        );
        assert_eq!(
            value["blocking_reason"],
            "captured_stdout_publication_incomplete"
        );
        assert_eq!(value["execution"]["exit_code"], 73);
    }

    #[test]
    fn owner_terminal_is_canonical_and_closed() {
        let payload = owner_terminal(&OwnerTerminal {
            snapshot: None,
            capture_references: None,
            action_id: "a",
            source_generation: "b",
            epoch: 1,
            nonce: "n",
            result_path: "/r",
            result_digest: "sha256:r",
            publication_path: "/p",
            publication_digest: "sha256:p",
            diagnostics: vec![],
            custody_terminal_path: "/t",
            custody_terminal_digest: "sha256:t",
            status: "awaiting_review",
            blocked: true,
            reason: "wrapped_command_failed",
            exit_code: 1,
        });
        let text = String::from_utf8(payload).unwrap();
        assert!(text.starts_with("{\"acceptance_eligible\":false,\"action_id\":\"a\""));
        assert!(text.ends_with("}\n"));
    }
}
