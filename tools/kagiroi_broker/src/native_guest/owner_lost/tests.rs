//! Owner-lost closure over a constructed original Containerization owner. No
//! VM, launcher or workload is executed; the controller checks use real
//! short-lived host processes in their own sessions.
use super::*;
use crate::native_guest::{
    prebound::{CONTRACT as PREBOUND, MAIN_LAUNCH_CONTRACT},
    workload::{Containerization, Workload},
};
use std::{
    fs,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    process::Command,
};

fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}
fn write(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}
fn deadline() -> u64 {
    hostproc::monotonic_ms() + 30_000
}

/// A stale original owner: a reaped child's exact pid and birth token.
fn dead_identity() -> (i64, String) {
    let mut child = Command::new("/bin/sleep").arg("5").spawn().unwrap();
    let pid = child.id() as i32;
    let token = hostproc::pid_identity(pid).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    (pid as i64, token)
}

fn fixture(pid: i64, identity: &str) -> (tempfile::TempDir, Active) {
    let temporary = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let owner = root.join("owner");
    fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(prebound::directory(&owner))
        .unwrap();
    let key = hex::encode(
        ed25519_dalek::SigningKey::from_bytes(&[7; 32])
            .verifying_key()
            .as_bytes(),
    );
    let value = json!({
        "schema":"kagiroi.build_broker.native_guest_prebound.v1","contract":PREBOUND,
        "implementation":"kagiroi-broker","role":"diagnostic_fallback",
        "execution_class":"descendant-contained",
        "workload":Workload::Containerization(Containerization::BoundaryPolicyCapture),
        "action_id":"a".repeat(64),"lease_epoch":1,"owner_nonce":"b".repeat(64),
        "owner_pid":pid,"owner_start_token":format!("sha256:{identity}"),
        "source_generation":"d".repeat(64),"invocation_digest":"e".repeat(64),
        "semantic_env_digest":label('f'),"policy_sha256":label('1'),
        "projection_digest":label('2'),"launch_contract":MAIN_LAUNCH_CONTRACT,
        "launch_record_path":prebound::launch_path(&owner),
        "launch_timeout_ms":crate::supervise::LAUNCH_TIMEOUT_MS,
        "launch_verification_key":key,"terminal_path":prebound::terminal_path(&owner),
        "created_at":"2026-11-04T00:00:00Z","acceptance_eligible":false,
        "release_proof":false,"direct_merge":false
    });
    let payload = data::encode(&value);
    write(&prebound::path(&owner), &payload);
    let active_value = json!({
        "process_custody":{"required":true,"prebound_path":prebound::path(&owner),
            "terminal_path":prebound::terminal_path(&owner),"prebound_digest":fsio::sha256_label(&payload)},
        "result_seed":{"schema":"kagiroi.build_flight_broker.v1","status":"awaiting_review","blocked":true,
            "blocking_reason":REASON,"action_identity":{"digest":"a".repeat(64),
            "invocation_digest":"e".repeat(64),"semantic_env_digest":label('f')}}
    });
    let active_payload = data::encode(&active_value);
    let active = Active {
        value: active_value,
        digest: fsio::sha256_label(&active_payload),
        payload: active_payload,
        nlink: 1,
        pid,
        epoch: 1,
        action: "a".repeat(64),
        generation: "d".repeat(64),
        nonce: "b".repeat(64),
        identity: identity.into(),
        execution_class: "descendant-contained".into(),
        custody: Custody::NativeGuest,
        terminal_path: owner.join("terminal.json"),
        terminal_stage_path: owner.join(".terminal.stage.json"),
        terminal_write_stage_path: owner.join(".terminal.write.json"),
        result_path: owner.join("result.json"),
        publication_path: owner.join("publication.json"),
        owner_evidence_root: owner,
    };
    (temporary, active)
}

#[test]
fn an_owner_lost_before_launch_closes_failure_only_with_its_own_seed() {
    let (pid, identity) = dead_identity();
    let (_temporary, active) = fixture(pid, &identity);
    close(&active, deadline()).unwrap();
    let chain = Chain::open(&active, deadline()).unwrap();
    let record: Value = serde_json::from_slice(
        &fs::read(prebound::terminal_path(&active.owner_evidence_root)).unwrap(),
    )
    .unwrap();
    assert_eq!(record["launched"], false);
    assert_eq!(record["status"], "terminal_owner_lost_before_launch");
    assert_eq!(record["controller"], Value::Null);
    assert_eq!(record["workload_replayed"], false);
    assert_eq!(record["verdict_exit_code"], 78);
    // The result is the Active's own failure seed, never a new decision.
    let result: Value = serde_json::from_slice(&fs::read(&active.result_path).unwrap()).unwrap();
    assert_eq!(result, active.value["result_seed"]);
    let terminal: Value =
        serde_json::from_slice(&fs::read(&active.terminal_path).unwrap()).unwrap();
    assert_eq!(terminal["verdict"]["blocking_reason"], REASON);
    assert_eq!(terminal["verdict"]["exit_code"], 78);
    // A completed closure is never completed twice.
    assert!(close(&active, deadline()).is_err());
    // A changed owner record invalidates the closed chain.
    let path = &active.result_path;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(path, b"{}\n").unwrap();
    assert!(chain.check(deadline()).is_err());
    assert!(Chain::open(&active, deadline()).is_err());
}

