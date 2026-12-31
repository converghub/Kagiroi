//! The owner's boot check of a fixed candidate: who may start it, what its
//! end records, and what stops it. A stand-in gives each run its verdict (the
//! real run's lane and cycle have their own tests); the record, the lease,
//! the run's directory and its processes are the real ones.

use super::*;
use crate::runner::{NotStarted, ResidentExecuteStandIn, dispatch_boot_check_with_stop};

/// A Task whose fixed candidate passed every check but the boot check.
struct Left {
    world: World,
    id: String,
    who: ResidentPrincipal,
    fix_id: String,
    config: RunnerConfig,
}

impl Left {
    fn new(name: &str) -> Self {
        let world = world();
        let root = world._temp.path().to_path_buf();
        let script = format!(
            "echo $$ >> '{0}/runs'; while [ -f '{0}/hold' ]; do /bin/sleep 0.05; done; \
             exit \"$(/bin/cat '{0}/verdict')\"",
            root.display()
        );
        let config = RunnerConfig {
            resident_execute_stand_in: Some(ResidentExecuteStandIn { script }),
            ..config()
        };
        let (id, who) = writer_task(&world.store, name);
        let mut left = Self {
            world,
            id,
            who,
            fix_id: String::new(),
            config,
        };
        left.write("first", "pub fn value() -> u32 {\n    3\n}\n");
        left.fix_id = left.validate("first-validate", 75);
        assert_eq!(
            left.outcome(),
            Some((false, VerificationOutcomeV1::BootCheckRemaining))
        );
        left
    }

    fn store(&self) -> &FileTaskStore {
        &self.world.store
    }

    fn write(&self, name: &str, text: &str) {
        let input = write_input("src/lib.rs", text);
        write(self.store(), &self.id, &self.who, name, input).unwrap();
    }

    fn verdict(&self, exit: i32) {
        fs::write(self.world._temp.path().join("verdict"), exit.to_string()).unwrap();
    }

    fn hold(&self, on: bool) {
        let hold = self.world._temp.path().join("hold");
        if on {
            fs::write(hold, b"").unwrap();
        } else {
            fs::remove_file(hold).unwrap();
        }
    }

