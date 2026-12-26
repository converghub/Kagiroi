use super::*;
use crate::native_guest::resources::Resources;
use crate::{
    native_guest::{prebound, qemu_profile, qemu_stopped},
    reserved_publication,
    scheduler::Active,
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicI32, Ordering},
    },
    time::{Duration, Instant},
};

/// Real supervised controller wait plus explicitly synthetic guest receipt.
/// These fixtures never start a guest or claim guest/release acceptance.
pub(crate) struct Fixture {
    pub _temp: tempfile::TempDir,
    pub active: Active,
    pub frozen: Frozen,
    pub launch: Launch,
    pub run: supervise::Supervised,
    pub stopped: GuestStop,
    pub publications: reserved_publication::Owner,
    pub deadline: u64,
}
#[derive(Clone, Copy)]
pub(crate) enum Exit {
    Nonzero,
    Timeout,
    Signal,
}
fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}
pub(crate) fn fixture(kind: Exit) -> Fixture {
    let (temp, mut active, mut pre) = prebound::fixture();
    let root = fs::canonicalize(temp.path()).unwrap();
    let selected = qemu_profile::tests::SELECTED;
    let output = root.join("runtime");
    fs::create_dir(&output).unwrap();
    let mut projection = qemu_profile::tests::fixture(selected);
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
    let mut signer = super::super::launch::Signer::new().unwrap();
    let birth = hostproc::observe_detail(std::process::id() as i32).unwrap();
    pre["workload"] = json!(Workload::QemuHvf(selected.workload()));
    pre["owner_pid"] = json!(birth.pid);
    pre["owner_start_token"] = json!(birth.start_token);
    pre["launch_verification_key"] = json!(signer.verification_key());
    pre["projection_digest"] = json!(fsio::sha256_label(&data::encode(&projection)));
    qemu_stopped::tests::write(&prebound::path(&owner), &pre);
    active.pid = i64::from(birth.pid);
    active.identity = birth.start_token.strip_prefix("sha256:").unwrap().into();
    active.value["process_custody"]["prebound_digest"] =
        json!(fsio::sha256_label(&data::encode(&pre)));
    crate::native_guest::observed_result::tests::seed(&mut active, &pre, &projection, &root);
    let frozen = Frozen::read(&active).unwrap();
    let publications = reserved_publication::Owner::prepare(&owner).unwrap();
    let resources = Resources::qemu(&frozen, &publications).unwrap();
    let interrupt = Arc::new(AtomicI32::new(0));
    let marker = root.join("controller-executed.json");
    let argv=match kind{
        Exit::Nonzero=>vec![b"/bin/sh".to_vec(),b"-c".to_vec(),b"exit 7".to_vec()],
        Exit::Timeout=>vec![b"/bin/sleep".to_vec(),b"5".to_vec()],
        Exit::Signal=>vec![b"/bin/sh".to_vec(),b"-c".to_vec(),b"printf '%s\\n' '{\"schema\":\"synthetic.executed.v1\",\"executed\":true}' > controller-executed.json; exec /bin/sleep 5".to_vec()],
    };
    let signal_thread = if matches!(kind, Exit::Signal) {
        let flag = interrupt.clone();
        Some(std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                if fs::read(&marker)
                    .ok()
                    .and_then(|b| data::unique_json(&b).ok())
                    == Some(json!({"schema":"synthetic.executed.v1","executed":true}))
                {
                    flag.store(libc::SIGTERM, Ordering::SeqCst);
                    break;
                }
                assert!(Instant::now() < until, "controller exec handshake missing");
                std::thread::sleep(Duration::from_millis(5));
            }
        }))
    } else {
        None
    };
    let spawn = supervise::Spawn {
        argv,
        env: vec![],
        cwd: root,
        timeout_secs: Some(if matches!(kind, Exit::Timeout) { 1 } else { 10 }),
        stdout: None,
    };
    let mut launch = None;
    let run = supervise::run(&spawn, &interrupt, |birth| {
        launch = Some(super::super::launch::publish(
            &frozen,
            &mut signer,
            birth,
            &resources,
            &mut || Ok(()),
        )?);
        Ok(())
    });
    if let Some(thread) = signal_thread {
        thread.join().unwrap();
    }
    assert!(
        run.spawned && run.exited.is_some() && run.cleanup_complete(),
        "{run:?}"
    );
    assert_ne!(run.exit_code, 0);
    let mut receipt = qemu_stopped::tests::receipt(selected, &projection, &label('a'));
    receipt["process_id"] = json!(if run.pid == 4242 { 4243 } else { 4242 });
    qemu_stopped::tests::write(&output.join("guest-terminal.json"), &receipt);
    let deadline = hostproc::monotonic_ms() + 10000;
    let stopped = GuestStop::Receipt(Stopped::Qemu(
        qemu_stopped::Stopped::open(
            selected,
            &projection,
            &"d".repeat(64),
            &label('a'),
            &mut crate::protected_assets::Reader::default(),
            deadline,
        )
        .unwrap(),
    ));
    Fixture {
        _temp: temp,
        active,
        frozen,
        launch: launch.unwrap(),
        run,
        stopped,
        publications,
        deadline,
    }
}
pub(crate) fn publish(f: &Fixture) -> Failed {
    publish_failure(&f.frozen, &f.launch, &f.run, &f.stopped, f.deadline, || {
        Ok(())
    })
    .unwrap()
}

