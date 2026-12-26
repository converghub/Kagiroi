use super::*;
use crate::native_guest::prebound;
use crate::native_guest::workload::Qemu;
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, path::PathBuf, sync::atomic::AtomicI32};

fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn with_context<T>(owner: &Path, f: impl FnOnce(&Context<'_>) -> T) -> T {
    let birth = hostproc::observe_detail(std::process::id() as i32).unwrap();
    f(&Context {
        owner_root: owner,
        action: &"a".repeat(64),
        epoch: 1,
        nonce: &"b".repeat(64),
        birth: &birth,
        source: &"d".repeat(64),
        invocation: &"e".repeat(64),
        semantic: &label('f'),
        policy_digest: &label('1'),
    })
}

fn fixture() -> (tempfile::TempDir, Prepared, Active) {
    fixture_with_projection(|_| json!({"schema":"synthetic.byte-custody-only"}))
}

fn fixture_with_projection(
    projection: impl FnOnce(&Path) -> Value,
) -> (tempfile::TempDir, Prepared, Active) {
    let (temporary, mut active, _) = prebound::fixture();
    let root = fs::canonicalize(temporary.path()).unwrap();
    let owner = root.join("fresh-owner");
    fs::DirBuilder::new().mode(0o700).create(&owner).unwrap();
    let projection = projection(&root);
    let prepared = with_context(&owner, |context| {
        Prepared::publish(
            context,
            Workload::QemuHvf(Qemu::DawnVirglShared),
            &projection,
            &mut || Ok(()),
        )
        .unwrap()
    });
    let birth = hostproc::observe_detail(std::process::id() as i32).unwrap();
    active.pid = i64::from(birth.pid);
    active.identity = birth.start_token.strip_prefix("sha256:").unwrap().into();
    active.owner_evidence_root = owner.clone();
    active.value["process_custody"] = json!({"required":true,
        "prebound_path":prebound::path(&owner), "terminal_path":prebound::terminal_path(&owner),
        "prebound_digest":prepared.prebound_digest()});
    active.payload = data::encode(&active.value);
    active.digest = fsio::sha256_label(&active.payload);
    (temporary, prepared, active)
}

/// The host controller really runs behind the signed exec gate; guest runtime
/// data is explicitly synthetic. These are schema/custody negative tests and
/// cannot substitute for a real QEMU capture or release proof.
struct SyntheticGuest {
    _temporary: tempfile::TempDir,
    prepared: Prepared,
    original: Active,
    frozen: Frozen,
    launch: launch::Launch,
    run: supervise::Supervised,
    runtime: crate::native_guest::guest_evidence::Runtime,
    raw_runtime: PathBuf,
    deadline: u64,
}

fn synthetic_guest() -> SyntheticGuest {
    use crate::native_guest::{qemu_profile, qemu_runtime};
    let selected = qemu_profile::tests::SELECTED;
    let (temporary, mut prepared, mut active) = fixture_with_projection(|root| {
        let output = root.join("runtime");
        fs::create_dir(&output).unwrap();
        let mut value = qemu_profile::tests::fixture(selected);
        value["evidence_root"] = json!(output);
        value["source_generation"] = json!(label('d'));
        value.as_object_mut().unwrap().remove("projection_digest");
        value["projection_digest"] = json!(selected.digest(&value, false));
        value
    });
    let pre = data::Blob::read(
        &prebound::path(&active.owner_evidence_root),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )
    .unwrap()
    .json()
    .unwrap();
    let projection = data::Blob::read(
        &prebound::directory(&active.owner_evidence_root).join("projection.json"),
        fsio::MAX_RECEIPT_BYTES,
        Some(0o600),
    )
    .unwrap()
    .json()
    .unwrap();
    crate::native_guest::observed_result::tests::seed(
        &mut active,
        &pre,
        &projection,
        &fs::canonicalize(temporary.path()).unwrap(),
    );
    let frozen = prepared.bind(&active).unwrap();
    let resources = prepared.resources(&frozen).unwrap();
    let mut launched = None;
    let spawn = supervise::Spawn {
        argv: vec![b"/usr/bin/true".to_vec()],
        env: vec![],
        cwd: active.owner_evidence_root.clone(),
        timeout_secs: Some(5),
        stdout: None,
    };
    let run = supervise::run(&spawn, &AtomicI32::new(0), |birth| {
        launched = Some(prepared.launch(&frozen, birth, &resources, || Ok(()))?);
        Ok(())
    });
    assert_eq!(run.exit_code, 0);
    assert!(run.cleanup_complete());
    let launch = launched.unwrap();
    let projection = launch.inputs().projection().json().unwrap();
    let raw_runtime =
        Path::new(projection["evidence_root"].as_str().unwrap()).join("guest-terminal.json");
    let receipt = qemu_runtime::tests::receipt(selected, &projection, &label('a'));
    qemu_runtime::tests::write_capture(raw_runtime.parent().unwrap(), &receipt);
    let deadline = hostproc::monotonic_ms() + 10_000;
    let runtime = crate::native_guest::guest_evidence::Runtime::Qemu(
        qemu_runtime::Runtime::open(
            selected,
            &projection,
            &"d".repeat(64),
            &label('a'),
            &mut crate::protected_assets::Reader::default(),
            deadline,
        )
        .unwrap(),
    );
    SyntheticGuest {
        _temporary: temporary,
        prepared,
        original: active,
        frozen,
        launch,
        run,
        runtime,
        raw_runtime,
        deadline,
    }
}

fn synthetic_closed_owner() -> SyntheticGuest {
    use crate::native_guest::{diagnostic, terminal};
    use crate::{docgen, evidence};
    let f = synthetic_guest();
    let successful =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            f.prepared.check()
        })
        .unwrap();
    let result = crate::native_guest::observed_result::tests::render(
        &f.original,
        &f.frozen,
        &f.launch,
        crate::native_guest::observed_result::Custody::Successful(&successful),
        f.deadline,
    );
    let owner = f.frozen.owner();
    let publish = |stem: &str, bytes: &[u8]| {
        f.prepared
            .publications()
            .publish(owner, stem, bytes, &mut || f.prepared.check())
            .unwrap()
    };
    let result_digest = publish("result", &data::encode(&result));
    let publication = evidence::publication(&evidence::Publication {
        snapshot: None,
        action_id: &f.original.action,
        source_generation: &f.original.generation,
        epoch: f.original.epoch,
        nonce: &f.original.nonce,
        result_path: &owner.join("result.json").to_string_lossy(),
        result_digest_hex: result_digest.strip_prefix("sha256:").unwrap(),
        terminal_path: &owner.join("terminal.json").to_string_lossy(),
        transition: &docgen::Evidence::default().transition,
    });
    let publication_digest = publish("publication", &publication);
    let diagnostic = diagnostic::render(&f.frozen, &f.launch, &successful, f.deadline).unwrap();
    let diagnostic_digest = publish("native-same-posix-session-diagnostic", &diagnostic);
    let terminal = evidence::owner_terminal(&evidence::OwnerTerminal {
        snapshot: None,
        capture_references: None,
        action_id: &f.original.action,
        source_generation: &f.original.generation,
        epoch: f.original.epoch,
        nonce: &f.original.nonce,
        result_path: &owner.join("result.json").to_string_lossy(),
        result_digest: &result_digest,
        publication_path: &owner.join("publication.json").to_string_lossy(),
        publication_digest: &publication_digest,
        diagnostics: vec![(
            owner
                .join("native-same-posix-session-diagnostic.json")
                .to_string_lossy()
                .into_owned(),
            diagnostic_digest,
        )],
        custody_terminal_path: &successful.blob().path.to_string_lossy(),
        custody_terminal_digest: &successful.blob().digest,
        status: "done",
        blocked: false,
        reason: "not_applicable",
        exit_code: 0,
    });
    publish("terminal", &terminal);
    f
}

