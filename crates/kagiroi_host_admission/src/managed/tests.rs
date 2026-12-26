use super::*;
use std::cell::{Cell, RefCell};

const GIB: u64 = 1 << 30;
#[derive(Clone)]
struct FakeHost {
    disk: Cell<Result<Option<u64>, ()>>,
    relief: Cell<bool>,
    cancelled: RefCell<Vec<String>>,
    terminal_ok: Cell<bool>,
    parent_ok: Cell<bool>,
    feedback_ok: Cell<bool>,
    available: Cell<Option<u64>>,
}
impl super::super::Host for FakeHost {
    fn memory_bytes(&self) -> Option<u64> {
        Some(64 * GIB)
    }
    fn available_memory_bytes(&self) -> Option<u64> {
        self.available.get()
    }
    fn boot_session(&self) -> Option<String> {
        Some("boot-fixture".into())
    }
    fn settle_task_owner(&self, _: &TaskOwner) -> Verdict {
        Verdict::Keep
    }
    fn probe_waiter_owner(&self, _: &Waiter) -> WaiterVerdict {
        WaiterVerdict::Live
    }
}
impl Host for FakeHost {
    fn storage_available(&self, _: &Path, _: &Owner) -> Result<Option<u64>, AdmissionError> {
        self.disk
            .get()
            .map_err(|_| rejected("fixture_statvfs_failure"))
    }
    fn storage_relief(&self, _: &Owner) -> bool {
        self.relief.get()
    }
    fn verify_owner(&self, owner: &Owner) -> Result<(), AdmissionError> {
        if self.cancelled.borrow().contains(&owner.nonce) {
            Err(rejected("owner_cancelled_or_stale"))
        } else {
            Ok(())
        }
    }
    fn verify_parent(&self, _: &Owner, _: &Owner) -> Result<(), AdmissionError> {
        if self.parent_ok.get() {
            Ok(())
        } else {
            Err(rejected("unverified_parent"))
        }
    }
    fn verify_feedback(&self, _: &Owner, _: FeedbackKind) -> Result<(), AdmissionError> {
        if self.feedback_ok.get() {
            Ok(())
        } else {
            Err(rejected("unverified_feedback_work"))
        }
    }
    fn verify_terminal(&self, _: &Owner, _: &Terminal) -> Result<(), AdmissionError> {
        if self.terminal_ok.get() {
            Ok(())
        } else {
            Err(rejected("terminal_not_verified"))
        }
    }
}
struct World {
    _temp: tempfile::TempDir,
    checkout: PathBuf,
    config: HostRamConfig,
    host: FakeHost,
}
impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let checkout = fs::canonicalize(temp.path()).unwrap().join("checkout");
        fs::create_dir(&checkout).unwrap();
        let config = HostRamConfig {
            ledger_dir: Some(temp.path().join("private/ledger")),
            admission_wait_ms: 0,
            ..Default::default()
        };
        Self {
            _temp: temp,
            checkout,
            config,
            host: FakeHost {
                disk: Cell::new(Ok(None)),
                relief: Cell::new(false),
                cancelled: RefCell::new(vec![]),
                terminal_ok: Cell::new(true),
                parent_ok: Cell::new(true),
                available: Cell::new(Some(48 * GIB)),
                feedback_ok: Cell::new(true),
            },
        }
    }
    fn owner(&self, nonce: &str, phase: Phase) -> Owner {
        Owner {
            checkout: path_text(&self.checkout).unwrap(),
            checkout_identity: dir_identity(&self.checkout).unwrap(),
            action_digest: "a".repeat(64),
            source_generation: "b".repeat(64),
            epoch: 1,
            nonce: nonce.into(),
            pid: std::process::id(),
            process_birth: "birth-fixture".into(),
            boot_session: "boot-fixture".into(),
            scope: "fixture".into(),
            phase,
            execution_class: ExecutionClass::AuthorityFreeLocalDiagnostic,
        }
    }
    fn request(&self, nonce: &str, bytes: u64) -> RootRequest {
        RootRequest {
            owner: self.owner(nonce, Phase::DevelopmentCycle),
            bytes,
            resident_bytes: 4 * GIB,
            work: Work::Heavy,
        }
    }
    fn acquire(&self, request: &RootRequest) -> Lease {
        match try_acquire_root(&self.config, request, None, &self.host)
            .unwrap()
            .1
        {
            Attempt::Admitted(lease) => lease,
            _ => panic!("expected admitted"),
        }
    }
    fn ledger(&self) -> Ledger {
        read_stored(&self.config.dir().unwrap())
            .unwrap()
            .existing()
            .unwrap()
            .unwrap()
    }
    fn terminal(&self) -> Completion {
        Completion::Ended(Terminal {
            reference: "original-flight/terminal.json".into(),
            bytes_digest: "c".repeat(64),
            observation_scope: "same_posix_session".into(),
        })
    }
    fn legacy(&self, task_id: &str, ticket: Option<u64>) -> super::super::Attempt {
        super::super::try_acquire(
            &self.config.dir().unwrap(),
            &self.config,
            &StageRequest {
                store_root: &self.checkout,
                task_id,
                generation: 1,
                stage: Stage::DevelopmentCycle,
                lane: &self.checkout,
                run: RunEnd::NotStarted,
            },
            ticket,
            &self.host,
        )
        .unwrap()
        .1
    }
}

