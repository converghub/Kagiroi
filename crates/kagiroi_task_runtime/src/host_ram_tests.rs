use super::*;
use crate::cargo_domain::Resources;
use crate::reservation::force_boot_session;
use crate::{TaskEventV1, TaskSnapshotV1};
use kagiroi_host_admission::{
    Attempt, DEFAULT_STAGE_BYTES, LEDGER_FILE, Ledger, read_stored, release,
};
use std::path::PathBuf;

const GIB: u64 = 1 << 30;

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: FileTaskStore,
    config: HostRamConfig,
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = FileTaskStore::open(root.join("state")).unwrap();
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
    }
}

impl World {
    fn dir(&self) -> PathBuf {
        self.config.ledger_dir.clone().unwrap()
    }

    fn lane(&self, name: &str) -> PathBuf {
        let lane = self.root.join("lanes").join(name);
        fs::create_dir_all(lane.join("out")).unwrap();
        lane
    }

    fn submit(&self, name: &str) -> TaskSnapshotV1 {
        let request = serde_json::from_value(json!({
            "schema": "kagiroi.task.create.v2", "request_id": name,
            "intent": "Fix arithmetic", "service": "calculator",
            "source": {"repository": self.root, "commit": "a".repeat(40)},
            "work": {
                "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
                "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
                "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
                "expected_failure_exit": 1,
            },
            "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
        }))
        .unwrap();
        let task = self.store.submit(request).unwrap();
        self.append(&task, TaskEventV1::TaskAdmitted)
    }

    fn append(&self, task: &TaskSnapshotV1, event: TaskEventV1) -> TaskSnapshotV1 {
        let current = self.store.load(&task.task_id).unwrap();
        self.store
            .append(&task.task_id, current.sequence, event)
            .unwrap()
    }

    /// The run lock a runner holds for as long as it owns its entries.
    fn own(&self, task: &TaskSnapshotV1) -> domain::RunLease {
        domain::run_lock(&self.store.task_dir(&task.task_id).unwrap()).unwrap()
    }

    fn ask(
        &self,
        task: &TaskSnapshotV1,
        generation: u64,
        stage: Stage,
        lane: &Path,
    ) -> (Value, Option<StageLease>) {
        let record = self.store.load(&task.task_id).unwrap();
        once(
            &self.dir(),
            &self.config,
            &StageRequest {
                store: &self.store,
                task: &record,
                generation,
                stage,
                lane,
            },
        )
    }

    fn admit(&self, task: &TaskSnapshotV1, generation: u64, stage: Stage) -> StageLease {
        let (record, lease) = self.ask(task, generation, stage, &self.lane(&task.task_id));
        lease.unwrap_or_else(|| panic!("{record:#}"))
    }

    fn ledger(&self) -> Ledger {
        match read_stored(&self.dir()).unwrap() {
            Stored::Ledger(ledger) => ledger,
            Stored::Absent => Ledger::empty(self.config.policy()),
            Stored::OtherContract(found) => panic!("{found:#}"),
        }
    }
}

/// One admission attempt of `request` through the adapter, as `acquire`
/// makes it (`ticket`: its place from an earlier attempt).
fn try_acquire(
    dir: &Path,
    config: &HostRamConfig,
    request: &StageRequest<'_>,
    ticket: Option<u64>,
) -> Result<(Value, Attempt), TaskError> {
    Ok(kagiroi_host_admission::try_acquire(
        dir,
        config,
        &request.ledger_request(),
        ticket,
        &TaskHost,
    )?)
}

/// One first attempt (no place in the queue yet): the record, and the lease
/// when admitted. A request that is not admitted but may be later is queued.
fn once(
    dir: &Path,
    config: &HostRamConfig,
    request: &StageRequest<'_>,
) -> (Value, Option<StageLease>) {
    match try_acquire(dir, config, request, None).unwrap() {
        (record, Attempt::Admitted(lease)) => (record, Some(lease)),
        (record, _) => (record, None),
    }
}

