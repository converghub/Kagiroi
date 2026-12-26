//! The ledger's rules with the owners stubbed: a [`FakeHost`] answers for
//! every owner from a table (a Task the table does not name is live), and
//! sets the host's memory and boot session. The Task runtime's tests cover
//! what its real Task stores and run locks answer.
use super::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

const GIB: u64 = 1 << 30;
const BOOT: &str = "boot-session-of-the-tests";

/// What the tests tell the ledger about the host and the owners.
struct FakeHost {
    memory: Cell<Option<u64>>,
    boot: RefCell<Option<String>>,
    /// By Task id: what settling an entry of a lost owner finds.
    entries: RefCell<BTreeMap<String, Verdict>>,
    /// By Task id: what probing a waiter's owner finds.
    waiters: RefCell<BTreeMap<String, WaiterVerdict>>,
}

fn host(memory: u64) -> FakeHost {
    FakeHost {
        memory: Cell::new(Some(memory)),
        boot: RefCell::new(Some(BOOT.into())),
        entries: RefCell::new(BTreeMap::new()),
        waiters: RefCell::new(BTreeMap::new()),
    }
}

impl FakeHost {
    fn boot(&self, boot: Option<&str>) {
        *self.boot.borrow_mut() = boot.map(str::to_string);
    }

    fn entry(&self, task: &str, verdict: Verdict) {
        self.entries.borrow_mut().insert(task.into(), verdict);
    }

    fn waiter(&self, task: &str, verdict: WaiterVerdict) {
        self.waiters.borrow_mut().insert(task.into(), verdict);
    }
}

impl Host for FakeHost {
    fn memory_bytes(&self) -> Option<u64> {
        self.memory.get()
    }

    fn boot_session(&self) -> Option<String> {
        self.boot.borrow().clone()
    }

    fn settle_task_owner(&self, owner: &TaskOwner) -> Verdict {
        self.entries
            .borrow()
            .get(&owner.task_id)
            .cloned()
            .unwrap_or(Verdict::Keep)
    }

    fn probe_waiter_owner(&self, waiter: &Waiter) -> WaiterVerdict {
        if process_gone(waiter.owner_pid) {
            return WaiterVerdict::Remove("waiter_owner_exited".into());
        }
        self.waiters
            .borrow()
            .get(&waiter.task.task_id)
            .cloned()
            .unwrap_or(WaiterVerdict::Live)
    }
}

/// A caller's error when it stops waiting.
#[derive(Debug, PartialEq, Eq)]
struct Cancelled(&'static str);

impl Inactive for Cancelled {
    fn withdrawal_reason(&self) -> String {
        format!("inactive:{}", self.0)
    }
}

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    /// The Task store every request of these tests names.
    store: PathBuf,
    config: HostRamConfig,
    host: FakeHost,
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = root.join("state");
    fs::create_dir_all(&store).unwrap();
    let config = HostRamConfig {
        ledger_dir: Some(root.join("kagiroi/host-ram")),
        admission_wait_ms: 0,
        ..Default::default()
    };
    World {
        _temp: temp,
        root,
        store,
        config,
        host: host(64 * GIB),
    }
}

impl World {
    fn dir(&self) -> PathBuf {
        self.config.ledger_dir.clone().unwrap()
    }

    fn lane(&self, name: &str) -> PathBuf {
        let lane = self.root.join("lanes").join(name);
        fs::create_dir_all(&lane).unwrap();
        lane
    }

    /// One attempt of Task `task`'s `stage`, as its runner makes it with its
    /// record saying `run`.
    fn attempt_with(
        &self,
        task: &str,
        generation: u64,
        stage: Stage,
        ticket: Option<u64>,
        run: RunEnd,
    ) -> (Value, Attempt) {
        let lane = self.lane(task);
        let request = StageRequest {
            store_root: &self.store,
            task_id: task,
            generation,
            stage,
            lane: &lane,
            run,
        };
        try_acquire(&self.dir(), &self.config, &request, ticket, &self.host).unwrap()
    }

    fn attempt(
        &self,
        task: &str,
        generation: u64,
        stage: Stage,
        ticket: Option<u64>,
    ) -> (Value, Attempt) {
        self.attempt_with(task, generation, stage, ticket, RunEnd::Ended)
    }

    fn admit(&self, task: &str, generation: u64, stage: Stage) -> StageLease {
        match self.attempt(task, generation, stage, None) {
            (_, Attempt::Admitted(lease)) => lease,
            (record, _) => panic!("{record:#}"),
        }
    }

    /// A first request that is queued: its ticket.
    fn queue(&self, task: &str, generation: u64, stage: Stage) -> u64 {
        match self.attempt(task, generation, stage, None) {
            (record, Attempt::Waiting { ticket, .. }) => {
                assert_eq!(record["queue"]["enqueued_now"], true, "{record:#}");
                ticket
            }
            (record, _) => panic!("{record:#}"),
        }
    }

    fn ledger(&self) -> Ledger {
        match read_stored(&self.dir()).unwrap() {
            Stored::Ledger(ledger) => ledger,
            Stored::Absent => Ledger::empty(self.config.policy()),
            Stored::OtherContract(found) => panic!("{found:#}"),
        }
    }

    fn removed(&self) -> String {
        self.ledger().removed_waiters.last().unwrap().reason.clone()
    }

    fn released(&self) -> String {
        self.ledger().released.last().unwrap().reason.clone()
    }
}

fn admitted(found: (Value, Attempt)) -> (Value, StageLease) {
    match found {
        (record, Attempt::Admitted(lease)) => (record, lease),
        (record, _) => panic!("{record:#}"),
    }
}