#[test]
fn concurrent_disk_demand_admits_exactly_one_root_and_not_its_children_twice() {
    let w = World::new();
    w.host.disk.set(Ok(Some(DISK_FLOOR + DISK_GROWTH)));
    drop(lock(&w.config.dir().unwrap()).unwrap());
    let barrier = std::sync::Barrier::new(2);
    let outcomes = std::thread::scope(|scope| {
        let handles = ["build", "live"].map(|name| {
            let config = &w.config;
            let host = w.host.clone();
            let barrier = &barrier;
            let mut request = w.request(name, 12 * GIB);
            if name == "live" {
                request.owner.phase = Phase::LiveTarget;
            }
            scope.spawn(move || {
                barrier.wait();
                try_acquire_root(config, &request, None, &host).unwrap()
            })
        });
        handles.map(|handle| handle.join().unwrap())
    });
    let mut admitted = None;
    for (record, attempt) in outcomes {
        match attempt {
            Attempt::Admitted(lease) => assert!(admitted.replace(lease).is_none()),
            Attempt::Refused => {
                assert_eq!(record["reason"], "host_storage_headroom_insufficient");
                assert_eq!(record["storage"]["held_heavy_roots"], 1);
            }
            Attempt::Waiting { .. } => panic!("storage refusal must not block maintenance"),
        }
    }
    let root = admitted.unwrap();
    begin(&root, &w.host).unwrap();
    let (_, child) = borrow_child(
        &w.config,
        root.reference(),
        w.owner("child", Phase::Worker),
        4 * GIB,
        4 * GIB,
        &w.host,
    )
    .unwrap();
    w.host.disk.set(Ok(Some(DISK_FLOOR + 2 * DISK_GROWTH)));
    let second = w.acquire(&w.request("second", 12 * GIB));
    finish(&child, Completion::NotStarted, &w.host).unwrap();
    finish(&second, Completion::NotStarted, &w.host).unwrap();
    finish(&root, Completion::Unknown("held".into()), &w.host).unwrap();
    w.host.disk.set(Ok(Some(DISK_FLOOR + DISK_GROWTH)));
    let next = w.request("later", 12 * GIB);
    assert!(matches!(
        try_acquire_root(&w.config, &next, None, &w.host).unwrap().1,
        Attempt::Refused
    ));
    finish(&root, w.terminal(), &w.host).unwrap();
    finish(&w.acquire(&next), Completion::NotStarted, &w.host).unwrap();
    assert_eq!(w.ledger().root_count(), 0);
}

