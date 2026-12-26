//! Real Task stores/reservations; synthetic proof bytes for the pin protocol.
//! Public registration still requires the strict adapter (tested separately).
use super::*;
use crate::{ArtifactRefV1, TaskEventV1};

struct Owner {
    store: FileTaskStore,
    lease: Lease,
    _run: crate::domain::RunLease,
}
fn owner(root: &Path, name: &str, lane: Option<&Path>, slot: u64) -> Owner {
    let store = FileTaskStore::open(root.join(name)).unwrap();
    let task=store.submit(serde_json::from_value(json!({
        "schema":"kagiroi.task.create.v2","request_id":name,"intent":"fixture","service":"fixture",
        "source":{"repository":root,"commit":"a".repeat(40)},
        "work":{"kind":"explicit_patch","allowed_paths":["a.py"],
            "proposal_diff":"--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x\n+y\n",
            "verification":{"program":"/usr/bin/true","args":[]},"expected_failure_exit":1},
        "budget":{"max_wall_time_ms":10000,"max_output_bytes":65536,"max_steps":10,"max_attempts":1}
    })).unwrap()).unwrap();
    store
        .append(&task.task_id, task.sequence, TaskEventV1::TaskAdmitted)
        .unwrap();
    let dir = store.task_dir(&task.task_id).unwrap();
    let run = crate::domain::run_lock(&dir).unwrap();
    let mut resources = vec![("task_state", dir.as_path())];
    if let Some(lane) = lane {
        resources.push(("task_lane", lane));
    }
    let (_, lease) = reservation::reserve(
        &store,
        &reservation::Request {
            task_id: &task.task_id,
            roots: &[("task_state", root)],
            resources: &resources,
            budget: &StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: slot,
            },
            lifetime_ms: 120_000,
        },
    )
    .unwrap();
    let lease = lease.unwrap();
    if let Some(lane) = lane {
        reservation::record_growth(
            &store,
            &lease,
            reservation::Phase::Active,
            &[(
                "task_lane",
                lane,
                Usage {
                    allocated_bytes: 1,
                    logical_bytes: 1,
                    entries: 1,
                    complete: true,
                    ..Usage::default()
                },
            )],
            &StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: slot,
            },
        )
        .unwrap();
    }
    Owner {
        store,
        lease,
        _run: run,
    }
}
struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    lane: DirectoryIdentity,
    producer: Owner,
    pin: OriginalPin,
}
impl World {
    fn new(slot: u64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let lane = root.join("lane");
        fs::create_dir_all(lane.join(".git/kagiroi")).unwrap();
        fs::create_dir_all(lane.join("out/reactor/snapshot")).unwrap();
        fs::write(
            lane.join("out/reactor/snapshot/proof.json"),
            b"original-proof",
        )
        .unwrap();
        let producer = owner(&root, "producer", Some(&lane), slot);
        let reference = ArtifactRefV1 {
            name: "original.json".into(),
            sha256: "b".repeat(64),
            bytes: 3,
        };
        let original =
            RetainedOriginalV1::new(&producer.store, producer.lease.task_id.clone(), reference)
                .unwrap();
        let cycle = OriginalCycleReferenceV1 {
            schema: crate::verification_reuse_validator::REFERENCE_SCHEMA.into(),
            workspace: lane.clone(),
            terminal_relative_path: "out/run/terminal.json".into(),
            terminal_sha256: format!("sha256:{}", "c".repeat(64)),
            manifest_sha256: format!("sha256:{}", "d".repeat(64)),
            cycle_id: "fixture-cycle".into(),
            source_generation: format!("sha256:{}", "e".repeat(64)),
            candidate_tree: "a".repeat(40),
            object_format: "sha1".into(),
        };
        let lane = DirectoryIdentity::observe(&lane).unwrap();
        let nodes = collect_nodes(&lane, &[&lane.path.join("out/reactor/snapshot")]).unwrap();
        let pin = OriginalPin {
            store: DirectoryIdentity::observe(producer.store.root()).unwrap(),
            owner: reservation::reference_owner(&producer.store, &producer.lease).unwrap(),
            original,
            cycle,
            source_commit: "a".repeat(40),
            allocated_file_bytes: nodes.iter().map(|n| n.allocated_bytes).sum(),
            required_nodes: nodes,
        };
        Self {
            _tmp: tmp,
            root,
            lane,
            producer,
            pin,
        }
    }
    fn register(&self, budget: StorageBudget) -> Result<Value, TaskError> {
        register_checked(
            &mut Guard::acquire(&self.lane)?,
            &self.producer.store,
            &self.producer.lease,
            self.pin.clone(),
            &budget,
        )
    }
    fn consumer(&self, name: &str) -> Owner {
        owner(&self.root, name, None, 64 << 20)
    }
    fn pin(
        &self,
        consumer: &Owner,
        recheck: &dyn Fn() -> Result<(), TaskError>,
    ) -> Result<Value, TaskError> {
        pin_checked(
            &consumer.store,
            &consumer.lease,
            &self.producer.store,
            &self.pin.original,
            &self.pin.cycle,
            &StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: 64 << 20,
            },
            recheck,
        )
    }
}
fn budget() -> StorageBudget {
    StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 64 << 20,
    }
}

