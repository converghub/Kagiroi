use super::*;
use crate::CreateTaskRequestV1;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

struct World {
    _temp: tempfile::TempDir,
    root: PathBuf,
    store: FileTaskStore,
    config: RunnerConfig,
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = FileTaskStore::open(root.join("state")).unwrap();
    let lanes = root.join("lanes");
    fs::create_dir(&lanes).unwrap();
    fs::set_permissions(&lanes, fs::Permissions::from_mode(0o700)).unwrap();
    let config = RunnerConfig {
        task_lanes_root: Some(lanes),
        ..Default::default()
    };
    World {
        _temp: temp,
        root,
        store,
        config,
    }
}

fn submit(world: &World, name: &str, canonical: bool) -> TaskSnapshotV1 {
    let work = if canonical {
        json!({"kind": "agent", "adapter": "codex_cli", "profile": "kagiroi_development_cycle",
               "path_scope": ["value.py"],
               "model": {"id": "gpt-5", "reasoning_effort": "high", "origin": "picked"}})
    } else {
        json!({"kind": "explicit_patch", "allowed_paths": ["calculator.py"],
               "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
               "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
               "expected_failure_exit": 1})
    };
    let request: CreateTaskRequestV1 = serde_json::from_value(json!({
        "schema": crate::TASK_CREATE_SCHEMA, "request_id": name,
        "intent": "Fix arithmetic", "service": "calculator",
        "source": {"repository": world.root, "commit": "a".repeat(40)},
        "work": work,
        "budget": {"max_wall_time_ms": 120000, "max_output_bytes": 1048576, "max_steps": 64, "max_attempts": 1},
    }))
    .unwrap();
    world.store.submit(request).unwrap()
}

fn append(world: &World, task: &TaskSnapshotV1, events: Vec<TaskEventV1>) -> TaskSnapshotV1 {
    let mut task = task.clone();
    for event in events {
        task = world
            .store
            .append(&task.task_id, task.sequence, event)
            .unwrap();
    }
    task
}

fn reviewed(world: &World, task: &TaskSnapshotV1, review: Value) -> TaskSnapshotV1 {
    append(
        world,
        task,
        vec![
            TaskEventV1::TaskAdmitted,
            TaskEventV1::WorkspaceCreated {
                path: world.root.join("workspace").to_string_lossy().into_owned(),
            },
            TaskEventV1::StepStarted {
                step: "verify".into(),
            },
            TaskEventV1::ToolCompleted {
                step: "verify".into(),
                receipt: json!({}),
            },
            TaskEventV1::VerificationCompleted { passed: true },
            TaskEventV1::ApprovalRequested { review },
        ],
    )
}

fn seen(world: &World, task: &TaskSnapshotV1) -> Value {
    outcome(&world.store, task, &world.config)
}

fn part<'a>(record: &'a Value, kind: &str) -> &'a Value {
    record["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|part| part["kind"] == kind)
        .unwrap_or(&Value::Null)
}

#[test]
fn how_a_run_ended_what_it_recorded_and_what_it_left_are_three_answers() {
    let world = world();
    let task = submit(&world, "three-answers", false);
    let before = seen(&world, &task);
    assert_eq!(before["schema"], SCHEMA);
    assert_eq!(before["execution"]["result"], "not_started");
    assert_eq!(before["evidence"]["status"], "none_recorded");
    assert_eq!(part(&before, "task_scratch")["state"], "not_created");
    assert_eq!(before["reclaim"]["status"], "complete");
    assert_eq!(
        before["resources"].as_array().unwrap().len(),
        1,
        "no lane for this profile"
    );
    assert_eq!(
        (
            before["operations"]["approve"].clone(),
            before["operations"]["cancel"].clone()
        ),
        (json!(false), json!(true))
    );
    // Reviewed with its scratch reclaimed: finished for the reviewer, nothing left.
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let done = reviewed(
        &world,
        &task,
        json!({"closeout": {"schema": closeout::SCHEMA, "status": "reclaimed",
                            "reclaimed_allocated_bytes": 4096, "at_unix_ms": 10}}),
    );
    let after = seen(&world, &done);
    assert_eq!(after["execution"]["result"], "reviewed");
    assert_eq!(after["operations"]["approve"], true);
    let scratch = part(&after, "task_scratch");
    assert_eq!(
        (scratch["state"].clone(), scratch["record_source"].clone()),
        (json!("reclaimed"), json!("review"))
    );
    assert_eq!(scratch["reclaimed_allocated_bytes"], 4096);
    assert_eq!(after["reclaim"]["status"], "complete");
    // The record says reclaimed and an area is there: neither is believed.
    fs::create_dir(dir.join("workspace")).unwrap();
    let odd = seen(&world, &done);
    assert_eq!(
        part(&odd, "task_scratch")["state"],
        "record_disagrees_with_disk"
    );
    assert_eq!(
        part(&odd, "task_scratch")["areas_present"],
        json!(["workspace"])
    );
    assert_eq!(odd["reclaim"]["status"], "unknown");
    assert_eq!(
        odd["execution"]["result"], "reviewed",
        "the run's result is unchanged"
    );
}

