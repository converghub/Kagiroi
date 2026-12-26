//! `docgen_transaction_recovery` and `active_retirement_recovery` through the
//! real binary. A docgen owner is stopped by SIGKILL while its real Cargo
//! child runs. Journal and retirement frontiers that a native owner cannot be
//! stopped at deterministically are reconstructed from the records a real,
//! completed owner wrote: only the documented phase or link edge is restored
//! to its earlier durable value, every other byte stays the owner's.
use super::*;
use kagiroi_broker::{evidence as records, fsio, hostproc, native_launch};

fn write_canonical(path: &Path, value: &Value) {
    let bytes = format!("{}\n", fsio::canonical_json(value));
    let temporary = path.with_extension("reconstruct");
    fs::write(&temporary, bytes).unwrap();
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&temporary, path).unwrap();
}

fn journal_path(root: &Path, terminal: &Value) -> PathBuf {
    root.join(".git/kagiroi/build-broker/flights")
        .join(terminal["action_id"].as_str().unwrap())
        .join("docgen-transaction/journal.json")
}

fn with_phase(path: &Path, phase: &str) -> Vec<u8> {
    let mut value = json_at(Path::new("/"), path.to_str().unwrap());
    value["phase"] = json!(phase);
    write_canonical(path, &value);
    fs::read(path).unwrap()
}

fn outputs(root: &Path) -> Vec<Vec<u8>> {
    kagiroi_broker::docgen::OUTPUTS
        .iter()
        .map(|path| fs::read(root.join(path)).unwrap())
        .collect()
}

fn recovery_report(root: &Path, terminal: &Value) -> Value {
    json_at(
        root,
        &format!(
            ".git/kagiroi/build-broker/docgen-recovery-{}.json",
            terminal["owner_nonce"].as_str().unwrap()
        ),
    )
}

fn run_last(command: &mut Command) -> (Output, Value) {
    let output = command.output().unwrap();
    let terminal = json_at(
        Path::new("/"),
        evidence(&output)
            .last()
            .unwrap_or_else(|| panic!("{output:?}")),
    );
    (output, terminal)
}

fn ordinary(root: &Path, scope: &str, command: &[&str]) -> Command {
    binary(
        root,
        &flight_args(scope, &["--timeout-secs", "60"], command),
    )
}

/// Docgen outputs written by one real owner; the journal is committed.
fn published_docgen() -> (Checkout, Value, PathBuf, Vec<u8>) {
    let fixture = docgen_checkout("write-v1");
    let root = fixture.root.clone();
    let (output, terminal) = run_last(&mut docgen_command(&root));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    validate_docgen_result(&root, &terminal);
    let journal = journal_path(&root, &terminal);
    let committed = fs::read(&journal).unwrap();
    assert_eq!(
        json_at(&root, journal.to_str().unwrap())["phase"],
        "broker_committed"
    );
    (fixture, terminal, journal, committed)
}

