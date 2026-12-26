use super::super::{
    qemu_profile::{self, tests::SELECTED},
    qemu_runtime,
};
use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

pub(crate) fn receipt(selected: Selection, prejoin: &Value, action: &str) -> Value {
    let mut value = qemu_runtime::tests::receipt(selected, prejoin, action);
    value["qemu_child_spawned"] = json!(true);
    value["process_id"] = json!(4242);
    value["process_start_identity"] = json!("synthetic-fixed-qemu-birth");
    value["capture"] = Value::Null;
    value["capture_error"] = json!("opaque synthetic capture failure; never parsed");
    value["qemu_executable_final_fence_error"] = Value::Null;
    value
}
pub(crate) fn write(path: &Path, value: &Value) {
    fs::write(path, data::encode(value)).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
fn fixture(selected: Selection) -> (tempfile::TempDir, Value, String, Value) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap().join("runtime");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let mut pre = qemu_profile::tests::fixture(selected);
    pre["evidence_root"] = json!(root);
    pre.as_object_mut().unwrap().remove("projection_digest");
    pre["projection_digest"] = json!(selected.digest(&pre, false));
    let action = format!("sha256:{}", "b".repeat(64));
    let value = receipt(selected, &pre, &action);
    write(&root.join("guest-terminal.json"), &value);
    (temp, pre, action, value)
}
fn open(selected: Selection, pre: &Value, action: &str) -> io::Result<Stopped> {
    Stopped::open(
        selected,
        pre,
        &"a".repeat(64),
        action,
        &mut Reader::default(),
        hostproc::monotonic_ms() + 10000,
    )
}

#[test]
fn a_stopped_guest_requires_cleanup_without_turning_capture_failure_into_success() {
    let selected = SELECTED;
    let (_temp, pre, action, value) = fixture(selected);
    let stopped = open(selected, &pre, &action).unwrap();
    assert_eq!(stopped.value()["capture_success_proven"], false);
    assert_eq!(stopped.value()["capture_error_present"], true);
    assert!(
        qemu_runtime::Runtime::open(
            selected,
            &pre,
            &"a".repeat(64),
            &action,
            &mut Reader::default(),
            hostproc::monotonic_ms() + 10000
        )
        .is_err()
    );
    for flag in ["acceptance_eligible", "release_proof", "direct_merge"] {
        assert_eq!(stopped.value()[flag], false);
    }
    let path = Path::new(pre["evidence_root"].as_str().unwrap()).join("guest-terminal.json");
    for key in [
        "schema",
        "contract",
        "source_generation",
        "action_id",
        "manifest_sha256",
        "process_id",
        "process_start_identity",
        "qemu_child_spawned",
        "actual_guest_started",
        "capture",
        "capture_error",
        "termination_error",
        "ram_cleanup_error",
        "qemu_executable_final_fence_error",
        "qemu_executable_final_fence",
        "child_terminal_observed",
        "child_custody_finished",
        "serial_reader_joined",
        "ram_cleanup",
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
        "gtk_actual_surface_proven",
        "gpu_acceleration_proven",
    ] {
        let mut bad = value.clone();
        bad.as_object_mut().unwrap().remove(key);
        write(&path, &bad);
        assert!(open(selected, &pre, &action).is_err(), "{key}");
    }
    for key in [
        "reader_worker_joined",
        "qemu_terminal_observed",
        "retained_ram_unlinked",
    ] {
        let mut bad = value.clone();
        bad["ram_cleanup"][key] = json!(false);
        write(&path, &bad);
        assert!(open(selected, &pre, &action).is_err());
    }
    for (key, replacement) in [
        ("action_id", json!(format!("sha256:{}", "c".repeat(64)))),
        ("qemu_child_spawned", json!(false)),
        ("child_terminal_observed", json!(false)),
        ("termination_error", json!("unknown")),
        ("capture_error", json!([])),
        ("acceptance_eligible", json!(true)),
    ] {
        let mut bad = value.clone();
        bad[key] = replacement;
        write(&path, &bad);
        assert!(open(selected, &pre, &action).is_err());
    }
}

#[test]
fn a_stopped_record_pins_original_bytes_parent_and_deadline_without_rebaselining() {
    let selected = SELECTED;
    let (_temp, pre, action, value) = fixture(selected);
    let path = Path::new(pre["evidence_root"].as_str().unwrap()).join("guest-terminal.json");
    let held = open(selected, &pre, &action).unwrap();
    let before = fs::metadata(&path).unwrap();
    crate::test_files::next_file_time();
    write(&path, &value);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    assert!(held.check(hostproc::monotonic_ms() + 10000).is_err());
    assert!(held.check(u64::MAX).is_err());
    let fresh = open(selected, &pre, &action).unwrap();
    assert!(
        fresh
            .check(hostproc::monotonic_ms().saturating_sub(1))
            .is_err()
    );
    assert!(fresh.check(u64::MAX).is_err());
    let deadline = hostproc::monotonic_ms() + 30;
    let expiring = Stopped::open(
        selected,
        &pre,
        &"a".repeat(64),
        &action,
        &mut Reader::default(),
        deadline,
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(35));
    assert!(expiring.check(u64::MAX).is_err());
    let fresh_parent = open(selected, &pre, &action).unwrap();
    let parent = path.parent().unwrap();
    let retired = parent.with_extension("old");
    fs::rename(parent, &retired).unwrap();
    fs::create_dir(parent).unwrap();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).unwrap();
    write(&path, &value);
    assert!(fresh_parent.check(u64::MAX).is_err());
    let fresh = open(selected, &pre, &action).unwrap();
    let moved = path.with_extension("old");
    fs::rename(&path, &moved).unwrap();
    write(&path, &value);
    assert!(fresh.check(u64::MAX).is_err());
}

#[test]
fn duplicate_keys_and_a_missing_receipt_cannot_be_interpreted_as_a_stopped_guest() {
    let selected = SELECTED;
    let (_temp, pre, action, _) = fixture(selected);
    let path = Path::new(pre["evidence_root"].as_str().unwrap()).join("guest-terminal.json");
    fs::write(
        &path,
        b"{\"child_terminal_observed\":true,\"child_terminal_observed\":false}",
    )
    .unwrap();
    assert!(open(selected, &pre, &action).is_err());
    fs::remove_file(&path).unwrap();
    assert!(open(selected, &pre, &action).is_err());
}
