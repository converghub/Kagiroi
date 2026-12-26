//! Real owners stopped before any workload: guard-only requests and plain
//! owners stopped at visible ActiveV2 or while they hold the git-common guard,
//! and prebuilt producers killed before their durable publication plan. Each
//! attempt stops the actual broker process. An attempt that already reached a
//! launch record or an owner publication missed its frontier and is discarded,
//! never reinterpreted as prelaunch.
use super::*;
use kagiroi_broker::{fsio, hostproc, native_launch, native_recovery, protected_data as data};

const LOCK_META: &str = ".git/kagiroi/build-singleflight/repository.lock/meta.json";

struct Stopped {
    fixture: Checkout,
    payload: Vec<u8>,
    value: Value,
    owner: PathBuf,
    lock_pid: Option<i64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Frontier {
    Active,
    GuardHeld,
}

fn wait_stopped(pid: i32) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut status = 0;
        // SAFETY: the unreaped direct child; the wait is nonblocking.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == pid {
            assert!(
                libc::WIFSTOPPED(status),
                "prelaunch owner exited before stop"
            );
            return;
        }
        assert!(Instant::now() < deadline, "SIGSTOP was not observed");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Start one real owner and SIGKILL it at the requested frontier. `None` is a
/// missed frontier of this attempt; the caller discards that checkout.
fn stop_once(command: &dyn Fn(&Checkout) -> Vec<String>, frontier: Frontier) -> Option<Stopped> {
    let fixture = checkout();
    let root = fixture.root.clone();
    let args = command(&fixture);
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let log = fs::File::create(fixture.scratch.join("prelaunch-owner.log")).unwrap();
    let owner = binary(&root, &args)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    let pid = processes.owner.as_ref().unwrap().id() as i32;
    let birth = hostproc::observe(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut action = None;
    loop {
        if let Some(value) = fs::read(active(&root))
            .ok()
            .and_then(|bytes| data::unique_json(&bytes).ok())
            .filter(|value| value["pid"] == pid)
        {
            action = value["action_id"].as_str().map(str::to_string);
        }
        let ready = match (frontier, &action) {
            (_, None) => false,
            (Frontier::Active, Some(_)) => true,
            (Frontier::GuardHeld, Some(action)) => fs::read(root.join(LOCK_META))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|meta| {
                    meta["pid"] == pid && meta["scope"] == format!("broker-{}", &action[..16])
                }),
        };
        if ready {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break;
        }
        if processes
            .owner
            .as_mut()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_some()
        {
            return None;
        }
        assert!(Instant::now() < deadline, "prelaunch owner frontier");
        std::thread::sleep(Duration::from_micros(200));
    }
    wait_stopped(pid);
    // The guard may have been released between the observation and the stop.
    if frontier == Frontier::GuardHeld
        && !fs::read(root.join(LOCK_META))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|meta| meta["pid"] == pid)
    {
        processes.stop_owner();
        return None;
    }
    let payload = fs::read(active(&root)).unwrap();
    let value: Value = serde_json::from_slice(&payload).unwrap();
    let owner = PathBuf::from(value["owner_evidence_root"].as_str().unwrap());
    let lock_pid = (frontier == Frontier::GuardHeld).then_some(pid as i64);
    processes.stop_owner();
    let missed = [
        "result.json",
        "publication.json",
        "terminal.json",
        ".result.write.json",
        ".result.stage.json",
        ".terminal.write.json",
        "native-same-posix-session-diagnostic.json",
        "native-process-supervision-v1/.supervision-launch.write.json",
        "native-process-supervision-v1/.supervision-launch.stage.json",
    ]
    .iter()
    .any(|name| fsio::lexists(&owner.join(name)))
        || fsio::lexists(&native_launch::path(&owner))
        || fs::read_dir(owner.join("native-publication-reservations"))
            .unwrap()
            .flatten()
            .any(|entry| entry.metadata().unwrap().len() != 0);
    if missed {
        return None;
    }
    Some(Stopped {
        fixture,
        payload,
        value,
        owner,
        lock_pid,
    })
}

fn stop_before_launch(command: impl Fn(&Checkout) -> Vec<String>, frontier: Frontier) -> Stopped {
    for _ in 0..8 {
        if let Some(stopped) = stop_once(&command, frontier) {
            return stopped;
        }
    }
    panic!("every attempt missed the prelaunch frontier");
}

fn retirement(root: &Path, stopped: &Stopped) -> PathBuf {
    root.join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(stopped.value["action_id"].as_str().unwrap())
        .join(format!(
            "{}.{}.{}.json",
            stopped.value["lease_epoch"],
            stopped.value["owner_nonce"].as_str().unwrap(),
            fsio::sha256_hex(&stopped.payload)
        ))
}

