//! A real controller session is launched behind the guest signed launch and
//! then closed by the stale-owner recovery. The guest records are explicitly
//! synthetic; the owner liveness is the only seam (the test process is the
//! signing owner and cannot itself be stale).
use super::*;
use crate::native_guest::{launch, qemu_stopped, resources::Resources};
use std::{
    fs,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    process::Command,
    sync::atomic::AtomicI32,
};

fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

struct Fixture {
    _temp: tempfile::TempDir,
    active: Active,
    active_path: PathBuf,
    frozen: Frozen,
    controller: hostproc::Observation,
    reaper: Option<std::thread::JoinHandle<()>>,
}

/// The controller is a real process in its own session (`sleep 30`).
fn fixture() -> Fixture {
    fixture_with(true)
}

/// `launched = false`: the owner stopped after its frozen prebound and
/// reservations, before the signed launch (no controller, no frontier).
fn fixture_with(launched: bool) -> Fixture {
    let (temp, mut active, mut pre) = prebound::fixture();
    let root = fs::canonicalize(temp.path()).unwrap();
    let selected = crate::native_guest::qemu_profile::tests::SELECTED;
    let output = root.join("runtime");
    fs::create_dir(&output).unwrap();
    let mut projection = crate::native_guest::qemu_profile::tests::fixture(selected);
    projection["evidence_root"] = json!(output);
    projection["source_generation"] = json!(label('d'));
    projection
        .as_object_mut()
        .unwrap()
        .remove("projection_digest");
    projection["projection_digest"] = json!(selected.digest(&projection, false));
    let owner = active.owner_evidence_root.clone();
    qemu_stopped::tests::write(
        &prebound::directory(&owner).join("projection.json"),
        &projection,
    );
    let mut signer = launch::Signer::new().unwrap();
    let birth = hostproc::observe_detail(std::process::id() as i32).unwrap();
    pre["workload"] = json!(Workload::QemuHvf(selected.workload()));
    pre["owner_pid"] = json!(birth.pid);
    pre["owner_start_token"] = json!(birth.start_token);
    pre["launch_verification_key"] = json!(signer.verification_key());
    pre["projection_digest"] = json!(fsio::sha256_label(&data::encode(&projection)));
    qemu_stopped::tests::write(&prebound::path(&owner), &pre);
    active.pid = i64::from(birth.pid);
    active.identity = birth.start_token.strip_prefix("sha256:").unwrap().into();
    active.value["pid"] = json!(active.pid);
    active.value["pid_identity"] = json!(active.identity);
    active.value["process_custody"]["prebound_digest"] =
        json!(fsio::sha256_label(&data::encode(&pre)));
    crate::native_guest::observed_result::tests::seed(&mut active, &pre, &projection, &root);
    active.result_path = owner.join("result.json");
    active.publication_path = owner.join("publication.json");
    active.terminal_path = owner.join("terminal.json");
    let frozen = Frozen::read(&active).unwrap();
    let publications = reserved_publication::Owner::prepare(&owner).unwrap();
    let resources = Resources::qemu(&frozen, &publications).unwrap();
    if !launched {
        drop(publications);
        let active_path = root.join("active.json");
        fs::write(&active_path, &active.payload).unwrap();
        fs::set_permissions(&active_path, fs::Permissions::from_mode(0o600)).unwrap();
        return Fixture {
            _temp: temp,
            active,
            active_path,
            frozen,
            controller: birth,
            reaper: None,
        };
    }
    let mut command = Command::new("/bin/sleep");
    command.arg("30");
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().unwrap();
    let pid = child.id() as i32;
    let controller = loop {
        let observed = hostproc::observe_detail(pid).unwrap();
        if observed.session_id == pid {
            break observed;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    launch::publish(
        &frozen,
        &mut signer,
        &controller,
        &resources,
        &mut || Ok(()),
    )
    .unwrap();
    let reaper = std::thread::spawn(move || {
        let _ = child.wait();
    });
    let active_path = root.join("active.json");
    fs::write(&active_path, &active.payload).unwrap();
    fs::set_permissions(&active_path, fs::Permissions::from_mode(0o600)).unwrap();
    Fixture {
        _temp: temp,
        active,
        active_path,
        frozen,
        controller,
        reaper: Some(reaper),
    }
}

fn stale(_: &Active) -> bool {
    true
}
fn live(_: &Active) -> bool {
    false
}
fn alive(birth: &hostproc::Observation) -> bool {
    hostproc::observe_detail(birth.pid)
        .is_ok_and(|o| !o.terminal_state && o.start_token == birth.start_token)
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if self.reaper.is_some() && alive(&self.controller) {
            let _ = hostproc::signal_observed(&self.controller, libc::SIGKILL);
        }
        if let Some(reaper) = self.reaper.take() {
            let _ = reaper.join();
        }
    }
}

#[test]
fn a_stale_launched_owner_closes_its_live_controller_as_failure_without_replay() {
    let mut f = fixture();
    assert!(alive(&f.controller));
    let source = "d".repeat(64);
    recover_with(
        &f.active_path,
        &f.active,
        &source,
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    f.reaper.take().unwrap().join().unwrap();
    assert!(!alive(&f.controller));
    let deadline = hostproc::monotonic_ms() + 10_000;
    let chain = Chain::open(&f.active, deadline).unwrap();
    let result = chain.result().json().unwrap();
    assert_eq!(result["status"], "awaiting_review");
    assert_eq!(result["blocked"], true);
    assert_eq!(result["blocking_reason"], REASON);
    assert_eq!(result["execution"]["exit_code"], EXIT_CODE);
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    assert_eq!(result["stale_owner_recovered"], true);
    assert_eq!(
        result["request_metadata"]["qemu_guest_consumer_failure"]["controller_wait_observed"],
        false
    );
    assert_eq!(
        result["request_metadata"]["qemu_guest_consumer_failure"]["capture_success_proven"],
        false
    );
    let terminal = chain.terminal().json().unwrap();
    assert_eq!(terminal["verdict"]["status"], "awaiting_review");
    assert_eq!(terminal["verdict"]["blocking_reason"], REASON);
    // No success custody, guest-stopped record or diagnostic was created.
    assert!(!fsio::lexists(&prebound::terminal_path(f.frozen.owner())));
    assert!(
        !f.active
            .owner_evidence_root
            .join("native-same-posix-session-diagnostic.json")
            .exists()
    );
    let first = chain.adoption_digest();
    // Re-entry repeats only the recorded frontier and changes nothing.
    recover_with(
        &f.active_path,
        &f.active,
        &"e".repeat(64),
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    let again = Chain::open(&f.active, deadline).unwrap();
    assert_eq!(again.adoption_digest(), first);
    assert_eq!(again.result().json().unwrap(), result);
}

#[test]
fn a_live_owner_custody_terminal_or_other_active_is_preserved_without_signals() {
    // Live owner: nothing is created and the controller keeps running.
    let f = fixture();
    let source = "d".repeat(64);
    assert!(
        recover_with(
            &f.active_path,
            &f.active,
            &source,
            &AtomicI32::new(0),
            &live
        )
        .is_err()
    );
    assert!(alive(&f.controller));
    assert!(!fsio::lexists(&directory(&f.active.owner_evidence_root)));
    // A different Active at the scheduler path (old generation / other owner).
    let mut other = f.active.clone();
    other.value["lease_epoch"] = json!(other.epoch + 1);
    fs::write(&f.active_path, data::encode(&other.value)).unwrap();
    assert!(
        recover_with(
            &f.active_path,
            &f.active,
            &source,
            &AtomicI32::new(0),
            &stale
        )
        .is_err()
    );
    assert!(alive(&f.controller));
    fs::write(&f.active_path, &f.active.payload).unwrap();
    // An interrupted actor never signals.
    let interrupted = AtomicI32::new(libc::SIGTERM);
    assert!(recover_with(&f.active_path, &f.active, &source, &interrupted, &stale).is_err());
    assert!(alive(&f.controller));
    // A custody terminal belongs to its own reader, never to this closure.
    let custody = prebound::terminal_path(f.frozen.owner());
    qemu_stopped::tests::write(&custody, &json!({"schema":"synthetic.custody"}));
    assert!(
        recover_with(
            &f.active_path,
            &f.active,
            &source,
            &AtomicI32::new(0),
            &stale
        )
        .is_err()
    );
    assert!(alive(&f.controller));
    fs::remove_file(&custody).unwrap();
}

#[test]
fn a_recovered_chain_rejects_tampered_plan_result_and_extra_frontiers() {
    for mutation in 0..4 {
        let mut f = fixture();
        recover_with(
            &f.active_path,
            &f.active,
            &"d".repeat(64),
            &AtomicI32::new(0),
            &stale,
        )
        .unwrap();
        f.reaper.take().unwrap().join().unwrap();
        let deadline = hostproc::monotonic_ms() + 10_000;
        let chain = Chain::open(&f.active, deadline).unwrap();
        let root = directory(&f.active.owner_evidence_root);
        match mutation {
            0 => {
                // A byte-identical replacement of the plan is a new inode.
                let path = root.join(PLAN);
                let bytes = fs::read(&path).unwrap();
                fs::remove_file(&path).unwrap();
                qemu_stopped::tests::write(&path, &data::unique_json(&bytes).unwrap());
            }
            1 => qemu_stopped::tests::write(
                &root.join("recovery-unknown.json"),
                &json!({"schema":"synthetic"}),
            ),
            2 => {
                let path = f.active.owner_evidence_root.join("result.json");
                let mut value = data::unique_json(&fs::read(&path).unwrap()).unwrap();
                value["status"] = json!("done");
                fs::remove_file(&path).unwrap();
                qemu_stopped::tests::write(&path, &value);
            }
            3 => {
                // A different recorded source observation is a different plan
                // than the published result bytes.
                let path = root.join(PLAN);
                let mut value = data::unique_json(&fs::read(&path).unwrap()).unwrap();
                value["source_after"] = json!("e".repeat(64));
                fs::remove_file(&path).unwrap();
                qemu_stopped::tests::write(&path, &value);
            }
            _ => unreachable!(),
        }
        // The held reader never rebaselines, even onto identical bytes.
        assert!(chain.check(deadline).is_err(), "mutation {mutation}");
        // A fresh reader has no inode baseline for the unsigned plan; it
        // still rejects any content or frontier that is not the exact chain.
        if mutation != 0 {
            assert!(
                Chain::open(&f.active, deadline).is_err(),
                "mutation {mutation}"
            );
        }
    }
}

#[test]
fn a_prelaunch_owner_closes_through_the_fixed_names_and_keeps_reservations_empty() {
    let f = fixture_with(false);
    let source = "d".repeat(64);
    // A partial launch frontier is never prelaunch.
    let stage = prebound::directory(&f.active.owner_evidence_root).join(".launch.stage.json");
    fs::write(&stage, b"{}").unwrap();
    assert!(
        recover_with(
            &f.active_path,
            &f.active,
            &source,
            &AtomicI32::new(0),
            &stale
        )
        .is_err()
    );
    assert!(!fsio::lexists(&directory(&f.active.owner_evidence_root)));
    fs::remove_file(&stage).unwrap();
    // A live owner is never closed.
    assert!(
        recover_with(
            &f.active_path,
            &f.active,
            &source,
            &AtomicI32::new(0),
            &live
        )
        .is_err()
    );
    recover_with(
        &f.active_path,
        &f.active,
        &source,
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    let deadline = hostproc::monotonic_ms() + 10_000;
    let chain = Chain::open(&f.active, deadline).unwrap();
    let result = chain.result().json().unwrap();
    assert_eq!(result["blocking_reason"], REASON);
    assert!(result["execution"]["wrapper_exit_code"].is_null());
    let terminal = data::unique_json(
        &fs::read(directory(&f.active.owner_evidence_root).join(TERMINAL)).unwrap(),
    )
    .unwrap();
    assert_eq!(terminal["frontier"], "prelaunch");
    assert_eq!(terminal["workload_launched"], false);
    assert!(terminal["controller"].is_null());
    assert!(terminal["signal_intents"].as_array().unwrap().is_empty());
    // The unsigned reservations stay empty and are never adopted.
    for stem in OWNER_STEMS {
        let path = reserved_publication::reservation(&f.active.owner_evidence_root, stem);
        assert_eq!(fs::metadata(path).unwrap().len(), 0);
    }
    let first = chain.adoption_digest();
    recover_with(
        &f.active_path,
        &f.active,
        &"e".repeat(64),
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    assert_eq!(
        Chain::open(&f.active, deadline).unwrap().adoption_digest(),
        first
    );
    // A reservation written afterwards invalidates the closure.
    fs::write(
        reserved_publication::reservation(&f.active.owner_evidence_root, "result"),
        b"x",
    )
    .unwrap();
    assert!(chain.check(deadline).is_err());
    assert!(Chain::open(&f.active, deadline).is_err());
}

#[test]
fn a_custody_without_result_binds_the_original_custody_and_never_upgrades_it() {
    use crate::native_guest::failure::tests::{self as failure, Exit};
    let mut f = failure::fixture(Exit::Nonzero);
    let failed = failure::publish(&f);
    let owner = f.active.owner_evidence_root.clone();
    f.active.result_path = owner.join("result.json");
    f.active.publication_path = owner.join("publication.json");
    f.active.terminal_path = owner.join("terminal.json");
    let temp = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(temp.path()).unwrap().join("active.json");
    fs::write(&path, &f.active.payload).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let custody = fs::read(prebound::terminal_path(&owner)).unwrap();
    recover_with(
        &path,
        &f.active,
        &"d".repeat(64),
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    let deadline = hostproc::monotonic_ms() + 10_000;
    let chain = Chain::open(&f.active, deadline).unwrap();
    let result = chain.result().json().unwrap();
    assert_eq!(result["blocking_reason"], REASON);
    assert_eq!(result["stale_owner_recovered"], true);
    let terminal = data::unique_json(&fs::read(directory(&owner).join(TERMINAL)).unwrap()).unwrap();
    assert_eq!(terminal["frontier"], "launched_custody_result_unpublished");
    assert_eq!(
        terminal["custody_terminal"]["digest"],
        json!(failed.blob().digest)
    );
    assert_eq!(fs::read(prebound::terminal_path(&owner)).unwrap(), custody);
    // The typed failure reader never adopts the stale result.
    assert!(crate::native_guest::owner_failure::Chain::open(&f.active, deadline).is_err());
    // A replaced custody terminal invalidates the bound closure.
    let p = prebound::terminal_path(&owner);
    fs::remove_file(&p).unwrap();
    fs::write(&p, &custody).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(chain.check(deadline).is_err());
}

/// lane C: the Containerization owner_lost closure never closes a QEMU owner,
/// before or after lane Q's prelaunch closure (one closing family per class).
#[test]
fn the_containerization_owner_lost_closure_never_closes_a_qemu_owner() {
    use crate::native_guest::owner_lost;
    let f = fixture_with(false);
    let deadline = hostproc::monotonic_ms() + 10_000;
    let custody = prebound::terminal_path(&f.active.owner_evidence_root);
    assert!(owner_lost::close(&f.active, deadline).is_err());
    assert!(!fsio::lexists(&custody));
    recover_with(
        &f.active_path,
        &f.active,
        &"d".repeat(64),
        &AtomicI32::new(0),
        &stale,
    )
    .unwrap();
    let chain = Chain::open(&f.active, deadline).unwrap();
    assert!(owner_lost::close(&f.active, deadline).is_err());
    assert!(!fsio::lexists(&custody));
    chain.check(deadline).unwrap();
}