#[test]
fn disk_estimate_is_device_local_and_only_verified_relief_can_skip_it() {
    let w = World::new();
    let root = w.acquire(&w.request("fixture", 12 * GIB));
    let mut next = w.request("next", 12 * GIB);
    next.owner.scope = "storage-lifecycle-maintain".into();
    w.host.disk.set(Ok(Some(DISK_FLOOR + DISK_GROWTH)));
    let mut ledger = w.ledger();
    ledger.managed_roots[0].owner.checkout_identity.0 ^= 1;
    let mut record = json!({});
    assert_eq!(
        disk_refusal(
            &w.config.dir().unwrap(),
            &ledger,
            &next.owner,
            None,
            &w.host,
            &mut record
        ),
        None
    );
    assert_eq!(record["storage"]["held_heavy_roots"], 0);
    let failure = acquire_root(&w.config, &next, Instant::now(), &w.host).unwrap_err();
    assert!(
        failure
            .error
            .to_string()
            .contains("host_storage_headroom_insufficient")
    );
    assert_eq!(failure.records.len(), 1);
    // Free space that cannot be read admits nothing.
    w.host.disk.set(Err(()));
    let (report, attempt) = try_acquire_root(&w.config, &next, None, &w.host).unwrap();
    assert!(matches!(attempt, Attempt::Refused));
    assert_eq!(report["reason"], "host_storage_available_unknown");
    w.host.relief.set(true);
    finish(&w.acquire(&next), Completion::NotStarted, &w.host).unwrap();
    finish(&root, Completion::NotStarted, &w.host).unwrap();
}

#[test]
fn root_and_nested_children_account_once_and_refuse_overcommit() {
    let w = World::new();
    let root = w.acquire(&w.request("cycle", 12 * GIB));
    begin(&root, &w.host).unwrap();
    let (record, gate) = borrow_child(
        &w.config,
        root.reference(),
        w.owner("gate", Phase::HostGate),
        8 * GIB,
        2 * GIB,
        &w.host,
    )
    .unwrap();
    assert_eq!(record["host_added_bytes"], 0);
    assert_eq!(w.ledger().held_bytes(), 12 * GIB);
    assert!(
        borrow_child(
            &w.config,
            root.reference(),
            w.owner("extra", Phase::Worker),
            1,
            1,
            &w.host
        )
        .is_err()
    );
    begin(&gate, &w.host).unwrap();
    let (_, cargo) = borrow_child(
        &w.config,
        gate.reference(),
        w.owner("cargo", Phase::CargoGate),
        6 * GIB,
        6 * GIB,
        &w.host,
    )
    .unwrap();
    begin(&cargo, &w.host).unwrap();
    assert_eq!(w.ledger().held_bytes(), 12 * GIB);
    assert!(finish(&root, w.terminal(), &w.host).is_err());
    finish(&cargo, w.terminal(), &w.host).unwrap();
    finish(&gate, w.terminal(), &w.host).unwrap();
    finish(&root, w.terminal(), &w.host).unwrap();
    assert_eq!(w.ledger().held_bytes(), 0);
}

#[test]
fn unknown_child_survives_drop_owner_loss_and_outer_terminal() {
    let w = World::new();
    let root = w.acquire(&w.request("root", 12 * GIB));
    begin(&root, &w.host).unwrap();
    let (_, child) = borrow_child(
        &w.config,
        root.reference(),
        w.owner("child", Phase::CargoGate),
        8 * GIB,
        8 * GIB,
        &w.host,
    )
    .unwrap();
    begin(&child, &w.host).unwrap();
    let reference = child.reference().clone();
    finish(
        &child,
        Completion::Unknown("cleanup_complete_false".into()),
        &w.host,
    )
    .unwrap();
    drop(child);
    w.host
        .cancelled
        .borrow_mut()
        .extend(["root".into(), "child".into()]);
    super::super::reconcile(&w.config, &w.host).unwrap();
    assert_eq!(w.ledger().held_bytes(), 12 * GIB);
    assert_eq!(w.ledger().child_grants.len(), 1);
    assert!(finish(&root, w.terminal(), &w.host).is_err());
    let recovery = recovery_lease(&w.config, &reference).unwrap();
    assert!(begin(&recovery, &w.host).is_err());
    w.host.terminal_ok.set(false);
    assert!(finish(&recovery, w.terminal(), &w.host).is_err());
    assert_eq!(w.ledger().child_grants.len(), 1);
    w.host.terminal_ok.set(true);
    finish(&recovery, w.terminal(), &w.host).unwrap();
    finish(&root, w.terminal(), &w.host).unwrap();
    assert_eq!(w.ledger().held_bytes(), 0);
}

