use super::development_cycle::workspace_generation;
use super::schema::validate_dev_loop_closeout_v1;
use super::*;

pub(super) struct DevLoopCloseoutInput<'a> {
    pub(super) run_id: &'a str,
    pub(super) git: &'a Value,
    pub(super) args: &'a DevLoopArgs,
    pub(super) target_path: Option<&'a PathBuf>,
    pub(super) health: &'a Value,
    pub(super) baseline: &'a Value,
    pub(super) live: &'a Value,
}

/// The verdict of one live check. It accepts only a healthy target, a baseline
/// of the current source and the guest's own receipt of this run; what the
/// host alone saw never counts.
pub(super) fn dev_loop_closeout_value(input: DevLoopCloseoutInput<'_>) -> Value {
    let DevLoopCloseoutInput {
        run_id,
        git,
        args,
        target_path,
        health,
        baseline,
        live,
    } = input;
    let eligible =
        |value: &Value| value.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let receipt_required = dev_loop_hotload_enabled(args) && args.hotload_require_guest_receipt;
    let proof_boundary_ok = live.get("release_proof").and_then(Value::as_bool) == Some(false)
        && live
            .get("hotload_is_release_proof")
            .and_then(Value::as_bool)
            == Some(false)
        && [
            "screenshots",
            "serial grep",
            "host stdout",
            "Codex self-report",
        ]
        .into_iter()
        .all(|excluded| diagnostic_exclusion_present(live, excluded));
    let accepted = receipt_required
        && eligible(health)
        && eligible(baseline)
        && eligible(live)
        && proof_boundary_ok;
    let blocker = |value: &Value| {
        value
            .get("blocking_reason")
            .and_then(Value::as_str)
            .filter(|reason| *reason != "not_applicable")
            .map(str::to_string)
    };
    let reason = if accepted {
        "not_applicable".to_string()
    } else if !receipt_required {
        "DEV_LOOP_GUEST_RECEIPT_REQUIRED".to_string()
    } else if !eligible(live) {
        blocker(live).unwrap_or_else(|| "HOTLOAD_CLOSEOUT_INCOMPLETE".to_string())
    } else if !proof_boundary_ok {
        "HOTLOAD_CLOSEOUT_PROOF_BOUNDARY_INVALID".to_string()
    } else {
        blocker(health)
            .or_else(|| blocker(baseline))
            .unwrap_or_else(|| "DEV_LOOP_CLOSEOUT_INCOMPLETE".to_string())
    };
    let mut closeout = json!({
        "schema": "kagiroi.autogenesis.dev_loop_closeout.v1",
        "run_id": run_id,
        "git": git,
        "scenario": args.scenario,
        "target": target_path.map(|path| path_str(path)),
        "baseline": args.baseline,
        "release_proof": false,
        "fast_path_is_release_proof": false,
        "release_closeout_requires_release_verify": true,
        "health_digest": format!("sha256:{}", sha256_json(health)),
        "baseline_digest": format!("sha256:{}", sha256_json(baseline)),
        "hotload_enabled": dev_loop_hotload_enabled(args),
        "hotload_require_guest_receipt": args.hotload_require_guest_receipt,
        "hotload_only_closeout": receipt_required,
        "no_build_live": receipt_required,
        "hotload_proof_boundary_ok": proof_boundary_ok,
        "hotload_digest": format!("sha256:{}", sha256_json(live)),
        "hotload_is_release_proof": false,
        "rollback_or_restore_anchor": live
            .get("rollback_or_restore_anchor")
            .cloned()
            .unwrap_or(Value::Null),
        "diagnostic_only_exclusions": [
            "screenshots",
            "serial logs",
            "host stdout",
            "Codex self-report",
            "mailbox host echo"
        ],
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": reason,
    });
    let typed_validation = validate_dev_loop_closeout_v1(&closeout);
    let typed_schema_valid = typed_validation.is_ok();
    let typed_failure_reason = typed_validation.as_ref().err().map(|err| err.to_string());
    let (source_generation, source_generation_bound) =
        match std::env::var("KAGIROI_SOURCE_GENERATION") {
            Ok(generation) if is_exact_sha256(&generation) => (generation, true),
            Ok(_) => (
                format!("sha256:{}", sha256_text("invalid-source-generation")),
                false,
            ),
            Err(_) => workspace_generation()
                .map(|generation| (generation, true))
                .unwrap_or_else(|_| {
                    (
                        format!("sha256:{}", sha256_text("source-generation-unavailable")),
                        false,
                    )
                }),
        };
    let evidence_accepted = accepted && typed_schema_valid && source_generation_bound;
    let evidence_blocking_reason = if !typed_schema_valid {
        "DEV_LOOP_CLOSEOUT_TYPED_SCHEMA_INVALID"
    } else if !accepted {
        reason.as_str()
    } else if !source_generation_bound {
        "SOURCE_GENERATION_UNBOUND"
    } else {
        "not_applicable"
    };
    if let Some(object) = closeout.as_object_mut() {
        if !typed_schema_valid {
            object.insert("acceptance_eligible".to_string(), json!(false));
            object.insert("role".to_string(), json!(DIAGNOSTIC_ROLE));
            object.insert(
                "blocking_reason".to_string(),
                json!("DEV_LOOP_CLOSEOUT_TYPED_SCHEMA_INVALID"),
            );
        }
        object.insert("typed_schema_valid".to_string(), json!(typed_schema_valid));
        object.insert(
            "typed_failure_reason".to_string(),
            typed_failure_reason.map_or(Value::Null, Value::String),
        );
    }
    let subject_digest = evidence_subject_digest(&closeout);
    let execution_nonce = evidence_execution_nonce(run_id, &subject_digest);
    if let Some(object) = closeout.as_object_mut() {
        object.insert(
            "evidence_verdict".to_string(),
            json!({
                "schema": "kagiroi.autogenesis.evidence_verdict.v1",
                "producer_schema": "kagiroi.autogenesis.dev_loop_closeout.v1",
                "producer_run_id": run_id,
                "execution_nonce": execution_nonce,
                "subject_digest": subject_digest,
                "work_item_id": null,
                "verdict_scope": "development_verification",
                "evidence_class": "structured_verification",
                "lane": "local_interactive",
                "strictness": "non_strict",
                "source_generation": source_generation,
                "verdict": if evidence_accepted { "pass" } else { "blocked" },
                "status": if evidence_accepted { "done" } else { "awaiting_review" },
                "blocked": !evidence_accepted,
                "acceptance_eligible": evidence_accepted,
                "release_proof": false,
                "role": if evidence_accepted { "dev_loop_development_verdict" } else { DIAGNOSTIC_ROLE },
                "blocking_reason": evidence_blocking_reason,
            }),
        );
    }
    closeout
}

fn evidence_subject_digest(value: &Value) -> String {
    let mut subject = value.clone();
    if let Some(object) = subject.as_object_mut() {
        object.remove("evidence_verdict");
        object.remove("typed_schema_valid");
        object.remove("typed_failure_reason");
    }
    sha256_json(&subject)
}

fn evidence_execution_nonce(run_id: &str, subject_digest: &str) -> String {
    std::env::var("KAGIROI_EVIDENCE_NONCE")
        .ok()
        .filter(|value| is_exact_sha256(value))
        .unwrap_or_else(|| {
            format!(
                "sha256:{}",
                sha256_text(&format!(
                    "dev-loop-closeout:{run_id}:{subject_digest}:{}:{}",
                    std::process::id(),
                    now_ms()
                ))
            )
        })
}

fn is_exact_sha256(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

fn diagnostic_exclusion_present(value: &Value, expected: &str) -> bool {
    value
        .get("diagnostic_only_exclusions")
        .and_then(Value::as_array)
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(expected)))
}
