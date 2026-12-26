//! The existing BuildFlightBrokerTerminalV2 readers of this module applied to
//! evidence that tools/kagiroi_broker writes (Phase 2b-1 of
//! docs/plans/build-broker-rust-redesign-v1-20261024.md).
//!
//! Each test launches the Cargo artifact dependency in a throw-away checkout
//! below /tmp and feeds its real receipts to the canonical readers. The binary
//! owns its descriptor table; process-global FD revocation must never run in
//! this multithreaded test process. No fixture takes this checkout's guard.
//! Nothing here is acceptance or release proof.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FREE: &str = "authority-free-local-diagnostic";

#[path = "broker_binary_reader/preparation.rs"]
mod preparation;

fn workspace() -> PathBuf {
    crate::env::workspace_context::test_source_root().to_path_buf()
}

fn git(root: &Path, args: &[&str]) {
    // A disposable repo needs no background repack during snapshot or teardown.
    let status = Command::new("/usr/bin/git")
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"])
        .args(args)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "reader")
        .env("GIT_AUTHOR_EMAIL", "reader@example.invalid")
        .env("GIT_COMMITTER_NAME", "reader")
        .env("GIT_COMMITTER_EMAIL", "reader@example.invalid")
        .stdout(Stdio::null())
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

pub(crate) struct Checkout {
    _directory: Option<tempfile::TempDir>,
    pub(crate) root: PathBuf,
    home: PathBuf,
}

impl Drop for Checkout {
    fn drop(&mut self) {
        if std::thread::panicking() {
            if let Some(directory) = self._directory.take() {
                eprintln!(
                    "retained failed reader fixture={}",
                    directory.keep().display()
                );
            }
        }
    }
}

pub(crate) fn checkout() -> Checkout {
    let fixture = checkout_inputs();
    commit_inputs(&fixture.root, "reader fixture");
    fixture
}

fn commit_inputs(root: &Path, label: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", label]);
}

// Add any test-specific inputs before committing the snapshot the broker reads.
fn checkout_inputs() -> Checkout {
    let directory = tempfile::Builder::new()
        .prefix("kagiroi-broker-reader.")
        .tempdir_in("/tmp")
        .expect("scratch directory");
    let base = fs::canonicalize(directory.path()).expect("canonical scratch");
    let root = base.join("repo");
    let home = base.join("home");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&home).unwrap();
    let source = workspace();
    for relative in [
        kagiroi_broker::instruction_check::SCANNER,
        "xtask/support/execution-input-contract-v1.json",
        "xtask/support/broker-policy.v1.json",
        "xtask/support/broker-policy.v1.schema.json",
    ] {
        let destination = root.join(relative);
        fs::create_dir_all(destination.parent().unwrap()).unwrap();
        fs::copy(source.join(relative), destination).unwrap();
    }
    fs::write(root.join(".gitignore"), "/out/\n").unwrap();
    fs::write(
        root.join("AGENTS.md"),
        "# Reader fixture\n\nRun each broker command alone.\n",
    )
    .unwrap();
    fs::write(root.join("seed.txt"), "seed\n").unwrap();
    git(&root, &["init", "-q"]);
    Checkout {
        _directory: Some(directory),
        root,
        home,
    }
}

/// One exact binary flight. Missing governance runtime is a visible skip,
/// matching the broker's integration tests; no library fallback is allowed.
pub(crate) fn flight(checkout: &Checkout, scope: &str, command: &[&str]) -> Option<(Vec<u8>, i32)> {
    let output = Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"))
        .args([
            "--scope",
            scope,
            "--execution-class",
            FREE,
            "--timeout-secs",
            "60",
            "--",
        ])
        .args(command)
        .current_dir(&checkout.root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &checkout.home)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .expect("Cargo-built broker binary");
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("os_owned_governance_runtime_unavailable") {
        eprintln!("skipped: OS-owned governance runtime unavailable");
        return None;
    }
    let code = output.status.code().unwrap_or_else(|| {
        panic!(
            "broker terminated by signal: {:?} {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
    });
    Some((output.stdout, code))
}

fn json(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn xtask_inputs() -> Checkout {
    let fixture = checkout_inputs();
    let root = &fixture.root;
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir=\"out/cargo\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"xtask\"\nversion=\"0.1.0\"\nedition=\"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("Cargo.lock"), "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"xtask\"\nversion = \"0.1.0\"\n").unwrap();
    fixture
}

fn development_checkout(mode: &str) -> Checkout {
    let fixture = xtask_inputs();
    let root = &fixture.root;
    fs::copy(
        workspace().join("xtask/support/broker-conformance/devcycle_fixture.rs"),
        root.join("src/main.rs"),
    )
    .unwrap();
    fs::write(root.join("devcycle-mode.txt"), format!("{mode}\n")).unwrap();
    fs::create_dir_all(root.join("dist/compat")).unwrap();
    fs::write(
        root.join("dist/compat/rootfs.cpio"),
        b"synthetic host-only reader input\n",
    )
    .unwrap();
    commit_inputs(root, "development cycle reader inputs");
    fixture
}

fn development_command(fixture: &Checkout, plan_only: bool) -> Command {
    let root = &fixture.root;
    let home = kagiroi_broker::cargo_tool::account_home().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"));
    command.args([
        "--scope",
        "reader-devcycle",
        "--execution-class",
        FREE,
        "--timeout-secs",
        "120",
        "--",
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "dev",
        "--artifact-dir",
        "out/current",
    ]);
    if plan_only {
        command.arg("--plan-only");
    }
    command
        .current_dir(root)
        .env_clear()
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join(".cargo/bin").display()),
        )
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