#[test]
fn spoofed_owner_source_action_nonce_phase_or_parent_is_refused() {
    let w = World::new();
    let root = w.acquire(&w.request("root", 12 * GIB));
    begin(&root, &w.host).unwrap();
    for field in 0..6 {
        let mut reference = root.reference().clone();
        match field {
            0 => reference.owner.action_digest = "c".repeat(64),
            1 => reference.owner.source_generation = "c".repeat(64),
            2 => reference.owner.nonce = "other".into(),
            3 => reference.owner.epoch += 1,
            4 => reference.owner.phase = Phase::Worker,
            _ => reference.owner.process_birth = "different-process".into(),
        }
        assert!(reopen(&w.config, &reference, &w.host).is_err());
        assert!(
            borrow_child(
                &w.config,
                &reference,
                w.owner("child", Phase::CargoGate),
                8 * GIB,
                8 * GIB,
                &w.host
            )
            .is_err()
        );
    }
    w.host.parent_ok.set(false);
    assert!(
        borrow_child(
            &w.config,
            root.reference(),
            w.owner("child", Phase::CargoGate),
            8 * GIB,
            8 * GIB,
            &w.host
        )
        .is_err()
    );
    w.host.parent_ok.set(true);
    let mut child = w.owner("different-source", Phase::CargoGate);
    child.source_generation = "f".repeat(64);
    assert!(
        borrow_child(
            &w.config,
            root.reference(),
            child,
            8 * GIB,
            8 * GIB,
            &w.host
        )
        .is_err()
    );
    assert!(w.ledger().child_grants.is_empty());
}

#[test]
fn cancellation_after_grant_refuses_spawn_and_only_unstarted_release_succeeds() {
    let w = World::new();
    let root = w.acquire(&w.request("root", 12 * GIB));
    w.host.cancelled.borrow_mut().push("root".into());
    assert!(begin(&root, &w.host).is_err());
    finish(&root, Completion::NotStarted, &w.host).unwrap();
    assert_eq!(w.ledger().held_bytes(), 0);
    w.host.cancelled.borrow_mut().clear();
    let root = w.acquire(&w.request("started", 12 * GIB));
    // A reopened reference has no authority to say that nothing started.
    let recovery = recovery_lease(&w.config, root.reference()).unwrap();
    assert!(finish(&recovery, Completion::NotStarted, &w.host).is_err());
    begin(&root, &w.host).unwrap();
    assert!(finish(&root, Completion::NotStarted, &w.host).is_err());
    assert_eq!(w.ledger().held_bytes(), 12 * GIB);
}

#[test]
fn task_and_broker_share_fifo_both_directions() {
    let w = World::new();
    let roots: Vec<_> = (0..4)
        .map(|i| w.acquire(&w.request(&format!("root{i}"), 12 * GIB)))
        .collect();
    let task_ticket = match w.legacy("task", None) {
        super::super::Attempt::Waiting { ticket, .. } => ticket,
        _ => panic!(),
    };
    let request = w.request("later", 12 * GIB);
    let managed_ticket = match try_acquire_root(&w.config, &request, None, &w.host)
        .unwrap()
        .1
    {
        Attempt::Waiting { ticket, .. } => ticket,
        _ => panic!(),
    };
    assert!(task_ticket < managed_ticket);
    finish(&roots[0], Completion::NotStarted, &w.host).unwrap();
    assert!(matches!(
        try_acquire_root(&w.config, &request, Some(managed_ticket), &w.host)
            .unwrap()
            .1,
        Attempt::Waiting { .. }
    ));
    let task = match w.legacy("task", Some(task_ticket)) {
        super::super::Attempt::Admitted(lease) => lease,
        _ => panic!(),
    };
    super::super::release(&task, "fixture-not-started").unwrap();
    let managed = match try_acquire_root(&w.config, &request, Some(managed_ticket), &w.host)
        .unwrap()
        .1
    {
        Attempt::Admitted(lease) => lease,
        _ => panic!(),
    };
    let another = w.request("older-managed", 12 * GIB);
    let ticket = match try_acquire_root(&w.config, &another, None, &w.host)
        .unwrap()
        .1
    {
        Attempt::Waiting { ticket, .. } => ticket,
        _ => panic!(),
    };
    assert!(matches!(
        w.legacy("younger-task", None),
        super::super::Attempt::Waiting { .. }
    ));
    finish(&managed, Completion::NotStarted, &w.host).unwrap();
    assert!(matches!(
        try_acquire_root(&w.config, &another, Some(ticket), &w.host)
            .unwrap()
            .1,
        Attempt::Admitted(_)
    ));
    assert_eq!(w.ledger().held_bytes(), 48 * GIB);
}