#[test]
fn a_live_owner_a_partial_frontier_or_a_launch_stage_is_preserved() {
    // The original owner is this live process: never closed.
    let own = std::process::id() as i64;
    let identity = hostproc::pid_identity(own as i32).unwrap();
    let (_temporary, active) = fixture(own, &identity);
    assert!(close(&active, deadline()).is_err());
    assert!(!active.result_path.exists());
    // A partial owner record is preserved, never completed.
    let (pid, identity) = dead_identity();
    let (_temporary, active) = fixture(pid, &identity);
    write(&active.result_path, b"{}\n");
    assert!(close(&active, deadline()).is_err());
    assert!(!prebound::terminal_path(&active.owner_evidence_root).exists());
    // A launch stage without a readable signed launch is not "before launch".
    let (pid, identity) = dead_identity();
    let (_temporary, active) = fixture(pid, &identity);
    write(
        &prebound::directory(&active.owner_evidence_root).join(".launch.stage.json"),
        b"{}",
    );
    assert!(close(&active, deadline()).is_err());
    assert!(!active.result_path.exists());
    // A retired-shape mismatch (other class) is rejected before any read.
    let (pid, identity) = dead_identity();
    let (_temporary, mut active) = fixture(pid, &identity);
    active.execution_class = "qemu-guest-contained".into();
    assert!(close(&active, deadline()).is_err());
}

#[test]
fn the_original_controller_must_be_stale_with_an_empty_session_and_group() {
    let mut child = Command::new("/bin/sleep");
    child.arg("30");
    // SAFETY: setsid in the forked child before exec has no other effect.
    unsafe {
        child.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = child.spawn().unwrap();
    let birth = hostproc::observe_detail(child.id() as i32).unwrap();
    assert_eq!(birth.session_id, birth.pid);
    assert!(controller(&birth).is_err(), "a live controller is not lost");
    child.kill().unwrap();
    child.wait().unwrap();
    // The reap does not tear the process group down at once: until the kernel
    // does, `kill -0 -pgid` is refused with EPERM (the group still exists, with
    // no member that can be signalled), which `controller` must keep reading as
    // live. Wait, bounded, for the empty group the closure requires; the
    // results seen on the way are reported (`--nocapture`).
    let mut seen = Vec::new();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let group = hostproc::group_liveness(birth.process_group_id);
        if seen.last() != Some(&group) {
            seen.push(group);
        }
        if group == (false, Some(libc::ESRCH)) {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "process group {} not torn down: {seen:?}",
            birth.process_group_id
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    if seen.len() > 1 {
        eprintln!(
            "owner_lost: process group {} after the reap: {seen:?}",
            birth.process_group_id
        );
    }
    let mut evaluation = ControllerEvaluation::default();
    let observed = controller_evaluated(&birth, &mut evaluation).unwrap_or_else(|error| {
        panic!("{error}: birth {birth:?}, group after the reap {seen:?}, evaluated {evaluation:?}")
    });
    assert_eq!(observed, controller_shape(&birth));
    assert_eq!(observed["wait_observed"], false);
    assert_eq!(observed["identity_status"], "stale");
}

/// A stale Containerization owner (launched or prelaunch) is never closed by
/// lane Q's forward or stale recovery, so only owner_lost can close it, once.
#[test]
fn lane_q_forward_and_recovery_never_close_a_containerization_owner() {
    use crate::native_guest::{forward, recovery};
    use std::sync::atomic::AtomicI32;
    let (pid, identity) = dead_identity();
    let (temporary, active) = fixture(pid, &identity);
    let active_path = fs::canonicalize(temporary.path())
        .unwrap()
        .join("active.json");
    write(&active_path, &active.payload);
    let before = fs::read_dir(&active.owner_evidence_root).unwrap().count();
    assert!(!forward::eligible(&active));
    assert!(forward::complete(&active_path, &active, &AtomicI32::new(0)).is_err());
    assert!(recovery::recover(&active_path, &active, &"d".repeat(64), &AtomicI32::new(0)).is_err());
    assert!(!recovery::present(&active));
    assert_eq!(
        fs::read_dir(&active.owner_evidence_root).unwrap().count(),
        before
    );
    close(&active, deadline()).unwrap();
    Chain::open(&active, deadline()).unwrap();
    // After the Containerization closure, lane Q still selects nothing.
    assert!(!forward::eligible(&active));
    assert!(recovery::recover(&active_path, &active, &"d".repeat(64), &AtomicI32::new(0)).is_err());
    assert!(!recovery::present(&active));
}