#[test]
fn the_next_owner_finalizes_or_rolls_back_a_pending_docgen_journal() {
    let (fixture, _, journal, committed) = published_docgen();
    let root = &fixture.root;
    let generated = outputs(root);

    // Finalize: the owner's sealed publication is still current.
    with_phase(&journal, "outputs_published_pending_broker");
    let (output, terminal) = run_last(&mut ordinary(root, "docgen-next", &["/usr/bin/true"]));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(terminal["role"], "owner");
    assert_eq!(fs::read(&journal).unwrap(), committed);
    let report = recovery_report(root, &terminal);
    assert_eq!(report["finalized_transactions"], json!([journal]));
    assert_eq!(report["recovered_transactions"], json!([]));
    assert_eq!(report["blocked"], false);
    assert_eq!(outputs(root), generated);

    // Drift: a valid publication with a foreign output fails closed.
    let pending = with_phase(&journal, "outputs_published_pending_broker");
    let target = root.join(kagiroi_broker::docgen::OUTPUTS[0]);
    fs::write(&target, b"user work\n").unwrap();
    let marker = fixture.scratch.join("drift.marker");
    let child = script(
        &fixture,
        "drift.sh",
        &format!("touch {}\n", marker.display()),
    );
    let (output, terminal) = run_last(&mut ordinary(root, "docgen-drift", &["/bin/sh", &child]));
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "docgen_transaction_recovery_failed"
    );
    assert!(!marker.exists());
    assert_eq!(fs::read(&journal).unwrap(), pending);
    assert_eq!(fs::read(&target).unwrap(), b"user work\n");
    let report = recovery_report(root, &terminal);
    assert_eq!(
        report["blocking_reason"],
        "docgen_transaction_recovery_failed"
    );
    assert_eq!(
        report["error_reason"],
        "committed publication output drifted"
    );
    assert!(!active(root).exists());

    // Rollback: an interrupted publish restores every exact preimage.
    fs::write(&target, &generated[0]).unwrap();
    with_phase(&journal, "publishing");
    let marker = fixture.scratch.join("rollback.marker");
    let child = script(
        &fixture,
        "rollback.sh",
        &format!("touch {}\n", marker.display()),
    );
    let (output, terminal) = run_last(&mut ordinary(root, "docgen-rollback", &["/bin/sh", &child]));
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert_eq!(terminal["role"], "owner");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "docgen_transaction_recovered_retry_required"
    );
    assert!(!marker.exists());
    for (index, path) in kagiroi_broker::docgen::OUTPUTS.iter().enumerate() {
        assert_eq!(
            fs::read(root.join(path)).unwrap(),
            format!("original {path}\n").into_bytes(),
            "{index}"
        );
    }
    let rolled = json_at(root, journal.to_str().unwrap());
    assert_eq!(rolled["phase"], "recovered_rolled_back");
    assert_eq!(rolled["recovery_acceptance_eligible"], false);
    let report = recovery_report(root, &terminal);
    assert_eq!(report["recovered_transactions"], json!([journal]));
    assert_eq!(report["acceptance_eligible"], false);
    assert!(!active(root).exists());
    // A closed journal is never revisited by a later owner.
    let (output, _) = run_last(&mut ordinary(root, "docgen-after", &["/usr/bin/true"]));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        json_at(root, journal.to_str().unwrap())["phase"],
        "recovered_rolled_back"
    );
}

#[test]
fn a_publication_whose_custody_record_is_unknown_is_neither_adopted_nor_rolled_back() {
    let fixture = checkout();
    let root = &fixture.root;
    let action = "e".repeat(64);
    let owner = root
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(&action)
        .join(format!("1.{}", "f".repeat(64)));
    fs::create_dir_all(&owner).unwrap();
    write_canonical(
        &owner.join("terminal.json"),
        &json!({"schema":"kagiroi.build_flight_broker.terminal.v2","process_custody":{"required":true,
            "terminal_path":owner.join("process-custody-v1/process-custodian-terminal.json"),
            "terminal_digest":format!("sha256:{}", "0".repeat(64))}}),
    );
    let transaction = root
        .join(".git/kagiroi/build-broker/flights")
        .join(&action)
        .join("docgen-transaction");
    fs::create_dir_all(&transaction).unwrap();
    let relative = kagiroi_broker::docgen::OUTPUTS[0];
    let journal = json!({"schema":"kagiroi.build_flight_broker.docgen_publish_journal.v1",
        "phase":"outputs_published_pending_broker","repo_root":root,
        "broker_result_path":owner.join("result.json"),"broker_publication_path":owner.join("publication.json"),
        "broker_owner_artifacts_root":root.join("out/run/build-broker/owner-artifacts-v2"),
        "changed_paths":[relative],"replaced_paths":[relative],"pre":{relative:{}},"post":{relative:{}},
        "acceptance_eligible":false,"release_proof":false});
    write_canonical(&transaction.join("journal.json"), &journal);
    let before = fs::read(transaction.join("journal.json")).unwrap();
    let marker = fixture.scratch.join("child-ran");
    let output = ordinary(
        root,
        "docgen-cross",
        &["/usr/bin/touch", marker.to_str().unwrap()],
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    // The next owner closes itself; it does not guess what the journal's
    // owner published, so the journal and the outputs stay as they are.
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "docgen_transaction_recovery_failed"
    );
    let report = recovery_report(root, &terminal);
    assert_eq!(
        report["error_reason"],
        "docgen_publication_owner_custody_unknown"
    );
    assert_eq!(fs::read(transaction.join("journal.json")).unwrap(), before);
    assert!(!marker.exists());
    assert!(!active(root).exists());
}