pub(super) fn with_result_only_owner<T>(read: impl FnOnce(&Active) -> T) -> T {
    use crate::native_guest::terminal;
    let f = synthetic_guest();
    let successful =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            f.prepared.check()
        })
        .unwrap();
    let result = crate::native_guest::observed_result::tests::render(
        &f.original,
        &f.frozen,
        &f.launch,
        crate::native_guest::observed_result::Custody::Successful(&successful),
        f.deadline,
    );
    f.prepared
        .publications()
        .publish(
            f.frozen.owner(),
            "result",
            &data::encode(&result),
            &mut || f.prepared.check(),
        )
        .unwrap();
    read(&f.original)
}

pub(super) fn with_closed_owner<T>(read: impl FnOnce(&Active) -> T) -> T {
    let fixture = synthetic_closed_owner();
    read(&fixture.original)
}

#[test]
fn guest_owner_chain_keeps_signed_publications_and_rejects_byte_identical_replacement() {
    use crate::native_guest::owner_success::Chain;
    let f = synthetic_closed_owner();
    let chain = Chain::open(&f.original, f.deadline).unwrap();
    chain.check(f.deadline).unwrap();
    let result = chain.result().json().unwrap();
    assert!(result.get("role").is_none());
    assert_eq!(result["execution"]["role"], "owner");
    assert_eq!(result["execution"]["wrapper_exit_code"], 0);
    assert_eq!(result["child_receipt"]["verified"], true);
    assert_eq!(chain.runtime(), f.runtime.value());
    assert_eq!(
        chain.terminal().json().unwrap()["verdict"]["status"],
        "done"
    );
    let path = chain.result().path.clone();
    let replacement = path.with_file_name("replacement.json");
    fs::write(&replacement, &chain.result().bytes).unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(replacement, path).unwrap();
    assert!(chain.check(f.deadline).is_err());
    assert!(Chain::open(&f.original, f.deadline).is_err());
}

