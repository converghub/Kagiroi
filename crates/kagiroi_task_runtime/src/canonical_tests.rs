use super::*;
use autogenesis_core::gate_executor::cargo_gate_args;
use serde_json::json;

const BASE: &str = "60cb98345603a5ec41655a9133e527215f02ab96";
const GENERATION: &str = "sha256:27fca4bbdfc6580d5c663bbc65875e6402c6c887e9a809ea110edf843a4d3083";

fn cycle(verdict: (&str, &str, &str), live: &str) -> Value {
    let phase = |name: &str, status: &str| json!({"phase": name, "status": status, "blocking_reason": if status == "passed" || status == "not_required" { "not_applicable" } else { "FAST_PATH_TARGET_UNAVAILABLE" }});
    json!({
        "schema": CYCLE_SCHEMA, "cycle_id": "development-cycle-1-x", "base": BASE,
        "verdict": verdict.0, "status": verdict.1, "blocking_reason": verdict.2,
        "source_generation": GENERATION, "final_source_generation": GENERATION,
        "phases": [
            phase("generation_preparation", "passed"), phase("goal_current", "passed"),
            phase("impact", "passed"), phase("preflight", "not_required"),
            phase("gate_plan", "passed"), phase("live", live), phase("cleanup", "passed"),
            phase("review_decision", "passed"),
        ],
    })
}

const PASS: (&str, &str, &str) = (
    "diagnostic_only",
    "done",
    "NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF",
);

fn gate_verdict(id: &str, execution: Option<&str>, accepted: bool) -> (String, Vec<u8>) {
    let mut value = json!({"gate_id": id, "acceptance_eligible": accepted});
    if let Some(execution) = execution {
        value["candidate_execution"] = json!(execution);
    }
    (id.to_string(), serde_json::to_vec(&value).unwrap())
}

#[test]
fn only_direct_cargo_test_and_check_run_in_the_sandbox() {
    assert_eq!(
        cargo_gate_args("cargo test --package improvementd").unwrap(),
        ["test", "--package", "improvementd", "--offline", "--locked"]
    );
    assert_eq!(
        cargo_gate_args("cargo test --package a --lib --tests -- --test-threads=1").unwrap(),
        [
            "test",
            "--package",
            "a",
            "--lib",
            "--tests",
            "--offline",
            "--locked",
            "--",
            "--test-threads=1"
        ]
    );
    assert_eq!(
        cargo_gate_args("cargo check --offline --package a").unwrap(),
        ["check", "--offline", "--package", "a", "--locked"]
    );
    for refused in [
        "cargo run --package xtask -- autogenesis host-gate --gate-id x",
        "cargo xt autogenesis host-gate",
        "cargo build --package a",
        "python3 -I scripts/x.py",
        "bash scripts/x.sh",
        "cargo test --package a; rm -rf /",
        "cargo test --package a && true",
        "cargo test --package $(id)",
        "cargo test  --package a",
        "cargo test --package 'a'",
        "env X=1 cargo test",
        "cargo",
    ] {
        assert_eq!(cargo_gate_args(refused), None, "{refused}");
    }
}