#[test]
fn feedback_reserve_is_subtracted_and_small_work_passes_heavy_saturation() {
    let mut w = World::new();
    w.config.feedback = FeedbackPolicy {
        reserved_bytes: 4 * GIB,
        max_root_bytes: GIB,
        max_roots: 2,
        max_execution_ms: 30_000,
        allowed: vec![FeedbackKind::SourceJsonContract],
    };
    let _roots: Vec<_> = (0..2)
        .map(|i| w.acquire(&w.request(&format!("root{i}"), 12 * GIB)))
        .collect();
    let heavy = w.request("heavy-head", 12 * GIB);
    let ticket = match try_acquire_root(&w.config, &heavy, None, &w.host)
        .unwrap()
        .1
    {
        Attempt::Waiting { ticket, .. } => ticket,
        _ => panic!(),
    };
    let feedback = |nonce: &str| RootRequest {
        owner: w.owner(nonce, Phase::Feedback),
        bytes: GIB,
        resident_bytes: GIB,
        work: Work::Feedback(FeedbackKind::SourceJsonContract),
    };
    let first = w.acquire(&feedback("short1"));
    let second = w.acquire(&feedback("short2"));
    assert_eq!(first.max_execution_ms, Some(30_000));
    assert_eq!(w.ledger().held_bytes(), 26 * GIB);
    assert_eq!(w.ledger().root_count(), 4);
    assert!(matches!(
        super::super::diagnostic_entry(&w.config,GIB,&w.host).err().unwrap(),
        AdmissionError::Rejected(reason) if reason == "host_ram_root_limit_or_older_ticket"
    ));
    assert_eq!(w.ledger().heavy_root_count(), 2);
    assert!(matches!(
        try_acquire_root(&w.config, &feedback("short3"), None, &w.host)
            .unwrap()
            .1,
        Attempt::Waiting { .. }
    ));
    assert!(matches!(
        try_acquire_root(&w.config, &heavy, Some(ticket), &w.host)
            .unwrap()
            .1,
        Attempt::Waiting { .. }
    ));
    finish(&first, Completion::NotStarted, &w.host).unwrap();
    finish(&second, Completion::NotStarted, &w.host).unwrap();
    assert!(matches!(
        w.legacy("task", None),
        super::super::Attempt::Waiting { .. }
    ));
}

#[test]
fn heavy_cannot_claim_feedback_by_name_or_forge_planner_attestation() {
    let mut w = World::new();
    w.config.feedback = FeedbackPolicy {
        reserved_bytes: GIB,
        max_root_bytes: GIB,
        max_roots: 1,
        max_execution_ms: 30_000,
        allowed: vec![FeedbackKind::SourceJsonContract],
    };
    let mut request = RootRequest {
        owner: w.owner("feedback", Phase::CargoGate),
        bytes: GIB,
        resident_bytes: GIB,
        work: Work::Feedback(FeedbackKind::SourceJsonContract),
    };
    assert!(try_acquire_root(&w.config, &request, None, &w.host).is_err());
    request.owner.phase = Phase::Feedback;
    w.host.feedback_ok.set(false);
    assert!(try_acquire_root(&w.config, &request, None, &w.host).is_err());
    w.host.feedback_ok.set(true);
    request.resident_bytes = 0;
    let lease = w.acquire(&request);
    begin(&lease, &w.host).unwrap();
    assert!(
        borrow_child(
            &w.config,
            lease.reference(),
            w.owner("cargo", Phase::CargoGate),
            GIB,
            GIB,
            &w.host
        )
        .is_err()
    );
}

