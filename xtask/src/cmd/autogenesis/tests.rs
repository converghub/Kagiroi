use super::*;

static AUTOGENESIS_ENV_TEST_LOCK: crate::env::mutation::TestEnvLock =
    crate::env::mutation::TestEnvLock::new();

#[test]
fn git_capture_is_checkout_bound_from_foreign_process_cwd() {
    let checkout = crate::env::workspace_context::test_source_root()
        .canonicalize()
        .expect("canonical checkout");
    if std::env::var_os("KAGIROI_AUTOGENESIS_GIT_CAPTURE_CHILD").is_some() {
        let observed = capture("git", &["rev-parse", "--show-toplevel"])
            .expect("Git capture from foreign cwd");
        assert_eq!(Path::new(&observed).canonicalize().unwrap(), checkout);
        return;
    }
    let foreign = tempfile::tempdir().expect("foreign cwd");
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "cmd::autogenesis::tests::git_capture_is_checkout_bound_from_foreign_process_cwd",
            "--test-threads=1",
        ])
        .env("KAGIROI_AUTOGENESIS_GIT_CAPTURE_CHILD", "1")
        .current_dir(foreign.path())
        .output()
        .expect("isolated Git capture test");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn with_target_build_env<F: FnOnce()>(f: F) {
    let _guard = AUTOGENESIS_ENV_TEST_LOCK.lock().expect("env test lock");
    let keys = [
        "KAGIROI_KERNEL_FEATURES",
        "KAGIROI_FEATURES",
        "ORCHESTRATOROS_FEATURES",
        "DISPLAYOS_FEATURES",
        "DIAGNOSTICSOS_FEATURES",
        "KAGIROI_BUILD_CACHE",
        "KAGIROI_AARCH64_RUN_ORCHESTRATOR",
        "KAGIROI_AARCH64_RUN_DISPLAYOS",
        "KAGIROI_AARCH64_USE_VIRTUAL_TIMER",
    ];
    let saved = keys
        .iter()
        .map(|key| (*key, std::env::var(key).ok()))
        .collect::<Vec<_>>();
    for key in keys {
        crate::env::mutation::remove_var(key);
    }

    f();

    for (key, value) in saved {
        match value {
            Some(value) => crate::env::mutation::set_var(key, value),
            None => crate::env::mutation::remove_var(key),
        }
    }
}

#[test]
fn a_target_build_turns_on_the_features_of_its_profile() {
    with_target_build_env(|| {
        let plan = autogenesis_build_env_plan_for_profile(AutogenesisProfile::QemuAarch64Virt);

        assert_eq!(plan.build_cache_default, Some("1"));
        assert_eq!(
            plan.kernel_features.as_deref(),
            Some(if cfg!(target_os = "macos") {
                "aarch64-run-orchestrator,aarch64-use-virtual-timer"
            } else {
                "aarch64-run-orchestrator"
            })
        );
        // The persistent target embeds the pinned hello hotload candidate, so
        // DisplayOS and the orchestrator both carry `hello-hotload`.
        assert_eq!(
            plan.orchestratoros_features.as_deref(),
            Some("embed-display-kex,hello-hotload")
        );
        assert_eq!(plan.displayos_features.as_deref(), Some("hello-hotload"));
        assert_eq!(plan.diagnosticsos_features.as_deref(), Some("logfs-replay"));
    });
}

#[test]
fn storage_target_requires_the_capture_profile_without_exposing_another_cli_profile() {
    let profile = AutogenesisProfile::QemuAarch64Storage;
    assert_eq!(profile.arch(), TargetArch::Aarch64);
    assert!(AutogenesisProfile::parse(profile.as_str()).is_err());
    let plan = autogenesis_build_env_plan_for_profile(profile);
    assert_eq!(
        plan.orchestratoros_features.as_deref(),
        Some(crate::cmd::run::CAPTURE_ORCHESTRATOROS_FEATURES)
    );
    assert_eq!(
        plan.kernel_features.as_deref(),
        Some(crate::cmd::run::CAPTURE_KERNEL_FEATURES)
    );
    assert_eq!(plan.displayos_features, None);
    assert_eq!(plan.diagnosticsos_features, None);
}

