//! A previous cycle's pointer and history samples are past records: the next
//! cycle checks them under the prebound they recorded, while the flight being
//! closed stays bound to the checkout's current broker policy.
use super::*;
use kagiroi_broker::{devcycle::history, fsio, protected_data as data};

fn flights(root: &Path) -> PathBuf {
    root.join(".git/kagiroi/build-broker/flights")
}

/// Changes the policy bytes (and so its digest) while keeping every value.
pub(super) fn commit_policy_byte_change(root: &Path) {
    let policy = root.join("xtask/support/broker-policy.v1.json");
    let mut bytes = fs::read(&policy).unwrap();
    bytes.push(b'\n');
    fs::write(&policy, bytes).unwrap();
    git(root, &["commit", "-q", "-am", "broker policy byte change"]);
}

pub(super) fn rewrite(path: &Path, edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let original = fs::read(path).unwrap();
    let mut value = data::unique_json(&original).unwrap();
    edit(&mut value);
    let bytes = data::encode(&value);
    assert_ne!(bytes, original);
    fs::write(path, &bytes).unwrap();
    bytes
}

#[test]
fn development_history_binds_a_previous_pointer_under_its_recorded_policy() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let first = devcycle_bundle(root, &terminal);
    commit_policy_byte_change(root);
    // The earlier flight no longer matches the current policy, so it is never
    // accepted as a flight being closed now; as a record it still is.
    let current = history::validate_bundle(root, &flights(root), &first.terminal.path);
    assert!(
        matches!(current, Err(ref e) if e.to_string() == "native supervision policy identity mismatch")
    );
    history::validate_recorded_bundle(
        root,
        &flights(root),
        &first.terminal.path,
        &first.terminal.digest,
    )
    .unwrap();
    let (next, next_terminal) = run_devcycle(root, false);
    assert_eq!(next.status.code(), Some(0), "{next:?}\n{next_terminal}");
    assert_eq!(next_terminal["role"], "owner");
    let second = devcycle_bundle(root, &next_terminal);
    assert_ne!(second.terminal.digest, first.terminal.digest);
    let pointer = json_at(root, "out/current/broker-process-exit-current.json");
    assert_eq!(
        pointer["final_broker_terminal"]["digest"],
        second.terminal.digest
    );
    assert_eq!(pointer["acceptance_eligible"], false);
    // The earlier history sample is collected under the same rule.
    assert_eq!(second.closeout.observation["bound_history_sample_count"], 1);
    assert!(first.unchanged());
    assert!(!root.join(".git/kagiroi/build-broker/active.json").exists());
}

