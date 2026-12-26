//! Native diagnostic regressions through the normal retirement entry. The
//! lifecycle stand-in only substitutes filesystem planning/deletion, not the
//! Task log, Run::step, supervisor decoder, artifact guard or scratch closeout.
use super::*;
use crate::{
    CommandSpecV1, CreateTaskRequestV1, FileTaskStore, SourceIdentityV1, TASK_CREATE_SCHEMA,
    TaskBudgetV1, TaskState, TaskWorkV1,
};
use std::fs;
use std::time::{Duration, Instant};

thread_local! {
    static MAINTENANCE_SECONDS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// The seconds of this retirement's apply (set from `MAINTENANCE_SECONDS`
    /// when the retirement starts, so none outlives its retirement).
    static APPLY_SECONDS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static APPLY_TIMEOUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static READER_AT_RECORD: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// A display reader takes the record lock after the summary step has started
/// and keeps it for the given time, which outlasts the run's own wait.
pub(super) fn before_record_read(run: &Run<'_>) {
    if let Some(held_for) = READER_AT_RECORD.with(|reader| reader.take()) {
        let reader = run.store.hold_record_for_test(run.id);
        std::thread::spawn(move || {
            std::thread::sleep(held_for);
            drop(reader);
        });
    }
}

/// A retirement starts: the seconds a test set are this retirement's.
pub(super) fn arm_apply_budget() {
    APPLY_SECONDS.with(|apply| apply.set(MAINTENANCE_SECONDS.with(|seconds| seconds.take())));
}

/// The apply's maintenance budget when a test set its seconds: counted from
/// the apply's own start, so that its deadline (not the Task's) is the one
/// that stops the apply, however long the plan before it took (#160 E11a
/// review 9, §20.6: under load the plan's time used up a deadline counted
/// from the retirement's start, and the apply never started:
/// `maintenance_child_time`). The stop itself stays real: the supervisor
/// stops the apply at this deadline. None: the run's own budget.
pub(super) fn apply_budget() -> Option<MaintenanceBudget> {
    APPLY_SECONDS.with(|seconds| seconds.take()).map(|seconds| {
        MaintenanceBudget::new(
            crate::maintenance_budget::MaintenanceLimits {
                max_duration: Duration::from_secs(seconds),
                ..Default::default()
            },
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    })
}

pub(super) fn before_apply(run: &mut Run<'_>) {
    if APPLY_TIMEOUT.with(|flag| flag.replace(false)) {
        run.deadline = Instant::now() + Duration::from_secs(2);
    }
}

const LIFECYCLE: &str = r#"import hashlib, json, os, shutil, sys, time
op = sys.argv[1]
opts, evidence = {}, []
for index in range(2, len(sys.argv), 2):
    key, value = sys.argv[index:index+2]
    if key == '--task-evidence': evidence.append(value)
    else: opts[key] = value
with open(op + '-invoked', 'a') as stream: stream.write('1')
mode = open(os.path.join(opts['--source'], 'fault')).read()
out = opts['--artifact-dir']
os.makedirs(out)
if op == 'plan':
    records = [{'path': path, 'sha256': hashlib.sha256(open(path, 'rb').read()).hexdigest(),
                'bytes': os.stat(path).st_size} for path in evidence]
    if mode == 'forged-digest': records[0]['sha256'] = '0' * 64
    if mode == 'missing-reference': records.pop()
    plan = {'schema': 'kagiroi.storage_lifecycle_plan.v1', 'actions': [{
        'action_id': 'owned-lane', 'kind': 'task_lane_retire',
        'path': opts['--task-lane'], 'evidence': records,
        'references': [], 'bytes': 4096,
        'task_lane_retire_contract': 'partial_inventory.v2'}], 'keeps': []}
    if mode == 'plan-keeps':
        plan['actions'], plan['keeps'] = [], [{'reason': 'fixture_keeps_lane'}]
    raw = json.dumps(plan).encode()
    open(os.path.join(out, 'plan.json'), 'wb').write(raw)
    if mode == 'replace-after-plan': open(evidence[0], 'wb').write(b'{"replaced":true}')
    if mode == 'seed-unverifiable':
        # §32.4 (P1-1): whether a gate seed claims the lane cannot be checked
        # after its plan.
        os.makedirs(os.path.join(opts['--task-lane'], '.git', 'kagiroi'))
        os.chmod(os.path.join(opts['--task-lane'], '.git', 'kagiroi'), 0)
    print('plan_sha256: ' + hashlib.sha256(raw).hexdigest())
else:
    raw = open(opts['--plan'], 'rb').read()
    assert hashlib.sha256(raw).hexdigest() == opts['--plan-sha256']
    # Even the test child requires a durable Task reference before deletion.
    events = [json.loads(line) for line in open('events.log')]
    assert any(event['payload'].get('step') == 'lane-retire-plan' and
               any(item['name'] == 'lane-retire-plan.json' for item in event['evidence_refs'])
               for event in events)
    if os.path.isfile('lane-sweep-attempt.json'):
        # A known-reaped interruption permits a new maintenance attempt, not
        # replay of the normal step's saved plan or overwriting its evidence.
        attempt = json.load(open('lane-sweep-attempt.json'))
        prefix = 'lane-sweep-' + attempt['attempt']
        assert opts['--plan'] == os.path.join(attempt['work'], 'plan', 'plan.json')
        assert raw == open(prefix + '-plan.json', 'rb').read()
        assert raw != open('lane-retire-plan.json', 'rb').read()
        assert os.path.isfile(prefix + '-plan-proof.json')
    action = json.loads(raw)['actions'][0]
    lane = action['path']
    journal = os.path.join(out, 'journal.jsonl')
    with open(journal, 'w') as stream:
        stream.write(json.dumps({'schema': 'kagiroi.storage_lifecycle_journal.v1',
                                'phase': 'intent', 'kind': 'task_lane_retire',
                                'action_id': action['action_id'], 'path': lane}) + '\n')
        stream.flush()
        os.fsync(stream.fileno())
    if mode == 'deadline-partial':
        # The real helper's own stop at its deadline (#195): part removed,
        # the journal's partial record and a result that say so, exit 0.
        if os.path.exists(os.path.join(lane, 'payload')):
            os.unlink(os.path.join(lane, 'payload'))
        with open(journal, 'a') as stream:
            stream.write(json.dumps({'phase': 'partial', 'action_id': action['action_id'],
                                     'reason': 'maintenance_deadline_reached',
                                     'stop_class': 'deadline', 'removed_entries': 1}) + '\n')
        json.dump({'schema': 'kagiroi.storage_lifecycle_result.v1',
                   'plan_sha256': opts['--plan-sha256'], 'scope': opts['--source'],
                   'selected': 1, 'applied': 0, 'kept': 1, 'deadline_reached': True,
                   'budget_exhausted': False, 'partial_effect_possible': True,
                   'removed_entries': 1, 'removed_allocated_bytes': 4096,
                   'deferred_directories': 0, 'lane_remaining': True, 'tail': 'not_started',
                   'task_lane_retire_contract': 'partial_inventory.v2',
                   'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False,
                   'kinds': ['task_lane_retire'], 'effect_class': 'local_storage_maintenance',
                   'authorization_mode': 'explicit_plan_sha256_and_kinds'},
                  open(os.path.join(out, 'result.json'), 'w'))
        sys.exit(0)
    if mode in ('interrupt-partial', 'interrupt-no-result'):
        os.unlink(os.path.join(lane, 'payload'))
        with open(journal, 'a') as stream:
            stream.write('{"phase":"partial","removed":"payload"}\n')
            stream.flush()
            os.fsync(stream.fileno())
        if mode == 'interrupt-partial':
            json.dump({'applied': 0, 'partial': True}, open(os.path.join(out, 'result.json'), 'w'))
        open('apply-partial', 'w').close()
        time.sleep(60)
    shutil.rmtree(lane)
    # The whole listing and then the lane's identity skeleton (#160 E11a).
    result = {'schema': 'kagiroi.storage_lifecycle_result.v1',
              'plan_sha256': opts['--plan-sha256'], 'scope': opts['--source'],
              'selected': 1, 'applied': 1, 'kept': 0, 'deadline_reached': False,
              'budget_exhausted': False, 'partial_effect_possible': False,
              'removed_entries': 2, 'removed_allocated_bytes': 8192, 'deferred_directories': 0,
              'lane_remaining': False, 'tail': 'done',
              'task_lane_retire_contract': 'partial_inventory.v2',
              'acceptance_eligible': False, 'release_proof': False, 'direct_merge': False,
              'kinds': ['task_lane_retire'], 'effect_class': 'local_storage_maintenance',
              'authorization_mode': 'explicit_plan_sha256_and_kinds'}
    json.dump(result, open(os.path.join(out, 'result.json'), 'w'))
    if mode == 'retired-without-tail':
        # An older helper's whole removal: no tail, no progress fields.
        for key in ('lane_remaining', 'tail', 'task_lane_retire_contract'):
            result.pop(key)
        json.dump(result, open(os.path.join(out, 'result.json'), 'w'))
    # §32.5: the skeleton recorded with the root's tombstone, the root's
    # confirmed removal through it, then `tail_done`.
    tomb = '.' + os.path.basename(lane) + '.retire-' + 'e' * 32
    tail = [{'phase': 'tail_intent', 'entries': [{'path': '', 'type': 'directory',
                                                  'tombstone': tomb}]},
            {'phase': 'tail_step', 'path': '', 'tombstone': tomb},
            {'phase': 'tail_done'}, {'phase': 'done'}]
    with open(journal, 'a') as stream:
        for record in ([{'phase': 'done'}] if mode == 'retired-without-tail' else tail):
            stream.write(json.dumps({**record, 'action_id': action['action_id']}) + '\n')
    if mode == 'journal-missing':
        os.rename(journal, os.path.join(out, 'journal.original'))
"#;

struct Fixture {
    _temp: tempfile::TempDir,
    store: FileTaskStore,
    id: String,
    dir: PathBuf,
    source: PathBuf,
    lanes: PathBuf,
    lane: PathBuf,
    record: Value,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let source = root.join("source");
        let lanes = root.join("lanes");
        fs::create_dir_all(source.join("scripts")).unwrap();
        fs::write(source.join(c::LIFECYCLE), LIFECYCLE).unwrap();
        fs::write(source.join("fault"), "none").unwrap();
        fs::create_dir(&lanes).unwrap();
        let store = FileTaskStore::open(root.join("tasks")).unwrap();
        let task = store.submit(CreateTaskRequestV1 {
            schema: TASK_CREATE_SCHEMA.into(), request_id: "normal-lane-retirement".into(),
            intent: "Verify normal lane retirement".into(), service: "sample".into(),
            source: SourceIdentityV1 {
                repository: source.to_str().unwrap().into(), commit: "a".repeat(40),
            },
            work: TaskWorkV1::ExplicitPatch {
                allowed_paths: vec!["value.py".into()],
                proposal_diff: "diff --git a/value.py b/value.py\n--- a/value.py\n+++ b/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n".into(),
                verification: CommandSpecV1 { program: "/usr/bin/python3".into(), args: vec!["test.py".into()] },
                expected_failure_exit: 1,
            },
            budget: TaskBudgetV1 { max_wall_time_ms: 120_000, max_output_bytes: 1 << 20, max_steps: 64, max_attempts: 1 },
        }).unwrap();
        let id = task.task_id;
        let dir = store.task_dir(&id).unwrap();
        fs::create_dir(dir.join("workspace")).unwrap();
        fs::write(dir.join("workspace/payload"), "scratch").unwrap();
        let lane = lanes.join(c::lane_name(&id));
        fs::create_dir(&lane).unwrap();
        fs::write(lane.join("payload"), "keep until verified").unwrap();
        super::super::append(&store, &id, TaskEventV1::TaskAdmitted).unwrap();
        super::super::append(
            &store,
            &id,
            TaskEventV1::WorkspaceCreated {
                path: dir.join("workspace").to_str().unwrap().into(),
            },
        )
        .unwrap();
        let refs: Vec<_> = [
            "development-cycle.json",
            "gate-timing-report.json",
            "gate-test.verdict.json",
        ]
        .into_iter()
        .map(|name| save(&dir, name, b"{\"saved\":true}").unwrap())
        .collect();
        let record = json!({"schema": c::RECORD_SCHEMA,
            "cycle": {"artifact": refs[0], "gate_timing_report": refs[1]},
            "gates": [{"verdict": refs[2]}]});
        let fixture = Self {
            _temp: temp,
            store,
            id,
            dir,
            source,
            lanes,
            lane,
            record,
        };
        fixture.record_step(
            "cycle-record",
            json!({
                "schema": c::RECORD_SCHEMA, "outcome": "passed", "artifacts": refs,
            }),
        );
        fixture.record_step("lane-release", command_receipt(true));
        fixture
    }

    /// Register the same manifest contract the normal lane-create step saves,
    /// so #152 recognizes this lane as a real cleanup candidate.
    fn register_lane_candidate(&self) {
        let task = self.store.load(&self.id).unwrap();
        let manifest = json!({
            "complete": true,
            "workspace": self.lane,
            "source_commit": task.request.source.commit,
            "owner": c::lane_owner(&self.id),
            "lease": {"state": "active"},
            "acceptance_eligible": false,
        });
        let reference = save(
            &self.dir,
            "lane-create.stdout",
            &serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut receipt = command_receipt(true);
        receipt["artifacts"] = json!([reference]);
        self.record_step("lane-create", receipt);
        assert_eq!(
            super::leftover_lane(
                &self.store,
                &self.store.load(&self.id).unwrap(),
                &self.lanes,
            ),
            Some(self.lane.clone()),
        );
    }

    fn record_step(&self, step: &str, receipt: Value) {
        super::super::append(
            &self.store,
            &self.id,
            TaskEventV1::StepStarted { step: step.into() },
        )
        .unwrap();
        super::super::append(
            &self.store,
            &self.id,
            TaskEventV1::ToolCompleted {
                step: step.into(),
                receipt,
            },
        )
        .unwrap();
    }

    fn run(&self) -> Run<'_> {
        Run::new(
            &self.store,
            &self.id,
            self.dir.clone(),
            Instant::now() + Duration::from_secs(90),
            1 << 20,
        )
    }

    fn retire(&self, run: &mut Run<'_>) -> Value {
        self.try_retire(run).unwrap()
    }

    fn try_retire(&self, run: &mut Run<'_>) -> Result<Value, TaskError> {
        let subject = Subject {
            source: &self.source,
            lanes_root: &self.lanes,
            commit: &"a".repeat(40),
            format: "sha1",
            patch: "unused",
            verified_tree: "unused",
            dependencies: "unused",
        };
        retire(
            run,
            &subject,
            &self.lane,
            &format!("kagiroi-task:{}", self.id),
            &self.dir,
            &self.record,
        )
    }

    fn started(&self, step: &str) -> bool {
        self.store
            .load(&self.id)
            .unwrap()
            .events
            .iter()
            .any(|event| {
                matches!(
                    &event.payload, TaskEventV1::StepStarted { step: name } if name == step
                )
            })
    }

    fn calls(&self, op: &str) -> usize {
        fs::read(self.dir.join(format!("{op}-invoked"))).map_or(0, |bytes| bytes.len())
    }
}

/// #195: `RunnerConfig::lane_cargo_bin` is checked before the lane command
/// exists as a process. The probe runs `cargo` from its PATH; with the fake
/// directory on PATH it runs the fake (the control), and with the fake
/// directory, or a value that is not one absolute directory, as the setting
/// the step is refused before anything starts: no fake run, no supervisor
/// receipt, no step in the Task's log.
#[test]
fn a_cargo_bin_other_than_the_accounts_is_refused_before_anything_in_it_runs() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let root = fixture.lanes.parent().unwrap().to_path_buf();
    let bin = root.join("fake-cargo-bin");
    let ran = root.join("fake-cargo-ran");
    fs::create_dir(&bin).unwrap();
    fs::write(
        bin.join("cargo"),
        format!("#!/bin/sh\necho ran >> '{}'\n", ran.display()),
    )
    .unwrap();
    fs::set_permissions(bin.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
    let probe = |path: String| c::LaneCommand {
        argv: vec!["/bin/sh".into(), "-c".into(), "cargo --version".into()],
        cwd: root.clone(),
        env: vec![
            ("HOME".into(), root.to_str().unwrap().into()),
            ("PATH".into(), path),
        ],
    };
    let mut run = fixture.run();
    let control = lane_step(
        &mut run,
        "probe-control",
        probe(format!("{}:/usr/bin:/bin", bin.display())),
        &[],
    )
    .unwrap();
    assert_eq!(control.exit_code, Some(0));
    assert!(ran.exists(), "the control must run the fake");
    fs::remove_file(&ran).unwrap();
    for (setting, reason) in [
        (
            bin.clone(),
            "lane_cargo_bin_not_the_account_proxy_directory",
        ),
        (
            PathBuf::from(format!("{}:/usr/bin", bin.display())),
            "lane_cargo_bin_not_a_single_directory",
        ),
        (
            PathBuf::from("fake-cargo-bin"),
            "lane_cargo_bin_not_absolute",
        ),
        (
            PathBuf::from(format!("{}\n", bin.display())),
            "lane_cargo_bin_control_character",
        ),
    ] {
        run.lane_cargo_bin = Some(setting.clone());
        let refused = lane_step(
            &mut run,
            "probe-refused",
            probe("/usr/bin:/bin".into()),
            &[],
        );
        assert!(
            matches!(&refused, Err(error) if *error == TaskError::Rejected(reason.into())),
            "{setting:?}: {:?}",
            refused.as_ref().err()
        );
        assert!(!ran.exists(), "{setting:?} ran the fake");
        assert!(!fixture.dir.join("probe-refused.supervisor.json").exists());
        assert!(!fixture.started("probe-refused"));
    }
}

fn command_receipt(reaped: bool) -> Value {
    json!({"child_reaped": reaped, "child_started": true, "outcome": "exited",
        "execution_domain": "host-trusted-git-diagnostic", "argv": ["git", "status"],
        "supervisor": null})
}

/// The summary of a lane retirement reads the Task record back. A display
/// reader that keeps the record lock past the run's wait must not turn the
/// verified Task into a failed one, and a lane the apply already removed must
/// not be reported as kept (#175 review).
#[test]
fn a_display_read_during_the_retirement_summary_does_not_fail_the_task() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let mut run = fixture.run();
    let held_for = super::super::OWN_RECORD_WAIT + Duration::from_millis(500);
    READER_AT_RECORD.with(|reader| reader.set(Some(held_for)));
    let started = Instant::now();
    let result = fixture
        .try_retire(&mut run)
        .expect("a busy record at the summary is not a Task failure");
    assert!(READER_AT_RECORD.with(|reader| reader.take()).is_none());
    assert!(
        started.elapsed() >= held_for,
        "the reader held the record past the wait"
    );
    assert_eq!(result["record_read"], "task_record_busy", "{result:#}");
    assert!(!fixture.lane.exists());
    // The saved result that makes a lane `retired` was not read back: a lane
    // that is gone after a successful apply is `unconfirmed`.
    assert_eq!(result["status"], "unconfirmed", "{result:#}");
    assert_eq!(
        result["reason"],
        "retirement_result_not_read:task_record_busy"
    );
    assert_eq!(result["lane_state"], "absent", "{result:#}");
    // The step was recorded with a receipt the retirement guard accepts, and
    // the run goes on: closeout, then its review.
    let recorded = fixture.store.load(&fixture.id).unwrap();
    assert!(recorded.active_step.is_none());
    assert!(crate::closeout::retirement_hold(&recorded).is_none());
    let task = await_approval(&fixture, &mut run, &result);
    assert_eq!(task.state, TaskState::AwaitingApproval);
}

