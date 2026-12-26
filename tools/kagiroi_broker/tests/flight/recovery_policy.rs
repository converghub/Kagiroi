//! A stopped owner is recovered under the broker policy that the prebound
//! frozen by its own ActiveV2 recorded, bound link by link to the original
//! owner, its TerminalV2 and their digests. The flight that runs now, and any
//! reuse of a result now, stays bound to the checkout's current policy.
use super::history_policy::{commit_policy_byte_change, rewrite};
use super::*;
use kagiroi_broker::{devcycle::history, fsio};

fn flights(root: &Path) -> PathBuf {
    root.join(".git/kagiroi/build-broker/flights")
}

/// The retirement anchor of the owner that wrote `terminal`: its original
/// ActiveV2.
fn anchor(root: &Path, terminal: &Value) -> PathBuf {
    let anchors = root
        .join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap());
    let prefix = format!(
        "{}.{}.",
        terminal["lease_epoch"].as_u64().unwrap(),
        terminal["owner_nonce"].as_str().unwrap()
    );
    let mut paths = fs::read_dir(&anchors)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 1, "{anchors:?} {prefix}");
    paths.pop().unwrap()
}

/// The prebound digest that the owner's ActiveV2 froze at admission.
fn frozen_prebound(active_bytes: &[u8]) -> String {
    let value: Value = serde_json::from_slice(active_bytes).unwrap();
    value["process_custody"]["prebound_digest"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// A completed ordinary owner whose retirement anchor the test can restore
/// as a stale ActiveV2, from the exact bytes of a real completed episode.
struct StoppedOwner {
    owner: PathBuf,
    anchor: PathBuf,
    active_bytes: Vec<u8>,
    originals: Vec<(&'static str, Vec<u8>)>,
}
impl StoppedOwner {
    fn complete(root: &Path, args: &[&str]) -> Self {
        let output = binary(root, args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let owner = owner_dirs(root).pop().unwrap();
        let terminal = json_at(root, owner.join("terminal.json").to_str().unwrap());
        let anchor = anchor(root, &terminal);
        let active_bytes = fs::read(&anchor).unwrap();
        let originals = [
            "result",
            "publication",
            "terminal",
            "native-same-posix-session-diagnostic",
        ]
        .into_iter()
        .map(|stem| (stem, fs::read(owner.join(format!("{stem}.json"))).unwrap()))
        .collect();
        Self {
            owner,
            anchor,
            active_bytes,
            originals,
        }
    }
    /// The owner stopped after its terminal publication, before it retired
    /// its ActiveV2.
    fn restore_active(&self, root: &Path) {
        assert_eq!(fs::read(&self.anchor).unwrap(), self.active_bytes);
        fs::remove_file(&self.anchor).unwrap();
        fsio::atomic_write(&active(root), &self.active_bytes, ".fixture-active-").unwrap();
    }
    fn supervision(&self, name: &str) -> PathBuf {
        self.owner
            .join("native-process-supervision-v1")
            .join(format!("supervision-{name}.json"))
    }
    fn assert_originals(&self) {
        for (stem, bytes) in &self.originals {
            assert_eq!(
                fs::read(self.owner.join(format!("{stem}.json"))).unwrap(),
                *bytes,
                "{stem}"
            );
        }
    }
}

#[test]
fn a_stopped_owner_forwards_its_own_result_under_its_recorded_policy_after_a_policy_change() {
    let fixture = checkout();
    let root = &fixture.root;
    let marker = fixture.scratch.join("executions");
    let script = script(
        &fixture,
        "forward.sh",
        &format!("echo run >> {}\n", marker.display()),
    );
    let args = flight_args(
        "recorded-forward",
        &["--timeout-secs", "60"],
        &["/bin/sh", &script],
    );
    let stopped = StoppedOwner::complete(root, &args);
    // The owner stopped with only result.write durable: forward recovery
    // must publish the rest from its own observed result.
    stopped.restore_active(root);
    for (stem, _) in &stopped.originals {
        let path = stopped.owner.join(format!("{stem}.json"));
        if *stem == "result" {
            fs::rename(path, stopped.owner.join(".result.write.json")).unwrap();
        } else {
            let reservation = stopped
                .owner
                .join("native-publication-reservations")
                .join(format!("{stem}.bin"));
            fs::rename(path, &reservation).unwrap();
            fs::write(&reservation, b"").unwrap();
        }
    }
    commit_policy_byte_change(root);
    let custody = fs::read(stopped.supervision("terminal")).unwrap();
    let digest = fsio::sha256_label(&custody);
    let original: Value = serde_json::from_slice(&stopped.active_bytes).unwrap();
    // The stopped owner's record no longer matches the current policy.
    assert!(
        kagiroi_broker::native_supervision::validate(
            root,
            &stopped.owner,
            &digest,
            original["action_id"].as_str().unwrap(),
            original["lease_epoch"].as_u64().unwrap(),
            original["owner_nonce"].as_str().unwrap(),
        )
        .is_err_and(|error| error == "native supervision policy identity mismatch")
    );

    let output = binary(root, &args).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!active(root).exists());
    stopped.assert_originals();
    assert!(stopped.owner.join("recovery-forward-plan.json").is_file());
    assert_eq!(
        fs::read(&stopped.anchor).unwrap(),
        stopped.active_bytes,
        "the original ActiveV2 is retired at its own anchor"
    );
    // The request itself runs now under the current policy: the commit is a
    // new source generation, so the recovered result is never adopted.
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["role"], "owner");
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(fs::read_to_string(&marker).unwrap(), "run\nrun\n");
    assert_eq!(owner_dirs(root).len(), 2);
}

#[test]
fn recorded_policy_recovery_rejects_substituted_or_tampered_owner_evidence() {
    let fixture = checkout();
    let root = &fixture.root;
    let marker = fixture.scratch.join("executions");
    let command = script(
        &fixture,
        "recorded.sh",
        &format!("echo run >> {}\n", marker.display()),
    );
    let args = flight_args(
        "recorded-negative",
        &["--timeout-secs", "60"],
        &["/bin/sh", &command],
    );
    let stopped = StoppedOwner::complete(root, &args);
    // Recover the stopped owner once at its final frontier under the same
    // policy, so its forward plan holds the exact original bytes before any
    // mutation below; that request adopts the recovered result.
    stopped.restore_active(root);
    let adopted = binary(root, &args).output().unwrap();
    assert_eq!(adopted.status.code(), Some(0), "{adopted:?}");
    assert_eq!(
        json_at(root, evidence(&adopted).last().unwrap())["role"],
        "joiner"
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "run\n");
    // Another owner's complete bundle in the same checkout.
    let other_script = script(&fixture, "other.sh", "exit 0\n");
    let other_args = flight_args(
        "recorded-other",
        &["--timeout-secs", "60"],
        &["/bin/sh", &other_script],
    );
    let output = binary(root, &other_args).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let other = owner_dirs(root)
        .into_iter()
        .find(|path| *path != stopped.owner)
        .unwrap();
    stopped.restore_active(root);
    commit_policy_byte_change(root);

    let terminal_path = stopped.owner.join("terminal.json");
    let result_path = stopped.owner.join("result.json");
    let custody_path = stopped.supervision("terminal");
    let prebound_path = stopped.supervision("prebound");
    let other_custody = other.join("native-process-supervision-v1/supervision-terminal.json");
    let other_prebound = other.join("native-process-supervision-v1/supervision-prebound.json");
    let original = |path: &Path| fs::read(path).unwrap();
    let saved = [
        (terminal_path.clone(), original(&terminal_path)),
        (result_path.clone(), original(&result_path)),
        (custody_path.clone(), original(&custody_path)),
        (prebound_path.clone(), original(&prebound_path)),
    ];
    let restore = || {
        for (path, bytes) in &saved {
            fs::write(path, bytes).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        }
    };
    let cases: Vec<(&str, Box<dyn Fn()>)> = vec![
        (
            "tampered supervision terminal",
            Box::new(|| {
                rewrite(&custody_path, |value| {
                    value["members_terminated"] =
                        json!(value["members_terminated"].as_u64().unwrap() + 1);
                });
            }),
        ),
        (
            "replaced prebound",
            Box::new(|| {
                let replacement = rewrite(&prebound_path, |value| {
                    value["created_at"] = json!("1970-01-01T00:00:00Z");
                });
                // Rebinding the supervision terminal to the replacement
                // still differs from the prebound the ActiveV2 froze.
                rewrite(&custody_path, |value| {
                    value["prebound_digest"] = json!(fsio::sha256_label(&replacement));
                });
            }),
        ),
        (
            "TerminalV2 custody digest mismatch",
            Box::new(|| {
                rewrite(&terminal_path, |value| {
                    value["process_custody"]["terminal_digest"] =
                        json!(format!("sha256:{}", "0".repeat(64)));
                });
            }),
        ),
        (
            "substituted result",
            Box::new(|| {
                rewrite(&result_path, |value| {
                    value["execution"]["wrapper_exit_code"] = json!(99);
                });
            }),
        ),
        (
            "another owner's supervision bundle",
            Box::new(|| {
                fs::copy(&other_custody, &custody_path).unwrap();
                fs::copy(&other_prebound, &prebound_path).unwrap();
            }),
        ),
    ];
    for (case, mutate) in &cases {
        mutate();
        let output = binary(root, &args).output().unwrap();
        assert_eq!(output.status.code(), Some(73), "{case}: {output:?}");
        let terminal = json_at(root, evidence(&output).last().unwrap());
        assert_eq!(terminal["verdict"]["blocked"], true, "{case}");
        assert_eq!(
            fs::read(active(root)).unwrap(),
            stopped.active_bytes,
            "{case}: the original ActiveV2 stays held"
        );
        assert!(!stopped.anchor.exists(), "{case}");
        restore();
    }
    // The exact original evidence still recovers under its recorded policy.
    let output = binary(root, &args).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!active(root).exists());
    stopped.assert_originals();
    assert_eq!(fs::read_to_string(&marker).unwrap(), "run\nrun\n");
}

#[test]
fn a_stopped_development_owner_finishes_its_terminal_under_its_recorded_policy() {
    use std::os::unix::process::ExitStatusExt;
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (mut processes, _, owner_path) =
        stop_snapshot_owner(root, &fixture.scratch, "development-history-plan.json");
    let original_terminal = fs::read(owner_path.join("terminal.json")).unwrap();
    let terminal_value: Value = serde_json::from_slice(&original_terminal).unwrap();
    let original_bundle = devcycle_bundle(root, &terminal_value);
    let mut owner = processes.owner.take().unwrap();
    owner.kill().unwrap();
    assert_eq!(owner.wait().unwrap().signal(), Some(libc::SIGKILL));
    commit_policy_byte_change(root);
    let (resumed, terminal) = run_devcycle(root, false);
    assert_eq!(
        resumed.status.code(),
        Some(0),
        "{resumed:?}\n{terminal}; fixture={}",
        fixture.scratch.display()
    );
    // Recovery finished the stopped owner's own terminal and history; the
    // request then ran as a new owner under the current policy.
    assert_eq!(terminal["role"], "owner");
    assert_ne!(
        terminal["owner_artifacts"]["result_path"],
        terminal_value["owner_artifacts"]["result_path"]
    );
    assert_eq!(
        fs::read(owner_path.join("terminal.json")).unwrap(),
        original_terminal
    );
    assert_eq!(
        json_at(&owner_path, "snapshot-forward-terminal.json")["state"],
        "original_terminal_finished"
    );
    assert_eq!(
        json_at(&owner_path, "development-history-terminal.json")["acceptance_eligible"],
        false
    );
    // The fixture records its execution count: the stopped owner's run and
    // the new owner's run; recovery replayed nothing.
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"2\n"
    );
    assert!(original_bundle.unchanged());
    assert!(!active(root).exists());
}

