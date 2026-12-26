//! Actual Flight admission/regression tests. Tiny fixture producers are not
//! controller Task performance or descendant-containment acceptance evidence.
use super::prejoin_lifecycle_tests as fixture;
use super::*;
use crate::{host_admission, policy::testing::checkout_policy, runtime};
use kagiroi_host_admission::{self as admission, HostRamConfig, managed::State};
use std::time::Instant;

fn managed_checkout(base: &Path, name: &str) -> PathBuf {
    managed_checkout_with(base, name, HostRamConfig::default().policy())
}
fn managed_checkout_with(base: &Path, name: &str, policy: admission::Policy) -> PathBuf {
    let root = fixture::checkout(base, name);
    // A migrated checkout may still have the old directory. It must use
    // the managed ledger alone even when that directory exists.
    fsio::create_private_dirs(&root.join(LEGACY_PRODUCER_GATE)).unwrap();
    let config = host_admission::CheckoutConfig {
        schema: host_admission::CONFIG_SCHEMA.into(),
        mode: "isolated_fixture".into(),
        ledger_dir: base.join("shared-ram"),
        policy,
        admission_wait_ms: 20_000,
        delegating_resident_bytes: 256 << 20,
        storage_parent: None,
        acceptance_eligible: false,
        release_proof: false,
    };
    crate::protected_data::write_json(&root.join(host_admission::CONFIG_PATH), &json!(config))
        .unwrap();
    root
}
fn ledger(base: &Path) -> admission::Ledger {
    match admission::read_stored(&base.join("shared-ram")).unwrap() {
        admission::Stored::Ledger(value) => value,
        _ => panic!("missing managed ledger"),
    }
}
fn root_records(root: &Path) -> Vec<PathBuf> {
    let directory = fixture::roots(root).owner_artifacts;
    let mut records = Vec::new();
    for action in fs::read_dir(directory).unwrap().flatten() {
        if !action.file_type().unwrap().is_dir() {
            continue;
        }
        for owner in fs::read_dir(action.path()).unwrap().flatten() {
            let record = owner.path().join("host-admission-root.v1.json");
            if record.is_file() {
                records.push(record);
            }
        }
    }
    records
}
fn no_legacy_reservation(root: &Path) {
    assert!(
        !root
            .join(LEGACY_PRODUCER_GATE)
            .join("request.json")
            .exists()
    );
}
fn write_report(base: &Path, name: &str, value: &Value) {
    fs::write(base.join(name), serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

#[test]
fn unknown_managed_producer_holds_claim_then_recovery_allows_exactly_one_successor() {
    let base = fixture::fixture();
    let first = managed_checkout(&base, "managed-producer");
    let failed = fixture::probe(&first, "build-unknown", 90);
    assert_ne!(failed["exit_code"], 0, "{failed}");
    assert_eq!(failed["builds"], 1, "{failed}");
    no_legacy_reservation(&first);
    let active_path = fixture::roots(&first).active;
    let original_active = fixture::json_at(&active_path);
    let held = ledger(&base);
    assert_eq!(held.managed_roots.len(), 1);
    assert!(matches!(held.managed_roots[0].state, State::Held(_)));
    assert_eq!(held.held_bytes(), 12_u64 << 30);
    assert!(held.managed_waiters.is_empty());
    let (marker_path, original_marker_bytes, original_marker) = fixture::marker(&base);
    assert_eq!(original_marker["state"], "building");

    let waiter = managed_checkout(&base, "managed-unknown-waiter");
    let blocked = fixture::probe(&waiter, "normal", 31);
    assert_ne!(blocked["exit_code"], 0, "{blocked}");
    assert_eq!(blocked["builds"], 0, "{blocked}");
    assert!(root_records(&waiter).is_empty());
    no_legacy_reservation(&waiter);
    assert_eq!(fs::read(&marker_path).unwrap(), original_marker_bytes);
    assert_eq!(fixture::json_at(&active_path), original_active);
    assert_eq!(ledger(&base).managed_roots, held.managed_roots);
    assert!(ledger(&base).managed_waiters.is_empty());

    let recovered = fixture::probe(&first, "recover", 90);
    assert_eq!(recovered["exit_code"], 0, "{recovered}");
    assert!(!active_path.exists());
    assert!(ledger(&base).managed_roots.is_empty());
    let closed = fixture::json_at(&marker_path);
    assert_eq!(closed["state"], "failed", "{closed}");
    let followers: Vec<_> = (0..3)
        .map(|n| managed_checkout(&base, &format!("managed-after-{n}")))
        .collect();
    let results = std::thread::scope(|scope| {
        followers
            .iter()
            .map(|root| scope.spawn(move || fixture::probe(root, "normal", 90)))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(results.iter().all(|r| r["exit_code"] == 0), "{results:#?}");
    assert_eq!(
        results
            .iter()
            .map(|r| r["builds"].as_u64().unwrap())
            .sum::<u64>(),
        1,
        "{results:#?}"
    );
    assert_eq!(
        followers
            .iter()
            .map(|r| root_records(r).len())
            .sum::<usize>(),
        1
    );
    for root in &followers {
        no_legacy_reservation(root);
    }
    let final_ledger = ledger(&base);
    assert!(
        final_ledger.managed_roots.is_empty()
            && final_ledger.managed_waiters.is_empty()
            && final_ledger.child_grants.is_empty()
    );
    let (_, _, last) = fixture::marker(&base);
    assert_eq!(last["state"], "published");
    write_report(
        &base,
        "managed-verified.json",
        &json!({"schema":"kagiroi.issue195.managed_flight_regression.v1",
        "unknown":failed,"held_ledger":held,"blocked_waiter":blocked,"recovery":recovered,
        "successors":results,"original_claim":original_marker,"closed_claim":closed,"final_claim":last,
        "final_ledger":final_ledger,"native_diagnostic":true,"fault_injection_after_actual_child_end":true,
        "acceptance_eligible":false,"release_proof":false}),
    );
}

fn execute(root: &Path, command: Vec<Vec<u8>>, interrupt: &AtomicI32) -> Value {
    let loaded = checkout_policy();
    let governance = runtime::os_owned_runtime(
        &loaded.policy.preexec.os_owned_runtime,
        &runtime::host_identity().system,
    )
    .unwrap();
    let git = Git::new(&loaded.policy, &governance.git);
    let home = crate::cargo_tool::account_home().unwrap();
    let env = vec![
        (b"PATH".to_vec(), b"/usr/bin:/bin:/usr/sbin:/sbin".to_vec()),
        (b"HOME".to_vec(), home.as_os_str().as_bytes().to_vec()),
        (b"LC_ALL".to_vec(), b"C".to_vec()),
    ];
    let outcome = run(Request {
        loaded: &loaded,
        git: git.clone(),
        python: governance.python,
        repo_root: root.into(),
        scope: b"managed-queue-negative".to_vec(),
        class: "authority-free-local-diagnostic".into(),
        command,
        passthrough: vec![],
        targets: Targets::default(),
        timeout_secs: Some(30),
        broker_wait_secs: 20,
        capture_stdout: false,
        env,
        native_platform: runtime::host_identity().system,
        source_before: sourcegen::source_generation(&git, root).unwrap(),
        request_started_mono_ms: hostproc::monotonic_ms(),
        interrupt,
    });
    let Outcome::Finished {
        exit_code,
        stdout,
        stderr,
        ..
    } = outcome
    else {
        panic!("not finished");
    };
    json!({"exit_code":exit_code,"stdout":String::from_utf8_lossy(&stdout),"stderr":String::from_utf8_lossy(&stderr)})
}
fn until(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "fixture did not reach its expected phase"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
#[test]
fn broker_queue_cancellation_never_holds_a_second_ram_grant_or_ticket() {
    let base = fixture::fixture();
    let root = managed_checkout(&base, "managed-queue");
    let ready = root.join("out/queue-child-ready");
    let release = root.join("out/queue-child-release");
    let script = "import pathlib,sys,time\np=pathlib.Path(sys.argv[1]);p.parent.mkdir(parents=True,exist_ok=True);p.write_text('ready')\nend=time.monotonic()+15\nwhile not pathlib.Path(sys.argv[2]).exists() and time.monotonic()<end: time.sleep(.02)\n";
    let first_argv = vec![
        b"/usr/bin/python3".to_vec(),
        b"-I".to_vec(),
        b"-S".to_vec(),
        b"-c".to_vec(),
        script.as_bytes().to_vec(),
        ready.as_os_str().as_bytes().to_vec(),
        release.as_os_str().as_bytes().to_vec(),
    ];
    let first_interrupt = AtomicI32::new(0);
    let queued_interrupt = AtomicI32::new(0);
    let (first, queued, while_queued) = std::thread::scope(|scope| {
        let first = scope.spawn(|| execute(&root, first_argv, &first_interrupt));
        until(|| ready.is_file());
        assert_eq!(ledger(&base).managed_roots.len(), 1);
        let queued =
            scope.spawn(|| execute(&root, vec![b"/usr/bin/true".to_vec()], &queued_interrupt));
        let flights = fixture::roots(&root).flights;
        until(|| {
            fs::read_dir(&flights)
                .unwrap()
                .flatten()
                .filter(|p| p.file_type().unwrap().is_dir())
                .count()
                == 2
        });
        std::thread::sleep(Duration::from_millis(300));
        let snapshot = ledger(&base);
        assert_eq!(snapshot.managed_roots.len(), 1);
        assert!(snapshot.managed_waiters.is_empty());
        queued_interrupt.store(libc::SIGTERM, Ordering::SeqCst);
        let queued = queued.join().unwrap();
        assert_eq!(queued["exit_code"], 128 + libc::SIGTERM, "{queued}");
        assert_eq!(root_records(&root).len(), 1);
        fs::write(&release, b"release").unwrap();
        (first.join().unwrap(), queued, snapshot)
    });
    assert_eq!(first["exit_code"], 0, "{first}");
    let receipts: Vec<_> = fs::read_dir(fixture::roots(&root).receipts)
        .unwrap()
        .flatten()
        .filter(|p| p.path().extension().is_some_and(|s| s == "json"))
        .map(|p| fixture::json_at(&p.path()))
        .collect();
    assert!(
        receipts
            .iter()
            .any(|r| r["request_metadata"]["scheduler_wait_v1"]["owner_pid"]
                .as_u64()
                .is_some_and(|pid| pid > 0)
                && r["request_metadata"]["scheduler_wait_v1"]["wait_phase"]
                    == "different_action_owner_wait"),
        "{receipts:#?}"
    );
    let ended = ledger(&base);
    assert!(ended.managed_roots.is_empty() && ended.managed_waiters.is_empty());
    write_report(
        &base,
        "managed-queue-verified.json",
        &json!({"schema":"kagiroi.issue195.managed_queue_regression.v1",
        "owner":first,"cancelled_queue":queued,"while_queued":while_queued,"ended":ended,
        "acceptance_eligible":false,"release_proof":false}),
    );
}

fn one_root_policy() -> admission::Policy {
    let mut policy = HostRamConfig::default().policy();
    policy.max_root_grants = 1;
    policy
}
fn owner_files(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let directory = fixture::roots(root).owner_artifacts;
    for action in fs::read_dir(directory).into_iter().flatten().flatten() {
        for owner in fs::read_dir(action.path()).into_iter().flatten().flatten() {
            if owner.path().join(name).is_file() {
                found.push(owner.path().join(name));
            }
        }
    }
    found
}
fn supervision_terminal(root: &Path) -> Value {
    let found = owner_files(
        root,
        "native-process-supervision-v1/supervision-terminal.json",
    );
    assert_eq!(found.len(), 1, "{found:?}");
    fixture::json_at(&found[0])
}
fn holder_argv(ready: &Path, release: &Path) -> Vec<Vec<u8>> {
    let script = "import pathlib,sys,time\np=pathlib.Path(sys.argv[1]);p.parent.mkdir(parents=True,exist_ok=True);p.write_text('ready')\nend=time.monotonic()+25\nwhile not pathlib.Path(sys.argv[2]).exists() and time.monotonic()<end: time.sleep(.02)\n";
    vec![
        b"/usr/bin/python3".to_vec(),
        b"-I".to_vec(),
        b"-S".to_vec(),
        b"-c".to_vec(),
        script.as_bytes().to_vec(),
        ready.as_os_str().as_bytes().to_vec(),
        release.as_os_str().as_bytes().to_vec(),
    ]
}
fn marker_argv(marker: &Path) -> Vec<Vec<u8>> {
    vec![
        b"/usr/bin/touch".to_vec(),
        marker.as_os_str().as_bytes().to_vec(),
    ]
}

/// B work 3a: an owner waiting for RAM (not for the broker queue) withdraws
/// its ticket on cancellation; it never held a root and its child never ran.
#[test]
fn ram_wait_cancellation_withdraws_the_ticket_without_a_root_or_child() {
    let base = fixture::fixture();
    let holder = managed_checkout_with(&base, "ram-holder", one_root_policy());
    let waiter = managed_checkout_with(&base, "ram-waiter", one_root_policy());
    let ready = holder.join("out/ram-holder-ready");
    let release = holder.join("out/ram-holder-release");
    let marker = waiter.join("out/ram-waiter-child-ran");
    let holder_interrupt = AtomicI32::new(0);
    let waiter_interrupt = AtomicI32::new(0);
    let (held, cancelled, while_waiting, after_cancel) = std::thread::scope(|scope| {
        let held =
            scope.spawn(|| execute(&holder, holder_argv(&ready, &release), &holder_interrupt));
        until(|| ready.is_file());
        assert_eq!(ledger(&base).managed_roots.len(), 1);
        let cancelled = scope.spawn(|| execute(&waiter, marker_argv(&marker), &waiter_interrupt));
        until(|| ledger(&base).managed_waiters.len() == 1);
        let while_waiting = ledger(&base);
        assert_eq!(while_waiting.managed_roots.len(), 1);
        assert!(root_records(&waiter).is_empty());
        waiter_interrupt.store(libc::SIGTERM, Ordering::SeqCst);
        let cancelled = cancelled.join().unwrap();
        let after_cancel = ledger(&base);
        fs::write(&release, b"release").unwrap();
        (held.join().unwrap(), cancelled, while_waiting, after_cancel)
    });
    assert_eq!(held["exit_code"], 0, "{held}");
    assert_eq!(cancelled["exit_code"], 75, "{cancelled}");
    assert!(!marker.exists(), "child must not start");
    assert!(root_records(&waiter).is_empty());
    assert!(after_cancel.managed_waiters.is_empty(), "{after_cancel:?}");
    assert_eq!(after_cancel.managed_roots.len(), 1);
    let failures = owner_files(&waiter, "host-admission-failure.v1.json");
    assert_eq!(failures.len(), 1);
    let failure = fixture::json_at(&failures[0]);
    assert_eq!(failure["child_started"], false, "{failure}");
    assert!(
        failure["error"]
            .as_str()
            .unwrap()
            .contains("host_admission_cancelled"),
        "{failure}"
    );
    let attempts = failure["attempts"].as_array().unwrap();
    assert!(attempts.iter().any(|a| a["withdrawn"] == true), "{failure}");
    assert!(
        ledger(&base)
            .managed_history
            .iter()
            .any(|h| h.reason.contains("host_admission_cancelled")),
        "cancellation must stay in the ledger history"
    );
    let ended = ledger(&base);
    assert!(ended.managed_roots.is_empty() && ended.managed_waiters.is_empty());
    write_report(
        &base,
        "ram-wait-cancellation-verified.json",
        &json!({"schema":"kagiroi.issue195.managed_ram_wait_cancellation.v1",
        "holder":held,"cancelled":cancelled,"while_waiting":while_waiting,
        "after_cancel":after_cancel,"failure_record":failure,"ended":ended,
        "acceptance_eligible":false,"release_proof":false}),
    );
}

/// B work 3b: the owner is cancelled after the root grant and before spawn.
/// `begin` refuses, no child starts, and the root never reaches Started.
#[test]
fn cancellation_between_grant_and_spawn_is_typed_and_starts_no_child() {
    let base = fixture::fixture();
    let root = managed_checkout(&base, "grant-cancel");
    let marker = root.join("out/grant-cancel-child-ran");
    let interrupt: &'static AtomicI32 = Box::leak(Box::new(AtomicI32::new(0)));
    let observed = std::sync::Arc::new(std::sync::Mutex::new(None));
    let seen = observed.clone();
    let ledger_dir = base.clone();
    host_admission::begin_test_hook::set(&root, move || {
        *seen.lock().unwrap() = Some(ledger(&ledger_dir));
        interrupt.store(libc::SIGTERM, Ordering::SeqCst);
    });
    let outcome = execute(&root, marker_argv(&marker), interrupt);
    let at_edge = observed.lock().unwrap().clone().expect("hook ran");
    assert_eq!(at_edge.managed_roots.len(), 1);
    assert!(matches!(at_edge.managed_roots[0].state, State::Reserved));
    assert_ne!(outcome["exit_code"], 0, "{outcome}");
    assert!(!marker.exists(), "child must not start");
    assert!(
        owner_files(&root, "host-admission-start.v1.json").is_empty(),
        "begin must not be recorded"
    );
    let after = ledger(&base);
    assert!(
        after
            .managed_roots
            .iter()
            .all(|r| !matches!(r.state, State::Started)),
        "{after:?}"
    );
    assert!(after.child_grants.is_empty());
    let supervision = supervision_terminal(&root);
    assert_eq!(
        supervision["launch_error"],
        "host_admission_rejected: host_admission_cancelled"
    );
    assert_eq!(supervision["lanes"], json!([]));
    // The refused grant is closed by its original handle as NotStarted.
    assert!(after.managed_roots.is_empty(), "{after:?}");
    assert_eq!(
        after
            .managed_history
            .iter()
            .map(|h| h.reason.as_str())
            .collect::<Vec<_>>(),
        ["not_started"],
        "{after:?}"
    );
    assert_eq!(
        owner_files(&root, "host-admission-unstarted.v1.json").len(),
        1
    );
    write_report(
        &base,
        "grant-spawn-cancellation-verified.json",
        &json!({"schema":"kagiroi.issue195.managed_grant_spawn_cancellation.v1",
        "outcome":outcome,"ledger_at_edge":at_edge,"ledger_after":after,
        "root_record":root_records(&root).first().map(|p| fixture::json_at(p)),
        "acceptance_eligible":false,"release_proof":false}),
    );
}

/// B work 3b': the frozen checkout config changes between grant and spawn
/// (owner/config fence lost). The start is refused and no child runs.
#[test]
fn config_change_between_grant_and_spawn_is_typed_and_starts_no_child() {
    let base = fixture::fixture();
    let root = managed_checkout(&base, "grant-fence");
    let marker = root.join("out/grant-fence-child-ran");
    let config = root.join(host_admission::CONFIG_PATH);
    let original = fs::read(&config).unwrap();
    let hook_config = config.clone();
    host_admission::begin_test_hook::set(&root, move || {
        let mut value: Value = serde_json::from_slice(&fs::read(&hook_config).unwrap()).unwrap();
        value["admission_wait_ms"] = json!(value["admission_wait_ms"].as_u64().unwrap() + 1);
        crate::protected_data::write_json(&hook_config, &value).unwrap();
    });
    let interrupt = AtomicI32::new(0);
    let outcome = execute(&root, marker_argv(&marker), &interrupt);
    assert_ne!(outcome["exit_code"], 0, "{outcome}");
    assert!(!marker.exists(), "child must not start");
    assert!(owner_files(&root, "host-admission-start.v1.json").is_empty());
    let after = ledger(&base);
    assert!(
        after
            .managed_roots
            .iter()
            .all(|r| !matches!(r.state, State::Started)),
        "{after:?}"
    );
    let supervision = supervision_terminal(&root);
    assert_eq!(
        supervision["launch_error"],
        "host_admission_rejected: host_admission_config_changed"
    );
    assert_eq!(supervision["lanes"], json!([]));
    // The original handle closes the refused grant as NotStarted even though
    // the live config changed; retirement then uses the frozen record.
    assert!(after.managed_roots.is_empty(), "{after:?}");
    assert_eq!(
        after
            .managed_history
            .iter()
            .map(|h| h.reason.as_str())
            .collect::<Vec<_>>(),
        ["not_started"],
        "{after:?}"
    );
    write_report(
        &base,
        "grant-spawn-config-fence-verified.json",
        &json!({"schema":"kagiroi.issue195.managed_grant_spawn_fence.v1",
        "outcome":outcome,"ledger_after":after,
        "active_retained":fixture::roots(&root).active.exists(),
        "config_changed":fs::read(&config).unwrap() != original,
        "acceptance_eligible":false,"release_proof":false}),
    );
}

/// B work 3c probe: a grandchild that leaves the broker's POSIX session and
/// outlives the wrapped command. Native same-session supervision cannot see
/// it; the root is released on the session-scope terminal. This pins that the
/// evidence states the limit (no descendant-lifetime / escape-observation
/// claim) so the release is never read as descendant termination proof.
#[test]
fn session_escaping_descendant_is_outside_native_observation_and_recorded_unproven() {
    let base = fixture::fixture();
    let root = managed_checkout(&base, "escaped");
    let pid_file = root.join("out/escaped-grandchild.pid");
    let script = "import os,pathlib,sys,time\np=pathlib.Path(sys.argv[1]);p.parent.mkdir(parents=True,exist_ok=True)\nif os.fork()==0:\n    os.setsid()\n    if os.fork()==0:\n        devnull=os.open('/dev/null',os.O_RDWR)\n        [os.dup2(devnull,fd) for fd in (0,1,2)]\n        p.write_text(str(os.getpid()))\n        time.sleep(40)\n    os._exit(0)\nos.wait()\nend=time.monotonic()+10\nwhile not p.exists() and time.monotonic()<end: time.sleep(.02)\n";
    let argv = vec![
        b"/usr/bin/python3".to_vec(),
        b"-I".to_vec(),
        b"-S".to_vec(),
        b"-c".to_vec(),
        script.as_bytes().to_vec(),
        pid_file.as_os_str().as_bytes().to_vec(),
    ];
    let interrupt = AtomicI32::new(0);
    let outcome = execute(&root, argv, &interrupt);
    let grandchild: i32 = fs::read_to_string(&pid_file)
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .unwrap_or(0);
    // SAFETY: kill(pid, 0) only probes existence.
    let alive_after = grandchild > 0 && unsafe { libc::kill(grandchild, 0) } == 0;
    let after = ledger(&base);
    if grandchild > 0 {
        // SAFETY: fixture cleanup of the process this test created.
        unsafe { libc::kill(grandchild, libc::SIGKILL) };
    }
    let diagnostics = owner_files(&root, "native-same-posix-session-diagnostic.json");
    let diagnostic = diagnostics.first().map(|p| fixture::json_at(p));
    write_report(
        &base,
        "escaped-descendant-probe.json",
        &json!({"schema":"kagiroi.issue195.managed_escaped_descendant_probe.v1",
        "outcome":outcome,"grandchild_pid":grandchild,"grandchild_alive_after_flight":alive_after,
        "ledger_after":after,"session_diagnostic":diagnostic,
        "finding":"root released on same-session terminal while a session-escaping descendant was alive",
        "native_diagnostic":true,"containment_claim":false,
        "acceptance_eligible":false,"release_proof":false}),
    );
    assert_eq!(outcome["exit_code"], 0, "{outcome}");
    assert!(
        grandchild > 0 && alive_after,
        "probe precondition: {outcome}"
    );
    let diagnostic = diagnostic.expect("session diagnostic");
    assert_eq!(diagnostic["containment_scope"], "same_posix_session");
    assert_eq!(diagnostic["descendant_lifetime_complete"], false);
    assert_eq!(diagnostic["escape_observation_complete"], false);
    assert_eq!(diagnostic["acceptance_eligible"], false);
    assert!(after.managed_roots.is_empty(), "{after:?}");
}

/// B: an owner that lost its original handle after a config change between
/// grant and spawn (crash model) leaves a Reserved root. It is not released by
/// the flight's return or PID loss; only retirement with the verified original
/// terminal (existing recovery) releases it, using the Active's frozen record
/// because the live config no longer matches.
#[test]
fn reserved_root_after_config_change_is_released_only_by_verified_terminal() {
    let base = fixture::fixture();
    let root = managed_checkout(&base, "grant-fence-lost");
    let marker = root.join("out/grant-fence-lost-child-ran");
    let config = root.join(host_admission::CONFIG_PATH);
    let hook_config = config.clone();
    let hook_root = root.clone();
    host_admission::begin_test_hook::set(&root, move || {
        let mut value: Value = serde_json::from_slice(&fs::read(&hook_config).unwrap()).unwrap();
        value["admission_wait_ms"] = json!(value["admission_wait_ms"].as_u64().unwrap() + 1);
        crate::protected_data::write_json(&hook_config, &value).unwrap();
        host_admission::begin_test_hook::lose_handle(&hook_root);
    });
    let interrupt = AtomicI32::new(0);
    let outcome = execute(&root, marker_argv(&marker), &interrupt);
    assert_ne!(outcome["exit_code"], 0, "{outcome}");
    assert!(!marker.exists(), "child must not start");
    assert!(owner_files(&root, "host-admission-unstarted.v1.json").is_empty());
    let after = ledger(&base);
    let releases = owner_files(&root, "host-admission-release.v1.json");
    let release = releases.first().map(|p| fixture::json_at(p));
    write_report(
        &base,
        "reserved-root-frozen-recovery.json",
        &json!({"schema":"kagiroi.issue195.managed_reserved_root_recovery.v1",
        "outcome":outcome,"ledger_after":after,"release":release,
        "active_retained":fixture::roots(&root).active.exists(),
        "acceptance_eligible":false,"release_proof":false}),
    );
    let reasons: Vec<_> = after
        .managed_history
        .iter()
        .map(|h| h.reason.as_str())
        .collect();
    assert_eq!(reasons, ["termination_confirmed"], "{after:?}");
    assert!(after.managed_roots.is_empty(), "{after:?}");
    let release = release.expect("verified release record");
    assert_eq!(release["settlement"]["released"], true, "{release}");
    assert!(after.managed_history[0].terminal.is_some());
}
