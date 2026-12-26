use super::*;
use crate::{TaskEventV1, storage::Usage};
use std::fs;
use std::os::unix::fs::PermissionsExt;

struct Fixture {
    _tmp: tempfile::TempDir,
    store: FileTaskStore,
    lane: PathBuf,
    lease: Lease,
    _run: crate::domain::RunLease,
}
impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let lane = root.join("lane");
        fs::create_dir_all(lane.join(".git/kagiroi")).unwrap();
        let store = FileTaskStore::open(root.join("tasks")).unwrap();
        let task=store.submit(serde_json::from_value(json!({"schema":"kagiroi.task.create.v2",
            "request_id":"reuse-request","intent":"fixture","service":"fixture",
            "source":{"repository":root,"commit":"a".repeat(40)},
            "work":{"kind":"explicit_patch","allowed_paths":["a.py"],
                "proposal_diff":"--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x\n+y\n",
                "verification":{"program":"/usr/bin/true","args":[]},"expected_failure_exit":1},
            "budget":{"max_wall_time_ms":10000,"max_output_bytes":65536,"max_steps":10,"max_attempts":1}})).unwrap()).unwrap();
        store
            .append(&task.task_id, task.sequence, TaskEventV1::TaskAdmitted)
            .unwrap();
        let dir = store.task_dir(&task.task_id).unwrap();
        let run = crate::domain::run_lock(&dir).unwrap();
        let (_, lease) = reservation::reserve(
            &store,
            &reservation::Request {
                task_id: &task.task_id,
                roots: &[("task_state", &root)],
                resources: &[("task_state", &dir), ("task_lane", &lane)],
                budget: &Self::budget(),
                lifetime_ms: 120000,
            },
        )
        .unwrap();
        let lease = lease.unwrap();
        reservation::record_growth(
            &store,
            &lease,
            reservation::Phase::Active,
            &[(
                "task_lane",
                &lane,
                Usage {
                    allocated_bytes: 1,
                    logical_bytes: 1,
                    entries: 1,
                    complete: true,
                    ..Usage::default()
                },
            )],
            &Self::budget(),
        )
        .unwrap();
        fs::write(lane.join(".git/kagiroi/parallel-workspace-lease.json"),serde_json::to_vec(&json!({
            "schema":"kagiroi.parallel_workspace_lease.v1","contract":"ParallelWorkspaceLeaseV1","name":"lane",
            "owner":format!("kagiroi-task:{}",task.task_id),"state":"active","lease_expires_at_unix":crate::closeout::now_unix_ms()/1000+600,
            "generation":1,"updated_at_unix":1,"reclaim_requires":"storage_lifecycle_plan_digest",
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false})).unwrap()).unwrap();
        let config = host_admission::CheckoutConfig {
            schema: host_admission::CONFIG_SCHEMA.into(),
            mode: "isolated_fixture".into(),
            ledger_dir: root.join("ram"),
            policy: crate::host_ram::HostRamConfig::default().policy(),
            admission_wait_ms: 1000,
            delegating_resident_bytes: 1,
            storage_parent: None,
            acceptance_eligible: false,
            release_proof: false,
        };
        fs::write(
            lane.join(host_admission::CONFIG_PATH),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        fs::set_permissions(
            lane.join(host_admission::CONFIG_PATH),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        Self {
            _tmp: tmp,
            store,
            lane,
            lease,
            _run: run,
        }
    }
    fn budget() -> StorageBudget {
        StorageBudget {
            min_free_bytes: 1,
            slot_scratch_bytes: 64 << 20,
        }
    }
    fn build(&self) -> BuiltReuseRequest {
        build_request(
            &self.store,
            &self.lease,
            &self.lane,
            &GateReuseConfig::default(),
            &format!("sha256:{}", "f".repeat(64)),
            &Self::budget(),
        )
        .unwrap()
    }
    fn publish(&self, request: &GateReuseRequestV1) {
        let bytes = serde_json::to_vec(request).unwrap();
        let reference = ArtifactRefV1 {
            name: REQUEST_NAME.into(),
            sha256: crate::sha256(&bytes),
            bytes: bytes.len() as u64,
        };
        fs::write(
            self.store
                .task_dir(&self.lease.task_id)
                .unwrap()
                .join(REQUEST_NAME),
            bytes,
        )
        .unwrap();
        let task = self.store.load(&self.lease.task_id).unwrap();
        let task = self
            .store
            .append(
                &task.task_id,
                task.sequence,
                TaskEventV1::StepStarted {
                    step: "reuse-request".into(),
                },
            )
            .unwrap();
        self.store.append(&task.task_id,task.sequence,TaskEventV1::ToolCompleted{step:"reuse-request".into(),receipt:
            json!({"schema":crate::canonical::RECORD_SCHEMA,"outcome":"passed","artifacts":[reference]})}).unwrap();
    }
    fn load(&self) -> Result<Option<TrustedReuseRequest>, TaskError> {
        TrustedReuseRequest::from_owner(&self.store, &self.lease, &self.lane)
    }
}