/// The closed predecessor: original failure seed, no workload, no launch.
fn assert_prelaunch_failure(root: &Path, stopped: &Stopped) -> Value {
    let owner = &stopped.owner;
    let terminal = json_at(root, owner.join("terminal.json").to_str().unwrap());
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    assert_eq!(terminal["verdict"]["exit_code"], 78);
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["diagnostics"], json!([]));
    let record_path = native_recovery::prelaunch::terminal_path(owner);
    assert_eq!(
        terminal["process_custody"]["terminal_path"],
        record_path.to_string_lossy().as_ref()
    );
    let record = json_at(root, record_path.to_str().unwrap());
    assert_eq!(record["contract"], "NativePrelaunchRecoveryV1");
    assert_eq!(record["workload_launched"], false);
    assert_eq!(record["exit_status_observed"], false);
    assert!(record["exit_code"].is_null());
    assert_eq!(record["acceptance_eligible"], false);
    assert_eq!(record["release_proof"], false);
    assert_eq!(
        record["active_digest"],
        format!("sha256:{}", fsio::sha256_hex(&stopped.payload))
    );
    assert_eq!(
        record["publication_reservations"].as_array().unwrap().len(),
        4
    );
    let result = json_at(root, owner.join("result.json").to_str().unwrap());
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    assert_eq!(result["stale_owner_recovered"], true);
    assert_eq!(result["child_receipt"]["verified"], false);
    assert!(!native_launch::path(owner).exists());
    for entry in fs::read_dir(owner.join("native-publication-reservations")).unwrap() {
        let metadata = entry.unwrap().metadata().unwrap();
        assert_eq!((metadata.len(), metadata.nlink()), (0, 1));
    }
    assert_eq!(
        fs::read(retirement(root, stopped)).unwrap(),
        stopped.payload
    );
    assert!(!active(root).exists());
    terminal
}