#[test]
fn only_a_local_pass_of_this_base_and_generation_with_isolated_gates_passes() {
    let ok = serde_json::to_vec(&cycle(PASS, "not_required")).unwrap();
    let isolated = [gate_verdict(
        "cargo-test-1",
        Some("seatbelt_rust_cargo"),
        true,
    )];
    let parsed = parse_cycle(&ok, &isolated, BASE, GENERATION, None).unwrap();
    assert_eq!(parsed.gates.len(), 1);
    assert_eq!(parsed.verdict, "diagnostic_only");
    let reason = |record: &[u8], gates: &[(String, Vec<u8>)], base: &str, generation: &str| {
        parse_cycle(record, gates, base, generation, None)
            .unwrap_err()
            .to_string()
    };
    let other = "1".repeat(40);
    assert!(
        reason(&ok, &isolated, &other, GENERATION).contains("development_cycle_subject_mismatch")
    );
    let wrong = format!("sha256:{}", "0".repeat(64));
    assert!(reason(&ok, &isolated, BASE, &wrong).contains("development_cycle_generation_mismatch"));
    let mut moved = cycle(PASS, "not_required");
    moved["final_source_generation"] = json!(wrong);
    assert!(
        reason(
            &serde_json::to_vec(&moved).unwrap(),
            &isolated,
            BASE,
            GENERATION
        )
        .contains("development_cycle_generation_mismatch")
    );
    // A blocked cycle stops the Task with the cycle's own reason.
    let blocked = cycle(
        ("blocked", "blocked", "INVALIDATED_GATE_FAILED"),
        "not_required",
    );
    assert!(
        reason(
            &serde_json::to_vec(&blocked).unwrap(),
            &isolated,
            BASE,
            GENERATION
        )
        .contains("development_cycle_blocked:INVALIDATED_GATE_FAILED")
    );
    let live_block = cycle(
        ("blocked", "blocked", "LIVE_REQUIRED_BUT_NOT_ACCEPTED"),
        "typed_blocked",
    );
    assert!(matches!(
        parse_cycle(&serde_json::to_vec(&live_block).unwrap(), &isolated, BASE, GENERATION, None),
        Err(TaskError::Rejected(reason)) if reason == "development_cycle_blocked:LIVE_REQUIRED_BUT_NOT_ACCEPTED"
    ));
    // What a cycle without the boot check records when everything else
    // passed: still no pass, but read apart from a failure.
    let remaining = |change: &dyn Fn(&mut Value)| {
        let mut value = cycle(
            ("blocked", "blocked", "LIVE_REQUIRED_BUT_NOT_ACCEPTED"),
            "typed_blocked",
        );
        for phase in value["phases"].as_array_mut().unwrap() {
            if phase["phase"] == "live" {
                phase["blocking_reason"] = json!("LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED");
            } else if phase["phase"] == "review_decision" {
                phase["status"] = json!("blocked");
                phase["blocking_reason"] = json!("DEVELOPMENT_CYCLE_PHASES_NOT_ACCEPTED");
            }
        }
        change(&mut value);
        serde_json::to_vec(&value).unwrap()
    };
    let same = remaining(&|_| ());
    let read = read_cycle(&same, &isolated, BASE, GENERATION, None, Gates::Isolated).unwrap();
    assert!(read.boot_check_remaining);
    assert!(
        !read_cycle(&ok, &isolated, BASE, GENERATION, None, Gates::Isolated)
            .unwrap()
            .boot_check_remaining
    );
    assert!(
        reason(&same, &isolated, BASE, GENERATION)
            .contains("development_cycle_blocked:LIVE_REQUIRED_BUT_NOT_ACCEPTED")
    );
    // Its gates are held to the same terms.
    for (gates, refusal) in [
        (vec![], "development_cycle_executed_no_isolated_gate"),
        (
            vec![gate_verdict(
                "cargo-test-1",
                Some("seatbelt_rust_cargo"),
                false,
            )],
            "development_cycle_gate_not_accepted:cargo-test-1",
        ),
        (
            vec![gate_verdict("host-1", None, true)],
            "development_cycle_gate_not_isolated:host-1",
        ),
    ] {
        let error = read_cycle(&same, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap_err();
        assert!(error.to_string().contains(refusal), "{refusal}: {error}");
    }
    // Any other phase, reason or missing gate plan is an ordinary block.
    let phase = |name: &'static str, status: &'static str| {
        move |value: &mut Value| {
            for phase in value["phases"].as_array_mut().unwrap() {
                if phase["phase"] == name {
                    phase["status"] = json!(status);
                }
            }
        }
    };
    for other in [
        remaining(&phase("gate_plan", "blocked")),
        remaining(&phase("gate_plan", "not_required")),
        remaining(&phase("cleanup", "blocked")),
        remaining(&phase("impact", "blocked")),
        remaining(&|value| value["blocking_reason"] = json!("LOCAL_GATES_NOT_ACCEPTED")),
        remaining(&|value| {
            for phase in value["phases"].as_array_mut().unwrap() {
                if phase["phase"] == "live" {
                    phase["blocking_reason"] = json!("LIVE_VERIFICATION_PATH_MISSING");
                }
            }
        }),
    ] {
        let error =
            read_cycle(&other, &isolated, BASE, GENERATION, None, Gates::Isolated).unwrap_err();
        assert!(
            error.to_string().contains("development_cycle_blocked:"),
            "{error}"
        );
    }
    // Gates the isolated lane cannot run, with the boot check or without it.
    let left_gate = || {
        let mut value = json!({"gate_id": "host-gate", "acceptance_eligible": false,
            "candidate_execution": "not_isolatable", "process_exit_code": null,
            "process_exit_success": false,
            "blocking_reason": "CANDIDATE_EXECUTION_NOT_ISOLATABLE"});
        move |change: &dyn Fn(&mut Value)| {
            change(&mut value);
            ("host-gate".to_string(), serde_json::to_vec(&value).unwrap())
        }
    };
    let gates_left = |live: (&str, &str), change: &dyn Fn(&mut Value)| {
        remaining(&|value| {
            value["blocking_reason"] = json!("LOCAL_GATES_NOT_ACCEPTED");
            for phase in value["phases"].as_array_mut().unwrap() {
                if phase["phase"] == "gate_plan" {
                    phase["status"] = json!("blocked");
                    phase["blocking_reason"] = json!("GATES_LEFT_OUTSIDE_ISOLATION");
                } else if phase["phase"] == "live" {
                    phase["status"] = json!(live.0);
                    phase["blocking_reason"] = json!(live.1);
                }
            }
            change(value);
        })
    };
    let ran = gate_verdict("cargo-test-1", Some("seatbelt_rust_cargo"), true);
    let disabled = ("typed_blocked", "LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED");
    for live in [disabled, ("not_required", "not_applicable")] {
        let record = gates_left(live, &|_| {});
        let gates = [ran.clone(), left_gate()(&|_| {})];
        let read = read_cycle(&record, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap();
        assert!(read.boot_check_remaining);
        assert_eq!(read.gates[1].execution_kind, LEFT_OUTSIDE_ISOLATION);
        assert!(!read.gates[1].obligation_satisfied);
        assert!(reason(&record, &gates, BASE, GENERATION).contains("development_cycle_blocked:"));
        for (gates, refusal) in [
            (vec![ran.clone()], "development_cycle_left_gate_missing"),
            (
                vec![left_gate()(&|_| {})],
                "development_cycle_executed_no_isolated_gate",
            ),
            (
                vec![
                    gate_verdict("cargo-test-1", Some("seatbelt_rust_cargo"), false),
                    left_gate()(&|_| {}),
                ],
                "development_cycle_gate_not_accepted:cargo-test-1",
            ),
            (
                vec![
                    ran.clone(),
                    left_gate()(&|gate| gate["process_exit_code"] = json!(1)),
                ],
                "development_cycle_gate_not_isolated:host-gate",
            ),
            (
                vec![
                    ran.clone(),
                    left_gate()(&|gate| gate["blocking_reason"] = json!("STALE_SOURCE_GENERATION")),
                ],
                "development_cycle_gate_not_isolated:host-gate",
            ),
        ] {
            let error =
                read_cycle(&record, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap_err();
            assert!(error.to_string().contains(refusal), "{refusal}: {error}");
        }
    }
    let gates = [ran, left_gate()(&|_| {})];
    for other in [
        // Another failure, another reason, or a boot check that failed.
        gates_left(disabled, &phase("cleanup", "blocked")),
        gates_left(disabled, &|value| {
            for phase in value["phases"].as_array_mut().unwrap() {
                if phase["phase"] == "gate_plan" {
                    phase["blocking_reason"] = json!("INVALIDATED_GATE_FAILED");
                }
            }
        }),
        gates_left(("blocked", "LOCAL_GATES_NOT_ACCEPTED"), &|_| {}),
        gates_left(disabled, &|value| {
            value["blocking_reason"] = json!("STALE_SOURCE_GENERATION")
        }),
    ] {
        let error =
            read_cycle(&other, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap_err();
        assert!(
            error.to_string().contains("development_cycle_blocked:"),
            "{error}"
        );
    }
    // A gate left under a record that does not say so is refused.
    let error = read_cycle(&same, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("development_cycle_gate_not_isolated:host-gate"),
        "{error}"
    );
    // A phase that did not pass, even under a passing verdict.
    let live = cycle(PASS, "typed_blocked");
    assert!(
        reason(
            &serde_json::to_vec(&live).unwrap(),
            &isolated,
            BASE,
            GENERATION
        )
        .contains("development_cycle_blocked:FAST_PATH_TARGET_UNAVAILABLE")
    );
    // Gates: each isolated and accepted, at least one.
    let host = [gate_verdict("cargo-test-1", None, true)];
    assert!(
        reason(&ok, &host, BASE, GENERATION)
            .contains("development_cycle_gate_not_isolated:cargo-test-1")
    );
    let blocked_gate = [gate_verdict("host-gate", Some("not_isolatable"), false)];
    assert!(
        reason(&ok, &blocked_gate, BASE, GENERATION)
            .contains("development_cycle_gate_not_isolated:host-gate")
    );
    let failed = [gate_verdict(
        "cargo-test-1",
        Some("seatbelt_rust_cargo"),
        false,
    )];
    assert!(
        reason(&ok, &failed, BASE, GENERATION)
            .contains("development_cycle_gate_not_accepted:cargo-test-1")
    );
    assert!(
        reason(&ok, &[], BASE, GENERATION).contains("development_cycle_executed_no_isolated_gate")
    );
    let renamed = [(
        "cargo-test-1".to_string(),
        gate_verdict("other", Some("seatbelt_rust_cargo"), true).1,
    )];
    assert!(
        reason(&ok, &renamed, BASE, GENERATION)
            .contains("development_cycle_gate_verdict_unreadable")
    );
    assert!(
        reason(b"not json", &isolated, BASE, GENERATION).contains("development_cycle_unreadable")
    );
}

#[test]
fn gate_receipts_stay_inside_the_cycle_directory() {
    let receipt =
        |id: &str, path: &str| json!({"gate_id": id, "execution_receipt": {"path": path}});
    let ok = format!("{CYCLE_DIR}/gate-plan/gate-executions/cargo-test-1.json");
    let report = json!({"measurements": [receipt("cargo-test-1", &ok)]});
    assert_eq!(
        gate_receipts(&serde_json::to_vec(&report).unwrap(), Gates::Isolated).unwrap(),
        [GateReceipt {
            gate_id: "cargo-test-1".into(),
            path: ok.clone(),
            kind: GateResultKind::Fresh,
            digest: None
        }]
    );
    for bad in [
        json!({"measurements": [receipt("cargo-test-1", "/etc/passwd")]}),
        json!({"measurements": [receipt("cargo-test-1", &format!("{CYCLE_DIR}/gate-plan/gate-executions/../../x.json"))]}),
        json!({"measurements": [receipt("../x", &ok)]}),
        json!({"measurements": [receipt("cargo-test-1", &ok), receipt("cargo-test-1", &ok)]}),
        json!({}),
    ] {
        assert!(
            gate_receipts(&serde_json::to_vec(&bad).unwrap(), Gates::Isolated).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn reuse_measurement_requires_a_distinct_digest_bound_diagnostic_kind() {
    let id = crate::verification_reuse::POWER_GATE_ID;
    let bytes = b"a saved observation";
    let measurement = json!({"gate_id":id,"execution_kind":"reused_result","process_executed":false,
        "original_process_executed_this_cycle":false,"status_success":true,"diagnostic_obligation_satisfied":true,
        "role":"diagnostic_fallback","adoption_scope":"isolated_diagnostic","acceptance_eligible":false,
        "release_proof":false,"direct_merge":false,"deadline_exceeded":false,
        "reuse_observation":{"path":format!("{CYCLE_DIR}/gate-plan/gate-executions/{id}.reuse.json"),
            "digest":format!("sha256:{}",crate::sha256(bytes)),"exists":true}});
    let read = |v: Value| {
        gate_receipts(
            &serde_json::to_vec(&json!({"measurements":[v]})).unwrap(),
            Gates::Isolated,
        )
    };
    let receipts = read(measurement.clone()).unwrap();
    assert_eq!(receipts[0].kind, GateResultKind::Reuse);
    assert!(receipts[0].check_digest(bytes).is_ok());
    assert!(receipts[0].check_digest(b"a forged observation").is_err());
    for (path, value) in [
        ("/execution_kind", json!("fresh_execution")),
        ("/gate_id", json!("unknown")),
        ("/process_executed", json!(true)),
        ("/original_process_executed_this_cycle", json!(true)),
        ("/acceptance_eligible", json!(true)),
        ("/adoption_scope", json!("formal")),
        ("/reuse_observation/exists", json!(false)),
        ("/reuse_observation/digest", json!("sha256:00")),
        (
            "/reuse_observation/path",
            json!(format!("{CYCLE_DIR}/gate-plan/gate-executions/{id}.json")),
        ),
    ] {
        let mut changed = measurement.clone();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(read(changed).is_err(), "{path}");
    }
    let mut both = measurement.clone();
    both["execution_receipt"] = Value::Null;
    assert!(read(both).is_err());
    let mut missing = measurement.clone();
    missing["reuse_observation"]
        .as_object_mut()
        .unwrap()
        .remove("digest");
    assert!(read(missing).is_err());
    let duplicate = json!({"measurements":[measurement.clone(),measurement]});
    assert!(gate_receipts(&serde_json::to_vec(&duplicate).unwrap(), Gates::Isolated).is_err());
}

#[test]
fn self_reported_reuse_cannot_replace_the_required_isolated_gate() {
    let record = serde_json::to_vec(&cycle(PASS, "not_required")).unwrap();
    let observation = json!({"schema":crate::verification_reuse::OBSERVATION_SCHEMA,
        "execution_kind":"reused_result","acceptance_eligible":true,
        "candidate_execution":"seatbelt_rust_cargo"});
    let gates = [(
        crate::verification_reuse::POWER_GATE_ID.into(),
        serde_json::to_vec(&observation).unwrap(),
    )];
    assert!(
        parse_cycle(&record, &gates, BASE, GENERATION, None)
            .unwrap_err()
            .to_string()
            .contains("reuse_not_validated")
    );
}

#[test]
fn the_planner_does_not_judge_changes_to_its_own_inputs() {
    let changed = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    assert_eq!(
        planner_input_changed(&changed(&["tools/improvementd/src/lib.rs"])),
        None
    );
    assert!(planner_input_changed(&changed(&["xtask/src/main.rs"])).is_some());
    for path in [
        "tools/kagiroi_dev_controller/src/main.rs",
        "crates/autogenesis_core/src/gate_plan.rs",
        "crates/autogenesis_core/src/gate_executor.rs",
        "crates/kagiroi_gate_plan_report/src/lib.rs",
        "crates/kagiroi_task_runtime/src/gate_lane.rs",
        "tools/kagiroi_broker/src/lib.rs",
    ] {
        assert!(planner_input_changed(&changed(&[path])).is_some(), "{path}");
    }
    assert!(planner_input_changed(&changed(&["a", IMPACT_MANIFEST])).is_some());
    assert_eq!(
        planner_input_changed(&changed(&["xtaskish/src/lib.rs"])),
        None
    );
}

#[test]
fn only_staged_changes_means_the_worktree_is_the_index() {
    assert!(only_staged_changes(b""));
    assert!(only_staged_changes(b"A  src/lib.rs\0M  b.rs\0D  c.rs\0"));
    for refused in [
        &b" M src/lib.rs\0"[..],
        b"AM src/lib.rs\0",
        b"A  a.rs\0?? stray.txt\0",
        b"!! out/x\0",
        b"AD gone.rs\0",
        b"AT now-a-link\0",
    ] {
        assert!(
            !only_staged_changes(refused),
            "{:?}",
            String::from_utf8_lossy(refused)
        );
    }
}

/// The store is a private directory of the lanes root, made once; a lane's
/// opt-in is a new private file in its private `.git/kagiroi`, never
/// rewritten.
#[test]
fn the_origin_store_and_a_lane_opt_in_are_private_and_written_once() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let lanes = std::fs::canonicalize(temp.path()).unwrap();
    let store = origin_store(&lanes).unwrap();
    assert_eq!(store, lanes.join(ORIGIN_STORE));
    assert_eq!(std::fs::metadata(&store).unwrap().mode() & 0o7777, 0o700);
    assert_eq!(origin_store(&lanes).unwrap(), store, "made once, reused");
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o750)).unwrap();
    assert!(origin_store(&lanes).is_err(), "a shared store is refused");
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o700)).unwrap();
    let lane = lanes.join("t-1");
    std::fs::create_dir(&lane).unwrap();
    // Only a repository's own `.git` gets the opt-in.
    assert!(write_origin_opt_in(&lane, &store).is_err());
    std::fs::create_dir(lane.join(".git")).unwrap();
    write_origin_opt_in(&lane, &store).unwrap();
    let path = lane.join(ORIGIN_OPT_IN);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        origin_opt_in_bytes(&store).unwrap()
    );
    assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        std::fs::metadata(path.parent().unwrap()).unwrap().mode() & 0o7777,
        0o700
    );
    assert!(
        write_origin_opt_in(&lane, &store).is_err(),
        "never rewritten"
    );
}