#[test]
fn a_stopped_development_owner_bundle_binds_its_frozen_prebound_terminal_and_owner() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let bundle = devcycle_bundle(root, &terminal);
    let frozen = frozen_prebound(&fs::read(anchor(root, &terminal)).unwrap());
    commit_policy_byte_change(root);
    let (next, next_terminal) = run_devcycle(root, false);
    assert_eq!(next.status.code(), Some(0), "{next:?}\n{next_terminal}");
    let other = devcycle_bundle(root, &next_terminal);
    let other_frozen = frozen_prebound(&fs::read(anchor(root, &next_terminal)).unwrap());
    assert_ne!(frozen, other_frozen);
    let stopped = |path: &Path, digest: &str, prebound: &str| {
        history::validate_stopped_owner_bundle(root, &flights(root), path, digest, prebound)
            .err()
            .map(|error| error.to_string())
    };
    let path = bundle.terminal.path.clone();
    let digest = bundle.terminal.digest.clone();
    // The current rule rejects the stopped owner after the policy change;
    // its own recorded rule accepts it.
    assert_eq!(
        history::validate_bundle(root, &flights(root), &path)
            .err()
            .map(|error| error.to_string())
            .as_deref(),
        Some("native supervision policy identity mismatch")
    );
    assert_eq!(stopped(&path, &digest, &frozen), None);
    // Another owner's frozen prebound or TerminalV2 digest is not this
    // owner's binding.
    assert_eq!(
        stopped(&path, &digest, &other_frozen).as_deref(),
        Some("historical native prebound identity mismatch")
    );
    assert_eq!(
        stopped(&path, &other.terminal.digest, &frozen).as_deref(),
        Some("development_history_recorded_terminal_digest_mismatch")
    );
    assert_eq!(
        stopped(&other.terminal.path, &other.terminal.digest, &frozen).as_deref(),
        Some("historical native prebound identity mismatch")
    );
    let owner = path.parent().unwrap();
    let result_path = owner.join("result.json");
    let original_result = fs::read(&result_path).unwrap();
    // A substituted result no longer matches the TerminalV2 that binds it.
    rewrite(&result_path, |value| {
        value["execution"]["wrapper_exit_code"] = json!(99);
    });
    assert_eq!(
        stopped(&path, &digest, &frozen).as_deref(),
        Some("development_history_terminal_contract_invalid")
    );
    fs::write(&result_path, &original_result).unwrap();
    assert_eq!(stopped(&path, &digest, &frozen), None);
    // The bundle read before the rewrite still reports the replaced file.
    assert!(!bundle.unchanged());
}
