use super::development_cycle::workspace_generation;
use super::*;

pub(super) fn run_preflight(args: &PreflightArgs) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
    let mode = AutogenesisMode::parse(&args.mode)?;
    let profile = AutogenesisProfile::QemuAarch64Virt;
    let toolchain = qemu_toolchain_probe_value(profile);
    let qmp_probe = preflight_qmp_capability_probe_value(args.target.as_deref());
    let writable = artifact_root_writable_probe(&args.artifact_dir);
    let target = args.target.as_deref().map(read_target_session);
    let baseline = preflight_baseline_probe_value(args.target.as_deref(), &args.baseline);
    let readiness = fast_path_readiness_report_value(
        mode,
        &toolchain,
        &qmp_probe,
        &writable,
        target.as_ref(),
        &baseline,
    );
    let verdict = readiness
        .get("verdict")
        .and_then(Value::as_str)
        .unwrap_or("blocked")
        .to_string();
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
    let evidence_accepted = verdict == "ready" && source_generation_bound;
    let evidence_blocking_reason = if verdict != "ready" {
        "FAST_PATH_PREFLIGHT_NOT_READY"
    } else if !source_generation_bound {
        "SOURCE_GENERATION_UNBOUND"
    } else {
        "not_applicable"
    };
    let preflight_run_id = run_id("autogenesis-preflight", &git);
    let mut preflight = json!({
        "schema": "kagiroi.autogenesis.preflight.v1",
        "run_id": preflight_run_id,
        "git": git,
        "mode": mode.as_str(),
        "target": args.target.as_ref().map(|path| path_str(path)),
        "baseline": args.baseline,
        "toolchain": toolchain,
        "qmp_capability_probe": qmp_probe,
        "artifact_root_writable": writable,
        "target_session": target,
        "baseline_probe": baseline,
        "readiness": readiness,
        "fast_path_is_release_proof": false,
        "release_closeout_requires_release_verify": true,
        "verdict": verdict.as_str(),
        "acceptance_eligible": verdict == "ready",
        "role": if verdict == "ready" { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if verdict == "ready" { "not_applicable" } else { "FAST_PATH_PREFLIGHT_NOT_READY" },
    });
    let subject_digest = sha256_json(&preflight);
    let execution_nonce = evidence_execution_nonce(&preflight_run_id, &subject_digest);
    let evidence_verdict = json!({
        "schema": autogenesis_core::schema::EVIDENCE_VERDICT_V1_SCHEMA,
        "producer_schema": "kagiroi.autogenesis.preflight.v1",
        "producer_run_id": preflight_run_id,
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
        "role": if evidence_accepted { "preflight_development_verdict" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": evidence_blocking_reason,
    });
    autogenesis_core::schema::validate_evidence_verdict_v1(&evidence_verdict)
        .context("validate preflight evidence verdict")?;
    preflight["evidence_verdict"] = evidence_verdict;
    write_json(
        &args.artifact_dir.join("autogenesis-preflight.json"),
        &preflight,
    )?;
    if args.strict && verdict != "ready" {
        bail!("autogenesis preflight strict failed: FAST_PATH_PREFLIGHT_NOT_READY");
    }
    Ok(())
}

fn evidence_execution_nonce(run_id: &str, subject_digest: &str) -> String {
    std::env::var("KAGIROI_EVIDENCE_NONCE")
        .ok()
        .filter(|value| is_exact_sha256(value))
        .unwrap_or_else(|| {
            format!(
                "sha256:{}",
                sha256_text(&format!(
                    "preflight:{run_id}:{subject_digest}:{}:{}",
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
