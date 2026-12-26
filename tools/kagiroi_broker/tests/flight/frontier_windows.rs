//! Live-owner frontier windows that the deleted shell suite reached through
//! bash test hooks. The binary has no such hook; these tests open the same
//! windows from outside with mechanisms the test owns: SIGSTOP / SIGCONT of
//! the owner (or of its wrapped leader) that the test started, and the
//! scheduler publication-intent lock that every owner takes before its
//! final fences. Nothing here runs the bash broker or a Python custodian.
use super::*;
use kagiroi_broker::{fsio, hostproc, protected_data as data, scheduler::StateRoots};
use std::os::fd::AsRawFd;

fn roots(root: &Path) -> StateRoots {
    use kagiroi_broker::{gitio::Git, policy};
    let loaded = policy::load_from(root).unwrap();
    let git = Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    StateRoots::discover(&git, root, &Vec::new()).unwrap()
}

fn signal(child: &Child, signal: i32) {
    // SAFETY: the test's own direct child, still unreaped.
    assert_eq!(unsafe { libc::kill(child.id() as i32, signal) }, 0);
}

/// An exclusive flock the test holds on one of the broker's lock files.
struct Held(#[allow(dead_code)] fs::File);
fn hold(path: &Path) -> Held {
    let file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    // SAFETY: flock on a descriptor this test owns.
    assert_eq!(unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) }, 0);
    Held(file)
}
fn free(path: &Path) -> bool {
    let file = fs::OpenOptions::new().append(true).open(path).unwrap();
    // SAFETY: a non-blocking probe on a descriptor this test owns; dropping
    // the file releases it.
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}
use std::os::unix::fs::OpenOptionsExt;