#[test]
fn development_history_rejects_a_recorded_chain_with_a_rebound_link() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let bundle = devcycle_bundle(root, &terminal);
    let recorded = |digest: &str| {
        history::validate_recorded_bundle(root, &flights(root), &bundle.terminal.path, digest)
            .err()
            .map(|error| error.to_string())
    };
    assert_eq!(recorded(&bundle.terminal.digest), None);
    let owner = bundle.terminal.path.parent().unwrap();
    let custody = owner.join("native-process-supervision-v1/supervision-terminal.json");
    let prebound = owner.join("native-process-supervision-v1/supervision-prebound.json");
    let original_terminal = fs::read(&bundle.terminal.path).unwrap();
    let original_custody = fs::read(&custody).unwrap();
    let original_prebound = fs::read(&prebound).unwrap();

    // A tampered supervision terminal no longer matches the custody digest
    // that the pointer-bound TerminalV2 records.
    rewrite(&custody, |value| {
        value["members_terminated"] = json!(value["members_terminated"].as_u64().unwrap() + 1);
    });
    assert_eq!(
        recorded(&bundle.terminal.digest).as_deref(),
        Some("development_history_recorded_custody_digest_mismatch")
    );
    fs::write(&custody, &original_custody).unwrap();

    // A replaced prebound no longer matches the supervision terminal.
    rewrite(&prebound, |value| {
        value["created_at"] = json!("1970-01-01T00:00:00Z");
    });
    assert_eq!(
        recorded(&bundle.terminal.digest).as_deref(),
        Some("native supervision prebound digest mismatch")
    );
    // Rebinding the supervision terminal to the replacement moves the break
    // to the TerminalV2 custody digest.
    let replacement = fs::read(&prebound).unwrap();
    rewrite(&custody, |value| {
        value["prebound_digest"] = json!(fsio::sha256_label(&replacement));
    });
    assert_eq!(
        recorded(&bundle.terminal.digest).as_deref(),
        Some("development_history_recorded_custody_digest_mismatch")
    );
    fs::write(&custody, &original_custody).unwrap();
    fs::write(&prebound, &original_prebound).unwrap();

    // A TerminalV2 whose custody digest is rebound: the pointer digest of the
    // original bytes stops at the first link, and a pointer rebound to the
    // new bytes stops at the custody link.
    let rebound = rewrite(&bundle.terminal.path, |value| {
        value["process_custody"]["terminal_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    });
    assert_eq!(
        recorded(&bundle.terminal.digest).as_deref(),
        Some("development_history_recorded_terminal_digest_mismatch")
    );
    assert_eq!(
        recorded(&fsio::sha256_label(&rebound)).as_deref(),
        Some("development_history_recorded_custody_digest_mismatch")
    );
    fs::write(&bundle.terminal.path, &original_terminal).unwrap();

    // The restored bytes validate again, while the bundle read before the
    // rewrites still reports that its files were replaced in between.
    assert_eq!(recorded(&bundle.terminal.digest), None);
    assert!(!bundle.unchanged());
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    fs::set_permissions(to, fs::metadata(from).unwrap().permissions()).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// The device number of a signed snapshot root is the one value a host
/// restart may change. A previous root replaced by another directory at the
/// same path (another inode and birth time) is still rejected, by the live
/// owner and by stale-owner recovery alike, and each rejection records which
/// bundle and which signed fields differed. The stopped owner that the
/// rejection left behind is finished by recovery, without a replay, once its
/// previous pointer verifies again.
#[test]
fn a_replaced_previous_root_is_rejected_by_field_and_recovery_finishes_once_it_verifies() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (output, terminal) = run_devcycle(root, false);
    assert_eq!(output.status.code(), Some(0), "{output:?}\n{terminal}");
    let first = devcycle_bundle(root, &terminal);
    let snapshot = first.manifest.path.parent().unwrap().to_path_buf();
    let launch: Value = serde_json::from_slice(
        &fs::read(kagiroi_broker::native_launch::path(
            first.terminal.path.parent().unwrap(),
        ))
        .unwrap(),
    )
    .unwrap();
    let signed = launch["execution_resources"]["development_snapshot"].clone();
    // The same bytes in another directory tree: the pointer's manifest still
    // reads, so the request is admitted and the live owner runs.
    let retained = root.join("out/retained-previous-snapshot");
    fs::rename(&snapshot, &retained).unwrap();
    copy_tree(&retained, &snapshot);
    assert_eq!(
        fs::read(&first.manifest.path).unwrap(),
        first.manifest.bytes
    );
    let replacement = fs::metadata(&snapshot).unwrap();
    let changed = || {
        let output = devcycle_command(root, false)
            .arg("--changed")
            .output()
            .unwrap();
        let values = evidence(&output)
            .iter()
            .map(|path| json_at(root, path))
            .collect::<Vec<_>>();
        (output, values)
    };
    let fields = |rejection: &Value| -> Vec<String> {
        rejection["binding_rejection"]["identity"]["differences"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["field"].as_str().unwrap().to_owned())
            .collect()
    };
    let workspace_rule =
        json!({"kind":"workspace_device","device":fs::metadata(root).unwrap().dev()});

    // The live owner closes its own bundle, then rejects the previous pointer.
    let (second, values) = changed();
    assert_eq!(second.status.code(), Some(73), "{second:?}\n{values:?}");
    let rejection = values
        .iter()
        .find(|v| v["schema"] == "kagiroi.build_broker.development_cycle_rejection.v2")
        .unwrap_or_else(|| panic!("{second:?}\n{values:?}"));
    assert_eq!(rejection["phase"], "history-binding");
    assert_eq!(rejection["detail"], "snapshot_tree_signed_root_changed");
    assert_eq!(rejection["recovery_required"], true);
    let binding = &rejection["binding_rejection"];
    assert_eq!(binding["bundle"], "previous_pointer", "{rejection}");
    assert_eq!(binding["reason"], "snapshot_tree_signed_root_changed");
    assert_eq!(binding["identity"]["subject"], json!(snapshot));
    assert_eq!(binding["identity"]["device_rule"], workspace_rule);
    assert_eq!(
        fields(rejection),
        ["inode", "created_unix_ns"],
        "{rejection}"
    );
    let differences = &binding["identity"]["differences"];
    assert_eq!(differences[0]["signed"], signed["identity"]["inode"]);
    assert_eq!(differences[0]["observed"], replacement.ino());
    assert_eq!(differences[1]["signed"], signed["created_unix_ns"]);
    let active = json_at(root, ".git/kagiroi/build-broker/active.json");
    let stopped_terminal = fs::read(active["terminal_path"].as_str().unwrap()).unwrap();

    // Recovery finishes the stopped owner's terminal through the same
    // previous-pointer check, so it stops there too and keeps the Active.
    let (third, values) = changed();
    assert_eq!(third.status.code(), Some(73), "{third:?}\n{values:?}");
    let recovery = values
        .iter()
        .find(|v| v["schema"] == "kagiroi.build_broker.native_recovery_rejection.v3")
        .unwrap_or_else(|| panic!("{third:?}\n{values:?}"));
    assert_eq!(recovery["detail"], "snapshot_tree_signed_root_changed");
    assert_eq!(recovery["binding_rejection"]["bundle"], "previous_pointer");
    assert_eq!(
        recovery["binding_rejection"]["identity"]["device_rule"],
        workspace_rule
    );
    assert_eq!(fields(recovery), ["inode", "created_unix_ns"], "{recovery}");
    assert_eq!(recovery["active_present"], true);
    assert_eq!(recovery["workload_replayed"], false);

    // The original previous root verifies again: recovery finishes the
    // stopped owner and the pointer moves to its exact terminal.
    fs::remove_dir_all(&snapshot).unwrap();
    fs::rename(&retained, &snapshot).unwrap();
    let (fourth, values) = changed();
    assert_eq!(fourth.status.code(), Some(0), "{fourth:?}\n{values:?}");
    assert!(!root.join(".git/kagiroi/build-broker/active.json").exists());
    let pointer = json_at(root, "out/current/broker-process-exit-current.json");
    assert_eq!(
        pointer["final_broker_terminal"]["digest"],
        fsio::sha256_label(&stopped_terminal)
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"2\n"
    );
}
