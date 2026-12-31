//! A resident Task's verification lanes (#452): one lane per run of a
//! verification, found from its home in the Task's directory and retired by
//! the Task-lane maintenance (the lifecycle is the maintenance tests' own
//! stand-in, `lane_sweep::tests::HELPER`), whatever the run did and whatever
//! the Task's state.
use super::*;
use crate::runner::RunnerConfig;
use crate::{
    FileTaskStore, SourceIdentityV1, TASK_CREATE_SCHEMA_V4, TaskBudgetV1, TaskWorkV1,
    VerificationProfileV1,
};
use std::fs;
use std::time::{Duration, Instant};

const DAY: u64 = 24 * 60 * 60 * 1000;

struct Fixture {
    _tmp: tempfile::TempDir,
    store: FileTaskStore,
    task: TaskSnapshotV1,
    dir: PathBuf,
    source: PathBuf,
    root: PathBuf,
    runs: PathBuf,
}

impl Fixture {
    /// A Ready resident Task of the canonical profile whose source holds the
    /// lifecycle stand-in, and an empty lanes root.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let source = base.join("source");
        fs::create_dir(&source).unwrap();
        let committed = crate::resident::tests::commit_tree(
            &source,
            &[
                (c::LIFECYCLE, lane_sweep::tests::HELPER, 0o644),
                ("fault", "none", 0o644),
                ("docs/notes.md", "notes\n", 0o644),
            ],
        );
        let root = base.join("lanes");
        fs::create_dir(&root).unwrap();
        let runs = base.join("runs");
        fs::create_dir(&runs).unwrap();
        let store = FileTaskStore::open(base.join("tasks")).unwrap();
        let now = crate::closeout::now_unix_ms();
        let request = CreateTaskRequestV1 {
            schema: TASK_CREATE_SCHEMA_V4.into(),
            request_id: "resident-lanes".into(),
            intent: "docs".into(),
            service: "sample".into(),
            source: SourceIdentityV1 {
                repository: committed.repository,
                commit: committed.commit,
            },
            work: TaskWorkV1::ExternalResident {
                profile: VerificationProfileV1::KagiroiDevelopmentCycle,
                path_scope: vec!["docs".into()],
                read_scope: vec!["docs".into()],
                execute_profiles: Vec::new(),
                base_tree_visible_to_execute: false,
                max_candidates: 3,
                expires_at_unix_ms: now + DAY,
                follows: None,
            },
            budget: TaskBudgetV1 {
                max_wall_time_ms: 3_600_000,
                max_output_bytes: 8 << 20,
                max_steps: 64,
                max_attempts: 1,
            },
        };
        let id = store.submit(request).unwrap().task_id;
        crate::runner::dispatch_task_with(&store, &id, &RunnerConfig::default()).unwrap();
        let task = store.load(&id).unwrap();
        assert_eq!(task.state, TaskState::Ready);
        let dir = store.task_dir(&id).unwrap();
        Self {
            _tmp: tmp,
            store,
            task,
            dir,
            source,
            root,
            runs,
        }
    }

    fn lane_run(&self, n: u8, run: u32) -> LaneRun {
        LaneRun {
            operation_id: format!("rop-{}", format!("{n:02x}").repeat(32)),
            verification_id: format!("ver-{}", format!("{n:02x}").repeat(16)),
            run,
            task_dir: self.dir.clone(),
            request: self.task.request.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            outside_isolation: false,
        }
    }

    fn lane(&self, lane_run: &LaneRun) -> PathBuf {
        self.root.join(lane_run.name(&self.task.task_id))
    }

    fn owner(&self) -> String {
        c::lane_owner(&self.task.task_id)
    }

    /// A run's lane made (with a payload) and its home prepared.
    fn made(&self, lane_run: &LaneRun) -> PathBuf {
        let lane = self.lane(lane_run);
        fs::create_dir(&lane).unwrap();
        fs::write(lane.join("payload"), "lane").unwrap();
        prepare(
            lane_run,
            &self.task.task_id,
            &lane,
            &self.root,
            &self.owner(),
        )
        .unwrap()
    }

    fn calls(&self, op: &str) -> usize {
        fs::read(self.source.join(format!("{op}-invoked"))).map_or(0, |bytes| bytes.len())
    }

    fn config(&self) -> RunnerConfig {
        RunnerConfig {
            task_lanes_root: Some(self.root.clone()),
            ..RunnerConfig::default()
        }
    }

    fn maintain(&self, lane_run: &LaneRun) -> Value {
        maintain(
            &self.task.task_id,
            &self.task.request,
            &self.dir,
            &lane_run.name(&self.task.task_id),
            Some(&self.root),
            &MaintenanceBudget::default(),
        )
    }
}