fn write_value(dir: &Path, value: &Value) {
    let path = dir.join(LEDGER_FILE);
    let _ = fs::remove_file(&path);
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn write_ledger(dir: &Path, ledger: &Ledger) {
    write_value(dir, &serde_json::to_value(ledger).unwrap());
}

fn exited_pid() -> u32 {
    let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

/// #195: admission is `held + requested <= budget` with the budget a share
/// of `hw.memsize`; the defaults admit four concurrent Tasks on the 64 GiB
/// host and refuse a fifth; an unknown memsize admits nothing.
#[test]
fn admission_is_held_plus_requested_within_the_budget() {
    assert!(admits(0, 12 * GIB, 12 * GIB));
    assert!(!admits(1, 12 * GIB, 12 * GIB));
    assert!(
        !admits(u64::MAX, 1, u64::MAX),
        "an overflow is never admitted"
    );
    assert_eq!(budget_bytes(64 * GIB, 750), 48 * GIB);
    assert_eq!(budget_bytes(64 * GIB, 1000), 64 * GIB);
    let default_budget = budget_bytes(64 * GIB, DEFAULT_BUDGET_PERMILLE);
    assert!(4 * DEFAULT_STAGE_BYTES <= default_budget);
    assert!(5 * DEFAULT_STAGE_BYTES > default_budget);
    assert_eq!(DEFAULT_STAGE_BYTES - CONTROLLER_HEADROOM_BYTES, 8 * GIB);

    let world = world();
    for name in ["a", "b", "c", "d"] {
        world.admit(name, 1, Stage::DevelopmentCycle);
    }
    let (record, attempt) = world.attempt("e", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Waiting { .. }), "{record:#}");
    assert_eq!(record["reason"], "host_ram_budget_insufficient");
    assert_eq!(record["retryable"], true);
    assert_eq!(record["budget"]["budget_bytes"], 48 * GIB);
    assert_eq!(record["budget"]["held_bytes"], 48 * GIB);
    assert_eq!(record["entries"].as_array().unwrap().len(), 4);

    world.host.memory.set(None);
    let (record, attempt) = world.attempt("e", 1, Stage::XtaskProducerBuild, None);
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(record["reason"], "host_ram_memsize_unknown");
    assert_eq!(record["retryable"], false);
    world.host.memory.set(Some(8 * GIB));
    let (record, _) = world.attempt("e", 1, Stage::XtaskProducerBuild, None);
    assert_eq!(record["reason"], "host_ram_request_exceeds_budget");
    assert_eq!(world.ledger().entries.len(), 4, "a refusal adds nothing");
    let request = StageRequest {
        store_root: &world.store,
        task_id: "e",
        generation: 1,
        stage: Stage::Diagnostic,
        lane: &world.lane("e"),
        run: RunEnd::Ended,
    };
    assert_eq!(
        try_acquire(&world.dir(), &world.config, &request, None, &world.host).err(),
        Some(AdmissionError::Rejected(
            "host_ram_stage_not_a_task_stage".into()
        ))
    );
}

/// #195: a full host makes a stage wait; when nothing frees it is blocked
/// (timed out, with the time it waited, its ticket and place), when an entry
/// ends meanwhile it is admitted, and a caller that stops being active stops
/// waiting. Each request that leaves the queue says why.
#[test]
fn a_full_host_waits_then_blocks_or_admits() {
    let world = world();
    world.host.memory.set(Some(16 * GIB));
    let held = world.admit("first", 1, Stage::DevelopmentCycle);
    let lane = world.lane("second");
    let request = StageRequest {
        store_root: &world.store,
        task_id: "second",
        generation: 1,
        stage: Stage::DevelopmentCycle,
        lane: &lane,
        run: RunEnd::Ended,
    };
    let wait = |config: HostRamConfig,
                deadline_ms: u64,
                active: &mut dyn FnMut() -> Result<(), Cancelled>| {
        acquire(
            &config,
            &request,
            Instant::now() + Duration::from_millis(deadline_ms),
            &world.host,
            active,
        )
    };
    let waiting = |admission_wait_ms: u64| HostRamConfig {
        admission_wait_ms,
        ..world.config.clone()
    };
    let error = wait(waiting(50), 60_000, &mut || Ok(())).unwrap_err();
    let AcquireError::TimedOut {
        waited_ms,
        place,
        last,
    } = error
    else {
        panic!("{error:?}");
    };
    assert!(waited_ms >= 50, "{waited_ms}");
    assert_eq!(place, Some((2, 0)));
    assert_eq!(last, "host_ram_budget_insufficient");
    assert!(world.ledger().waiters.is_empty());
    assert_eq!(world.removed(), "admission_timeout");

    // The caller's own deadline bounds the wait too.
    let error = wait(waiting(60_000), 50, &mut || Ok(())).unwrap_err();
    assert!(matches!(error, AcquireError::TimedOut { .. }), "{error:?}");

    // A caller that stops being active while it waits: its place leaves the
    // queue with its reason.
    let mut asked = 0;
    let error = wait(waiting(60_000), 60_000, &mut || {
        asked += 1;
        if asked > 1 {
            Err(Cancelled("task_cancel_requested"))
        } else {
            Ok(())
        }
    })
    .unwrap_err();
    assert!(matches!(
        error,
        AcquireError::Inactive(Cancelled("task_cancel_requested"))
    ));
    assert!(world.ledger().waiters.is_empty());
    assert_eq!(world.removed(), "inactive:task_cancel_requested");

    // The holder ends its stage while the second waits: admitted.
    let mut asked = 0;
    let (record, lease) = wait(waiting(60_000), 60_000, &mut || {
        asked += 1;
        if asked == 2 {
            release(&held, "stage_ended").unwrap();
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(record["admitted"], true);
    assert_eq!(record["attempts"], 2, "{record:#}");
    assert_eq!(lease.bytes, DEFAULT_STAGE_BYTES);
    let ledger = world.ledger();
    assert!(ledger.waiters.is_empty());
    assert_eq!(ledger.entries[0].ticket, record["ticket"].as_u64());
    assert_eq!(world.removed(), "admitted");

    // A configuration outside the lane budget gives no entry and says so.
    let invalid = HostRamConfig {
        budget_permille: 0,
        ..world.config.clone()
    };
    let error = wait(invalid, 60_000, &mut || Ok(())).unwrap_err();
    assert!(
        matches!(&error, AcquireError::Config(AdmissionError::Rejected(reason)) if reason == "host_ram_config_invalid"),
        "{error:?}"
    );
}

/// #195 review 5: the queue is admitted from its head as far as the budget
/// goes. When room for two frees, the second waiter gets in without waiting
/// for the first to take its room (the first's room is counted, not waited
/// for); the third, beyond the prefix that fits, waits. Admission stops at
/// the first waiter that does not fit: a smaller request behind it that
/// would fit alone does not pass it.
#[test]
fn the_longest_prefix_of_the_queue_that_fits_is_admitted() {
    let mut world = world();
    // The producer build smaller than the cycle, to show there is no backfill.
    world.config.xtask_producer_build_bytes = 4 * GIB;
    // 750 per mille of 32 GiB is 24 GiB: two cycle stages.
    world.host.memory.set(Some(32 * GIB));
    let (cycle, build) = (Stage::DevelopmentCycle, Stage::XtaskProducerBuild);

    // Several from the head.
    let h1 = world.admit("h1", 1, cycle);
    let h2 = world.admit("h2", 1, cycle);
    let (b, c, d) = (
        world.queue("b", 1, cycle),
        world.queue("c", 1, cycle),
        world.queue("d", 1, cycle),
    );
    release(&h1, "stage_ended").unwrap();
    release(&h2, "stage_ended").unwrap();
    // c gets in while b has not taken its room yet.
    let (record, c_lease) = admitted(world.attempt("c", 1, cycle, Some(c)));
    assert_eq!(record["queue"]["position"], 1, "{record:#}");
    assert_eq!(record["queue"]["live_waiters_ahead"], json!([b]));
    assert_eq!(record["queue"]["bytes_ahead"], DEFAULT_STAGE_BYTES);
    // d is beyond the prefix that fits: b's room and c's entry fill it.
    let (record, waiting) = world.attempt("d", 1, cycle, Some(d));
    assert!(
        matches!(waiting, Attempt::Waiting { position: 1, .. }),
        "{record:#}"
    );
    assert_eq!(record["reason"], "host_ram_queued_behind_older_waiters");
    let (record, b_lease) = admitted(world.attempt("b", 1, cycle, Some(b)));
    assert_eq!(record["queue"]["position"], 0);
    let (record, waiting) = world.attempt("d", 1, cycle, Some(d));
    assert!(
        matches!(waiting, Attempt::Waiting { position: 0, .. }),
        "{record:#}"
    );
    assert_eq!(record["reason"], "host_ram_budget_insufficient");
    release(&b_lease, "stage_ended").unwrap();
    let (_, d_lease) = admitted(world.attempt("d", 1, cycle, Some(d)));
    release(&c_lease, "stage_ended").unwrap();
    release(&d_lease, "stage_ended").unwrap();

    // No backfill: 16 GiB held, the head asks 12 (does not fit), a 4 GiB
    // request behind it would fit alone and still waits behind it.
    let (_, h1) = admitted(world.attempt("h1", 1, cycle, None));
    let (_, h2) = admitted(world.attempt("h2", 1, build, None));
    let head = world.queue("b", 1, cycle);
    let (record, waiting) = world.attempt("c", 1, build, None);
    assert!(
        matches!(waiting, Attempt::Waiting { position: 1, .. }),
        "{record:#}"
    );
    assert_eq!(record["reason"], "host_ram_queued_behind_older_waiters");
    assert_eq!(record["budget"]["held_bytes"], 16 * GIB);
    let behind = record["ticket"].as_u64().unwrap();
    assert!(behind > head);
    // The head stays first until it fits; then it gets in, and the one
    // behind it waits for its own room.
    let (record, waiting) = world.attempt("c", 1, build, Some(behind));
    assert!(matches!(waiting, Attempt::Waiting { .. }), "{record:#}");
    release(&h2, "stage_ended").unwrap();
    let (record, head_lease) = admitted(world.attempt("b", 1, cycle, Some(head)));
    assert_eq!(record["queue"]["position"], 0);
    let (record, waiting) = world.attempt("c", 1, build, Some(behind));
    assert!(
        matches!(waiting, Attempt::Waiting { position: 0, .. }),
        "{record:#}"
    );
    assert_eq!(record["reason"], "host_ram_budget_insufficient");
    let budget = budget_bytes(32 * GIB, DEFAULT_BUDGET_PERMILLE);
    assert!(world.ledger().held_bytes() <= budget);
    release(&head_lease, "stage_ended").unwrap();
    release(&h1, "stage_ended").unwrap();
    let (_, last) = admitted(world.attempt("c", 1, build, Some(behind)));
    release(&last, "stage_ended").unwrap();
    let ledger = world.ledger();
    assert!(ledger.entries.is_empty() && ledger.waiters.is_empty());
}

/// #195 review 5: a waiter leaves the queue when its owner is provably gone
/// (what the caller's probe proves, a newer dispatch of its Task, another
/// boot session), never while its owner may still wait. One whose owner can
/// be proven neither way is kept and reported, and blocks no one. A lost
/// place is never admitted on, the diagnostic entry does not pass a live
/// waiter, and the policy does not change under one.
#[test]
fn a_waiter_leaves_the_queue_only_when_its_owner_is_provably_gone() {
    let world = world();
    world.host.memory.set(Some(16 * GIB));
    let held = world.admit("holder", 1, Stage::DevelopmentCycle);
    let queue = || world.ledger().waiters;
    let wait = |task: &str, generation: u64| -> u64 {
        let (record, attempt) = world.attempt(task, generation, Stage::DevelopmentCycle, None);
        assert!(matches!(attempt, Attempt::Waiting { .. }), "{record:#}");
        assert_eq!(record["reason"], "host_ram_budget_insufficient");
        assert_eq!(record["queue"]["enqueued_now"], true, "{record:#}");
        record["ticket"].as_u64().unwrap()
    };

    // Live: kept; proven lost by the probe: nobody waits there any more.
    wait("lost", 1);
    let settled = reconcile(&world.config, &world.host).unwrap();
    assert_eq!(settled["removed_waiters"], json!([]));
    assert_eq!(settled["waiters"][0]["hold"], Value::Null);
    world
        .host
        .waiter("lost", WaiterVerdict::Remove("waiter_owner_lost".into()));
    let settled = reconcile(&world.config, &world.host).unwrap();
    assert_eq!(settled["removed_waiters"].as_array().unwrap().len(), 1);
    assert!(queue().is_empty());
    assert_eq!(world.removed(), "waiter_owner_lost");

    // Its process gone: removed.
    wait("exited", 1);
    let mut ledger = world.ledger();
    ledger.waiters[0].owner_pid = exited_pid();
    write_ledger(&world.dir(), &ledger);
    reconcile(&world.config, &world.host).unwrap();
    assert!(queue().is_empty());
    assert_eq!(world.removed(), "waiter_owner_exited");

    // A newer dispatch of its Task replaces it; the older one's place is
    // gone and its next attempt is refused as stale.
    let old = wait("exited", 1);
    let newer = wait("exited", 2);
    assert_eq!(queue().len(), 1);
    assert_eq!(queue()[0].ticket, newer);
    assert_eq!(world.removed(), "waiter_superseded_by_current_attempt");
    let (refused, attempt) = world.attempt("exited", 1, Stage::DevelopmentCycle, Some(old));
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(refused["reason"], "host_ram_generation_stale");
    // A place that is not in the queue is never admitted on.
    let (refused, attempt) = world.attempt("exited", 2, Stage::DevelopmentCycle, Some(newer + 100));
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(refused["reason"], "host_ram_waiter_lost");

    // While a live waiter queues, the diagnostic entry does not pass it and
    // the policy does not change under it.
    release(&held, "stage_ended").unwrap();
    let refused = diagnostic_entry(&world.config, GIB, &world.host)
        .err()
        .unwrap()
        .to_string();
    assert!(refused.contains("host_ram_waiters_queued"), "{refused}");
    let other = HostRamConfig {
        budget_permille: 500,
        ..world.config.clone()
    };
    let refused = replace_policy(&world.config.policy(), &other)
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("host_ram_policy_waiters_queued"),
        "{refused}"
    );
    // The run ends: its place goes with it.
    let ended = finish_task(&world.config, &world.store, "exited", 2, None).unwrap();
    assert_eq!(ended["withdrawn"], json!([newer]));
    assert!(queue().is_empty());
    assert_eq!(world.removed(), "run_ended");
    let held = world.admit("holder", 1, Stage::DevelopmentCycle);

    // Neither provably live nor gone: kept with the reason and reported,
    // but not waited for.
    world.host.waiter(
        "unprovable",
        WaiterVerdict::Hold("waiter_owner_store_missing".into()),
    );
    let kept = wait("unprovable", 1);
    for _ in 0..2 {
        let settled = reconcile(&world.config, &world.host).unwrap();
        assert_eq!(settled["removed_waiters"], json!([]));
        assert_eq!(settled["waiters"][0]["ticket"], kept);
        assert_eq!(settled["waiters"][0]["hold"], "waiter_owner_store_missing");
    }
    release(&held, "stage_ended").unwrap();
    let (record, attempt) = world.attempt("after", 1, Stage::DevelopmentCycle, None);
    assert!(
        matches!(attempt, Attempt::Admitted(_)),
        "a held waiter blocks no one: {record:#}"
    );
    assert_eq!(record["queue"]["held_waiters_ahead"][0]["ticket"], kept);
    assert_eq!(queue()[0].ticket, kept, "and it is kept");

    // Another boot session: no owner of a waiter is left.
    world.host.boot(Some("another-boot-session"));
    reconcile(&world.config, &world.host).unwrap();
    world.host.boot(Some(BOOT));
    assert!(queue().is_empty());
    assert_eq!(
        world
            .ledger()
            .removed_waiters
            .iter()
            .find(|waiter| waiter.ticket == kept)
            .unwrap()
            .reason,
        "waiter_owner_lost_before_restart"
    );
}

/// #195: only the current dispatch generation may take or end the Task's
/// entries. An older generation is refused while a newer one is held, and
/// the newer one settles the older one's entries from the Task's record. An
/// entry is released once, and not at all while its child's end is unknown.
#[test]
fn an_older_generation_is_refused_and_cannot_end_a_newer_one() {
    let world = world();
    let old = world.admit("generations", 3, Stage::XtaskProducerBuild);
    // The same Task's next request ends the earlier stage it left.
    let build = world.admit("generations", 5, Stage::XtaskProducerBuild);
    let ledger = world.ledger();
    assert_eq!(ledger.entries.len(), 1);
    assert_eq!(ledger.entries[0].grant_id, build.grant_id);
    assert_eq!(world.released(), "superseded_by_current_attempt");
    let cycle = world.admit("generations", 5, Stage::DevelopmentCycle);
    assert_eq!(world.ledger().entries.len(), 1);

    let (record, attempt) = world.attempt("generations", 4, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(record["reason"], "host_ram_generation_stale");
    assert_eq!(record["retryable"], false);
    assert_eq!(record["newer_generation"], 5);
    let stale = release(&old, "stage_ended").unwrap();
    assert_eq!(stale["released"], false);
    assert_eq!(stale["reason"], "host_ram_generation_stale");
    assert_eq!(finish(&old, None).unwrap()["released"], false);
    let held = finish(&old, Some("effect_outcome_unknown".into())).unwrap();
    assert_eq!(held["reason"], "host_ram_generation_stale");
    assert_eq!(world.ledger().entries[0].grant_id, cycle.grant_id);
    assert!(world.ledger().entries[0].hold.is_none());
    // The current one ends once; an unknown end keeps its entry, held.
    assert_eq!(finish(&cycle, None).unwrap()["released"], true);
    let again = release(&cycle, "stage_ended").unwrap();
    assert_eq!(again["released"], false);
    assert_eq!(again["reason"], "host_ram_entry_not_present");
    let unknown = world.admit("generations", 5, Stage::DevelopmentCycle);
    let kept = finish(&unknown, Some("effect_outcome_unknown".into())).unwrap();
    assert_eq!(kept["released"], false);
    assert_eq!(
        world.ledger().entries[0].hold.as_deref(),
        Some("effect_outcome_unknown")
    );
}

/// #195: an owner that is gone is settled as its caller's probe finds it:
/// every child known to have ended releases the entry, an unknown end keeps
/// it (and it still counts), a live owner is never settled, and only another
/// boot session ends a kept entry. The caller's own earlier stage is settled
/// from what its record says now.
#[test]
fn a_lost_owner_is_settled_from_its_record() {
    let world = world();
    world.host.memory.set(Some(32 * GIB));
    // Between steps: every child is known to have ended.
    world.admit("between", 1, Stage::XtaskProducerBuild);
    world.host.entry(
        "between",
        Verdict::Release("owner_lost_children_ended".into()),
    );
    let settled = reconcile(&world.config, &world.host).unwrap();
    assert_eq!(settled["released"].as_array().unwrap().len(), 1);
    assert_eq!(world.released(), "owner_lost_children_ended");
    assert_eq!(
        reconcile(&world.config, &world.host).unwrap()["released"],
        json!([])
    );

    // During a step: the child's end is unknown, so the entry is kept with
    // the reason and still counts against the next stage.
    world.admit("during", 1, Stage::DevelopmentCycle);
    world
        .host
        .entry("during", Verdict::Hold("effect_outcome_unknown".into()));
    for _ in 0..2 {
        let settled = reconcile(&world.config, &world.host).unwrap();
        assert_eq!(settled["released"], json!([]));
        assert_eq!(settled["held"][0]["hold"], "effect_outcome_unknown");
    }
    // A live owner is never settled by someone else.
    let live = world.admit("live", 1, Stage::DevelopmentCycle);
    reconcile(&world.config, &world.host).unwrap();
    assert!(
        world
            .ledger()
            .entries
            .iter()
            .any(|entry| entry.grant_id == live.grant_id && entry.hold.is_none())
    );
    // 24 GiB budget, 24 GiB held: the next one waits.
    let (record, attempt) = world.attempt("next", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Waiting { .. }), "{record:#}");
    assert_eq!(record["budget"]["held_bytes"], 24 * GIB);
    release(&live, "stage_ended").unwrap();

    // A boot session that cannot be read, or the same one, proves no
    // restart: the entry stays, whatever any clock says.
    for unproven in [None, Some(BOOT)] {
        world.host.boot(unproven);
        assert_eq!(
            reconcile(&world.config, &world.host).unwrap()["released"],
            json!([])
        );
    }
    world.host.boot(Some("another-boot-session"));
    let settled = reconcile(&world.config, &world.host).unwrap();
    world.host.boot(Some(BOOT));
    assert_eq!(settled["released"].as_array().unwrap().len(), 1);
    assert_eq!(world.released(), "owner_lost_before_restart");
    let (record, attempt) = world.attempt("next", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Admitted(_)), "{record:#}");

    // The caller's own earlier stage, from its record: an unknown end keeps
    // it (and it counts), a run that never started releases it.
    world.admit("own", 1, Stage::XtaskProducerBuild);
    let (_, attempt) = world.attempt_with(
        "own",
        1,
        Stage::DevelopmentCycle,
        None,
        RunEnd::Unknown("effect_outcome_unknown".into()),
    );
    assert!(matches!(attempt, Attempt::Waiting { .. }));
    let held: Vec<_> = world
        .ledger()
        .entries
        .iter()
        .filter(|entry| entry.task.as_ref().unwrap().task_id == "own")
        .map(|entry| entry.hold.clone())
        .collect();
    assert_eq!(held, [Some("effect_outcome_unknown".to_string())]);
    let ledger = world.ledger();
    let mut cleared = ledger.clone();
    cleared
        .entries
        .iter_mut()
        .for_each(|entry| entry.hold = None);
    write_ledger(&world.dir(), &cleared);
    let (_, attempt) =
        world.attempt_with("own", 1, Stage::DevelopmentCycle, None, RunEnd::NotStarted);
    assert!(matches!(attempt, Attempt::Admitted(_)));
    assert_eq!(
        world
            .ledger()
            .released
            .iter()
            .rev()
            .find(|released| released.task_id.as_deref() == Some("own"))
            .unwrap()
            .reason,
        "owner_lost_before_start"
    );
}

/// #195 review: a diagnostic entry tells "not started", "ended (confirmed)"
/// and "end unknown" apart. Only the first two release it, whoever ends it
/// (its owner, its owner's `Drop`, or the settlement of a lost owner); an
/// unknown end is kept and held until another boot session.
#[test]
fn a_diagnostic_entry_ends_only_when_its_end_is_known() {
    let world = world();
    let held = || {
        let ledger = world.ledger();
        assert_eq!(ledger.entries.len(), 1, "{:#?}", ledger.entries);
        ledger.entries[0].hold.clone().unwrap()
    };
    let take = || diagnostic_entry(&world.config, 8 * GIB, &world.host).unwrap();

    // Not started: ended by its owner, by `Drop`, or after its owner is lost.
    let unstarted = take();
    assert_eq!(unstarted.child(), DiagnosticChild::NotStarted);
    assert_eq!(
        world.ledger().entries[0].diagnostic_child,
        Some(DiagnosticChild::NotStarted)
    );
    // An unknown end of a gate that never started is no end at all.
    let ended = unstarted
        .finish(DiagnosticEnd::Unknown("never_ran".into()))
        .unwrap();
    assert_eq!(ended["released"], true);
    assert_eq!(world.released(), "diagnostic_not_started");
    drop(take());
    assert!(world.ledger().entries.is_empty());
    assert_eq!(world.released(), "diagnostic_not_started");
    take().abandon();
    reconcile(&world.config, &world.host).unwrap();
    assert!(world.ledger().entries.is_empty());
    assert_eq!(world.released(), "diagnostic_owner_lost_before_start");

    // Started, end confirmed: released.
    let mut confirmed = take();
    confirmed.start().unwrap();
    assert_eq!(
        world.ledger().entries[0].diagnostic_child,
        Some(DiagnosticChild::Started),
        "the start is durable before the grant is handed out"
    );
    let ended = confirmed.finish(DiagnosticEnd::Confirmed).unwrap();
    assert_eq!(ended["released"], true);
    assert_eq!(world.released(), "diagnostic_child_ended");

    // Started, end unknown: kept and held, through reconciliation and the
    // next taker, until another boot session.
    let mut unknown = take();
    unknown.start().unwrap();
    let end = DiagnosticEnd::Unknown("child_not_reaped:memory_budget_exceeded".into());
    assert_eq!(unknown.finish(end).unwrap()["released"], false);
    assert_eq!(
        held(),
        "diagnostic_child_end_unknown:child_not_reaped:memory_budget_exceeded"
    );
    assert_eq!(
        reconcile(&world.config, &world.host).unwrap()["released"],
        json!([])
    );
    let refused = diagnostic_entry(&world.config, GIB, &world.host)
        .err()
        .unwrap()
        .to_string();
    assert!(
        refused.contains("host_ram_diagnostic_slot_held"),
        "{refused}"
    );
    assert_eq!(
        held(),
        "diagnostic_child_end_unknown:child_not_reaped:memory_budget_exceeded",
        "the next taker keeps the reason"
    );
    world.host.boot(Some("another-boot-session"));
    reconcile(&world.config, &world.host).unwrap();
    world.host.boot(Some(BOOT));
    assert!(world.ledger().entries.is_empty());
    assert_eq!(world.released(), "owner_lost_before_restart");

    // Started and dropped without an end: held, never released by `Drop`.
    let mut dropped = take();
    dropped.start().unwrap();
    drop(dropped);
    assert_eq!(held(), "diagnostic_child_end_unknown:dropped_without_end");
    world.host.boot(Some("another-boot-session"));
    reconcile(&world.config, &world.host).unwrap();
    world.host.boot(Some(BOOT));

    // Started, owner lost without a word: held by the settlement.
    let mut lost = take();
    lost.start().unwrap();
    lost.abandon();
    let settled = reconcile(&world.config, &world.host).unwrap();
    assert_eq!(
        settled["held"][0]["hold"],
        "diagnostic_owner_lost_end_unknown"
    );
}

/// #195: a child forked by another thread holds copies of every descriptor
/// until it execs. The diagnostic owner's lock and the ledger's lock are
/// unlocked explicitly when their owner drops them, so such a copy neither
/// keeps the slot busy nor makes a lost owner look alive.
#[test]
fn a_forked_copy_of_a_lock_does_not_outlive_its_owner() {
    let world = world();
    let grant = diagnostic_entry(&world.config, GIB, &world.host).unwrap();
    let held = lock(&world.dir()).unwrap();
    let mut pipe = [-1; 2];
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    // SAFETY: the child only reads one byte and exits (async-signal-safe).
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        unsafe {
            libc::close(pipe[1]);
            let mut byte = 0u8;
            libc::read(pipe[0], (&raw mut byte).cast(), 1);
            libc::_exit(0);
        }
    }
    unsafe {
        libc::close(pipe[0]);
    }
    drop(held);
    drop(grant);
    let next = diagnostic_entry(&world.config, GIB, &world.host);
    let ledger = lock(&world.dir()).map(|_| ());
    unsafe {
        let byte = 1u8;
        libc::write(pipe[1], (&raw const byte).cast(), 1);
        libc::close(pipe[1]);
        let mut status = 0;
        libc::waitpid(pid, &raw mut status, 0);
    }
    assert!(next.is_ok(), "{:?}", next.err());
    assert!(ledger.is_ok());
}

/// #195 review: one budget policy per host. The ledger records the policy it
/// admits under; a caller with another policy, or a ledger of another
/// contract, is refused with a typed reason instead of sharing the ledger;
/// the policy changes only while no entry is held, and only from the policy
/// the ledger holds.
#[test]
fn one_policy_per_host_ledger() {
    let world = world();
    let first = world.admit("policy", 1, Stage::DevelopmentCycle);
    assert_eq!(world.ledger().policy, world.config.policy());
    assert_eq!(world.ledger().policy.contract, POLICY_CONTRACT);
    let lane = world.lane("other-policy");
    let request = StageRequest {
        store_root: &world.store,
        task_id: "other-policy",
        generation: 1,
        stage: Stage::DevelopmentCycle,
        lane: &lane,
        run: RunEnd::Ended,
    };

    // Another share of the host, or other stage sizes: refused, not waited on.
    for other in [
        HostRamConfig {
            budget_permille: 500,
            ..world.config.clone()
        },
        HostRamConfig {
            development_cycle_bytes: 16 * GIB,
            ..world.config.clone()
        },
    ] {
        let (refused, attempt) =
            try_acquire(&world.dir(), &other, &request, None, &world.host).unwrap();
        assert!(matches!(attempt, Attempt::Refused { retryable: false }));
        assert_eq!(refused["reason"], "host_ram_policy_mismatch");
        assert_eq!(refused["retryable"], false);
        assert_eq!(
            refused["mismatch"]["ledger_policy"],
            json!(world.config.policy())
        );
        assert_eq!(
            refused["mismatch"]["requested_policy"],
            json!(other.policy())
        );
        let error = acquire(
            &HostRamConfig {
                admission_wait_ms: 60_000,
                ..other.clone()
            },
            &request,
            Instant::now() + Duration::from_secs(60),
            &world.host,
            || Ok::<(), Cancelled>(()),
        )
        .unwrap_err();
        assert!(
            matches!(&error, AcquireError::Refused { reason, .. } if reason == "host_ram_policy_mismatch"),
            "{error:?}"
        );
        let error = diagnostic_entry(&other, GIB, &world.host)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("host_ram_policy_mismatch"), "{error}");
        let error = reconcile(&other, &world.host).unwrap_err().to_string();
        assert!(error.contains("host_ram_policy_mismatch"), "{error}");
        let error = replace_policy(&world.config.policy(), &other)
            .unwrap_err()
            .to_string();
        assert!(error.contains("host_ram_policy_entries_held"), "{error}");
    }
    assert_eq!(world.ledger().entries.len(), 1, "nothing was admitted");

    // A ledger of another contract is refused by every caller.
    let genuine = world.ledger();
    let mut other_contract = serde_json::to_value(&genuine).unwrap();
    other_contract["policy"]["contract"] = json!("kagiroi.host_ram.policy.v0");
    write_value(&world.dir(), &other_contract);
    let (refused, attempt) = world.attempt("other-policy", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(refused["reason"], "host_ram_contract_mismatch");
    assert_eq!(
        refused["mismatch"]["found"]["policy_contract"],
        "kagiroi.host_ram.policy.v0"
    );
    let error = release(&first, "stage_ended").unwrap_err().to_string();
    assert!(error.contains("host_ram_contract_mismatch"), "{error}");
    other_contract["policy"]["contract"] = json!(POLICY_CONTRACT);
    other_contract["schema"] = json!("kagiroi.host_ram.ledger.v0");
    write_value(&world.dir(), &other_contract);
    let (refused, _) = world.attempt("other-policy", 1, Stage::DevelopmentCycle, None);
    assert_eq!(refused["reason"], "host_ram_contract_mismatch");
    // The ledger as the earlier contract (v1, no queue) wrote it, at the same
    // place: refused, never read as an empty queue, and left as it is.
    let mut earlier = serde_json::to_value(&genuine).unwrap();
    for field in ["next_ticket", "waiters", "removed_waiters"] {
        earlier.as_object_mut().unwrap().remove(field).unwrap();
    }
    for entry in earlier["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("ticket").unwrap();
    }
    earlier["schema"] = json!("kagiroi.host_ram.ledger.v1");
    write_value(&world.dir(), &earlier);
    let (refused, attempt) = world.attempt("other-policy", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Refused { retryable: false }));
    assert_eq!(refused["reason"], "host_ram_contract_mismatch");
    assert_eq!(
        refused["mismatch"]["found"]["schema"],
        "kagiroi.host_ram.ledger.v1"
    );
    assert_eq!(refused["mismatch"]["expected"]["schema"], SCHEMA);
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(world.dir().join(LEDGER_FILE)).unwrap()).unwrap(),
        earlier,
        "a ledger of another contract is left as it is"
    );
    let error = reconcile(&world.config, &world.host)
        .unwrap_err()
        .to_string();
    assert!(error.contains("host_ram_contract_mismatch"), "{error}");
    assert!(matches!(
        read_stored(&world.dir()),
        Ok(Stored::OtherContract(_))
    ));

    // An entry that does not hold its stage's bytes under the policy is not
    // a ledger of this contract at all.
    let mut skewed = serde_json::to_value(&genuine).unwrap();
    skewed["entries"][0]["bytes"] = json!(4 * GIB);
    write_value(&world.dir(), &skewed);
    assert!(matches!(
        read_stored(&world.dir()),
        Err(AdmissionError::Corrupt(_))
    ));

    // Restore the genuine ledger; once its entry is released the policy can
    // be replaced, and only then does the other policy get in, while the
    // first one is refused.
    write_ledger(&world.dir(), &genuine);
    release(&first, "stage_ended").unwrap();
    let other = HostRamConfig {
        budget_permille: 500,
        ..world.config.clone()
    };
    // Only from the policy the ledger holds, checked under the same lock.
    let error = replace_policy(
        &other.policy(),
        &HostRamConfig {
            budget_permille: 400,
            ..world.config.clone()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("host_ram_policy_not_expected"), "{error}");
    assert_eq!(world.ledger().policy, world.config.policy());
    let replaced = replace_policy(&world.config.policy(), &other).unwrap();
    assert_eq!(replaced["replaced"], true);
    assert_eq!(world.ledger().policy, other.policy());
    assert_eq!(
        world.ledger().replaced_policies[0].policy,
        world.config.policy()
    );
    assert_eq!(
        replace_policy(&world.config.policy(), &other).unwrap()["replaced"],
        false
    );
    // No ledger: nothing to replace, and none is created.
    let fresh = HostRamConfig {
        ledger_dir: Some(world.root.join("fresh/host-ram")),
        ..other.clone()
    };
    let error = replace_policy(&world.config.policy(), &fresh)
        .unwrap_err()
        .to_string();
    assert!(error.contains("host_ram_ledger_absent"), "{error}");
    assert!(!world.root.join("fresh/host-ram").join(LEDGER_FILE).exists());
    let (admitted, attempt) =
        try_acquire(&world.dir(), &other, &request, None, &world.host).unwrap();
    assert!(matches!(attempt, Attempt::Admitted(_)), "{admitted:#}");
    assert_eq!(admitted["ledger_policy"]["budget_permille"], 500);
    let (refused, _) = world.attempt("policy", 1, Stage::DevelopmentCycle, None);
    assert_eq!(refused["reason"], "host_ram_policy_mismatch");
}