/// The route record is read only from the producer's own owner directory,
/// named by the terminal path the lane broker printed last.
#[test]
fn the_route_record_is_read_from_the_producers_owner_directory() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let lane = std::fs::canonicalize(temp.path()).unwrap();
    assert!(xtask_route(&lane, b"").unwrap().is_none());
    let owner = lane.join("out/run/build-broker/owner-artifacts-v2/a/1.b");
    std::fs::create_dir_all(&owner).unwrap();
    let printed = format!(
        "evidence=out/run/build-singleflight/x.json\nevidence={}\n",
        owner.join("terminal.json").display()
    );
    assert!(
        xtask_route(&lane, printed.as_bytes()).unwrap().is_none(),
        "no record"
    );
    let record = json!({
        "schema": "kagiroi.build_flight_broker.prebuilt_xtask_origin_route.v1",
        "route": "placed", "key": "k", "acceptance_eligible": false,
    });
    let bytes = serde_json::to_vec(&record).unwrap();
    let path = owner.join(ORIGIN_ROUTE_RECORD);
    std::fs::write(&path, &bytes).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (value, digest) = xtask_route(&lane, printed.as_bytes()).unwrap().unwrap();
    assert_eq!(value, record);
    assert_eq!(digest, crate::sha256(&bytes));
    // A terminal outside the lane's owner artifacts is not this producer's.
    let outside = format!("evidence={}/terminal.json\n", temp.path().display());
    assert!(xtask_route(&lane, outside.as_bytes()).unwrap().is_none());
    // A record that claims acceptance is refused.
    let mut claimed = record.clone();
    claimed["acceptance_eligible"] = json!(true);
    std::fs::write(&path, serde_json::to_vec(&claimed).unwrap()).unwrap();
    assert!(xtask_route(&lane, printed.as_bytes()).is_err());
}