#[test]
fn a_stale_docgen_owner_closes_without_replay_and_keeps_outputs_stage_and_journal() {
    let fixture = docgen_checkout("write-v1");
    let root = &fixture.root;
    let ready = fixture.scratch.join("docgen-ready.json");
    let executions = fixture.scratch.join("docgen-executions.jsonl");
    fs::write(
        root.join("docgen-mode.txt"),
        format!("stale-wait {} {}\n", ready.display(), executions.display()),
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "stale docgen mode"]);
    let before: Vec<_> = kagiroi_broker::docgen::OUTPUTS
        .iter()
        .map(|p| {
            (
                fs::read(root.join(p)).unwrap(),
                fsio::device_inode(&root.join(p)).unwrap(),
            )
        })
        .collect();
    let owner = docgen_command(root).spawn().unwrap();
    let mut processes = ProcessCleanup {
        owner: Some(owner),
        birth: None,
    };
    wait_until("docgen child readiness", Duration::from_secs(90), || {
        ready.exists()
    });
    let child: Value = serde_json::from_slice(&fs::read(&ready).unwrap()).unwrap();
    let child_pid = child["pid"].as_i64().unwrap() as i32;
    processes.birth = Some(hostproc::observe(child_pid).unwrap());
    let (roots, selected) = validated_active(root);
    let payload = fs::read(&roots.active).unwrap();
    let launch = fs::read(native_launch::path(&selected.owner_evidence_root)).unwrap();
    assert!(
        selected
            .owner_evidence_root
            .join("native-cargo-capsule/cargo")
            .exists()
    );
    processes.stop_owner();

    let (output, terminal) = run_last(&mut docgen_command(root));
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    assert_eq!(terminal["role"], "joiner");
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    assert!(hostproc::observe(child_pid).is_none_or(|p| p.terminal_state));
    assert_eq!(fs::read_to_string(&executions).unwrap().lines().count(), 1);
    assert!(!active(root).exists());
    assert_eq!(
        fs::read(native_launch::path(&selected.owner_evidence_root)).unwrap(),
        launch
    );
    let owner = &selected.owner_evidence_root;
    assert!(!owner.join("native-cargo-capsule").exists());
    let resource = json_at(
        root,
        owner
            .join("docgen-resource-recovery-terminal.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(resource["capsule_state"], "absent");
    assert_eq!(resource["publication_journal"]["state"], "absent");
    assert_eq!(resource["canonical_outputs_mutated"], false);
    assert_eq!(resource["producer_success_claimed"], false);
    let plan = json_at(
        root,
        owner
            .join("docgen-resource-recovery-plan.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(plan["initial_capsule_state"], "file_present");
    let recovered = json_at(root, selected.terminal_path.to_str().unwrap());
    assert_eq!(
        recovered["wrapper_capsule_custody"],
        json!({"required":true,
            "terminal_path":owner.join("docgen-resource-recovery-terminal.json"),
            "terminal_digest":fsio::sha256_label(&fs::read(owner.join("docgen-resource-recovery-terminal.json")).unwrap())})
    );
    let result = json_at(root, selected.result_path.to_str().unwrap());
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    assert_eq!(result["stale_owner_recovered"], true);
    assert_eq!(result["authorized_source_transition"]["accepted"], false);
    for (index, path) in kagiroi_broker::docgen::OUTPUTS.iter().enumerate() {
        assert_eq!(fs::read(root.join(path)).unwrap(), before[index].0);
        assert_eq!(
            fsio::device_inode(&root.join(path)).unwrap(),
            before[index].1
        );
    }
    let flight = roots.flights.join(&selected.action);
    assert!(
        flight
            .join(format!("docgen-stage-{}", selected.nonce))
            .is_dir()
    );
    assert!(!flight.join("docgen-transaction/journal.json").exists());
    let anchor = roots
        .active_retirements
        .join(&selected.action)
        .join(format!(
            "{}.{}.{}.json",
            selected.epoch,
            selected.nonce,
            selected.digest.strip_prefix("sha256:").unwrap()
        ));
    assert_eq!(fs::read(anchor).unwrap(), payload);
}

/// Restore the exact ActiveV2 a completed owner retired, as it was before its
/// retirement started (nlink 1, anchor absent). Its pid is long dead.
pub(super) fn unretire(root: &Path, terminal: &Value) -> (PathBuf, Vec<u8>) {
    let directory = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchors: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(anchors.len(), 1);
    let payload = fs::read(&anchors[0]).unwrap();
    fs::rename(&anchors[0], active(root)).unwrap();
    (anchors[0].clone(), payload)
}

#[test]
fn a_stale_docgen_owner_with_its_own_terminal_finalizes_before_retirement() {
    // A publication changed the source, so every later request (including
    // the same docgen command) is another action that queues behind it.
    for docgen_again in [false, true] {
        let (fixture, terminal, journal, committed) = published_docgen();
        let root = &fixture.root;
        let (anchor, payload) = unretire(root, &terminal);
        with_phase(&journal, "outputs_published_pending_broker");
        let (output, last) = if docgen_again {
            run_last(&mut docgen_command(root))
        } else {
            run_last(&mut ordinary(root, "docgen-own-next", &["/usr/bin/true"]))
        };
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        assert_eq!(fs::read(&journal).unwrap(), committed);
        assert!(!active(root).exists());
        assert_eq!(fs::read(&anchor).unwrap(), payload);
        assert_eq!(last["role"], "owner");
        assert_eq!(
            last["lease_epoch"],
            terminal["lease_epoch"].as_u64().unwrap() + 1
        );
        let result = json_at(
            root,
            last["owner_artifacts"]["result_path"].as_str().unwrap(),
        );
        assert_eq!(result["stale_owner_recovered"], true);
        if docgen_again {
            assert_eq!(result["docgen_stage_publish"]["status"], "unchanged");
        }
        // The stopped owner's own terminal is unchanged and remains its
        // success, now with the committed journal.
        validate_docgen_result(root, &terminal);
    }
}

fn retirement_pending(anchor: &Path, value: &Value) -> Vec<u8> {
    records::retirement_pending(
        value["lease_epoch"].as_u64().unwrap(),
        value["owner_nonce"].as_str().unwrap(),
        value["pid"].as_i64().unwrap(),
        value["pid_identity"].as_str().unwrap(),
        value["action_id"].as_str().unwrap(),
        &fsio::sha256_label(&fs::read(anchor).unwrap()),
        &anchor.to_string_lossy(),
    )
}

#[derive(Clone, Copy, Debug)]
enum RetirementFrontier {
    /// ActiveV2 unlinked, the pending journal still durable.
    Unlinked,
    /// The anchor linked to ActiveV2 (nlink 2) with the journal durable.
    Linked,
}

#[test]
fn interrupted_retirements_finish_without_replaying_the_owner() {
    for (frontier, same_action) in [
        (RetirementFrontier::Unlinked, true),
        (RetirementFrontier::Unlinked, false),
        (RetirementFrontier::Linked, true),
        (RetirementFrontier::Linked, false),
    ] {
        let fixture = checkout();
        let root = &fixture.root;
        let executions = fixture.scratch.join("executions");
        let child = script(
            &fixture,
            "count.sh",
            &format!("echo run >> {}\n", executions.display()),
        );
        let (output, terminal) = run_last(&mut ordinary(root, "retire", &["/bin/sh", &child]));
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let directory = root
            .join(".git/kagiroi/build-broker/active-retirements-v2")
            .join(terminal["action_id"].as_str().unwrap());
        let anchor = fs::read_dir(&directory)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let payload = fs::read(&anchor).unwrap();
        let value: Value = serde_json::from_slice(&payload).unwrap();
        let pending = root
            .join(".git/kagiroi/build-broker/active-retirements-v2/active-retirement.pending.json");
        if matches!(frontier, RetirementFrontier::Linked) {
            fs::hard_link(&anchor, active(root)).unwrap();
        }
        fs::write(&pending, retirement_pending(&anchor, &value)).unwrap();
        fs::set_permissions(&pending, fs::Permissions::from_mode(0o600)).unwrap();
        let (output, last) = if same_action {
            run_last(&mut ordinary(root, "retire", &["/bin/sh", &child]))
        } else {
            run_last(&mut ordinary(root, "retire-next", &["/usr/bin/true"]))
        };
        assert_eq!(output.status.code(), Some(0), "{frontier:?} {output:?}");
        assert!(!active(root).exists(), "{frontier:?}");
        assert!(!pending.exists(), "{frontier:?}");
        assert_eq!(fs::read(&anchor).unwrap(), payload);
        assert_eq!(fs::symlink_metadata(&anchor).unwrap().nlink(), 1);
        assert_eq!(fs::read_to_string(&executions).unwrap(), "run\n");
        let receipt_path = if last["role"] == "joiner" {
            last["diagnostics"][0]["path"].as_str().unwrap()
        } else {
            last["owner_artifacts"]["result_path"].as_str().unwrap()
        };
        let receipt = json_at(root, receipt_path);
        assert_eq!(receipt["stale_owner_recovered"], true, "{frontier:?}");
        if same_action {
            assert_eq!(last["role"], "joiner", "{frontier:?}");
            assert_eq!(receipt["execution"]["role"], "joiner");
        } else {
            assert_eq!(last["role"], "owner", "{frontier:?}");
        }
    }
}

#[test]
fn an_inconsistent_pending_retirement_is_preserved_and_rejected() {
    let fixture = checkout();
    let root = &fixture.root;
    let (output, terminal) = run_last(&mut ordinary(root, "retire-bad", &["/usr/bin/true"]));
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let directory = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchor = fs::read_dir(&directory)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let value: Value = serde_json::from_slice(&fs::read(&anchor).unwrap()).unwrap();
    let pending =
        root.join(".git/kagiroi/build-broker/active-retirements-v2/active-retirement.pending.json");
    // A journal naming an anchor that does not exist (another digest).
    let missing = anchor.with_file_name(format!(
        "{}.{}.{}.json",
        value["lease_epoch"],
        value["owner_nonce"].as_str().unwrap(),
        "0".repeat(64)
    ));
    let mut bad: Value = serde_json::from_slice(&retirement_pending(&anchor, &value)).unwrap();
    bad["active_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    bad["retirement_path"] = json!(missing);
    write_canonical(&pending, &bad);
    let before = fs::read(&pending).unwrap();
    let (output, last) = run_last(&mut ordinary(root, "retire-bad-next", &["/usr/bin/true"]));
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    assert_eq!(
        last["verdict"]["blocking_reason"],
        "active_retirement_pending_invalid"
    );
    assert_eq!(fs::read(&pending).unwrap(), before);
    assert!(!active(root).exists());
    // A journal of the right shape whose anchor owner has no complete
    // TerminalV2 is never finalized either.
    write_canonical(
        &pending,
        &serde_json::from_slice(&retirement_pending(&anchor, &value)).unwrap(),
    );
    let owner = Path::new(value["owner_evidence_root"].as_str().unwrap());
    fs::rename(owner.join("terminal.json"), owner.join("terminal.moved")).unwrap();
    let (output, last) = run_last(&mut ordinary(root, "retire-bad-next", &["/usr/bin/true"]));
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    assert_eq!(
        last["verdict"]["blocking_reason"],
        "active_retirement_pending_terminal_invalid"
    );
    assert!(pending.exists());
}

#[test]
fn partial_or_unsigned_docgen_owners_are_preserved_with_their_active() {
    for missing in ["terminal.json", "launch"] {
        let (fixture, terminal, journal, committed) = published_docgen();
        let root = &fixture.root;
        let (_, payload) = unretire(root, &terminal);
        let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
            .parent()
            .unwrap()
            .to_path_buf();
        let moved = if missing == "launch" {
            native_launch::path(&owner)
        } else {
            owner.join(missing)
        };
        fs::rename(&moved, fixture.scratch.join("moved.json")).unwrap();
        let (output, last) = run_last(&mut ordinary(root, "docgen-partial", &["/usr/bin/true"]));
        assert_eq!(output.status.code(), Some(73), "{missing}: {output:?}");
        assert_eq!(
            last["verdict"]["blocking_reason"], "owner_terminal_forward_recovery_failed",
            "{missing}"
        );
        assert_eq!(fs::read(active(root)).unwrap(), payload, "{missing}");
        assert_eq!(fs::read(&journal).unwrap(), committed, "{missing}");
        assert!(!owner.join("docgen-resource-recovery-plan.json").exists());
        assert!(
            !owner
                .join("native-process-supervision-v1/recovery-intent.json")
                .exists()
        );
    }
}