    /// The process IDs of the stand-ins that started, in order.
    fn runs(&self) -> Vec<i32> {
        fs::read_to_string(self.world._temp.path().join("runs"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().parse().unwrap())
            .collect()
    }

    /// A validate whose stand-in exits with `exit`: its fix.
    fn validate(&self, name: &str, exit: i32) -> String {
        self.verdict(exit);
        let operation_id = accept_validate(self.store(), &self.id, &self.who, name);
        crate::runner::dispatch_resident_operation_with_stop(
            self.store(),
            &self.id,
            &operation_id,
            &self.config,
            &Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        let task = self.store().load(&self.id).unwrap();
        let entry = task.external.as_ref().unwrap().operation(&operation_id);
        validated_result(&operation_view(&task, entry.unwrap())).0
    }

    fn fixed(&self) -> FixedCandidateV1 {
        let state = state(self.store(), &self.id);
        let mut fixes = state.fixed.into_iter();
        fixes.find(|fixed| fixed.fix_id == self.fix_id).unwrap()
    }

    fn outcome(&self) -> Option<(bool, VerificationOutcomeV1)> {
        let result = self.fixed().verification?;
        Some((result.passed, result.outcome))
    }

    fn check(&self) -> Option<(u32, BootCheckStageV1)> {
        let check = self.fixed().boot_check?;
        Some((check.run, check.stage))
    }

    /// The owner's presence for the next boot check of `fixed`.
    fn presence_of(&self, fixed: &FixedCandidateV1) -> OwnerPresenceRecordV1 {
        let binding = boot_check_binding(&self.id, fixed, &source().commit);
        presence(
            PresencePurposeV1::RunBootCheck,
            crate::sha256(&binding.digest_input()),
        )
    }

    fn allow(&self) -> Result<TaskSnapshotV1, ResidentError> {
        let presence = self.presence_of(&self.fixed());
        allow_boot_check(self.store(), &self.id, &self.fix_id, &presence)
    }

    fn dispatch(&self) -> DispatchOutcome {
        let stop = Arc::new(AtomicBool::new(false));
        dispatch_boot_check_with_stop(self.store(), &self.id, &self.fix_id, &self.config, &stop)
            .unwrap()
    }

    /// The allowed boot check on another thread, once its stand-in runs.
    fn running(&self) -> std::thread::JoinHandle<()> {
        let before = self.runs().len();
        let (store, id, fix_id) = (self.store().clone(), self.id.clone(), self.fix_id.clone());
        let config = self.config.clone();
        let worker = std::thread::spawn(move || {
            let stop = Arc::new(AtomicBool::new(false));
            dispatch_boot_check_with_stop(&store, &id, &fix_id, &config, &stop).unwrap();
        });
        wait_until("the boot check's start", || self.runs().len() > before);
        worker
    }

    fn sequence(&self) -> u64 {
        self.store().load(&self.id).unwrap().sequence
    }

    /// Why each boot check without a result ended, in order.
    fn stopped(&self) -> Vec<String> {
        let task = self.store().load(&self.id).unwrap();
        task.events
            .iter()
            .filter_map(|event| match &event.payload {
                TaskEventV1::ResidentBootCheckProgressed(progressed) => progressed.reason.clone(),
                _ => None,
            })
            .collect()
    }

    fn review(&self) -> ResidentErrorCode {
        code(request_review(self.store(), &self.id, &self.fix_id))
    }
}

#[test]
fn only_the_owners_presence_for_this_diff_and_run_starts_a_boot_check_and_its_pass_is_the_fixs_result()
 {
    let left = Left::new("boot-pass");
    let store = left.store();
    assert_eq!(left.review(), ResidentErrorCode::InvalidInput);

    // Another act, another diff or another run is not this check's presence.
    let fixed = left.fixed();
    let digest = left.presence_of(&fixed).binding_sha256;
    let mut other_diff = fixed.clone();
    other_diff.diff_sha256 = "e".repeat(64);
    let mut second_run = fixed.clone();
    second_run.boot_check = Some(BootCheckStateV1 {
        run: 1,
        stage: BootCheckStageV1::Stopped,
    });
    let before = left.sequence();
    for wrong in [
        presence(PresencePurposeV1::AssignWriter, digest),
        left.presence_of(&other_diff),
        left.presence_of(&second_run),
    ] {
        assert!(allow_boot_check(store, &left.id, &left.fix_id, &wrong).is_err());
    }
    // Nothing starts what the owner did not allow.
    assert!(matches!(left.dispatch(), DispatchOutcome::Finished(_)));
    assert_eq!((left.sequence(), left.runs().len()), (before, 1));

    let allowed = left.allow().unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Granted)));
    let now = now_unix_ms();
    let waiting = waiting_boot_check(&allowed, now).unwrap();
    assert_eq!((waiting.fix_id, waiting.run), (left.fix_id.as_str(), 1));
    // One at a time, and no review while its result is open.
    assert_eq!(code(left.allow()), ResidentErrorCode::ResourcesBusy);
    assert!(request_review(store, &left.id, &left.fix_id).is_err());

    left.verdict(0);
    left.dispatch();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Finished)));
    assert_eq!(
        left.outcome(),
        Some((true, VerificationOutcomeV1::Completed))
    );
    // Its evidence has names of its own beside the verification's.
    let task = store.load(&left.id).unwrap();
    let names: Vec<Vec<String>> = task
        .events
        .iter()
        .filter_map(|event| match &event.payload {
            TaskEventV1::ResidentVerificationFinished(finished) => Some(
                (finished.evidence_refs.iter())
                    .map(|item| item.name.clone())
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(names.len(), 2);
    assert!(!names[1].is_empty());
    assert!(
        names[1].iter().all(|name| !names[0].contains(name)),
        "{names:?}"
    );
    let record = names[1]
        .iter()
        .find(|name| name.ends_with("-verification.json"));
    let record: Value = serde_json::from_slice(
        &crate::runner::read_artifact_for_snapshot(store, &task, record.unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(record["boot_check"]["run"], 1);
    assert_eq!(record["boot_check"]["candidate_execution"], "host");
    // It names the tool that judged it: the lane's, never the base's.
    let judged_by = format!(
        "lane_xtask.{}+{}",
        source().commit,
        &left.fixed().diff_sha256[..16]
    );
    assert_eq!(record["verifier"], judged_by.as_str());
    let area = store.task_dir(&left.id).unwrap().join(CANDIDATE_AREA);
    assert_eq!(fs::read_dir(area).unwrap().count(), 0);
    // It took none of the time the residents have.
    assert_eq!(state(store, &left.id).usage.reserved_ms, 0);
    // A passed one is not run again. A review no longer refuses the fix as
    // not passed; it asks for the diff and tree of the real run, which a
    // stand-in does not make.
    assert_eq!(code(left.allow()), ResidentErrorCode::InvalidInput);
    assert_eq!(left.review(), ResidentErrorCode::PersistenceFailed);
}

#[test]
fn a_failed_boot_check_is_the_fixs_result_and_the_owner_may_run_another() {
    let left = Left::new("boot-fail");
    left.allow().unwrap();
    left.verdict(1);
    left.dispatch();
    assert_eq!(left.outcome(), Some((false, VerificationOutcomeV1::Failed)));
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Finished)));
    assert_eq!(left.review(), ResidentErrorCode::InvalidInput);
    assert_eq!(state(left.store(), &left.id).open_boot_check(), None);

    left.allow().unwrap();
    assert_eq!(left.check(), Some((2, BootCheckStageV1::Granted)));
    left.verdict(0);
    left.dispatch();
    assert_eq!(
        left.outcome(),
        Some((true, VerificationOutcomeV1::Completed))
    );
    assert_eq!(left.runs().len(), 3);
}

#[test]
fn a_candidate_that_failed_inside_the_isolation_gets_no_boot_check() {
    let mut left = Left::new("boot-not-due");
    left.write("second", "pub fn value() -> u32 {\n    4\n}\n");
    // The first fix is no longer the candidate.
    assert_eq!(code(left.allow()), ResidentErrorCode::StaleRevision);
    left.fix_id = left.validate("second-validate", 1);
    assert_eq!(left.outcome(), Some((false, VerificationOutcomeV1::Failed)));
    assert_eq!(code(left.allow()), ResidentErrorCode::InvalidInput);
    assert_eq!(left.check(), None);
}

#[test]
fn the_owner_stops_a_boot_check_and_the_fix_keeps_the_result_it_had() {
    let left = Left::new("boot-stop");
    let store = left.store();
    let remaining = Some((false, VerificationOutcomeV1::BootCheckRemaining));
    // One that waits ends at once.
    left.allow().unwrap();
    stop_boot_check(store, &left.id, &left.fix_id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Stopped)));
    left.dispatch();
    assert_eq!(left.runs().len(), 1, "a stopped check started");

    // One that runs ends with its processes gone.
    left.allow().unwrap();
    left.hold(true);
    let worker = left.running();
    stop_boot_check(store, &left.id, &left.fix_id).unwrap();
    // Asked twice, it is one stop.
    let _ = stop_boot_check(store, &left.id, &left.fix_id);
    worker.join().unwrap();
    assert_eq!(left.check(), Some((2, BootCheckStageV1::Stopped)));
    assert_eq!(left.outcome(), remaining);
    assert_eq!(left.stopped(), ["owner_stopped", "owner_stopped"]);
    let pid = *left.runs().last().unwrap();
    wait_until("the stopped run's end", || !alive(pid));
    assert_eq!(
        code(stop_boot_check(store, &left.id, &left.fix_id)),
        ResidentErrorCode::InvalidInput
    );

    // Another may follow, and pass.
    left.hold(false);
    left.verdict(0);
    left.allow().unwrap();
    left.dispatch();
    assert_eq!(left.check(), Some((3, BootCheckStageV1::Finished)));
    assert_eq!(left.outcome().map(|(passed, _)| passed), Some(true));
}