#[test]
fn storage_scope_sets_aside_only_the_dyld_fallback_path_cargo_run_gives() {
    use std::ffi::OsString;
    let checkout = Path::new("/work/kagiroi");
    let sysroot = Path::new("/rustup/toolchains/nightly-aarch64-apple-darwin");
    let home = Path::new("/Users/person");
    let joined = |extra: &[&str]| {
        let mut entries = vec![
            "/work/kagiroi/out/cargo/debug/deps".to_string(),
            "/work/kagiroi/out/cargo/debug".to_string(),
            format!("{}/lib/rustlib/aarch64-apple-darwin/lib", sysroot.display()),
            format!("{}/lib", sysroot.display()),
            "/Users/person/lib".to_string(),
            "/usr/local/lib".to_string(),
            "/usr/lib".to_string(),
        ];
        entries.extend(extra.iter().map(|entry| entry.to_string()));
        OsString::from(entries.join(":"))
    };
    let cargo = |value: &OsString| {
        target_runtime::cargo_dyld_fallback_path(value, checkout, sysroot, Some(home))
    };
    // What `cargo run` sets for xtask is set aside for the storage scope.
    assert!(cargo(&joined(&[])));
    // A directory somebody else added keeps the whole value where the
    // capture check refuses it.
    for foreign in [
        "/opt/injected/lib",
        "relative/lib",
        "/work/kagiroi/../elsewhere",
        "",
        "/Users/other/lib",
    ] {
        assert!(
            !cargo(&joined(&[foreign])),
            "{foreign:?} was taken for cargo's"
        );
    }
    assert!(!cargo(&OsString::new()));
    assert!(!target_runtime::cargo_dyld_fallback_path(
        &OsString::from("/Users/person/lib"),
        checkout,
        sysroot,
        None,
    ));
}

/// `cargo test` gives this test the dyld fallback path that `cargo run`
/// gives xtask (the same Cargo rule); it must be the one the storage scope
/// sets aside, or the development cycle cannot start a storage target.
#[test]
fn the_dyld_fallback_path_cargo_gives_this_process_is_recognized() {
    let Some(value) = std::env::var_os("DYLD_FALLBACK_LIBRARY_PATH") else {
        // Cargo sets it only where dyld reads it.
        return;
    };
    assert!(
        target_runtime::cargo_gave_this_dyld_fallback_path(&value),
        "not recognized as Cargo's: {}",
        value.to_string_lossy()
    );
}

#[test]
fn persistent_target_qemu_args_use_canonical_network_device_without_fixed_forward() {
    let args = persistent_target_qemu_args(
        AutogenesisProfile::QemuAarch64Virt,
        Path::new("kernel.img"),
        Path::new("vmstate.qcow2"),
        None,
    );
    // The guest reaches neither the internet nor this computer's 127.0.0.1.
    assert!(args.iter().any(|arg| arg == "user,id=net0,restrict=on"));
    assert!(!args.iter().any(|arg| arg.contains("hostfwd=")));
    // The owner appends the exact serial endpoint; no file serial competes with it.
    assert!(!args.iter().any(|arg| arg == "-serial"));
}

#[test]
fn a_target_is_never_controlled_through_a_tcp_port() {
    for (endpoint, transport) in [
        ("127.0.0.1:4444", Some("tcp")),
        ("tcp:127.0.0.1:4444", None),
        ("127.0.0.1:4444", None),
        ("stdio", None),
        ("unix:relative.sock", None),
    ] {
        let error = qmp_endpoint_from_descriptor(endpoint, transport).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("QMP_ENDPOINT_NOT_A_UNIX_SOCKET"),
            "{endpoint}: {error}"
        );
    }
    for endpoint in ["/private/qmp.sock", "unix:/private/qmp.sock"] {
        let found = qmp_endpoint_from_descriptor(endpoint, None).unwrap();
        assert_eq!(found.describe(), "/private/qmp.sock");
    }
}