#[test]
fn fixed_task_artifact_is_required_and_empty_opt_in_can_capture_fresh() {
    let f = Fixture::new();
    assert!(f.load().unwrap().is_none());
    let built = f.build();
    assert!(built.pin_receipts.is_empty());
    let path = f
        .store
        .task_dir(&f.lease.task_id)
        .unwrap()
        .join(REQUEST_NAME);
    fs::write(&path, serde_json::to_vec(&built.request).unwrap()).unwrap();
    assert!(
        f.load().unwrap().is_none(),
        "unrecorded bytes are not an opt-in"
    );
    f.publish(&built.request);
    let request = f.load().unwrap().unwrap();
    request.recheck().unwrap();
    assert_eq!(request.request().mode, "isolated_diagnostic");
    assert!(
        TrustedReuseRequest::from_inherited(&f.lane).is_err(),
        "owner API cannot mint an FD capability"
    );
}
#[test]
fn request_from_other_task_or_generation_and_shared_mode_refuse() {
    for field in ["task_id", "generation", "nonce", "consumer", "shared"] {
        let f = Fixture::new();
        let mut request = f.build().request;
        match field {
            "task_id" => request.task_id = format!("task-{}", "a".repeat(64)),
            "generation" => request.owner.generation += 1,
            "nonce" => request.owner.owner_nonce = "e".repeat(64),
            "consumer" => request.consumer["lane"]["inode"] = json!(1),
            "shared" => {
                let p = f.lane.join(host_admission::CONFIG_PATH);
                let mut c: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
                c["mode"] = json!("shared");
                fs::write(p, serde_json::to_vec(&c).unwrap()).unwrap();
            }
            _ => unreachable!(),
        }
        f.publish(&request);
        assert!(f.load().is_err(), "{field}");
    }
}
#[test]
fn artifact_mutation_cancel_and_released_owner_are_not_fallback() {
    for fault in ["mutation", "cancel", "release"] {
        let f = Fixture::new();
        f.publish(&f.build().request);
        let request = f.load().unwrap().unwrap();
        match fault {
            "mutation" => {
                fs::write(
                    f.store
                        .task_dir(&f.lease.task_id)
                        .unwrap()
                        .join(REQUEST_NAME),
                    b"{}",
                )
                .unwrap();
            }
            "cancel" => {
                f.store.cancel(&f.lease.task_id).unwrap();
            }
            "release" => {
                reservation::finish(&f.store, &f.lease, &f.store.load(&f.lease.task_id).unwrap())
                    .unwrap();
            }
            _ => unreachable!(),
        }
        assert!(request.recheck().is_err(), "{fault}");
    }
}
#[test]
fn unavailable_original_is_recorded_and_excluded_but_current_cancel_stops() {
    let f = Fixture::new();
    let original = RetainedOriginalV1::new(
        &f.store,
        f.lease.task_id.clone(),
        ArtifactRefV1 {
            name: "missing-original.json".into(),
            sha256: "e".repeat(64),
            bytes: 1,
        },
    )
    .unwrap();
    let config = GateReuseConfig {
        candidates: vec![original],
    };
    let build = || {
        build_request(
            &f.store,
            &f.lease,
            &f.lane,
            &config,
            &format!("sha256:{}", "f".repeat(64)),
            &Fixture::budget(),
        )
    };
    let result = build().unwrap();
    assert!(result.request.candidates.is_empty());
    assert_eq!(result.pin_receipts[0]["fallback"], "fresh_execution");
    assert_eq!(result.pin_receipts[0]["decision"], "refused");
    f.store.cancel(&f.lease.task_id).unwrap();
    assert!(build().is_err());
}

#[test]
fn evidence_borrow_is_finite_and_does_not_accept_dependency_ref() {
    let f = Fixture::new();
    let owner = reservation::reference_owner(&f.store, &f.lease).unwrap();
    let identity = (
        fs::metadata(&f.lane).unwrap().dev(),
        fs::metadata(&f.lane).unwrap().ino(),
    );
    let key = "e".repeat(64);
    let borrow = || {
        reservation::borrow_evidence_reference(
            &f.store,
            &owner,
            &f.lane,
            &key,
            identity,
            &owner.task_id,
            &f.lane,
            identity,
        )
    };
    reservation::refer(
        &f.store,
        &f.lease,
        reservation::Reference {
            kind: "dependency_area".into(),
            path: f.lane.to_string_lossy().into_owned(),
            identity: Some(identity),
            key: key.clone(),
            allocated_bytes: 0,
            built: false,
            at_unix_ms: 1,
        },
    )
    .unwrap();
    assert!(borrow().is_err());
    reservation::refer(
        &f.store,
        &f.lease,
        reservation::Reference {
            kind: "gate_reuse_evidence".into(),
            path: f.lane.to_string_lossy().into_owned(),
            identity: Some(identity),
            key: key.clone(),
            allocated_bytes: 0,
            built: false,
            at_unix_ms: 1,
        },
    )
    .unwrap();
    assert!(borrow().is_ok());
}

#[test]
fn inherited_earlier_ledger_revision_accepts_new_pins_but_wrong_consumer_does_not() {
    let f = Fixture::new();
    let old = reservation::reference_owner(&f.store, &f.lease).unwrap();
    reservation::refer(
        &f.store,
        &f.lease,
        reservation::Reference {
            kind: "gate_reuse_evidence".into(),
            path: f.lane.to_string_lossy().into_owned(),
            identity: Some((
                fs::metadata(&f.lane).unwrap().dev(),
                fs::metadata(&f.lane).unwrap().ino(),
            )),
            key: "e".repeat(64),
            allocated_bytes: 0,
            built: false,
            at_unix_ms: 1,
        },
    )
    .unwrap();
    f.publish(&f.build().request);
    let consumer = ConsumerLane::observe(&f.lane).unwrap().binding();
    assert!(
        TrustedReuseRequest::load(f.store.clone(), &f.lane, &old, &consumer, false)
            .unwrap()
            .is_some()
    );
    let mut wrong = consumer;
    wrong["task_id"] = json!(format!("task-{}", "e".repeat(64)));
    assert!(TrustedReuseRequest::load(f.store.clone(), &f.lane, &old, &wrong, false).is_err());
}
