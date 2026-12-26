//! Actual Rust reservations and index, actual Python lifecycle reader/apply.
//! Capture closure is deliberately fixture-only; no shared-entry cutover is
//! performed or claimed by this corpus.
use super::*;
use crate::{TaskEventV1, storage::StorageBudget};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

fn register(
    root: &Path,
    area: &Path,
    key: &str,
    built: bool,
    consumer: Consumer<'_>,
    cargo_homes: &[&Path],
    active: &dyn Fn() -> Result<(), TaskError>,
) -> Result<Guard, TaskError> {
    super::register(
        Guard::acquire(root, active)?,
        area,
        key,
        built,
        consumer,
        cargo_homes,
        active,
    )
}

struct Owner {
    store: FileTaskStore,
    lease: reservation::Lease,
    _run: crate::domain::RunLease,
}

fn owner(root: &Path, name: &str) -> Owner {
    let store = FileTaskStore::open(root.join(name)).unwrap();
    let request = serde_json::from_value(json!({
        "schema": "kagiroi.task.create.v2", "request_id": "same-request-in-both-stores",
        "intent": "fixture", "service": "fixture", "source": {"repository": root, "commit": "a".repeat(40)},
        "work": {"kind": "explicit_patch", "allowed_paths": ["a.py"],
            "proposal_diff": "--- a/a.py\n+++ b/a.py\n@@ -1 +1 @@\n-x\n+y\n",
            "verification": {"program": "/usr/bin/true", "args": []}, "expected_failure_exit": 1},
        "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 10, "max_attempts": 1}
    })).unwrap();
    let task = store.submit(request).unwrap();
    store
        .append(&task.task_id, task.sequence, TaskEventV1::TaskAdmitted)
        .unwrap();
    let dir = store.task_dir(&task.task_id).unwrap();
    let run = crate::domain::run_lock(&dir).unwrap();
    let budget = StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 64 << 20,
    };
    let (_, lease) = reservation::reserve(
        &store,
        &reservation::Request {
            task_id: &task.task_id,
            roots: &[("task_state", store.root())],
            resources: &[("task_state", &dir)],
            budget: &budget,
            lifetime_ms: 120_000,
        },
    )
    .unwrap();
    Owner {
        store,
        lease: lease.unwrap(),
        _run: run,
    }
}

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    areas: PathBuf,
    area: PathBuf,
    key: String,
    owners: Vec<Owner>,
}

impl World {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let areas = root.join("areas");
        fs::create_dir(&areas).unwrap();
        fs::set_permissions(&areas, fs::Permissions::from_mode(0o700)).unwrap();
        let key = "b".repeat(64);
        let area = areas.join(&key);
        fs::create_dir(&area).unwrap();
        fs::create_dir(area.join("vendor")).unwrap();
        fs::write(area.join("vendor/lib.rs"), b"fixture").unwrap();
        fs::write(
            area.join("seal.json"),
            serde_json::to_vec(&json!({
                "schema": "kagiroi.task.dependency_area_seal.v1", "key": key,
                "vendor_sha256": crate::deps::vendor_digest(&area.join("vendor")).unwrap(),
                "contract": "kagiroi.task.dependency_area.v1",
                "stub_rule": "windows_target_only_families_v1",
                "registry_packages": 0, "stubbed": [], "unpacked_bytes": 7,
                "acceptance_eligible": false, "release_proof": false,
            }))
            .unwrap(),
        )
        .unwrap();
        for path in [area.join("vendor/lib.rs"), area.join("seal.json")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
        }
        for path in [&area, &area.join("vendor")] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let owners = vec![owner(&root, "store-a"), owner(&root, "store-b")];
        Self {
            _temp: temp,
            root,
            areas,
            area,
            key,
            owners,
        }
    }
    fn register(&self, i: usize) {
        let owner = &self.owners[i];
        let guard = register(
            &self.areas,
            &self.area,
            &self.key,
            false,
            Consumer::Reserved {
                store: &owner.store,
                lease: &owner.lease,
            },
            &[],
            &|| Ok(()),
        )
        .unwrap();
        assert_eq!(guard.receipt["state"], "recorded");
    }
    fn release(&self, i: usize) {
        let owner = &self.owners[i];
        let task = owner.store.load(&owner.lease.task_id).unwrap();
        reservation::finish(&owner.store, &owner.lease, &task).unwrap();
    }
    fn closed_fixture(&self) {
        let guard = Guard::acquire(&self.areas, &|| Ok(())).unwrap();
        let mut index = guard.read().unwrap();
        index.covered_stores = self
            .owners
            .iter()
            .map(|o| DirectoryIdentityV1::read(o.store.root()).unwrap())
            .collect();
        let fence = json!({"scope": "isolated-test-only", "root": index.root, "stores": index.covered_stores});
        let bytes = serde_json::to_vec(&fence).unwrap();
        fs::write(self.areas.join("fixture-capture.json"), &bytes).unwrap();
        index.capture_fence_sha256 = Some(crate::sha256(&bytes));
        index.capture_complete = true;
        guard.write(&mut index).unwrap();
    }
    fn lifecycle(&self, operation: &str, plan: &Value, captured: bool) -> Value {
        lifecycle_at(&self.areas, operation, plan, captured)
    }
}