#[test]
fn only_installed_managed_signals_can_use_the_missing_child_result_contract() {
    // The verdict mapping never replaces the separately observed raw wait.
    // These are pure predicate cases, not claims of actual signal delivery.
    for signal in [libc::SIGHUP, libc::SIGINT, libc::SIGTERM] {
        for raw in [0, 7, 255] {
            let controller = Controller {
                pid: 42,
                start_token: label('c'),
                session_id: 42,
                process_group_id: 42,
                exit_code: raw,
                wait_observed: true,
                cleanup_complete: true,
                member_count: 0,
                timed_out: false,
                interrupted_by: Some(signal),
            };
            assert_eq!(
                controller.verdict().unwrap(),
                ("broker_interrupted", crate::signals::exit_code(signal))
            );
            assert_eq!(controller.exit_code, raw);
        }
    }
    for signal in [libc::SIGKILL, libc::SIGUSR1, libc::SIGQUIT, 0, -1, 64, 65] {
        let f = fixture(Exit::Nonzero);
        let mut run = f.run.clone();
        run.interrupted_by = Some(signal);
        assert!(
            publish_failure(
                &f.frozen,
                &f.launch,
                &run,
                &f.stopped,
                f.deadline,
                || Ok(())
            )
            .is_err(),
            "writer signal {signal}"
        );
        assert!(!prebound::terminal_path(f.frozen.owner()).exists());
    }
    let f = fixture(Exit::Signal);
    let failed = publish(&f);
    let original = failed.blob().json().unwrap();
    for signal in [libc::SIGKILL, libc::SIGUSR1, libc::SIGQUIT, 0, -1, 64, 65] {
        let mut value = original.clone();
        value["controller"]["interrupted_by"] = json!(signal);
        value["verdict_exit_code"] = json!(crate::signals::exit_code(signal));
        qemu_stopped::tests::write(&failed.blob().path, &value);
        let bytes = fs::read(&failed.blob().path).unwrap();
        assert!(
            Failed::read(&f.frozen, &f.launch, f.deadline).is_err(),
            "reader signal {signal}"
        );
        assert_eq!(fs::read(&failed.blob().path).unwrap(), bytes);
    }
}

#[test]
fn live_failures_bind_real_nonzero_timeout_and_managed_signal_waits() {
    for (kind, reason) in [
        (Exit::Nonzero, "wrapped_command_failed"),
        (Exit::Timeout, "wrapped_command_timeout"),
        (Exit::Signal, "broker_interrupted"),
    ] {
        let f = fixture(kind);
        let failed = publish(&f);
        failed.check(&f.frozen, &f.launch, f.deadline).unwrap();
        assert_eq!(failed.reason(), reason);
        assert_eq!(failed.binding()["controller_exit_code"], f.run.exit_code);
        assert_eq!(failed.binding()["controller_wait_observed"], true);
        assert!(
            crate::native_guest::terminal::Successful::read(&f.frozen, &f.launch, f.deadline)
                .is_err()
        );
        assert_eq!(
            failed.blob().json().unwrap()["controller"]["interrupted_by"],
            json!(f.run.interrupted_by)
        );
        for flag in ["acceptance_eligible", "release_proof", "direct_merge"] {
            assert_eq!(failed.blob().json().unwrap()[flag], false);
        }
    }
}

#[test]
fn a_flag_or_session_empty_without_the_original_actual_wait_never_mints_failure() {
    for case in 0..6 {
        let f = fixture(Exit::Nonzero);
        let mut run = f.run.clone();
        match case {
            0 => run.exited = None,
            1 => run.spawned = false,
            2 => run.cleanup_error = Some("unknown".into()),
            3 => run.pid += 1,
            4 => run.start_token = label('9'),
            5 => {
                run.exit_code = 0;
                run.timed_out = false;
                run.interrupted_by = None;
            }
            _ => unreachable!(),
        }
        assert!(
            publish_failure(
                &f.frozen,
                &f.launch,
                &run,
                &f.stopped,
                f.deadline,
                || Ok(())
            )
            .is_err()
        );
        assert!(!prebound::terminal_path(f.frozen.owner()).exists());
    }
}

