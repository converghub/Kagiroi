#[cfg(unix)]
use super::dev_loop_live_paths::dev_loop_live_value;
use super::*;

pub(super) fn run_dev_loop(args: &DevLoopArgs) -> Result<()> {
    run_dev_loop_with_cycle_gates(args, None)
}

pub(super) fn run_dev_loop_with_cycle_gates(
    args: &DevLoopArgs,
    gates: Option<(&Value, &Path)>,
) -> Result<()> {
    let git = git_provenance().unwrap_or_else(|err| json!({"error": err.to_string()}));
    let standalone_comparison = if let Some(base) = &args.base_commit {
        anyhow::ensure!(
            gates.is_none()
                && std::env::var_os("KAGIROI_DEVELOPMENT_CYCLE_ID").is_none()
                && args.hotload_service.is_none(),
            "--base-commit is only for a standalone scenario without an explicit service"
        );
        standalone_base_commit(Path::new("."), base)?;
        let impact = standalone_impact(&git, base).map_err(anyhow::Error::msg)?;
        if let Some(parent) = args.artifact_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        // Exclusive creation prevents two diagnostics from sharing target ownership.
        fs::create_dir(&args.artifact_dir)
            .context("--base-commit requires a new artifact directory")?;
        Some(impact)
    } else {
        None
    };
    let result = run_dev_loop_inner(args, gates, git, standalone_comparison);
    if result.is_err() && args.target.is_none() && args.ensure_target {
        // Every exit stops a target this run ensured, not only the success path.
        let target_session = args.artifact_dir.join("target").join("target-session.json");
        // A stop this run already accepted for this same target (for example
        // before a strict bail) is final: stopping or reclaiming again would
        // overwrite its evidence.
        let session_run_id = read_json(&target_session).ok().and_then(|session| {
            session
                .get("run_id")
                .and_then(Value::as_str)
                .map(str::to_string)
        });
        let ensured_stop_accepted =
            read_json(&args.artifact_dir.join("dev-loop-ensured-target-stop.json"))
                .ok()
                .is_some_and(|stop| {
                    stop.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
                        && session_run_id.is_some()
                        && stop.get("target_run_id").and_then(Value::as_str)
                            == session_run_id.as_deref()
                });
        if target_session.is_file() && !ensured_stop_accepted {
            let stopped = matches!(
                stop_dev_loop_ensured_target(args, Some(&target_session)),
                Ok(Some(_))
            );
            if !stopped {
                // A target that already died cannot be stopped; reclaim its owned
                // RAM and vmstate under the same exact ownership checks instead.
                let _ = run_target_reclaim(&TargetReclaimArgs {
                    target: target_session,
                    artifact_dir: args.artifact_dir.join("target-reclaim"),
                    strict: false,
                });
            }
        }
    }
    result
}

/// The record of one cycle requirement's live selection before any target
/// starts (#262); see `dev_loop_live_paths::dev_loop_live_preselection`.
#[cfg(unix)]
pub(super) fn dev_loop_live_preselection(
    args: &DevLoopArgs,
    git: &Value,
    gates: Option<(&Value, &Path)>,
    merge_generation: Option<&str>,
) -> Value {
    super::dev_loop_live_paths::dev_loop_live_preselection(args, git, gates, merge_generation)
}

#[cfg(not(unix))]
pub(super) fn dev_loop_live_preselection(
    args: &DevLoopArgs,
    _git: &Value,
    _gates: Option<(&Value, &Path)>,
    _merge_generation: Option<&str>,
) -> Value {
    json!({
        "scenario": args.scenario,
        "path": "missing",
        "preselection": true,
        "target_started": false,
        "structurally_unsupported": false,
        "release_proof": false,
        "acceptance_eligible": false,
        "blocking_reason": "LIVE_VERIFICATION_UNSUPPORTED_HOST",
    })
}