#[test]
fn reduced_stage_bytes_keep_four_total_roots_and_unknown_still_occupies_one() {
    let mut w = World::new();
    w.config.development_cycle_bytes = 5 * GIB;
    w.config.xtask_producer_build_bytes = 5 * GIB;
    let roots: Vec<_> = (0..4)
        .map(|i| w.acquire(&w.request(&format!("small-{i}"), 5 * GIB)))
        .collect();
    assert_eq!(w.ledger().held_bytes(), 20 * GIB);
    assert_eq!(w.ledger().root_count(), 4);
    let later = w.request("small-fifth", 5 * GIB);
    let (record, attempt) = try_acquire_root(&w.config, &later, None, &w.host).unwrap();
    let Attempt::Waiting { ticket, .. } = attempt else {
        panic!("fifth root admitted: {record}");
    };
    assert_eq!(record["budget"]["root_limit"], 4);
    assert_eq!(record["budget"]["held_roots"], 4);
    assert!(matches!(
        w.legacy("legacy-later", None),
        super::super::Attempt::Waiting { .. }
    ));
    begin(&roots[0], &w.host).unwrap();
    finish(
        &roots[0],
        Completion::Unknown("still_unconfirmed".into()),
        &w.host,
    )
    .unwrap();
    assert!(matches!(
        try_acquire_root(&w.config, &later, Some(ticket), &w.host)
            .unwrap()
            .1,
        Attempt::Waiting { .. }
    ));
    finish(&roots[0], w.terminal(), &w.host).unwrap();
    assert!(matches!(
        w.legacy("legacy-later", Some(ticket + 1)),
        super::super::Attempt::Waiting { .. }
    ));
    assert!(matches!(
        try_acquire_root(&w.config, &later, Some(ticket), &w.host)
            .unwrap()
            .1,
        Attempt::Admitted(_)
    ));
    assert_eq!(w.ledger().root_count(), 4);
}

#[test]
fn restart_settles_only_an_entire_confirmed_previous_boot_tree() {
    const OLD: &str = "11111111-1234-4321-8765-0123456789AB";
    const CURRENT: &str = "22222222-1234-4321-8765-0123456789AB";
    let w = World::new();
    let root = w.acquire(&w.request("previous", 12 * GIB));
    begin(&root, &w.host).unwrap();
    let (_, gate) = borrow_child(
        &w.config,
        root.reference(),
        w.owner("gate", Phase::HostGate),
        8 * GIB,
        GIB,
        &w.host,
    )
    .unwrap();
    begin(&gate, &w.host).unwrap();
    let (_, leaf) = borrow_child(
        &w.config,
        gate.reference(),
        w.owner("cargo", Phase::CargoGate),
        GIB,
        GIB,
        &w.host,
    )
    .unwrap();
    begin(&leaf, &w.host).unwrap();
    let _current = w.acquire(&w.request("live", 12 * GIB));
    let mut ledger = w.ledger();
    for r in &mut ledger.managed_roots {
        r.owner.boot_session = if r.grant_id == root.reference().grant_id {
            OLD
        } else {
            CURRENT
        }
        .into();
    }
    for child in &mut ledger.child_grants {
        child.owner.boot_session = OLD.into();
    }
    ledger.validate().unwrap();
    let state = serde_json::to_value(&ledger).unwrap();
    for boot in [
        None,
        Some("invalid"),
        Some("00000000-0000-0000-0000-000000000000"),
    ] {
        assert!(!settle_previous_boot(
            &mut ledger,
            boot,
            0,
            |_| true,
            |_| true,
            |_, _| false
        ));
    }
    assert!(!settle_previous_boot(
        &mut ledger,
        Some(CURRENT),
        0,
        |_| false,
        |_| true,
        |_, _| false
    ));
    assert!(!settle_previous_boot(
        &mut ledger,
        Some(CURRENT),
        0,
        |_| true,
        |_| false,
        |_, _| false
    ));
    assert_eq!(serde_json::to_value(&ledger).unwrap(), state);
    let mut remounted_ledger = ledger.clone();
    let old = remounted_ledger
        .managed_roots
        .iter_mut()
        .find(|r| r.owner.boot_session == OLD)
        .unwrap();
    let (dev, ino) = old.owner.checkout_identity;
    old.owner.checkout_identity = (dev ^ 1, ino);
    for child in &mut remounted_ledger.child_grants {
        child.owner.checkout_identity = (dev ^ 1, ino);
    }
    let attempt = |l: &mut Ledger, confirm: bool| {
        settle_previous_boot(
            l,
            Some(CURRENT),
            100,
            |_| true,
            |_| true,
            |r, device| confirm && device == dev && r.grant_id == root.reference().grant_id,
        )
    };
    assert!(!attempt(&mut remounted_ledger, false));
    let mut replaced = remounted_ledger.clone();
    for old in &mut replaced.managed_roots {
        old.owner.checkout_identity.1 = ino ^ 1;
    }
    assert!(!attempt(&mut replaced, true));
    assert!(attempt(&mut remounted_ledger, true));
    assert_eq!(remounted_ledger.managed_roots.len(), 1);
    assert!(remounted_ledger.child_grants.is_empty());
    assert!(settle_previous_boot(
        &mut ledger,
        Some(CURRENT),
        123,
        |r| r.owner.boot_session == OLD,
        |_| true,
        |_, _| false
    ));
    ledger.validate().unwrap();
    assert_eq!(ledger.managed_roots.len(), 1);
    assert_eq!(ledger.managed_roots[0].owner.boot_session, CURRENT);
    assert!(ledger.child_grants.is_empty());
    assert_eq!(ledger.managed_history.len(), 3);
    assert!(
        ledger
            .managed_history
            .iter()
            .all(|h| h.reason == "owner_lost_before_restart"
                && h.owner.boot_session == OLD
                && h.terminal.is_none())
    );
    assert!(!settle_previous_boot(
        &mut ledger,
        Some(CURRENT),
        124,
        |_| true,
        |_| true,
        |_, _| false
    ));
}