/// #195: the ledger and its lock are private, single-link files; a ledger
/// that cannot be read gives no entry (never an empty ledger).
#[test]
fn a_shared_or_linked_ledger_is_refused() {
    let world = world();
    let dir = world.dir();
    world.host.memory.set(Some(32 * GIB));
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(dir.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        diagnostic_entry(&world.config, GIB, &world.host).is_err(),
        "group-readable dir"
    );
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(world.root.join("other"), b"").unwrap();
    fs::set_permissions(world.root.join("other"), fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(world.root.join("other"), dir.join(LOCK_FILE)).unwrap();
    assert!(
        diagnostic_entry(&world.config, GIB, &world.host).is_err(),
        "hard-linked lock"
    );
    fs::remove_file(dir.join(LOCK_FILE)).unwrap();
    fs::write(dir.join(LEDGER_FILE), b"{not a ledger").unwrap();
    fs::set_permissions(dir.join(LEDGER_FILE), fs::Permissions::from_mode(0o600)).unwrap();
    let lane = world.lane("corrupt");
    let mut config = world.config.clone();
    config.admission_wait_ms = 60_000;
    let error = acquire(
        &config,
        &StageRequest {
            store_root: &world.store,
            task_id: "corrupt",
            generation: 1,
            stage: Stage::DevelopmentCycle,
            lane: &lane,
            run: RunEnd::Ended,
        },
        Instant::now() + Duration::from_secs(60),
        &world.host,
        || Ok::<(), Cancelled>(()),
    )
    .unwrap_err();
    assert!(
        matches!(
            error,
            AcquireError::LedgerUnavailable(AdmissionError::Corrupt(_))
        ),
        "{error:?}"
    );
}

/// #195: a configuration outside the lane budget, or a cycle stage that
/// leaves its gates nothing past the controller's headroom, is refused.
#[test]
fn a_config_outside_the_lane_budget_is_refused() {
    assert!(HostRamConfig::default().validate().is_ok());
    for config in [
        HostRamConfig {
            budget_permille: 0,
            ..Default::default()
        },
        HostRamConfig {
            budget_permille: 1001,
            ..Default::default()
        },
        HostRamConfig {
            xtask_producer_build_bytes: MAX_STAGE_BYTES + 1,
            ..Default::default()
        },
        HostRamConfig {
            development_cycle_bytes: CONTROLLER_HEADROOM_BYTES,
            ..Default::default()
        },
    ] {
        assert!(config.validate().is_err(), "{config:?}");
    }
}

/// #195: the diagnostic entry is an entry of the same ledger: it and the
/// Tasks share one budget, and there is at most one.
#[test]
fn diagnostic_and_task_entries_share_one_budget() {
    let world = world();
    world.host.memory.set(Some(32 * GIB));
    let diagnostic = diagnostic_entry(&world.config, 16 * GIB, &world.host).unwrap();
    assert_eq!(diagnostic.bytes(), 16 * GIB);
    assert_eq!(diagnostic.record()["arbiter"], ARBITER);
    assert_eq!(diagnostic.record()["kind"], "diagnostic");
    let busy = diagnostic_entry(&world.config, GIB, &world.host)
        .err()
        .unwrap()
        .to_string();
    assert!(busy.contains("host_ram_diagnostic_slot_busy"), "{busy}");
    let (record, attempt) = world.attempt("beside-diagnostic", 1, Stage::DevelopmentCycle, None);
    assert!(matches!(attempt, Attempt::Waiting { .. }));
    assert_eq!(record["reason"], "host_ram_budget_insufficient");
    assert_eq!(record["budget"]["held_bytes"], 16 * GIB);
    assert_eq!(
        diagnostic.finish(DiagnosticEnd::Confirmed).unwrap()["released"],
        true
    );
    let lease = world.admit("beside-diagnostic", 1, Stage::DevelopmentCycle);
    let refused = diagnostic_entry(&world.config, 16 * GIB, &world.host)
        .err()
        .unwrap()
        .to_string();
    assert!(
        refused.contains("host_ram_budget_insufficient"),
        "{refused}"
    );
    release(&lease, "stage_ended").unwrap();
    assert!(diagnostic_entry(&world.config, MAX_DIAGNOSTIC_BYTES + 1, &world.host).is_err());
    assert!(diagnostic_entry(&world.config, 0, &world.host).is_err());
}

/// #195 review 5: the ledger's lock is this process's to unlock from the
/// moment the flock is taken. When the lock file turns out to have been
/// replaced, `lock` fails and still unlocks, although a child forked by
/// another thread holds a copy of the locked descriptor.
#[test]
fn a_replaced_lock_file_is_unlocked_on_the_error_path() {
    let world = world();
    let dir = world.dir();
    drop(lock(&dir).unwrap());
    let original = OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join(LOCK_FILE))
        .unwrap();
    let mut pipe = [-1; 2];
    assert_eq!(unsafe { libc::pipe(pipe.as_mut_ptr()) }, 0);
    let child = std::rc::Rc::new(std::cell::Cell::new(0));
    let forked = child.clone();
    let replace_in = dir.clone();
    after_ledger_flock(Some(Box::new(move || {
        // SAFETY: the child only reads one byte and exits (async-signal-safe).
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            unsafe {
                libc::close(pipe[1]);
                let mut byte = 0u8;
                libc::read(pipe[0], (&raw mut byte).cast(), 1);
                libc::_exit(0);
            }
        }
        forked.set(pid);
        let other = replace_in.join("other.lock");
        fs::write(&other, b"").unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&other, replace_in.join(LOCK_FILE)).unwrap();
    })));
    let error = lock(&dir).err();
    after_ledger_flock(None);
    let free = try_flock(&original).unwrap();
    unsafe {
        libc::close(pipe[0]);
        let byte = 1u8;
        libc::write(pipe[1], (&raw const byte).cast(), 1);
        libc::close(pipe[1]);
        let mut status = 0;
        libc::waitpid(child.get(), &raw mut status, 0);
    }
    assert!(
        matches!(error, Some(AdmissionError::UnsafePath(_))),
        "{:?}",
        error
    );
    assert!(free, "the replaced lock is still held by the forked copy");
}
