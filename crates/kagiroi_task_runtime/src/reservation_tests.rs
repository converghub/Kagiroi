use super::*;
use crate::runner::{self, DispatchOutcome, NotStarted, RunnerConfig};
use crate::{TaskEventV1, TaskSnapshotV1};
use std::sync::{Arc, Barrier};

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: FileTaskStore,
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = FileTaskStore::open(root.join("state")).unwrap();
    World {
        _temp: temp,
        root,
        store,
    }
}

fn submit(world: &World, name: &str) -> TaskSnapshotV1 {
    let request = serde_json::from_value(json!({
        "schema": "kagiroi.task.create.v2", "request_id": name,
        "intent": "Fix arithmetic", "service": "calculator",
        "source": {"repository": world.root, "commit": "a".repeat(40)},
        "work": {
            "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
            "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
            "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
            "expected_failure_exit": 1,
        },
        "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
    }))
    .unwrap();
    world.store.submit(request).unwrap()
}

/// A budget one run fits in and two do not, on the filesystem as it is now.
fn room_for_one(world: &World) -> StorageBudget {
    let available = storage::volume(world.store.root()).unwrap().available_bytes;
    StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: available / 3 * 2,
    }
}

fn small() -> StorageBudget {
    StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 64 << 20,
    }
}

fn ask(
    world: &World,
    task: &TaskSnapshotV1,
    budget: &StorageBudget,
) -> Result<(Value, Option<Lease>), TaskError> {
    let dir = world.store.task_dir(&task.task_id).unwrap();
    reserve(
        &world.store,
        &Request {
            task_id: &task.task_id,
            roots: &[("task_state", world.store.root())],
            resources: &[("task_state", dir.as_path())],
            budget,
            lifetime_ms: 60_000,
        },
    )
}

/// The run lock a dispatch holds for as long as it owns its reservation. An
/// owner that lets go of it without releasing is a lost owner.
fn own(world: &World, task: &TaskSnapshotV1) -> domain::RunLease {
    domain::run_lock(&world.store.task_dir(&task.task_id).unwrap()).unwrap()
}

fn ledger(world: &World) -> Ledger {
    read_ledger(&world.store.maintenance_dir().unwrap()).unwrap()
}

fn fill(dir: &Path, name: &str, bytes: usize) {
    let mut file = File::create(dir.join(name)).unwrap();
    file.write_all(&vec![5u8; bytes]).unwrap();
    file.sync_all().unwrap();
}

fn measured(dir: &Path) -> Usage {
    storage::usage(dir, storage::MAX_WALK_ENTRIES)
}