/// #195: `RunnerConfig::lane_cargo_bin` can only name the account's own
/// Rustup proxies, one absolute directory with the home read from the user
/// database; only the lane command's PATH changes.
#[test]
fn only_the_accounts_own_cargo_bin_can_be_put_on_a_lane_commands_path() {
    let expected = account_home().unwrap().join(".cargo").join("bin");
    let shown = expected.to_str().unwrap();
    for (value, reason) in [
        ("relative/bin".to_string(), "lane_cargo_bin_not_absolute"),
        (
            "/private/tmp/elsewhere/bin".to_string(),
            "lane_cargo_bin_not_the_account_proxy_directory",
        ),
        (
            format!("{shown}/"),
            "lane_cargo_bin_not_the_account_proxy_directory",
        ),
        (
            format!("{shown}/../bin"),
            "lane_cargo_bin_not_the_account_proxy_directory",
        ),
        (
            format!("{shown}:/usr/bin"),
            "lane_cargo_bin_not_a_single_directory",
        ),
        (format!("{shown}\n"), "lane_cargo_bin_control_character"),
    ] {
        assert_eq!(
            account_cargo_bin(Path::new(&value)),
            Err(TaskError::Rejected(reason.into())),
            "{value:?}"
        );
    }
    let mut command = LaneCommand {
        argv: vec!["/lane/out/broker/bin/kagiroi-broker".into()],
        cwd: PathBuf::from("/lane"),
        env: vec![
            ("HOME".into(), "/state/home".into()),
            ("PATH".into(), "/state/home/.cargo/bin:/usr/bin:/bin".into()),
        ],
    };
    let before = command.env.clone();
    assert_eq!(
        use_cargo_bin(&mut command, Path::new("relative/bin")),
        Err(TaskError::Rejected("lane_cargo_bin_not_absolute".into()))
    );
    assert_eq!(command.env, before);
    // The account's own directory is accepted where this host has one.
    if expected.is_dir() {
        use_cargo_bin(&mut command, &expected).unwrap();
        assert_eq!(
            command.env,
            vec![
                ("HOME".to_string(), "/state/home".to_string()),
                ("PATH".to_string(), format!("{shown}:/usr/bin:/bin")),
            ]
        );
    }
}

