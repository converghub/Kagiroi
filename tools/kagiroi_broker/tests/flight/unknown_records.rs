//! Records at the broker's own paths that this broker did not write in this
//! form: another version's, a damaged one, or one written by hand. Each stops
//! the request under the scheduler lock, before any lease, owner directory or
//! child, and stays byte for byte as it was found.
use super::*;
use kagiroi_broker::{fsio, hostproc};
use serde_json::json;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

const ACTION: &str = "c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00c0ffee00";
const NONCE: &str = "0dd5eed00dd5eed00dd5eed00dd5eed00dd5eed00dd5eed00dd5eed00dd5eed0";

fn private_file(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn canonical(value: &Value) -> Vec<u8> {
    format!("{}\n", fsio::canonical_json(value)).into_bytes()
}

fn identity(path: &Path) -> (u64, u64, Vec<u8>) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.dev(), metadata.ino(), fs::read(path).unwrap())
}

fn lease_epoch(root: &Path) -> u64 {
    fs::read_to_string(root.join(".git/kagiroi/build-broker/lease-epoch"))
        .map(|text| text.trim().parse().unwrap())
        .unwrap_or(0)
}

fn retirements(root: &Path) -> PathBuf {
    root.join(".git/kagiroi/build-broker/active-retirements-v2")
}