#[test]
fn guest_success_does_not_replace_a_different_original_broker_verdict() {
    use crate::native_guest::{
        observed_result::{Custody, Observed},
        terminal::Successful,
    };
    let f = synthetic_closed_owner();
    let successful = Successful::read(&f.frozen, &f.launch, f.deadline).unwrap();
    let original =
        data::unique_json(&fs::read(f.frozen.owner().join("result.json")).unwrap()).unwrap();
    for reason in [
        "host_clock_discontinuity",
        "host_suspended_during_wrapped_command",
        "source_generation_changed_before_publish",
    ] {
        let mut result = original.clone();
        result["status"] = json!("awaiting_review");
        result["blocked"] = json!(true);
        result["blocking_reason"] = json!(reason);
        result["execution"]["exit_code"] =
            json!(if reason == "source_generation_changed_before_publish" {
                78
            } else {
                76
            });
        if reason == "source_generation_changed_before_publish" {
            result["source_generation"]["after"] = json!("9".repeat(64));
            result["source_generation"]["unchanged"] = json!(false);
            result["source_generation"]["stable"] = json!(false);
            result["source_generation"]["continuity_accepted"] = json!(false);
        }
        let bytes = data::encode(&result);
        assert!(
            Observed::open(
                &f.original,
                &f.frozen,
                &f.launch,
                &bytes,
                Custody::Successful(&successful),
                f.deadline
            )
            .is_err()
        );
        assert_eq!(
            data::encode(&result),
            bytes,
            "no success/source synthesis for {reason}"
        );
    }
    // Same successful custody remains readable; no mixed-verdict rejection
    // repairs or destroys its original runtime/publication records.
    successful.check(&f.frozen, &f.launch, f.deadline).unwrap();
}