#[test]
fn target_start_fast_path_requires_artifact_stream_guest_receipt() {
    let artifact_stream_failed = json!({
        "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
        "persistent_process_live": true,
        "qmp_connected": true,
        "artifact_stream": {
            "guest_receipt_verified": false,
            "acceptance_eligible": false,
            "blocking_reason": "ARTIFACT_STREAM_GUEST_RECEIPT_MISSING"
        },
        "fast_path_acceptance_eligible": true,
        "acceptance_eligible": false,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "blocking_reason": "ARTIFACT_STREAM_GUEST_RECEIPT_MISSING",
    });
    assert!(!target_start_fast_path_acceptance_eligible(
        &artifact_stream_failed
    ));

    let artifact_stream_missing = json!({
        "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
        "persistent_process_live": true,
        "qmp_connected": true,
        "fast_path_acceptance_eligible": true,
        "acceptance_eligible": false,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "blocking_reason": "not_applicable",
    });
    assert!(!target_start_fast_path_acceptance_eligible(
        &artifact_stream_missing
    ));

    // A bare `guest_receipt_verified=true` is a self-report, not a receipt.
    let artifact_stream_flag_only = json!({
        "schema": "kagiroi.autogenesis.persistent_reactor_target.v1",
        "persistent_process_live": true,
        "qmp_connected": true,
        "artifact_stream": {
            "guest_receipt_verified": true,
            "release_proof": false,
            "acceptance_eligible": true
        },
        "fast_path_acceptance_eligible": true,
        "acceptance_eligible": false,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "blocking_reason": "not_applicable",
    });
    assert!(!target_start_fast_path_acceptance_eligible(
        &artifact_stream_flag_only
    ));

    #[cfg(unix)]
    {
        let artifact_stream_ready =
            super::target_artifact_stream_receipt::tests::ready_session_fixture();
        assert!(target_start_fast_path_acceptance_eligible(
            &artifact_stream_ready
        ));
        let mut process_down = artifact_stream_ready.clone();
        process_down["persistent_process_live"] = json!(false);
        assert!(!target_start_fast_path_acceptance_eligible(&process_down));
    }
}

#[test]
fn only_a_live_process_that_answers_now_is_a_healthy_target() {
    let probe = |accepted: bool, status: &str| {
        json!({
            "acceptance_eligible": accepted,
            "query_status": {"return": {"status": status}},
        })
    };
    let live = std::process::id();
    for (pid, probe, healthy) in [
        (Some(live), probe(true, "running"), true),
        (Some(live), probe(true, "paused"), true),
        (Some(live), probe(true, "internal-error"), false),
        (Some(live), probe(false, "running"), false),
        (Some(live), Value::Null, false),
        (Some(u32::MAX), probe(true, "running"), false),
        (None, probe(true, "running"), false),
    ] {
        // The session's own flags say all is well in every case.
        let report = target_health_report_value(
            &json!({
                "pid": pid,
                "persistent_process_live": true,
                "qmp_connected": true,
                "query_status": {"return": {"status": "running"}},
            }),
            &probe,
        );
        assert_eq!(report["acceptance_eligible"], healthy, "{pid:?} {probe}");
        assert_eq!(
            report["blocking_reason"],
            if healthy {
                "not_applicable"
            } else {
                "TARGET_UNHEALTHY"
            }
        );
    }
}

#[test]
fn preflight_without_a_target_is_never_ready() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut args = PreflightArgs {
        mode: "fast-interactive".to_string(),
        target: None,
        baseline: "dawn-ready".to_string(),
        artifact_dir: dir.path().join("preflight"),
        strict: false,
    };
    run_preflight(&args).expect("non-strict preflight records its verdict");
    let preflight =
        read_json(&args.artifact_dir.join("autogenesis-preflight.json")).expect("preflight");
    assert_eq!(preflight["acceptance_eligible"], false);
    assert_eq!(preflight["readiness"]["release_proof"], false);
    assert!(matches!(
        preflight["verdict"].as_str(),
        Some("degraded" | "blocked")
    ));
    args.strict = true;
    run_preflight(&args).expect_err("strict preflight fails");
}