fn exited(code: i32) -> CommandReceipt {
    CommandReceipt {
        argv: Vec::new(),
        exit_code: Some(code),
        outcome: "exited".into(),
        elapsed_ms: 0,
        child_reaped: true,
        child_started: true,
        stdout: Vec::new(),
        stderr: Vec::new(),
        output_bytes_observed: 0,
        output_failure: None,
        execution_domain: "test".into(),
        acceptance_eligible: false,
        release_proof: false,
        guest_actual: false,
        supervisor_wait: None,
        supervisor: None,
    }
}

/// `retired` needs the whole chain. Every gap is `kept` or `unconfirmed`.
#[test]
fn retirement_outcome_is_retired_only_with_plan_apply_result_and_an_absent_lane() {
    use LaneState::{Absent, Present, Unknown};
    use SavedResult::NotRead;
    fn read(applied_one: bool, journal: &[u8]) -> SavedResult<'_> {
        SavedResult::Read {
            applied_one,
            journal,
        }
    }
    let (ok, failed) = (exited(0), exited(3));
    let refused = br#"{"phase":"kept","reason":"process_cwd_inside_workspace"}"#;
    for (kept, applied, saved, lane, status, reason) in [
        // The one way to `retired`.
        (None, Some(&ok), read(true, b""), Absent, "retired", None),
        // A plan that keeps the lane, and an apply that did not run or did not
        // exit 0, is `kept` whatever else is observed.
        (
            Some("fixture_keeps_lane"),
            None,
            read(true, b""),
            Absent,
            "kept",
            Some("fixture_keeps_lane"),
        ),
        (None, None, NotRead, Absent, "kept", Some("apply_not_run")),
        (
            None,
            Some(&failed),
            read(true, b""),
            Absent,
            "kept",
            Some("apply_refused:"),
        ),
        // A failed lookup is never absence.
        (
            None,
            Some(&ok),
            read(true, b""),
            Unknown,
            "unconfirmed",
            Some("lane_state_unknown:PermissionDenied"),
        ),
        // The record was busy: a present lane is kept, an absent one is not
        // yet retired.
        (
            None,
            Some(&ok),
            NotRead,
            Present,
            "kept",
            Some("lane_present_after_apply"),
        ),
        (
            None,
            Some(&ok),
            NotRead,
            Absent,
            "unconfirmed",
            Some("retirement_result_not_read:task_record_busy"),
        ),
        // The result was read.
        (
            None,
            Some(&ok),
            read(true, b""),
            Present,
            "kept",
            Some("lane_present_after_apply"),
        ),
        (
            None,
            Some(&ok),
            read(false, refused),
            Present,
            "kept",
            Some("process_cwd_inside_workspace"),
        ),
        (
            None,
            Some(&ok),
            read(false, b""),
            Absent,
            "unconfirmed",
            Some("retirement_result_not_applied_but_lane_absent"),
        ),
    ] {
        let error = (lane == Unknown).then_some("PermissionDenied");
        let (outcome, why) =
            retirement_outcome(kept.map(str::to_owned), applied, saved, lane, error);
        assert_eq!(outcome, status, "{reason:?}");
        assert!(
            match (&why, reason) {
                (Some(why), Some(reason)) => why.starts_with(reason),
                (why, reason) => why.is_none() && reason.is_none(),
            },
            "{why:?}, expected {reason:?}"
        );
    }
}