#[test]
fn two_runs_cannot_reserve_the_same_free_space() {
    let world = Arc::new(world());
    let budget = room_for_one(&world);
    let tasks = [submit(&world, "first"), submit(&world, "second")];
    let barrier = Arc::new(Barrier::new(2));
    let answers: Vec<(String, Value, Option<Lease>, domain::RunLease)> = tasks
        .iter()
        .map(|task| {
            let (world, barrier, task) = (world.clone(), barrier.clone(), task.clone());
            std::thread::spawn(move || {
                // Each owner holds its own Task's run lock, as a dispatch does,
                // for as long as its run lasts.
                let run = own(&world, &task);
                barrier.wait();
                let (record, lease) = ask(&world, &task, &budget).unwrap();
                (task.task_id.clone(), record, lease, run)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    let admitted: Vec<_> = answers.iter().filter(|answer| answer.2.is_some()).collect();
    let waiting: Vec<_> = answers.iter().filter(|answer| answer.2.is_none()).collect();
    assert_eq!(
        (admitted.len(), waiting.len()),
        (1, 1),
        "{:#?}",
        answers.iter().map(|answer| &answer.1).collect::<Vec<_>>()
    );
    let refusal = &waiting[0].1;
    assert_eq!(refusal["admitted"], false);
    assert_eq!(refusal["reason"], "storage_capacity_insufficient");
    // The first run's whole reservation is held, whatever it has written.
    assert_eq!(
        refusal["volumes"][0]["reserved_by_other_runs_bytes"], budget.slot_scratch_bytes,
        "{refusal:#}"
    );
    assert_eq!(
        refusal["other_reservations"][0]["task_id"],
        admitted[0].0.as_str()
    );
    assert_eq!(ledger(&world).reservations.len(), 1);
    // The projection agrees and reserves nothing.
    let shown = preview(&world.store, &[("task_state", world.store.root())], &budget);
    assert_eq!(
        (shown["admitted"].clone(), shown["observation_only"].clone()),
        (json!(false), json!(true))
    );
    assert_eq!(ledger(&world).reservations.len(), 1);
    // Once the first run ends, the second is admitted.
    let released = release(&world.store, admitted[0].2.as_ref().unwrap(), "run_ended").unwrap();
    assert_eq!(released["released"], true);
    let later = tasks
        .iter()
        .find(|task| task.task_id == waiting[0].0)
        .unwrap();
    let (record, lease) = ask(&world, later, &budget).unwrap();
    assert!(lease.is_some(), "{record:#}");
    assert_eq!(record["volumes"][0]["reserved_by_other_runs_bytes"], 0);
}

#[test]
fn releasing_twice_releases_once_and_an_old_attempt_changes_nothing() {
    let world = world();
    let task = submit(&world, "again");
    let (_, first) = ask(&world, &task, &small()).unwrap();
    let first = first.unwrap();
    // A later attempt of the same Task supersedes the entry its predecessor left.
    let (_, second) = ask(&world, &task, &small()).unwrap();
    let second = second.unwrap();
    assert!(second.generation > first.generation);
    let held = ledger(&world);
    assert_eq!(held.reservations.len(), 1, "one reservation per Task");
    assert_eq!(held.reservations[0].generation, second.generation);
    assert_eq!(held.released[0].reason, "superseded_by_new_attempt");
    // The older attempt can neither release nor update the newer reservation.
    let stale = release(&world.store, &first, "run_ended").unwrap();
    assert_eq!(
        (stale["released"].clone(), stale["reason"].clone()),
        (json!(false), json!("storage_reservation_not_present"))
    );
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let update = record_growth(
        &world.store,
        &first,
        Phase::Active,
        &[("task_state", dir.as_path(), measured(&dir))],
        &small(),
    );
    assert!(
        matches!(update, Err(TaskError::Rejected(ref reason)) if reason == "storage_reservation_not_owned"),
        "{update:?}"
    );
    assert_eq!(ledger(&world).reservations.len(), 1);
    // The owner releases once; a second release removes nothing.
    assert_eq!(
        release(&world.store, &second, "run_ended").unwrap()["released"],
        true
    );
    let again = release(&world.store, &second, "run_ended").unwrap();
    assert_eq!(again["released"], false);
    let empty = ledger(&world);
    assert!(empty.reservations.is_empty());
    assert_eq!(
        empty
            .released
            .iter()
            .filter(|entry| entry.reason == "run_ended")
            .count(),
        1,
        "{:#?}",
        empty.released
    );
}

#[test]
fn a_run_past_its_reservation_is_extended_while_there_is_room_and_stopped_when_there_is_not() {
    let world = world();
    let tight = StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 1 << 20,
    };
    let task = submit(&world, "grower");
    let (_, lease) = ask(&world, &task, &tight).unwrap();
    let lease = lease.unwrap();
    let dir = world.store.task_dir(&task.task_id).unwrap();
    fs::create_dir(dir.join("agent-target")).unwrap();
    fill(&dir.join("agent-target"), "big", 4 << 20);
    let usage = measured(&dir);
    let growth = record_growth(
        &world.store,
        &lease,
        Phase::Active,
        &[("task_state", dir.as_path(), usage)],
        &tight,
    )
    .unwrap();
    assert!(matches!(growth, Growth::Extended(_)), "{growth:?}");
    // What the run is taken to have spent: its private bytes where clones can
    // be told apart, every allocated block where they cannot.
    let spent = if usage.clone_aware {
        usage.owned_bytes
    } else {
        usage.allocated_bytes
    };
    assert_eq!(growth.record()["reserved_bytes"], spent);
    assert_eq!(growth.record()["over_reservation"], false);
    let share = &ledger(&world).reservations[0].shares[0];
    assert_eq!(share.extended_bytes, spent - (1 << 20));
    // More growth where the floor cannot be kept is refused, with the numbers.
    fill(&dir.join("agent-target"), "bigger", 4 << 20);
    let floor = StorageBudget {
        min_free_bytes: 1 << 50,
        slot_scratch_bytes: 1 << 20,
    };
    let growth = record_growth(
        &world.store,
        &lease,
        Phase::Active,
        &[("task_state", dir.as_path(), measured(&dir))],
        &floor,
    )
    .unwrap();
    let Growth::Exceeded(record) = growth else {
        panic!("{growth:?}");
    };
    assert_eq!(record["reason"], "storage_reservation_exceeded");
    assert_eq!(record["over_reservation"], true);
    assert_eq!(record["short"][0]["overdue"], false);
    // After its time a reservation is not extended either.
    let locked = lock(&world.store).unwrap();
    let mut late = locked.read().unwrap();
    late.reservations[0].expires_unix_ms = 1;
    locked.write(&mut late).unwrap();
    drop(locked);
    let growth = record_growth(
        &world.store,
        &lease,
        Phase::Active,
        &[("task_state", dir.as_path(), measured(&dir))],
        &tight,
    )
    .unwrap();
    assert!(
        matches!(&growth, Growth::Exceeded(record) if record["short"][0]["overdue"] == true),
        "{growth:?}"
    );
}

#[test]
fn a_ledger_that_cannot_be_written_does_not_undo_the_decision_to_stop() {
    // Review of #179, second round: the answer was known and then lost to
    // the write of its own record, and the caller carried on.
    let world = world();
    let tight = StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 1 << 20,
    };
    let task = submit(&world, "grower");
    let _run = own(&world, &task);
    let (_, lease) = ask(&world, &task, &tight).unwrap();
    let lease = lease.unwrap();
    let dir = world.store.task_dir(&task.task_id).unwrap();
    fs::create_dir(dir.join("agent-target")).unwrap();
    fill(&dir.join("agent-target"), "big", 4 << 20);
    let revision = ledger(&world).revision;
    let grow = |budget: &StorageBudget| {
        FAIL_AT.with(|at| *at.borrow_mut() = Some("before_publish"));
        let growth = record_growth(
            &world.store,
            &lease,
            Phase::Active,
            &[("task_state", dir.as_path(), measured(&dir))],
            budget,
        );
        FAIL_AT.with(|at| *at.borrow_mut() = None);
        growth.unwrap()
    };
    // No room: stopped, although the record of it could not be written.
    let floor = StorageBudget {
        min_free_bytes: 1 << 50,
        slot_scratch_bytes: 1 << 20,
    };
    let Growth::Exceeded(record) = grow(&floor) else {
        panic!("not stopped");
    };
    assert_eq!(
        (record["reason"].as_str(), record["recorded"].as_bool()),
        (Some("storage_reservation_exceeded"), Some(false))
    );
    // Room, but the larger reservation cannot be written: nobody else would
    // see it, so the run is past the reservation it has and stops as well.
    let Growth::Exceeded(record) = grow(&tight) else {
        panic!("not stopped");
    };
    assert_eq!(
        (
            record["reason"].as_str(),
            record["recorded"].as_bool(),
            record["reserved_bytes"].as_u64()
        ),
        (
            Some("storage_reservation_extension_unrecorded"),
            Some(false),
            Some(1 << 20)
        )
    );
    // The ledger still holds what it held.
    let held = ledger(&world);
    assert_eq!(
        (held.revision, held.reservations[0].shares[0].reserved_bytes),
        (revision, 1 << 20)
    );
    // A run within its reservation is not stopped by the same failure: the
    // caller is told the record was not made.
    fs::remove_file(dir.join("agent-target/big")).unwrap();
    FAIL_AT.with(|at| *at.borrow_mut() = Some("before_publish"));
    let within = record_growth(
        &world.store,
        &lease,
        Phase::Active,
        &[("task_state", dir.as_path(), measured(&dir))],
        &tight,
    );
    FAIL_AT.with(|at| *at.borrow_mut() = None);
    assert!(within.is_err(), "{within:?}");
}

fn append_all(world: &World, task: &TaskSnapshotV1, events: Vec<TaskEventV1>) -> TaskSnapshotV1 {
    let mut task = task.clone();
    for event in events {
        task = world
            .store
            .append(&task.task_id, task.sequence, event)
            .unwrap();
    }
    task
}

fn started(world: &World, task: &TaskSnapshotV1) -> TaskSnapshotV1 {
    append_all(
        world,
        task,
        vec![
            TaskEventV1::TaskAdmitted,
            TaskEventV1::WorkspaceCreated {
                path: world.root.join("workspace").to_string_lossy().into_owned(),
            },
        ],
    )
}

/// The owner dies at each point of a run. Its reservation is settled once
/// from the Task's record, never twice and never left for good.
#[test]
fn a_lost_owner_is_settled_from_its_record_at_every_point_of_its_run() {
    let world = world();
    let budget = room_for_one(&world);
    // Right after the reservation: nothing was created.
    let early = submit(&world, "dies-early");
    let (_, lease) = ask(&world, &early, &budget).unwrap();
    assert!(lease.is_some());
    let settled = reconcile(&world.store).unwrap();
    assert_eq!(settled["released"][0]["task_id"], early.task_id.as_str());
    assert_eq!(
        ledger(&world).released.last().unwrap().reason,
        "owner_lost_before_start"
    );
    assert_eq!(reconcile(&world.store).unwrap()["released"], json!([]));
    assert_eq!(ledger(&world).released.len(), 1, "settled once");

    // After its areas exist, between steps: every child is known to have ended.
    let between = submit(&world, "dies-between-steps");
    let (_, lease) = ask(&world, &between, &budget).unwrap();
    assert!(lease.is_some());
    started(&world, &between);
    reconcile(&world.store).unwrap();
    assert_eq!(
        ledger(&world).released.last().unwrap().reason,
        "owner_lost_children_ended"
    );

    // During a step: the child's end is unknown, so the reservation is kept
    // with the reason and still counts against the next run.
    let during = submit(&world, "dies-during-a-step");
    let (_, lease) = ask(&world, &during, &budget).unwrap();
    assert!(lease.is_some());
    let running = started(&world, &during);
    append_all(
        &world,
        &running,
        vec![TaskEventV1::StepStarted {
            step: "verify".into(),
        }],
    );
    for _ in 0..2 {
        let settled = reconcile(&world.store).unwrap();
        assert_eq!(settled["released"], json!([]));
        assert_eq!(settled["held"][0]["hold"], "effect_outcome_unknown");
    }
    let held = ledger(&world);
    assert_eq!(held.reservations.len(), 1);
    assert_eq!(
        held.reservations[0].hold.as_deref(),
        Some("effect_outcome_unknown")
    );
    let next = submit(&world, "waits-for-the-unknown");
    let (record, lease) = ask(&world, &next, &budget).unwrap();
    assert!(lease.is_none(), "{record:#}");
    assert_eq!(
        record["other_reservations"][0]["hold"],
        "effect_outcome_unknown"
    );

    // A live owner is never settled by someone else.
    let live = submit(&world, "alive");
    let live_dir = world.store.task_dir(&live.task_id).unwrap();
    let run = domain::run_lock(&live_dir).unwrap();
    let (_, live_lease) = ask(&world, &live, &small()).unwrap();
    let live_lease = live_lease.unwrap();
    reconcile(&world.store).unwrap();
    assert!(
        ledger(&world)
            .reservations
            .iter()
            .any(|entry| entry.task_id == live.task_id && entry.hold.is_none())
    );
    release(&world.store, &live_lease, "run_ended").unwrap();
    drop(run);

    // A boot session that cannot be read, or the same one, proves no restart:
    // the reservation stays, whatever any clock says.
    for unproven in [None, boot_session()] {
        TEST_BOOT.with(|boot| *boot.borrow_mut() = Some(unproven));
        let settled = reconcile(&world.store).unwrap();
        assert_eq!(settled["released"], json!([]));
    }
    // In another boot session no process of the unknown run is left: its
    // reservation ends, and the waiting run is admitted.
    TEST_BOOT.with(|boot| *boot.borrow_mut() = Some(Some("another-boot-session".into())));
    let settled = reconcile(&world.store).unwrap();
    TEST_BOOT.with(|boot| *boot.borrow_mut() = None);
    assert_eq!(settled["released"][0]["task_id"], during.task_id.as_str());
    assert_eq!(
        ledger(&world).released.last().unwrap().reason,
        "owner_lost_before_restart"
    );
    let (record, lease) = ask(&world, &next, &budget).unwrap();
    assert!(lease.is_some(), "{record:#}");
}

#[test]
fn a_write_that_does_not_complete_leaves_the_ledger_as_it_was() {
    let world = world();
    let task = submit(&world, "torn");
    let _run = own(&world, &task);
    let (_, kept) = ask(&world, &task, &small()).unwrap();
    let kept = kept.unwrap();
    let before = ledger(&world);
    let other = submit(&world, "never-published");
    FAIL_AT.with(|at| *at.borrow_mut() = Some("before_publish"));
    let failed = ask(&world, &other, &small());
    FAIL_AT.with(|at| *at.borrow_mut() = None);
    assert!(matches!(failed, Err(TaskError::Io(_))), "{failed:?}");
    assert_eq!(ledger(&world), before, "nothing was reserved");
    // A temporary left by a writer that died is removed by the next writer.
    let dir = world.store.maintenance_dir().unwrap();
    let orphan = dir.join(format!("{TEMP_PREFIX}99999.1"));
    fs::write(&orphan, b"{").unwrap();
    let (_, lease) = ask(&world, &other, &small()).unwrap();
    assert!(lease.is_some());
    assert!(!orphan.exists());
    assert_eq!(ledger(&world).reservations.len(), 2);
    release(&world.store, &kept, "run_ended").unwrap();
}

#[test]
fn a_ledger_or_root_that_cannot_be_read_admits_nothing() {
    let world = world();
    let task = submit(&world, "blind");
    let absent = world.root.join("absent");
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let (record, lease) = reserve(
        &world.store,
        &Request {
            task_id: &task.task_id,
            roots: &[("task_state", world.store.root()), ("task_lanes", &absent)],
            resources: &[("task_state", dir.as_path())],
            budget: &small(),
            lifetime_ms: 1,
        },
    )
    .unwrap();
    assert!(lease.is_none());
    assert_eq!(
        (record["reason"].clone(), record["root"].clone()),
        (json!("storage_root_unavailable"), json!("task_lanes"))
    );
    // Roots on one filesystem share one requirement.
    let lanes = world.root.join("lanes");
    fs::create_dir(&lanes).unwrap();
    let shown = preview(
        &world.store,
        &[("task_state", world.store.root()), ("task_lanes", &lanes)],
        &StorageBudget {
            min_free_bytes: 1 << 50,
            slot_scratch_bytes: 1 << 50,
        },
    );
    assert_eq!(shown["volumes"].as_array().unwrap().len(), 1);
    assert_eq!(
        shown["volumes"][0]["roots"],
        json!(["task_state", "task_lanes"])
    );
    // A ledger that does not hold together is not an empty ledger.
    let ledger_file = world.store.maintenance_dir().unwrap().join(LEDGER_FILE);
    fs::write(
        &ledger_file,
        b"{\"schema\":\"kagiroi.task.storage_ledger.v1\"",
    )
    .unwrap();
    fs::set_permissions(
        &ledger_file,
        std::os::unix::fs::PermissionsExt::from_mode(0o600),
    )
    .unwrap();
    assert!(matches!(
        ask(&world, &task, &small()),
        Err(TaskError::Corrupt(_))
    ));
    let dispatched =
        runner::dispatch_task_with(&world.store, &task.task_id, &RunnerConfig::default()).unwrap();
    assert!(
        matches!(dispatched, DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(ref latest))
            if latest.sequence == task.sequence),
        "{dispatched:?}"
    );
}

/// The runner's own dispatch: the reservation is made under the run lock,
/// ends with the run, and a run whose end is unknown keeps it.
#[test]
fn a_dispatched_run_reserves_before_it_starts_and_ends_its_reservation_with_itself() {
    let world = world();
    let config = RunnerConfig {
        storage: small(),
        ..Default::default()
    };
    let task = submit(&world, "dispatched");
    let done = runner::dispatch_task_with(&world.store, &task.task_id, &config).unwrap();
    let DispatchOutcome::Finished(done) = done else {
        panic!("{done:?}");
    };
    assert!(done.state.is_terminal(), "{done:#?}");
    let after = ledger(&world);
    assert!(after.reservations.is_empty(), "{after:#?}");
    assert_eq!(
        (after.released.len(), after.released[0].reason.as_str()),
        (1, "run_ended")
    );
    assert_eq!(after.released[0].task_id, task.task_id);
    // A budget that does not fit reserves nothing and starts nothing.
    let waiting = submit(&world, "does-not-fit");
    let cramped = RunnerConfig {
        storage: StorageBudget {
            min_free_bytes: 1 << 50,
            slot_scratch_bytes: 1,
        },
        ..Default::default()
    };
    let held = runner::dispatch_task_with(&world.store, &waiting.task_id, &cramped).unwrap();
    assert!(matches!(
        held,
        DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(_))
    ));
    assert!(ledger(&world).reservations.is_empty());
    assert_eq!(
        runner::admission(&world.store, &waiting, &cramped)["reason"],
        "storage_capacity_insufficient"
    );
    // A run whose end is unknown keeps its reservation.
    let unknown = submit(&world, "unknown-end");
    let (_, lease) = ask(&world, &unknown, &small()).unwrap();
    let lease = lease.unwrap();
    let running = started(&world, &unknown);
    let running = append_all(
        &world,
        &running,
        vec![TaskEventV1::StepStarted {
            step: "verify".into(),
        }],
    );
    let finished = finish(&world.store, &lease, &running).unwrap();
    assert_eq!(
        (finished["released"].clone(), finished["hold"].clone()),
        (json!(false), json!("effect_outcome_unknown"))
    );
    assert_eq!(
        world.store.load(&waiting.task_id).unwrap().sequence,
        waiting.sequence
    );
}