/// #195: what the real Task store and run lock answer about an owner that is
/// gone: every child known to have ended releases the entry, an unknown end
/// or a store that is gone keeps it, a live owner is never settled, and a
/// waiter leaves the queue once nobody holds its run lock, never before.
/// What the ledger then does with each answer is `kagiroi_host_admission`'s.
#[test]
fn a_lost_owner_is_settled_from_its_record() {
    let (world, other) = (world(), world());
    force_host_memory(Some(Some(32 * GIB)));
    // Between steps: every child is known to have ended.
    let between = world.submit("between");
    let owner = world.own(&between);
    world.admit(&between, 1, Stage::XtaskProducerBuild);
    drop(owner);
    let settled = reconcile(&world.config).unwrap();
    assert_eq!(settled["released"].as_array().unwrap().len(), 1);
    assert_eq!(
        world.ledger().released.last().unwrap().reason,
        "owner_lost_children_ended"
    );

    // During a step the child's end is unknown; a live owner's entry stays.
    let during = world.submit("during");
    let owner = world.own(&during);
    world.admit(&during, 1, Stage::DevelopmentCycle);
    world.append(
        &during,
        TaskEventV1::StepStarted {
            step: "cycle".into(),
        },
    );
    drop(owner);
    let live = world.submit("live");
    let live_owner = world.own(&live);
    let live_lease = world.admit(&live, 1, Stage::DevelopmentCycle);
    let settled = reconcile(&world.config).unwrap();
    assert_eq!(settled["released"], json!([]));
    let holds: Vec<_> = world
        .ledger()
        .entries
        .into_iter()
        .map(|entry| entry.hold)
        .collect();
    assert_eq!(holds, [Some("effect_outcome_unknown".to_string()), None]);

    // 24 GiB budget, 24 GiB held: the next one waits, while it holds its lock.
    let waiting = world.submit("waiting");
    let owner = world.own(&waiting);
    let lane = world.lane("waiting");
    let (record, lease) = world.ask(&waiting, 1, Stage::DevelopmentCycle, &lane);
    assert!(lease.is_none(), "{record:#}");
    reconcile(&world.config).unwrap();
    assert_eq!(world.ledger().waiters.len(), 1);
    drop(owner);
    reconcile(&world.config).unwrap();
    let ledger = world.ledger();
    assert!(ledger.waiters.is_empty());
    assert_eq!(
        ledger.removed_waiters.last().unwrap().reason,
        "waiter_owner_lost"
    );
    release(&live_lease, "stage_ended").unwrap();
    drop(live_owner);

    // Only another boot session ends the kept entry.
    force_boot_session(Some(Some("another-boot-session".into())));
    reconcile(&world.config).unwrap();
    force_boot_session(None);
    assert_eq!(
        world.ledger().released.last().unwrap().reason,
        "owner_lost_before_restart"
    );

    // A store that is gone says nothing about the run's children: held.
    let gone = other.submit("gone");
    let request = StageRequest {
        store: &other.store,
        task: &gone,
        generation: 1,
        stage: Stage::XtaskProducerBuild,
        lane: &lane,
    };
    let (_, lease) = once(&world.dir(), &world.config, &request);
    assert!(lease.is_some());
    fs::remove_dir_all(other.store.root()).unwrap();
    let settled = reconcile(&world.config).unwrap();
    assert_eq!(settled["held"][0]["hold"], "owner_store_missing");
    force_host_memory(None);
}