#[test]
fn a_lost_flight_of_this_boot_ends_with_its_whole_family() {
    const OLD: &str = "11111111-1234-4321-8765-0123456789AB";
    const CURRENT: &str = "22222222-1234-4321-8765-0123456789AB";
    let w = World::new();
    let lost = w.acquire(&w.request("lost", 12 * GIB));
    begin(&lost, &w.host).unwrap();
    let (_, gate) = borrow_child(
        &w.config,
        lost.reference(),
        w.owner("gate", Phase::HostGate),
        8 * GIB,
        GIB,
        &w.host,
    )
    .unwrap();
    begin(&gate, &w.host).unwrap();
    let running = w.acquire(&w.request("running", 12 * GIB));
    let previous = w.acquire(&w.request("previous", 12 * GIB));
    let mut ledger = w.ledger();
    for root in &mut ledger.managed_roots {
        root.owner.boot_session = if root.grant_id == previous.reference().grant_id {
            OLD
        } else {
            CURRENT
        }
        .into();
    }
    for child in &mut ledger.child_grants {
        child.owner.boot_session = CURRENT.into();
    }
    ledger.validate().unwrap();
    let state = serde_json::to_value(&ledger).unwrap();
    // Without this boot's identity no process number means anything.
    for boot in [None, Some("invalid")] {
        assert!(!settle_lost_owners(&mut ledger, boot, 0, |_, _| true));
    }
    assert!(!settle_lost_owners(
        &mut ledger,
        Some(CURRENT),
        0,
        |_, _| false
    ));
    assert_eq!(serde_json::to_value(&ledger).unwrap(), state);
    // The host is asked about each root of this boot with exactly its own
    // children, and never about another boot's root.
    let asked = RefCell::new(Vec::new());
    assert!(settle_lost_owners(
        &mut ledger,
        Some(CURRENT),
        77,
        |root, children| {
            asked.borrow_mut().push((
                root.grant_id.clone(),
                children
                    .iter()
                    .map(|child| child.grant_id.clone())
                    .collect::<Vec<_>>(),
            ));
            root.grant_id == lost.reference().grant_id
        }
    ));
    assert_eq!(
        asked.into_inner(),
        [
            (
                lost.reference().grant_id.clone(),
                vec![gate.reference().grant_id.clone()]
            ),
            (running.reference().grant_id.clone(), vec![]),
        ]
    );
    ledger.validate().unwrap();
    assert_eq!(
        ledger
            .managed_roots
            .iter()
            .map(|root| root.grant_id.clone())
            .collect::<Vec<_>>(),
        [
            running.reference().grant_id.clone(),
            previous.reference().grant_id.clone()
        ]
    );
    assert!(ledger.child_grants.is_empty());
    let ended = ledger
        .managed_history
        .iter()
        .filter(|line| line.reason == LOST_OWNER_REASON)
        .count();
    assert_eq!(ended, 2, "the root and its child");
    assert!(!settle_lost_owners(
        &mut ledger,
        Some(CURRENT),
        78,
        |root, _| root.grant_id == lost.reference().grant_id
    ));
}