/// The ActiveV2 a completed `/bin/echo` owner retired, as if a live process
/// (this test) held it under a fresh action, with `custody` naming its
/// process-custody record relative to its owner directory. `None` when the
/// governance runtime of this host is unavailable.
fn held_by_this_process(root: &Path, custody: Option<(&str, &str)>) -> Option<Value> {
    let output = binary(
        root,
        &flight_args(
            "template",
            &["--timeout-secs", "60"],
            &["/bin/echo", "template"],
        ),
    )
    .output()
    .unwrap();
    if runtime_unavailable(&output) {
        return None;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let action = json_at(root, evidence(&output).last().unwrap())["action_id"].clone();
    let anchor = fs::read_dir(retirements(root).join(action.as_str().unwrap()))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .next()
        .expect("the anchor of the completed owner");
    let template: Value = serde_json::from_slice(&fs::read(anchor).unwrap()).unwrap();
    let text = serde_json::to_string(&template)
        .unwrap()
        .replace(action.as_str().unwrap(), ACTION)
        .replace(template["owner_nonce"].as_str().unwrap(), NONCE);
    let mut value: Value = serde_json::from_str(&text).unwrap();
    let pid = std::process::id() as i32;
    value["pid"] = json!(pid);
    value["pid_identity"] = json!(hostproc::pid_identity(pid).unwrap());
    if let Some((prebound, terminal)) = custody {
        let owner = PathBuf::from(value["owner_evidence_root"].as_str().unwrap());
        value["process_custody"] = json!({
            "required": true,
            "prebound_path": owner.join(prebound),
            "terminal_path": owner.join(terminal),
        });
    }
    Some(value)
}

/// Runs a request whose child would leave a marker and requires that it stops
/// with `reason` before it takes a lease or creates an owner.
fn stops_without_effect(fixture: &Checkout, scope: &'static str, reason: &str) {
    let root = &fixture.root;
    let marker = fixture.scratch.join(format!("{scope}.ran"));
    let (epoch, owners) = (lease_epoch(root), owner_dirs(root));
    let output = binary(
        root,
        &flight_args(
            scope,
            &["--broker-wait-secs", "2", "--timeout-secs", "60"],
            &["/usr/bin/touch", marker.to_str().unwrap()],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(73), "{output:?}");
    let terminal = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(terminal["verdict"]["blocking_reason"], reason, "{terminal}");
    assert!(!marker.exists());
    assert_eq!((lease_epoch(root), owner_dirs(root)), (epoch, owners));
}

#[test]
fn an_active_record_of_an_unknown_form_stops_every_request_and_is_kept() {
    let fixture = checkout();
    let root = &fixture.root;
    let old_custody = (
        "process-custody-v1/process-custodian-prebound.json",
        "process-custody-v1/process-custodian-terminal.json",
    );
    let Some(unknown_custody) = held_by_this_process(root, Some(old_custody)) else {
        return;
    };
    let mut unknown_field = held_by_this_process(root, None).unwrap();
    unknown_field["notice"] = json!("added by another version");
    let other_schema = json!({"schema": "kagiroi.build_broker.other.v1", "notice": "held"});
    for (case, bytes) in [
        ("custody of an unknown kind", canonical(&unknown_custody)),
        ("an unknown field", canonical(&unknown_field)),
        ("another schema", canonical(&other_schema)),
        (
            "a truncated record",
            canonical(&unknown_custody)[..200].to_vec(),
        ),
        ("an empty file", Vec::new()),
    ] {
        private_file(&active(root), &bytes);
        let held = identity(&active(root));
        for scope in ["first", "again"] {
            stops_without_effect(&fixture, scope, "active_v2_invalid");
            assert_eq!(identity(&active(root)), held, "{case}");
        }
        fs::remove_file(active(root)).unwrap();
    }
}

#[test]
fn a_pending_retirement_with_unknown_custody_is_not_finished() {
    let fixture = checkout();
    let root = &fixture.root;
    let Some(value) = held_by_this_process(
        root,
        Some((
            "process-custody-v1/process-custodian-prebound.json",
            "process-custody-v1/process-custodian-terminal.json",
        )),
    ) else {
        return;
    };
    // The frontier `retire_active` leaves when it stops half way: the anchor
    // and the pending journal that names it.
    let anchor_bytes = canonical(&value);
    let digest = fsio::sha256_label(&anchor_bytes);
    let epoch = value["lease_epoch"].as_u64().unwrap();
    let directory = retirements(root).join(ACTION);
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let anchor = directory.join(format!(
        "{epoch}.{NONCE}.{}.json",
        digest.trim_start_matches("sha256:")
    ));
    private_file(&anchor, &anchor_bytes);
    let pending = retirements(root).join("active-retirement.pending.json");
    private_file(
        &pending,
        &kagiroi_broker::evidence::retirement_pending(
            epoch,
            NONCE,
            value["pid"].as_i64().unwrap(),
            value["pid_identity"].as_str().unwrap(),
            ACTION,
            &digest,
            anchor.to_str().unwrap(),
        ),
    );
    let held = (identity(&pending), identity(&anchor));
    for scope in ["first", "again"] {
        stops_without_effect(
            &fixture,
            scope,
            "active_retirement_pending_descriptor_invalid",
        );
        assert_eq!((identity(&pending), identity(&anchor)), held);
    }
}

/// A cycle that would only fail at its end, because it cannot read the
/// pointer of the cycle before, stops before its workload. Moving the file
/// away, as the message says, starts a new history.
#[test]
fn a_cycle_stops_before_its_workload_at_a_pointer_it_cannot_read() {
    let fixture = devcycle_checkout("normal");
    let root = &fixture.root;
    let (first, terminal) = run_devcycle(root, false);
    assert_eq!(first.status.code(), Some(0), "{first:?}\n{terminal}");
    let pointer = root.join("out/current/broker-process-exit-current.json");
    let good = fs::read(&pointer).unwrap();
    let mut value: Value = serde_json::from_slice(&good).unwrap();
    // The pointer binds an owner whose custody record this broker never
    // wrote; every reference and digest is intact.
    let owner = root
        .join("out/run/build-broker/owner-artifacts-v2")
        .join(ACTION)
        .join(format!("1.{NONCE}"));
    let other_owner = canonical(&json!({
        "schema": "kagiroi.build_flight_broker.terminal.v2", "role": "owner", "complete": true,
        "process_custody": {"required": true,
            "terminal_path": owner.join("process-custody-v1/process-custodian-terminal.json"),
            "terminal_digest": format!("sha256:{}", "c".repeat(64))},
    }));
    private_file(&owner.join("terminal.json"), &other_owner);
    value["final_broker_terminal"] = json!({
        "path": owner.join("terminal.json").strip_prefix(root).unwrap(),
        "digest": fsio::sha256_label(&other_owner),
    });
    // A changed source makes the next request a new action.
    fs::write(root.join("devcycle-note.txt"), "changed\n").unwrap();
    commit_inputs(root, "a later change");
    let executions = || fs::read(root.join("out/devcycle-executions.txt")).unwrap();
    for bytes in [canonical(&value), good[..good.len() / 2].to_vec()] {
        fs::write(&pointer, &bytes).unwrap();
        let held = identity(&pointer);
        let executed = executions();
        let (epoch, owners) = (lease_epoch(root), owner_dirs(root));
        let (stopped, terminal) = run_devcycle(root, false);
        assert_eq!(stopped.status.code(), Some(73), "{stopped:?}");
        assert_eq!(
            terminal["verdict"]["blocking_reason"],
            "development_history_pointer_invalid"
        );
        let record = json_at(root, terminal["diagnostics"][0]["path"].as_str().unwrap());
        assert_eq!(record["detail"]["path"], json!(pointer));
        assert_eq!(executions(), executed);
        assert_eq!((lease_epoch(root), owner_dirs(root)), (epoch, owners));
        assert_eq!(identity(&pointer), held);
    }
    fs::rename(&pointer, fixture.scratch.join("old-pointer.json")).unwrap();
    let executed = executions();
    let (next, terminal) = run_devcycle(root, false);
    assert_eq!(next.status.code(), Some(0), "{next:?}\n{terminal}");
    assert_ne!(executions(), executed);
    assert!(pointer.exists());
    // A plan publishes no history, so it runs whatever the pointer holds.
    fs::write(&pointer, b"{\"partial\":").unwrap();
    let held = identity(&pointer);
    let (plan, terminal) = run_devcycle(root, true);
    assert_eq!(plan.status.code(), Some(0), "{plan:?}\n{terminal}");
    assert_eq!(identity(&pointer), held);
}
