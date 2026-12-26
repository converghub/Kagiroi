use super::*;
use crate::{
    guard,
    native_guest::failure::tests::{self as failure, Exit},
};
use std::{fs, os::unix::fs::PermissionsExt};

fn command(projection: &Value) -> Vec<Vec<u8>> {
    [
        projection["xtask_path"].as_str().unwrap(),
        "--arch",
        "aarch64",
        "dawn-virgl-shared",
        "capture",
        "--workload-root",
        projection["workload_root"].as_str().unwrap(),
        "--manifest-sha256",
        projection["manifest_sha256"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap(),
        "--evidence-root",
        projection["evidence_root"].as_str().unwrap(),
    ]
    .map(|s| s.as_bytes().to_vec())
    .to_vec()
}
fn identity(active: &Active, pre: &Value, projection: &Value) -> evidence::FlightIdentity {
    evidence::FlightIdentity {
        action_id: active.action.clone(),
        invocation_digest: pre["invocation_digest"].as_str().unwrap().into(),
        semantic_env_digest: pre["semantic_env_digest"].as_str().unwrap().into(),
        execution_class: active.execution_class.clone(),
        worktree_identity: "3".repeat(64),
        scope_digest: "4".repeat(64),
        git_common_identity: "5".repeat(64),
        semantic_env_json: "{}".into(),
        source_before: active.generation.clone(),
        command: command(projection),
    }
}
fn args(active: &Active) -> evidence::ReceiptArgs {
    evidence::ReceiptArgs {
        role: "owner".into(),
        status: "awaiting_review".into(),
        blocked: true,
        reason: "stale_owner_process_exit".into(),
        exit_code: 78,
        epoch: active.epoch,
        owner_pid: active.pid,
        owner_nonce: active.nonce.clone(),
        source_after: active.generation.clone(),
        source_stable: false,
        child_path: String::new(),
        child_digest: String::new(),
        child_verified: false,
        wrapper_exit: None,
        owner_terminal_path: String::new(),
        owner_terminal_digest: String::new(),
        owner_adoption_snapshot_digest: String::new(),
        stale_recovered: true,
        wait_ms: 0,
    }
}
fn receipt(
    identity: &evidence::FlightIdentity,
    args: &evidence::ReceiptArgs,
    projection: &Value,
    runtime: &Value,
    failed: &Value,
    phase: Option<&evidence::PhaseTiming>,
    owner: &evidence::OwnerScope,
) -> Value {
    let mut wait = evidence::SchedulerWait::default();
    if args.wrapper_exit.is_some() {
        wait.wait_phase = "owner_terminal_publication_lock".into();
        wait.deadline_kind = "bounded_terminal_publication_transition".into();
    }
    let mut result = data::unique_json(&evidence::broker_receipt(
        identity,
        &evidence::CaptureJson::default(),
        &wait,
        &evidence::Timing::default(),
        owner,
        args,
        phase,
        &hostproc::now_utc(),
    ))
    .unwrap();
    // These are precisely the dedicated guest amendments to the canonical
    // broker renderer. The guest records remain explicitly synthetic.
    result["action_identity"]["qemu_guest_projection_digest"] =
        projection["projection_digest"].clone();
    result["action_identity"]["qemu_guest_projection_in_identity"] = json!(true);
    result["request_metadata"]["qemu_guest_contained_local_actual"] = runtime.clone();
    result["request_metadata"]["qemu_guest_consumer_failure"] = failed.clone();
    assert!(result.get("role").is_none());
    assert_eq!(result["execution"]["role"], "owner");
    result
}

/// The real Active renderer also uses broker_receipt for its result seed.
/// Keep that complete shape, rather than a hand-made owner-shaped fragment.
pub(crate) fn seed(active: &mut Active, pre: &Value, projection: &Value, root: &Path) {
    active.value["owner_repo_root"] = json!(root);
    active.value["result_seed"] = receipt(
        &identity(active, pre, projection),
        &args(active),
        projection,
        projection,
        &json!({"required":false,"contract":"not_applicable"}),
        None,
        &evidence::OwnerScope::default(),
    );
    active.payload = data::encode(&active.value);
    active.digest = fsio::sha256_label(&active.payload);
}

/// The controller's real supervised wait has already closed. Render the
/// broker and child fixtures through the production renderers, in a private
/// temporary repository. This does not claim the synthetic guest ran.
pub(crate) fn render(
    active: &Active,
    frozen: &Frozen,
    launch: &Launch,
    custody: Custody<'_>,
    deadline: u64,
) -> Value {
    let facts = custody.facts(frozen, launch, deadline).unwrap();
    let projection = launch.inputs().projection().json().unwrap();
    let identity = identity(active, &frozen.blob().json().unwrap(), &projection);
    let mut args = args(active);
    args.status = facts.status.into();
    args.blocked = facts.blocked;
    args.reason = facts.reason.into();
    args.exit_code = facts.verdict_exit;
    args.source_stable = true;
    args.stale_recovered = false;
    if facts.reason != "broker_interrupted" {
        let root = Path::new(active.value["owner_repo_root"].as_str().unwrap());
        let mut guard = guard::Guard::prepare(
            root,
            &root.join(".git"),
            &format!("broker-{}", &active.action[..16]),
        )
        .unwrap();
        assert!(guard.acquire());
        guard::write_evidence(
            &guard,
            &guard::EvidenceArgs {
                capture: &evidence::CaptureJson::default(),
                status: facts.status,
                blocked: facts.blocked,
                reason: facts.reason,
                exit_code: facts.verdict_exit,
                conflicts: "[]",
                stale_lock_pid: None,
                timed_out: facts.controller["timed_out"].as_bool().unwrap(),
                duration_secs: Some(0),
                timeout_secs: Some(5),
                timing: &guard::TimingV1::default(),
                wrapped_exit: Some(facts.controller["exit_code"].as_i64().unwrap() as i32),
                targets: &guard::Targets::default(),
                command: &identity.command,
            },
        )
        .unwrap();
        args.child_path = guard.evidence_path.to_string_lossy().into_owned();
        args.child_digest = fsio::sha256_label(&fs::read(&guard.evidence_path).unwrap())
            .strip_prefix("sha256:")
            .unwrap()
            .into();
        args.child_verified = true;
        args.wrapper_exit = Some(facts.verdict_exit);
        guard.release();
    }
    receipt(
        &identity,
        &args,
        &projection,
        &facts.runtime,
        &facts.failure,
        // The live owner renders its diagnostic phase timing; the seed has none.
        Some(&evidence::PhaseTiming::default()),
        // The owner lane names its docgen stage-publish receipt (Flight).
        &evidence::OwnerScope {
            docgen_stage_publish_path: Path::new(active.value["owner_repo_root"].as_str().unwrap())
                .join(".git/kagiroi/build-broker/flights")
                .join(&active.action)
                .join("docgen-stage-publish.json")
                .to_string_lossy()
                .into_owned(),
            ..Default::default()
        },
    )
}

#[test]
fn canonical_renderer_nonzero_timeout_and_signal_bind_distinct_wait_and_wrapper() {
    for kind in [Exit::Nonzero, Exit::Timeout, Exit::Signal] {
        let f = failure::fixture(kind);
        let failed = failure::publish(&f);
        let custody = Custody::Failed(&failed);
        let value = render(&f.active, &f.frozen, &f.launch, custody, f.deadline);
        let observed = Observed::open(
            &f.active,
            &f.frozen,
            &f.launch,
            &data::encode(&value),
            custody,
            f.deadline,
        )
        .unwrap();
        observed
            .check(&f.active, &f.frozen, &f.launch, custody, f.deadline)
            .unwrap();
        assert_eq!(observed.value, value);
        assert!(value.get("role").is_none());
        assert_eq!(value["execution"]["pid"], f.active.pid);
        if matches!(kind, Exit::Signal) {
            assert!(observed.child().is_none());
            assert!(value["execution"]["wrapper_exit_code"].is_null());
            assert_eq!(
                failed.blob().json().unwrap()["controller"]["exit_code"],
                f.run.exit_code
            );
            assert_eq!(
                value["execution"]["exit_code"],
                crate::signals::exit_code(f.run.interrupted_by.unwrap())
            );
        } else {
            let child = observed.child().unwrap().json().unwrap();
            assert_eq!(
                child["execution_v1"]["wrapped_command_exit_code"],
                f.run.exit_code
            );
            assert_eq!(
                child["execution_v1"]["wrapper_exit_code"],
                failed.exit_code()
            );
        }
    }
}

#[test]
fn result_role_wrapper_identity_and_missing_child_mutations_are_rejected() {
    let f = failure::fixture(Exit::Nonzero);
    let failed = failure::publish(&f);
    let custody = Custody::Failed(&failed);
    let original = render(&f.active, &f.frozen, &f.launch, custody, f.deadline);
    for case in 0..20 {
        let mut value = original.clone();
        match case {
            0 => value["role"] = json!("owner"),
            1 => value["execution"]["role"] = json!("joiner"),
            2 => value["execution"]["pid"] = json!(f.active.pid + 1),
            3 => value["execution"]["wrapper_exit_code"] = Value::Null,
            4 => value["execution"]["wrapper_exit_code"] = json!(0),
            5 => value["child_receipt"] = json!({"path":"","digest":"","verified":false}),
            6 => value["child_receipt"]["verified"] = json!(false),
            7 => value["child_receipt"]["digest"] = json!("0".repeat(64)),
            8 => value["source_generation"]["after"] = json!("1".repeat(64)),
            9 => value["source_generation"]["stable"] = json!(false),
            10 => value["unknown"] = json!(true),
            11 => value["command"][4] = json!("build"),
            12 => {
                value["child_receipt"]["path"] = json!(format!(
                    "{}/../{}",
                    Path::new(original["child_receipt"]["path"].as_str().unwrap())
                        .parent()
                        .unwrap()
                        .display(),
                    Path::new(original["child_receipt"]["path"].as_str().unwrap())
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                ))
            }
            13 => {
                value
                    .as_object_mut()
                    .unwrap()
                    .remove("remote_ops_exact_consumer");
            }
            14 => value["request_metadata"]["semantic_env"] = json!({"foreign":true}),
            // The docgen stage receipt name is bound to this exact action.
            15 => value["docgen_stage_publish"]["path"] = json!(""),
            16 => value["docgen_stage_publish"]["status"] = json!("published"),
            17 => value["docgen_stage_publish"]["digest"] = json!("0".repeat(64)),
            18 => {
                value["docgen_stage_publish"]["path"] = json!(
                    original["docgen_stage_publish"]["path"]
                        .as_str()
                        .unwrap()
                        .replace(&f.active.action, &"0".repeat(64))
                )
            }
            19 => value["docgen_stage_publish"]["extra"] = json!(true),
            _ => unreachable!(),
        }
        assert!(
            Observed::open(
                &f.active,
                &f.frozen,
                &f.launch,
                &data::encode(&value),
                custody,
                f.deadline
            )
            .is_err(),
            "case {case}"
        );
    }
}

#[test]
fn rehashed_child_must_bind_actual_wait_scope_owner_and_original_command() {
    let f = failure::fixture(Exit::Nonzero);
    let failed = failure::publish(&f);
    let custody = Custody::Failed(&failed);
    let original = render(&f.active, &f.frozen, &f.launch, custody, f.deadline);
    let path = Path::new(original["child_receipt"]["path"].as_str().unwrap());
    let child = data::unique_json(&fs::read(path).unwrap()).unwrap();
    for case in 0..8 {
        let mut child = child.clone();
        match case {
            0 => child["execution_v1"]["wrapped_command_exit_code"] = json!(0),
            1 => child["execution_v1"]["wrapper_exit_code"] = json!(0),
            2 => child["scope"] = json!("broker-foreign"),
            3 => child["pid"] = json!(f.active.pid + 1),
            4 => child["command"][4] = json!("build"),
            5 => child["timed_out"] = json!(true),
            6 => child["captured_stdout_v1"]["required"] = json!(true),
            7 => child["timing_v1"]["host_suspended"] = json!(true),
            _ => unreachable!(),
        }
        let bytes = data::encode(&child);
        fs::write(path, &bytes).unwrap();
        let mut value = original.clone();
        value["child_receipt"]["digest"] =
            json!(fsio::sha256_label(&bytes).strip_prefix("sha256:").unwrap());
        assert!(
            Observed::open(
                &f.active,
                &f.frozen,
                &f.launch,
                &data::encode(&value),
                custody,
                f.deadline
            )
            .is_err(),
            "case {case}"
        );
    }
}

#[test]
fn original_child_identity_is_held_and_a_failed_check_never_rebases() {
    let f = failure::fixture(Exit::Nonzero);
    let failed = failure::publish(&f);
    let custody = Custody::Failed(&failed);
    let value = render(&f.active, &f.frozen, &f.launch, custody, f.deadline);
    let observed = Observed::open(
        &f.active,
        &f.frozen,
        &f.launch,
        &data::encode(&value),
        custody,
        f.deadline,
    )
    .unwrap();
    let child = observed.child().unwrap();
    let kept = child.path.with_extension("kept");
    fs::rename(&child.path, &kept).unwrap();
    fs::write(&child.path, &child.bytes).unwrap();
    fs::set_permissions(&child.path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        observed
            .check(&f.active, &f.frozen, &f.launch, custody, f.deadline)
            .is_err()
    );
    fs::rename(&kept, &child.path).unwrap();
    assert!(
        observed
            .check(&f.active, &f.frozen, &f.launch, custody, f.deadline)
            .is_err()
    );
}

#[test]
fn managed_signal_cannot_claim_a_wrapper_or_fabricated_child_reference() {
    let f = failure::fixture(Exit::Signal);
    let failed = failure::publish(&f);
    let custody = Custody::Failed(&failed);
    let original = render(&f.active, &f.frozen, &f.launch, custody, f.deadline);
    for case in 0..4 {
        let mut value = original.clone();
        match case {
            0 => value["execution"]["wrapper_exit_code"] = json!(f.run.exit_code),
            1 => value["child_receipt"]["path"] = json!("/never-read/foreign.json"),
            2 => value["child_receipt"]["verified"] = json!(true),
            3 => value["execution"]["exit_code"] = json!(0),
            _ => unreachable!(),
        }
        assert!(
            Observed::open(
                &f.active,
                &f.frozen,
                &f.launch,
                &data::encode(&value),
                custody,
                f.deadline
            )
            .is_err()
        );
    }
}