#[test]
fn a_task_cancelled_while_its_boot_check_runs_ends_with_the_check_stopped() {
    let left = Left::new("boot-cancel");
    let store = left.store();
    left.allow().unwrap();
    left.hold(true);
    let worker = left.running();
    store.cancel(&left.id).unwrap();
    worker.join().unwrap();
    let _ = crate::runner::finalize_cancelled(store, &left.id).unwrap();
    let ended = store.load(&left.id).unwrap();
    assert_eq!(ended.state, TaskState::Cancelled);
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Stopped)));
    assert_eq!(left.stopped(), ["task_ended"]);
}

#[test]
fn a_task_that_expires_while_its_boot_check_runs_is_closed_by_nothing_but_that_run() {
    let left = Left::new("boot-expiry");
    let store = left.store();
    left.allow().unwrap();
    left.hold(true);
    let worker = left.running();
    let task = store.load(&left.id).unwrap();
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = task.request.work
    else {
        panic!("not a resident's Task");
    };
    // The deadline as the dispatcher reads it: recorded, and nothing closed
    // while the run and its processes are there.
    let expired = expire_task_if_due(store, &left.id, expires_at_unix_ms)
        .unwrap()
        .unwrap();
    assert!(expired.external.as_ref().unwrap().expired);
    assert!(!expired.state.is_terminal());
    assert_eq!(
        (expired.external.unwrap().open_boot_check()).map(|fixed| fixed.fix_id.clone()),
        Some(left.fix_id.clone())
    );
    worker.join().unwrap();
    let pid = *left.runs().last().unwrap();
    wait_until("the expired run's end", || !alive(pid));
    assert_eq!(left.stopped(), ["task_ended"]);
    let _ = expire_task_if_due(store, &left.id, expires_at_unix_ms).unwrap();
    let ended = store.load(&left.id).unwrap();
    assert_eq!(ended.state, TaskState::Cancelled);
    assert_eq!(left.stopped(), ["task_ended"]);
}