#[test]
fn development_cycles_use_existing_terminal_and_custody_readers_without_promoting_native_history() {
    use kagiroi_broker::{devcycle::history, fsio};
    use serde_json::json;
    for plan_only in [false, true] {
        let fixture = development_checkout("normal");
        let root = &fixture.root;
        let run = || development_command(&fixture, plan_only).output().unwrap();
        let output = run();
        assert!(output.status.success(), "{output:?}");
        let (terminal_path, child, adopted) =
            super::broker_terminal_path_from_log_v2(&output.stdout, root).unwrap();
        assert!(child.is_some() && adopted.is_none());
        let terminal = json(&terminal_path);
        let owner = terminal_path.parent().unwrap();
        let scope = super::validate_process_custody_v1(
            &terminal["process_custody"],
            owner,
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(
            scope,
            super::ProcessCustodyContainmentScopeV1::SamePosixSession
        );
        assert!(!scope.local_acceptance_eligible());
        let flights = root.join(".git/kagiroi/build-broker/flights");
        let bundle = history::validate_bundle(root, &flights, &terminal_path).unwrap();
        assert_eq!(bundle.closeout.plan_only, plan_only);
        assert_eq!(bundle.closeout.observation["goal_closeout_eligible"], false);
        assert_eq!(bundle.manifest_value["binding_pending"], true);
        assert_eq!(bundle.manifest_value["release_proof"], false);
        let replay = run();
        assert!(replay.status.success(), "{replay:?}");
        let (adopted_path, replay_child, digest) =
            super::broker_terminal_path_from_log_v2(&replay.stdout, root).unwrap();
        assert_eq!(adopted_path, terminal_path);
        assert!(replay_child.is_none());
        assert_eq!(digest, Some(bundle.terminal.digest.clone()));

        // Rebind every enclosing digest: the semantic proof boundary must
        // still reject an authority overclaim in a provisional manifest.
        let mut changed = bundle.manifest_value.clone();
        changed["acceptance_eligible"] = json!(true);
        let encode =
            |value: &serde_json::Value| format!("{}\n", fsio::canonical_json(value)).into_bytes();
        let bytes = encode(&changed);
        fs::write(&bundle.manifest.path, &bytes).unwrap();
        let manifest_digest = fsio::sha256_label(&bytes);
        let publication_path = owner.join("publication.json");
        let mut publication = json(&publication_path);
        publication["snapshot_manifest_digest"] = json!(manifest_digest);
        let publication_bytes = encode(&publication);
        fs::write(&publication_path, &publication_bytes).unwrap();
        let mut rebound = terminal.clone();
        rebound["snapshot_manifest"]["digest"] = json!(manifest_digest);
        rebound["owner_artifacts"]["publication_digest"] =
            json!(fsio::sha256_label(&publication_bytes));
        fs::write(&terminal_path, encode(&rebound)).unwrap();
        assert_eq!(
            history::validate_bundle(root, &flights, &terminal_path)
                .err()
                .unwrap()
                .to_string(),
            "development_snapshot_manifest_invalid"
        );
    }
}

#[test]
fn recovered_snapshot_abort_is_readable_only_as_failure_and_keeps_the_observed_child_exit() {
    use kagiroi_broker::{native_launch, protected_data as data};
    use serde_json::json;
    let fixture = development_checkout("history-conflict");
    let root = &fixture.root;
    let first = development_command(&fixture, false).output().unwrap();
    assert_eq!(first.status.code(), Some(73), "{first:?}");
    let active_path = root.join(".git/kagiroi/build-broker/active.json");
    let active = json(&active_path);
    let owner = Path::new(active["owner_evidence_root"].as_str().unwrap());
    let launch = json(&native_launch::path(owner));
    let terminal_path = owner.join("terminal.json");
    let reservation = Path::new(
        launch["execution_resources"]["owner_publications"]["files"]["terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    // Reconstruct an unfinished original terminal using its signed inode.
    // Actual owner SIGKILL is covered separately by the broker process tests.
    fs::rename(&terminal_path, reservation).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(reservation)
        .unwrap()
        .set_len(0)
        .unwrap();
    let recovered = development_command(&fixture, false).output().unwrap();
    assert_eq!(recovered.status.code(), Some(78), "{recovered:?}");
    assert!(super::broker_terminal_path_from_log_v2(&recovered.stdout, root).is_err());
    let terminal = json(&terminal_path);
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "broker_publication_fence_failed"
    );
    assert_eq!(terminal["snapshot_manifest"]["required"], false);
    let result = json(&owner.join("result.json"));
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["execution"]["exit_code"], 78);
    assert_eq!(result["child_receipt"]["verified"], true);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert!(!active_path.exists());
    let compact = &terminal["process_custody"];
    let validate = || {
        super::validate_process_custody_v1(
            compact,
            owner,
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
    };
    let scope = validate().unwrap();
    assert_eq!(
        scope,
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(!scope.local_acceptance_eligible());
    let original_terminal = fs::read(&terminal_path).unwrap();
    let mut promoted = terminal.clone();
    promoted["verdict"]["blocked"] = json!(false);
    promoted["verdict"]["status"] = json!("done");
    promoted["verdict"]["exit_code"] = json!(0);
    fs::write(&terminal_path, data::encode(&promoted)).unwrap();
    assert!(
        validate().is_err(),
        "snapshot abort is not successful execution"
    );
    fs::write(&terminal_path, original_terminal).unwrap();
    assert!(validate().is_ok());
    let plan = owner.join("snapshot-abort-plan.json");
    fs::rename(&plan, owner.join("retained-original-abort-plan.json")).unwrap();
    assert!(
        validate().is_err(),
        "cleanup without the original snapshot decision is insufficient"
    );
}

#[test]
fn recovered_snapshot_forward_uses_existing_success_readers_after_exact_retirement() {
    use kagiroi_broker::devcycle::history;
    let plan_only = false;
    let fixture = development_checkout("normal");
    let root = &fixture.root;
    let first = development_command(&fixture, plan_only).output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let (terminal_path, _, _) =
        super::broker_terminal_path_from_log_v2(&first.stdout, root).unwrap();
    let terminal = json(&terminal_path);
    let owner = terminal_path.parent().unwrap();
    let original = fs::read(&terminal_path).unwrap();
    let retired = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchors = fs::read_dir(retired)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect::<Vec<_>>();
    assert_eq!(anchors.len(), 1);
    fs::rename(
        &anchors[0],
        root.join(".git/kagiroi/build-broker/active.json"),
    )
    .unwrap();
    let recovered = development_command(&fixture, plan_only).output().unwrap();
    assert!(recovered.status.success(), "{recovered:?}");
    let (path, child, digest) =
        super::broker_terminal_path_from_log_v2(&recovered.stdout, root).unwrap();
    assert_eq!(path, terminal_path);
    assert!(child.is_none());
    assert_eq!(digest, Some(kagiroi_broker::fsio::sha256_label(&original)));
    assert_eq!(fs::read(&terminal_path).unwrap(), original);
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    let scope = super::validate_process_custody_v1(
        &terminal["process_custody"],
        owner,
        terminal["action_id"].as_str().unwrap(),
        terminal["lease_epoch"].as_u64().unwrap(),
        terminal["owner_nonce"].as_str().unwrap(),
    )
    .unwrap();
    assert!(!scope.local_acceptance_eligible());
    let bundle = history::validate_bundle(
        root,
        &root.join(".git/kagiroi/build-broker/flights"),
        &terminal_path,
    )
    .unwrap();
    assert_eq!(bundle.closeout.plan_only, plan_only);
    assert_eq!(bundle.closeout.observation["goal_closeout_eligible"], false);
    assert_eq!(
        json(&owner.join("snapshot-forward-terminal.json"))["state"],
        "original_terminal_finished"
    );
}

#[test]
fn docgen_of_the_binary_binds_existing_readers_and_rejects_rebound_transitions() {
    use kagiroi_broker::{docgen, fsio, gitio::Git, policy::Policy};
    use serde_json::{Value, json};
    let fixture = xtask_inputs();
    let root = &fixture.root;
    fs::copy(
        workspace().join("xtask/support/broker-conformance/docgen_fixture.rs"),
        root.join("src/main.rs"),
    )
    .unwrap();
    fs::write(root.join("docgen-mode.txt"), "write-v1\n").unwrap();
    fs::create_dir_all(root.join("docs/reference/traceability")).unwrap();
    for path in docgen::OUTPUTS {
        fs::write(root.join(path), format!("original {path}\n")).unwrap();
    }
    commit_inputs(root, "docgen reader inputs");
    let home = kagiroi_broker::cargo_tool::account_home().unwrap();
    let binary = Path::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"));
    let output = Command::new(binary)
        .args([
            "--scope",
            "reader-docgen",
            "--execution-class",
            FREE,
            "--timeout-secs",
            "120",
            "--",
        ])
        .args(docgen::COMMAND)
        .current_dir(root)
        .env_clear()
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join(".cargo/bin").display()),
        )
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let (terminal_path, child, adopted) =
        super::broker_terminal_path_from_log_v2(&output.stdout, root).unwrap();
    assert!(child.is_some() && adopted.is_none());
    let terminal = json(&terminal_path);
    let owner = terminal_path.parent().unwrap();
    let action = terminal["action_id"].as_str().unwrap();
    let scope = super::validate_process_custody_v1(
        &terminal["process_custody"],
        owner,
        action,
        terminal["lease_epoch"].as_u64().unwrap(),
        terminal["owner_nonce"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(
        scope,
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(!scope.local_acceptance_eligible());
    let result_path = owner.join("result.json");
    let publication_path = owner.join("publication.json");
    let result = json(&result_path);
    let publication = json(&publication_path);
    let result_bytes = fs::read(&result_path).unwrap();
    let publication_bytes = fs::read(&publication_path).unwrap();
    let flight = root.join(".git/kagiroi/build-broker/flights").join(action);
    let policy: Policy = serde_json::from_slice(
        &fs::read(root.join("xtask/support/broker-policy.v1.json")).unwrap(),
    )
    .unwrap();
    let git_reader = Git::new(&policy, Path::new("/usr/bin/git"));
    let binary_digest = fsio::hash_file(binary).unwrap();
    let validate = |t: &Value, r: &Value| {
        docgen::validate_bundle(&git_reader, root, owner, &flight, t, r, &binary_digest)
    };
    validate(&terminal, &result).unwrap();
    let transition_path = flight.join("docgen-source-transition.json");
    let transition = json(&transition_path);
    let transition_bytes = fs::read(&transition_path).unwrap();
    let encode = |v: &Value| format!("{}\n", fsio::canonical_json(v)).into_bytes();
    // Rebind every enclosing digest, including the transition core hash.
    // A semantic contradiction must still fail, rather than just a stale hash.
    for (field, value) in [
        ("source_before", json!(format!("sha256:{}", "0".repeat(64)))),
        (
            "protected_before",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("outputs_clean_before", json!(false)),
        ("allowed_paths", json!(["seed.txt"])),
        ("changed_paths", json!([])),
        (
            "singleflight_identity_digest",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("finite_timeout_required", json!(false)),
        ("deadline_exceeded", json!(true)),
        ("process_group_survivor_detected", json!(true)),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
    ] {
        let mut changed = transition.clone();
        changed[field] = value;
        let mut core = changed.clone();
        for key in [
            "schema",
            "contract",
            "authorized",
            "normalized_action",
            "transition_binding_digest",
            "child_receipt",
            "stage_publish_receipt",
            "source_continuity_accepted",
            "acceptance_eligible",
            "release_proof",
        ] {
            core.as_object_mut().unwrap().remove(key);
        }
        changed["transition_binding_digest"] =
            json!(fsio::sha256_label(fsio::canonical_json(&core).as_bytes()));
        let bytes = encode(&changed);
        fs::write(&transition_path, &bytes).unwrap();
        let mut rebound_result = result.clone();
        rebound_result["authorized_source_transition"]["receipt_digest"] =
            json!(fsio::sha256_hex(&bytes));
        let bytes = encode(&rebound_result);
        fs::write(&result_path, &bytes).unwrap();
        let mut rebound_publication = publication.clone();
        rebound_publication["result_digest"] = json!(fsio::sha256_label(&bytes));
        rebound_publication["authorized_transition_digest"] =
            rebound_result["authorized_source_transition"]["receipt_digest"].clone();
        let bytes = encode(&rebound_publication);
        fs::write(&publication_path, &bytes).unwrap();
        let mut rebound_terminal = terminal.clone();
        rebound_terminal["owner_artifacts"]["publication_digest"] =
            json!(fsio::sha256_label(&bytes));
        rebound_terminal["owner_artifacts"]["result_digest"] =
            rebound_publication["result_digest"].clone();
        let error = validate(&rebound_terminal, &rebound_result)
            .err()
            .expect("mutant must be rejected");
        assert_eq!(
            error.to_string(),
            "docgen_transition_core_binding_invalid",
            "{field}"
        );
    }
    fs::write(&transition_path, &transition_bytes).unwrap();
    fs::write(&result_path, &result_bytes).unwrap();
    fs::write(&publication_path, &publication_bytes).unwrap();
    let journal_path = flight.join("docgen-transaction/journal.json");
    let journal = json(&journal_path);
    let journal_bytes = fs::read(&journal_path).unwrap();
    for (field, value) in [
        ("phase", json!("outputs_published_pending_broker")),
        ("replaced_paths", json!([])),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
    ] {
        let mut changed = journal.clone();
        changed[field] = value;
        fs::write(&journal_path, encode(&changed)).unwrap();
        assert_eq!(
            validate(&terminal, &result).err().unwrap().to_string(),
            "docgen_commit_journal_invalid",
            "{field}"
        );
    }
    fs::write(&journal_path, journal_bytes).unwrap();
    validate(&terminal, &result).unwrap();
    let output_path = root.join(docgen::OUTPUTS[0]);
    fs::write(&output_path, "later user modification\n").unwrap();
    assert_eq!(
        validate(&terminal, &result).err().unwrap().to_string(),
        "docgen_current_source_or_outputs_changed"
    );
}

#[test]
fn owner_and_replay_logs_of_the_binary_bind_through_the_existing_readers() {
    let fixture = checkout();
    let root = &fixture.root;
    let Some((owner_log, exit_code)) = flight(&fixture, "reader-owner", &["/usr/bin/true"]) else {
        return;
    };
    assert_eq!(exit_code, 0, "{}", String::from_utf8_lossy(&owner_log));

    // Owner log: build-singleflight evidence, then the owner terminal last.
    let (terminal_path, child_path, adopted) =
        super::broker_terminal_path_from_log_v2(&owner_log, root)
            .expect("the owner log binds one terminal and one child receipt");
    assert_eq!(adopted, None);
    let child_path = child_path.expect("child evidence");
    assert!(child_path.starts_with(root.join("out/run/build-singleflight")));
    let terminal_bytes =
        super::stable_protected_regular_v2(&terminal_path, "BuildFlightBrokerTerminalV2", true)
            .expect("the owner terminal is a protected regular file");
    let terminal: serde_json::Value = serde_json::from_slice(&terminal_bytes).unwrap();
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["release_proof"], false);
    let action = terminal["action_id"].as_str().unwrap();
    let epoch = terminal["lease_epoch"].as_u64().unwrap();
    let nonce = terminal["owner_nonce"].as_str().unwrap();
    for key in ["result_path", "publication_path"] {
        let path = PathBuf::from(terminal["owner_artifacts"][key].as_str().unwrap());
        assert_eq!(
            path.parent(),
            terminal_path.parent(),
            "{key} is an owner sibling"
        );
        super::stable_protected_regular_v2(&path, key, true)
            .unwrap_or_else(|error| panic!("{key}: {error}"));
    }
    let child = json(&child_path);
    assert_eq!(child["schema"], "kagiroi.build_singleflight.v1");
    assert_eq!(child["status"], "done");

    // The owner result, accepted by the readers above, carries the binary's
    // diagnostic phase timing (plan §12.29). It claims nothing, and its
    // phases telescope from the owner acquisition to the result render.
    let result = json(Path::new(
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    ));
    let phase = &result["execution"]["phase_timing_v1"];
    assert_eq!(phase["role"], "diagnostic_fallback", "{phase}");
    assert_eq!(phase["acceptance_eligible"], false);
    assert_eq!(phase["release_proof"], false);
    assert_eq!(phase["clock"], "monotonic_ms");
    let ms = |key: &str| {
        phase[key]
            .as_u64()
            .unwrap_or_else(|| panic!("{key}: {phase}"))
    };
    let owner_to_render = ms("launch_ms") + ms("child_ms") + ms("drain_ms") + ms("post_child_ms");
    assert!(owner_to_render <= ms("render_elapsed_ms"), "{phase}");
    assert!(ms("guard_scan_ms") <= ms("launch_ms"), "{phase}");
    assert!(ms("durable_sync_count") > 0, "{phase}");
    assert!(ms("durable_sync_ms") <= ms("render_elapsed_ms"), "{phase}");

    // A native record proves only cleanup within the command's POSIX session.
    // The shared reader must not promote this to descendant containment.
    let custody = super::validate_process_custody_v1(
        &terminal["process_custody"],
        terminal_path.parent().unwrap(),
        action,
        epoch,
        nonce,
    );
    let scope = custody.expect("the exact native producer record is readable");
    assert_eq!(
        scope,
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(!scope.local_acceptance_eligible());

    // Replay log: one joiner receipt that adopts the owner terminal.
    let (replay_log, exit_code) =
        flight(&fixture, "reader-replay", &["/usr/bin/true"]).expect("replay flight");
    assert_eq!(exit_code, 0, "{}", String::from_utf8_lossy(&replay_log));
    let (adopted_path, replay_child, adopted_digest) =
        super::broker_terminal_path_from_log_v2(&replay_log, root)
            .expect("the replay log binds one joiner receipt to the owner terminal");
    assert_eq!(adopted_path, terminal_path);
    assert_eq!(replay_child, None);
    assert_eq!(
        adopted_digest.as_deref(),
        Some(format!("sha256:{}", super::sha256_bytes(&terminal_bytes)).as_str())
    );
    let replay_text = String::from_utf8(replay_log).unwrap();
    let receipt_path = PathBuf::from(
        replay_text
            .lines()
            .last()
            .and_then(|line| line.strip_prefix("evidence="))
            .unwrap(),
    );
    super::validate_build_flight_broker_receipt_name_v2(
        &receipt_path,
        Some(action),
        Some(epoch),
        Some(nonce),
    )
    .expect("the joiner terminal name binds action, lease and owner");
    let receipt = json(&receipt_path);
    let diagnostic = PathBuf::from(receipt["diagnostics"][0]["path"].as_str().unwrap());
    super::validate_build_flight_broker_receipt_name_v2(&diagnostic, Some(action), None, None)
        .expect("the joiner BuildFlightBrokerV1 receipt name");
    let joiner = json(&diagnostic);
    assert_eq!(joiner["execution"]["role"], "joiner");
    assert!(joiner["execution"].get("phase_timing_v1").is_none());
}

#[test]
fn recovered_failure_is_readable_but_cannot_claim_a_child_exit_or_acceptance() {
    use kagiroi_broker::{hostproc, protected_data as data};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};
    struct Cleanup {
        owner: Option<std::process::Child>,
        birth: Option<hostproc::Observation>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(owner) = &mut self.owner {
                let _ = owner.kill();
                let _ = owner.wait();
            }
            if let Some(birth) = &self.birth {
                let _ = hostproc::signal_observed(birth, libc::SIGKILL);
            }
        }
    }
    let fixture = checkout();
    let root = &fixture.root;
    let pid_path = root.parent().unwrap().join("recovery-child.pid");
    let script = root.parent().unwrap().join("recovery-child.sh");
    fs::write(
        &script,
        format!("echo $$ > {}\nexec sleep 30\n", pid_path.display()),
    )
    .unwrap();
    let command = ["/bin/sh", script.to_str().unwrap()];
    let owner = Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"))
        .args([
            "--scope",
            "reader-stale",
            "--execution-class",
            FREE,
            "--timeout-secs",
            "60",
            "--",
        ])
        .args(command)
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &fixture.home)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut cleanup = Cleanup {
        owner: Some(owner),
        birth: None,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while !fs::read_to_string(&pid_path).is_ok_and(|s| s.ends_with('\n')) {
        assert!(
            Instant::now() < deadline,
            "reader recovery child did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let pid = fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    cleanup.birth = Some(hostproc::observe(pid).unwrap());
    let active = json(&root.join(".git/kagiroi/build-broker/active.json"));
    let owner_path = PathBuf::from(active["terminal_path"].as_str().unwrap());
    cleanup.owner.as_mut().unwrap().kill().unwrap();
    cleanup.owner.as_mut().unwrap().wait().unwrap();
    cleanup.owner = None;
    let (log, code) = flight(&fixture, "reader-stale-recovery", &command).unwrap();
    assert_eq!(code, 78, "{}", String::from_utf8_lossy(&log));
    // The existing replay-success selector must keep rejecting this failure.
    // The custody reader below can inspect cleanup without granting success.
    assert!(super::broker_terminal_path_from_log_v2(&log, root).is_err());
    let owner = json(&owner_path);
    assert_eq!(
        owner["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    let owner_bytes = fs::read(&owner_path).unwrap();
    let compact = owner["process_custody"].clone();
    let recovery_path = PathBuf::from(compact["terminal_path"].as_str().unwrap());
    let recovery = json(&recovery_path);
    let recovery_bytes = fs::read(&recovery_path).unwrap();
    let validate = |compact: &Value| {
        super::validate_process_custody_v1(
            compact,
            owner_path.parent().unwrap(),
            owner["action_id"].as_str().unwrap(),
            owner["lease_epoch"].as_u64().unwrap(),
            owner["owner_nonce"].as_str().unwrap(),
        )
    };
    let scope = validate(&compact).expect("recovered failure custody");
    assert_eq!(
        scope,
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(!scope.local_acceptance_eligible());
    for (key, value) in [
        ("exit_status_observed", json!(true)),
        ("exit_code", json!(0)),
        ("cleanup_complete", json!(false)),
        ("observed_members_after", json!([pid])),
        ("containment_scope", json!("all_descendants")),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
        ("direct_merge", json!(true)),
    ] {
        let mut mutated = recovery.clone();
        mutated[key] = value;
        let bytes = data::encode(&mutated);
        fs::write(&recovery_path, &bytes).unwrap();
        let mut rebound = compact.clone();
        rebound["terminal_digest"] = json!(kagiroi_broker::fsio::sha256_label(&bytes));
        assert!(
            validate(&rebound).is_err(),
            "accepted recovery overclaim {key}"
        );
    }
    fs::write(&recovery_path, &recovery_bytes).unwrap();
    let mut promoted = owner.clone();
    promoted["verdict"]["status"] = json!("done");
    promoted["verdict"]["blocked"] = json!(false);
    promoted["verdict"]["exit_code"] = json!(0);
    fs::write(&owner_path, data::encode(&promoted)).unwrap();
    assert!(
        validate(&compact).is_err(),
        "cleanup is not a successful owner result"
    );
    fs::write(&owner_path, &owner_bytes).unwrap();
    assert!(validate(&compact).is_ok());
    fs::remove_file(
        owner_path
            .parent()
            .unwrap()
            .join("recovery-owner-plan.json"),
    )
    .unwrap();
    assert!(
        validate(&compact).is_err(),
        "cleanup alone is not a failure publication"
    );
}

#[test]
fn recovered_capture_is_readable_only_as_a_failed_diagnostic() {
    use kagiroi_broker::{hostproc, native_launch, protected_data as data};
    use serde_json::json;
    use std::{
        os::{fd::AsRawFd, unix::fs::PermissionsExt},
        time::{Duration, Instant},
    };
    struct Cleanup {
        owner: Option<std::process::Child>,
        birth: Option<hostproc::Observation>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(owner) = &mut self.owner {
                let _ = owner.kill();
                let _ = owner.wait();
            }
            if let Some(birth) = &self.birth {
                let _ = hostproc::signal_observed(birth, libc::SIGKILL);
            }
        }
    }
    let fixture = checkout_inputs();
    let root = &fixture.root;
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname=\"capture-failure-reader\"\nversion=\"0.1.0\"\nedition=\"2024\"\n[dependencies]\nserde=\"1.0\"\n").unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"capture-failure-reader\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    commit_inputs(root, "capture reader inputs");
    let cargo_home = fixture.home.join("private-cargo-cache");
    fs::create_dir(&cargo_home).unwrap();
    let cache = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(cargo_home.join(".package-cache"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(cache.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let contract = &super::KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2;
    let canonical = root.join(contract.capture_path);
    fs::create_dir_all(canonical.parent().unwrap()).unwrap();
    fs::write(&canonical, b"original capture\n").unwrap();
    fs::set_permissions(&canonical, fs::Permissions::from_mode(0o640)).unwrap();
    let command = || {
        let mut c = Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"));
        c.args([
            "--scope",
            contract.scope,
            "--execution-class",
            FREE,
            "--timeout-secs",
            "30",
            "--capture-stdout",
            contract.capture_path,
            "--",
        ])
        .args(contract.command)
        .current_dir(root)
        .env_clear()
        .env("HOME", &account)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
        )
        .env("CARGO_HOME", &cargo_home)
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
        c
    };
    let mut cleanup = Cleanup {
        owner: Some(
            command()
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        ),
        birth: None,
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let (active, launch) = loop {
        assert!(Instant::now() < deadline, "signed capture launch missing");
        if let Ok(bytes) = fs::read(root.join(".git/kagiroi/build-broker/active.json")) {
            if let Ok(active) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                if let Some(owner) = active["owner_evidence_root"].as_str() {
                    let owner = Path::new(owner);
                    if let Ok(prebound) = native_launch::read_prebound(
                        owner,
                        active["action_id"].as_str().unwrap_or(""),
                        active["lease_epoch"].as_u64().unwrap_or(0),
                        active["owner_nonce"].as_str().unwrap_or(""),
                    ) {
                        if let Ok(launch) = native_launch::read_launch(owner, &prebound) {
                            break (active, launch);
                        }
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    cleanup.birth = Some(launch.birth);
    cleanup.owner.as_mut().unwrap().kill().unwrap();
    cleanup.owner.as_mut().unwrap().wait().unwrap();
    cleanup.owner = None;
    let stage = root.join(active["capture"]["stage_path"].as_str().unwrap());
    fs::write(&stage, b"fixture-only incomplete output\n").unwrap();
    let recovered = command().output().unwrap();
    assert_eq!(recovered.status.code(), Some(78), "{recovered:?}");
    assert!(super::broker_terminal_path_from_log_v2(&recovered.stdout, root).is_err());
    let owner_path = PathBuf::from(active["terminal_path"].as_str().unwrap());
    let owner_bytes = fs::read(&owner_path).unwrap();
    let owner = json(&owner_path);
    let compact = owner["process_custody"].clone();
    let validate = || {
        super::validate_process_custody_v1(
            &compact,
            owner_path.parent().unwrap(),
            owner["action_id"].as_str().unwrap(),
            owner["lease_epoch"].as_u64().unwrap(),
            owner["owner_nonce"].as_str().unwrap(),
        )
    };
    let scope = validate().expect("recovered capture failure custody");
    assert_eq!(
        scope,
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(!scope.local_acceptance_eligible());
    assert!(
        super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
            &owner_bytes,
            &owner_path,
            root,
            None,
            contract
        )
        .is_err()
    );
    assert_eq!(fs::read(&canonical).unwrap(), b"original capture\n");
    assert_eq!(
        fs::read(&stage).unwrap(),
        b"fixture-only incomplete output\n"
    );
    let resource_path = PathBuf::from(
        owner["wrapper_capsule_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    let resource_bytes = fs::read(&resource_path).unwrap();
    let mut resource = json(&resource_path);
    resource["producer_success_claimed"] = json!(true);
    fs::write(&resource_path, data::encode(&resource)).unwrap();
    assert!(
        validate().is_err(),
        "resource cleanup cannot claim producer success"
    );
    fs::write(&resource_path, &resource_bytes).unwrap();
    let mut promoted = owner.clone();
    promoted["verdict"]["status"] = json!("done");
    promoted["verdict"]["blocked"] = json!(false);
    promoted["verdict"]["exit_code"] = json!(0);
    fs::write(&owner_path, data::encode(&promoted)).unwrap();
    assert!(
        validate().is_err(),
        "failure cannot become metadata success"
    );
    fs::write(&owner_path, &owner_bytes).unwrap();
    assert!(validate().is_ok());
    let plan = owner_path
        .parent()
        .unwrap()
        .join("capture-resource-recovery-plan.json");
    let saved = plan.with_extension("fixture-original");
    fs::rename(&plan, &saved).unwrap();
    assert!(validate().is_err(), "resource plan is mandatory");
    fs::rename(&saved, &plan).unwrap();
    assert!(validate().is_ok());
    drop(cache);
}

#[test]
fn native_supervision_rejects_tampering_even_when_compact_digests_are_rebound() {
    use serde_json::{Value, json};
    let fixture = checkout();
    let Some((log, code)) = flight(&fixture, "native-negative", &["/usr/bin/true"]) else {
        return;
    };
    assert_eq!(code, 0);
    let (owner_path, _, _) = super::broker_terminal_path_from_log_v2(&log, &fixture.root).unwrap();
    let owner = json(&owner_path);
    let root = owner_path.parent().unwrap();
    let compact = owner["process_custody"].clone();
    let terminal_path = PathBuf::from(compact["terminal_path"].as_str().unwrap());
    let prebound_path = terminal_path
        .parent()
        .unwrap()
        .join("supervision-prebound.json");
    let terminal = json(&terminal_path);
    let prebound = json(&prebound_path);
    let validate = |compact: &Value| {
        super::validate_process_custody_v1(
            compact,
            root,
            owner["action_id"].as_str().unwrap(),
            owner["lease_epoch"].as_u64().unwrap(),
            owner["owner_nonce"].as_str().unwrap(),
        )
    };
    let write = |path: &Path, value: &Value| {
        let bytes = format!("{}\n", kagiroi_broker::fsio::canonical_json(value));
        fs::write(path, &bytes).unwrap();
        format!("sha256:{}", super::sha256_bytes(bytes.as_bytes()))
    };
    assert!(validate(&compact).is_ok());
    for (pointer, value) in [
        (
            "/schema",
            json!("kagiroi.build_process_custodian.terminal.v1"),
        ),
        ("/contract", json!("BuildProcessCustodianV1")),
        ("/execution_class", json!("descendant-contained")),
        ("/implementation", json!("bash")),
        ("/role", json!("acceptance")),
        ("/action_id", json!("0".repeat(64))),
        ("/lease_epoch", json!(0)),
        ("/owner_nonce", json!("0".repeat(64))),
        (
            "/prebound_digest",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("/status", json!("terminal_blocked")),
        ("/containment_scope", json!("all_descendants")),
        ("/cleanup_complete", json!(false)),
        ("/launch_error", json!("unrecorded child")),
        ("/observation_error", json!("unavailable process snapshot")),
        ("/launch_record/required", json!(false)),
        ("/launch_record/path", json!("/tmp/foreign-launch.json")),
        (
            "/launch_record/digest",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("/escape_detected", json!(true)),
        ("/member_count", json!(1)),
        ("/members_terminated", json!(-1)),
        ("/leader_pid", json!(0)),
        ("/leader_start_token", json!("")),
        ("/session_id", json!(0)),
        ("/process_group_id", json!(0)),
        (
            "/policy_sha256",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("/timed_out", json!("false")),
        ("/interrupted", json!(null)),
        ("/reason", json!("")),
        ("/terminal_at", json!("")),
        ("/acceptance_eligible", json!(true)),
        ("/release_proof", json!(true)),
        ("/lanes/0/lane", json!("remote_ops_authority")),
        ("/lanes/0/pid", json!(0)),
        (
            "/lanes/0/start_token",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("/lanes/0/process_group_id", json!(0)),
        ("/lanes/0/session_id", json!(0)),
        ("/lanes/0/exit_code", json!(256)),
        ("/lanes", json!([])),
        (
            "/lanes",
            json!([terminal["lanes"][0], terminal["lanes"][0]]),
        ),
    ] {
        let mut mutated = terminal.clone();
        *mutated.pointer_mut(pointer).unwrap() = value;
        let mut rebound = compact.clone();
        rebound["terminal_digest"] = json!(write(&terminal_path, &mutated));
        assert!(
            validate(&rebound).is_err(),
            "accepted terminal mutation {pointer}"
        );
    }
    for (key, value) in [
        ("schema", json!("unknown")),
        ("owner_pid", json!(0)),
        ("owner_start_token", json!("")),
        ("session_leader", json!("broker")),
        ("launch_contract", json!("unknown")),
        ("launch_record_path", json!("/tmp/foreign-launch.json")),
        ("launch_timeout_ms", json!(5001)),
        ("terminal_path", json!("/tmp/transplanted.json")),
        ("action_id", json!("0".repeat(64))),
        ("lease_epoch", json!(0)),
        ("owner_nonce", json!("0".repeat(64))),
        ("execution_class", json!("qemu-guest-contained")),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
        ("created_at", json!("")),
        ("policy_sha256", json!(format!("sha256:{}", "0".repeat(64)))),
        ("unknown", json!(false)),
    ] {
        let mut mutated = prebound.clone();
        mutated[key] = value;
        let mut updated_terminal = terminal.clone();
        updated_terminal["prebound_digest"] = json!(write(&prebound_path, &mutated));
        // Rebind both policy fields: the reader must check the actual policy.
        updated_terminal["policy_sha256"] = mutated["policy_sha256"].clone();
        let mut rebound = compact.clone();
        rebound["terminal_digest"] = json!(write(&terminal_path, &updated_terminal));
        assert!(
            validate(&rebound).is_err(),
            "accepted prebound mutation {key}"
        );
    }
    write(&prebound_path, &prebound);
    write(&terminal_path, &terminal);
    let launch_path = PathBuf::from(terminal["launch_record"]["path"].as_str().unwrap());
    let launch = json(&launch_path);
    for (key, value) in [
        ("schema", json!("unknown")),
        ("contract", json!("unknown")),
        ("role", json!("acceptance")),
        ("execution_class", json!("descendant-contained")),
        ("action_id", json!("0".repeat(64))),
        ("lease_epoch", json!(0)),
        ("owner_nonce", json!("0".repeat(64))),
        ("owner_pid", json!(0)),
        (
            "owner_start_token",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        (
            "prebound_digest",
            json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("policy_sha256", json!(format!("sha256:{}", "0".repeat(64)))),
        ("pid", json!(0)),
        ("start_token", json!(format!("sha256:{}", "0".repeat(64)))),
        ("parent_pid", json!(0)),
        ("session_id", json!(0)),
        ("process_group_id", json!(0)),
        ("recorded_at", json!("")),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
        ("unknown", json!(false)),
    ] {
        let mut mutated = launch.clone();
        mutated[key] = value;
        let mut updated_terminal = terminal.clone();
        updated_terminal["launch_record"]["digest"] = json!(write(&launch_path, &mutated));
        let mut rebound = compact.clone();
        rebound["terminal_digest"] = json!(write(&terminal_path, &updated_terminal));
        assert!(
            validate(&rebound).is_err(),
            "accepted launch mutation {key}"
        );
    }
    write(&launch_path, &launch);
    write(&terminal_path, &terminal);
    fs::remove_file(&launch_path).unwrap();
    assert!(
        validate(&compact).is_err(),
        "accepted missing launch record"
    );
    write(&launch_path, &launch);
    fs::set_permissions(&launch_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(validate(&compact).is_ok());
    let mut wrong_digest = compact.clone();
    wrong_digest["terminal_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    assert!(validate(&wrong_digest).is_err());
    let mut wrong_path = compact.clone();
    wrong_path["terminal_path"] = json!(root.join("supervision-terminal.json"));
    assert!(validate(&wrong_path).is_err());
    let stage = terminal_path
        .parent()
        .unwrap()
        .join(".supervision-terminal.stage.json");
    fs::write(&stage, b"incomplete").unwrap();
    assert!(validate(&compact).is_err());
    fs::remove_file(stage).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&terminal_path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(validate(&compact).is_err());
    fs::set_permissions(&terminal_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(validate(&compact).is_ok());
    fs::remove_file(prebound_path).unwrap();
    assert!(validate(&compact).is_err());
}

#[test]
fn a_failed_child_closes_one_owner_terminal_and_is_never_adopted() {
    let fixture = checkout();
    let root = &fixture.root;
    let Some((owner_log, exit_code)) = flight(&fixture, "reader-failure", &["/usr/bin/false"])
    else {
        return;
    };
    assert_eq!(exit_code, 1, "{}", String::from_utf8_lossy(&owner_log));
    let (terminal_path, child_path, adopted) =
        super::broker_terminal_path_from_log_v2(&owner_log, root)
            .expect("a failed owner still closes with one terminal reference");
    assert_eq!(adopted, None);
    assert!(child_path.is_some());
    let terminal = json(&terminal_path);
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "wrapped_command_failed"
    );
    assert_eq!(terminal["verdict"]["exit_code"], 1);
    assert_eq!(terminal["verdict"]["acceptance_eligible"], false);
    // Retired-semantic adoption memoizes successful owners only: a replay of
    // the failed action leases a new owner and reruns the child.
    let (replay_log, exit_code) =
        flight(&fixture, "reader-failure-replay", &["/usr/bin/false"]).expect("replay flight");
    assert_eq!(exit_code, 1);
    let (replay_terminal, replay_child, adopted) =
        super::broker_terminal_path_from_log_v2(&replay_log, root)
            .expect("the rerun closes with its own owner terminal");
    assert_eq!(adopted, None);
    assert!(replay_child.is_some());
    assert_ne!(replay_terminal, terminal_path);
    assert_eq!(json(&replay_terminal)["lease_epoch"], 2);
}

#[test]
fn captured_metadata_of_the_binary_passes_the_existing_reader_and_replays_immutable_bytes() {
    verify_captured_metadata_reader(false);
}

#[test]
fn provisional_capture_recovery_remains_failure_only_and_requires_original_records() {
    verify_captured_metadata_reader(true);
}

fn capture_checkout() -> Checkout {
    let fixture = checkout_inputs();
    let root = &fixture.root;
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"native-capture-fixture\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"native-capture-fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    commit_inputs(root, "capture inputs");
    fixture
}

fn verify_captured_metadata_reader(provisional: bool) {
    use std::os::unix::fs::PermissionsExt;
    let fixture = capture_checkout();
    let root = &fixture.root;
    let contract = &super::KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2;
    let home = kagiroi_broker::cargo_tool::account_home().unwrap();
    let invoke = || {
        Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"))
            .args([
                "--scope",
                contract.scope,
                "--execution-class",
                FREE,
                "--timeout-secs",
                "60",
                "--capture-stdout",
                contract.capture_path,
                "--",
            ])
            .args(contract.command)
            .current_dir(root)
            .env_clear()
            .env("HOME", &home)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", home.join(".cargo/bin").display()),
            )
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let execute = || {
        let output = invoke();
        assert!(
            output.status.success(),
            "broker stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let log = execute();
    let (terminal_path, child, adopted) =
        super::broker_terminal_path_from_log_v2(&log, root).unwrap();
    assert!(adopted.is_none());
    let bytes = super::stable_protected_regular_v2(&terminal_path, "capture owner", true).unwrap();
    let binding = super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
        &bytes,
        &terminal_path,
        root,
        child.as_deref(),
        contract,
    )
    .unwrap();
    assert!(!binding.acceptance_eligible && !binding.release_proof);
    let metadata = json(&binding.immutable_payload_path);
    assert_eq!(metadata["packages"][0]["name"], "native-capture-fixture");
    let original = fs::read(&binding.immutable_payload_path).unwrap();
    // The canonical path is mutable, and cannot substitute for the committed
    // owner payload even when a later process replaces its bytes.
    fs::write(
        root.join(contract.capture_path),
        "untrusted latest output\n",
    )
    .unwrap();
    let replay = execute();
    let (replay_path, replay_child, adopted) =
        super::broker_terminal_path_from_log_v2(&replay, root).unwrap();
    assert_eq!(replay_path, terminal_path);
    assert!(replay_child.is_none() && adopted.is_some());
    let bound = super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
        &bytes,
        &terminal_path,
        root,
        None,
        contract,
    )
    .unwrap();
    assert_eq!(fs::read(bound.immutable_payload_path).unwrap(), original);
    // Check semantic fields after rebinding the local reference digest. A
    // digest alone must not turn a contradictory producer/journal into proof.
    let encode = |value: &serde_json::Value| {
        format!("{}\n", kagiroi_broker::fsio::canonical_json(value)).into_bytes()
    };
    let terminal = json(&terminal_path);
    let owner = terminal_path.parent().unwrap();
    let result = json(&owner.join("result.json"));
    let control_path = PathBuf::from(
        terminal["captured_stdout_control_terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    let verify_completed = || {
        super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
            &bytes,
            &terminal_path,
            root,
            None,
            contract,
        )
    };
    for (index, path) in [
        owner.join("result.json"),
        owner.join("publication.json"),
        owner.join("terminal.json"),
        owner.join("native-same-posix-session-diagnostic.json"),
        control_path.clone(),
        owner.join("captured-stdout.bin"),
    ]
    .iter()
    .enumerate()
    {
        let saved = fs::read(path).unwrap();
        let original_inode = owner.join(format!("fixture-signed-original-{index}.bin"));
        fs::rename(path, &original_inode).unwrap();
        fs::write(path, &saved).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            verify_completed().is_err(),
            "same bytes in a different inode: {}",
            path.display()
        );
        assert_eq!(fs::read(path).unwrap(), saved);
        fs::remove_file(path).unwrap();
        fs::rename(&original_inode, path).unwrap();
        verify_completed().unwrap();
    }
    let unknown = owner.join("native-publication-reservations/unknown.bin");
    fs::write(&unknown, b"preserve unknown entry").unwrap();
    assert!(verify_completed().is_err());
    assert_eq!(fs::read(&unknown).unwrap(), b"preserve unknown entry");
    fs::remove_file(&unknown).unwrap();
    verify_completed().unwrap();
    let flight_root = control_path.parent().unwrap();
    let validate = |terminal: &serde_json::Value| {
        kagiroi_broker::capture::validate_bundle(root, owner, flight_root, terminal, &result)
    };
    validate(&terminal).unwrap();
    let journal_path = PathBuf::from(
        result["captured_stdout_transaction_v2"]["journal_path"]
            .as_str()
            .unwrap(),
    );
    let journal_bytes = fs::read(&journal_path).unwrap();
    let journal = json(&journal_path);
    for (field, value) in [
        (
            "transaction_identity",
            serde_json::json!(format!("sha256:{}", "0".repeat(64))),
        ),
        ("owner_pid", serde_json::json!(0)),
        ("state", serde_json::json!("commit_ready")),
        ("complete", serde_json::json!(false)),
        ("acceptance_eligible", serde_json::json!(true)),
        ("release_proof", serde_json::json!(true)),
    ] {
        let mut changed = journal.clone();
        changed[field] = value;
        fs::write(&journal_path, encode(&changed)).unwrap();
        let error = validate(&terminal).unwrap_err();
        assert_eq!(
            error.to_string(),
            "native capture terminal journal invalid",
            "{field}"
        );
        fs::write(&journal_path, &journal_bytes).unwrap();
    }
    let capsule_path = PathBuf::from(
        terminal["wrapper_capsule_custody"]["terminal_path"]
            .as_str()
            .unwrap(),
    );
    let capsule_bytes = fs::read(&capsule_path).unwrap();
    let capsule = json(&capsule_path);
    for field in [
        "pre_execution_verified",
        "post_execution_verified",
        "direct_exec_disabled",
        "cleanup_complete",
        "complete",
        "same_euid_isolation_claimed",
        "acceptance_eligible",
        "release_proof",
    ] {
        let mut changed = capsule.clone();
        changed[field] = serde_json::json!(!changed[field].as_bool().unwrap());
        let changed_bytes = encode(&changed);
        fs::write(&capsule_path, &changed_bytes).unwrap();
        let mut rebound = terminal.clone();
        rebound["wrapper_capsule_custody"]["terminal_digest"] =
            serde_json::json!(kagiroi_broker::fsio::sha256_label(&changed_bytes));
        assert_eq!(
            validate(&rebound).unwrap_err().to_string(),
            "native Cargo capsule contract invalid",
            "{field}"
        );
        fs::write(&capsule_path, &capsule_bytes).unwrap();
    }
    let mut changed = capsule.clone();
    changed["tool_identity"]["size"] = serde_json::json!(0);
    changed["tool_identity_digest"] = serde_json::json!(kagiroi_broker::fsio::sha256_label(
        kagiroi_broker::fsio::canonical_json(&changed["tool_identity"]).as_bytes(),
    ));
    let changed_bytes = encode(&changed);
    fs::write(&capsule_path, &changed_bytes).unwrap();
    let mut rebound = terminal.clone();
    rebound["wrapper_capsule_custody"]["terminal_digest"] =
        serde_json::json!(kagiroi_broker::fsio::sha256_label(&changed_bytes));
    assert_eq!(
        validate(&rebound).unwrap_err().to_string(),
        "native producer current Cargo identity mismatch"
    );
    fs::write(&capsule_path, &capsule_bytes).unwrap();
    validate(&terminal).unwrap();
    fs::set_permissions(
        &binding.immutable_payload_path,
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    assert!(
        super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
            &bytes,
            &terminal_path,
            root,
            None,
            contract
        )
        .is_err()
    );
    let original_result_bytes = fs::read(owner.join("result.json")).unwrap();
    let original_publication_bytes = fs::read(owner.join("publication.json")).unwrap();
    // Rewind this fixture's real completed episode to its published,
    // undecided journal. Keep its original signed launch and normal custody.
    fs::set_permissions(
        &binding.immutable_payload_path,
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    fs::write(root.join(contract.capture_path), &original).unwrap();
    let mut unfinished = journal.clone();
    for key in [
        "transaction_digest",
        "result_digest",
        "publication_digest",
        "terminal_commit_file",
    ] {
        unfinished.as_object_mut().unwrap().remove(key);
    }
    unfinished["state"] = serde_json::json!("published");
    unfinished["complete"] = serde_json::json!(false);
    unfinished["terminal_commit_digest"] = serde_json::json!("");
    fs::write(&journal_path, encode(&unfinished)).unwrap();
    let control_reservation = owner.join("native-publication-reservations/capture-control.bin");
    fs::rename(&control_path, &control_reservation).unwrap();
    fs::write(&control_reservation, b"").unwrap();
    for stem in [
        "result",
        "publication",
        "terminal",
        "native-same-posix-session-diagnostic",
    ] {
        if !(provisional && matches!(stem, "result" | "publication")) {
            let reservation = owner
                .join("native-publication-reservations")
                .join(format!("{stem}.bin"));
            fs::rename(owner.join(format!("{stem}.json")), &reservation).unwrap();
            fs::write(&reservation, b"").unwrap();
        }
    }
    let anchors = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let anchor = fs::read_dir(&anchors)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let active_bytes = fs::read(&anchor).unwrap();
    fs::remove_file(&anchor).unwrap();
    kagiroi_broker::fsio::atomic_write(
        &root.join(".git/kagiroi/build-broker/active.json"),
        &active_bytes,
        ".fixture-active-",
    )
    .unwrap();
    let recovered = invoke();
    assert_eq!(
        recovered.status.code(),
        Some(78),
        "journal recovery: {recovered:?}"
    );
    assert!(super::broker_terminal_path_from_log_v2(&recovered.stdout, root).is_err());
    let recovered_bytes = fs::read(&terminal_path).unwrap();
    let recovered_terminal = json(&terminal_path);
    let compact = &recovered_terminal["process_custody"];
    let read_custody = || {
        super::validate_process_custody_v1(
            compact,
            owner,
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
    };
    assert_eq!(
        read_custody().unwrap(),
        super::ProcessCustodyContainmentScopeV1::SamePosixSession
    );
    assert!(
        super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
            &recovered_bytes,
            &terminal_path,
            root,
            None,
            contract
        )
        .is_err()
    );
    assert!(!root.join(contract.capture_path).exists());
    assert_eq!(fs::read(&binding.immutable_payload_path).unwrap(), original);
    let failed_result = json(&owner.join("result.json"));
    assert_eq!(
        failed_result["captured_stdout_transaction_v2"]["state"],
        "rolled_back"
    );
    assert_eq!(
        failed_result["execution"]["wrapper_exit_code"],
        serde_json::Value::Null
    );
    if provisional {
        let retained = owner.join("native-original-result.bin");
        assert_eq!(fs::read(&retained).unwrap(), original_result_bytes);
        assert_eq!(
            fs::read(owner.join("native-original-publication.bin")).unwrap(),
            original_publication_bytes
        );
        fs::write(&retained, b"{\"foreign\":true}\n").unwrap();
        assert!(
            read_custody().is_err(),
            "preserved bytes are required for failure validation"
        );
        fs::write(&retained, &original_result_bytes).unwrap();
        assert!(read_custody().is_ok());
        let original_inode = owner.join("fixture-original-provisional.json");
        fs::rename(&retained, &original_inode).unwrap();
        fs::write(&retained, &original_result_bytes).unwrap();
        fs::set_permissions(&retained, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(
            read_custody().is_err(),
            "identical bytes in a foreign inode are rejected"
        );
        fs::remove_file(&retained).unwrap();
        fs::rename(&original_inode, &retained).unwrap();
        assert!(read_custody().is_ok());
    }
    let plan = owner.join("capture-journal-recovery-plan.json");
    let plan_bytes = fs::read(&plan).unwrap();
    let mut changed = json(&plan);
    changed["restored_journal"]["rollback_owner_evidence"]["complete"] = serde_json::json!(false);
    fs::write(&plan, encode(&changed)).unwrap();
    assert!(
        read_custody().is_err(),
        "rollback proof is required even for a failed result"
    );
    fs::write(&plan, &plan_bytes).unwrap();
    let mut promoted = recovered_terminal.clone();
    promoted["verdict"]["status"] = serde_json::json!("done");
    promoted["verdict"]["blocked"] = serde_json::json!(false);
    promoted["verdict"]["exit_code"] = serde_json::json!(0);
    fs::write(&terminal_path, encode(&promoted)).unwrap();
    assert!(
        read_custody().is_err(),
        "rollback cannot become successful metadata"
    );
    fs::write(&terminal_path, &recovered_bytes).unwrap();
    assert!(read_custody().is_ok());
}

#[test]
fn decided_capture_recovery_passes_existing_metadata_reader_without_rewriting_owner_records() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = capture_checkout();
    let root = &fixture.root;
    let contract = &super::KERNEL_CARGO_METADATA_CAPTURE_CONTRACT_V2;
    let home = kagiroi_broker::cargo_tool::account_home().unwrap();
    let invoke = || {
        Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"))
            .args([
                "--scope",
                contract.scope,
                "--execution-class",
                FREE,
                "--timeout-secs",
                "60",
                "--capture-stdout",
                contract.capture_path,
                "--",
            ])
            .args(contract.command)
            .current_dir(root)
            .env_clear()
            .env("HOME", &home)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", home.join(".cargo/bin").display()),
            )
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    let execute = || {
        let output = invoke();
        assert!(
            output.status.success(),
            "broker stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let log = execute();
    let (terminal_path, child, adopted) =
        super::broker_terminal_path_from_log_v2(&log, root).unwrap();
    assert!(adopted.is_none());
    let bytes = super::stable_protected_regular_v2(&terminal_path, "capture owner", true).unwrap();
    let binding = super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
        &bytes,
        &terminal_path,
        root,
        child.as_deref(),
        contract,
    )
    .unwrap();
    assert!(!binding.acceptance_eligible && !binding.release_proof);
    let metadata = json(&binding.immutable_payload_path);
    assert_eq!(metadata["packages"][0]["name"], "native-capture-fixture");
    let original = fs::read(&binding.immutable_payload_path).unwrap();
    // A real completed owner supplies the signed launch and all immutable
    // inputs. Reconstruct its decided control-stage frontier, then ask the
    // real binary to resume it. The canonical reader must accept the same
    // original bytes, without any recovery-specific success relaxation.
    let initial_terminal: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let owner_path = terminal_path.parent().unwrap();
    let original_control_path = PathBuf::from(
        initial_terminal["captured_stdout_control_terminal"]["path"]
            .as_str()
            .unwrap(),
    );
    let original_control = json(&original_control_path);
    let original_journal_path = PathBuf::from(original_control["journal_path"].as_str().unwrap());
    let mut decided = json(&original_journal_path);
    decided["state"] = serde_json::json!("commit_ready");
    decided["complete"] = serde_json::json!(false);
    fs::write(
        &original_journal_path,
        format!("{}\n", kagiroi_broker::fsio::canonical_json(&decided)),
    )
    .unwrap();
    fs::rename(
        &original_control_path,
        decided["terminal_stage_path"].as_str().unwrap(),
    )
    .unwrap();
    for stem in ["terminal", "native-same-posix-session-diagnostic"] {
        let reservation = owner_path
            .join("native-publication-reservations")
            .join(format!("{stem}.bin"));
        fs::rename(owner_path.join(format!("{stem}.json")), &reservation).unwrap();
        fs::write(&reservation, b"").unwrap();
    }
    let retirement_dir = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(initial_terminal["action_id"].as_str().unwrap());
    let retired = fs::read_dir(retirement_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let active_bytes = fs::read(&retired).unwrap();
    fs::remove_file(retired).unwrap();
    let active_path = root.join(".git/kagiroi/build-broker/active.json");
    fs::write(&active_path, active_bytes).unwrap();
    fs::set_permissions(&active_path, fs::Permissions::from_mode(0o600)).unwrap();
    let recovered = execute();
    let (recovered_path, recovered_child, recovered_adoption) =
        super::broker_terminal_path_from_log_v2(&recovered, root).unwrap();
    assert_eq!(recovered_path, terminal_path);
    assert!(recovered_adoption.is_some());
    assert_eq!(fs::read(&recovered_path).unwrap(), bytes);
    let recovered_binding = super::validate_build_flight_broker_terminal_for_cargo_metadata_v2(
        &bytes,
        &recovered_path,
        root,
        recovered_child.as_deref(),
        contract,
    )
    .unwrap();
    assert_eq!(
        fs::read(&recovered_binding.immutable_payload_path).unwrap(),
        original
    );
    assert!(!recovered_binding.acceptance_eligible && !recovered_binding.release_proof);
    assert!(!active_path.exists());
}

#[test]
fn recovered_prelaunch_failure_grants_no_process_custody_scope() {
    use kagiroi_broker::{hostproc, native_recovery, protected_data as data};
    use std::time::{Duration, Instant};
    // A real guard-only owner stopped at its first visible ActiveV2, before
    // any guard, launch record or owner publication. A missed frontier is
    // discarded, never reinterpreted.
    let stopped = (0..8).find_map(|_| {
        let fixture = checkout();
        let root = fixture.root.clone();
        let mut owner = Command::new(env!("CARGO_BIN_FILE_KAGIROI_BROKER_kagiroi-broker"))
            .args([
                "--scope",
                "reader-prelaunch",
                "--execution-class",
                FREE,
                "--timeout-secs",
                "60",
                "--",
            ])
            .current_dir(&root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &fixture.home)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = owner.id() as i32;
        let birth = hostproc::observe(pid).unwrap();
        let active = root.join(".git/kagiroi/build-broker/active.json");
        let deadline = Instant::now() + Duration::from_secs(30);
        let stopped = loop {
            if fs::read(&active)
                .ok()
                .and_then(|bytes| data::unique_json(&bytes).ok())
                .is_some_and(|value| value["pid"] == pid)
            {
                break hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap();
            }
            if owner.try_wait().unwrap().is_some() {
                break false;
            }
            assert!(Instant::now() < deadline, "reader prelaunch owner");
            std::thread::sleep(Duration::from_micros(200));
        };
        let _ = owner.kill();
        let _ = owner.wait();
        if !stopped {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&active).ok()?).ok()?;
        let owner_root = PathBuf::from(value["owner_evidence_root"].as_str()?);
        let missed = ["terminal.json", "result.json", ".result.write.json"]
            .iter()
            .any(|name| owner_root.join(name).exists())
            || kagiroi_broker::native_launch::path(&owner_root).exists()
            || fs::read_dir(owner_root.join("native-publication-reservations"))
                .ok()?
                .flatten()
                .any(|entry| entry.metadata().is_ok_and(|m| m.len() != 0));
        (!missed).then_some((fixture, owner_root))
    });
    let (fixture, owner) = stopped.expect("every attempt missed the prelaunch frontier");
    let root = &fixture.root;
    let Some((log, code)) = flight(&fixture, "reader-prelaunch", &[]) else {
        return;
    };
    assert_eq!(code, 78, "{}", String::from_utf8_lossy(&log));
    assert!(super::broker_terminal_path_from_log_v2(&log, root).is_err());
    let terminal = json(&owner.join("terminal.json"));
    assert_eq!(
        terminal["verdict"]["blocking_reason"],
        "stale_owner_process_exit"
    );
    let compact = terminal["process_custody"].clone();
    assert_eq!(
        compact["terminal_path"],
        native_recovery::prelaunch::terminal_path(&owner)
            .to_string_lossy()
            .as_ref()
    );
    let record = json(&native_recovery::prelaunch::terminal_path(&owner));
    assert_eq!(record["workload_launched"], false);
    assert!(record["exit_code"].is_null());
    // No session ever existed: the canonical custody reader grants no
    // containment scope for this failure-only record.
    assert!(
        super::validate_process_custody_v1(
            &compact,
            &owner,
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
        .is_err()
    );
}