/// Review of #179: what cannot be looked at is unknown, not gone.
#[test]
fn a_lane_or_record_that_cannot_be_read_is_unknown_not_absent() {
    let world = world();
    let task = submit(&world, "unreadable", true);
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let lanes = world.config.task_lanes_root.clone().unwrap();
    let lane_path = lanes.join(crate::canonical::lane_name(&task.task_id));
    fs::create_dir(&lane_path).unwrap();
    let done = reviewed(
        &world,
        &task,
        json!({"storage": {"closeout": {"schema": closeout::SCHEMA, "status": "reclaimed", "at_unix_ms": 10}},
               "verification": {"lane": {"workspace": lane_path, "lease": "released",
                                         "retire": {"status": "retired"}}}}),
    );
    // The lanes root still passes its own checks; its children cannot be looked at.
    fs::set_permissions(&lanes, fs::Permissions::from_mode(0o600)).unwrap();
    let blind = seen(&world, &done);
    fs::set_permissions(&lanes, fs::Permissions::from_mode(0o700)).unwrap();
    let lane = part(&blind, "task_lane");
    assert_eq!(lane["state"], "unknown", "{blind:#}");
    assert!(
        lane["reason"]
            .as_str()
            .unwrap()
            .starts_with("lane_presence_unreadable"),
        "{lane:#}"
    );
    assert_eq!(blind["reclaim"]["status"], "unknown");
    // A closeout record that is there but does not parse is not "no record".
    fs::remove_dir(&lane_path).unwrap();
    fs::write(dir.join(closeout::SIDECAR), b"{not json").unwrap();
    let broken = seen(&world, &done);
    assert_eq!(part(&broken, "task_scratch")["state"], "unknown");
    assert_eq!(
        part(&broken, "task_scratch")["reason"],
        "closeout.json_unreadable"
    );
    assert_eq!(broken["reclaim"]["status"], "unknown");
}