/// Every condition of the live check's verdict, one broken at a time.
#[test]
fn a_live_check_passes_only_with_health_baseline_and_the_guests_receipt() {
    let good = json!({"acceptance_eligible": true, "blocking_reason": "not_applicable"});
    let bad = |reason: &str| json!({"acceptance_eligible": false, "blocking_reason": reason});
    let live = json!({
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
        "release_proof": false,
        "hotload_is_release_proof": false,
        "diagnostic_only_exclusions": [
            "screenshots", "serial grep", "host stdout", "Codex self-report"
        ],
    });
    let with = |key: &str, value: Value| {
        let mut live = live.clone();
        live[key] = value;
        live
    };
    let closeout =
        |hotload: &str, receipt: bool, health: &Value, baseline: &Value, live: &Value| {
            dev_loop_closeout_value(DevLoopCloseoutInput {
                run_id: "dev-loop-test",
                git: &json!({"commit": "test"}),
                args: &DevLoopArgs {
                    base_commit: None,
                    target: None,
                    ensure_target: false,
                    baseline: "dawn-ready".to_string(),
                    scenario: "hotload-displayos-dawn".to_string(),
                    artifact_dir: PathBuf::from("out/test/dev-loop-closeout"),
                    hotload: hotload.to_string(),
                    hotload_service: None,
                    hotload_require_guest_receipt: receipt,
                    strict: false,
                },
                target_path: None,
                health,
                baseline,
                live,
            })
        };

    let accepted = closeout("changed", true, &good, &good, &live);
    assert_eq!(accepted["acceptance_eligible"], true, "{accepted:#}");
    assert_eq!(accepted["blocking_reason"], "not_applicable");
    assert_eq!(accepted["typed_schema_valid"], true);
    assert_eq!(accepted["release_proof"], false);
    let mut overclaim = accepted.clone();
    overclaim["release_proof"] = json!(true);
    assert!(schema::validate_dev_loop_closeout_v1(&overclaim).is_err());

    let missing_exclusion = |name: &str| {
        let kept = [
            "screenshots",
            "serial grep",
            "host stdout",
            "Codex self-report",
        ]
        .into_iter()
        .filter(|exclusion| *exclusion != name)
        .collect::<Vec<_>>();
        with("diagnostic_only_exclusions", json!(kept))
    };
    const BOUNDARY: &str = "HOTLOAD_CLOSEOUT_PROOF_BOUNDARY_INVALID";
    const RECEIPT: &str = "DEV_LOOP_GUEST_RECEIPT_REQUIRED";
    let blocked_live = bad("HOTLOAD_GUEST_RECEIPT_MISSING");
    let unhealthy = bad("TARGET_UNHEALTHY");
    let stale = bad("BASELINE_STALE");
    for (hotload, receipt, health, baseline, live, reason) in [
        ("off", true, &good, &good, live.clone(), RECEIPT),
        ("changed", false, &good, &good, live.clone(), RECEIPT),
        (
            "changed",
            true,
            &unhealthy,
            &good,
            live.clone(),
            "TARGET_UNHEALTHY",
        ),
        (
            "changed",
            true,
            &good,
            &stale,
            live.clone(),
            "BASELINE_STALE",
        ),
        (
            "changed",
            true,
            &good,
            &good,
            blocked_live,
            "HOTLOAD_GUEST_RECEIPT_MISSING",
        ),
        (
            "changed",
            true,
            &good,
            &good,
            with("release_proof", json!(true)),
            BOUNDARY,
        ),
        (
            "changed",
            true,
            &good,
            &good,
            with("hotload_is_release_proof", Value::Null),
            BOUNDARY,
        ),
        (
            "changed",
            true,
            &good,
            &good,
            missing_exclusion("screenshots"),
            BOUNDARY,
        ),
        (
            "changed",
            true,
            &good,
            &good,
            missing_exclusion("serial grep"),
            BOUNDARY,
        ),
        (
            "changed",
            true,
            &good,
            &good,
            missing_exclusion("host stdout"),
            BOUNDARY,
        ),
        (
            "changed",
            true,
            &good,
            &good,
            missing_exclusion("Codex self-report"),
            BOUNDARY,
        ),
    ] {
        let closeout = closeout(hotload, receipt, health, baseline, &live);
        assert_eq!(closeout["acceptance_eligible"], false, "{reason}: {live}");
        assert_eq!(closeout["evidence_verdict"]["acceptance_eligible"], false);
        assert_eq!(closeout["blocking_reason"], reason, "{live}");
        assert_eq!(closeout["typed_schema_valid"], true, "{reason}");
    }
}

#[test]
fn only_the_targets_own_accepted_snapshot_is_its_baseline() {
    let dir = tempfile::tempdir().expect("tempdir");
    let session = dir.path().join("target-session.json");
    let receipt_path = dir.path().join("baseline-snapshot-receipt.json");
    let receipt = json!({
        "schema": "kagiroi.autogenesis.target_snapshot_receipt.v1",
        "tag": "baseline-dawn-ready",
        "target": {"git": {"status_digest": "sha256:source"}},
        "acceptance_eligible": true,
    });
    let missing = preflight_baseline_probe_value(Some(&session), "dawn-ready");
    assert_eq!(missing["blocking_reason"], "BASELINE_ARTIFACT_MISSING");
    let no_target = preflight_baseline_probe_value(None, "dawn-ready");
    assert_eq!(
        no_target["blocking_reason"],
        "TARGET_SESSION_MISSING_FOR_BASELINE"
    );

    write_json(&receipt_path, &receipt).expect("receipt");
    let accepted = preflight_baseline_probe_value(Some(&session), "dawn-ready");
    assert_eq!(accepted["acceptance_eligible"], true, "{accepted:#}");
    assert_eq!(accepted["baseline_artifact"], receipt);
    for (key, value) in [
        ("acceptance_eligible", json!(false)),
        ("tag", json!("baseline-kernel-ready")),
        ("tag", Value::Null),
        (
            "schema",
            json!("kagiroi.autogenesis.target_restore_receipt.v1"),
        ),
    ] {
        let mut changed = receipt.clone();
        changed[key] = value;
        write_json(&receipt_path, &changed).expect("receipt");
        let probe = preflight_baseline_probe_value(Some(&session), "dawn-ready");
        assert_eq!(probe["acceptance_eligible"], false, "{key}");
        assert_eq!(probe["blocking_reason"], "BASELINE_NOT_ACCEPTANCE_ELIGIBLE");
    }
}