/// The real Python lifecycle backend over an areas root.
fn lifecycle_at(areas: &Path, operation: &str, plan: &Value, captured: bool) -> Value {
    {
        // This verifier exists only in this test program, not in the public
        // lifecycle CLI. An index boolean cannot enable shared collection.
        let program = r#"
import hashlib, importlib.util, json, pathlib, sys
source, root, operation, raw, captured = sys.argv[1:]
spec=importlib.util.spec_from_file_location('lifecycle',pathlib.Path(source)/'scripts/kagiroi_storage_lifecycle.py')
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
backend,api=m.dependency_area_backend();root=pathlib.Path(root)
def verified_fixture(path,index):
 data=(path/'fixture-capture.json').read_bytes();record=json.loads(data)
 api.require(record=={'scope':'isolated-test-only','root':index['root'],'stores':index['covered_stores']},'fixture_scope_changed')
 api.require(hashlib.sha256(data).hexdigest()==index['capture_fence_sha256'],'fixture_fence_changed')
try:
 verify=verified_fixture if captured=='true' else None
 if operation=='plan':
  actions,keeps=backend.plan(pathlib.Path(source),root,set(),api,verify)
  result={'actions':actions,'keeps':keeps}
 else: result=backend.apply(json.loads(raw),api,verify)
 print(json.dumps(result))
except Exception as error: print(json.dumps({'blocked':True,'reason':str(error)}))
"#;
        let source = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
        let output = Command::new("/usr/bin/python3")
            .args(["-I", "-S", "-B", "-c", program])
            .arg(source)
            .arg(areas)
            .arg(operation)
            .arg(plan.to_string())
            .arg(if captured { "true" } else { "false" })
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

fn observed_lane(path: &Path, task_id: &str) -> (ConsumerLane, PathBuf) {
    fs::create_dir_all(path.join(".git/kagiroi")).unwrap();
    let home = path.join("out/gate/cargo-home");
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    let now = crate::closeout::now_unix_ms() / 1000;
    fs::write(path.join(TASK_LANE_LEASE), serde_json::to_vec(&json!({
        "schema": "kagiroi.parallel_workspace_lease.v1", "contract": "ParallelWorkspaceLeaseV1",
        "name": path.file_name().unwrap().to_str().unwrap(), "owner": format!("kagiroi-task:{task_id}"),
        "state": "active", "generation": 1, "lease_expires_at_unix": now+3600,
        "updated_at_unix": now, "reclaim_requires": "storage_lifecycle_plan_digest",
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    })).unwrap()).unwrap();
    (ConsumerLane::observe(path).unwrap(), home)
}

fn lane_for(
    world: &World,
    store: &FileTaskStore,
    lease: &reservation::Lease,
    name: &str,
) -> (ConsumerLane, PathBuf) {
    let path = world.root.join(name);
    let consumer = observed_lane(&path, &lease.task_id);
    let budget = StorageBudget {
        min_free_bytes: 1,
        slot_scratch_bytes: 64 << 20,
    };
    reservation::record_growth(
        store,
        lease,
        reservation::Phase::Active,
        &[(
            "task_lane",
            path.as_path(),
            crate::storage::usage(&path, crate::storage::MAX_WALK_ENTRIES),
        )],
        &budget,
    )
    .unwrap();
    consumer
}

#[test]
fn two_task_stores_keep_the_area_until_both_primary_owners_release() {
    let world = World::new();
    world.register(0);
    world.register(1);
    world.closed_fixture();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
    world.release(0);
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
    world.release(1);
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 1, "{plan}");
    fs::set_permissions(world.area.join("vendor"), fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(&world.area, fs::Permissions::from_mode(0o555)).unwrap();
    let applied = world.lifecycle("apply", &plan["actions"][0], true);
    assert_eq!(applied["removed"], true, "{applied}");
    assert!(!world.area.exists());
    let index: IndexV1 =
        serde_json::from_slice(&fs::read(world.areas.join(INDEX)).unwrap()).unwrap();
    assert!(index.consumers.is_empty());
    assert!(
        !reservation::reference_inventory(&world.owners[0].store).unwrap()["released"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn coverage_boolean_and_empty_index_are_never_the_entry_fence() {
    let world = World::new();
    world.register(0);
    world.release(0);
    world.closed_fixture();
    let plan = world.lifecycle("plan", &Value::Null, false);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0);
    assert!(
        plan["keeps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("capture_incomplete")
    );
    assert!(world.area.exists());
}

#[test]
fn pending_registration_crash_holds_without_a_primary_reference() {
    let world = World::new();
    let calls = std::cell::Cell::new(0);
    let active = || {
        calls.set(calls.get() + 1);
        if calls.get() > 1 {
            Err(rejected("fixture_crash_before_primary_reference"))
        } else {
            Ok(())
        }
    };
    let first = &world.owners[0];
    assert!(
        register(
            &world.areas,
            &world.area,
            &world.key,
            false,
            Consumer::Reserved {
                store: &first.store,
                lease: &first.lease
            },
            &[],
            &active
        )
        .is_err()
    );
    world.closed_fixture();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0);
    assert!(
        plan["keeps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("pending")
    );
    world.release(0);
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 1, "{plan}");
}

#[test]
fn a_new_reference_after_plan_blocks_apply_and_missing_store_is_held() {
    let world = World::new();
    world.register(0);
    world.release(0);
    world.closed_fixture();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 1, "{plan}");
    world.register(1);
    let applied = world.lifecycle("apply", &plan["actions"][0], true);
    assert_eq!(applied["blocked"], true, "{applied}");
    assert!(world.area.exists());
    fs::rename(
        world.owners[1].store.root(),
        world.root.join("unavailable-store"),
    )
    .unwrap();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
}

#[test]
fn preparation_records_the_primary_reference_before_returning_cargo_configuration() {
    let world = World::new();
    let cargo = world.root.join("cargo-home");
    let cache = world.root.join("registry-cache");
    fs::create_dir(&cargo).unwrap();
    fs::create_dir(&cache).unwrap();
    let owner = &world.owners[0];
    let (receipt, prepared) = crate::deps::prepare_for_consumer(
        Some(b"version = 4\n"),
        &cache,
        &world.areas,
        &[&cargo],
        &|| Ok(()),
        &|_, _| {
            assert!(!cargo.join("config.toml").exists());
            Ok(())
        },
        Consumer::Reserved {
            store: &owner.store,
            lease: &owner.lease,
        },
    );
    let prepared = prepared.unwrap();
    assert!(cargo.join("config.toml").exists());
    assert_eq!(receipt["area"]["reference"]["state"], "recorded");
    let primary = reservation::reference_inventory(&owner.store).unwrap();
    assert_eq!(
        primary["reservations"][0]["references"][0]["key"],
        receipt["area"]["key"]
    );
    assert_eq!(
        primary["reservations"][0]["references"][0]["path"],
        prepared.vendor.parent().unwrap().to_string_lossy().as_ref()
    );
    world.closed_fixture();
    let direct = world.root.join("direct-cargo");
    fs::create_dir(&direct).unwrap();
    let (_, denied) = crate::deps::prepare_published(
        Some(b"version = 4\n"),
        &world.areas,
        &[&direct],
        &|| Ok(()),
    );
    assert!(matches!(denied, Err(ref error) if error.to_string().contains("handoff_required")));
    assert!(!direct.join("config.toml").exists());
}

#[test]
fn missing_primary_release_history_is_unknown_and_modified_payload_is_kept() {
    let world = World::new();
    world.register(0);
    world.release(0);
    world.closed_fixture();
    let path = world.owners[0]
        .store
        .root()
        .join(".maintenance/storage-ledger.v1.json");
    let original = fs::read(&path).unwrap();
    let mut ledger: Value = serde_json::from_slice(&original).unwrap();
    ledger["released"] = json!([]);
    fs::write(&path, serde_json::to_vec(&ledger).unwrap()).unwrap();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
    assert!(
        plan["keeps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("owner_end_unknown")
    );
    let mut superseded: Value = serde_json::from_slice(&original).unwrap();
    superseded["released"][0]["reason"] = json!("superseded_by_new_attempt");
    fs::write(&path, serde_json::to_vec(&superseded).unwrap()).unwrap();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
    fs::write(&path, original).unwrap();
    let file = world.area.join("vendor/lib.rs");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, b"changed").unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o444)).unwrap();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 0, "{plan}");
    assert!(
        plan["keeps"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("digest_mismatch")
    );
    assert!(world.area.exists());
}

#[test]
fn borrowing_requires_the_exact_active_parent_reference_and_adds_no_reservation() {
    let world = World::new();
    world.register(0);
    world.closed_fixture();
    let owner = &world.owners[0];
    let (consumer, home) = lane_for(&world, &owner.store, &owner.lease, "consumer-a");
    let parent = reservation::reference_owner(&owner.store, &owner.lease).unwrap();
    let before = reservation::reference_inventory(&owner.store).unwrap();
    let borrow = |parent: &reservation::ReferenceOwnerV1, consumer: &ConsumerLane, home: &Path| {
        register(
            &world.areas,
            &world.area,
            &world.key,
            false,
            Consumer::Borrowed {
                store: &owner.store,
                owner: parent,
                consumer,
            },
            &[home],
            &|| Ok(()),
        )
    };
    let guard = borrow(&parent, &consumer, &home).unwrap();
    assert_eq!(guard.receipt["borrowed_parent"], true);
    guard.validate_configuration(&[&home]).unwrap();
    // The lane's lease is read again before its configuration is written.
    let path = consumer.lane.path.join(TASK_LANE_LEASE);
    let bytes = fs::read(&path).unwrap();
    let mut lease: Value = serde_json::from_slice(&bytes).unwrap();
    lease["generation"] = json!(2);
    fs::write(&path, serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(guard.validate_configuration(&[&home]).is_err());
    fs::write(&path, bytes).unwrap();
    drop(guard);
    assert_eq!(
        before,
        reservation::reference_inventory(&owner.store).unwrap()
    );
    let mut foreign_owner = parent.clone();
    foreign_owner.owner_nonce.push_str("-foreign");
    let foreign_task = crate::task_id_for_request("different-current-task");
    let (other_task, other_task_home) =
        observed_lane(&world.root.join("other-task"), &foreign_task);
    let (other_lane, other_lane_home) =
        observed_lane(&world.root.join("other-lane"), &owner.lease.task_id);
    let (_, nested_home) =
        observed_lane(&consumer.lane.path.join("out/nested-task"), &foreign_task);
    for (what, parent, consumer, home) in [
        ("another owner", &foreign_owner, &consumer, &home),
        (
            "another Task's lane",
            &parent,
            &other_task,
            &other_task_home,
        ),
        ("an unreserved lane", &parent, &other_lane, &other_lane_home),
        ("another lane's home", &parent, &consumer, &other_task_home),
        ("a lane inside this one", &parent, &consumer, &nested_home),
    ] {
        assert!(borrow(parent, consumer, home).is_err(), "{what}");
    }
    world.release(0);
    assert!(borrow(&parent, &consumer, &home).is_err());
}

#[test]
fn a_primary_reference_not_yet_in_the_index_still_blocks_collection() {
    let world = World::new();
    world.register(0);
    world.release(0);
    world.closed_fixture();
    let plan = world.lifecycle("plan", &Value::Null, true);
    assert_eq!(plan["actions"].as_array().unwrap().len(), 1, "{plan}");
    let owner = &world.owners[1];
    let identity = DirectoryIdentityV1::read(&world.area).unwrap();
    reservation::refer(
        &owner.store,
        &owner.lease,
        reservation::Reference {
            kind: "dependency_area".into(),
            path: world.area.to_string_lossy().into_owned(),
            identity: Some((identity.device, identity.inode)),
            key: world.key.clone(),
            allocated_bytes: 4096,
            built: false,
            at_unix_ms: 1,
        },
    )
    .unwrap();
    let applied = world.lifecycle("apply", &plan["actions"][0], true);
    assert_eq!(applied["blocked"], true, "{applied}");
    assert!(world.area.exists());
    assert_eq!(
        world.lifecycle("plan", &Value::Null, true)["actions"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn real_reservation_owner_nonce_matches_the_broker_storage_transport_grammar() {
    // B n1-managed01: the first managed real Task stopped at preexec with
    // host_admission_storage_context_invalid because the transport check
    // expected 64 hex characters while the reservation issues pid-ms-seq.
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let owner = owner(&root, "store-nonce");
    let parent = reservation::reference_owner(&owner.store, &owner.lease).unwrap();
    assert!(
        kagiroi_broker::host_admission::TaskStorageContext::owner_nonce_valid(&parent.owner_nonce),
        "{}",
        parent.owner_nonce
    );
}

/// The device number APFS gives a volume changes at a restart (the failure
/// of 2026-11-21): an index written in an earlier boot is this root's by its
/// path and inode, is read, and the next write records this boot's number.
/// Another directory under the same path (another inode) still fails closed.
#[test]
fn an_index_written_before_a_restart_is_not_dependency_reference_index_invalid() {
    let world = World::new();
    world.register(0);
    let path = world.areas.join(INDEX);
    let written = || -> Value { serde_json::from_slice(&fs::read(&path).unwrap()).unwrap() };
    let rewrite = |field: &str, value: u64| {
        let mut index = written();
        index["root"][field] = json!(value);
        fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
    };
    let now = DirectoryIdentityV1::read(&world.areas).unwrap();
    rewrite("device", now.device ^ 0x4);
    world.register(1);
    let index = written();
    assert_eq!(index["root"]["device"], now.device, "this boot's number");
    assert_eq!(index["consumers"].as_object().unwrap().len(), 2);
    // The Python lifecycle reader compares the whole identity: it reads the
    // rewritten index (a plan, not a keep for an invalid record).
    let plan = world.lifecycle("plan", &Value::Null, false);
    assert!(
        plan["keeps"][0]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("capture_incomplete")),
        "{plan}"
    );
    rewrite("inode", now.inode + 1);
    let owner = &world.owners[0];
    let refused = register(
        &world.areas,
        &world.area,
        &world.key,
        false,
        Consumer::Reserved {
            store: &owner.store,
            lease: &owner.lease,
        },
        &[],
        &|| Ok(()),
    );
    assert!(matches!(
        refused,
        Err(TaskError::Rejected(reason)) if reason == "dependency_reference_index_invalid"
    ));
    assert_eq!(written()["revision"], index["revision"]);
}

#[test]
fn bounded_reference_publication_keeps_the_existing_store_cap() {
    let world = World::new();
    let guard = Guard::acquire(&world.areas, &|| Ok(())).unwrap();
    let mut index = guard.read().unwrap();
    fs::write(world.areas.join("fixture-growth"), vec![1u8; 1536 << 10]).unwrap();
    assert!(
        guard
            .write_with_cap(&mut index, 2 << 20)
            .unwrap_err()
            .to_string()
            .contains("cap_exceeded")
    );
    assert!(!world.areas.join(INDEX).exists());
}

#[test]
fn consumer_lease_change_is_rechecked_at_the_configuration_boundary() {
    let world = World::new();
    world.register(0);
    world.closed_fixture();
    let owner = &world.owners[0];
    let (consumer, home) = lane_for(&world, &owner.store, &owner.lease, "consumer-lane");
    let parent = reservation::reference_owner(&owner.store, &owner.lease).unwrap();
    let guard = register(
        &world.areas,
        &world.area,
        &world.key,
        false,
        Consumer::Borrowed {
            store: &owner.store,
            owner: &parent,
            consumer: &consumer,
        },
        &[&home],
        &|| Ok(()),
    )
    .unwrap();
    let path = consumer.lane.path.join(TASK_LANE_LEASE);
    let mut lease: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    lease["generation"] = json!(2);
    fs::write(&path, serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(guard.validate_configuration(&[&home]).is_err());
    lease["state"] = json!("released");
    fs::write(&path, serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(ConsumerLane::observe(&consumer.lane.path).is_err());
    assert!(!home.join("config.toml").exists());
}