/// The lookup itself: only "no such entry" is absence.
#[test]
fn lane_state_treats_a_dangling_link_as_present_and_a_failed_lookup_as_unknown() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lanes");
    fs::create_dir(&root).unwrap();
    let lane = root.join("t-lane");
    assert_eq!(lane_state(&lane), (LaneState::Absent, None));
    fs::create_dir(&lane).unwrap();
    assert_eq!(lane_state(&lane), (LaneState::Present, None));
    fs::remove_dir(&lane).unwrap();
    std::os::unix::fs::symlink(root.join("nowhere"), &lane).unwrap();
    assert!(
        !lane.exists(),
        "Path::exists follows the link and says false"
    );
    assert_eq!(lane_state(&lane), (LaneState::Present, None));
    // A parent that is a file: the lookup fails with something other than NotFound.
    let file = root.join("file");
    fs::write(&file, b"x").unwrap();
    let (state, error) = lane_state(&file.join("t-lane"));
    assert_eq!(state, LaneState::Unknown, "{error:?}");
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIP unsearchable parent: root bypasses the permission check");
        return;
    }
    fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
    let observed = (lane_state(&lane), lane.exists());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        observed,
        ((LaneState::Unknown, Some("PermissionDenied".into())), false),
        "Path::exists says false here too; that is not absence"
    );
}