#[test]
fn a_successful_result_holds_its_original_child_receipt_between_checks() {
    use crate::native_guest::owner_success::Chain;
    let f = synthetic_closed_owner();
    let chain = Chain::open(&f.original, f.deadline).unwrap();
    let result = chain.result().json().unwrap();
    let child = Path::new(result["child_receipt"]["path"].as_str().unwrap());
    let bytes = fs::read(child).unwrap();
    let replacement = child.with_extension("replacement");
    fs::write(&replacement, &bytes).unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&replacement, child).unwrap();
    assert!(chain.check(f.deadline).is_err());
    assert_eq!(fs::read(child).unwrap(), bytes);
}

#[test]
fn guest_owner_chain_rejects_rebound_result_claims_and_partial_owner_frontiers() {
    use crate::native_guest::owner_success::Chain;
    for case in 0..13 {
        let f = synthetic_closed_owner();
        let owner = f.frozen.owner();
        let mut result = data::unique_json(&fs::read(owner.join("result.json")).unwrap()).unwrap();
        match case {
            0 => result["action_identity"]["qemu_guest_projection_digest"] = json!(label('9')),
            1 => {
                result["request_metadata"]["qemu_guest_contained_local_actual"] =
                    json!({"required":false})
            }
            2 => result["source_generation"]["after"] = json!("9".repeat(64)),
            3 => result["command"][4] = json!("build"),
            4 => result["secret_authority"]["present"] = json!(true),
            5 => result["acceptance_eligible"] = json!(true),
            6 => result["captured_stdout_v1"]["required"] = json!(true),
            7 => result["lease"]["owner_pid"] = json!(f.original.pid + 1),
            8 => result["role"] = json!("owner"),
            9 => result["execution"]["role"] = json!("joiner"),
            10 => result["execution"]["wrapper_exit_code"] = Value::Null,
            11 => result["child_receipt"]["verified"] = json!(false),
            12 => result["child_receipt"] = json!({"path":"","digest":"","verified":false}),
            _ => unreachable!(),
        }
        let bytes = data::encode(&result);
        fs::write(owner.join("result.json"), &bytes).unwrap();
        let mut publication =
            data::unique_json(&fs::read(owner.join("publication.json")).unwrap()).unwrap();
        publication["result_digest"] = json!(fsio::sha256_label(&bytes));
        let publication = data::encode(&publication);
        fs::write(owner.join("publication.json"), &publication).unwrap();
        let mut terminal =
            data::unique_json(&fs::read(owner.join("terminal.json")).unwrap()).unwrap();
        terminal["owner_artifacts"]["result_digest"] = json!(fsio::sha256_label(&bytes));
        terminal["owner_artifacts"]["publication_digest"] = json!(fsio::sha256_label(&publication));
        fs::write(owner.join("terminal.json"), data::encode(&terminal)).unwrap();
        assert!(Chain::open(&f.original, f.deadline).is_err(), "case {case}");
    }
    let f = synthetic_closed_owner();
    let chain = Chain::open(&f.original, f.deadline).unwrap();
    fs::write(f.frozen.owner().join(".terminal.stage.json"), b"partial").unwrap();
    assert!(chain.check(f.deadline).is_err());
}

#[test]
fn a_guest_success_binds_both_the_controller_wait_and_original_runtime_objects() {
    use crate::native_guest::terminal::{self, Successful};
    let f = synthetic_guest();
    let terminal =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            f.prepared.check()
        })
        .unwrap();
    let value = terminal.blob().json().unwrap();
    assert_eq!(value["controller"]["pid"], f.run.pid);
    assert_eq!(value["runtime_references"], json!(f.runtime.bindings()));
    for flag in [
        "acceptance_eligible",
        "release_proof",
        "direct_merge",
        "host_descendant_containment_claim",
    ] {
        assert_eq!(value[flag], false);
    }
    assert!(Successful::read(&f.frozen, &f.launch, f.deadline).is_ok());
    let replacement = f.raw_runtime.with_file_name("replacement.json");
    fs::write(&replacement, fs::read(&f.raw_runtime).unwrap()).unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(replacement, &f.raw_runtime).unwrap();
    assert!(terminal.check(&f.frozen, &f.launch, f.deadline).is_err());
    assert!(
        Successful::read(&f.frozen, &f.launch, f.deadline).is_err(),
        "a fresh reader cannot replace sealed runtime identities"
    );
}

