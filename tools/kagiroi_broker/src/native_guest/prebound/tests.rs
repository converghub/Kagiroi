use super::super::workload::{Containerization, Qemu};
use super::*;
use crate::scheduler::Custody;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
};

fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}
fn verification_key(seed: u8) -> String {
    use kagiroi_pqc::Keypair;
    hex::encode(
        kagiroi_pqc::SigningKey::from_seed((&[seed; 32]).into())
            .verifying_key()
            .encode(),
    )
}
fn private_directory(path: &Path) {
    fs::DirBuilder::new().mode(0o700).create(path).unwrap();
}
fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

/// The Active value is a constructed original-owner anchor. Admission through
/// the real scheduler remains blocked until guest lifecycle wiring is done.
pub(super) fn fixture() -> (tempfile::TempDir, Active, Value) {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let owner = root.join("owner");
    private_directory(&owner);
    private_directory(&directory(&owner));
    let value = json!({
        "schema":"kagiroi.build_broker.native_guest_prebound.v1", "contract":CONTRACT,
        "implementation":"kagiroi-broker", "role":"diagnostic_fallback",
        "execution_class":"qemu-guest-contained",
        "workload":Workload::QemuHvf(Qemu::DawnVirglShared),
        "action_id":"a".repeat(64), "lease_epoch":1, "owner_nonce":"b".repeat(64),
        "owner_pid":42, "owner_start_token":label('c'),
        "source_generation":"d".repeat(64), "invocation_digest":"e".repeat(64),
        "semantic_env_digest":label('f'), "policy_sha256":label('1'),
        "projection_digest":label('2'), "launch_contract":MAIN_LAUNCH_CONTRACT,
        "launch_record_path":launch_path(&owner),
        "launch_timeout_ms":supervise::LAUNCH_TIMEOUT_MS,
        "launch_verification_key":verification_key(1), "terminal_path":terminal_path(&owner),
        "created_at":"2026-10-29T00:00:00Z", "acceptance_eligible":false,
        "release_proof":false,"direct_merge":false
    });
    let payload = data::encode(&value);
    write(&path(&owner), &payload);
    let active_value = json!({
        "process_custody": {"required":true,"prebound_path":path(&owner),
            "terminal_path":terminal_path(&owner),"prebound_digest":fsio::sha256_label(&payload)},
        "result_seed":{"action_identity":{
            "invocation_digest":"e".repeat(64),"semantic_env_digest":label('f')}}
    });
    let active_payload = data::encode(&active_value);
    let active = Active {
        value: active_value,
        digest: fsio::sha256_label(&active_payload),
        payload: active_payload,
        nlink: 1,
        pid: 42,
        epoch: 1,
        action: "a".repeat(64),
        generation: "d".repeat(64),
        nonce: "b".repeat(64),
        identity: "c".repeat(64),
        execution_class: "qemu-guest-contained".into(),
        custody: Custody::NativeGuest,
        terminal_path: owner.join("terminal.json"),
        terminal_stage_path: owner.join(".terminal.stage.json"),
        terminal_write_stage_path: owner.join(".terminal.write.json"),
        result_path: owner.join("result.json"),
        publication_path: owner.join("publication.json"),
        owner_evidence_root: owner,
    };
    (temporary, active, value)
}

#[test]
fn the_original_active_binds_the_frozen_record_before_a_launch_exists() {
    let (_temporary, active, _) = fixture();
    let frozen = Frozen::read(&active).unwrap();
    assert!(!launch_path(&active.owner_evidence_root).exists());
    assert_eq!(frozen.workload(), Workload::QemuHvf(Qemu::DawnVirglShared));
    assert!(frozen.unchanged());
    let mut changed = active.clone();
    changed.custody = Custody::Native;
    assert!(Frozen::read(&changed).is_err());
}

#[test]
fn a_changed_class_path_key_or_unknown_field_is_rejected() {
    let (_temporary, active, value) = fixture();
    let owner = &active.owner_evidence_root;
    for (field, replacement) in [
        (
            "workload",
            json!(Workload::Containerization(
                Containerization::BoundaryPolicyCapture
            )),
        ),
        (
            "workload",
            json!({"backend":"qemu_hvf","workload":"mac_graphics"}),
        ),
        ("execution_class", json!("authority-free-local-diagnostic")),
        ("launch_verification_key", json!("0".repeat(64))),
        ("launch_record_path", json!(owner.join("foreign.json"))),
        ("acceptance_eligible", json!(true)),
        (
            "auth_auxiliary",
            json!({"contract":"NativeQemuAuthAuxiliaryLaunchV1"}),
        ),
        ("auth_auxiliary", Value::Null),
    ] {
        let mut changed = value.clone();
        changed[field] = replacement;
        assert!(record(&changed, owner).is_err(), "{field}");
    }
    let mut container = value;
    container["workload"] = json!(Workload::Containerization(
        Containerization::BoundaryPolicyCapture
    ));
    container["execution_class"] = json!("descendant-contained");
    assert!(record(&container, owner).is_ok());
}

#[test]
fn rehashed_replacement_does_not_replace_original_active_trust_root() {
    let (_temporary, active, mut value) = fixture();
    value["launch_verification_key"] = json!(verification_key(3));
    write(&path(&active.owner_evidence_root), &data::encode(&value));
    assert!(Frozen::read(&active).is_err());
}

#[test]
fn dot_and_repeated_separator_aliases_are_not_the_exact_record_paths() {
    let (_temporary, active, value) = fixture();
    let owner = &active.owner_evidence_root;
    for separator in ["/./", "//"] {
        let mut changed = value.clone();
        changed["launch_record_path"] = json!(format!(
            "{}{separator}launch.json",
            directory(owner).display()
        ));
        assert!(record(&changed, owner).is_err());
    }
    let mut changed = value;
    changed["terminal_path"] = json!(format!("{}/./terminal.json", directory(owner).display()));
    assert!(record(&changed, owner).is_err());
}

#[test]
fn same_bytes_replacement_and_partial_or_mixed_namespaces_expire_the_binding() {
    for mutation in 0..4 {
        let (_temporary, active, value) = fixture();
        let owner = &active.owner_evidence_root;
        let frozen = Frozen::read(&active).unwrap();
        match mutation {
            0 => {
                let replacement = directory(owner).join("replacement.json");
                write(&replacement, &data::encode(&value));
                fs::rename(replacement, path(owner)).unwrap();
            }
            1 => write(&directory(owner).join(".prebound.stage.json"), b"partial"),
            2 => private_directory(&owner.join("process-custody-v1")),
            3 => private_directory(&owner.join("native-process-supervision-v1")),
            _ => unreachable!(),
        }
        assert!(!frozen.unchanged(), "mutation {mutation}");
        if mutation > 0 {
            assert!(Frozen::read(&active).is_err());
        }
    }
}

#[test]
fn duplicate_key_and_noncanonical_bytes_are_not_a_frozen_record() {
    for duplicate in [true, false] {
        let (_temporary, mut active, value) = fixture();
        let bytes = data::encode(&value);
        let bytes = if duplicate {
            [
                b"{\"role\":\"diagnostic_fallback\",".as_slice(),
                &bytes[1..],
            ]
            .concat()
        } else {
            [b" ".as_slice(), &bytes].concat()
        };
        active.value["process_custody"]["prebound_digest"] = json!(fsio::sha256_label(&bytes));
        write(&path(&active.owner_evidence_root), &bytes);
        assert!(Frozen::read(&active).is_err());
    }
}