/// Whether a live reservation of `store` still names the retained lane.
fn references_lane(store: &FileTaskStore, lane: &DirectoryIdentity) -> bool {
    let inventory = reservation::reference_inventory(store).unwrap();
    inventory["reservations"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|entry| entry["references"].as_array().unwrap())
        .any(|r| r["kind"] == "gate_reuse_evidence" && r["path"] == json!(lane.path))
}

#[test]
fn two_stores_pin_one_original_and_releasing_one_keeps_the_other() {
    let world = World::new(64 << 20);
    world.register(budget()).unwrap();
    let a = world.consumer("consumer-a");
    let b = world.consumer("consumer-b");
    world.pin(&a, &|| Ok(())).unwrap();
    world.pin(&b, &|| Ok(())).unwrap();
    reservation::finish(&a.store, &a.lease, &a.store.load(&a.lease.task_id).unwrap()).unwrap();
    let index = Guard::acquire(&world.lane).unwrap().read().unwrap();
    assert_eq!(index.originals.len(), 1);
    assert_eq!(index.consumers.len(), 2);
    assert!(references_lane(&b.store, &world.lane));
    assert!(
        world
            .lane
            .path
            .join("out/reactor/snapshot/proof.json")
            .exists()
    );
    assert!(!index.proof_deletion_permitted);
}

#[test]
fn failed_revalidation_leaves_pending_pin_and_primary_reference() {
    let world = World::new(64 << 20);
    world.register(budget()).unwrap();
    let consumer = world.consumer("consumer");
    let calls = std::cell::Cell::new(0);
    assert!(
        world
            .pin(&consumer, &|| {
                calls.set(calls.get() + 1);
                if calls.get() == 1 {
                    Ok(())
                } else {
                    Err(rejected("fixture_original_changed"))
                }
            })
            .is_err()
    );
    let index = Guard::acquire(&world.lane).unwrap().read().unwrap();
    assert_eq!(
        index.consumers.values().next().unwrap().registration,
        "pending"
    );
    assert!(references_lane(&consumer.store, &world.lane));
}

#[test]
fn mutation_cancelled_owner_missing_index_and_busy_writer_refuse() {
    let world = World::new(64 << 20);
    world.register(budget()).unwrap();
    let consumer = world.consumer("consumer");
    let guard = Guard::acquire(&world.lane).unwrap();
    assert!(Guard::acquire(&world.lane).is_err());
    drop(guard);
    let snapshot = consumer.store.load(&consumer.lease.task_id).unwrap();
    consumer
        .store
        .append(
            &snapshot.task_id,
            snapshot.sequence,
            TaskEventV1::CancellationRequested,
        )
        .unwrap();
    assert!(world.pin(&consumer, &|| Ok(())).is_err());
    let other = world.consumer("other");
    fs::write(
        world.lane.path.join("out/reactor/snapshot/proof.json"),
        b"modified-proof",
    )
    .unwrap();
    assert!(world.pin(&other, &|| Ok(())).is_err());
    fs::remove_file(world.lane.path.join(INDEX)).unwrap();
    assert!(Guard::acquire(&world.lane).unwrap().read().is_err());
}

#[test]
fn full_storage_preserves_proof_and_does_not_publish_an_index() {
    let world = World::new(4096);
    // A sampled available+1 floor races unrelated filesystem cleanup. A
    // fixture floor beyond the volume's total capacity is deterministically
    // unsatisfiable without changing any shared production storage policy.
    let impossible_floor = crate::storage::volume(&world.root).unwrap().total_bytes + 1;
    let result = world.register(StorageBudget {
        min_free_bytes: impossible_floor,
        slot_scratch_bytes: 4096,
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("reuse_retention_storage_budget_exceeded")
    );
    assert!(!world.lane.path.join(INDEX).exists());
    assert_eq!(
        fs::read(world.lane.path.join("out/reactor/snapshot/proof.json")).unwrap(),
        b"original-proof"
    );
    assert!(Guard::acquire(&world.lane).unwrap().read().is_err());
}