#[test]
fn qemu_diagnostic_keeps_host_and_guest_scopes_and_original_signed_inode() {
    use crate::native_guest::{diagnostic, terminal};
    let f = synthetic_guest();
    let successful =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            f.prepared.check()
        })
        .unwrap();
    let bytes = diagnostic::render(&f.frozen, &f.launch, &successful, f.deadline).unwrap();
    let value = data::unique_json(&bytes).unwrap();
    assert_eq!(value["containment_scope"], "same_posix_session");
    assert_eq!(value["descendant_lifetime_complete"], false);
    assert_eq!(
        value["guest_workload_containment"],
        *successful.runtime().value()
    );
    assert_eq!(
        value["process_custody_terminal_digest"],
        successful.blob().digest
    );
    assert_eq!(value["execution_class"], "qemu-guest-contained");
    for key in [
        "acceptance_eligible",
        "local_acceptance_eligible",
        "governed_conversion_input_eligible",
        "release_proof",
    ] {
        assert_eq!(value[key], false, "{key}");
    }
    f.prepared
        .publications()
        .publish(
            f.frozen.owner(),
            "native-same-posix-session-diagnostic",
            &bytes,
            &mut || f.prepared.check(),
        )
        .unwrap();
    let observed =
        diagnostic::Observed::open(&f.frozen, &f.launch, &successful, f.deadline).unwrap();
    let original = observed.blob().identity.clone();
    observed
        .check(&f.frozen, &f.launch, &successful, f.deadline)
        .unwrap();
    assert_eq!(observed.blob().identity, original);
    let replacement = f.frozen.owner().join("same-bytes-new-inode.json");
    fs::write(&replacement, &bytes).unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(&replacement, &observed.blob().path).unwrap();
    assert!(
        observed
            .check(&f.frozen, &f.launch, &successful, f.deadline)
            .is_err()
    );
    assert!(diagnostic::Observed::open(&f.frozen, &f.launch, &successful, f.deadline).is_err());
}

#[test]
fn guest_diagnostic_rejects_scope_promotion_partial_publication_and_runtime_replacement() {
    use crate::native_guest::{diagnostic, terminal};
    let f = synthetic_guest();
    let successful =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            f.prepared.check()
        })
        .unwrap();
    let bytes = diagnostic::render(&f.frozen, &f.launch, &successful, f.deadline).unwrap();
    f.prepared
        .publications()
        .publish(
            f.frozen.owner(),
            "native-same-posix-session-diagnostic",
            &bytes,
            &mut || f.prepared.check(),
        )
        .unwrap();
    let path = f
        .frozen
        .owner()
        .join("native-same-posix-session-diagnostic.json");
    for case in 0..8 {
        let mut value = data::unique_json(&bytes).unwrap();
        match case {
            0 => value["acceptance_eligible"] = json!(true),
            1 => value["execution_class"] = json!("authority-free-local-diagnostic"),
            2 => value["containment_scope"] = json!("host_descendants"),
            3 => value["guest_workload_containment"] = json!({"required": false}),
            4 => value["guest_workload_containment"]["source_generation"] = json!(label('9')),
            5 => value["process_custody_terminal_digest"] = json!(label('9')),
            6 => value["descendant_lifetime_complete"] = json!(true),
            7 => value["unknown"] = json!(false),
            _ => unreachable!(),
        }
        fs::write(&path, data::encode(&value)).unwrap();
        assert!(
            diagnostic::Observed::open(&f.frozen, &f.launch, &successful, f.deadline).is_err(),
            "case {case}"
        );
    }
    fs::write(&path, &bytes).unwrap();
    let observed =
        diagnostic::Observed::open(&f.frozen, &f.launch, &successful, f.deadline).unwrap();
    let stage = f
        .frozen
        .owner()
        .join(".native-same-posix-session-diagnostic.stage.json");
    fs::write(&stage, b"partial").unwrap();
    assert!(
        observed
            .check(&f.frozen, &f.launch, &successful, f.deadline)
            .is_err()
    );
    fs::remove_file(stage).unwrap();
    let runtime_replacement = f.raw_runtime.with_file_name("replacement.json");
    fs::write(&runtime_replacement, fs::read(&f.raw_runtime).unwrap()).unwrap();
    fs::set_permissions(&runtime_replacement, fs::Permissions::from_mode(0o600)).unwrap();
    fs::rename(runtime_replacement, &f.raw_runtime).unwrap();
    assert!(
        observed
            .check(&f.frozen, &f.launch, &successful, f.deadline)
            .is_err()
    );
    assert!(diagnostic::Observed::open(&f.frozen, &f.launch, &successful, f.deadline).is_err());
}