/// #195 PR2c: the lane's opt-in is exactly the bytes the lane broker reads
/// (`prebuilt::route::config_bytes`, asserted against the same literal in
/// the broker's route tests).
#[test]
fn the_origin_opt_in_is_the_brokers_exact_encoding() {
    assert_eq!(
        origin_opt_in_bytes(Path::new("/lanes/.xtask-origins")).unwrap(),
        b"{\"schema\":\"kagiroi.build_flight_broker.xtask_origin_store_config.v1\",\"store_root\":\"/lanes/.xtask-origins\"}\n"
    );
    for refused in ["relative/store", "/lanes/\u{e9}t\u{e9}"] {
        assert!(
            origin_opt_in_bytes(Path::new(refused)).is_err(),
            "{refused}"
        );
    }
}

/// The broker ends every flight it does not accept with one exit; its record
/// says whether that was the cycle's own verdict and nothing else.
#[test]
fn a_flight_refused_for_its_cycles_verdict_alone_is_told_apart_by_the_brokers_record() {
    let mut value = cycle(
        ("blocked", "blocked", "LIVE_REQUIRED_BUT_NOT_ACCEPTED"),
        "typed_blocked",
    );
    for phase in value["phases"].as_array_mut().unwrap() {
        if phase["phase"] == "live" {
            phase["blocking_reason"] = json!("LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED");
        } else if phase["phase"] == "review_decision" {
            phase["status"] = json!("blocked");
            phase["blocking_reason"] = json!("DEVELOPMENT_CYCLE_PHASES_NOT_ACCEPTED");
        }
    }
    let gates = [gate_verdict(
        "cargo-test-1",
        Some("seatbelt_rust_cargo"),
        true,
    )];
    let bytes = serde_json::to_vec(&value).unwrap();
    let read = read_cycle(&bytes, &gates, BASE, GENERATION, None, Gates::Isolated).unwrap();
    // As the broker wrote it for a real cycle that left only the boot check.
    let end = json!({
        "schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
        "cycle_id": read.cycle_id, "source_generation": GENERATION, "plan_only": false,
        "wrapper_exit_code": 1,
        "failures": ["DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO", "DEVELOPMENT_CYCLE_NOT_ACCEPTED",
            "DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_ACCEPTED"],
        "child_blocking_reason": "LIVE_REQUIRED_BUT_NOT_ACCEPTED",
        "child_blocking_reason_preserved": true,
        "blocking_reason": "LIVE_REQUIRED_BUT_NOT_ACCEPTED",
        "status": "awaiting_review", "verdict": "blocked", "blocked": true,
        "acceptance_eligible": false, "release_proof": false,
    });
    let alone =
        |end: &Value| refused_for_its_verdict_alone(&serde_json::to_vec(end).unwrap(), &read);
    assert!(alone(&end));
    for (field, other) in [
        ("schema", json!("kagiroi.other.v1")),
        ("cycle_id", json!("another-cycle")),
        (
            "source_generation",
            json!(format!("sha256:{}", "e".repeat(64))),
        ),
        ("plan_only", json!(true)),
        ("wrapper_exit_code", json!(101)),
        ("child_blocking_reason_preserved", json!(false)),
        ("child_blocking_reason", json!("LOCAL_GATES_NOT_ACCEPTED")),
        (
            "blocking_reason",
            json!("DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID"),
        ),
        ("failures", json!([])),
        (
            "failures",
            json!([
                "DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO",
                "DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID"
            ]),
        ),
    ] {
        let mut wrong = end.clone();
        wrong[field] = other;
        assert!(!alone(&wrong), "{field}");
    }
    assert!(!refused_for_its_verdict_alone(b"{", &read));
}

