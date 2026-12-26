use super::*;
use crate::{
    boundary_checker_sources,
    containerization_producer::{Kind, plan_auth},
    fsio,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

const SOURCE: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const ACTION: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const NONCE: &str = "3333333333333333333333333333333333333333333333333333333333333333";

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    binding: Binding,
    directory: PathBuf,
    manifest: Value,
}

fn publish(directory: &Path, name: &str, bytes: &[u8], mode: u32) -> Value {
    let path = directory.join(name);
    if path.exists() {
        fs::remove_file(&path).unwrap();
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&path)
        .unwrap();
    file.write_all(bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    json!({"path": name, "bytes": bytes.len(), "sha256": fsio::sha256_label(bytes)})
}

/// The smallest static AArch64 executable the reader accepts.
fn worker_bytes() -> Vec<u8> {
    let mut bytes = vec![0; 124];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&183u16.to_le_bytes());
    bytes[24..32].copy_from_slice(&0x4000u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&64u64.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[56..58].copy_from_slice(&1u16.to_le_bytes());
    bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
    bytes[68..72].copy_from_slice(&5u32.to_le_bytes());
    bytes[72..80].copy_from_slice(&120u64.to_le_bytes());
    bytes[80..88].copy_from_slice(&0x4000u64.to_le_bytes());
    bytes[96..104].copy_from_slice(&4u64.to_le_bytes());
    bytes[104..112].copy_from_slice(&4u64.to_le_bytes());
    bytes
}

#[test]
fn worker_entry_requires_a_fixed_aarch64_load_without_dynamic_or_writable_code() {
    let bytes = worker_bytes();
    worker_elf(&bytes).unwrap();
    for (offset, data) in [
        (64, 3u32.to_le_bytes().to_vec()),
        (68, 7u32.to_le_bytes().to_vec()),
        (72, u64::MAX.to_le_bytes().to_vec()),
        (24, 0x5000u64.to_le_bytes().to_vec()),
        (56, 65u16.to_le_bytes().to_vec()),
    ] {
        let mut invalid = bytes.clone();
        invalid[offset..offset + data.len()].copy_from_slice(&data);
        assert!(worker_elf(&invalid).is_err());
    }
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        for path in boundary_checker_sources::PATHS {
            fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            fs::write(root.join(path), path).unwrap();
        }
        let owner = root
            .join("out/run/build-broker/owner-artifacts-v2")
            .join(ACTION)
            .join(format!("1.{NONCE}"));
        fsio::create_private_dirs(&owner).unwrap();
        let binding = Binding::prepare(
            Kind::BoundaryPolicyWorkload,
            &root,
            SOURCE,
            ACTION,
            1,
            NONCE,
            &owner,
            plan_auth::Signer::new().unwrap().verification_key(),
            &mut |_| Ok(()),
        )
        .unwrap();
        let directory = binding.destination.parent().unwrap().to_path_buf();
        fsio::create_private_dirs(&directory).unwrap();
        let mut fixture = Self {
            _temp: temp,
            root,
            binding,
            directory,
            manifest: Value::Null,
        };
        fixture.manifest = json!({
            "schema": "kagiroi.boundary_policy.workload_input.v1",
            "role": "diagnostic_build_provenance",
            "source_generation": format!("sha256:{SOURCE}"),
            "producer_action_id": format!("sha256:{ACTION}"),
            "git_commit": "a".repeat(40),
            "source_root": fixture.root,
            "worker": publish(&fixture.directory, "worker", &worker_bytes(), 0o500),
            "build_inputs": fixture.build_inputs(&fixture.root, SOURCE, false),
            "source_archive": publish(&fixture.directory, "source.tar", b"archive", 0o400),
            "checker_source_sha256": boundary_checker_sources::from_root(&fixture.root).unwrap(),
            "operation": "check boundary-policy",
            "timeout_secs": 300,
            "acceptance_eligible": false,
            "release_proof": false,
            "direct_merge": false,
        });
        fixture.write_manifest(&fixture.manifest);
        fixture
    }

    fn build_inputs(&self, root: &Path, source: &str, accepted: bool) -> Value {
        let value = json!({"schema": "kagiroi.boundary_policy.build_inputs.v1",
            "source_root": root, "source_generation": source,
            "acceptance_eligible": accepted, "release_proof": false, "direct_merge": false});
        publish(
            &self.directory,
            "build-inputs.json",
            &data::encode(&value),
            0o400,
        )
    }

    fn write_manifest(&self, manifest: &Value) {
        publish(
            &self.directory,
            "manifest.json",
            &data::encode(manifest),
            0o400,
        );
    }

    fn rejection(&self) -> String {
        match Inputs::open(&self.binding) {
            Ok(_) => panic!("the changed workload must not open"),
            Err(error) => error.to_string(),
        }
    }
}