#[test]
fn prepublication_stage_and_owner_fence_changes_preserve_the_original_frontier() {
    for name in [".terminal.stage.json", "unknown-frontier.json"] {
        let f = fixture(Exit::Nonzero);
        let before = f.frozen.blob().bytes.clone();
        let path = prebound::directory(f.frozen.owner()).join(name);
        let calls = Cell::new(0);
        let result = publish_failure(&f.frozen, &f.launch, &f.run, &f.stopped, f.deadline, || {
            let n = calls.get() + 1;
            calls.set(n);
            if n == 2 {
                fs::write(&path, b"synthetic incomplete frontier")?;
            }
            Ok(())
        });
        assert!(result.is_err());
        assert!(!prebound::terminal_path(f.frozen.owner()).exists());
        assert_eq!(fs::read(&path).unwrap(), b"synthetic incomplete frontier");
        assert_eq!(f.frozen.blob().bytes, before);
    }
    let f = fixture(Exit::Nonzero);
    assert!(
        publish_failure(
            &f.frozen,
            &f.launch,
            &f.run,
            &f.stopped,
            f.deadline,
            || Err(invalid())
        )
        .is_err()
    );
    assert!(!prebound::terminal_path(f.frozen.owner()).exists());
}

#[test]
fn a_failed_reader_latches_stage_changes_and_rejects_rebound_wait_and_cleanup() {
    let f = fixture(Exit::Nonzero);
    let failed = publish(&f);
    let path = prebound::directory(f.frozen.owner()).join(".terminal.write.json");
    fs::write(&path, b"partial").unwrap();
    assert!(failed.check(&f.frozen, &f.launch, f.deadline).is_err());
    fs::remove_file(&path).unwrap();
    assert!(failed.check(&f.frozen, &f.launch, u64::MAX).is_err());
    for case in 0..6 {
        let f = fixture(Exit::Nonzero);
        let failed = publish(&f);
        let mut value = failed.blob().json().unwrap();
        match case {
            0 => value["controller"]["wait_observed"] = json!(false),
            1 => value["controller"]["cleanup_complete"] = json!(false),
            2 => value["guest_stopped"]["guest_cleanup_complete"] = json!(false),
            3 => value["blocking_reason"] = json!("not_applicable"),
            4 => value["acceptance_eligible"] = json!(true),
            5 => value["foreign"] = Value::Null,
            _ => unreachable!(),
        }
        qemu_stopped::tests::write(&failed.blob().path, &value);
        assert!(Failed::read(&f.frozen, &f.launch, f.deadline).is_err());
    }
}

#[test]
fn an_absent_guest_receipt_is_a_typed_variant_that_a_later_receipt_invalidates() {
    let f = fixture(Exit::Nonzero);
    let projection = f.launch.inputs().projection().json().unwrap();
    let receipt = GuestStop::receipt_path(&projection).unwrap();
    let bytes = fs::read(&receipt).unwrap();
    fs::remove_file(&receipt).unwrap();
    let absent = GuestStop::absent(&projection, f.deadline).unwrap();
    let failed =
        publish_failure(&f.frozen, &f.launch, &f.run, &absent, f.deadline, || Ok(())).unwrap();
    assert_eq!(failed.reason(), "wrapped_command_failed");
    assert_eq!(failed.exit_code(), 7);
    let binding = failed.binding();
    assert!(binding["guest_stopped"].is_null());
    assert_eq!(binding["guest_stop_receipt_present"], false);
    assert_eq!(binding["controller_wait_observed"], true);
    let reread = Failed::read(&f.frozen, &f.launch, f.deadline).unwrap();
    assert_eq!(reread.blob().digest, failed.blob().digest);
    // A receipt appearing afterwards is not silently adopted by either read.
    fs::write(&receipt, &bytes).unwrap();
    assert!(failed.check(&f.frozen, &f.launch, f.deadline).is_err());
    assert!(Failed::read(&f.frozen, &f.launch, f.deadline).is_err());
    // A present receipt can never be published as absent.
    let f = fixture(Exit::Timeout);
    let projection = f.launch.inputs().projection().json().unwrap();
    assert!(GuestStop::absent(&projection, f.deadline).is_err());
    assert!(!prebound::terminal_path(f.frozen.owner()).exists());
}
