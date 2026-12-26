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
        gate_receipts(&serde_json::to_vec(&report).unwrap()).unwrap(),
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
            gate_receipts(&serde_json::to_vec(&bad).unwrap()).is_err(),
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
    let read = |v: Value| gate_receipts(&serde_json::to_vec(&json!({"measurements":[v]})).unwrap());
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
    assert!(gate_receipts(&serde_json::to_vec(&duplicate).unwrap()).is_err());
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