/// #138 PR2-reader review, #179 fourth round: a Task whose record this reader
/// does not verify (a newer writer's format, a torn log) keeps its
/// reservation in the same boot and after a restart, and its record is not
/// touched. One whose record directory is gone keeps it until a restart: a
/// child of that run may still be writing in a lane.
#[test]
fn a_task_whose_record_is_not_verified_keeps_its_reservation_across_a_restart() {
    use crate::store::tests::{newer_event, publish_as_newer_writer, record_digests};
    let world = world();
    let mut runs = Vec::new();
    let [unsupported, torn, gone] = ["unsupported", "torn", "gone"].map(|name| {
        let task = submit(&world, name);
        runs.push(own(&world, &task));
        let (_, lease) = ask(&world, &task, &small()).unwrap();
        assert!(lease.is_some());
        started(&world, &task)
    });
    let dir = |task: &TaskSnapshotV1| world.store.task_dir(&task.task_id).unwrap();
    let line = newer_event(
        &unsupported,
        crate::TASK_EVENT_SCHEMA,
        json!({"type": "review_declined"}),
    );
    publish_as_newer_writer(
        &dir(&unsupported),
        &unsupported.task_id,
        &[line],
        crate::TASK_HEAD_SCHEMA,
    );
    let log = dir(&torn).join("events.log");
    let bytes = fs::read(&log).unwrap();
    fs::write(&log, &bytes[..bytes.len() - 1]).unwrap();
    fs::rename(dir(&gone), world.root.join("record-moved")).unwrap();
    // Every owner is gone without releasing.
    drop(runs);
    let records = [&unsupported, &torn].map(|task| record_digests(&dir(task)));
    let holds = || -> BTreeMap<String, Option<String>> {
        ledger(&world)
            .reservations
            .into_iter()
            .map(|entry| (entry.task_id, entry.hold))
            .collect()
    };
    let hold =
        |task: &TaskSnapshotV1, reason: &str| (task.task_id.clone(), Some(reason.to_string()));
    let mut expected = BTreeMap::from([
        hold(&unsupported, "owner_record_unsupported"),
        hold(&torn, "owner_record_corrupt"),
        hold(&gone, "owner_record_missing"),
    ]);
    // The same boot.
    for _ in 0..2 {
        reconcile(&world.store).unwrap();
        assert_eq!(holds(), expected);
    }
    // Another boot: no process of the run without a record is left; the
    // records this reader does not verify keep theirs.
    TEST_BOOT.with(|boot| *boot.borrow_mut() = Some(Some("another-boot-session".into())));
    let settled = reconcile(&world.store);
    TEST_BOOT.with(|boot| *boot.borrow_mut() = None);
    settled.unwrap();
    expected.remove(&gone.task_id);
    assert_eq!(holds(), expected);
    assert_eq!(
        ledger(&world).released.last().unwrap().reason,
        "owner_lost_before_restart"
    );
    assert_eq!(
        [&unsupported, &torn].map(|task| record_digests(&dir(task))),
        records
    );
}