#[test]
fn timeout_signal_nonzero_unknown_wait_and_missing_runtime_cannot_create_guest_success() {
    use crate::native_guest::terminal;
    let f = synthetic_guest();
    for change in 0..10 {
        let mut run = f.run.clone();
        match change {
            0 => run.exit_code = 1,
            1 => run.timed_out = true,
            2 => run.interrupted_by = Some(libc::SIGTERM),
            3 => run.exited = None,
            4 => run.cleanup_error = Some("unknown".into()),
            5 => run.surviving_members.push(run.pid),
            6 => run.pid += 1,
            7 => run.start_token = label('0'),
            8 => run.spawned = false,
            9 => run.spawn_error = Some("unobserved".into()),
            _ => unreachable!(),
        }
        assert!(
            terminal::publish_success(
                &f.frozen,
                &f.launch,
                &run,
                &f.runtime,
                f.deadline,
                || Ok(())
            )
            .is_err(),
            "{change}"
        );
        assert!(!prebound::terminal_path(f.frozen.owner()).exists());
    }
    fs::rename(
        &f.raw_runtime,
        f.raw_runtime.with_file_name("retained-original.json"),
    )
    .unwrap();
    assert!(
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || Ok(
            ()
        ))
        .is_err()
    );
    assert!(!prebound::terminal_path(f.frozen.owner()).exists());
}

#[test]
fn a_late_runtime_replacement_preserves_the_partial_terminal_and_never_returns_success() {
    use crate::native_guest::terminal::{self, Successful};
    let f = synthetic_guest();
    let mut calls = 0;
    let result =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            calls += 1;
            if calls == 3 {
                let replacement = f.raw_runtime.with_file_name("replacement.json");
                fs::write(&replacement, fs::read(&f.raw_runtime)?)?;
                fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600))?;
                fs::rename(replacement, &f.raw_runtime)?;
            }
            Ok(())
        });
    assert!(result.is_err());
    assert_eq!(calls, 3);
    assert!(prebound::terminal_path(f.frozen.owner()).exists());
    assert!(Successful::read(&f.frozen, &f.launch, f.deadline).is_err());
    assert!(
        !f.frozen.owner().join("terminal.json").exists(),
        "no complete owner terminal is published by this component"
    );
}