#[cfg(not(unix))]
fn dev_loop_live_value(
    args: &DevLoopArgs,
    run_id: &str,
    _git: &Value,
    _target_path: Option<&Path>,
    _target: Option<&Value>,
    _gates: Option<(&Value, &Path)>,
) -> (Value, Value) {
    let blocked = json!({
        "run_id": run_id,
        "scenario": args.scenario,
        "release_proof": false,
        "hotload_is_release_proof": false,
        "acceptance_eligible": false,
        "blocking_reason": "LIVE_VERIFICATION_UNSUPPORTED_HOST",
    });
    (blocked.clone(), blocked)
}

/// Close the stop of an ensured target whose start failed before any spawn.
/// It owned nothing still live, so it is complete only when the start's own
/// failure cleanup was accepted, the owner record (if any) is that same
/// terminal cleanup, and the resources the session declared are gone.
fn never_spawned_stop_value(
    target: &Value,
    owner_evidence: &Value,
    target_run_id: &Value,
) -> Value {
    let cleanup = target
        .get("start_failure_cleanup")
        .cloned()
        .unwrap_or(Value::Null);
    let cleanup_accepted =
        cleanup.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
    // The start writes its owner intent before any session exists, so the
    // owner record must be present and must be this session's own record.
    let owner_checks = [
        "loaded",
        "run_id_matches",
        "session_digest_matches",
        "target_session_identity_matches",
        "owner_root_identity_matches",
    ];
    let owner_matches = owner_checks
        .iter()
        .all(|check| owner_evidence.get(*check).and_then(Value::as_bool) == Some(true))
        && owner_evidence
            .pointer("/manifest/owner_state")
            .and_then(Value::as_str)
            == Some("failed_start_cleaned")
        && owner_evidence
            .pointer("/manifest/failure_cleanup")
            .is_some_and(|recorded| sha256_json(recorded) == sha256_json(&cleanup));
    // The RAM and vmstate the start created are named by its own cleanup and
    // ownership records (a failed session carries no top-level resource paths).
    let resource_paths = [
        cleanup.get("resources"),
        target.pointer("/resource_ownership/created_resources"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_array)
    .flatten()
    .filter(|resource| {
        matches!(
            resource.get("kind").and_then(Value::as_str),
            Some("host_mappable_ram" | "vmstate_snapshot" | "artifact_stream_primary_ram")
        )
    })
    .filter_map(|resource| resource.get("path").and_then(Value::as_str))
    .collect::<Vec<_>>();
    let resources_absent = resource_paths
        .iter()
        .all(|path| fs::symlink_metadata(path).is_err());
    let accepted = cleanup_accepted && owner_matches && resources_absent;
    json!({
        "stopped": false,
        "reason": "ENSURED_TARGET_NEVER_SPAWNED",
        "target_run_id": target_run_id,
        "start_failure_cleanup": cleanup,
        "owner_record_matches_failure_cleanup": owner_matches,
        "declared_resources_absent": resources_absent,
        "checked_resource_paths": resource_paths,
        "acceptance_eligible": accepted,
        "blocking_reason": if accepted { "not_applicable" } else { "DEV_LOOP_ENSURED_TARGET_START_CLEANUP_INCOMPLETE" },
    })
}

fn run_dev_loop_inner(
    args: &DevLoopArgs,
    gates: Option<(&Value, &Path)>,
    git: Value,
    standalone_comparison: Option<Value>,
) -> Result<()> {
    fs::create_dir_all(&args.artifact_dir)
        .with_context(|| format!("create {}", args.artifact_dir.display()))?;
    let run_id = run_id("autogenesis-dev-loop", &git);
    let target_path = ensure_or_read_dev_loop_target(args, &git)?;
    let target = target_path.as_deref().map(read_target_session);
    let baseline_probe = preflight_baseline_probe_value(target_path.as_deref(), &args.baseline);
    let health = target
        .as_ref()
        .map(|target| target_health_report_value(target, &target_live_qmp_probe_value(target)))
        .unwrap_or_else(dev_loop_missing_target_health_value);
    let impact = standalone_comparison.unwrap_or_else(|| autogenesis_impact_report_value(&git));
    let baseline_report = dev_loop_baseline_report_value(&baseline_probe, &impact, &args.baseline);
    let restore_receipt = dev_loop_restore_baseline(target.as_ref(), &args.baseline);
    let (live_selection, mut live_verification) = dev_loop_live_value(
        args,
        &run_id,
        &git,
        target_path.as_deref(),
        target.as_ref(),
        gates,
    );
    // Stop an ensured target before the closeout, so the closeout records it.
    let ensured_target = args.target.is_none() && args.ensure_target;
    let target_run_id = target
        .as_ref()
        .and_then(|target| target.get("run_id"))
        .cloned()
        .unwrap_or(Value::Null);
    let ensured_stop = match stop_dev_loop_ensured_target(args, target_path.as_deref()) {
        Ok(Some(closeout)) => {
            json!({"stopped": true, "target_run_id": target_run_id, "closeout": closeout, "acceptance_eligible": true, "blocking_reason": "not_applicable"})
        }
        Ok(None) if ensured_target && target_path.is_some() => {
            let never_spawned = target
                .as_ref()
                .is_some_and(|target| target.get("pid").is_none_or(Value::is_null));
            if never_spawned {
                // A start that failed before any spawn is closed by its own
                // exact failure cleanup; reclaim never acts without a PID, but
                // its read-only owner evidence binds that cleanup to the record.
                let owner = target_path
                    .as_deref()
                    .map(reclaim_dead_target_owned_resources)
                    .and_then(|receipt| receipt.ok())
                    .and_then(|receipt| receipt.get("owner_manifest").cloned())
                    .unwrap_or(Value::Null);
                never_spawned_stop_value(
                    target.as_ref().unwrap_or(&Value::Null),
                    &owner,
                    &target_run_id,
                )
            } else {
                // The target this run started is already gone (it exited during
                // the live check, or the broker ended it): its owned RAM and
                // vmstate must be reclaimed before the stop counts as complete.
                let reclaim = match target_path
                    .as_deref()
                    .map(reclaim_dead_target_owned_resources)
                {
                    Some(Ok(receipt)) => receipt,
                    Some(Err(error)) => {
                        json!({"acceptance_eligible": false, "blocking_reason": "TARGET_RECLAIM_FAILED", "failure_detail": format!("{error:#}")})
                    }
                    None => Value::Null,
                };
                let reclaimed =
                    reclaim.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);
                json!({
                    "stopped": false,
                    "reason": "ENSURED_TARGET_ALREADY_EXITED",
                    "target_run_id": target_run_id,
                    "reclaim": reclaim,
                    "acceptance_eligible": reclaimed,
                    "blocking_reason": if reclaimed { "not_applicable" } else { "DEV_LOOP_ENSURED_TARGET_RECLAIM_INCOMPLETE" },
                })
            }
        }
        Ok(None) => {
            json!({"stopped": false, "reason": "NO_ENSURED_TARGET", "target_run_id": target_run_id, "acceptance_eligible": true, "blocking_reason": "not_applicable"})
        }
        Err(error) => {
            json!({"stopped": false, "target_run_id": target_run_id, "acceptance_eligible": false, "blocking_reason": "DEV_LOOP_ENSURED_TARGET_STOP_INCOMPLETE", "failure_detail": format!("{error:#}")})
        }
    };
    if ensured_stop
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        != Some(true)
    {
        live_verification["acceptance_eligible"] = json!(false);
        live_verification["role"] = json!(DIAGNOSTIC_ROLE);
        live_verification["blocking_reason"] = json!("DEV_LOOP_ENSURED_TARGET_STOP_INCOMPLETE");
    }
    live_verification["ensured_target_stop"] = ensured_stop.clone();
    let closeout = dev_loop_closeout_value(DevLoopCloseoutInput {
        run_id: &run_id,
        git: &git,
        args,
        target_path: target_path.as_ref(),
        health: &health,
        baseline: &baseline_report,
        live: &live_verification,
    });
    let accepted = closeout.get("acceptance_eligible").and_then(Value::as_bool) == Some(true);

    for (name, value) in [
        ("dev-loop-target-health.json", &health),
        ("dev-loop-baseline-report.json", &baseline_report),
        ("autogenesis-impact-report.json", &impact),
        ("dev-loop-baseline-restore-receipt.json", &restore_receipt),
        ("dev-loop-live-selection.json", &live_selection),
        ("dev-loop-live-verification.json", &live_verification),
        ("dev-loop-ensured-target-stop.json", &ensured_stop),
        ("dev-loop-closeout.json", &closeout),
    ] {
        write_json(&args.artifact_dir.join(name), value)?;
    }
    write_artifact_hashes(&args.artifact_dir, DEV_LOOP_ARTIFACTS)?;
    // An ensured target that could not be stopped fails the run closed.
    if ensured_stop
        .get("acceptance_eligible")
        .and_then(Value::as_bool)
        != Some(true)
    {
        bail!("DEV_LOOP_ENSURED_TARGET_STOP_INCOMPLETE");
    }
    if args.strict && !accepted {
        let reason = closeout
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("DEV_LOOP_CLOSEOUT_INCOMPLETE");
        bail!("autogenesis dev-loop strict failed: {reason}");
    }
    Ok(())
}