/// A baseline of another source is stale only when the change reaches the guest.
#[test]
fn a_baseline_of_another_source_is_stale_when_the_change_reaches_the_guest() {
    let probe = |digest: &str| {
        json!({
            "acceptance_eligible": true,
            "baseline_artifact": {"target": {"git": {"status_digest": digest}}},
        })
    };
    let impact = |effect: &str| {
        json!({
            "git": {"status_digest": "sha256:now"},
            "classifications": [{"baseline_effect": effect}],
        })
    };
    let reaches = "display-ready-and-later-invalid";
    let harmless = "guest-baseline-may-remain-valid";
    for (digest, effect, reason) in [
        ("sha256:now", reaches, "not_applicable"),
        ("sha256:old", harmless, "not_applicable"),
        ("sha256:old", reaches, "BASELINE_STALE"),
    ] {
        let report = dev_loop_baseline_report_value(&probe(digest), &impact(effect), "dawn-ready");
        assert_eq!(report["blocking_reason"], reason, "{digest} {effect}");
        assert_eq!(report["acceptance_eligible"], reason == "not_applicable");
    }
    let not_ready = dev_loop_baseline_report_value(
        &json!({"acceptance_eligible": false}),
        &impact(harmless),
        "dawn-ready",
    );
    assert_eq!(not_ready["blocking_reason"], "BASELINE_NOT_READY");
}

#[test]
fn impact_engine_keeps_docs_only_out_of_full_qemu_and_invalidates_displayos() {
    let git = json!({"status_digest": "test"});
    let docs = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["docs/ops/runbooks/autogenesis-xtask-cli.md".to_string()],
        json!({"acceptance_eligible": true}),
    );
    let docs_selection = scenario_selection_report_value(&docs, "frontier-only");
    let docs_plan = minimal_verification_plan_value(&docs_selection);
    let docs_invalidation = baseline_invalidation_from_impact_engine_value(&docs);
    assert_eq!(docs["schema"], "kagiroi.autogenesis.impact_engine.v1");
    assert_eq!(docs["acceptance_eligible"], true);
    assert_eq!(docs["classifications"][0]["manifest_rule_id"], "docs");
    assert_eq!(
        docs["classifications"][0]["baseline_effect"],
        "guest-baseline-may-remain-valid"
    );
    assert_eq!(docs["docs_only_change_set"], true);
    assert_eq!(docs_selection["docs_only_triggers_full_qemu"], false);
    assert_eq!(docs_plan["docs_only_full_qemu_rejected"], true);
    assert_eq!(
        docs_plan["steps"],
        json!([
            "generation_preparation",
            "goal_current",
            "impact",
            "preflight",
            "gate_plan",
            "live",
            "cleanup",
            "review_decision"
        ])
    );
    assert_eq!(
        docs_plan["scenario_selection"]["full_qemu_run_required"],
        false
    );
    assert_eq!(docs_plan["release_proof"], false);
    assert_eq!(docs_plan["release_path_kept_strict"], true);
    assert_eq!(docs_invalidation["baseline_stale"], false);

    let displayos = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["libraryOS/displayos/src/ui/dawn.rs".to_string()],
        json!({"acceptance_eligible": true}),
    );
    let displayos_selection = scenario_selection_report_value(&displayos, "frontier-only");
    let displayos_invalidation = baseline_invalidation_from_impact_engine_value(&displayos);
    assert!(
        displayos_selection["selected_scenarios"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scenario| scenario == "hotload-displayos-dawn")
    );
    assert_eq!(displayos_invalidation["baseline_stale"], true);

    let artifact_stream = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["libraryOS/networkos/src/virtio/transport/mod.rs".to_string()],
        json!({"acceptance_eligible": true}),
    );
    let artifact_stream_selection =
        scenario_selection_report_value(&artifact_stream, "frontier-only");
    assert!(
        artifact_stream_selection["selected_scenarios"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scenario| scenario == "xchan2-artifact-stream")
    );
}