fn command_receipt(exit_code: i32, artifacts: Vec<ArtifactRefV1>) -> Value {
    json!({"child_reaped": true, "child_started": true, "outcome": "exited",
        "exit_code": exit_code, "execution_domain": "host-trusted-git-diagnostic",
        "argv": ["git", "status"], "supervisor": null, "artifacts": artifacts})
}

/// A run of `lane_run` as its journal records it: a step before its lane,
/// then its lane created by the helper (`created`; else refused) and the
/// cycle's record. `open_step`: a step started whose end was never recorded.
fn run_journal<'a>(
    f: &'a Fixture,
    lane_run: &LaneRun,
    created: bool,
    open_step: Option<&str>,
) -> Run<'a> {
    let run_dir = f.runs.join(lane_run.operation_id.get(4..20).unwrap());
    fs::create_dir(&run_dir).unwrap();
    let save = |name: &str, bytes: &[u8]| super::super::save(&run_dir, name, bytes).unwrap();
    let mut entries: Vec<TaskEventV1> = vec![
        TaskEventV1::StepStarted {
            step: "source-head".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "source-head".into(),
            receipt: command_receipt(0, vec![save("source-head.stdout", b"head\n")]),
        },
        TaskEventV1::StepStarted {
            step: "lane-create".into(),
        },
    ];
    if created {
        let manifest = json!({"complete": true, "workspace": f.lane(lane_run),
            "source_commit": f.task.request.source.commit, "owner": f.owner(),
            "lease": {"state": "active"}, "acceptance_eligible": false});
        let created = save(
            "lane-create.stdout",
            &serde_json::to_vec(&manifest).unwrap(),
        );
        entries.push(TaskEventV1::ToolCompleted {
            step: "lane-create".into(),
            receipt: command_receipt(0, vec![created]),
        });
        let refs: Vec<ArtifactRefV1> = [
            "development-cycle.json",
            "gate-timing-report.json",
            "gate-docs.verdict.json",
        ]
        .into_iter()
        .map(|name| save(name, b"{\"cycle\":true}"))
        .collect();
        entries.push(TaskEventV1::StepStarted {
            step: "cycle-record".into(),
        });
        entries.push(TaskEventV1::ToolCompleted {
            step: "cycle-record".into(),
            receipt: json!({"schema": c::RECORD_SCHEMA, "outcome": "passed", "artifacts": refs}),
        });
    } else {
        let refused = save(
            "lane-create.stdout",
            b"{\"blocked\":true,\"blocking_reason\":\"workspace_already_exists\"}",
        );
        entries.push(TaskEventV1::ToolCompleted {
            step: "lane-create".into(),
            receipt: command_receipt(78, vec![refused]),
        });
    }
    if let Some(step) = open_step {
        entries.push(TaskEventV1::StepStarted { step: step.into() });
    }
    let mut run = Run::new(
        &f.store,
        &f.task.task_id,
        run_dir,
        Instant::now() + Duration::from_secs(90),
        1 << 20,
    );
    run.local = Some(crate::runner::LocalJournal {
        entries: std::cell::RefCell::new(
            entries
                .iter()
                .map(|event| serde_json::to_value(event).unwrap())
                .collect(),
        ),
        steps: std::cell::Cell::new(0),
        max_steps: 64,
        stop: Box::new(|| false),
        on_change: std::cell::RefCell::new(None),
        lane: Some(lane_run.clone()),
        lane_end: std::cell::RefCell::new(None),
    });
    run
}

#[test]
fn a_verified_lane_is_frozen_in_its_home_and_retired_by_the_task_lane_maintenance() {
    let f = Fixture::new();
    let lane_run = f.lane_run(1, 1);
    let home = f.made(&lane_run);
    let run = run_journal(&f, &lane_run, true, None);
    let end = freeze_and_retire(&run, &home, &lane_run, &f.root, true);
    assert_eq!(end["retire"]["status"], "retired", "{end}");
    assert_eq!(end["retire"]["pass"], "attempted");
    assert!(!f.lane(&lane_run).exists());
    assert_eq!((f.calls("plan"), f.calls("apply")), (1, 1));
    // Its record names the lane's steps only, from `lane-create` on, and
    // the home keeps each file they registered.
    let bytes = fs::read(home.join(RECORD)).unwrap();
    assert_eq!(end["record"]["sha256"], crate::sha256(&bytes));
    let record: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(record["events"][0]["step"], "lane-create");
    assert_eq!(record["lane"]["name"], lane_run.name(&f.task.task_id));
    for name in [
        "lane-create.stdout",
        "development-cycle.json",
        "gate-timing-report.json",
        "gate-docs.verdict.json",
    ] {
        assert!(home.join(name).is_file(), "{name}");
    }
    assert!(!home.join("source-head.stdout").exists());
    // The plan named the home's copies as its evidence.
    let plan = fs::read_dir(&home)
        .unwrap()
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().ends_with("-plan.json"))
        .unwrap();
    let plan: Value = serde_json::from_slice(&fs::read(plan.path()).unwrap()).unwrap();
    let evidence = plan["actions"][0]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 4, "{plan}");
    assert!(
        evidence
            .iter()
            .all(|item| Path::new(item["path"].as_str().unwrap()).starts_with(&home))
    );
    // Retired is retired: a later pass reads it, and does nothing.
    let again = f.maintain(&lane_run);
    assert_eq!(again["status"], "retired", "{again}");
    assert_eq!(again["pass"], "unchanged");
    assert_eq!((f.calls("plan"), f.calls("apply")), (1, 1));
    let passed = crate::runner::reclaim_leftovers(&f.store, &f.config()).unwrap();
    assert!(passed.is_empty(), "{passed:?}");
    // The Task's own record is unchanged by any of it.
    assert_eq!(f.store.load(&f.task.task_id).unwrap(), f.task);
}