#[cfg(test)]
mod never_spawned_stop_tests {
    use super::*;

    #[test]
    fn never_spawned_stop_needs_the_accepted_cleanup_its_owner_record_and_no_resources() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ram = dir.path().join("host-mappable-ram.mem");
        // The shape a failed start writes: no PID and no top-level resource
        // paths; the created resources are named by the cleanup itself.
        let cleanup = json!({
            "acceptance_eligible": true,
            "resources": [{"kind": "host_mappable_ram", "path": path_str(&ram), "removed": true}],
        });
        let target = json!({"pid": Value::Null, "start_failure_cleanup": cleanup});
        let owner = json!({
            "loaded": true,
            "run_id_matches": true,
            "session_digest_matches": true,
            "target_session_identity_matches": true,
            "owner_root_identity_matches": true,
            "manifest": {"owner_state": "failed_start_cleaned", "failure_cleanup": cleanup},
        });
        let run = json!("target-run");
        let accepted = never_spawned_stop_value(&target, &owner, &run);
        assert_eq!(accepted["acceptance_eligible"], true, "{accepted:#}");
        assert_eq!(accepted["checked_resource_paths"][0], json!(path_str(&ram)));

        let mut rejected_cleanup = target.clone();
        rejected_cleanup["start_failure_cleanup"]["acceptance_eligible"] = json!(false);
        assert_eq!(
            never_spawned_stop_value(&rejected_cleanup, &owner, &run)["acceptance_eligible"],
            false
        );
        // A missing or foreign owner record never closes the stop.
        for field in [
            "loaded",
            "run_id_matches",
            "session_digest_matches",
            "target_session_identity_matches",
            "owner_root_identity_matches",
        ] {
            let mut changed = owner.clone();
            changed[field] = json!(false);
            assert_eq!(
                never_spawned_stop_value(&target, &changed, &run)["acceptance_eligible"],
                false,
                "{field}"
            );
        }
        let mut live_owner = owner.clone();
        live_owner["manifest"]["owner_state"] = json!("live_owner");
        assert_eq!(
            never_spawned_stop_value(&target, &live_owner, &run)["acceptance_eligible"],
            false
        );
        let mut diverged = owner.clone();
        diverged["manifest"]["failure_cleanup"] = json!({"acceptance_eligible": true});
        assert_eq!(
            never_spawned_stop_value(&target, &diverged, &run)["acceptance_eligible"],
            false
        );
        fs::write(&ram, b"left").expect("leftover RAM");
        let leftover = never_spawned_stop_value(&target, &owner, &run);
        assert_eq!(leftover["acceptance_eligible"], false);
        assert_eq!(leftover["declared_resources_absent"], false);
    }
}