#[test]
fn guard_only_owner_stopped_with_the_guard_closes_without_a_workload_and_keeps_the_guard() {
    let request = |_: &Checkout| {
        [
            "--scope",
            "prelaunch-guard-only",
            "--execution-class",
            FREE,
            "--timeout-secs",
            "60",
            "--",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
    };
    let stopped = stop_before_launch(request, Frontier::GuardHeld);
    let root = stopped.fixture.root.clone();
    let args = request(&stopped.fixture);
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let output = binary(&root, &args).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let adopted = json_at(&root, evidence(&output).last().unwrap());
    assert_eq!(adopted["role"], "joiner");
    assert_prelaunch_failure(&root, &stopped);
    // Recovery never removes the git-common guard of the dead owner.
    let meta = json_at(&root, LOCK_META);
    assert_eq!(meta["pid"], stopped.lock_pid.unwrap());
    // The next acquisition retires it through the stale-owner rule.
    let next = binary(
        &root,
        &flight_args(
            "prelaunch-successor",
            &["--timeout-secs", "60"],
            &["/usr/bin/true"],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(next.status.code(), Some(0), "{next:?}");
    assert!(!root.join(LOCK_META).exists());
}

#[test]
fn prelaunch_owners_close_once_and_resume_only_their_frozen_plan() {
    for (frontier, same_action) in [(Frontier::Active, true), (Frontier::GuardHeld, false)] {
        let command = |fixture: &Checkout| {
            let marker = fixture.scratch.join("workload.marker");
            let child = script(
                fixture,
                "prelaunch-workload.sh",
                &format!("echo run >> {}\n", marker.display()),
            );
            [
                "--scope",
                "prelaunch-plain",
                "--execution-class",
                FREE,
                "--timeout-secs",
                "60",
                "--",
                "/bin/sh",
            ]
            .iter()
            .map(|s| s.to_string())
            .chain([child])
            .collect::<Vec<_>>()
        };
        let stopped = stop_before_launch(command, frontier);
        let root = stopped.fixture.root.clone();
        let marker = stopped.fixture.scratch.join("workload.marker");
        let request = if same_action {
            command(&stopped.fixture)
        } else {
            flight_args(
                "prelaunch-other",
                &["--timeout-secs", "60"],
                &["/usr/bin/true"],
            )
            .iter()
            .map(|s| s.to_string())
            .collect()
        };
        let request = request.iter().map(String::as_str).collect::<Vec<_>>();
        let output = binary(&root, &request).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(if same_action { 78 } else { 0 }),
            "{output:?}"
        );
        let original = assert_prelaunch_failure(&root, &stopped);
        assert!(!marker.exists(), "recovery replayed the workload");
        if !same_action {
            assert!(!root.join(LOCK_META).exists());
            continue;
        }
        // Re-entry after a crash before the terminal: only the frozen plan
        // is resumed, even though the current source generation has moved.
        let owner = &stopped.owner;
        let terminal_bytes = fs::read(owner.join("terminal.json")).unwrap();
        let anchor = retirement(&root, &stopped);
        fs::remove_file(&anchor).unwrap();
        fsio::atomic_write(&active(&root), &stopped.payload, ".fixture-active-").unwrap();
        fs::rename(
            owner.join("terminal.json"),
            owner.join(".terminal.write.json"),
        )
        .unwrap();
        fs::write(root.join("seed.txt"), "moved source\n").unwrap();
        let other = flight_args(
            "prelaunch-resume",
            &["--timeout-secs", "60"],
            &["/usr/bin/true"],
        );
        let resumed = binary(&root, &other).output().unwrap();
        assert_eq!(resumed.status.code(), Some(0), "{resumed:?}");
        assert_eq!(
            fs::read(owner.join("terminal.json")).unwrap(),
            terminal_bytes
        );
        assert_eq!(
            json_at(&root, owner.join("terminal.json").to_str().unwrap()),
            original
        );
        assert!(!marker.exists());
    }
}

#[test]
fn prelaunch_recovery_preserves_launch_reservation_and_owner_frontiers() {
    let command = |fixture: &Checkout| {
        let child = script(fixture, "prelaunch-hold.sh", "exec sleep 30\n");
        [
            "--scope",
            "prelaunch-negative",
            "--execution-class",
            FREE,
            "--timeout-secs",
            "60",
            "--",
            "/bin/sh",
        ]
        .iter()
        .map(|s| s.to_string())
        .chain([child])
        .collect::<Vec<_>>()
    };
    let stopped = stop_before_launch(command, Frontier::Active);
    let root = stopped.fixture.root.clone();
    let owner = stopped.owner.clone();
    let request = command(&stopped.fixture);
    let request = request.iter().map(String::as_str).collect::<Vec<_>>();
    let supervision = owner.join("native-process-supervision-v1");
    let reservation = owner.join("native-publication-reservations/result.bin");
    let reject = |what: &str| {
        let output = binary(&root, &request).output().unwrap();
        assert_eq!(output.status.code(), Some(73), "{what}: {output:?}");
        assert_eq!(fs::read(active(&root)).unwrap(), stopped.payload, "{what}");
        assert!(
            !native_recovery::prelaunch::terminal_path(&owner).exists(),
            "{what}"
        );
        assert!(!owner.join("terminal.json").exists(), "{what}");
    };
    let launch_write = supervision.join(".supervision-launch.write.json");
    fs::write(&launch_write, b"{\"partial\":").unwrap();
    reject("partial launch record");
    assert_eq!(fs::read(&launch_write).unwrap(), b"{\"partial\":");
    fs::remove_file(&launch_write).unwrap();

    fs::write(&reservation, b"{\"result\":").unwrap();
    reject("written reservation");
    assert_eq!(fs::read(&reservation).unwrap(), b"{\"result\":");
    fs::OpenOptions::new()
        .write(true)
        .open(&reservation)
        .unwrap()
        .set_len(0)
        .unwrap();

    let foreign = owner.join("result.json");
    fs::write(&foreign, b"{\"foreign\":true}\n").unwrap();
    fs::set_permissions(&foreign, fs::Permissions::from_mode(0o600)).unwrap();
    reject("foreign owner result");
    assert_eq!(fs::read(&foreign).unwrap(), b"{\"foreign\":true}\n");
    fs::remove_file(&foreign).unwrap();

    let unknown = supervision.join("unknown-record.json");
    fs::write(&unknown, b"{}\n").unwrap();
    reject("unknown supervision entry");
    fs::remove_file(&unknown).unwrap();

    let output = binary(&root, &request).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert_prelaunch_failure(&root, &stopped);

    // A saved record is validated against the frozen Active, never trusted.
    let selected = frozen(&root, &stopped);
    let record_path = native_recovery::prelaunch::terminal_path(&owner);
    let record = fs::read(&record_path).unwrap();
    assert!(native_recovery::prelaunch::validate(&selected, None).is_ok());
    let mut forged = data::unique_json(&record).unwrap();
    forged["workload_launched"] = json!(true);
    fs::write(&record_path, data::encode(&forged)).unwrap();
    assert!(native_recovery::prelaunch::validate(&selected, None).is_err());
    fs::write(&record_path, &record).unwrap();
    fs::write(native_launch::path(&owner), b"{}\n").unwrap();
    assert!(
        native_recovery::prelaunch::validate(&selected, None).is_err(),
        "a later launch record cannot coexist with a prelaunch closure"
    );
    fs::remove_file(native_launch::path(&owner)).unwrap();
    assert!(native_recovery::prelaunch::validate(&selected, None).is_ok());
}

/// The exact retired Active as the scheduler validated it.
fn frozen(root: &Path, stopped: &Stopped) -> kagiroi_broker::scheduler::Active {
    let anchor = retirement(root, stopped);
    fs::hard_link(&anchor, active(root)).unwrap();
    let (_, selected) = validated_active(root);
    fs::remove_file(active(root)).unwrap();
    selected
}

fn held_prebuilt_checkout() -> Checkout {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    fs::write(
        root.join("build.rs"),
        "fn main() {\n    let out = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"out\");\n    std::fs::create_dir_all(&out).unwrap();\n    std::fs::write(out.join(\"build-script.pid\"), format!(\"{}\\n\", std::process::id())).unwrap();\n    std::thread::sleep(std::time::Duration::from_secs(30));\n}\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "held build script"]);
    fixture
}

#[test]
fn prebuilt_owner_sigkill_before_its_plan_closes_as_failure_without_materialization() {
    let fixture = held_prebuilt_checkout();
    let root = &fixture.root;
    let pidfile = root.join("out/build-script.pid");
    let owner = prebuilt_command(root, false)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut cleanup = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    wait_until("held build script", Duration::from_secs(120), || {
        fs::read_to_string(&pidfile).is_ok_and(|s| s.ends_with('\n'))
    });
    let script_pid: i32 = fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    cleanup.birth = Some(hostproc::observe(script_pid).unwrap());
    let (_, selected) = validated_active(root);
    let payload = fs::read(active(root)).unwrap();
    cleanup.stop_owner();
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert!(hostproc::observe(script_pid).is_none_or(|p| p.terminal_state));
    assert_eq!(
        fs::read_to_string(&pidfile).unwrap(),
        format!("{script_pid}\n")
    );
    let owner = &selected.owner_evidence_root;
    let terminal = json_at(root, owner.join("terminal.json").to_str().unwrap());
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    assert_eq!(
        terminal["process_custody"]["terminal_path"],
        native_recovery::terminal_path(owner)
            .to_string_lossy()
            .as_ref()
    );
    let result = json_at(root, owner.join("result.json").to_str().unwrap());
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    for name in [
        kagiroi_broker::prebuilt::RECORD,
        kagiroi_broker::prebuilt::publication::PLAN,
    ] {
        assert!(!owner.join(name).exists(), "{name}");
    }
    assert!(
        !root
            .join("out/cargo/debug/xtask.kagiroi-build-receipt.json")
            .exists()
    );
    assert!(!active(root).exists());
    let retired = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(&selected.action)
        .join(format!(
            "{}.{}.{}.json",
            selected.epoch,
            selected.nonce,
            selected.digest.strip_prefix("sha256:").unwrap()
        ));
    assert_eq!(fs::read(retired).unwrap(), payload);
}

#[test]
fn unplanned_prebuilt_failure_forwards_the_observed_failure_only() {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    fs::write(
        root.join("src/main.rs"),
        "compile_error!(\"unplanned prebuilt failure\"); fn main() {}\n",
    )
    .unwrap();
    let output = prebuilt_command(root, false).output().unwrap();
    assert_eq!(output.status.code(), Some(101), "{output:?}");
    let owner = owner_dirs(root).pop().unwrap();
    let terminal_bytes = fs::read(owner.join("terminal.json")).unwrap();
    let value = data::unique_json(&terminal_bytes).unwrap();
    let action = value["action_id"].as_str().unwrap();
    let anchor = fs::read_dir(
        root.join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(action),
    )
    .unwrap()
    .next()
    .unwrap()
    .unwrap()
    .path();
    let payload = fs::read(&anchor).unwrap();
    fs::remove_file(&anchor).unwrap();
    fsio::atomic_write(&active(root), &payload, ".fixture-active-").unwrap();
    // The owner stopped after its observed failure result, before TerminalV2:
    // the signed reservation still holds the complete terminal bytes.
    let reservation = owner.join("native-publication-reservations/terminal.bin");
    fs::rename(owner.join("terminal.json"), &reservation).unwrap();
    let resumed = prebuilt_command(root, false).output().unwrap();
    assert_eq!(resumed.status.code(), Some(101), "{resumed:?}");
    assert_eq!(
        fs::read(owner.join("terminal.json")).unwrap(),
        terminal_bytes
    );
    assert!(!reservation.exists());
    assert!(owner.join("recovery-forward-plan.json").exists());
    for name in [
        kagiroi_broker::prebuilt::RECORD,
        kagiroi_broker::prebuilt::publication::PLAN,
        "recovery-owner-plan.json",
    ] {
        assert!(!owner.join(name).exists(), "{name}");
    }
    assert!(!active(root).exists());
}