#[test]
fn an_interrupted_freeze_recovers_only_after_the_writer_exits() {
    let f = Fixture::new();
    let lane = f.lane_run(1, 1);
    let home = f.made(&lane);
    let run = run_journal(&f, &lane, true, None);
    let lock = crate::domain::run_lock(&home).unwrap();
    // Simulate one durable checkpoint per event, as production writes them.
    let journal = &run.local.as_ref().unwrap().entries;
    let events = journal.take();
    for event in events {
        journal.borrow_mut().push(event);
        checkpoint(&run, &home, &lane).unwrap();
    }
    assert_eq!(f.maintain(&lane)["reason"], "resident_lane_run_active");
    assert!(!home.join(RECORD).exists());
    drop(lock);
    let result = f.maintain(&lane);
    assert_eq!(result["status"], "retired", "{result}");
    assert!(home.join(RECORD).is_file());
    assert!(!home.join(PENDING).exists());
    assert_eq!(f.maintain(&lane)["pass"], "unchanged");
}

#[test]
fn a_lane_whose_step_end_is_unknown_is_held_with_everything_it_left() {
    let f = Fixture::new();
    let lane_run = f.lane_run(4, 1);
    let home = f.made(&lane_run);
    let run = run_journal(&f, &lane_run, true, Some("cycle"));
    let end = freeze_and_retire(&run, &home, &lane_run, &f.root, true);
    assert_eq!(end["retire"]["status"], "held", "{end}");
    assert!(
        end["retire"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("effect_outcome_unknown"),
        "{end}"
    );
    assert!(f.lane(&lane_run).exists());
    assert_eq!(f.calls("plan"), 0);
}

#[test]
fn a_lane_its_helper_refused_to_create_has_nothing_to_retire() {
    let f = Fixture::new();
    let lane_run = f.lane_run(5, 1);
    let home = prepare(
        &lane_run,
        &f.task.task_id,
        &f.lane(&lane_run),
        &f.root,
        &f.owner(),
    )
    .unwrap();
    let run = run_journal(&f, &lane_run, false, None);
    let end = freeze_and_retire(&run, &home, &lane_run, &f.root, false);
    assert_eq!(end["retire"]["status"], "absent", "{end}");
    assert_eq!(end["retire"]["reason"], "lane_not_created");
    let again = f.maintain(&lane_run);
    assert_eq!(again["status"], "absent", "{again}");
    // Anything at its path then is not this run's: held, never retired.
    fs::create_dir(f.lane(&lane_run)).unwrap();
    let held = f.maintain(&lane_run);
    assert_eq!(held["status"], "held", "{held}");
    assert_eq!(held["reason"], "resident_lane_not_created_by_run");
    assert!(f.lane(&lane_run).exists());
    assert_eq!(f.calls("plan"), 0);
}

#[test]
fn a_home_is_made_once_and_an_entry_this_code_did_not_make_holds_the_lanes() {
    let f = Fixture::new();
    let lane_run = f.lane_run(6, 1);
    f.made(&lane_run);
    // A second run of the same name never takes the home.
    assert_eq!(
        prepare(
            &lane_run,
            &f.task.task_id,
            &f.lane(&lane_run),
            &f.root,
            &f.owner()
        )
        .unwrap_err(),
        rejected("resident_lane_home_exists")
    );
    fs::create_dir(f.dir.join(RESIDENT_LANES).join("unknown")).unwrap();
    let passed = crate::runner::reclaim_leftovers(&f.store, &f.config()).unwrap();
    let (_, report) = passed
        .iter()
        .find(|(_, report)| report["schema"] == "kagiroi.resident.lane_maintenance.v1")
        .unwrap();
    assert_eq!(report["status"], "held");
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .contains("resident_lane_home_unknown:unknown"),
        "{report}"
    );
    assert!(f.lane(&lane_run).exists());
}