#[test]
fn a_stop_ends_a_boot_check_whose_run_is_gone_at_once() {
    let left = Left::new("boot-lost");
    let store = left.store();
    left.allow().unwrap();
    let task = store.load(&left.id).unwrap();
    let started = boot_check_event(&left.fixed(), 1, BootCheckStageV1::Started, None, None);
    store.append(&left.id, task.sequence, started).unwrap();
    // While a run holds the Task, a stop is a request to it.
    let held = crate::domain::run_lock(&store.task_dir(&left.id).unwrap()).unwrap();
    stop_boot_check(store, &left.id, &left.fix_id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::StopRequested)));
    stop_boot_check(store, &left.id, &left.fix_id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::StopRequested)));
    drop(held);
    stop_boot_check(store, &left.id, &left.fix_id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Stopped)));
    left.allow().unwrap();
    assert_eq!(left.check(), Some((2, BootCheckStageV1::Granted)));
}

#[test]
fn a_restart_ends_a_boot_check_that_ran_and_keeps_one_that_waits() {
    let left = Left::new("boot-restart");
    let store = left.store();
    left.allow().unwrap();
    recover_resident_task(store, &left.id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Granted)));

    // Its start is on record, its runner is gone.
    let task = store.load(&left.id).unwrap();
    let started = boot_check_event(&left.fixed(), 1, BootCheckStageV1::Started, None, None);
    store.append(&left.id, task.sequence, started).unwrap();
    recover_resident_task(store, &left.id).unwrap();
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Stopped)));
    assert_eq!(left.stopped(), ["server_restarted"]);
    assert_eq!(
        left.outcome(),
        Some((false, VerificationOutcomeV1::BootCheckRemaining))
    );
    left.allow().unwrap();
    assert_eq!(left.check(), Some((2, BootCheckStageV1::Granted)));
}