#[test]
fn a_reclaimed_scratch_and_a_kept_lane_are_one_partial_result() {
    let world = world();
    let task = submit(&world, "lane", true);
    let dir = world.store.task_dir(&task.task_id).unwrap();
    let lane_path = world
        .config
        .task_lanes_root
        .as_ref()
        .unwrap()
        .join(crate::canonical::lane_name(&task.task_id));
    let review = |retire: Value| {
        json!({"storage": {"closeout": {"schema": closeout::SCHEMA, "status": "reclaimed", "at_unix_ms": 10}},
               "verification": {"lane": {"workspace": lane_path, "lease": "released", "retire": retire}}})
    };
    // Verification retired the lane and the closeout reclaimed the scratch.
    let done = reviewed(
        &world,
        &task,
        review(json!({"status": "retired", "planned_allocated_bytes": 77})),
    );
    let all = seen(&world, &done);
    assert_eq!(all["resources"].as_array().unwrap().len(), 2);
    let lane = part(&all, "task_lane");
    assert_eq!(
        (
            lane["state"].clone(),
            lane["record_source"].clone(),
            lane["on_disk"].clone()
        ),
        (
            json!("retired"),
            json!("review_verification_lane"),
            json!(false)
        )
    );
    assert_eq!(
        lane["owner"]["lease_owner"],
        format!("kagiroi-task:{}", task.task_id)
    );
    assert_eq!(all["reclaim"]["status"], "complete");
    // The record says retired and the lane is there.
    fs::create_dir(&lane_path).unwrap();
    assert_eq!(
        part(&seen(&world, &done), "task_lane")["state"],
        "record_disagrees_with_disk"
    );
    assert_eq!(seen(&world, &done)["reclaim"]["status"], "unknown");
    // A later sweep kept the lane, with its reason: scratch reclaimed, lane kept.
    fs::write(
        dir.join("lane-sweep.json"),
        serde_json::to_vec(
            &json!({"schema": "kagiroi.task.lane_maintenance.v1", "status": "kept",
                                    "reason": "workspace_cold_store_present"}),
        )
        .unwrap(),
    )
    .unwrap();
    let partial = seen(&world, &done);
    let lane = part(&partial, "task_lane");
    assert_eq!(
        (lane["state"].clone(), lane["record_source"].clone()),
        (json!("kept"), json!("lane_sweep"))
    );
    assert_eq!(part(&partial, "task_scratch")["state"], "reclaimed");
    assert_eq!(partial["reclaim"]["status"], "partial");
    assert_eq!(
        partial["reclaim"]["reasons"],
        json!([{"kind": "task_lane", "state": "kept", "reason": "workspace_cold_store_present"}])
    );
    // Review of #179, fourth round (P2): the lane was kept, and now its path is
    // gone with no record of a retirement. That is not a completed reclaim.
    fs::remove_dir(&lane_path).unwrap();
    let gone = seen(&world, &done);
    let lane = part(&gone, "task_lane");
    assert_eq!(
        (
            lane["state"].clone(),
            lane["reason"].clone(),
            lane["on_disk"].clone()
        ),
        (
            json!("record_disagrees_with_disk"),
            json!("kept_record_but_lane_is_gone"),
            json!(false)
        )
    );
    assert_eq!(gone["reclaim"]["status"], "unknown");
    // A later sweep that did retire the lane says so, and that is read first.
    fs::write(
        dir.join("lane-sweep.json"),
        serde_json::to_vec(
            &json!({"schema": "kagiroi.task.lane_maintenance.v1", "status": "retired"}),
        )
        .unwrap(),
    )
    .unwrap();
    let swept = seen(&world, &done);
    assert_eq!(part(&swept, "task_lane")["state"], "retired");
    assert_eq!(swept["reclaim"]["status"], "complete");
    // Back to the kept lane for what follows.
    fs::create_dir(&lane_path).unwrap();
    fs::write(
        dir.join("lane-sweep.json"),
        serde_json::to_vec(
            &json!({"schema": "kagiroi.task.lane_maintenance.v1", "status": "kept",
                                    "reason": "workspace_cold_store_present"}),
        )
        .unwrap(),
    )
    .unwrap();
    // A lane whose end is unknown holds the whole Task, whatever the scratch says.
    // (An unfinished retirement is returned to the closeout, which records it;
    // the earlier completed sweep stays on disk and no longer counts.)
    closeout::write_sidecar(
        &dir,
        &json!({"schema": closeout::SCHEMA, "status": "held", "reason": "lane_maintenance_failed",
                "at_unix_ms": 30,
                "lane_retire": {"status": "held", "reason": "maintenance_completion_unknown",
                                "partial_effect_possible": true}}),
    )
    .unwrap();
    let held = seen(&world, &done);
    assert_eq!(held["reclaim"]["status"], "held");
    let lane = part(&held, "task_lane");
    assert_eq!(
        (
            lane["state"].clone(),
            lane["record_source"].clone(),
            lane["partial_effect_possible"].clone()
        ),
        (json!("held"), json!("closeout_lane_retire"), json!(true))
    );
    assert_eq!(part(&held, "task_scratch")["state"], "held");
    // Without a usable lanes root the lane is unknown, not absent.
    let blind = outcome(&world.store, &done, &RunnerConfig::default());
    assert_eq!(part(&blind, "task_lane")["state"], "unknown");
    assert_eq!(blind["reclaim"]["status"], "unknown");
}