#[test]
fn normal_retirement_saves_evidence_then_reclaims_scratch_before_review() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let mut run = fixture.run();
    let result = fixture.retire(&mut run);
    assert_eq!(result["status"], "retired", "{result:#}");
    assert!(!fixture.lane.exists());
    assert!(fixture.dir.join("workspace").exists());
    assert!(fixture.dir.join(c::RETIRE_PLAN_DIR).exists());
    let before_review = fixture.store.load(&fixture.id).unwrap();
    assert_eq!(before_review.state, TaskState::Executing);
    let artifacts = super::super::artifacts_for_snapshot(&fixture.store, &before_review).unwrap();
    for name in [
        "development-cycle.json",
        "gate-timing-report.json",
        "gate-test.verdict.json",
        "lane-retire-plan.json",
        "lane-retire-result.json",
        "lane-retire-journal.jsonl",
    ] {
        assert!(artifacts.iter().any(|item| item.name == name), "{name}");
    }
    assert!(crate::closeout::retirement_hold(&before_review).is_none());
    super::super::append(
        &fixture.store,
        &fixture.id,
        TaskEventV1::VerificationCompleted { passed: true },
    )
    .unwrap();
    run.close_out(&[]).unwrap();
    assert_eq!(run.storage.closeout["status"], "reclaimed");
    assert!(crate::closeout::present(&fixture.dir).is_empty());
    let task = super::super::append(&fixture.store, &fixture.id, TaskEventV1::ApprovalRequested {
        review: json!({"storage": {"closeout": run.storage.closeout}, "verification": fixture.record}),
    }).unwrap();
    assert_eq!(task.state, TaskState::AwaitingApproval);
    assert!(
        !task
            .events
            .iter()
            .any(|event| matches!(event.payload, TaskEventV1::TaskCompleted { .. }))
    );
}

#[test]
fn prior_unknown_survives_success_and_release_and_stops_plan_before_launch() {
    let fixture = Fixture::new();
    let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let mut run = fixture.run();
    // The Run already exists: eligibility must reload, not reuse an admission
    // snapshot. The V1 reducer legitimately clears active_step for each receipt.
    fixture.record_step("old-attempt", command_receipt(false));
    fixture.record_step("later-success", command_receipt(true));
    fixture.record_step("lane-release", command_receipt(true));
    let result = fixture.retire(&mut run);
    assert_eq!(result["status"], "kept");
    assert!(
        result["reason"]
            .as_str()
            .unwrap()
            .contains("step=old-attempt"),
        "{result}"
    );
    assert!(!fixture.started("lane-retire-plan"));
    assert!(!fixture.dir.join("plan-invoked").exists());
    assert!(fixture.lane.join("payload").is_file());
}

#[test]
fn missing_unregistered_or_conflicting_cycle_references_hold_the_lane() {
    for mode in [
        "missing",
        "unregistered",
        "conflict",
        "duplicate",
        "missing-gates",
    ] {
        let mut fixture = Fixture::new();
        let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
        match mode {
            "missing" => fixture.record["cycle"]["artifact"] = Value::Null,
            "unregistered" => {
                fixture.record["cycle"]["artifact"] =
                    json!(save(&fixture.dir, "unregistered.json", b"{}").unwrap());
            }
            "conflict" => fixture.record["cycle"]["artifact"]["bytes"] = json!(123),
            "duplicate" => {
                fixture.record["gates"][0]["verdict"] = fixture.record["cycle"]["artifact"].clone()
            }
            "missing-gates" => fixture.record["gates"] = json!([]),
            _ => unreachable!(),
        }
        let result = fixture.retire(&mut fixture.run());
        assert_eq!(result["status"], "kept", "{mode}: {result}");
        assert!(!fixture.started("lane-retire-plan"));
        assert!(fixture.lane.exists());
    }
}