#[test]
fn unknown_fields_or_partial_publication_are_not_a_guest_terminal() {
    use crate::native_guest::terminal::{self, Successful};
    let f = synthetic_guest();
    let terminal =
        terminal::publish_success(&f.frozen, &f.launch, &f.run, &f.runtime, f.deadline, || {
            Ok(())
        })
        .unwrap();
    let path = terminal.blob().path.clone();
    let mut value = terminal.blob().json().unwrap();
    value["unexpected"] = json!(true);
    fs::write(&path, data::encode(&value)).unwrap();
    assert!(Successful::read(&f.frozen, &f.launch, f.deadline).is_err());
    fs::write(&path, &terminal.blob().bytes).unwrap();
    fs::write(
        prebound::directory(f.frozen.owner()).join(".terminal.stage.json"),
        b"partial",
    )
    .unwrap();
    assert!(Successful::read(&f.frozen, &f.launch, f.deadline).is_err());
}

#[test]
fn fresh_preparation_binds_original_bytes_and_only_guest_resources() {
    let (_temporary, prepared, active) = fixture();
    let frozen = prepared.bind(&active).unwrap();
    assert_eq!(frozen.workload(), Workload::QemuHvf(Qemu::DawnVirglShared));
    assert!(prepared.check().is_ok());
    let resources = prepared.resources(&frozen).unwrap();
    assert!(resources.observe_custody_inputs(&frozen).is_ok());
    assert!(
        crate::native_resources::Resources::from_value(&resources.value(), frozen.owner()).is_err()
    );
    assert!(
        crate::native_launch::read_prebound(
            frozen.owner(),
            &active.action,
            active.epoch,
            &active.nonce
        )
        .is_err()
    );
    assert!(!prebound::launch_path(frozen.owner()).exists());
    assert!(!prebound::terminal_path(frozen.owner()).exists());
}

#[test]
fn byte_identical_replacement_never_rebaselines_preparation() {
    for target in ["prebound.json", "projection.json"] {
        let (_temporary, prepared, active) = fixture();
        let directory = prebound::directory(&active.owner_evidence_root);
        let path = directory.join(target);
        let bytes = fs::read(&path).unwrap();
        let replacement = directory.join("replacement.json");
        fs::write(&replacement, &bytes).unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600)).unwrap();
        fs::rename(&replacement, &path).unwrap();
        assert!(prepared.check().is_err(), "{target}");
        assert!(prepared.bind(&active).is_err(), "{target}");
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn every_preparation_frontier_preserves_partial_records_without_retry() {
    for stop in 1..=4 {
        let temporary = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temporary.path()).unwrap();
        let mut calls = 0;
        let result = with_context(&owner, |context| {
            Prepared::publish(
                context,
                Workload::QemuHvf(Qemu::DawnVirglShared),
                &json!({"schema":"synthetic.byte-custody-only"}),
                &mut || {
                    calls += 1;
                    if calls == stop {
                        Err(invalid())
                    } else {
                        Ok(())
                    }
                },
            )
        });
        assert!(result.is_err());
        assert_eq!(calls, stop);
        let directory = prebound::directory(&owner);
        if stop <= 2 {
            assert!(!directory.exists());
        } else {
            let projection = directory.join("projection.json");
            let original = data::Blob::read(&projection, 4096, Some(0o600)).unwrap();
            assert_eq!(prebound::path(&owner).exists(), stop == 4);
            assert!(
                with_context(&owner, |context| Prepared::publish(
                    context,
                    Workload::QemuHvf(Qemu::DawnVirglShared),
                    &json!({"different":"retry"}),
                    &mut || Ok(())
                ))
                .is_err()
            );
            assert!(original.unchanged());
        }
        assert!(!prebound::launch_path(&owner).exists());
        assert!(!prebound::terminal_path(&owner).exists());
    }
}