#[test]
fn the_owners_run_passes_only_with_every_gate_on_the_host_and_nothing_left() {
    // A gate the host ran names no isolation.
    let gates = [gate_verdict("cargo-test-1", None, true)];
    let record = |verdict, live: &str, reason: Option<&str>| {
        let mut value = cycle(verdict, live);
        if let Some(reason) = reason {
            for phase in value["phases"].as_array_mut().unwrap() {
                if phase["phase"] == "live" {
                    phase["blocking_reason"] = json!(reason);
                }
            }
        }
        serde_json::to_vec(&value).unwrap()
    };
    let read = |record: &[u8], gates: &[(String, Vec<u8>)]| {
        read_cycle(record, gates, BASE, GENERATION, None, Gates::Host)
    };
    let booted = record(PASS, "passed", None);
    let passed = read(&booted, &gates).unwrap();
    assert!(!passed.boot_check_remaining);
    assert_eq!(passed.gates.len(), 1);
    // The same record is none of an isolated verification's.
    assert!(read_cycle(&booted, &gates, BASE, GENERATION, None, Gates::Isolated).is_err());

    let blocked = ("blocked", "blocked", "LIVE_REQUIRED_BUT_NOT_ACCEPTED");
    let refusal = |result: Result<Cycle, TaskError>| result.err().unwrap().to_string();
    // What is left is no result here: the run is the one that leaves nothing.
    let left = record(
        blocked,
        "typed_blocked",
        Some("LIVE_REQUIRED_BUT_EXPLICITLY_DISABLED"),
    );
    assert!(
        refusal(read(&left, &gates))
            .contains("development_cycle_blocked:LIVE_REQUIRED_BUT_NOT_ACCEPTED")
    );
    let failed = record(blocked, "blocked", Some("LIVE_EXECUTION_FAILED"));
    assert!(refusal(read(&failed, &gates)).contains("development_cycle_blocked:"));
    // The Mac's one VM in use says nothing of the change.
    let busy = record(blocked, "typed_blocked", Some("SHARED_GUEST_SLOT_BUSY"));
    assert!(refusal(read(&busy, &gates)).contains("boot_check_vm_busy"));
    for (gates, reason) in [
        (
            [gate_verdict(
                "cargo-test-1",
                Some("seatbelt_rust_cargo"),
                true,
            )],
            "development_cycle_gate_not_on_host:cargo-test-1",
        ),
        (
            [gate_verdict("cargo-test-1", None, false)],
            "development_cycle_gate_not_accepted:cargo-test-1",
        ),
    ] {
        assert!(refusal(read(&booted, &gates)).contains(reason), "{reason}");
    }
}

