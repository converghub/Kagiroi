//! Original partial-copy records through the existing custody reader.
use super::*;
use crate::cmd::boundary_policy as readers;
use kagiroi_broker::{fsio, hostproc, protected_data as data};
use serde_json::json;
use std::{
    process::Child,
    time::{Duration, Instant},
};

struct OwnedChild(Option<Child>);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn recovered_partial_snapshot_is_failure_only_and_requires_original_authenticated_records() {
    let fixture = development_checkout("copy-large");
    let root = &fixture.root;
    let log_path = fixture.home.join("copy-owner.log");
    let log = fs::File::create(&log_path).unwrap();
    let mut child = OwnedChild(Some(
        development_command(&fixture, false)
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    ));
    let pid = child.0.as_ref().unwrap().id() as i32;
    let birth = hostproc::observe(pid).unwrap();
    let active_path = root.join(".git/kagiroi/build-broker/active.json");
    let node_name = format!(
        "snapshot-preparation-node-{}.json",
        fsio::sha256_hex(b"preflight/large-copy-fixture.bin")
    );
    let deadline = Instant::now() + Duration::from_secs(60);
    let owner = loop {
        let candidate = fs::read(&active_path)
            .ok()
            .and_then(|b| data::unique_json(&b).ok())
            .and_then(|active| active["owner_evidence_root"].as_str().map(PathBuf::from));
        if let Some(owner) = candidate {
            let ready = fs::read(owner.join(&node_name))
                .ok()
                .and_then(|b| data::unique_json(&b).ok())
                .and_then(|node| node["binding"]["path"].as_str().map(PathBuf::from))
                .is_some_and(|path| {
                    fs::metadata(path).is_ok_and(|m| m.len() > 0 && m.len() < 64 << 20)
                });
            if ready {
                break owner;
            }
        }
        assert!(
            Instant::now() < deadline,
            "copy reader fixture did not reach a partial allocation"
        );
        assert!(child.0.as_mut().unwrap().try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_micros(200));
    };
    assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
    loop {
        let mut status = 0;
        // SAFETY: this is the still-owned direct child, observed nonblocking.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == pid {
            assert!(libc::WIFSTOPPED(status));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "copy reader fixture was not stopped"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(!owner.join("snapshot-publication-intent.json").exists());
    let node_path = owner.join(&node_name);
    let original_node = fs::read(&node_path).unwrap();
    let plan_path = owner.join("snapshot-preparation.json");
    let plan = json(&plan_path);
    let partial = fs::read(
        Path::new(plan["temporary"].as_str().unwrap()).join("preflight/large-copy-fixture.bin"),
    )
    .unwrap();
    let mut process = child.0.take().unwrap();
    process.kill().unwrap();
    assert!(!process.wait().unwrap().success());
    let recovered = development_command(&fixture, false).output().unwrap();
    assert_eq!(recovered.status.code(), Some(78), "{recovered:?}");
    assert!(readers::broker_terminal_path_from_log_v2(&recovered.stdout, root).is_err());
    let terminal_path = owner.join("terminal.json");
    let terminal = json(&terminal_path);
    let result = json(&owner.join("result.json"));
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["execution"]["exit_code"], 78);
    assert_eq!(result["child_receipt"]["verified"], true);
    assert_eq!(terminal["snapshot_manifest"]["required"], false);
    assert_eq!(
        fs::read(
            Path::new(plan["invalidated"].as_str().unwrap())
                .join("preflight/large-copy-fixture.bin")
        )
        .unwrap(),
        partial
    );
    assert!(!active_path.exists());
    let validate = || {
        readers::validate_process_custody_v1(
            &terminal["process_custody"],
            &owner,
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
    };
    assert!(!validate().unwrap().local_acceptance_eligible());
    let mut node = data::unique_json(&original_node).unwrap();
    node["binding"]["identity"]["inode"] = json!(1);
    fs::write(&node_path, data::encode(&node)).unwrap();
    assert!(
        validate().is_err(),
        "changed original allocation cannot pass the existing reader"
    );
    fs::write(&node_path, &original_node).unwrap();
    // Restoring bytes does not restore the frozen record timestamps.
    assert!(
        validate().is_err(),
        "post-recovery mutation must remain observable"
    );
    assert_eq!(
        fs::read(root.join("out/devcycle-executions.txt")).unwrap(),
        b"1\n"
    );
    assert!(
        !root
            .join("out/current/broker-process-exit-current.json")
            .exists()
    );
    let evidence = workspace().join("out/test/broker-reader");
    fs::create_dir_all(&evidence).unwrap();
    let out = tempfile::Builder::new()
        .prefix("prepared-copy.")
        .tempdir_in(evidence)
        .unwrap()
        .keep();
    let mut artifacts = Vec::new();
    for (name, bytes) in [
        ("terminal.json", data::encode(&terminal)),
        ("result.json", data::encode(&result)),
        ("original-allocation.json", original_node),
        ("preparation.json", data::encode(&plan)),
        ("recovery.stdout", recovered.stdout),
    ] {
        artifacts.push(json!({"path":name,"digest":fsio::sha256_label(&bytes)}));
        fs::write(out.join(name), bytes).unwrap();
    }
    fs::write(out.join("witness.json"),data::encode(&json!({
        "schema":"kagiroi.broker.test.prepared_copy_reader.v1","artifacts":artifacts,
        "partial_bytes":partial.len(),"wrapper_exit":0,"failure_exit":78,"history_created":false,
        "initial_reader_accepted_failure":true,"post_recovery_mutation_rejected":true,
        "role":"diagnostic_fallback","acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }))).unwrap();
    eprintln!("prepared-copy reader evidence={}", out.display());
}