fn write_value(dir: &Path, value: &Value) {
    let path = dir.join(LEDGER_FILE);
    let _ = fs::remove_file(&path);
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn write_raw_handoff(lane: &Path, handoff: &Handoff) {
    let dir = lane.join(HANDOFF_DIR);
    fs::create_dir_all(&dir).unwrap();
    let path = lane.join(HANDOFF_PATH);
    let _ = fs::remove_file(&path);
    fs::write(&path, serde_json::to_vec(handoff).unwrap()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn read_handoff(lane: &Path) -> Handoff {
    serde_json::from_slice(&fs::read(lane.join(HANDOFF_PATH)).unwrap()).unwrap()
}

/// #195: a cycle's gates are granted only from a verified ledger entry of
/// their own lane's current `development_cycle` stage, less the controller
/// headroom; the grant then sets the gate's stop and Cargo jobs, and the
/// stage's lane stop is the entry. Anything else gives no grant, with the
/// reason.
#[test]
fn only_a_verified_entry_of_this_lane_grants_its_gates() {
    let world = world();
    let dir = world.dir();
    force_host_memory(Some(Some(64 * GIB)));
    let task = world.submit("handoff");
    let owner = world.own(&task);
    let lane = world.lane("handoff");
    let other_lane = world.lane("elsewhere");
    let reason = |checkout: &Path| verify_stage_grant_in(&dir, checkout).record["reason"].clone();

    let (_, build) = world.ask(&task, 2, Stage::XtaskProducerBuild, &lane);
    let build = build.unwrap();
    assert!(
        write_handoff(&build).is_err(),
        "only the cycle stage is handed off"
    );
    assert_eq!(reason(&lane), "stage_grant_handoff_absent");
    release(&build, "stage_ended").unwrap();

    let (_, cycle) = world.ask(&task, 2, Stage::DevelopmentCycle, &lane);
    let cycle = cycle.unwrap();
    write_handoff(&cycle).unwrap();
    let check = verify_stage_grant_in(&dir, &lane);
    let grant = check
        .grant()
        .cloned()
        .unwrap_or_else(|| panic!("{:#}", check.record));
    assert_eq!(grant.bytes, DEFAULT_STAGE_BYTES - CONTROLLER_HEADROOM_BYTES);
    assert_eq!(check.record["verified"], true);
    assert_eq!(check.record["stage_bytes"], DEFAULT_STAGE_BYTES);
    assert_eq!(check.record["grant_id"], cycle.grant_id.as_str());
    assert_eq!(grant.record["acceptance_eligible"], false);
    // The grant decides the gate's stop and jobs before it starts; the lane
    // stage's stop is the entry, at most the lane budget.
    let granted = Resources::granted(&[], &grant, 16).unwrap();
    assert_eq!(granted.memory_stop_bytes, 8 * GIB);
    assert_eq!(granted.jobs_env, Some(4));
    let eight = crate::cargo_domain::JobsSetting {
        source: "argv:--jobs".into(),
        raw: "8".into(),
        jobs: 8,
    };
    assert!(Resources::granted(&[eight], &grant, 16).is_err());
    assert_eq!(
        crate::canonical::granted_lane_limits(&[], cycle.bytes).memory_stop_bytes,
        DEFAULT_STAGE_BYTES
    );
    assert_eq!(
        crate::canonical::granted_lane_limits(&[], 40 * GIB).memory_stop_bytes,
        LANE_MEMORY_STOP_BYTES
    );

    // The handoff copied into another lane.
    let genuine = read_handoff(&lane);
    write_raw_handoff(&other_lane, &genuine);
    assert_eq!(reason(&other_lane), "stage_grant_lane_mismatch");
    // A forged handoff naming the other lane with this entry.
    let mut forged = genuine.clone();
    forged.lane = other_lane.to_string_lossy().into_owned();
    write_raw_handoff(&other_lane, &forged);
    assert_eq!(reason(&other_lane), "stage_grant_entry_mismatch");
    // A forged size, Task or generation, an unknown entry, another stage.
    for (change, expected) in [
        (
            Box::new(|h: &mut Handoff| h.bytes = 28 * GIB) as Box<dyn Fn(&mut Handoff)>,
            "stage_grant_entry_mismatch",
        ),
        (
            Box::new(|h: &mut Handoff| h.task_id = "task-other".into()),
            "stage_grant_entry_mismatch",
        ),
        (
            Box::new(|h: &mut Handoff| h.dispatch_generation = 1),
            "stage_grant_entry_mismatch",
        ),
        (
            Box::new(|h: &mut Handoff| h.grant_id = "1-2-3".into()),
            "stage_grant_entry_absent",
        ),
        (
            Box::new(|h: &mut Handoff| h.stage = Stage::XtaskProducerBuild),
            "stage_grant_not_development_cycle",
        ),
    ] {
        let mut handoff = genuine.clone();
        change(&mut handoff);
        write_raw_handoff(&lane, &handoff);
        assert_eq!(reason(&lane), expected);
    }
    fs::write(lane.join(HANDOFF_PATH), b"{\"schema\":").unwrap();
    assert_eq!(reason(&lane), "stage_grant_handoff_unreadable");
    write_raw_handoff(&lane, &genuine);
    fs::set_permissions(lane.join(HANDOFF_PATH), fs::Permissions::from_mode(0o622)).unwrap();
    assert_eq!(reason(&lane), "stage_grant_handoff_identity_invalid");
    write_raw_handoff(&lane, &genuine);
    assert!(verify_stage_grant_in(&dir, &lane).grant().is_some());

    // A ledger under another per-job estimate, or of another contract.
    let stored = world.ledger();
    let mut skewed = stored.clone();
    skewed.policy.per_job_memory_bytes = GIB;
    write_ledger(&dir, &skewed);
    assert_eq!(reason(&lane), "stage_grant_policy_mismatch");
    let mut foreign = serde_json::to_value(&stored).unwrap();
    foreign["policy"]["contract"] = json!("kagiroi.host_ram.policy.v0");
    write_value(&dir, &foreign);
    assert_eq!(reason(&lane), "stage_grant_contract_mismatch");
    write_ledger(&dir, &stored);

    // Another boot session: the entry proves nothing any more.
    force_boot_session(Some(Some("another-boot-session".into())));
    assert_eq!(reason(&lane), "stage_grant_boot_session_changed");
    force_boot_session(None);

    // The owner is lost during the cycle: the entry is held, not granted.
    world.append(
        &task,
        TaskEventV1::StepStarted {
            step: "cycle".into(),
        },
    );
    drop(owner);
    reconcile(&world.config).unwrap();
    assert_eq!(reason(&lane), "stage_grant_entry_held");
    // A newer generation of the Task makes the held entry stale.
    let _owner = world.own(&task);
    let (_, newer) = world.ask(&task, 3, Stage::XtaskProducerBuild, &lane);
    assert!(newer.is_some());
    assert_eq!(reason(&lane), "stage_grant_generation_stale");

    // Once the stage ends the handoff is gone and so is the grant.
    remove_handoff(&lane);
    assert_eq!(reason(&lane), "stage_grant_handoff_absent");
    assert!(
        verify_stage_grant_in(&dir, &world.root.join("missing"))
            .grant()
            .is_none()
    );
    force_host_memory(None);
}

fn write_ledger(dir: &Path, ledger: &Ledger) {
    write_value(dir, &serde_json::to_value(ledger).unwrap());
}

// The dispatcher's bounds: never more runs than the ledger has roots and
// budget for, the ones outside it within half of what the ledger leaves.
#[test]
fn the_run_limits_follow_the_ledger_and_the_memory_it_leaves() {
    let config = HostRamConfig::default();
    let of = |memory: u64| {
        let limits = RunLimits::of(&config, Some(memory));
        (limits.total, limits.outside_ledger)
    };
    assert_eq!(of(64 * GIB), (4, 2));
    assert_eq!(of(32 * GIB), (2, 1));
    assert_eq!(of(16 * GIB), (1, 1));
    assert_eq!(of(GIB), (1, 1));
    // More memory adds no root: the ledger's own count is the ceiling.
    assert_eq!(of(512 * GIB), (4, 4));
    let narrow = HostRamConfig {
        max_root_grants: 2,
        ..config.clone()
    };
    assert_eq!(RunLimits::of(&narrow, Some(512 * GIB)).total, 2);
    assert_eq!(RunLimits::of(&config, None), RunLimits::default());
    // An owner's lower bound lowers both, and none raises them.
    let host = RunLimits::of(&config, Some(64 * GIB));
    assert_eq!(host.at_most(1), RunLimits::default());
    assert_eq!(host.at_most(3).outside_ledger, 2);
    assert_eq!(host.at_most(64), host);
}