#[test]
fn a_workload_opens_only_with_its_own_manifest() {
    let fixture = Fixture::new();
    Inputs::open(&fixture.binding).unwrap().verify().unwrap();
    let other = format!("sha256:{}", "9".repeat(64));
    for (field, value) in [
        ("schema", json!("kagiroi.input.workload_input.v3")),
        ("role", json!("acceptance")),
        ("operation", json!("check doc-lint")),
        ("timeout_secs", json!(301)),
        ("acceptance_eligible", json!(true)),
        ("release_proof", json!(true)),
        ("direct_merge", json!(true)),
        ("source_generation", json!(other)),
        ("producer_action_id", json!(other)),
        ("source_root", json!("/elsewhere")),
        ("git_commit", json!("A".repeat(40))),
        ("command", json!(["extra"])),
    ] {
        let mut manifest = fixture.manifest.clone();
        manifest[field] = value;
        fixture.write_manifest(&manifest);
        assert_eq!(
            fixture.rejection(),
            "boundary_policy_workload_manifest_invalid",
            "{field}"
        );
    }
    fixture.write_manifest(&fixture.manifest);
    Inputs::open(&fixture.binding).unwrap();
}

#[test]
fn a_workload_of_other_checker_sources_or_build_inputs_is_rejected() {
    let fixture = Fixture::new();
    let checker = fixture.root.join(boundary_checker_sources::PATHS[1]);
    fs::write(&checker, "changed after the producer ran").unwrap();
    assert_eq!(
        fixture.rejection(),
        "boundary_policy_checker_source_changed"
    );

    for (root, source, accepted) in [
        ("/elsewhere", SOURCE, false),
        ("", ACTION, false),
        ("", SOURCE, true),
    ] {
        let fixture = Fixture::new();
        let root = if root.is_empty() {
            fixture.root.as_path()
        } else {
            Path::new(root)
        };
        let mut manifest = fixture.manifest.clone();
        manifest["build_inputs"] = fixture.build_inputs(root, source, accepted);
        fixture.write_manifest(&manifest);
        assert_eq!(
            fixture.rejection(),
            "boundary_policy_build_input_binding_invalid"
        );
    }
}

#[test]
fn an_unlisted_file_is_rejected() {
    let fixture = Fixture::new();
    fs::write(fixture.directory.join("extra"), b"unlisted").unwrap();
    assert_eq!(
        fixture.rejection(),
        "containerization_workload_unknown_input"
    );
}

#[test]
fn a_changed_worker_mode_or_link_is_rejected() {
    let worker = |fixture: &Fixture| fixture.directory.join("worker");

    let fixture = Fixture::new();
    let mut manifest = fixture.manifest.clone();
    manifest["worker"]["sha256"] = json!(fsio::sha256_label(b"rehashed worker"));
    fixture.write_manifest(&manifest);
    assert_eq!(
        fixture.rejection(),
        "containerization_workload_file_changed"
    );

    let fixture = Fixture::new();
    let mut manifest = fixture.manifest.clone();
    manifest["worker"]["bytes"] = json!(125);
    fixture.write_manifest(&manifest);
    assert_eq!(
        fixture.rejection(),
        "containerization_workload_file_changed"
    );

    let fixture = Fixture::new();
    fs::set_permissions(worker(&fixture), fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        fixture.rejection(),
        "containerization_producer_asset_shape_invalid"
    );

    // The second link lives outside the workload directory, so the shape guard
    // (nlink) must reject it; the namespace extra-entry check cannot absorb it.
    let fixture = Fixture::new();
    fs::hard_link(worker(&fixture), fixture.root.join("worker-second-link")).unwrap();
    assert_eq!(
        fixture.rejection(),
        "containerization_producer_asset_shape_invalid"
    );

    let fixture = Fixture::new();
    let target = fixture.root.join("worker-target");
    fs::rename(worker(&fixture), &target).unwrap();
    std::os::unix::fs::symlink(&target, worker(&fixture)).unwrap();
    assert_eq!(
        fixture.rejection(),
        "containerization_producer_asset_path_invalid"
    );
}