#[test]
fn a_boot_check_waits_for_a_server_it_fits_in() {
    let mut left = Left::new("boot-generation");
    left.allow().unwrap();
    let before = left.sequence();
    left.config.generation_ends_at_unix_ms = Some(now_unix_ms() + BOOT_CHECK_LIMIT_MS);
    let outcome = left.dispatch();
    assert!(
        matches!(
            outcome,
            DispatchOutcome::NotStarted(NotStarted::GenerationLifetime)
        ),
        "{outcome:?}"
    );
    assert_eq!((left.sequence(), left.runs().len()), (before, 1));
    left.config.generation_ends_at_unix_ms = Some(now_unix_ms() + BOOT_CHECK_LIMIT_MS + 120_000);
    left.verdict(0);
    left.dispatch();
    assert_eq!(left.outcome().map(|(passed, _)| passed), Some(true));
}

#[test]
fn a_result_is_the_checked_fixs_own_when_the_candidate_moved_on_meanwhile() {
    let left = Left::new("boot-moved");
    left.allow().unwrap();
    left.verdict(0);
    left.hold(true);
    let worker = left.running();
    left.write("meanwhile", "pub fn value() -> u32 {\n    5\n}\n");
    left.hold(false);
    worker.join().unwrap();
    assert_eq!(left.outcome().map(|(passed, _)| passed), Some(true));
    assert_eq!(left.review(), ResidentErrorCode::StaleRevision);
}

#[test]
fn target_failure_requires_a_fresh_grant_and_shares_only_the_summary() {
    let left = Left::new("boot-inconclusive");
    let store = left.store();
    let fixed = left.fixed();
    let dir = store.task_dir(&left.id).unwrap();
    let report = crate::runner::save(&dir, "vr-1234-a2-cycle-failure.json", b"summary").unwrap();
    let private = crate::runner::save(&dir, "vr-1234-a2-owner-output.json", b"private").unwrap();
    let finished = TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
        verification_id: fixed.verification_id.clone(),
        fix_id: left.fix_id.clone(),
        passed: false,
        outcome: VerificationOutcomeV1::BootInconclusive,
        evidence_refs: vec![report.clone(), private.clone()],
    });
    assert!(
        store
            .append(&left.id, left.sequence(), finished.clone())
            .is_err()
    );
    let allowed = left.allow().unwrap();
    let started = boot_check_event(&fixed, 1, BootCheckStageV1::Started, None, None);
    let running = store.append(&left.id, allowed.sequence, started).unwrap();
    store.append(&left.id, running.sequence, finished).unwrap();
    assert_eq!(left.review(), ResidentErrorCode::InvalidInput);
    assert_eq!(left.check(), Some((1, BootCheckStageV1::Finished)));
    assert_eq!(left.fixed().failure_report.as_ref(), Some(&report));
    let read_report = |item: &ArtifactRefV1| {
        crate::resident::read(
            store,
            &left.id,
            &left.who,
            &ReadInputV1 {
                workspace: ReadWorkspaceV1::Artifact,
                path: None,
                artifact: Some(item.name.clone()),
                offset: 0,
                max_bytes: 4096,
                list: false,
            },
            now_unix_ms(),
        )
    };
    assert_eq!(read_report(&report).unwrap()["content"], "summary");
    assert_eq!(
        code(read_report(&private)),
        ResidentErrorCode::NotFoundOrForbidden
    );
    left.dispatch();
    assert_eq!(left.runs().len(), 1);
    left.allow().unwrap();
    left.verdict(0);
    left.dispatch();
    assert_eq!(left.check(), Some((2, BootCheckStageV1::Finished)));
    assert_eq!(
        left.outcome(),
        Some((true, VerificationOutcomeV1::Completed))
    );
    assert_eq!(left.fixed().failure_report, None);
}