#[test]
fn timesync_finds_a_later_boot_only_at_a_complete_record_boundary() {
    let id = "abababab-abab-abab-abab-abababababab";
    let mut first = [0u8; 48];
    first[..8].copy_from_slice(&[0xb0, 0xbb, 48, 0, 0, 0, 0, 0]);
    let mut next = first;
    next[8..24].fill(0xab);
    let mut clock = [0u8; 32];
    clock[..8].copy_from_slice(&[0x54, 0x73, 32, 0, 0, 0, 0, 0]);
    // The payload contains a boot tag and UUID, even though this is a clock record.
    clock[8..].copy_from_slice(&next[..24]);
    let mut segment = first.to_vec();
    segment.extend_from_slice(&clock);
    segment.extend_from_slice(&clock);
    assert!(!timesync_segment_contains_boot(&segment[..], id));
    segment.extend_from_slice(&next);
    assert!(timesync_segment_contains_boot(&segment[..], id));
    assert!(!timesync_segment_contains_boot(
        &segment[..segment.len() - 1],
        id
    ));
    segment[48 + 2] = 31;
    assert!(!timesync_segment_contains_boot(&segment[..], id));
    assert!(!timesync_segment_contains_boot(&segment[80..], id));
}

#[test]
fn held_entries_and_waiters_block_policy_replacement() {
    let w = World::new();
    let root = w.acquire(&w.request("root", 12 * GIB));
    let mut changed = w.config.clone();
    changed.budget_permille = 740;
    assert!(super::super::replace_policy(&w.config.policy(), &changed).is_err());
    begin(&root, &w.host).unwrap();
    finish(&root, Completion::Unknown("end_unknown".into()), &w.host).unwrap();
    assert!(super::super::replace_policy(&w.config.policy(), &changed).is_err());
    assert!(reopen(&w.config, root.reference(), &w.host).is_err());
    assert_eq!(w.ledger().held_bytes(), 12 * GIB);
}

#[test]
fn cancelled_waiter_is_withdrawn_and_failure_retains_attempt_records() {
    let w = World::new();
    let _roots: Vec<_> = (0..4)
        .map(|i| w.acquire(&w.request(&format!("root{i}"), 12 * GIB)))
        .collect();
    let request = w.request("queued", 12 * GIB);
    let failure = acquire_root(
        &w.config,
        &request,
        Instant::now() + Duration::from_secs(60),
        &w.host,
    )
    .unwrap_err();
    assert_eq!(failure.records.len(), 2);
    assert_eq!(failure.records[1]["withdrawn"], true);
    assert!(w.ledger().managed_waiters.is_empty());
    let ticket = match try_acquire_root(&w.config, &request, None, &w.host)
        .unwrap()
        .1
    {
        Attempt::Waiting { ticket, .. } => ticket,
        _ => panic!(),
    };
    w.host.cancelled.borrow_mut().push("queued".into());
    assert!(try_acquire_root(&w.config, &request, Some(ticket), &w.host).is_err());
    assert!(withdraw_root(&w.config, &request.owner, ticket, "owner_cancelled").unwrap());
    assert_eq!(w.ledger().held_bytes(), 48 * GIB);
    assert!(w.ledger().managed_waiters.is_empty());
}

#[test]
fn policy_cannot_exceed_ledger_capacity_or_reserve_every_root_for_feedback() {
    let mut w = World::new();
    w.config.max_root_grants = super::super::MAX_ROOT_GRANTS + 1;
    assert!(w.config.validate().is_err());
    w.config.max_root_grants = 4;
    w.config.feedback = FeedbackPolicy {
        reserved_bytes: GIB,
        max_root_bytes: GIB,
        max_roots: 4,
        max_execution_ms: 30_000,
        allowed: vec![FeedbackKind::SourceJsonContract],
    };
    assert!(w.config.validate().is_err());
    w.config.feedback.max_roots = 1;
    assert_eq!(w.config.policy().heavy_root_limit(), 3);
    assert!(w.config.validate().is_ok());
}

#[test]
fn timesync_boot_header_requires_the_format_and_exact_uuid() {
    let mut header = [0u8; 48];
    header[..8].copy_from_slice(&[0xb0, 0xbb, 48, 0, 0, 0, 0, 0]);
    header[8..24].copy_from_slice(&[0xab; 16]);
    let id = "abababab-abab-abab-abab-abababababab";
    assert!(timesync_boot_matches(&header, id));
    assert!(!timesync_boot_matches(
        &header,
        "abababab-abab-abab-abab-abababababac"
    ));
    header[2] = 24;
    assert!(!timesync_boot_matches(&header, id));
}