#[test]
fn the_owners_run_is_the_repositorys_own_cycle_with_the_emulator_on_its_path() {
    let lane = Path::new("/lane");
    let command = own_cycle(lane, BASE).unwrap();
    let args: Vec<String> = command
        .argv
        .iter()
        .skip(1)
        .map(|arg| arg.to_string())
        .collect();
    assert_eq!(
        args,
        [
            "-I",
            "-S",
            "scripts/kagiroi_dev_cycle.py",
            "run",
            "--base",
            BASE,
            "--ensure-target"
        ]
    );
    let path = command.env.iter().find(|(key, _)| key == "PATH").unwrap();
    assert!(path.1.ends_with(":/opt/homebrew/bin"), "{}", path.1);
    // A change to what runs it is not for it to judge.
    let changed = |path: &str| own_cycle_input_changed(&[path.to_string()]);
    assert!(changed("scripts/kagiroi_dev_cycle.py"));
    assert!(!changed("libraryOS/displayos/src/browser_words.rs"));
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
fn only_the_owner_boot_launcher_watches_cpu_without_setting_the_inherited_timer() {
    use crate::cargo_domain::{TREE_DOMAIN, owner_boot_command, tree_supervised_command};
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("scripts")).unwrap();
    let inherited = |kind| {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(unsafe { libc::getrlimit(kind, &mut limit) }, 0);
        limit
    };
    let cpu = inherited(libc::RLIMIT_CPU);
    let inherited_fsize = inherited(libc::RLIMIT_FSIZE).rlim_max.min(8 << 30);
    std::fs::write(
        root.join(OWN_CYCLE),
        r#"
import resource, time
time.sleep(0.08)
cpu = resource.getrlimit(resource.RLIMIT_CPU)
print('watch' if cpu == (resource.RLIM_INFINITY,)*2 else 'kernel')
assert resource.getrlimit(resource.RLIMIT_FSIZE)[0] == EXPECT_FSIZE
assert resource.getrlimit(resource.RLIMIT_NOFILE)[0] <= 16384
assert resource.getrlimit(resource.RLIMIT_CORE)[0] == 0
"#
        .replace("EXPECT_FSIZE", &inherited_fsize.to_string()),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut wrong = own_cycle(&root, BASE).unwrap();
    wrong.argv.push("--unexpected".into());
    assert!(owner_boot_command(wrong, &root.join("wrong.json"), deadline).is_err());
    for owner in [false, true] {
        let request = own_cycle(&root, BASE).unwrap();
        let path = root.join(format!("receipt-{owner}.json"));
        let command = if owner {
            owner_boot_command(request, &path, deadline)
        } else {
            tree_supervised_command(
                request.argv,
                &root,
                request.env,
                &path,
                deadline,
                lane_limits(&[]),
            )
        }
        .unwrap();
        let result = crate::domain::execute(command, deadline, 4096, || false, TREE_DOMAIN);
        if owner && (cpu.rlim_cur != libc::RLIM_INFINITY || cpu.rlim_max != libc::RLIM_INFINITY) {
            assert!(
                matches!(result, Err(crate::TaskError::Rejected(reason)) if reason.starts_with("command_spawn_failed:"))
            );
            assert!(!path.exists());
            continue;
        }
        let receipt = result.unwrap();
        assert!(receipt.child_reaped);
        assert_eq!(
            receipt.exit_code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&receipt.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&receipt.stdout).trim(),
            if owner { "watch" } else { "kernel" }
        );
        let record = receipt.supervisor.unwrap();
        if owner {
            assert_eq!(record["cpu_watch"]["mode"], "sampled_per_process");
            assert_eq!(record["cpu_watch"]["hard_cpu_limit_claim"], false);
            assert_eq!(
                record["cpu_watch"]["threshold_seconds"],
                record["limits"]["cpu_seconds"]
            );
            assert!(record["cpu_watch"]["peak_observed_ns"].as_u64().unwrap() > 0);
        } else {
            assert!(record.get("cpu_watch").is_none());
        }
    }
}
