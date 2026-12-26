use super::*;

pub(super) fn target_live_qmp_probe_value(target: &Value) -> Value {
    match connect_target_qmp(target) {
        Ok(mut conn) => {
            let status = conn.query_status();
            let accepted = status.is_ok();
            json!({
                "schema": "kagiroi.autogenesis.target_live_qmp_probe.v1",
                "target_digest": sha256_json(target),
                "query_status": result_value(&status),
                "release_proof": false,
                "acceptance_eligible": accepted,
                "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
                "blocking_reason": if accepted { "not_applicable".to_string() } else { format!("QMP_STATUS_QUERY_FAILED:{}", status.err().map(|err| err.to_string()).unwrap_or_else(|| "unknown".to_string())) },
            })
        }
        Err(err) => json!({
            "schema": "kagiroi.autogenesis.target_live_qmp_probe.v1",
            "target_digest": sha256_json(target),
            "query_status": Value::Null,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": format!("TARGET_QMP_CONNECT_FAILED:{err}"),
        }),
    }
}

/// Whether the target can be used now: its process is alive and its QMP
/// answers `live_probe` with a running or a paused guest. Flags stored in the
/// session never count.
pub(super) fn target_health_report_value(target: &Value, live_probe: &Value) -> Value {
    let pid = target
        .get("pid")
        .and_then(Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok());
    let pid_live = pid.is_some_and(process_is_live);
    let qmp_connected = live_probe
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let status = live_probe
        .pointer("/query_status/return/status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let healthy = pid_live && qmp_connected && matches!(status, "running" | "paused");
    json!({
        "schema": "kagiroi.autogenesis.target_health.v1",
        "run_id": target
            .get("run_id")
            .and_then(Value::as_str)
            .unwrap_or("target-run-id-missing"),
        "git": git_provenance_from_sources(&[target]),
        "created_at_unix_ms": now_ms(),
        "pid": pid,
        "process_live": pid_live,
        "qmp_status": status,
        "live_qmp_probe": live_probe,
        "target_digest": sha256_json(target),
        "release_proof": false,
        "acceptance_eligible": healthy,
        "role": if healthy { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if healthy { "not_applicable" } else { "TARGET_UNHEALTHY" },
    })
}

pub(super) fn qemu_toolchain_probe_value(profile: AutogenesisProfile) -> Value {
    let qemu_binary = qemu_binary_for_profile(profile);
    let qemu = command_probe_value(&qemu_binary, &["--version"]);
    let qemu_img = command_probe_value("qemu-img", &["--version"]);
    let accepted = qemu.get("available").and_then(Value::as_bool) == Some(true)
        && qemu_img.get("available").and_then(Value::as_bool) == Some(true);
    json!({
        "schema": "kagiroi.autogenesis.qemu_toolchain_probe.v1",
        "profile": profile.as_str(),
        "qemu_binary": qemu,
        "qemu_img": qemu_img,
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "QEMU_TOOLCHAIN_INCOMPLETE" },
    })
}

fn command_probe_value(program: &str, args: &[&str]) -> Value {
    let output = Command::new(program).args(args).output();
    let value = command_output_value(output);
    let available = value.get("status_success").and_then(Value::as_bool) == Some(true)
        || value.get("status_code").and_then(Value::as_i64).is_some();
    json!({
        "program": program,
        "args": args,
        "available": available,
        "status": value,
        "blocking_reason": if available { "not_applicable" } else if program == "qemu-img" { "QEMU_IMG_MISSING" } else { "QEMU_BINARY_MISSING" },
    })
}

pub(super) fn artifact_root_writable_probe(artifact_dir: &Path) -> Value {
    let path = artifact_dir.join(".autogenesis-write-check");
    let result = fs::write(&path, b"write-check").and_then(|_| fs::remove_file(&path));
    let accepted = result.is_ok();
    json!({
        "schema": "kagiroi.autogenesis.artifact_root_writable_probe.v1",
        "artifact_dir": path_str(artifact_dir),
        "writable": accepted,
        "acceptance_eligible": accepted,
        "blocking_reason": if accepted { "not_applicable".to_string() } else { format!("ARTIFACT_ROOT_NOT_WRITABLE:{}", result.err().map(|err| err.to_string()).unwrap_or_else(|| "unknown".to_string())) },
    })
}

pub(super) fn preflight_qmp_capability_probe_value(target_path: Option<&Path>) -> Value {
    let Some(target_path) = target_path else {
        return json!({
            "schema": "kagiroi.autogenesis.qmp_capability_probe.v1",
            "target": Value::Null,
            "probe_executed": false,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": "QMP_CAPABILITY_PROBE_REQUIRES_TARGET",
        });
    };
    let target = read_target_session(target_path);
    match connect_target_qmp(&target) {
        Ok(mut conn) => {
            let probe = qmp_capability_probe(&mut conn);
            json!({
                "schema": "kagiroi.autogenesis.qmp_capability_probe.v1",
                "target": path_str(target_path),
                "probe_executed": true,
                "probe": probe,
                "release_proof": false,
                "acceptance_eligible": true,
                "role": "fast_path_structured_receipt",
                "blocking_reason": "not_applicable",
            })
        }
        Err(err) => json!({
            "schema": "kagiroi.autogenesis.qmp_capability_probe.v1",
            "target": path_str(target_path),
            "probe_executed": false,
            "release_proof": false,
            "acceptance_eligible": false,
            "role": DIAGNOSTIC_ROLE,
            "blocking_reason": format!("QMP_CAPABILITY_PROBE_FAILED:{err}"),
        }),
    }
}

/// The snapshot a target took of itself before its first guest instruction,
/// if it is accepted and is the one `baseline` names.
pub(super) fn preflight_baseline_probe_value(target_path: Option<&Path>, baseline: &str) -> Value {
    let receipt = target_path.and_then(|path| {
        read_json(&target_root_from_session_path(path).join("baseline-snapshot-receipt.json")).ok()
    });
    let tag = format!("baseline-{baseline}");
    let accepted = receipt.as_ref().is_some_and(|receipt| {
        receipt.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            && receipt.get("schema").and_then(Value::as_str)
                == Some("kagiroi.autogenesis.target_snapshot_receipt.v1")
            && receipt.get("tag").and_then(Value::as_str) == Some(tag.as_str())
    });
    json!({
        "schema": "kagiroi.autogenesis.baseline_probe.v1",
        "baseline": baseline,
        "target": target_path.map(path_str),
        "exists": receipt.is_some(),
        "acceptance_eligible": accepted,
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted {
            "not_applicable"
        } else if target_path.is_none() {
            "TARGET_SESSION_MISSING_FOR_BASELINE"
        } else if receipt.is_some() {
            "BASELINE_NOT_ACCEPTANCE_ELIGIBLE"
        } else {
            "BASELINE_ARTIFACT_MISSING"
        },
        "baseline_artifact": receipt,
    })
}

pub(super) fn fast_path_readiness_report_value(
    mode: AutogenesisMode,
    toolchain: &Value,
    qmp_probe: &Value,
    writable: &Value,
    target: Option<&Value>,
    baseline: &Value,
) -> Value {
    let tools_ok = toolchain
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let writable_ok = writable.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    // A ready target is one whose start receipt re-verifies and whose process
    // is observed live now; stored acceptance flags alone never qualify.
    let target_ok = target.is_some_and(|target| {
        super::target_run::target_start_fast_path_acceptance_eligible(target)
            && target
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok())
                .is_some_and(process_is_live)
    });
    let qmp_ok = qmp_probe
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        == Some(true);
    let baseline_ok = baseline.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    let verdict = if tools_ok && writable_ok && target_ok && qmp_ok && baseline_ok {
        "ready"
    } else if tools_ok && writable_ok {
        "degraded"
    } else {
        "blocked"
    };
    json!({
        "schema": "kagiroi.autogenesis.fast_path_readiness_report.v1",
        "mode": mode.as_str(),
        "checks": {
            "qemu_toolchain": tools_ok,
            "artifact_root_writable": writable_ok,
            "target_session_ready": target_ok,
            "qmp_capability_probe": qmp_ok,
            "baseline_ready": baseline_ok,
        },
        "diagnostic_only": verdict != "ready",
        "release_proof": false,
        "verdict": verdict,
        "acceptance_eligible": verdict == "ready",
        "blocking_reason": match verdict {
            "ready" => "not_applicable",
            "degraded" => "FAST_PATH_DEGRADED_TARGET_OR_BASELINE_MISSING",
            _ => "FAST_PATH_BLOCKED_TOOLCHAIN_OR_ARTIFACT_ROOT",
        },
    })
}