#[test]
fn an_invalid_owner_context_does_not_create_a_directory() {
    for change in 0..3 {
        let temporary = tempfile::tempdir().unwrap();
        let owner = fs::canonicalize(temporary.path()).unwrap();
        with_context(&owner, |original| {
            let mut birth = original.birth.clone();
            if change == 0 {
                birth.start_token = label('0');
            }
            let context = Context {
                birth: &birth,
                epoch: if change == 1 { 0 } else { 1 },
                semantic: if change == 2 {
                    "unknown"
                } else {
                    original.semantic
                },
                ..*original
            };
            assert!(
                Prepared::publish(
                    &context,
                    Workload::QemuHvf(Qemu::DawnVirglShared),
                    &json!({}),
                    &mut || Ok(())
                )
                .is_err()
            );
        });
        assert!(!prebound::directory(&owner).exists());
    }
}

#[test]
fn an_actual_gated_child_uses_the_prepared_guest_key_and_original_reservations() {
    let (_temporary, mut prepared, active) = fixture();
    let frozen = prepared.bind(&active).unwrap();
    let resources = prepared.resources(&frozen).unwrap();
    let spawn = supervise::Spawn {
        argv: vec![b"/usr/bin/true".to_vec()],
        env: vec![],
        cwd: active.owner_evidence_root.clone(),
        timeout_secs: Some(5),
        stdout: None,
    };
    let mut signed = None;
    let result = supervise::run(&spawn, &AtomicI32::new(0), |birth| {
        signed = Some(prepared.launch(&frozen, birth, &resources, || Ok(()))?);
        Ok(())
    });
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(result.cleanup_complete());
    let launch = signed.unwrap();
    assert!(launch.unchanged(&frozen));
    assert_eq!(launch.birth().pid, result.pid);
    assert!(prepared.check().is_ok());
    assert!(
        !prebound::terminal_path(frozen.owner()).exists(),
        "host child cleanup is not guest closure"
    );
}

#[test]
fn replacement_in_launch_fences_never_executes_or_regrants_the_owned_child() {
    for target in ["projection.json", "prebound.json"] {
        // First caller fence, and the final fence after a signed launch was
        // published. Both must leave the actual workload behind its exec gate.
        for replace_at in [1, 2, 3] {
            let (_temporary, mut prepared, active) = fixture();
            let frozen = prepared.bind(&active).unwrap();
            let resources = prepared.resources(&frozen).unwrap();
            let sentinel = active.owner_evidence_root.join("must-not-execute");
            let spawn = supervise::Spawn {
                argv: vec![
                    b"/usr/bin/touch".to_vec(),
                    sentinel.as_os_str().as_encoded_bytes().to_vec(),
                ],
                env: vec![],
                cwd: active.owner_evidence_root.clone(),
                timeout_secs: Some(5),
                stdout: None,
            };
            let path = prebound::directory(frozen.owner()).join(target);
            let bytes = fs::read(&path).unwrap();
            let mut calls = 0;
            let result = supervise::run(&spawn, &AtomicI32::new(0), |birth| {
                prepared.launch(&frozen, birth, &resources, || {
                    calls += 1;
                    if calls == replace_at {
                        let replacement = path.with_file_name("replacement.json");
                        fs::write(&replacement, &bytes)?;
                        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o600))?;
                        fs::rename(replacement, &path)?;
                    }
                    Ok(())
                })?;
                Ok(())
            });
            assert_ne!(result.exit_code, 0);
            assert!(result.cleanup_complete(), "{result:?}");
            assert!(!sentinel.exists());
            assert!(calls >= replace_at);
            let launch_path = prebound::launch_path(frozen.owner());
            assert_eq!(launch_path.exists(), replace_at == 3);
            let original = fs::read(&launch_path).ok();
            let retry = supervise::run(&spawn, &AtomicI32::new(0), |birth| {
                prepared.launch(&frozen, birth, &resources, || Ok(()))?;
                Ok(())
            });
            assert_ne!(retry.exit_code, 0);
            assert!(retry.cleanup_complete(), "{retry:?}");
            assert!(!sentinel.exists());
            assert_eq!(fs::read(&launch_path).ok(), original);
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(!prebound::terminal_path(frozen.owner()).exists());
        }
    }
}
