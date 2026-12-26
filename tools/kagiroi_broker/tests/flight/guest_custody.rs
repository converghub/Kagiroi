//! A constructed pending guest anchor must remain protected from the actual
//! generic CLI. No guest, helper, credential or production owner is created.
use super::*;
use kagiroi_broker::{
    fsio, hostproc, identity,
    native_guest::{
        prebound,
        workload::{Containerization, Qemu, Workload},
    },
    protected_data as data, scheduler,
};

#[test]
fn a_generic_request_preserves_each_dedicated_guest_family_without_a_child_or_recovery() {
    for workload in [
        Workload::QemuHvf(Qemu::DawnVirglShared),
        Workload::Containerization(Containerization::BoundaryPolicyCapture),
    ] {
        let f = checkout();
        let root = &f.root;
        let loaded = kagiroi_broker::policy::load_from(root).unwrap();
        let git = kagiroi_broker::gitio::Git::new(&loaded.policy, Path::new("/usr/bin/git"));
        let source = kagiroi_broker::sourcegen::source_generation(&git, root).unwrap();
        let roots = scheduler::StateRoots::discover(&git, root, &Vec::new()).unwrap();
        roots.create().unwrap();
        let action = "a".repeat(64);
        let nonce = "b".repeat(64);
        let owner = roots
            .owner_artifacts
            .join(&action)
            .join(format!("1.{nonce}"));
        fsio::create_private_dirs(&prebound::directory(&owner)).unwrap();
        let birth = hostproc::observe(std::process::id() as i32).unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&[73; 32]);
        let label = |s: &str| format!("sha256:{s}");
        let pre = json!({"schema":"kagiroi.build_broker.native_guest_prebound.v1","contract":prebound::CONTRACT,
            "implementation":"kagiroi-broker","role":"diagnostic_fallback","execution_class":workload.execution_class(),"workload":workload,
            "action_id":action,"lease_epoch":1,"owner_nonce":nonce,"owner_pid":birth.pid,"owner_start_token":birth.start_token,
            "source_generation":source,"invocation_digest":"c".repeat(64),"semantic_env_digest":label(&"d".repeat(64)),
            "policy_sha256":loaded.sha256,"projection_digest":label(&"e".repeat(64)),
            "launch_contract":prebound::MAIN_LAUNCH_CONTRACT,"launch_record_path":prebound::launch_path(&owner),
            "launch_timeout_ms":kagiroi_broker::supervise::LAUNCH_TIMEOUT_MS,"launch_verification_key":hex::encode(key.verifying_key().as_bytes()),
            "terminal_path":prebound::terminal_path(&owner),"created_at":"2026-10-30T00:00:00Z",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let pre_bytes = data::encode(&pre);
        fs::write(prebound::path(&owner), &pre_bytes).unwrap();
        fs::set_permissions(prebound::path(&owner), fs::Permissions::from_mode(0o600)).unwrap();
        let (device, inode) = fsio::device_inode(root).unwrap();
        // This host test is macOS/aarch64. Read the platform key from the
        // policy's current native table through the actual runtime selector.
        let host = kagiroi_broker::runtime::host_identity();
        let native = if host.system == "Darwin" {
            "macos"
        } else {
            "linux"
        };
        let replacement = loaded
            .policy
            .flight
            .native_replacement_contracts
            .get(native)
            .unwrap();
        let mut value = json!({"schema":"kagiroi.build_flight_broker.active.v2","pid":birth.pid,
            "pid_identity":birth.start_token.strip_prefix("sha256:").unwrap(),"lease_epoch":1,"owner_nonce":nonce,
            "action_id":action,"execution_class":workload.execution_class(),"source_generation":source,
            "owner_repo_root":root,"owner_repo_root_device":device,"owner_repo_root_inode":inode,
            "worktree_identity_digest":identity::worktree_identity(root),"git_common_identity_digest":roots.git_common_identity,
            "owner_artifacts_root":roots.owner_artifacts,"owner_evidence_root":owner,
            "native_execution_diagnostic":{"required":true,"platform":native,"execution_backend":"native_same_posix_session",
                "containment_scope":"same_posix_session","replacement_contract":replacement,
                "path":owner.join("native-same-posix-session-diagnostic.json"),"stage_path":owner.join(".native-same-posix-session-diagnostic.stage.json"),
                "write_stage_path":owner.join(".native-same-posix-session-diagnostic.write.json")},
            "process_custody":{"required":true,"prebound_path":prebound::path(&owner),"terminal_path":prebound::terminal_path(&owner),"prebound_digest":fsio::sha256_label(&pre_bytes)},
            "capture":{"required":false,"canonical_path":"","stage_path":"","quarantine_path":"","journal_path":"","terminal_commit_path":"","immutable_payload_path":""},
            "wrapper_capsule":{"contract":"BuildFlightBrokerV1.WrapperCapsuleCustodyV1","required":false,"state":"not_applicable","canonical_path":"","expected_digest":"","expected_byte_len":0,
                "custody_helper_path":"","custody_helper_digest":"","custody_helper_byte_len":0,"stage_directory_path":"","stage_capsule_path":"","final_directory_path":"","final_capsule_path":"",
                "retained_directory_path":"","retained_capsule_path":"","materialization_stage_path":"","materialization_path":"","journal_stage_path":"","journal_path":"","terminal_stage_path":"","terminal_path":""},
            "result_seed":{"schema":"kagiroi.build_flight_broker.v1","status":"awaiting_review","blocking_reason":"stale_owner_process_exit",
                "action_identity":{"digest":action,"invocation_digest":pre["invocation_digest"],"semantic_env_digest":pre["semantic_env_digest"]},
                "lease":{"epoch":1,"owner_nonce":nonce},"acceptance_eligible":false,"release_proof":false},"started_at":"2026-10-30T00:00:00Z"});
        for (key, name) in [
            ("result_path", "result.json"),
            ("publication_path", "publication.json"),
            ("terminal_path", "terminal.json"),
            ("result_stage_path", ".result.stage.json"),
            ("publication_stage_path", ".publication.stage.json"),
            ("terminal_stage_path", ".terminal.stage.json"),
            ("result_write_stage_path", ".result.write.json"),
            ("publication_write_stage_path", ".publication.write.json"),
            ("terminal_write_stage_path", ".terminal.write.json"),
        ] {
            value[key] = json!(owner.join(name));
        }
        let bytes = data::encode(&value);
        scheduler::publish_active(&roots, &bytes).unwrap();
        let before = fs::metadata(&roots.active).unwrap();
        let marker = f.scratch.join("must-not-start");
        let output = binary(
            root,
            &flight_args(
                "guest-preserve",
                &["--timeout-secs", "5"],
                &["/usr/bin/touch", marker.to_str().unwrap()],
            ),
        )
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(78), "{workload:?} {output:?}");
        let terminal = json_at(root, evidence(&output).last().unwrap());
        assert_eq!(
            terminal["verdict"]["blocking_reason"],
            "native_guest_execution_dispatch_unavailable"
        );
        assert!(!marker.exists());
        assert_eq!(fs::read(&roots.active).unwrap(), bytes);
        assert_eq!(fs::metadata(&roots.active).unwrap().ino(), before.ino());
        assert_eq!(fs::read(prebound::path(&owner)).unwrap(), pre_bytes);
        assert!(!owner.join("native-process-supervision-v1").exists());
        assert!(!prebound::launch_path(&owner).exists());
        assert!(!prebound::terminal_path(&owner).exists());
        assert_eq!(
            hostproc::observe(birth.pid).unwrap().start_token,
            birth.start_token
        );
    }
}