#[test]
fn plan_evidence_must_match_saved_digest_and_complete_reference_set() {
    for mode in ["forged-digest", "missing-reference"] {
        let fixture = Fixture::new();
        let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
        fs::write(fixture.source.join("fault"), mode).unwrap();
        let result = fixture.retire(&mut fixture.run());
        assert_eq!(result["status"], "kept", "{mode}: {result}");
        assert_eq!(result["reason"], "plan_evidence_mismatch");
        assert!(fixture.started("lane-retire-plan"));
        assert!(!fixture.started("lane-retire"));
        assert!(!fixture.dir.join("apply-invoked").exists());
        assert!(fixture.lane.exists());
        // The files themselves never changed; checking current bytes alone
        // cannot detect a plan built while an evidence file was substituted.
        super::super::artifacts_for_snapshot(
            &fixture.store,
            &fixture.store.load(&fixture.id).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn replacement_after_plan_holds_apply_and_a_rebuilt_plan() {
    let fixture = Fixture::new();
    let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
    fs::write(fixture.source.join("fault"), "replace-after-plan").unwrap();
    let mut run = fixture.run();
    let result = fixture.retire(&mut run);
    assert_eq!(result["status"], "kept", "{result}");
    assert!(
        result["reason"]
            .as_str()
            .unwrap()
            .contains("artifact_digest_mismatch")
    );
    assert!(fixture.started("lane-retire-plan"));
    assert!(!fixture.started("lane-retire"));
    assert!(fixture.dir.join("lane-retire-plan.json").is_file());
    assert!(fixture.dir.join(c::RETIRE_PLAN_DIR).exists());
    // Even after a fresh planner could hash the replacement, the original
    // persisted Task reference is still the authority on the next attempt.
    fs::remove_dir_all(fixture.dir.join(c::RETIRE_PLAN_DIR)).unwrap();
    fs::remove_file(fixture.dir.join("plan-invoked")).unwrap();
    let result = fixture.retire(&mut run);
    assert_eq!(result["status"], "kept", "{result}");
    assert!(!fixture.dir.join("plan-invoked").exists());
    assert!(!fixture.dir.join("apply-invoked").exists());
    assert!(fixture.lane.exists());
}

fn completed_receipt(fixture: &Fixture, step: &str) -> Value {
    fixture
        .store
        .load(&fixture.id)
        .unwrap()
        .events
        .into_iter()
        .find_map(|event| match event.payload {
            TaskEventV1::ToolCompleted {
                step: name,
                receipt,
            } if name == step => Some(receipt),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing completion: {step}"))
}

fn closeout_config(
    fixture: &Fixture,
    retention: crate::closeout::FailureRetention,
) -> super::super::RunnerConfig {
    super::super::RunnerConfig {
        task_lanes_root: Some(fixture.lanes.clone()),
        failed_retention: retention,
        ..Default::default()
    }
}

fn finish_failure(fixture: &Fixture, error: TaskError, retain: bool) -> crate::TaskSnapshotV1 {
    let retention = if retain {
        crate::closeout::FailureRetention {
            max_tasks: 1,
            max_bytes: 1 << 30,
            max_age_secs: 60,
        }
    } else {
        crate::closeout::FailureRetention::NONE
    };
    super::super::finish_failed_run(
        &fixture.store,
        &fixture.id,
        &closeout_config(fixture, retention),
        error,
    )
    .unwrap()
}

fn reopen_and_expire(fixture: &Fixture) -> FileTaskStore {
    let reopened = FileTaskStore::open(fixture.store.root()).unwrap();
    if crate::closeout::read_sidecar(&fixture.dir)
        .is_some_and(|record| record["status"] == "retained_for_diagnosis")
    {
        // Expire the real retention sidecar without a slow wall-clock sleep.
        let mut record = crate::closeout::read_sidecar(&fixture.dir).unwrap();
        record["retained_until_unix_ms"] = json!(0);
        crate::closeout::write_sidecar(&fixture.dir, &record).unwrap();
    }
    super::super::recover_interrupted(&reopened).unwrap();
    super::super::reclaim_leftovers(
        &reopened,
        &closeout_config(fixture, crate::closeout::FailureRetention::default()),
    )
    .unwrap();
    reopened
}

/// An apply stopped part way (cancelled, or at the Task's own deadline with
/// no result) has its child confirmed ended and its evidence saved. A later
/// pass retires the remainder from a fresh plan, or holds it when that plan
/// names other evidence; no attempt is replayed and no saved artifact changes.
#[test]
fn interrupted_apply_rechecks_registered_lanes_preserving_evidence_and_guards() {
    for cancel in [true, false] {
        // The timed-out one is retained for diagnosis first, and the fresh
        // plan of its pass is forged.
        let (mode, forged) = if cancel {
            ("interrupt-partial", false)
        } else {
            ("interrupt-no-result", true)
        };
        let fixture = Fixture::new();
        fixture.register_lane_candidate();
        fs::write(fixture.source.join("fault"), mode).unwrap();
        let lock = crate::domain::run_lock(&fixture.dir).unwrap();
        let mut run = fixture.run();
        APPLY_TIMEOUT.with(|flag| flag.set(!cancel));
        let error = std::thread::scope(|scope| {
            if cancel {
                scope.spawn(|| {
                    let deadline = Instant::now() + Duration::from_secs(30);
                    while !fixture.dir.join("apply-partial").exists() {
                        assert!(Instant::now() < deadline, "no partial deletion");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    fixture.store.cancel(&fixture.id).unwrap();
                });
            }
            fixture.try_retire(&mut run).unwrap_err()
        });
        assert!(fixture.lane.exists());
        assert!(
            !fixture.lane.join("payload").exists(),
            "apply must actually delete before stopping"
        );
        assert!(!fixture.started("lane-retire-record"), "{error}");
        let receipt = completed_receipt(&fixture, "lane-retire");
        assert_eq!(receipt["child_reaped"], true, "{receipt}");
        let outcome = if cancel { "cancelled" } else { "timed_out" };
        assert_eq!(receipt["outcome"], outcome, "{receipt}");
        let saved = saved_evidence(&fixture);
        for (name, expected) in [
            ("lane-retire-plan.json", true),
            ("lane-retire-journal.jsonl", true),
            ("lane-retire-result.json", cancel),
        ] {
            let found = saved.iter().any(|(saved, _)| saved == name);
            assert_eq!(found, expected, "{name}");
        }
        assert_eq!((fixture.calls("plan"), fixture.calls("apply")), (1, 1));
        let recheck = if forged { "forged-digest" } else { "none" };
        fs::write(fixture.source.join("fault"), recheck).unwrap();
        let task = finish_failure(&fixture, error, !cancel);
        let (state, calls) = if cancel {
            (TaskState::Cancelled, (2, 2))
        } else {
            (TaskState::Failed, (1, 1))
        };
        assert_eq!(task.state, state);
        assert_eq!((fixture.calls("plan"), fixture.calls("apply")), calls);
        drop(lock);
        let reopened = reopen_and_expire(&fixture);
        // The original child is confirmed reaped: a fresh plan, never the old
        // one, may retire the remainder if its evidence passes the guard.
        let calls = (2, if forged { 1 } else { 2 });
        assert_eq!((fixture.calls("plan"), fixture.calls("apply")), calls);
        assert_eq!(fixture.lane.exists(), forged);
        let held = super::maintenance_hold(&fixture.dir, &task).is_some();
        assert_eq!(held, forged);
        if forged {
            let closed = crate::closeout::read_sidecar(&fixture.dir).unwrap();
            assert_eq!(closed["status"], "held", "{closed}");
        } else {
            let done = super::super::lane_sweep_record(&fixture.dir).unwrap();
            assert_eq!(done["status"], "retired", "{done}");
            let old = fs::read(fixture.dir.join("lane-retire-plan.json")).unwrap();
            assert_ne!(done["plan_sha256"], json!(crate::sha256(&old)));
        }
        // A further sweep replays neither the completed attempt nor the
        // rejected one.
        super::super::reclaim_leftovers(
            &reopened,
            &closeout_config(&fixture, crate::closeout::FailureRetention::NONE),
        )
        .unwrap();
        assert_eq!((fixture.calls("plan"), fixture.calls("apply")), calls);
        assert_eq!(reopened.load(&fixture.id).unwrap(), task);
        for (name, bytes) in saved {
            assert_eq!(
                super::super::read_artifact(&reopened, &fixture.id, &name).unwrap(),
                bytes,
                "saved evidence changed: {name}"
            );
        }
    }
}

#[test]
fn mandatory_retirement_artifact_read_or_save_failure_holds_originals_across_restart() {
    for (fault, journal) in [
        ("journal-missing", "journal.original"),
        ("result-save", "journal.jsonl"),
    ] {
        let fixture = Fixture::new();
        fixture.register_lane_candidate();
        fs::write(fixture.source.join("fault"), fault).unwrap();
        if fault == "result-save" {
            fs::create_dir(fixture.dir.join("lane-retire-result.json")).unwrap();
        }
        let lock = crate::domain::run_lock(&fixture.dir).unwrap();
        let error = fixture.try_retire(&mut fixture.run()).unwrap_err();
        assert!(
            error.to_string().contains("retirement_artifact_"),
            "{fault}: {error}"
        );
        assert!(
            !fixture.lane.exists(),
            "the failing capture follows real deletion"
        );
        let task = finish_failure(&fixture, error, false);
        assert_eq!(task.state, TaskState::Quarantined);
        let apply = fixture.dir.join(c::RETIRE_APPLY_DIR);
        let originals = [
            apply.join(journal),
            apply.join("result.json"),
            fixture.dir.join("lane-retire.supervisor.json"),
        ];
        let before = originals.clone().map(|path| fs::read(path).unwrap());
        let raw: Value = serde_json::from_slice(&before[2]).unwrap();
        assert_eq!(raw["child_reaped"], true, "{raw}");
        drop(lock);
        // The sweep must not start maintenance or erase originals that the
        // normal step could not register.
        let reopened = reopen_and_expire(&fixture);
        let task = reopened.load(&fixture.id).unwrap();
        assert_eq!(task.active_step.as_deref(), Some("lane-retire"));
        assert!(crate::closeout::retirement_hold(&task).is_some());
        let closed = crate::closeout::read_sidecar(&fixture.dir).unwrap();
        assert_eq!(closed["status"], "held", "{closed}");
        assert!(!fixture.dir.join("lane-sweep-attempt.json").exists());
        assert_eq!(originals.map(|path| fs::read(path).unwrap()), before);
        super::super::read_artifact(&reopened, &fixture.id, "lane-retire-plan.json").unwrap();
    }
}

#[test]
fn plan_save_failure_cannot_start_apply_and_preserves_raw_plan() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    fs::create_dir(fixture.dir.join("lane-retire-plan.json")).unwrap();
    let lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let error = fixture.try_retire(&mut fixture.run()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("retirement_artifact_save_failed:plan.json"),
        "{error}"
    );
    assert!(!fixture.started("lane-retire"));
    let task = finish_failure(&fixture, error, false);
    assert_eq!(task.state, TaskState::Quarantined);
    assert_eq!(task.active_step.as_deref(), Some("lane-retire-plan"));
    let raw = fs::read(fixture.dir.join(c::RETIRE_PLAN_DIR).join("plan.json")).unwrap();
    drop(lock);
    reopen_and_expire(&fixture);
    assert_eq!(
        fs::read(fixture.dir.join(c::RETIRE_PLAN_DIR).join("plan.json")).unwrap(),
        raw
    );
    assert!(fixture.lane.exists());
}

/// The lane's directory identity, as a pending retirement records it.
fn lane_identity(lane: &Path) -> Value {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(lane).unwrap();
    json!({"dev": meta.dev(), "ino": meta.ino()})
}

/// Every saved artifact of the Task and its bytes.
fn saved_evidence(fixture: &Fixture) -> Vec<(String, Vec<u8>)> {
    let task = fixture.store.load(&fixture.id).unwrap();
    super::super::artifacts_for_snapshot(&fixture.store, &task)
        .unwrap()
        .into_iter()
        .map(|item| {
            let bytes = fs::read(fixture.dir.join(&item.name)).unwrap();
            (item.name, bytes)
        })
        .collect()
}

/// The run's review after a passed verification: the Task awaits approval.
fn await_approval(fixture: &Fixture, run: &mut Run<'_>, retire: &Value) -> crate::TaskSnapshotV1 {
    super::super::append(
        &fixture.store,
        &fixture.id,
        TaskEventV1::VerificationCompleted { passed: true },
    )
    .unwrap();
    run.close_out(&[]).unwrap();
    let mut verification = fixture.record.clone();
    verification["lane"]["retire"] = retire.clone();
    super::super::append(
        &fixture.store,
        &fixture.id,
        TaskEventV1::ApprovalRequested {
            review: json!({"storage": {"closeout": run.storage.closeout}, "verification": verification}),
        },
    )
    .unwrap()
}

/// Retires the fixture's lane under a maintenance budget of 7 s, of which
/// the apply gets about 1 s (the record reserve is 5 s), with the stand-in
/// lifecycle in `mode`.
fn retire_at_maintenance_deadline(
    fixture: &Fixture,
    run: &mut Run<'_>,
    mode: &str,
) -> Result<Value, TaskError> {
    fs::write(fixture.source.join("fault"), mode).unwrap();
    MAINTENANCE_SECONDS.with(|seconds| seconds.set(Some(7)));
    fixture.try_retire(run)
}

/// #195 (a) and (b): a verified Task whose lane retirement stopped at the
/// maintenance budget's own deadline, after its child's end was confirmed
/// and its journal saved, is not failed: the retirement is `pending` (with
/// the lane's identity and timing), the Task goes on to await approval, and
/// a later maintenance pass, after a restart, reclaims the rest from a fresh
/// plan while every saved artifact (review, cycle evidence, plan, journal,
/// result) stays as it was. Whether the supervisor stopped the apply (without
/// a result) or the apply stopped itself and exited 0.
#[test]
fn a_retirement_stopped_at_its_deadline_leaves_the_verified_task_with_cleanup_pending() {
    for (mode, supervisor_stop) in [("interrupt-no-result", true), ("deadline-partial", false)] {
        let fixture = Fixture::new();
        fixture.register_lane_candidate();
        let identity = lane_identity(&fixture.lane);
        let lock = crate::domain::run_lock(&fixture.dir).unwrap();
        let mut run = fixture.run();
        let retire = retire_at_maintenance_deadline(&fixture, &mut run, mode).unwrap();
        assert_eq!(retire["status"], "pending", "{mode}: {retire}");
        assert_eq!(
            retire["reason"],
            if supervisor_stop {
                "maintenance_deadline_reached:apply_stopped_by_supervisor"
            } else {
                "maintenance_deadline_reached"
            }
        );
        assert_eq!(retire["lane_identity"], identity);
        assert_eq!(retire["reclaim"], "maintenance_pass_fresh_plan");
        assert_eq!(retire["partial_effect_possible"], true);
        assert!(
            retire["timing"]["apply"]["step_started_ns"].is_u64(),
            "{retire}"
        );
        assert!(
            retire["timing"]["apply"]["exit_confirmed_ns"].is_u64(),
            "{retire}"
        );
        let applied = completed_receipt(&fixture, "lane-retire");
        assert_eq!(
            applied["outcome"],
            if supervisor_stop {
                "timed_out"
            } else {
                "exited"
            }
        );
        assert_eq!(applied["child_reaped"], true);
        assert_eq!(
            completed_receipt(&fixture, "lane-retire-record")["outcome"],
            "pending"
        );
        assert!(fixture.lane.exists());
        assert!(!fixture.lane.join("payload").exists());
        let task = await_approval(&fixture, &mut run, &retire);
        assert_eq!(task.state, TaskState::AwaitingApproval, "{mode}");
        assert!(crate::closeout::retirement_hold(&task).is_none(), "{mode}");
        let before = saved_evidence(&fixture);
        assert!(
            before
                .iter()
                .any(|(name, _)| name == "lane-retire-journal.jsonl")
        );
        assert!(
            before
                .iter()
                .any(|(name, _)| name == "lane-retire-plan.json")
        );
        drop(lock);
        // A restart, then the maintenance pass.
        fs::write(fixture.source.join("fault"), "none").unwrap();
        let reopened = reopen_and_expire(&fixture);
        assert!(!fixture.lane.exists(), "{mode}: the pass reclaims the rest");
        let swept = super::super::lane_sweep_record(&fixture.dir).unwrap();
        assert_eq!(swept["status"], "retired", "{mode}: {swept}");
        assert_eq!((fixture.calls("plan"), fixture.calls("apply")), (2, 2));
        let task = reopened.load(&fixture.id).unwrap();
        assert_eq!(task.state, TaskState::AwaitingApproval);
        for (name, bytes) in before {
            assert_eq!(
                super::super::read_artifact(&reopened, &fixture.id, &name).unwrap(),
                bytes,
                "{mode}: saved evidence changed: {name}"
            );
        }
    }
}

/// #195 (c): only the maintenance budget's own stop is left for later. A
/// stop at the Task's own deadline, a cancellation, any other failure and an
/// end that is not confirmed fail the step as before (the existing hold or
/// failure applies).
#[test]
fn only_the_maintenance_deadline_stop_of_a_confirmed_apply_is_left_pending() {
    let now = Instant::now();
    let (maintenance, task) = (now - Duration::from_secs(1), now + Duration::from_secs(60));
    let raw = json!({"schema": crate::cargo_domain::TREE_SUPERVISOR_SCHEMA, "argv": ["python3"],
        "pid": 7, "outcome": "timed_out", "exit_code": null, "signal": 15, "child_reaped": true,
        "observation_complete": true, "acceptance_eligible": false, "release_proof": false,
        "hard_memory_limit_claim": false});
    let receipt = |reaped: bool, supervisor: Option<Value>, outcome: &str| CommandReceipt {
        argv: vec!["python3".into()],
        exit_code: None,
        outcome: outcome.into(),
        elapsed_ms: 1,
        child_reaped: reaped,
        child_started: true,
        stdout: Vec::new(),
        stderr: Vec::new(),
        output_bytes_observed: 0,
        output_failure: None,
        execution_domain: TREE_DOMAIN.into(),
        acceptance_eligible: false,
        release_proof: false,
        guest_actual: false,
        supervisor_wait: None,
        supervisor,
    };
    let timed_out = rejected("timed_out");
    let confirmed = receipt(true, Some(raw.clone()), "timed_out");
    let decide = |error: &TaskError, task_deadline, cancelled, saved: Option<&CommandReceipt>| {
        stopped_at_maintenance_deadline(error, maintenance, task_deadline, now, cancelled, saved)
    };
    let confirmed_ok = crate::domain::supervisor_termination_confirmed(
        &raw,
        crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
        &json!(["python3"]),
    );
    assert_eq!(
        decide(&timed_out, task, false, Some(&confirmed)),
        confirmed_ok
    );
    assert!(!decide(
        &timed_out,
        task,
        false,
        Some(&receipt(false, Some(raw.clone()), "timed_out"))
    ));
    assert!(!decide(
        &timed_out,
        task,
        false,
        Some(&receipt(true, None, "timed_out"))
    ));
    let mut unconfirmed = raw.clone();
    unconfirmed["child_reaped"] = json!(false);
    assert!(!decide(
        &timed_out,
        task,
        false,
        Some(&receipt(true, Some(unconfirmed), "timed_out"))
    ));
    assert!(!decide(&timed_out, task, false, None));
    assert!(!decide(&timed_out, task, true, Some(&confirmed)));
    assert!(!decide(&timed_out, maintenance, false, Some(&confirmed)));
    assert!(!decide(
        &rejected("supervisor_cleanup_unknown"),
        task,
        false,
        Some(&confirmed)
    ));
    assert!(!decide(
        &rejected("task_cancel_requested"),
        task,
        false,
        Some(&confirmed)
    ));
}

/// #195 (d): a maintenance pass reclaims a pending lane only while its path
/// is still the directory the verification recorded; another directory there
/// is held and nothing in it is removed.
#[test]
fn a_pending_lane_is_reclaimed_only_while_it_is_the_same_directory() {
    // The path holds another directory by the time of the pass.
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    let lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let mut run = fixture.run();
    let retire = retire_at_maintenance_deadline(&fixture, &mut run, "deadline-partial").unwrap();
    assert_eq!(retire["status"], "pending");
    await_approval(&fixture, &mut run, &retire);
    drop(lock);
    fs::rename(&fixture.lane, fixture.lane.with_extension("moved")).unwrap();
    fs::create_dir(&fixture.lane).unwrap();
    fs::write(fixture.lane.join("sentinel"), "another directory").unwrap();
    fs::write(fixture.source.join("fault"), "none").unwrap();
    let calls = (fixture.calls("plan"), fixture.calls("apply"));
    let reopened = reopen_and_expire(&fixture);
    assert_eq!(
        fs::read_to_string(fixture.lane.join("sentinel")).unwrap(),
        "another directory"
    );
    assert_eq!((fixture.calls("plan"), fixture.calls("apply")), calls);
    let closed = crate::closeout::read_sidecar(&fixture.dir).unwrap();
    assert_eq!(closed["status"], "held", "{closed}");
    assert!(
        closed
            .to_string()
            .contains("maintenance_pending_lane_identity_changed"),
        "{closed}"
    );
    assert_eq!(
        reopened.load(&fixture.id).unwrap().state,
        TaskState::AwaitingApproval
    );
}

/// #160 E11a review 6: the verification's own retirement is `retired` only
/// as a sweep decides it: the lane's identity skeleton went too
/// (`tail_done`, `lane_remaining: false`); an apply that says it applied
/// the plan and left the lane gone without that is not confirmed.
#[test]
fn a_run_retirement_without_its_tail_is_not_confirmed() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
    let mut run = fixture.run();
    fs::write(fixture.source.join("fault"), "retired-without-tail").unwrap();
    let retire = fixture.try_retire(&mut run).unwrap();
    assert_eq!(retire["status"], "unconfirmed", "{retire}");
    assert!(!fixture.lane.exists());
}

/// #239 P4 (review R259-2): the F3 state (the seed producer's child ended,
/// its original receipt is in the gate lane root inside the Task lane, and
/// its failure cannot be written to the broker's marker) carried through
/// failure closeout. With no failure retention the Task lane, the original
/// receipt, the lane's retention pin and the store's claim files all stay
/// (`gate_seed_claim_pinned`) and the lifecycle helper is never started.
/// Once the marker can be written, the next maintenance pass closes the
/// claim from that receipt, releases the pin and only then goes on to the
/// lane's retirement; the store beside the lanes keeps its own files.
#[test]
fn an_unresolved_seed_claim_holds_the_lane_and_its_receipt_through_closeout() {
    use crate::gate_seed::tests as seed;
    use crate::sealed_store::{Intent, LaneBinding, STORE_DIR, SealedStore, owner_value};
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    fs::create_dir(fixture.lane.join(".git")).unwrap();
    let config = crate::gate_seed::GateSeedConfig {
        retain_bytes_cap: 1 << 30,
        reserve_bytes: 64 << 20,
        min_free_bytes: 0,
        gate_command: "cargo test --package probe".into(),
    };
    let mut opted = crate::gate_seed::opt_in_lane(&fixture.lanes, &fixture.lane, &config).unwrap();
    opted["child_started"] = json!(false);
    opted["child_reaped"] = json!(true);
    fixture.record_step("gate-seed-opt-in", opted.clone());
    let pin = fixture.lane.join(crate::gate_seed::LANE_PIN);
    assert!(pin.is_file());
    let store = SealedStore::open(
        &fixture.lanes.join(STORE_DIR),
        opted["opt_in"]["policy_sha256"].as_str().unwrap(),
    )
    .unwrap();
    let lane = fs::canonicalize(&fixture.lane).unwrap();
    let meta = fs::symlink_metadata(&lane).unwrap();
    let gate_root = lane.join("out/isolated-candidate/1-1");
    fs::create_dir_all(&gate_root).unwrap();
    let receipt = gate_root.join("seed-1.supervisor.json");
    let argv = seed::supervised_true(&gate_root, &receipt);
    let owner = seed::ended_owner(&lane);
    let k = seed::key("closeout-held");
    let claim = seed::admitted(&store, &k, &owner);
    {
        let locked = store.lock().unwrap();
        store
            .write_intent(
                &locked,
                &Intent {
                    schema: crate::sealed_store::INTENT_SCHEMA.into(),
                    claim: claim.clone(),
                    owner: owner_value(&owner),
                    lane: LaneBinding {
                        task_id: fixture.id.clone(),
                        lane_path: lane.clone(),
                        lane_identity: crate::sealed_store::dir_identity(&meta).unwrap(),
                        lease_generation: 1,
                        lease_sha256: "f".repeat(64),
                    },
                    reserve_bytes: store.policy.reserve_bytes,
                    receipt: receipt.clone(),
                    expected_argv: argv,
                    host_admission_nonce: None,
                },
            )
            .unwrap();
    }
    let marker = || {
        let locked = store.lock().unwrap();
        store.marker(&locked, &k.key).unwrap().unwrap().2
    };
    seed::marker_writes(&store.root, false);
    finish_failure(&fixture, rejected("seed_claim_held"), false);
    let record = crate::closeout::read_sidecar(&fixture.dir).unwrap();
    assert_eq!(record["status"], "held", "{record}");
    assert_eq!(
        record["reason"],
        crate::gate_seed::RETENTION_REASON,
        "{record}"
    );
    assert!(fixture.lane.exists() && receipt.is_file() && pin.exists());
    assert_eq!(fixture.calls("plan"), 0);
    assert_eq!(marker(), "building");
    assert_eq!(
        crate::sealed_store::snapshot(&store.root)["intents"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A pass while the marker still cannot be written holds the same way.
    let reopened = reopen_and_expire(&fixture);
    assert!(fixture.lane.exists() && receipt.is_file() && pin.exists());
    assert_eq!(fixture.calls("plan"), 0);
    drop(reopened);
    // The marker can be written again: the next pass closes the claim from
    // the original receipt, releases the pin and goes on to the lane's
    // retirement (the lifecycle helper is started; this fixture's stand-in
    // then refuses an apply without a normal retirement plan, so the actual
    // deletion after the release is covered by the helper's own test,
    // `test_unresolved_gate_seed_claim_holds_the_task_lane_and_its_payload`).
    seed::marker_writes(&store.root, true);
    let reopened = FileTaskStore::open(fixture.store.root()).unwrap();
    super::super::recover_interrupted(&reopened).unwrap();
    let closed = super::super::reclaim_leftovers(
        &reopened,
        &closeout_config(&fixture, crate::closeout::FailureRetention::default()),
    )
    .unwrap();
    assert_eq!(marker(), "failed");
    assert!(!pin.exists());
    assert!(fixture.calls("plan") > 0, "{closed:?}");
    let swept = &closed[0].1;
    assert!(swept.get("lane_retire").is_some(), "{swept}");
    assert!(
        !swept
            .to_string()
            .contains(crate::gate_seed::RETENTION_REASON),
        "{swept}"
    );
    let snapshot = crate::sealed_store::snapshot(&store.root);
    assert_eq!(snapshot["intents"], json!([]), "{snapshot}");
    assert_eq!(snapshot["reservations"], json!([]), "{snapshot}");
    assert!(store.root.join(".lock").exists());
}

/// #239 P4 (PR #259 review 2, P2-2): a lane pin with no recorded opt-in
/// (the opt-in published it and the Task stopped before the step was
/// recorded, or its cleanup could not remove it) holds the lane only while
/// its bytes cannot name the store: once they can, the closeout closes the
/// lane's claims from them (none: the cycle never started), removes the pin
/// and goes on to the lane's retirement. The store beside the lanes stays.
#[test]
fn a_lane_pin_without_a_recorded_opt_in_is_closed_from_its_own_bytes() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    fs::create_dir(fixture.lane.join(".git")).unwrap();
    let config = crate::gate_seed::GateSeedConfig {
        retain_bytes_cap: 1 << 30,
        reserve_bytes: 64 << 20,
        min_free_bytes: 0,
        gate_command: "cargo test --package probe".into(),
    };
    crate::gate_seed::opt_in_lane(&fixture.lanes, &fixture.lane, &config).unwrap();
    let pin = fixture.lane.join(crate::gate_seed::LANE_PIN);
    let bytes = fs::read(&pin).unwrap();
    // Bytes that name no store: held.
    fs::write(&pin, b"{").unwrap();
    finish_failure(&fixture, rejected("opt_in_interrupted"), false);
    let record = crate::closeout::read_sidecar(&fixture.dir).unwrap();
    assert_eq!(record["status"], "held", "{record}");
    assert_eq!(
        record["reason"],
        format!("{}:opt_in_unrecorded", crate::gate_seed::RETENTION_REASON),
        "{record}"
    );
    assert!(fixture.lane.exists() && pin.exists());
    assert_eq!(fixture.calls("plan"), 0);
    // The pin's own bytes: closed, the pin released, retirement starts.
    fs::write(&pin, &bytes).unwrap();
    let reopened = reopen_and_expire(&fixture);
    drop(reopened);
    assert!(!pin.exists());
    assert!(fixture.calls("plan") > 0);
    let record = crate::closeout::read_sidecar(&fixture.dir).unwrap();
    assert!(
        !record
            .to_string()
            .contains(crate::gate_seed::RETENTION_REASON),
        "{record}"
    );
    assert!(fixture.lanes.join(crate::sealed_store::STORE_DIR).is_dir());
}

/// #239 P4 (PR #259 review 2, P3-1): a lane pin that cannot be looked up
/// (here `.git/kagiroi` is a file: `ENOTDIR`) holds the lane like a pin that
/// exists, as the lane retirement's own check (#160 E11a §32.3) and the
/// lifecycle helper do; no retirement plan is made for it.
#[test]
fn an_unconfirmable_lane_pin_holds_the_lane_before_any_plan() {
    let fixture = Fixture::new();
    fixture.register_lane_candidate();
    fs::create_dir(fixture.lane.join(".git")).unwrap();
    fs::write(fixture.lane.join(".git/kagiroi"), b"").unwrap();
    finish_failure(&fixture, rejected("pin_unconfirmable"), false);
    let record = crate::closeout::read_sidecar(&fixture.dir).unwrap();
    assert_eq!(record["status"], "held", "{record}");
    assert!(
        record["reason"].as_str().unwrap().starts_with(&format!(
            "{}:lane_pin_unconfirmed:",
            crate::gate_seed::RETENTION_REASON
        )),
        "{record}"
    );
    assert!(fixture.lane.exists());
    assert_eq!(fixture.calls("plan"), 0);
}

/// §32.4 (P1-1): the verification's own retirement (`verify` → `retire`,
/// the normal run's entry) holds a lane a gate seed claims, as the bounded
/// passes do: a pin there from the start (no plan child runs), and one that
/// cannot be checked (`.git/kagiroi` unsearchable) between the plan and the
/// apply (no apply child runs). The lane's content stays.
#[test]
fn the_verifications_own_retirement_holds_a_lane_a_gate_seed_claims() {
    use std::os::unix::fs::PermissionsExt;
    for after_plan in [false, true] {
        let fixture = Fixture::new();
        fixture.register_lane_candidate();
        let _lock = crate::domain::run_lock(&fixture.dir).unwrap();
        let kagiroi = fixture.lane.join(".git/kagiroi");
        if after_plan {
            fs::write(fixture.source.join("fault"), "seed-unverifiable").unwrap();
        } else {
            fs::create_dir_all(&kagiroi).unwrap();
            fs::write(kagiroi.join("gate-seed-claims.v1.json"), b"{\"claims\":[]}").unwrap();
        }
        let result = fixture.try_retire(&mut fixture.run());
        let _ = fs::set_permissions(&kagiroi, fs::Permissions::from_mode(0o700));
        let result = result.unwrap();
        assert_eq!(result["status"], "kept", "{result}");
        assert_eq!(result["reason"], "gate_seed_claim_pinned", "{result}");
        assert!(!fixture.started("lane-retire"));
        assert_eq!(fixture.calls("apply"), 0);
        // The plan runs only when no claim was there before it.
        assert_eq!(fixture.started("lane-retire-plan"), after_plan);
        assert!(fixture.lane.join("payload").is_file());
    }
}