/// Stop `owner` as soon as `reached` holds, polling at sub-millisecond
/// granularity. `None` when the owner finished first.
fn stop_when(owner: &mut Child, deadline: Duration, reached: impl Fn() -> bool) -> Option<()> {
    let started = Instant::now();
    loop {
        if reached() {
            signal(owner, libc::SIGSTOP);
            return Some(());
        }
        if owner.try_wait().unwrap().is_some() || started.elapsed() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// A committed checkout that admits the exact `cargo metadata` capture.
struct Capture {
    fixture: Checkout,
    relative: &'static str,
    account: PathBuf,
    cargo_home: PathBuf,
}
fn capture_fixture(relative: &'static str) -> Capture {
    let fixture = capture_checkout("capture-window-fixture", false, "capture window inputs");
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let cargo_home = fixture.scratch.join("private-cargo");
    fs::create_dir(&cargo_home).unwrap();
    Capture {
        fixture,
        relative,
        account,
        cargo_home,
    }
}
impl Capture {
    fn root(&self) -> &Path {
        &self.fixture.root
    }
    fn command(&self, extra: &[&str]) -> Command {
        let mut options = vec!["--timeout-secs", "60", "--capture-stdout", self.relative];
        options.extend_from_slice(extra);
        let mut command = binary(
            self.root(),
            &flight_args(
                "capture-window",
                &options,
                &[
                    "cargo",
                    "metadata",
                    "--locked",
                    "--offline",
                    "--format-version",
                    "1",
                ],
            ),
        );
        command
            .env("HOME", &self.account)
            .env(
                "PATH",
                format!(
                    "{}:/usr/bin:/bin",
                    self.account.join(".cargo/bin").display()
                ),
            )
            .env("CARGO_HOME", &self.cargo_home);
        command
    }
    fn canonical(&self) -> PathBuf {
        self.root().join(self.relative)
    }
}

fn active_value(root: &Path) -> Option<Value> {
    fs::read(active(root))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn journal_state(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    value["state"].as_str().map(str::to_string)
}

/// Source drift between the child's exit and the capture result seal: the
/// owner (held at its publication intent) sees the new source at its final
/// fence, blocks, never commits the capture and leaves the canonical
/// preimage (bytes and inode) in place. The workload ran once.
#[test]
fn capture_source_drift_before_the_result_seal_keeps_the_preimage() {
    let capture = capture_fixture("out/review/capture-drift/metadata.json");
    let root = capture.root().to_path_buf();
    let canonical = capture.canonical();
    fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    fs::write(&canonical, b"{\"preimage\":true}\n").unwrap();
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o600)).unwrap();
    let preimage_inode = fsio::device_inode(&canonical).unwrap();
    let mut owner = capture.command(&[]).spawn().unwrap();
    // Pin the wrapped leader (an exact birth, signalled through its record)
    // so that the test takes the publication intent while the child runs.
    let started = Instant::now();
    let leader = loop {
        let found = owner_dirs(&root).into_iter().find_map(|dir| {
            let bytes = fs::read(kagiroi_broker::native_launch::path(&dir)).ok()?;
            let record: Value = serde_json::from_slice(&bytes).ok()?;
            let birth = hostproc::observe(record["pid"].as_i64()? as i32)?;
            (birth.start_token == record["start_token"].as_str()?).then_some(birth)
        });
        if let Some(birth) = found {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break birth;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no signed launch"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    let state = roots(&root);
    let intent = hold(&state.intent_lock);
    assert!(hostproc::signal_observed(&leader, libc::SIGCONT).unwrap());
    let owner_dir = owner_dirs(&root).pop().unwrap();
    wait_until("drained child", Duration::from_secs(30), || {
        owner_dir
            .join("native-process-supervision-v1/supervision-terminal.json")
            .exists()
    });
    // The owner computes its post-child source and then waits for the
    // publication intent this test holds.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        owner.try_wait().unwrap().is_none(),
        "the owner did not wait"
    );
    fs::write(root.join("seed.txt"), "drift after the child\n").unwrap();
    drop(intent);
    let output = finish(owner);
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let terminal = json_at(&root, evidence(&output).last().unwrap());
    assert_eq!(terminal["role"], "owner", "{terminal}");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "source_generation_changed_before_final_publication",
        "{terminal}"
    );
    assert!(!active(&root).exists());
    assert_eq!(fs::read(&canonical).unwrap(), b"{\"preimage\":true}\n");
    assert_eq!(fsio::device_inode(&canonical).unwrap(), preimage_inode);
    assert_eq!(owner_dirs(&root).len(), 1);
}

/// Stop the capture owner at its durable commit decision (or later, before
/// it finished) and return the journal path, or `None` when it finished.
fn stop_after_commit(capture: &Capture, owner: &mut Child) -> Option<PathBuf> {
    let root = capture.root().to_path_buf();
    wait_until("capture ActiveV2", Duration::from_secs(30), || {
        active_value(&root).is_some_and(|v| v["capture"]["journal_path"].is_string())
    });
    let journal = PathBuf::from(
        active_value(&root).unwrap()["capture"]["journal_path"]
            .as_str()
            .unwrap(),
    );
    stop_when(owner, Duration::from_secs(60), || {
        matches!(
            journal_state(&journal).as_deref(),
            Some("commit_ready" | "terminal")
        )
    })?;
    if !active(&root).exists() {
        signal(owner, libc::SIGCONT);
        return None;
    }
    Some(journal)
}

/// Source drift after the durable commit decision never changes the done
/// verdict of that owner; the next request with the new source is a fresh
/// owner.
#[test]
fn capture_source_drift_after_the_commit_decision_keeps_the_done_verdict() {
    for attempt in 0..5 {
        let capture = capture_fixture("out/review/capture-sealed/metadata.json");
        let root = capture.root().to_path_buf();
        let mut owner = capture.command(&[]).spawn().unwrap();
        let Some(journal) = stop_after_commit(&capture, &mut owner) else {
            finish(owner);
            eprintln!("attempt {attempt}: the owner finished before the stop");
            continue;
        };
        let state = journal_state(&journal).unwrap();
        fs::write(root.join("seed.txt"), "drift after the commit decision\n").unwrap();
        signal(&owner, libc::SIGCONT);
        let output = finish(owner);
        assert_eq!(output.status.code(), Some(0), "{state}: {output:?}");
        let terminal = json_at(&root, evidence(&output).last().unwrap());
        assert_eq!(terminal["role"], "owner");
        assert_eq!(terminal["verdict"]["status"], "done", "{state}");
        assert_eq!(journal_state(&journal).as_deref(), Some("terminal"));
        let captured = fs::read(capture.canonical()).unwrap();
        assert!(!captured.is_empty());
        let next = capture.command(&[]).output().unwrap();
        assert_eq!(next.status.code(), Some(0), "{next:?}");
        let next_terminal = json_at(&root, evidence(&next).last().unwrap());
        assert_eq!(
            next_terminal["role"], "owner",
            "the new source must run fresh"
        );
        assert_eq!(
            next_terminal["lease_epoch"],
            terminal["lease_epoch"].as_u64().unwrap() + 1
        );
        assert_eq!(owner_dirs(&root).len(), 2);
        return;
    }
    panic!("the commit window was never observed in 5 attempts");
}

/// A foreign ActiveV2 installed after the capture commit decision: the
/// owner fails closed, never rewrites the foreign lease, never rolls the
/// committed capture back, and publishes no owner terminal.
#[test]
fn capture_commit_with_a_foreign_active_preserves_both() {
    for attempt in 0..5 {
        let capture = capture_fixture("out/review/capture-foreign/metadata.json");
        let root = capture.root().to_path_buf();
        let mut owner = capture.command(&[]).spawn().unwrap();
        let Some(journal) = stop_after_commit(&capture, &mut owner) else {
            finish(owner);
            eprintln!("attempt {attempt}: the owner finished before the stop");
            continue;
        };
        let state = journal_state(&journal).unwrap();
        let owner_dir = owner_dirs(&root).pop().unwrap();
        let terminal_before = owner_dir.join("terminal.json").exists();
        let mut value = active_value(&root).unwrap();
        value["owner_nonce"] = json!("f".repeat(64));
        let foreign = data::encode(&value);
        let replacement = active(&root).with_extension("replacement");
        fs::write(&replacement, &foreign).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&replacement, active(&root)).unwrap();
        signal(&owner, libc::SIGCONT);
        let output = finish(owner);
        assert_eq!(
            output.status.code(),
            Some(73),
            "{state} (terminal before the stop: {terminal_before}): {output:?}"
        );
        assert_eq!(fs::read(active(&root)).unwrap(), foreign, "{state}");
        assert_ne!(journal_state(&journal).as_deref(), Some("rolled_back"));
        assert!(fs::read(capture.canonical()).is_ok_and(|b| !b.is_empty()));
        // The failure receipt keeps its reason and exit and names where the
        // chain stopped (diagnostic only).
        let (receipt, failure) = publication_failure(&root, &output);
        assert_eq!(
            receipt["blocking_reason"], "captured_stdout_publication_incomplete",
            "{receipt}"
        );
        assert_eq!(receipt["execution"]["exit_code"], 73);
        match failure["step"].as_str().unwrap() {
            "capture_commit" => {
                assert_eq!(failure["stage"], "not_applicable", "{failure}");
                assert_eq!(
                    failure["reason"], "capture commit owner changed",
                    "{failure}"
                );
            }
            "diagnostic_publish" | "terminal_publish" => {
                assert_eq!(failure["stage"], "fence_active_owner", "{failure}");
                assert_eq!(
                    failure["reason"], "native_publication_owner_changed (active_v2=foreign)",
                    "{failure}"
                );
            }
            // Only an owner already past its TerminalV2 stops untraced.
            "unattributed" => assert!(terminal_before, "{failure}"),
            other => panic!("{state}: unexpected step {other}: {failure}"),
        }
        return;
    }
    panic!("the commit window was never observed in 5 attempts");
}

/// The owner's failure receipt (bound by digest from its request TerminalV2,
/// the last evidence line) and its `execution.publication_failure_v1`, after
/// checking the record's fixed non-proof flags.
fn publication_failure(root: &Path, output: &Output) -> (Value, Value) {
    let terminal = json_at(root, evidence(output).last().unwrap());
    assert_eq!(
        terminal["contract"], "BuildFlightBrokerTerminalV2",
        "{terminal}"
    );
    let path = terminal["diagnostics"][0]["path"].as_str().unwrap();
    let bytes = fs::read(path).unwrap();
    assert_eq!(
        terminal["diagnostics"][0]["digest"],
        fsio::sha256_label(&bytes)
    );
    let receipt: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        receipt["blocking_reason"]
    );
    let failure = receipt["execution"]["publication_failure_v1"].clone();
    assert_eq!(failure["role"], "diagnostic_fallback", "{receipt}");
    assert_eq!(failure["acceptance_eligible"], false);
    assert_eq!(failure["release_proof"], false);
    (receipt, failure)
}

/// An unknown entry in the owner's reservation directory, placed while the
/// owner waits at its publication intent: the first owner publication's
/// namespace fence refuses, the verdict stays
/// captured_stdout_publication_incomplete (73), and the failure receipt names
/// the result publication, the namespace fence and its reason.
#[test]
fn a_refused_namespace_fence_names_its_step_stage_and_reason() {
    let capture = capture_fixture("out/review/capture-namespace/metadata.json");
    let root = capture.root().to_path_buf();
    let mut owner = capture.command(&[]).spawn().unwrap();
    let started = Instant::now();
    let leader = loop {
        let found = owner_dirs(&root).into_iter().find_map(|dir| {
            let bytes = fs::read(kagiroi_broker::native_launch::path(&dir)).ok()?;
            let record: Value = serde_json::from_slice(&bytes).ok()?;
            let birth = hostproc::observe(record["pid"].as_i64()? as i32)?;
            (birth.start_token == record["start_token"].as_str()?).then_some(birth)
        });
        if let Some(birth) = found {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break birth;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "no signed launch"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    let state = roots(&root);
    let intent = hold(&state.intent_lock);
    assert!(hostproc::signal_observed(&leader, libc::SIGCONT).unwrap());
    let owner_dir = owner_dirs(&root).pop().unwrap();
    wait_until("drained child", Duration::from_secs(30), || {
        owner_dir
            .join("native-process-supervision-v1/supervision-terminal.json")
            .exists()
    });
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        owner.try_wait().unwrap().is_none(),
        "the owner did not wait"
    );
    let foreign = owner_dir.join("native-publication-reservations/foreign.bin");
    fs::write(&foreign, b"").unwrap();
    drop(intent);
    let output = finish(owner);
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    assert!(!owner_dir.join("result.json").exists());
    let (receipt, failure) = publication_failure(&root, &output);
    assert_eq!(
        receipt["blocking_reason"],
        "captured_stdout_publication_incomplete"
    );
    assert_eq!(receipt["status"], "awaiting_review");
    assert_eq!(
        failure,
        json!({"role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,
            "step":"result_publish","stage":"fence_check_namespace","io_kind":"InvalidData",
            "raw_os_error":null,"reason":"native_publication_unknown_reservation_entry",
            "reason_truncated":false})
    );
    assert_eq!(fs::read(&foreign).unwrap(), b"");
    assert_eq!(owner_dirs(&root).len(), 1);
}

/// The deleted shell suite's join-wait: a same-action joiner that arrives
/// while the owner is inside its terminal publication frontier waits the
/// bounded terminal transition (not its own `--broker-wait-secs`), then
/// adopts the owner's verdict; the workload ran once.
#[test]
fn a_joiner_at_the_terminal_frontier_outwaits_its_queue_deadline_and_adopts() {
    for attempt in 0..5 {
        let fixture = checkout();
        let root = fixture.root.clone();
        let executions = fixture.scratch.join("executions");
        let child = script(
            &fixture,
            "once.sh",
            &format!("/bin/sleep 1\necho run >> '{}'\n", executions.display()),
        );
        let args = |extra: &[&'static str]| {
            let mut options = vec!["--timeout-secs", "60"];
            options.extend_from_slice(extra);
            options
        };
        let owner_options = args(&[]);
        let mut owner = binary(
            &root,
            &flight_args("join-frontier", &owner_options, &["/bin/sh", &child]),
        )
        .spawn()
        .unwrap();
        wait_until("owner ActiveV2", Duration::from_secs(30), || {
            active_value(&root).is_some()
        });
        let value = active_value(&root).unwrap();
        let frontier = [
            PathBuf::from(value["terminal_path"].as_str().unwrap()),
            PathBuf::from(value["terminal_stage_path"].as_str().unwrap()),
            PathBuf::from(value["terminal_write_stage_path"].as_str().unwrap()),
        ];
        let stopped = stop_when(&mut owner, Duration::from_secs(60), || {
            frontier.iter().any(|path| fsio::lexists(path))
        });
        if stopped.is_none() || !active(&root).exists() {
            if stopped.is_some() {
                signal(&owner, libc::SIGCONT);
            }
            finish(owner);
            eprintln!("attempt {attempt}: the frontier window was missed");
            continue;
        }
        let joiner_options = args(&["--broker-wait-secs", "1"]);
        let mut joiner = binary(
            &root,
            &flight_args("join-frontier", &joiner_options, &["/bin/sh", &child]),
        )
        .spawn()
        .unwrap();
        std::thread::sleep(Duration::from_millis(3000));
        assert!(
            joiner.try_wait().unwrap().is_none(),
            "the joiner gave up at its queue deadline inside the terminal transition"
        );
        signal(&owner, libc::SIGCONT);
        let owner = finish(owner);
        let joiner = finish(joiner);
        assert_eq!(owner.status.code(), Some(0), "{owner:?}");
        assert_eq!(joiner.status.code(), Some(0), "{joiner:?}");
        let adopted = json_at(&root, evidence(&joiner).last().unwrap());
        assert_eq!(adopted["role"], "joiner", "{adopted}");
        assert_eq!(adopted["adopted_owner_terminal"]["required"], true);
        assert_eq!(adopted["verdict"]["status"], "done");
        assert_eq!(fs::read_to_string(&executions).unwrap(), "run\n");
        assert_eq!(owner_dirs(&root).len(), 1);
        return;
    }
    panic!("the terminal frontier window was never observed in 5 attempts");
}

/// After the owner it queued behind completed (terminal published, ActiveV2
/// retired), a queued request that finds a *new* ActiveV2 with the same (or
/// a lower) epoch rejects it as a non-monotonic successor: no execution, no
/// adoption, no change to that ActiveV2.
#[test]
fn a_nonmonotonic_successor_after_terminal_completion_is_rejected() {
    let fixture = checkout();
    let root = fixture.root.clone();
    let release = fixture.scratch.join("release");
    let held = held_until(&fixture, "held.sh", &release);
    let queued_marker = fixture.scratch.join("queued-ran");
    let queued_child = script(
        &fixture,
        "queued.sh",
        &format!("echo ran > '{}'\n", queued_marker.display()),
    );
    let first = binary(
        &root,
        &flight_args(
            "nonmonotonic-a",
            &["--timeout-secs", "60"],
            &["/bin/sh", &held],
        ),
    )
    .spawn()
    .unwrap();
    let mut first = ProcessCleanup {
        owner: Some(first),
        birth: None,
    };
    wait_until("owner ActiveV2", Duration::from_secs(30), || {
        active(&root).exists()
    });
    let (_, original) = validated_active(&root);
    let original_bytes = fs::read(active(&root)).unwrap();
    let queued = binary(
        &root,
        &flight_args(
            "nonmonotonic-b",
            &["--timeout-secs", "60", "--broker-wait-secs", "60"],
            &["/bin/sh", &queued_child],
        ),
    )
    .spawn()
    .unwrap();
    let state = roots(&root);
    // Let the queued request bind the live owner, then stop it outside the
    // scheduler lock.
    std::thread::sleep(Duration::from_millis(1500));
    loop {
        signal(&queued, libc::SIGSTOP);
        if free(&state.scheduler_lock) {
            break;
        }
        signal(&queued, libc::SIGCONT);
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(&release, "").unwrap();
    let first_output = finish(first.owner.take().unwrap());
    assert_eq!(first_output.status.code(), Some(0), "{first_output:?}");
    assert!(!active(&root).exists());
    assert!(original.terminal_path.exists());
    // A replacement lease of the same epoch with a different digest.
    let mut value: Value = serde_json::from_slice(&original_bytes).unwrap();
    value["started_at"] = json!("2000-01-01T00:00:00Z");
    let successor = data::encode(&value);
    assert_ne!(successor, original_bytes);
    let staged = active(&root).with_extension("successor");
    fs::write(&staged, &successor).unwrap();
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&staged, active(&root)).unwrap();
    signal(&queued, libc::SIGCONT);
    let output = finish(queued);
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    let terminal = json_at(&root, evidence(&output).last().unwrap());
    assert_eq!(
        terminal["verdict"]["blocking_reason"], "active_v2_successor_epoch_nonmonotonic",
        "{terminal}"
    );
    assert_eq!(terminal["role"], "queued");
    assert!(!queued_marker.exists(), "the queued workload ran");
    assert_eq!(fs::read(active(&root)).unwrap(), successor);
    assert_eq!(owner_dirs(&root).len(), 1);
}

/// A joiner that would adopt a completed capture owner whose terminal
/// journal was changed afterwards rejects it and changes nothing.
#[test]
fn adoption_rejects_a_mutated_completed_capture_journal() {
    for mutation in ["extra_key", "staged_byte_len", "transaction_identity"] {
        let capture = capture_fixture("out/review/capture-join/metadata.json");
        let root = capture.root().to_path_buf();
        let first = capture.command(&[]).output().unwrap();
        assert_eq!(first.status.code(), Some(0), "{first:?}");
        let owner = owner_dirs(&root).pop().unwrap();
        let terminal = json_at(&root, owner.join("terminal.json").to_str().unwrap());
        let anchors = root
            .join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(terminal["action_id"].as_str().unwrap());
        let anchor = fs::read_dir(&anchors)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let raw: Value = data::unique_json(&fs::read(&anchor).unwrap()).unwrap();
        let journal = PathBuf::from(raw["capture"]["journal_path"].as_str().unwrap());
        let mut value: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
        match mutation {
            "extra_key" => value["extra"] = json!(true),
            "staged_byte_len" => {
                value["staged_byte_len"] = json!(value["staged_byte_len"].as_u64().unwrap() + 1)
            }
            _ => value["transaction_identity"] = json!(format!("sha256:{}", "0".repeat(64))),
        }
        fs::write(&journal, data::encode(&value)).unwrap();
        let canonical_before = fs::read(capture.canonical()).unwrap();
        let owner_before = fs::read_dir(&owner).unwrap().count();
        let replay = capture.command(&[]).output().unwrap();
        assert_eq!(replay.status.code(), Some(73), "{mutation}: {replay:?}");
        let last = json_at(&root, evidence(&replay).last().unwrap());
        assert_eq!(
            last["verdict"]["blocking_reason"], "retired_semantic_flight_resolution_invalid",
            "{mutation}: {last}"
        );
        assert_eq!(
            last["adopted_owner_terminal"]["required"], false,
            "{mutation}"
        );
        assert_eq!(owner_dirs(&root).len(), 1, "{mutation}: a new owner ran");
        assert_eq!(
            fs::read(&journal).unwrap(),
            data::encode(&value),
            "{mutation}"
        );
        assert_eq!(fs::read(capture.canonical()).unwrap(), canonical_before);
        assert_eq!(fs::read_dir(&owner).unwrap().count(), owner_before);
    }
}

/// A DevelopmentCycle whose parent rejection record cannot be published
/// closes as `DEVELOPMENT_CYCLE_PARENT_OBSERVATION_PUBLICATION_FAILED` (78),
/// with the failed observation reported and nothing replayed.
#[test]
fn an_unpublishable_devcycle_parent_rejection_is_a_typed_publication_failure() {
    let fixture = devcycle_checkout("unowned-slow");
    let root = fixture.root.clone();
    let child = devcycle_command(&root, false).spawn().unwrap();
    wait_until("fixture ready", Duration::from_secs(240), || {
        root.join("out/current/fixture-ready.json").exists()
    });
    let (_, selected) = validated_active(&root);
    let blocker = selected
        .owner_evidence_root
        .join("development-cycle-parent-rejection.json");
    fs::create_dir(&blocker).unwrap();
    let output = finish(child);
    let terminal = evidence(&output)
        .last()
        .map(|p| json_at(&root, p))
        .unwrap_or(Value::Null);
    assert_eq!(output.status.code(), Some(78), "{output:?}\n{terminal}");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "DEVELOPMENT_CYCLE_PARENT_OBSERVATION_PUBLICATION_FAILED",
        "{terminal}"
    );
    assert!(blocker.is_dir(), "the blocking entry was replaced");
    let report = json_at(
        &root,
        selected
            .owner_evidence_root
            .join("development-cycle-observation-rejection.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(report["phase"], "observation");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        fs::read_to_string(root.join("out/devcycle-executions.txt")).unwrap(),
        "1\n"
    );
}
