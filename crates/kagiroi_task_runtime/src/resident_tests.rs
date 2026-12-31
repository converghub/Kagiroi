//! External resident Tasks (#444): acceptance IDs of
//! `docs/plans/external-ai-v5.1-implementation-instructions.md` 6 are in the
//! test names. A mock client is the test itself: it authenticates nothing,
//! the principal is what a transport would hand over.

use super::*;
use crate::model::*;
use crate::store::TaskReadability;
use crate::store::tests::record_digests;
use serde_json::{Value, json};
use std::fs;

/// A fixed wall clock every deadline below is relative to. It lies far in
/// the future, so restart recovery, which reads the real clock, never finds
/// one of these Tasks past its deadline.
const NOW: u64 = 4_000_000_000_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

struct World {
    _temp: tempfile::TempDir,
    store: FileTaskStore,
}

fn world() -> World {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = FileTaskStore::open(root.join("tasks")).unwrap();
    World { _temp: temp, store }
}

/// A committed source repository the v4 Tasks below take as their base. It
/// is created once per test process and only read: `src` and `tests` are in
/// the read scope (`src/lib.rs` and `tests` in the path scope), `README.md`
/// and `docs` outside both; `tests/run.sh` is executable.
pub(crate) struct SourceFixture {
    pub repository: String,
    pub commit: String,
}

pub(crate) fn source() -> &'static SourceFixture {
    static SOURCE: std::sync::LazyLock<SourceFixture> = std::sync::LazyLock::new(|| {
        let root = fs::canonicalize(tempfile::tempdir().unwrap().keep()).unwrap();
        commit_tree(
            &root,
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
                    0o644,
                ),
                (
                    "Cargo.lock",
                    "version = 4\n\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
                    0o644,
                ),
                ("src/lib.rs", "pub fn value() -> u32 {\n    1\n}\n", 0o644),
                (
                    "tests/value.rs",
                    "#[test]\nfn value_is_one() {\n    assert_eq!(sample::value(), 1);\n}\n",
                    0o644,
                ),
                ("tests/run.sh", "#!/bin/sh\necho run\n", 0o755),
                ("README.md", "outside the scopes\n", 0o644),
                ("docs/notes.md", "notes\n", 0o644),
            ],
        )
    });
    &SOURCE
}

/// `files` committed in a new repository at `root`.
pub(crate) fn commit_tree(root: &std::path::Path, files: &[(&str, &str, u32)]) -> SourceFixture {
    use std::os::unix::fs::PermissionsExt;
    for (path, content, mode) in files {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, content).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(*mode)).unwrap();
    }
    let git = |args: &[&str]| {
        let output = std::process::Command::new("/usr/bin/git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "base"]);
    SourceFixture {
        repository: root.to_str().unwrap().into(),
        commit: git(&["rev-parse", "HEAD"]).trim().into(),
    }
}

fn v4_request(request_id: &str) -> CreateTaskRequestV1 {
    CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA_V4.into(),
        request_id: request_id.into(),
        intent: "外部の住人と一緒に直す".into(),
        service: "sample".into(),
        source: SourceIdentityV1 {
            repository: source().repository.clone(),
            commit: source().commit.clone(),
        },
        work: TaskWorkV1::ExternalResident {
            profile: VerificationProfileV1::RustCargoTest,
            path_scope: vec!["src/lib.rs".into(), "tests".into()],
            read_scope: vec!["src".into(), "tests".into(), "Cargo.toml".into()],
            execute_profiles: vec![ExecuteProfileV1::RustCargoTest],
            base_tree_visible_to_execute: true,
            max_candidates: 3,
            expires_at_unix_ms: NOW + DAY,
            follows: None,
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 3_600_000,
            max_output_bytes: 8_388_608,
            max_steps: 64,
            max_attempts: 1,
        },
    }
}

/// A v2 agent request: a Task that is not an external resident one.
fn v2_request(request_id: &str) -> CreateTaskRequestV1 {
    CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA.into(),
        work: TaskWorkV1::Agent {
            adapter: AgentAdapterV1::CodexCli,
            profile: VerificationProfileV1::RustCargoTest,
            path_scope: vec!["src".into()],
            model: None,
        },
        ..v4_request(request_id)
    }
}

/// A v4 Task the dispatcher admitted: Ready, waiting for its residents.
fn ready(store: &FileTaskStore, request_id: &str) -> String {
    let submitted = store.submit(v4_request(request_id)).unwrap();
    let outcome = crate::runner::dispatch_task_with(
        store,
        &submitted.task_id,
        &crate::runner::RunnerConfig::default(),
    )
    .unwrap();
    let crate::runner::DispatchOutcome::Finished(task) = outcome else {
        panic!("admission did not finish: {outcome:?}");
    };
    assert_eq!(task.state, TaskState::Ready);
    submitted.task_id
}

fn hex32(n: u8) -> String {
    format!("{n:02x}").repeat(16)
}

fn subject(n: u8) -> String {
    format!("subj-{}", hex32(n))
}

fn principal(n: u8) -> ResidentPrincipal {
    ResidentPrincipal::new(&format!("conn-{}", hex32(n)), &subject(n)).unwrap()
}

fn presence(purpose: PresencePurposeV1, binding_sha256: String) -> OwnerPresenceRecordV1 {
    OwnerPresenceRecordV1 {
        schema: OWNER_PRESENCE_SCHEMA.into(),
        kind: PresenceKindV1::Webauthn,
        user_verified: true,
        credential_id_sha256: "1".repeat(64),
        challenge_sha256: "2".repeat(64),
        purpose,
        binding_sha256,
        authenticator_attachment: Some(AuthenticatorAttachmentV1::Platform),
    }
}

/// A presence record for exactly this admission into a Task at
/// `grant_epoch` (contract 9).
fn admission_presence(
    task_id: &str,
    grant_epoch: u64,
    admission: &ResidentAdmissionV1,
) -> OwnerPresenceRecordV1 {
    presence(
        PresencePurposeV1::AdmitResident,
        admission_binding_sha256(task_id, grant_epoch, admission),
    )
}

/// The same at the Task's grant epoch now.
fn admission_presence_now(
    store: &FileTaskStore,
    task_id: &str,
    admission: &ResidentAdmissionV1,
) -> OwnerPresenceRecordV1 {
    admission_presence(task_id, state(store, task_id).grant_epoch, admission)
}

/// A presence record for making subject `n` the writer, with the operations
/// its admission granted, at the Task's current writer epoch.
fn writer_presence(store: &FileTaskStore, task_id: &str, n: u8) -> OwnerPresenceRecordV1 {
    let current = state(store, task_id);
    let operations = current
        .residents
        .into_iter()
        .find(|resident| resident.subject_id == subject(n))
        .map(|resident| resident.operations)
        .unwrap_or_default();
    presence(
        PresencePurposeV1::AssignWriter,
        writer_binding_sha256(task_id, &subject(n), current.writer_epoch, &operations),
    )
}

fn admission(n: u8, role: ResidentRoleV1) -> ResidentAdmissionV1 {
    ResidentAdmissionV1 {
        resident_session_id: format!("rsess-{}", hex32(n)),
        admission_request_id: format!("admission-{n}"),
        subject_id: subject(n),
        connection_id: format!("conn-{}", hex32(n)),
        display_name: format!("住人 {n}"),
        provider: "test-provider".into(),
        provider_verified: false,
        role,
        operations: OperationKindV1::ALL.to_vec(),
        // Past the Task's own deadline: an ended Task stays readable.
        expires_at_unix_ms: NOW + 2 * DAY,
        oauth: None,
    }
}

fn admit(store: &FileTaskStore, task_id: &str, n: u8, role: ResidentRoleV1) -> TaskSnapshotV1 {
    let admission = admission(n, role);
    admit_resident(
        store,
        task_id,
        &admission,
        &admission_presence_now(store, task_id, &admission),
        NOW,
    )
    .unwrap()
}

/// A later admission of subject `n`: a new admission request, since each
/// is decided once (#445 second review).
fn readmit(store: &FileTaskStore, task_id: &str, n: u8, role: ResidentRoleV1) -> TaskSnapshotV1 {
    let mut admission = admission(n, role);
    admission.admission_request_id = format!("admission-{n}-again");
    admit_resident(
        store,
        task_id,
        &admission,
        &admission_presence_now(store, task_id, &admission),
        NOW,
    )
    .unwrap()
}

fn make_writer(store: &FileTaskStore, task_id: &str, n: u8) -> TaskSnapshotV1 {
    assign_writer(
        store,
        task_id,
        Some(&subject(n)),
        Some(&writer_presence(store, task_id, n)),
    )
    .unwrap()
}

/// A Ready Task's candidate saved by writer 9 and a validate of it started,
/// as its run records them (#452): the validate's operation ID, and the fix
/// its run makes.
fn fixing_started(store: &FileTaskStore, task_id: &str) -> (String, ResidentCandidateFixedV1) {
    admit(store, task_id, 9, ResidentRoleV1::Writer);
    make_writer(store, task_id, 9);
    let write = request(
        store,
        task_id,
        "fix-write",
        OperationInputV1::Write(WriteInputV1 {
            workspace: WriteWorkspaceV1::Candidate,
            path: "src/lib.rs".into(),
            content_utf8: Some("pub fn value() -> u32 {\n    9\n}\n".into()),
            content_artifact: None,
            content_blob: None,
            delete: None,
        }),
    );
    operate_now(store, task_id, &principal(9), &write).unwrap();
    let validate = request(
        store,
        task_id,
        "fix-validate",
        OperationInputV1::Validate(EmptyInputV1 {}),
    );
    let (_, view) = recorded(operate_now(store, task_id, &principal(9), &validate).unwrap());
    let task = store.load(task_id).unwrap();
    store
        .append(
            task_id,
            task.sequence,
            TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
                operation_id: view.operation_id.clone(),
                run_id: run::run_id(&view.operation_id),
                reservation: Some(OperationReservationV1 {
                    storage_bytes: 0,
                    host_ram_bytes: 0,
                    wall_time_ms: 1_000,
                }),
            }),
        )
        .unwrap();
    let current = state(store, task_id);
    let (fix_id, verification_id) = run::fix_ids(&view.operation_id);
    (
        view.operation_id,
        ResidentCandidateFixedV1 {
            fix_id,
            workspace_revision: current.workspace_revision,
            manifest_sha256: current.candidate_head.unwrap(),
            diff_sha256: "b".repeat(64),
            profile: VerificationProfileV1::RustCargoTest,
            verifier: RUST_CARGO_TEST_VERIFIER.into(),
            verification_id,
        },
    )
}

/// A validate's end as its run records it, after its verification.
fn validated(operation_id: &str, fixed: &ResidentCandidateFixedV1, passed: bool) -> TaskEventV1 {
    TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
        operation_id: operation_id.into(),
        outcome: OperationOutcomeV1::Succeeded,
        effect: OperationEffectV1::None,
        reclaim: ReclaimV1::Done,
        result: OperationResultV1::Validated {
            fix_id: fixed.fix_id.clone(),
            verification_id: fixed.verification_id.clone(),
            workspace_revision: fixed.workspace_revision,
            passed,
            outcome: if passed {
                VerificationOutcomeV1::Completed
            } else {
                VerificationOutcomeV1::Failed
            },
            wall_time_ms: 10,
        },
        result_refs: Vec::new(),
    })
}

fn generation() -> GenerationView {
    GenerationView {
        generation_id: format!("gen-{NOW}-{}", "ab".repeat(8)),
        ends_at_unix_ms: NOW + 3_600_000,
        requests_remaining: 1000,
    }
}

fn state(store: &FileTaskStore, task_id: &str) -> ExternalResidentStateV1 {
    store.load(task_id).unwrap().external.unwrap()
}

fn interact(text: &str) -> OperationInputV1 {
    OperationInputV1::Interact(InteractInputV1 {
        panel: InteractPanelV1::Progress,
        action: InteractActionV1::Message,
        text: text.into(),
        path_scope: None,
    })
}

fn sample_input(kind: OperationKindV1) -> OperationInputV1 {
    match kind {
        OperationKindV1::Describe => OperationInputV1::Describe(EmptyInputV1 {}),
        OperationKindV1::Observe => OperationInputV1::Observe(ObserveInputV1 {
            view: ObserveViewV1::Task,
            operation_id: None,
            after: None,
            limit: None,
        }),
        OperationKindV1::Read => OperationInputV1::Read(ReadInputV1 {
            workspace: ReadWorkspaceV1::Base,
            path: Some("src/lib.rs".into()),
            artifact: None,
            offset: 0,
            max_bytes: 1024,
            list: false,
        }),
        OperationKindV1::Write => OperationInputV1::Write(WriteInputV1 {
            workspace: WriteWorkspaceV1::Candidate,
            path: "src/lib.rs".into(),
            content_utf8: Some("pub fn fixed() {}\n".into()),
            content_artifact: None,
            content_blob: None,
            delete: None,
        }),
        OperationKindV1::Execute => OperationInputV1::Execute(ExecuteInputV1 {
            profile: ExecuteProfileV1::RustCargoTest,
            max_wall_time_ms: 60_000,
        }),
        OperationKindV1::Validate => OperationInputV1::Validate(EmptyInputV1 {}),
        OperationKindV1::ConsultCodex => {
            let OperationInputV1::Consult(input) = sample_input(OperationKindV1::Consult) else {
                unreachable!()
            };
            OperationInputV1::ConsultCodex(input)
        }
        OperationKindV1::Consult => OperationInputV1::Consult(consult::ConsultInput {
            boot_id: "a".repeat(32),
            attempt_id: "b".repeat(32),
            input_sha256: "1".repeat(64),
            expected_build_sha256: "2".repeat(64),
            observed_build_sha256: None,
        }),
        OperationKindV1::ReportMeasurement => {
            OperationInputV1::ReportMeasurement(consult::MeasurementReport {
                boot_id: "a".repeat(32),
                attempt_id: "b".repeat(32),
                input_sha256: "1".repeat(64),
                consult_operation_id: format!("rop-{}", "1".repeat(64)),
                consult_input_sha256: "2".repeat(64),
                observed_sha256: "3".repeat(64),
                reason: "compare".into(),
                measurement: consult::Measurement::ReadBootImageId,
            })
        }
        OperationKindV1::Interact => interact("進捗: テストを読んでいる"),
        OperationKindV1::Handoff => OperationInputV1::Handoff(HandoffInputV1 {
            to_subject: subject(9),
            summary_utf8: "引継ぎの要約".into(),
            open_items: vec!["残件".into()],
        }),
        OperationKindV1::Cancel => OperationInputV1::Cancel(CancelInputV1 {
            operation_id: format!("rop-{}", "0".repeat(64)),
        }),
        OperationKindV1::Leave => OperationInputV1::Leave(EmptyInputV1 {}),
    }
}

/// A request as a client sends it, with the epochs the Task shows now.
fn request(
    store: &FileTaskStore,
    task_id: &str,
    request_id: &str,
    input: OperationInputV1,
) -> OperationRequestV1 {
    let current = state(store, task_id);
    let operation = input.kind();
    let installation_id = format!("inst-{}", "c".repeat(32));
    OperationRequestV1 {
        request_id: request_id.into(),
        runtime_id: runtime_id_for(&installation_id),
        installation_id,
        task_id: task_id.into(),
        boot_id: None,
        grant_epoch: (operation != OperationKindV1::Describe).then_some(current.grant_epoch),
        writer_epoch: operation.needs_writer().then_some(current.writer_epoch),
        expected_workspace_revision: operation
            .needs_revision()
            .then_some(current.workspace_revision),
        input,
    }
}

fn operate_now(
    store: &FileTaskStore,
    task_id: &str,
    who: &ResidentPrincipal,
    request: &OperationRequestV1,
) -> Result<OperationReplyV1, ResidentError> {
    operate(store, task_id, who, request, &generation(), NOW)
}

fn recorded(reply: OperationReplyV1) -> (bool, OperationViewV1) {
    match reply {
        OperationReplyV1::Recorded { new, operation } => (new, operation),
        OperationReplyV1::Read(value) => panic!("not a recorded operation: {value}"),
    }
}

fn count(task: &TaskSnapshotV1, kind: &str) -> usize {
    task.events
        .iter()
        .filter(|envelope| envelope.payload.kind() == kind)
        .count()
}

fn code(result: Result<impl std::fmt::Debug, ResidentError>) -> ResidentErrorCode {
    result.expect_err("refused").code
}

/// An acceptance recorded the way a later work unit's acceptance records it:
/// write, execute, validate and handoff are not accepted by this build.
fn accepted_directly(
    store: &FileTaskStore,
    task_id: &str,
    who: &ResidentPrincipal,
    request_id: &str,
    input: OperationInputV1,
) -> String {
    let task = store.load(task_id).unwrap();
    let current = task.external.clone().unwrap();
    let operation = input.kind();
    let revision = operation
        .needs_revision()
        .then_some(current.workspace_revision);
    // A write records its content's blob, as the write path does.
    let input = match input {
        OperationInputV1::Write(mut write) => {
            if let Some(text) = write.content_utf8.take() {
                let digest = sha256(text.as_bytes());
                write.content_blob = Some(ArtifactRefV1 {
                    name: candidate::blob_name(&digest),
                    sha256: digest,
                    bytes: text.len() as u64,
                });
            }
            OperationInputV1::Write(write)
        }
        other => other,
    };
    let key = op_key(who.connection_id(), who.subject_id(), task_id, request_id);
    let event = TaskEventV1::ResidentOperationAccepted(ResidentOperationAcceptedV1 {
        operation_id: operation_id_for(&key),
        op_key: key.clone(),
        request_id: request_id.into(),
        subject_id: who.subject_id().into(),
        connection_id: who.connection_id().into(),
        operation,
        input: Some(serde_json::to_value(&input).unwrap()),
        input_ref: None,
        input_sha256: input_sha256(&input, revision),
        grant_epoch: current.grant_epoch,
        writer_epoch: operation.needs_writer().then_some(current.writer_epoch),
        workspace_revision: revision,
        reservation: None,
        deadline_unix_ms: NOW + 60_000,
        generation_id: generation().generation_id,
    });
    store.append(task_id, task.sequence, event).unwrap();
    operation_id_for(&key)
}

/// One event of each external resident kind, in the order `KINDS` appends
/// them. Shapes only: the format test serializes them.
pub(crate) fn one_event_of_each_kind() -> Vec<TaskEventV1> {
    let operation_id = format!("rop-{}", "e".repeat(64));
    let artifact = ArtifactRefV1 {
        name: "result.json".into(),
        sha256: "f".repeat(64),
        bytes: 2,
    };
    vec![
        TaskEventV1::ResidentAdmitted(ResidentAdmittedV1 {
            resident_session_id: format!("rsess-{}", hex32(1)),
            admission_request_id: "admission-1".into(),
            subject_id: subject(1),
            connection_id: format!("conn-{}", hex32(1)),
            display_name: "住人".into(),
            provider: "test-provider".into(),
            provider_verified: false,
            role: ResidentRoleV1::Writer,
            operations: vec![OperationKindV1::Interact],
            expires_at_unix_ms: NOW,
            grant_epoch: 1,
            presence: presence(PresencePurposeV1::AdmitResident, "3".repeat(64)),
            oauth: None,
        }),
        TaskEventV1::ResidentGrantChanged(ResidentGrantChangedV1 {
            subject_id: subject(1),
            change: GrantChangeV1::Revoked,
            reason: "owner_revoked".into(),
            grant_epoch: 2,
        }),
        TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
            subject_id: None,
            writer_epoch: 1,
            presence: None,
        }),
        TaskEventV1::ResidentOperationAccepted(ResidentOperationAcceptedV1 {
            operation_id: operation_id.clone(),
            op_key: "e".repeat(64),
            request_id: "r".into(),
            subject_id: subject(1),
            connection_id: format!("conn-{}", hex32(1)),
            operation: OperationKindV1::Interact,
            input: Some(serde_json::to_value(interact("x")).unwrap()),
            input_ref: None,
            input_sha256: "d".repeat(64),
            grant_epoch: 1,
            writer_epoch: None,
            workspace_revision: None,
            reservation: None,
            deadline_unix_ms: NOW,
            generation_id: generation().generation_id,
        }),
        TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
            operation_id: operation_id.clone(),
            run_id: "run-1".into(),
            reservation: None,
        }),
        TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
            operation_id,
            outcome: OperationOutcomeV1::Succeeded,
            effect: OperationEffectV1::Committed,
            reclaim: ReclaimV1::Done,
            result: OperationResultV1::MessagePosted {
                panel: InteractPanelV1::Progress,
            },
            result_refs: vec![artifact.clone()],
        }),
        TaskEventV1::ResidentCandidateFixed(ResidentCandidateFixedV1 {
            fix_id: "fix-1".into(),
            workspace_revision: 1,
            manifest_sha256: "a".repeat(64),
            diff_sha256: "b".repeat(64),
            profile: VerificationProfileV1::RustCargoTest,
            verifier: RUST_CARGO_TEST_VERIFIER.into(),
            verification_id: "verification-1".into(),
        }),
        TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
            verification_id: "verification-1".into(),
            fix_id: "fix-1".into(),
            passed: true,
            outcome: VerificationOutcomeV1::Completed,
            evidence_refs: vec![artifact.clone()],
        }),
        TaskEventV1::ResidentHandoffProgressed(ResidentHandoffProgressedV1 {
            handoff_id: "handoff-1".into(),
            from_subject: subject(1),
            to_subject: subject(2),
            stage: HandoffStageV1::Closing,
            record_ref: Some(artifact),
        }),
        TaskEventV1::ResidentReviewWithdrawn,
        TaskEventV1::ResidentTaskExpired,
    ]
}

// ---- Parsing, identity and the generation rule.

#[test]
fn parse_operation_reads_strictly_and_records_nothing() {
    let task_id = format!("task-{}", "9".repeat(64));
    let base = json!({
        "schema": OPERATION_SCHEMA, "request_id": "client-1",
        "installation_id": format!("inst-{}", "c".repeat(32)),
        "runtime_id": format!("mac-host:inst-{}", "c".repeat(32)),
        "task_id": task_id, "boot_id": null, "operation": "interact", "grant_epoch": 4,
        "input": {"panel": "progress", "action": "message", "text": "進捗"},
    });
    let parsed = parse_operation(&serde_json::to_vec(&base).unwrap()).unwrap();
    assert_eq!(parsed.operation(), OperationKindV1::Interact);
    assert_eq!(parsed.grant_epoch, Some(4));
    // The digest is of the typed input, not of the bytes that carried it.
    let reordered = format!(
        r#"{{ "input": {{"text": "進捗", "action": "message", "panel": "progress"}},
            "operation": "interact", "grant_epoch": 4, "task_id": "{task_id}",
            "runtime_id": "mac-host:inst-{c}", "installation_id": "inst-{c}",
            "request_id": "client-1", "schema": "{OPERATION_SCHEMA}" }}"#,
        c = "c".repeat(32)
    );
    let again = parse_operation(reordered.as_bytes()).unwrap();
    assert_eq!(again.input_sha256(), parsed.input_sha256());
    let refused = |value: Value| parse_operation(&serde_json::to_vec(&value).unwrap());
    let with = |path: &[&str], value: Value| {
        let mut changed = base.clone();
        let mut slot = &mut changed;
        for key in &path[..path.len() - 1] {
            slot = &mut slot[*key];
        }
        slot[path[path.len() - 1]] = value;
        changed
    };
    let mut cases = vec![
        with(&["schema"], json!("kagiroi.resident.operation.v2")),
        with(&["extra"], json!(1)),
        with(&["input", "extra"], json!(1)),
        with(&["grant_epoch"], json!("4")),
        with(&["grant_epoch"], json!(-1)),
        with(&["grant_epoch"], Value::Null),
        with(&["writer_epoch"], json!(1)),
        with(&["expected_workspace_revision"], json!(0)),
        with(
            &["runtime_id"],
            json!(format!("mac-host:inst-{}", "d".repeat(32))),
        ),
        with(&["installation_id"], json!("inst-short")),
        with(&["task_id"], json!("task-x")),
        with(&["request_id"], json!("")),
        with(&["operation"], json!("approve")),
        with(&["input", "panel"], json!("candidate")),
        with(
            &["input", "text"],
            json!("x".repeat(MAX_INTERACT_TEXT_BYTES + 1)),
        ),
        with(&["input", "text"], json!("bell\u{7}")),
        with(&["input"], json!(null)),
        // Places belong to a proposal, and a proposal names them.
        with(&["input", "path_scope"], json!(["src"])),
        with(&["input", "action"], json!("propose")),
        with(&["input", "panel"], json!("next_work")),
    ];
    let proposal = |paths: Value| {
        with(
            &["input"],
            json!({"panel": "next_work", "action": "propose", "text": "次はこれ", "path_scope": paths}),
        )
    };
    let proposed = refused(proposal(json!(["src/names.rs", "tests"]))).unwrap();
    assert_eq!(proposed.operation(), OperationKindV1::Interact);
    for paths in [
        Value::Null,
        json!([]),
        json!(["/etc"]),
        json!(["../x"]),
        json!(["src", "src"]),
        json!(vec!["x"; 33]),
        json!("src"),
    ] {
        cases.push(proposal(paths));
    }
    let mut write = with(&["operation"], json!("write"));
    write["writer_epoch"] = json!(1);
    write["expected_workspace_revision"] = json!(0);
    write["input"] = json!({"workspace": "candidate", "path": "src/lib.rs", "content_utf8": "x"});
    assert_eq!(
        refused(write.clone()).unwrap().operation(),
        OperationKindV1::Write
    );
    for input in [
        json!({"workspace": "candidate", "path": "src/lib.rs", "content_utf8": "x", "delete": true}),
        json!({"workspace": "candidate", "path": "src/lib.rs", "delete": false}),
        json!({"workspace": "candidate", "path": "/etc/passwd", "delete": true}),
        json!({"workspace": "candidate", "path": "src/../x", "content_utf8": "x"}),
        json!({"workspace": "base", "path": "src/lib.rs", "content_utf8": "x"}),
    ] {
        let mut case = write.clone();
        case["input"] = input;
        cases.push(case);
    }
    let mut without_writer = write.clone();
    without_writer
        .as_object_mut()
        .unwrap()
        .remove("writer_epoch");
    cases.push(without_writer);
    for case in cases {
        let error = refused(case.clone()).expect_err("refused");
        assert_eq!(error.code, ResidentErrorCode::InvalidInput, "{case}");
        assert_eq!(error.retry, RetryClassV1::FixInput);
        assert_eq!(error.to_string(), "invalid_input");
    }
    // Duplicate keys, at the top and inside the input.
    let c = "c".repeat(32);
    let inside = format!(
        r#"{{"schema":"{OPERATION_SCHEMA}","request_id":"client-1","installation_id":"inst-{c}","runtime_id":"mac-host:inst-{c}","task_id":"{task_id}","operation":"interact","grant_epoch":4,"input":{{"panel":"progress","action":"message","text":"a","text":"b"}}}}"#
    );
    assert!(parse_operation(inside.replace(r#""text":"a","#, "").as_bytes()).is_ok());
    for raw in [
        br#"{"schema":"kagiroi.resident.operation.v1","schema":"kagiroi.resident.operation.v1"}"#
            .to_vec(),
        inside.into_bytes(),
    ] {
        assert_eq!(
            parse_operation(&raw).unwrap_err().code,
            ResidentErrorCode::InvalidInput
        );
    }
    // `describe` needs no grant epoch.
    let mut describe = with(&["operation"], json!("describe"));
    describe.as_object_mut().unwrap().remove("grant_epoch");
    describe["input"] = json!({});
    assert_eq!(
        refused(describe).unwrap().operation(),
        OperationKindV1::Describe
    );
}

// ---- Acceptance (contract 7.2), the acceptance IDs of work unit 2.

#[test]
fn a05_same_request_five_times_converges() {
    let world = world();
    let id = ready(&world.store, "a05");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    let who = principal(1);
    let sent = request(&world.store, &id, "client-a05", interact("進捗を一度だけ"));
    let mut views = Vec::new();
    let mut sequences = Vec::new();
    for attempt in 0..5 {
        let (new, view) = recorded(operate_now(&world.store, &id, &who, &sent).unwrap());
        assert_eq!(new, attempt == 0);
        assert_eq!(view.state, OperationStateV1::Succeeded);
        views.push(view);
        sequences.push(world.store.load(&id).unwrap().sequence);
    }
    assert!(views.windows(2).all(|pair| pair[0] == pair[1]));
    assert!(sequences.windows(2).all(|pair| pair[0] == pair[1]));
    let task = world.store.load(&id).unwrap();
    assert_eq!(count(&task, "resident_operation_accepted"), 1);
    assert_eq!(count(&task, "resident_operation_finished"), 1);
    // One effect: one message on the panel.
    assert_eq!(
        views[0].result,
        Some(OperationResultV1::MessagePosted {
            panel: InteractPanelV1::Progress
        })
    );
    assert_eq!(views[0].effect, Some(OperationEffectV1::Committed));
    // The same ID with another input: a conflict, nothing written.
    let before = record_digests(&world.store.task_dir(&id).unwrap());
    let changed = request(&world.store, &id, "client-a05", interact("別の内容"));
    let error = operate_now(&world.store, &id, &who, &changed).unwrap_err();
    assert_eq!(error.code, ResidentErrorCode::RequestConflict);
    assert_eq!(error.retry, RetryClassV1::None);
    assert_eq!(record_digests(&world.store.task_dir(&id).unwrap()), before);
}

#[test]
fn a07_a_grant_changed_after_the_check_is_never_bypassed() {
    let world = world();
    // The subject itself is revoked between its checks and its append.
    let id = ready(&world.store, "a07-self");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    let sent = request(&world.store, &id, "client-a07", interact("確認の直後"));
    let ran = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let (store, id, ran) = (world.store.clone(), id.clone(), ran.clone());
        before_accept_append(move || {
            change_grant(
                &store,
                &id,
                &subject(1),
                GrantChangeV1::Revoked,
                "owner_revoked",
            )
            .unwrap();
            ran.set(true);
        });
    }
    let error = operate_now(&world.store, &id, &principal(1), &sent).unwrap_err();
    assert!(ran.get());
    assert_eq!(error.code, ResidentErrorCode::NotFoundOrForbidden);
    let task = world.store.load(&id).unwrap();
    assert_eq!(count(&task, "resident_operation_accepted"), 0);
    assert_eq!(count(&task, "resident_grant_changed"), 1);

    // Another subject's grant changes meanwhile: this request's grant epoch
    // is stale under the newer record.
    let id = ready(&world.store, "a07-other");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    admit(&world.store, &id, 2, ResidentRoleV1::Reader);
    let sent = request(&world.store, &id, "client-a07", interact("確認の直後"));
    {
        let (store, id) = (world.store.clone(), id.clone());
        before_accept_append(move || {
            change_grant(
                &store,
                &id,
                &subject(2),
                GrantChangeV1::Revoked,
                "owner_revoked",
            )
            .unwrap();
        });
    }
    let error = operate_now(&world.store, &id, &principal(1), &sent).unwrap_err();
    assert_eq!(error.code, ResidentErrorCode::StaleGrant);
    assert_eq!(error.retry, RetryClassV1::ObserveFirst);
    let task = world.store.load(&id).unwrap();
    assert_eq!(count(&task, "resident_operation_accepted"), 0);
    // With the epoch it observes, the request goes through.
    let fresh = request(&world.store, &id, "client-a07", interact("確認の直後"));
    assert!(operate_now(&world.store, &id, &principal(1), &fresh).is_ok());

    // A revoked subject is not shown even its own recorded operation.
    let id = ready(&world.store, "a07-recorded");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    let sent = request(&world.store, &id, "client-a07", interact("記録済み"));
    operate_now(&world.store, &id, &principal(1), &sent).unwrap();
    change_grant(
        &world.store,
        &id,
        &subject(1),
        GrantChangeV1::Revoked,
        "owner_revoked",
    )
    .unwrap();
    assert_eq!(
        code(operate_now(&world.store, &id, &principal(1), &sent)),
        ResidentErrorCode::NotFoundOrForbidden
    );
}

#[test]
fn a14_an_operation_accepted_before_a_restart_is_decided_once() {
    let world = world();
    let id = ready(&world.store, "a14");
    admit(&world.store, &id, 1, ResidentRoleV1::Writer);
    make_writer(&world.store, &id, 1);
    let who = principal(1);
    // Accepted, then the host stops before the message is posted.
    let sent = request(
        &world.store,
        &id,
        "message-before-restart",
        interact("再起動の前"),
    );
    let accepted = accept_operation(&world.store, &id, &who, &sent, &generation(), NOW).unwrap();
    let AcceptOutcome::Accepted(view) = accepted else {
        panic!("not new");
    };
    assert_eq!(view.state, OperationStateV1::Accepted);
    // A write accepted whose manifest was never saved.
    let write = accepted_directly(
        &world.store,
        &id,
        &who,
        "write-before-restart",
        sample_input(OperationKindV1::Write),
    );
    let reopened = FileTaskStore::open(world.store.root()).unwrap();
    crate::runner::recover_interrupted(&reopened).unwrap();
    let task = reopened.load(&id).unwrap();
    let current = task.external.clone().unwrap();
    let message = current.operation(&view.operation_id).unwrap();
    assert_eq!(message.state, OperationStateV1::Succeeded);
    let closed = current.operation(&write).unwrap();
    assert_eq!(closed.state, OperationStateV1::Failed);
    assert_eq!(closed.effect, Some(OperationEffectV1::None));
    assert_eq!(
        operation_view(&task, closed).result,
        Some(OperationResultV1::Closed {
            reason: "write_interrupted_before_manifest".into()
        })
    );
    assert_eq!(current.workspace_revision, 0);
    assert_eq!(count(&task, "resident_operation_finished"), 2);
    assert!(current.blocked_by_unknown.is_empty());
    // Exactly once: recovery again, and the resend, write nothing.
    crate::runner::recover_interrupted(&reopened).unwrap();
    let (new, resent) = recorded(operate_now(&reopened, &id, &who, &sent).unwrap());
    assert!(!new);
    assert_eq!(resent.state, OperationStateV1::Succeeded);
    let write_again = request(
        &reopened,
        &id,
        "write-before-restart",
        sample_input(OperationKindV1::Write),
    );
    let (new, resent) = recorded(operate_now(&reopened, &id, &who, &write_again).unwrap());
    assert!(!new);
    assert_eq!(resent.state, OperationStateV1::Failed);
    assert_eq!(reopened.load(&id).unwrap().sequence, task.sequence);
}

#[test]
fn a31_an_ended_task_refuses_every_change_and_stays_readable() {
    let world = world();
    let mutating = [
        OperationKindV1::Write,
        OperationKindV1::Execute,
        OperationKindV1::Validate,
        OperationKindV1::Interact,
        OperationKindV1::Handoff,
        OperationKindV1::Cancel,
        OperationKindV1::Leave,
    ];
    let observe_task = sample_input(OperationKindV1::Observe);
    // Cancelled by the owner.
    let id = ready(&world.store, "a31-cancelled");
    admit(&world.store, &id, 1, ResidentRoleV1::Writer);
    make_writer(&world.store, &id, 1);
    let who = principal(1);
    let sent = request(&world.store, &id, "before-cancel", interact("作業中"));
    operate_now(&world.store, &id, &who, &sent).unwrap();
    assert!(world.store.cancel(&id).unwrap().cancel_requested);
    // While the cancellation is pending nothing new is taken either.
    let pending = request(&world.store, &id, "during-cancel", interact("止まる前"));
    assert_eq!(
        code(operate_now(&world.store, &id, &who, &pending)),
        ResidentErrorCode::TaskTerminal
    );
    crate::runner::finalize_cancelled(&world.store, &id).unwrap();
    let ended = world.store.load(&id).unwrap();
    assert_eq!(ended.state, TaskState::Cancelled);
    assert_eq!(ended.terminal_reason.as_deref(), Some("cancel_requested"));
    assert_eq!(
        ended.external.as_ref().unwrap().status,
        ExternalStatusV1::Closed
    );
    for kind in mutating {
        let sent = request(
            &world.store,
            &id,
            &format!("after-{kind:?}"),
            sample_input(kind),
        );
        let error = operate_now(&world.store, &id, &who, &sent).unwrap_err();
        assert_eq!(error.code, ResidentErrorCode::TaskTerminal, "{kind:?}");
        assert_eq!(error.retry, RetryClassV1::None);
    }
    let observed = request(&world.store, &id, "observe", observe_task.clone());
    let OperationReplyV1::Read(view) = operate_now(&world.store, &id, &who, &observed).unwrap()
    else {
        panic!("not a read");
    };
    assert_eq!(view["state"], "cancelled");
    assert_eq!(view["own_operations_recorded"], 1);
    let described = describe(&world.store, &id, &who, &generation(), NOW);
    assert_eq!(described["participant"]["task"]["state"], "cancelled");
    assert_eq!(
        described["participant"]["task"]["intent"],
        "外部の住人と一緒に直す"
    );

    // Expired: its deadline passed, and no generation extends it.
    let id = ready(&world.store, "a31-expired");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    let late = NOW + DAY;
    let sent = request(&world.store, &id, "too-late", interact("期限の後"));
    let error = operate(&world.store, &id, &who, &sent, &generation(), late).unwrap_err();
    assert_eq!(error.code, ResidentErrorCode::TaskTerminal);
    assert!(
        expire_task_if_due(&world.store, &id, late - 1)
            .unwrap()
            .is_none()
    );
    let expired = expire_task_if_due(&world.store, &id, late)
        .unwrap()
        .unwrap();
    assert_eq!(expired.state, TaskState::Cancelled);
    assert_eq!(
        expired.terminal_reason.as_deref(),
        Some("resident_task_expired")
    );
    assert_eq!(count(&expired, "resident_task_expired"), 1);
    assert!(
        expire_task_if_due(&world.store, &id, late + 1)
            .unwrap()
            .is_none()
    );
    for kind in mutating {
        let sent = request(
            &world.store,
            &id,
            &format!("expired-{kind:?}"),
            sample_input(kind),
        );
        let error = operate(&world.store, &id, &who, &sent, &generation(), late + 1).unwrap_err();
        assert_eq!(error.code, ResidentErrorCode::TaskTerminal, "{kind:?}");
    }
    let observed = request(&world.store, &id, "observe", observe_task);
    assert!(operate(&world.store, &id, &who, &observed, &generation(), late + 1).is_ok());
}

#[test]
fn a02_a_principal_not_admitted_gets_nothing_but_describe() {
    let world = world();
    let id = ready(&world.store, "a02");
    admit(&world.store, &id, 1, ResidentRoleV1::Writer);
    let stranger = principal(7);
    let before = record_digests(&world.store.task_dir(&id).unwrap());
    for kind in OperationKindV1::ALL {
        let sent = request(
            &world.store,
            &id,
            &format!("stranger-{kind:?}"),
            sample_input(kind),
        );
        let reply = operate_now(&world.store, &id, &stranger, &sent);
        if kind == OperationKindV1::Describe {
            let OperationReplyV1::Read(public) = reply.unwrap() else {
                panic!("not a read");
            };
            assert_eq!(public["participant"], Value::Null);
            assert_eq!(public["scope"], SCOPE);
            assert!(!public.to_string().contains(&id));
            assert!(!public.to_string().contains("外部の住人と一緒に直す"));
        } else {
            assert_eq!(
                code(reply),
                ResidentErrorCode::NotFoundOrForbidden,
                "{kind:?}"
            );
        }
    }
    assert_eq!(record_digests(&world.store.task_dir(&id).unwrap()), before);
    // A Task that is not there, or not a resident Task, answers the same.
    let v2 = world.store.submit(v2_request("a02-v2")).unwrap();
    for task_id in [format!("task-{}", "0".repeat(64)), v2.task_id] {
        let mut sent = request(&world.store, &id, "elsewhere", interact("x"));
        sent.task_id = task_id.clone();
        assert_eq!(
            code(operate_now(&world.store, &task_id, &principal(1), &sent)),
            ResidentErrorCode::NotFoundOrForbidden
        );
    }
}

#[test]
fn generation_refusal_records_nothing_and_the_request_is_accepted_once_later() {
    let world = world();
    let id = ready(&world.store, "generation");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    let who = principal(1);
    let sent = request(
        &world.store,
        &id,
        "across-generations",
        interact("世代の境目"),
    );
    let before = record_digests(&world.store.task_dir(&id).unwrap());
    let ending = GenerationView {
        generation_id: format!("gen-{}-{}", NOW - 1000, "cd".repeat(8)),
        ends_at_unix_ms: NOW + 30_000,
        requests_remaining: 1000,
    };
    let few = GenerationView {
        requests_remaining: GENERATION_MIN_REQUESTS - 1,
        ..generation()
    };
    for view in [&ending, &few] {
        let error = operate(&world.store, &id, &who, &sent, view, NOW).unwrap_err();
        assert_eq!(
            error.code,
            ResidentErrorCode::GenerationLifetimeInsufficient
        );
        assert_eq!(error.retry, RetryClassV1::NextGenerationSameRequest);
        assert_eq!(record_digests(&world.store.task_dir(&id).unwrap()), before);
    }
    // The next generation takes the same request once.
    let (new, first) = recorded(operate_now(&world.store, &id, &who, &sent).unwrap());
    assert!(new);
    let (new, again) = recorded(operate_now(&world.store, &id, &who, &sent).unwrap());
    assert!(!new);
    assert_eq!(again, first);
    // A resend of what was accepted is matched before the lifetime rule.
    let (new, late) = recorded(operate(&world.store, &id, &who, &sent, &ending, NOW).unwrap());
    assert!(!new);
    assert_eq!(late, first);
    let task = world.store.load(&id).unwrap();
    assert_eq!(count(&task, "resident_operation_accepted"), 1);
    assert_eq!(count(&task, "resident_operation_finished"), 1);
}

#[test]
fn concurrent_acceptance_never_records_one_operation_twice() {
    let world = world();
    let id = ready(&world.store, "concurrent");
    admit(&world.store, &id, 1, ResidentRoleV1::Reader);
    admit(&world.store, &id, 2, ResidentRoleV1::Reader);
    let ids: Vec<String> = (0..2).map(|n| format!("parallel-{n}")).collect();
    let plans: Vec<(u8, Vec<String>)> = vec![
        (1, ids.clone()),
        (1, ids.iter().rev().cloned().collect()),
        (2, ids.clone()),
    ];
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(plans.len()));
    let handles: Vec<_> = plans
        .into_iter()
        .map(|(n, request_ids)| {
            let (store, id, barrier) = (world.store.clone(), id.clone(), barrier.clone());
            std::thread::spawn(move || {
                let who = principal(n);
                barrier.wait();
                let mut answers = Vec::new();
                for request_id in request_ids {
                    let sent = request(&store, &id, &request_id, interact(&request_id));
                    let mut tries = 0;
                    let view = loop {
                        tries += 1;
                        match operate_now(&store, &id, &who, &sent) {
                            Ok(reply) => break recorded(reply).1,
                            // A client waits and sends the same request again.
                            Err(error) if error.retry == RetryClassV1::AfterWait && tries < 50 => {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                            Err(error) => panic!("{request_id}: {error}"),
                        }
                    };
                    answers.push((request_id, view));
                }
                (n, answers)
            })
        })
        .collect();
    let mut seen = std::collections::BTreeMap::new();
    for handle in handles {
        let (n, answers) = handle.join().unwrap();
        for (request_id, view) in answers {
            assert_eq!(view.state, OperationStateV1::Succeeded);
            let previous = seen.insert((n, request_id.clone()), view.operation_id.clone());
            assert!(
                previous.is_none_or(|operation_id| operation_id == view.operation_id),
                "{request_id}"
            );
        }
    }
    let task = world.store.load(&id).unwrap();
    let mut accepted = std::collections::BTreeMap::new();
    let mut finished = std::collections::BTreeMap::new();
    for (index, envelope) in task.events.iter().enumerate() {
        assert_eq!(envelope.sequence, index as u64 + 1);
        match &envelope.payload {
            TaskEventV1::ResidentOperationAccepted(event) => {
                *accepted.entry(event.operation_id.clone()).or_insert(0) += 1;
            }
            TaskEventV1::ResidentOperationFinished(event) => {
                assert!(accepted.contains_key(&event.operation_id));
                *finished.entry(event.operation_id.clone()).or_insert(0) += 1;
            }
            _ => {}
        }
    }
    assert_eq!(accepted.len(), 4);
    assert!(accepted.values().all(|times| *times == 1));
    assert_eq!(finished, accepted);
    assert_eq!(seen.len(), 4);
}

// ---- A18: record formats.

/// Deterministic v2 and v3 records covering every event kind this reader had
/// before create v4, written through the store as a runner writes them. The
/// same fixture ran on the base commit (`384842c`) to produce `A18_GOLDEN`.
pub(crate) fn a18_v2_v3_records(store: &FileTaskStore) -> Vec<(&'static str, String)> {
    use crate::guest_build::{
        CREATE_SCHEMA as GUEST_SCHEMA, GuestBuildInputV1, GuestBuildOutcomeV1, GuestBuildReceiptV1,
        GuestBuildWorkload,
    };
    let diff = "diff --git a/src/value.py b/src/value.py\n--- a/src/value.py\n+++ b/src/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n";
    let base = |id: &str, work: TaskWorkV1| CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA.into(),
        request_id: id.into(),
        intent: "境界値の不具合を修正する\n二行目".into(),
        service: "sample".into(),
        source: SourceIdentityV1 {
            repository: "/source/repository".into(),
            commit: "a".repeat(40),
        },
        work,
        budget: TaskBudgetV1 {
            max_wall_time_ms: 60_000,
            max_output_bytes: 65_536,
            max_steps: 20,
            max_attempts: 1,
        },
    };
    let explicit = base(
        "a18-v2-explicit",
        TaskWorkV1::ExplicitPatch {
            allowed_paths: vec!["src/value.py".into()],
            proposal_diff: diff.into(),
            verification: CommandSpecV1 {
                program: "/usr/bin/python3".into(),
                args: vec!["-I".into(), "-S".into(), "-B".into(), "test.py".into()],
            },
            expected_failure_exit: 1,
        },
    );
    let agent = base(
        "a18-v2-agent",
        TaskWorkV1::Agent {
            adapter: AgentAdapterV1::ClaudeAgentSdk,
            profile: VerificationProfileV1::RustCargoTest,
            path_scope: vec!["src".into(), "tests/value.rs".into()],
            model: Some(AgentModelV1 {
                id: "model-a".into(),
                reasoning_effort: "high".into(),
                origin: AgentModelOriginV1::Picked,
            }),
        },
    );
    let legacy_agent = base(
        "a18-v2-agent-before-model",
        TaskWorkV1::Agent {
            adapter: AgentAdapterV1::CodexCli,
            profile: VerificationProfileV1::KagiroiDevelopmentCycle,
            path_scope: vec!["crates/sample".into()],
            model: None,
        },
    );
    let failed = base("a18-v2-failed", explicit.work.clone());
    let quarantined = base("a18-v2-quarantined", explicit.work.clone());
    let input = GuestBuildInputV1 {
        workload: GuestBuildWorkload::BuildHelpers,
        owner_episode_digest: format!("sha256:{}", "1".repeat(64)),
        source_generation: format!("sha256:{}", "2".repeat(64)),
        boot_artifacts_digest: format!("sha256:{}", "3".repeat(64)),
        kernel_sha256: "4".repeat(64),
        qemu_sha256: format!("sha256:{}", "5".repeat(64)),
        workload_image_digest: format!("sha256:{}", "6".repeat(64)),
    };
    let guest = CreateTaskRequestV1 {
        schema: GUEST_SCHEMA.into(),
        request_id: input.request_id(),
        intent: "verify fixed build".into(),
        service: "self-host-s1b".into(),
        source: SourceIdentityV1 {
            repository: "/source".into(),
            commit: "a".repeat(40),
        },
        work: TaskWorkV1::GuestBuild {
            input: input.clone(),
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 30_000,
            max_output_bytes: 1024,
            max_steps: 1,
            max_attempts: 1,
        },
    };
    let step = |name: &str| TaskEventV1::StepStarted { step: name.into() };
    let done = |name: &str, receipt: Value| TaskEventV1::ToolCompleted {
        step: name.into(),
        receipt,
    };
    let plans: Vec<(&'static str, CreateTaskRequestV1, Vec<TaskEventV1>)> = vec![
        (
            "v2_explicit_completed",
            explicit,
            vec![
                TaskEventV1::TaskAdmitted,
                TaskEventV1::WorkspaceCreated {
                    path: "/owned/workspace".into(),
                },
                step("reproduce"),
                done("reproduce", json!({"outcome": "exited", "exit_code": 1})),
                TaskEventV1::FileMutationPrepared {
                    patch_sha256: sha256(diff.as_bytes()),
                },
                step("verify"),
                done(
                    "verify",
                    json!({"outcome": "exited", "exit_code": 0, "artifacts": [
                        {"name": "verify.log", "sha256": "ab".repeat(32), "bytes": 3}]}),
                ),
                TaskEventV1::VerificationCompleted { passed: true },
                TaskEventV1::ApprovalRequested {
                    review: json!({"diff_sha256": "cd".repeat(32), "verified_git_tree": "e".repeat(40),
                                   "artifacts": [{"name": "review.diff", "sha256": "cd".repeat(32), "bytes": 9}]}),
                },
                TaskEventV1::ApprovalGranted {
                    approval: json!({"schema": "kagiroi.task.approval.v1", "approved_sequence": 10}),
                },
                step("reflect"),
                done("reflect", json!({"outcome": "exited", "exit_code": 0})),
                TaskEventV1::TaskCompleted {
                    reflection: json!({"schema": "kagiroi.task.reflection.v1", "commit": "f".repeat(40)}),
                },
            ],
        ),
        (
            "v2_agent_cancelled",
            agent,
            vec![
                TaskEventV1::TaskAdmitted,
                TaskEventV1::WorkspaceCreated {
                    path: "/owned/workspace".into(),
                },
                step("agent"),
                TaskEventV1::CancellationRequested,
                done(
                    "agent",
                    json!({"outcome": "cancelled", "child_reaped": true}),
                ),
                TaskEventV1::TaskCancelled,
            ],
        ),
        (
            "v2_agent_before_model_failed",
            legacy_agent,
            vec![
                TaskEventV1::TaskAdmitted,
                step("agent"),
                done("agent", json!({"outcome": "exited", "exit_code": 0})),
                TaskEventV1::TaskFailed {
                    reason: "fixture_end".into(),
                },
            ],
        ),
        (
            "v2_explicit_verification_failed",
            failed,
            vec![
                TaskEventV1::TaskAdmitted,
                TaskEventV1::WorkspaceCreated {
                    path: "/owned/workspace".into(),
                },
                step("verify"),
                done("verify", json!({"outcome": "exited", "exit_code": 1})),
                TaskEventV1::VerificationCompleted { passed: false },
            ],
        ),
        (
            "v2_explicit_quarantined",
            quarantined,
            vec![
                TaskEventV1::TaskAdmitted,
                step("reproduce"),
                TaskEventV1::TaskQuarantined {
                    reason: "restart_interrupted_effect_outcome_unknown_no_retry".into(),
                },
            ],
        ),
        (
            "v3_guest_build_verified",
            guest,
            vec![
                TaskEventV1::TaskAdmitted,
                step(GuestBuildWorkload::BuildHelpers.step()),
                TaskEventV1::GuestBuildFinished {
                    receipt: GuestBuildReceiptV1 {
                        input,
                        service_bundle: None,
                        outcome: GuestBuildOutcomeV1::Verified {
                            elf_sha256: "e".repeat(64),
                        },
                        capture: ArtifactRefV1 {
                            name: "guest-build-capture.json".into(),
                            sha256: sha256(b"receipt"),
                            bytes: 7,
                        },
                    },
                },
            ],
        ),
    ];
    let mut records = Vec::new();
    for (name, request, events) in plans {
        let mut task = store.submit(request).unwrap();
        for event in events {
            task = store.append(&task.task_id, task.sequence, event).unwrap();
        }
        records.push((name, task.task_id));
    }
    records
}

/// sha256 of a record's `events.log` and `head.json`.
pub(crate) fn a18_record_file_digests(store: &FileTaskStore, id: &str) -> (String, String) {
    let dir = store.task_dir(id).unwrap();
    (
        sha256(&fs::read(dir.join("events.log")).unwrap()),
        sha256(&fs::read(dir.join("head.json")).unwrap()),
    )
}

/// What the base commit's store wrote for `a18_v2_v3_records`: name, final
/// sequence, sha256 of `events.log` and `head.json`, and the final state
/// digest. The log holds every event's prior and next state digests.
const A18_GOLDEN: [(&str, u64, &str, &str, &str); 6] = [
    (
        "v2_explicit_completed",
        14,
        "74c33e0d371bed8c0a579097e39e58f90353621798a0102f9d2f252b52699ad8",
        "dc7f7247a4dc06f03daae8f654ba66c35026f29dfeaf3837d89f8cf79ec02505",
        "3f5130774b002ed8897e598c0b336d8158b249139572601c302a5461523d3210",
    ),
    (
        "v2_agent_cancelled",
        7,
        "216ee14dd167742053e398f48ae4d1d83bd764ba3decd81ac858dcacaad0ea1a",
        "b3a8efb495eea91164fd6c2f35ac400b5689beadbccb4ada948c68902ae33584",
        "d981ba56b228cf7bea7ef084389862e0f22319efc05e2cb50bd1091f1d4919d4",
    ),
    (
        "v2_agent_before_model_failed",
        5,
        "47fe188957e83e2b6035d96487a589e3741c596f342660bcdc638f9a5579afc9",
        "6bceddb5dc25f9054aa123f76d10272831f08f09a18a4b59711b66e41936a79c",
        "a9d46721e88d3597f8cd229b2c648a1faaaa71dde632c4b31ad96127c8e37085",
    ),
    (
        "v2_explicit_verification_failed",
        6,
        "b93a814221ab903577187e98ed3ddca2fe7d4c91344688d2afc32b84b4d5e597",
        "458a5598b63e96640e7d4bc5afd23e9fd07ed0949bd0c94da3614790e8cb9a97",
        "79b390c42b8d40ab648398a7015ac32d54b4e4f6307d042ac28da150767d3797",
    ),
    (
        "v2_explicit_quarantined",
        4,
        "95462a8f2c5b71e1e2adf3736c42ed0d3df0ba81ebb0ee89b140fa71a0614644",
        "9ccb693fc01459b05c85c971fe26c67edc304abd07b5bc8036f27ff35b4aafec",
        "59ca8f521acae399a832b067eac347423daa0af96111a6f7f812564730b1ae63",
    ),
    (
        "v3_guest_build_verified",
        4,
        "74c8661ae42008f7a76998cec2180688304a302e53a73a4fcef32204ef2992e2",
        "03b7e1d7bc3892ca3c60bed6b5b8809030e68d951059f2d798c6623adf21b91b",
        "e856b3662d29780c07a6957dbe4fa38c2b2851af61a80517d65f49f2dabfff99",
    ),
];

#[test]
fn a18_v2_and_v3_records_keep_their_bytes_and_state_digests() {
    let world = world();
    let records = a18_v2_v3_records(&world.store);
    assert_eq!(records.len(), A18_GOLDEN.len());
    for ((name, id), (golden, sequence, log, head, digest)) in records.iter().zip(A18_GOLDEN) {
        assert_eq!(*name, golden);
        let task = world.store.load(id).unwrap();
        assert_eq!(task.sequence, sequence, "{name}");
        assert!(task.external.is_none(), "{name}");
        assert_eq!(
            a18_record_file_digests(&world.store, id),
            (log.to_string(), head.to_string()),
            "{name}"
        );
        assert_eq!(state_digest(Some(&task)).unwrap(), digest, "{name}");
        assert_eq!(
            world.store.readability(id).unwrap(),
            TaskReadability::Verified(task),
            "{name}"
        );
    }
}

// ---- The v4 Task's life outside the acceptance IDs.

#[test]
fn create_v4_requests_are_validated_without_and_with_a_clock() {
    let valid = v4_request("validation");
    assert!(validate_request(&valid).is_ok());
    assert!(validate_request_at(&valid, NOW).is_ok());
    // The deadline is checked against the clock at creation only.
    assert!(validate_request_at(&valid, NOW + DAY).is_err());
    let mut far = valid.clone();
    if let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = &mut far.work
    {
        *expires_at_unix_ms = NOW + 30 * DAY + 1;
    }
    assert!(validate_request(&far).is_ok());
    assert!(validate_request_at(&far, NOW).is_err());
    let changed = |edit: &dyn Fn(&mut TaskWorkV1)| {
        let mut request = valid.clone();
        edit(&mut request.work);
        validate_request(&request)
    };
    let work = |edit: fn(
        &mut Vec<String>,
        &mut Vec<String>,
        &mut Vec<ExecuteProfileV1>,
        &mut u8,
        &mut Option<TaskFollowsV1>,
    )| {
        move |work: &mut TaskWorkV1| {
            let TaskWorkV1::ExternalResident {
                path_scope,
                read_scope,
                execute_profiles,
                max_candidates,
                follows,
                ..
            } = work
            else {
                unreachable!()
            };
            edit(
                path_scope,
                read_scope,
                execute_profiles,
                max_candidates,
                follows,
            )
        }
    };
    // Prefixes are written without a trailing slash: `tests` covers `tests/x`.
    assert!(changed(&work(|path, _, _, _, _| path.push("tests/unit/x.rs".into()))).is_ok());
    for refused in [
        work(|path, _, _, _, _| path.clear()),
        work(|path, _, _, _, _| path.push("tests/".into())),
        work(|path, _, _, _, _| path.push("Cargo.lock".into())),
        work(|path, _, _, _, _| path.push("src/lib.rs".into())),
        work(|path, _, _, _, _| path.push("../outside".into())),
        work(|_, read, _, _, _| read.push("src/".into())),
        work(|_, read, _, _, _| read.retain(|scope| scope != "tests")),
        work(|path, _, _, _, _| path.extend((0..32).map(|n| format!("tests/{n}")))),
        work(|_, read, _, _, _| read.extend((0..62).map(|n| format!("docs/{n}")))),
        work(|_, _, profiles, _, _| profiles.push(ExecuteProfileV1::RustCargoTest)),
        work(|_, _, _, candidates, _| *candidates = 0),
        work(|_, _, _, candidates, _| *candidates = 4),
        work(|_, _, _, _, follows| {
            *follows = Some(TaskFollowsV1 {
                task_id: "task-x".into(),
            })
        }),
        work(|_, _, _, _, follows| {
            *follows = Some(TaskFollowsV1 {
                task_id: task_id_for_request("validation"),
            })
        }),
    ] {
        assert!(changed(&refused).is_err());
    }
    // Execute sees the whole base tree: the owner accepts that exactly when
    // an execute may run.
    let visibility = |profiles: bool, visible: bool| {
        changed(&move |work: &mut TaskWorkV1| {
            let TaskWorkV1::ExternalResident {
                execute_profiles,
                base_tree_visible_to_execute,
                ..
            } = work
            else {
                unreachable!()
            };
            if !profiles {
                execute_profiles.clear();
            }
            *base_tree_visible_to_execute = visible;
        })
    };
    assert!(visibility(true, true).is_ok());
    assert!(visibility(false, false).is_ok());
    assert!(visibility(true, false).is_err());
    assert!(visibility(false, true).is_err());
    assert!(changed(&work(|_, _, profiles, _, _| profiles.clear())).is_err());
    let mut unstated = serde_json::to_value(&valid).unwrap();
    unstated["work"]
        .as_object_mut()
        .unwrap()
        .remove("base_tree_visible_to_execute");
    assert!(serde_json::from_value::<CreateTaskRequestV1>(unstated).is_err());
    assert!(
        changed(&work(|_, _, _, _, follows| {
            *follows = Some(TaskFollowsV1 {
                task_id: format!("task-{}", "b".repeat(64)),
            })
        }))
        .is_ok()
    );
}

#[test]
fn leave_and_cancel_complete_at_once_and_only_reduce() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "leave-cancel");
    admit(store, &id, 1, ResidentRoleV1::Writer);
    admit(store, &id, 2, ResidentRoleV1::Reader);
    make_writer(store, &id, 1);
    let (writer, reader) = (principal(1), principal(2));
    // Cancel answers the recorded state of an own operation.
    let message = request(store, &id, "message", interact("進捗"));
    let (_, posted) = recorded(operate_now(store, &id, &reader, &message).unwrap());
    let cancel = request(
        store,
        &id,
        "cancel-message",
        OperationInputV1::Cancel(CancelInputV1 {
            operation_id: posted.operation_id.clone(),
        }),
    );
    let (_, answered) = recorded(operate_now(store, &id, &reader, &cancel).unwrap());
    assert_eq!(answered.state, OperationStateV1::Succeeded);
    assert_eq!(
        answered.result,
        Some(OperationResultV1::Cancel {
            operation_id: posted.operation_id.clone(),
            state: OperationStateV1::Succeeded,
        })
    );
    // Another subject's operation, or none, is not found.
    for (who, target) in [
        (&writer, posted.operation_id.clone()),
        (&reader, format!("rop-{}", "7".repeat(64))),
    ] {
        let sent = request(
            store,
            &id,
            "cancel-other",
            OperationInputV1::Cancel(CancelInputV1 {
                operation_id: target,
            }),
        );
        assert_eq!(
            code(operate_now(store, &id, who, &sent)),
            ResidentErrorCode::NotFoundOrForbidden
        );
    }
    // A cancel of a change that has not started closes it (a later unit's
    // write, accepted and waiting).
    let waiting = accepted_directly(
        store,
        &id,
        &writer,
        "write-waiting",
        sample_input(OperationKindV1::Write),
    );
    let stop = request(
        store,
        &id,
        "cancel-write",
        OperationInputV1::Cancel(CancelInputV1 {
            operation_id: waiting.clone(),
        }),
    );
    let (_, stopped) = recorded(operate_now(store, &id, &writer, &stop).unwrap());
    assert_eq!(
        stopped.result,
        Some(OperationResultV1::Cancel {
            operation_id: waiting.clone(),
            state: OperationStateV1::Cancelled,
        })
    );
    assert_eq!(
        state(store, &id).operation(&waiting).unwrap().effect,
        Some(OperationEffectV1::None)
    );
    // The writer leaves: its writer role first, then its participation.
    let before = state(store, &id);
    let leave = request(
        store,
        &id,
        "leave",
        OperationInputV1::Leave(EmptyInputV1 {}),
    );
    let (_, left) = recorded(operate_now(store, &id, &writer, &leave).unwrap());
    assert_eq!(left.state, OperationStateV1::Succeeded);
    assert_eq!(left.effect, Some(OperationEffectV1::Committed));
    let after = state(store, &id);
    assert_eq!(after.writer, None);
    assert_eq!(after.writer_epoch, before.writer_epoch + 1);
    assert_eq!(after.grant_epoch, before.grant_epoch + 1);
    assert_eq!(
        left.result,
        Some(OperationResultV1::Left {
            grant_epoch: after.grant_epoch
        })
    );
    assert_eq!(after.residents[0].state, ResidentStateV1::Left);
    let again = request(store, &id, "after-leaving", interact("まだいる?"));
    assert_eq!(
        code(operate_now(store, &id, &writer, &again)),
        ResidentErrorCode::NotFoundOrForbidden
    );
    // One open leave per subject: a second one waits for the first.
    let first = request(
        store,
        &id,
        "leave-first",
        OperationInputV1::Leave(EmptyInputV1 {}),
    );
    let accepted = accept_operation(store, &id, &reader, &first, &generation(), NOW).unwrap();
    assert_eq!(accepted.view().state, OperationStateV1::Accepted);
    let second = request(
        store,
        &id,
        "leave-second",
        OperationInputV1::Leave(EmptyInputV1 {}),
    );
    let error = operate_now(store, &id, &reader, &second).unwrap_err();
    assert_eq!(error.code, ResidentErrorCode::ResourcesBusy);
    assert_eq!(error.retry, RetryClassV1::AfterWait);
    let (new, done) = recorded(operate_now(store, &id, &reader, &first).unwrap());
    assert!(!new);
    assert_eq!(done.effect, Some(OperationEffectV1::Committed));
    // A leave the owner overtook ends nothing of a later admission.
    admit(store, &id, 3, ResidentRoleV1::Reader);
    let third = principal(3);
    let late = request(
        store,
        &id,
        "leave-late",
        OperationInputV1::Leave(EmptyInputV1 {}),
    );
    accept_operation(store, &id, &third, &late, &generation(), NOW).unwrap();
    change_grant(
        store,
        &id,
        &subject(3),
        GrantChangeV1::Revoked,
        "owner_revoked",
    )
    .unwrap();
    readmit(store, &id, 3, ResidentRoleV1::Reader);
    let (_, overtaken) = recorded(operate_now(store, &id, &third, &late).unwrap());
    assert_eq!(overtaken.state, OperationStateV1::Succeeded);
    assert_eq!(overtaken.effect, Some(OperationEffectV1::None));
    let readmitted = state(store, &id);
    assert_eq!(
        readmitted
            .residents
            .iter()
            .find(|resident| resident.subject_id == subject(3))
            .unwrap()
            .state,
        ResidentStateV1::Active
    );
}

#[test]
fn observe_shows_own_operations_and_event_summaries_without_inputs() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "observe");
    admit(store, &id, 1, ResidentRoleV1::Reader);
    admit(store, &id, 2, ResidentRoleV1::Reader);
    let secret = "誰にも見せない本文";
    let mine = request(store, &id, "mine", interact(secret));
    let (_, own) = recorded(operate_now(store, &id, &principal(1), &mine).unwrap());
    let theirs = request(store, &id, "theirs", interact("他の住人"));
    let (_, other) = recorded(operate_now(store, &id, &principal(2), &theirs).unwrap());
    let input = |view: ObserveViewV1, operation_id: Option<String>| ObserveInputV1 {
        view,
        operation_id,
        after: None,
        limit: None,
    };
    let task = observe(
        store,
        &id,
        &principal(1),
        &input(ObserveViewV1::Task, None),
        NOW,
    )
    .unwrap();
    assert_eq!(task["own_operations_recorded"], 1);
    assert_eq!(task["external"]["scope"], SCOPE);
    let shown = observe(
        store,
        &id,
        &principal(1),
        &input(ObserveViewV1::Operation, Some(own.operation_id.clone())),
        NOW,
    )
    .unwrap();
    assert_eq!(shown["operation"]["operation_id"], json!(own.operation_id));
    assert_eq!(
        observe(
            store,
            &id,
            &principal(1),
            &input(ObserveViewV1::Operation, Some(other.operation_id)),
            NOW,
        )
        .unwrap_err()
        .code,
        ResidentErrorCode::NotFoundOrForbidden
    );
    let events = observe(
        store,
        &id,
        &principal(2),
        &ObserveInputV1 {
            view: ObserveViewV1::Events,
            operation_id: None,
            after: Some(1),
            limit: Some(128),
        },
        NOW,
    )
    .unwrap();
    let listed = events["events"].to_string();
    assert!(!listed.contains(secret) && !listed.contains("conn-") && !listed.contains("presence"));
    assert_eq!(events["events"][0]["sequence"], 2);
    let sequence = store.load(&id).unwrap().sequence;
    let ahead = ObserveInputV1 {
        view: ObserveViewV1::Events,
        operation_id: None,
        after: Some(sequence + 1),
        limit: None,
    };
    assert_eq!(
        observe(store, &id, &principal(2), &ahead, NOW)
            .unwrap_err()
            .code,
        ResidentErrorCode::InvalidInput
    );
    assert_eq!(store.load(&id).unwrap().sequence, sequence);
}

#[test]
fn the_owners_list_shows_proposals_and_which_task_came_of_one() {
    use crate::index::{RecordIntegrity, task_summary};
    let world = world();
    let store = &world.store;
    let row = |id: &str| task_summary(&store.load(id).unwrap(), &RecordIntegrity::Verified);
    let id = ready(store, "proposes");
    admit(store, &id, 1, ResidentRoleV1::Reader);
    assert_eq!(row(&id)["proposals"], json!([]));
    let said = request(store, &id, "said", interact("一覧に出さない発言"));
    recorded(operate_now(store, &id, &principal(1), &said).unwrap());
    let mut newest = String::new();
    for n in 0..=MAX_LISTED_PROPOSALS {
        let input = OperationInputV1::Interact(InteractInputV1 {
            panel: InteractPanelV1::NextWork,
            action: InteractActionV1::Propose,
            text: format!("提案{n}"),
            path_scope: Some(vec!["tests".into()]),
        });
        let asked = request(store, &id, &format!("next-{n}"), input);
        let (_, view) = recorded(operate_now(store, &id, &principal(1), &asked).unwrap());
        newest = view.operation_id;
    }
    let listed = row(&id);
    let proposals = listed["proposals"].as_array().unwrap();
    assert_eq!(proposals.len(), MAX_LISTED_PROPOSALS);
    assert_eq!(proposals[0]["operation_id"], newest);
    assert_eq!(proposals[0]["text"], format!("提案{MAX_LISTED_PROPOSALS}"));
    assert_eq!(proposals[0]["path_scope"], json!(["tests"]));
    assert!(proposals[0]["display_name"].is_string());
    assert!(!listed.to_string().contains("一覧に出さない発言"));
    assert_eq!(listed["from_proposal"], Value::Null);
    // The Task the owner made of it names it; nothing else does.
    let made = ready(store, &format!("next-{newest}-u0001"));
    assert_eq!(row(&made)["from_proposal"], json!(newest));
    for other in [
        "next-1".into(),
        format!("next-{newest}-u"),
        format!("x-{newest}-u1"),
    ] {
        assert_eq!(proposal_of(&other), None, "{other}");
    }
    // Another resident still sees only its own operations.
    admit(store, &id, 2, ResidentRoleV1::Reader);
    let input = ObserveInputV1 {
        view: ObserveViewV1::Events,
        operation_id: None,
        after: None,
        limit: None,
    };
    let seen = observe(store, &id, &principal(2), &input, NOW).unwrap();
    assert!(!json!(seen).to_string().contains("提案"));
}

#[test]
fn owner_functions_check_presence_and_only_reduce_without_it() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "owner");
    // Admission and writer assignment need a presence record of their
    // purpose, bound to exactly that change (contract 9).
    let first = admission(1, ResidentRoleV1::Writer);
    let epoch = state(store, &id).grant_epoch;
    assert_eq!(
        admit_resident(
            store,
            &id,
            &first,
            &presence(
                PresencePurposeV1::AssignWriter,
                admission_binding_sha256(&id, epoch, &first)
            ),
            NOW,
        )
        .unwrap_err()
        .code,
        ResidentErrorCode::PresenceInvalid
    );
    let mut narrower = first.clone();
    narrower.operations = vec![OperationKindV1::Interact];
    for other in [
        admission_presence(&id, epoch, &narrower),
        admission_presence(&format!("task-{}", "8".repeat(64)), epoch, &first),
        admission_presence(&id, epoch + 1, &first),
    ] {
        assert_eq!(
            code(admit_resident(store, &id, &first, &other, NOW)),
            ResidentErrorCode::PresenceInvalid
        );
    }
    let mut unverified = admission_presence(&id, epoch, &first);
    unverified.user_verified = false;
    assert_eq!(
        code(admit_resident(
            store,
            &id,
            &admission(1, ResidentRoleV1::Writer),
            &unverified,
            NOW
        )),
        ResidentErrorCode::PresenceInvalid
    );
    admit(store, &id, 1, ResidentRoleV1::Writer);
    admit(store, &id, 2, ResidentRoleV1::Reader);
    // The same subject is not admitted twice; nor is its connection reused.
    assert_eq!(
        code(admit_resident(
            store,
            &id,
            &first,
            &admission_presence_now(store, &id, &first),
            NOW
        )),
        ResidentErrorCode::InvalidInput
    );
    // The reducer refuses an admission whose presence is bound to another.
    let task = store.load(&id).unwrap();
    let third = admission(3, ResidentRoleV1::Reader);
    let forged = ResidentAdmittedV1 {
        resident_session_id: third.resident_session_id.clone(),
        admission_request_id: third.admission_request_id.clone(),
        subject_id: third.subject_id.clone(),
        connection_id: third.connection_id.clone(),
        display_name: third.display_name.clone(),
        provider: third.provider.clone(),
        provider_verified: third.provider_verified,
        role: third.role,
        operations: third.operations.clone(),
        expires_at_unix_ms: third.expires_at_unix_ms,
        grant_epoch: task.external.as_ref().unwrap().grant_epoch + 1,
        presence: admission_presence_now(store, &id, &first),
        oauth: None,
    };
    assert!(matches!(
        store.append(&id, task.sequence, TaskEventV1::ResidentAdmitted(forged)),
        Err(TaskError::InvalidTransition(_))
    ));
    assert_eq!(
        code(assign_writer(store, &id, Some(&subject(1)), None)),
        ResidentErrorCode::PresenceRequired
    );
    assert_eq!(
        code(assign_writer(
            store,
            &id,
            Some(&subject(2)),
            Some(&writer_presence(store, &id, 2))
        )),
        ResidentErrorCode::InvalidInput
    );
    // A presence bound to another subject, other operations or another
    // writer epoch is not this change's.
    let epoch = state(store, &id).writer_epoch;
    for other in [
        writer_binding_sha256(&id, &subject(2), epoch, &first.operations),
        writer_binding_sha256(&id, &subject(1), epoch, &[OperationKindV1::Read]),
        writer_binding_sha256(&id, &subject(1), epoch + 1, &first.operations),
    ] {
        let other = presence(PresencePurposeV1::AssignWriter, other);
        assert_eq!(
            code(assign_writer(store, &id, Some(&subject(1)), Some(&other))),
            ResidentErrorCode::PresenceInvalid
        );
    }
    let assigned = make_writer(store, &id, 1);
    assert_eq!(
        assigned.external.as_ref().unwrap().writer.as_deref(),
        Some(subject(1).as_str())
    );
    // Withdrawing the writer role releases the writer first.
    let reduced = change_grant(
        store,
        &id,
        &subject(1),
        GrantChangeV1::RoleChanged,
        "owner_reduced",
    )
    .unwrap();
    let reduced = reduced.external.unwrap();
    assert_eq!(reduced.writer, None);
    assert_eq!(reduced.writer_epoch, 2);
    assert_eq!(reduced.residents[0].role, ResidentRoleV1::Reader);
    assert_eq!(reduced.residents[0].state, ResidentStateV1::Active);
    // Releasing when no one writes changes nothing.
    let sequence = store.load(&id).unwrap().sequence;
    assign_writer(store, &id, None, None).unwrap();
    assert_eq!(store.load(&id).unwrap().sequence, sequence);
    // A revoked subject may come back over its own connection, with a new
    // admission request (each is decided once).
    change_grant(
        store,
        &id,
        &subject(2),
        GrantChangeV1::Revoked,
        "owner_revoked",
    )
    .unwrap();
    readmit(store, &id, 2, ResidentRoleV1::Writer);
    assert_eq!(
        state(store, &id).residents[1].state,
        ResidentStateV1::Active
    );
    // A v2 Task has no residents.
    let v2 = store.submit(v2_request("owner-v2")).unwrap();
    assert_eq!(
        code(admit_resident(
            store,
            &v2.task_id,
            &third,
            &admission_presence(&v2.task_id, 0, &third),
            NOW
        )),
        ResidentErrorCode::NotFoundOrForbidden
    );
}

#[test]
fn a_review_needs_a_passed_candidate_and_an_approval_needs_presence() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "review");
    let append = |event: TaskEventV1| {
        let task = store.load(&id).unwrap();
        store.append(&id, task.sequence, event)
    };
    let (operation_id, fixed) = fixing_started(store, &id);
    let review = json!({"fix_id": fixed.fix_id, "diff_sha256": "b".repeat(64)});
    // No fixed candidate, or one not verified: no review.
    assert!(
        append(TaskEventV1::ApprovalRequested {
            review: review.clone()
        })
        .is_err()
    );
    // A fix is made only by a started validate's run, for its own IDs, at
    // the saved candidate.
    let mut foreign = fixed.clone();
    foreign.fix_id = "fix-other".into();
    assert!(append(TaskEventV1::ResidentCandidateFixed(foreign)).is_err());
    let mut elsewhere = fixed.clone();
    elsewhere.manifest_sha256 = "a".repeat(64);
    assert!(append(TaskEventV1::ResidentCandidateFixed(elsewhere)).is_err());
    let mut other_profile = fixed.clone();
    other_profile.profile = VerificationProfileV1::KagiroiDevelopmentCycle;
    assert!(append(TaskEventV1::ResidentCandidateFixed(other_profile)).is_err());
    let verifying = append(TaskEventV1::ResidentCandidateFixed(fixed.clone())).unwrap();
    assert_eq!(
        verifying.external.unwrap().status,
        ExternalStatusV1::Verifying
    );
    assert!(
        append(TaskEventV1::ApprovalRequested {
            review: review.clone()
        })
        .is_err()
    );
    append(TaskEventV1::ResidentVerificationFinished(
        ResidentVerificationFinishedV1 {
            verification_id: fixed.verification_id.clone(),
            fix_id: fixed.fix_id.clone(),
            passed: true,
            outcome: VerificationOutcomeV1::Completed,
            evidence_refs: Vec::new(),
        },
    ))
    .unwrap();
    // The validate is still open: no review yet.
    assert!(
        append(TaskEventV1::ApprovalRequested {
            review: review.clone()
        })
        .is_err()
    );
    append(validated(&operation_id, &fixed, true)).unwrap();
    let waiting = append(TaskEventV1::ApprovalRequested { review }).unwrap();
    assert_eq!(waiting.state, TaskState::AwaitingApproval);
    assert_eq!(
        waiting.external.unwrap().status,
        ExternalStatusV1::AwaitingReview
    );
    // An approval without the owner's presence is refused by the reducer.
    assert!(
        append(TaskEventV1::ApprovalGranted {
            approval: json!({"approved_sequence": 5})
        })
        .is_err()
    );
    // The owner may take the review back.
    assert_eq!(withdraw_review(store, &id).unwrap().state, TaskState::Ready);
    assert_eq!(
        withdraw_review(store, &id).unwrap_err().code,
        ResidentErrorCode::TaskNotReady
    );
}

#[test]
fn v4_and_older_tasks_refuse_each_others_events() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "kinds");
    let task = store.load(&id).unwrap();
    for event in [
        TaskEventV1::FileMutationPrepared {
            patch_sha256: "a".repeat(64),
        },
        TaskEventV1::VerificationCompleted { passed: true },
        TaskEventV1::StepStarted {
            step: "agent".into(),
        },
    ] {
        assert!(matches!(
            store.append(&id, task.sequence, event),
            Err(TaskError::InvalidTransition(_))
        ));
    }
    let v2 = store.submit(v2_request("kinds-v2")).unwrap();
    assert!(v2.external.is_none());
    for event in one_event_of_each_kind() {
        assert!(matches!(
            store.append(&v2.task_id, v2.sequence, event),
            Err(TaskError::InvalidTransition(_))
        ));
    }
    // A forged acceptance is no state: wrong key, stale epoch, non-canonical input.
    admit(store, &id, 1, ResidentRoleV1::Reader);
    let task = store.load(&id).unwrap();
    let who = principal(1);
    let input = interact("偽造");
    let key = op_key(who.connection_id(), who.subject_id(), &id, "forged");
    let genuine = ResidentOperationAcceptedV1 {
        operation_id: operation_id_for(&key),
        op_key: key,
        request_id: "forged".into(),
        subject_id: who.subject_id().into(),
        connection_id: who.connection_id().into(),
        operation: OperationKindV1::Interact,
        input: Some(serde_json::to_value(&input).unwrap()),
        input_ref: None,
        input_sha256: input_sha256(&input, None),
        grant_epoch: 1,
        writer_epoch: None,
        workspace_revision: None,
        reservation: None,
        deadline_unix_ms: NOW,
        generation_id: generation().generation_id,
    };
    let forged: [fn(&mut ResidentOperationAcceptedV1); 5] = [
        |event| event.request_id = "another".into(),
        |event| event.grant_epoch = 0,
        |event| event.input_sha256 = "0".repeat(64),
        |event| {
            event.input.as_mut().unwrap()["unknown"] = json!(null);
        },
        |event| event.writer_epoch = Some(0),
    ];
    for forge in forged {
        let mut event = genuine.clone();
        forge(&mut event);
        assert!(matches!(
            store.append(
                &id,
                task.sequence,
                TaskEventV1::ResidentOperationAccepted(event)
            ),
            Err(TaskError::InvalidTransition(_))
        ));
    }
    assert!(
        store
            .append(
                &id,
                task.sequence,
                TaskEventV1::ResidentOperationAccepted(genuine)
            )
            .is_ok()
    );
}

// ---- Review fixes: recovery never stops a host, the Task's end always fits,
// cancellation never waits, no existence oracle, bound presence, not ready.

#[test]
fn a_candidate_area_this_code_did_not_create_quarantines_the_task_not_the_host() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let world = world();
    let store = &world.store;
    let admitted = |name: &str| {
        let submitted = store.submit(v4_request(name)).unwrap();
        store
            .append(
                &submitted.task_id,
                submitted.sequence,
                TaskEventV1::TaskAdmitted,
            )
            .unwrap();
        let area = store
            .task_dir(&submitted.task_id)
            .unwrap()
            .join(CANDIDATE_AREA);
        (submitted.task_id, area)
    };
    // What a stop right after creating the area leaves: that area.
    let (empty, area) = admitted("area-empty");
    fs::DirBuilder::new().mode(0o700).create(&area).unwrap();
    // Wider than private, with content, or a link: never used or repaired.
    let (wide, wide_area) = admitted("area-wide");
    fs::DirBuilder::new()
        .mode(0o755)
        .create(&wide_area)
        .unwrap();
    fs::set_permissions(&wide_area, fs::Permissions::from_mode(0o755)).unwrap();
    let (filled, filled_area) = admitted("area-filled");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&filled_area)
        .unwrap();
    fs::write(filled_area.join("planted"), b"x").unwrap();
    let (linked, linked_area) = admitted("area-linked");
    std::os::unix::fs::symlink(store.root(), &linked_area).unwrap();
    let report = crate::runner::recover_interrupted_report(store).unwrap();
    assert!(report.held.is_empty());
    assert_eq!(store.load(&empty).unwrap().state, TaskState::Ready);
    for id in [&wide, &filled, &linked] {
        let task = store.load(id).unwrap();
        assert_eq!(task.state, TaskState::Quarantined, "{id}");
        assert_eq!(
            task.terminal_reason.as_deref(),
            Some(UNTRUSTED_CANDIDATE_AREA)
        );
    }
    assert_eq!(
        fs::metadata(&wide_area).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(filled_area.join("planted").exists());
    assert!(
        fs::symlink_metadata(&linked_area)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // The dispatcher's admission does the same.
    let submitted = store.submit(v4_request("area-dispatch")).unwrap();
    let area = store
        .task_dir(&submitted.task_id)
        .unwrap()
        .join(CANDIDATE_AREA);
    fs::DirBuilder::new().mode(0o700).create(&area).unwrap();
    fs::write(area.join("planted"), b"x").unwrap();
    let outcome = crate::runner::dispatch_task_with(
        store,
        &submitted.task_id,
        &crate::runner::RunnerConfig::default(),
    )
    .unwrap();
    let crate::runner::DispatchOutcome::Finished(task) = outcome else {
        panic!("admission did not finish");
    };
    assert_eq!(task.state, TaskState::Quarantined);
}

#[test]
fn a_failed_resident_recovery_holds_that_task_and_the_others_recover() {
    let world = world();
    let store = &world.store;
    let mut ids = Vec::new();
    for name in ["held-a", "held-b"] {
        let id = ready(store, name);
        admit(store, &id, 1, ResidentRoleV1::Reader);
        let sent = request(store, &id, "open", interact("再起動の前"));
        accept_operation(store, &id, &principal(1), &sent, &generation(), NOW).unwrap();
        ids.push(id);
    }
    ids.sort();
    let first = store.task_dir(&ids[0]).unwrap();
    let before = record_digests(&first);
    // The first Task's own recovery fails: the read after the one that found
    // it to be a resident Task is refused.
    crate::store::install_test_boundary("before_record_replay", || {
        crate::store::install_test_boundary("before_record_replay", || {
            Err(TaskError::Io("injected_recovery_failure".into()))
        });
        Ok(())
    });
    let report = crate::runner::recover_interrupted_report(store).unwrap();
    assert_eq!(report.held, vec![(ids[0].clone(), "task_store_io")]);
    assert_eq!(record_digests(&first), before);
    let recovered = state(store, &ids[1]);
    assert!(
        recovered
            .operations
            .iter()
            .all(|entry| !entry.state.is_open())
    );
    // A later start decides the held Task like any other.
    let report = crate::runner::recover_interrupted_report(store).unwrap();
    assert!(report.held.is_empty());
    assert!(
        state(store, &ids[0])
            .operations
            .iter()
            .all(|entry| !entry.state.is_open())
    );
}

/// An acceptance of `input` by `who` on an in-memory record.
fn acceptance_of(
    task: &TaskSnapshotV1,
    who: &ResidentPrincipal,
    request_id: &str,
    input: &OperationInputV1,
) -> TaskEventV1 {
    let key = op_key(
        who.connection_id(),
        who.subject_id(),
        &task.task_id,
        request_id,
    );
    TaskEventV1::ResidentOperationAccepted(ResidentOperationAcceptedV1 {
        operation_id: operation_id_for(&key),
        op_key: key,
        request_id: request_id.into(),
        subject_id: who.subject_id().into(),
        connection_id: who.connection_id().into(),
        operation: input.kind(),
        input: Some(serde_json::to_value(input).unwrap()),
        input_ref: None,
        input_sha256: input_sha256(input, None),
        grant_epoch: task.external.as_ref().unwrap().grant_epoch,
        writer_epoch: None,
        workspace_revision: None,
        reservation: None,
        deadline_unix_ms: NOW,
        generation_id: generation().generation_id,
    })
}

#[test]
fn record_only_operations_no_one_completes_are_closed_by_the_runtime() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "overdue");
    admit(store, &id, 1, ResidentRoleV1::Reader);
    let sent = request(store, &id, "message", interact("届かない応答"));
    let operation_id = accept_operation(store, &id, &principal(1), &sent, &generation(), NOW)
        .unwrap()
        .view()
        .operation_id
        .clone();
    change_grant(
        store,
        &id,
        &subject(1),
        GrantChangeV1::Revoked,
        "owner_revoked",
    )
    .unwrap();
    // Its subject can no longer resend it.
    assert_eq!(
        code(operate_now(store, &id, &principal(1), &sent)),
        ResidentErrorCode::NotFoundOrForbidden
    );
    // Before its deadline the runtime leaves it to its request.
    let deadline = NOW + SHORT_OPERATION_BUDGET_MS;
    assert!(close_overdue(store, &id, deadline - 1).unwrap().is_none());
    let closed = close_overdue(store, &id, deadline).unwrap().unwrap();
    assert_eq!(
        closed
            .external
            .unwrap()
            .operation(&operation_id)
            .unwrap()
            .state,
        OperationStateV1::Succeeded
    );
    assert!(close_overdue(store, &id, NOW + DAY).unwrap().is_none());
}

/// A writer assignment's presence is bound to the Task's writer epoch before
/// the change (#445 review): a record made at epoch N is refused once the
/// Task is at N+1, by the entrance and by the reducer, and the record that
/// made a subject the writer does not make it the writer again after a
/// release.
#[test]
fn a_writer_presence_of_an_earlier_writer_epoch_is_refused() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "writer-epoch");
    admit(store, &id, 1, ResidentRoleV1::Writer);
    admit(store, &id, 2, ResidentRoleV1::Writer);
    let epoch = state(store, &id).writer_epoch;
    let stale = writer_presence(store, &id, 1);
    make_writer(store, &id, 2);
    assert_eq!(state(store, &id).writer_epoch, epoch + 1);
    assert_eq!(
        code(assign_writer(store, &id, Some(&subject(1)), Some(&stale))),
        ResidentErrorCode::PresenceInvalid
    );
    let task = store.load(&id).unwrap();
    let replayed = TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
        subject_id: Some(subject(1)),
        writer_epoch: epoch + 2,
        presence: Some(stale),
    });
    assert!(matches!(
        store.append(&id, task.sequence, replayed),
        Err(TaskError::InvalidTransition(_))
    ));
    assert_eq!(
        state(store, &id).writer.as_deref(),
        Some(subject(2).as_str())
    );
    // At epoch N+1 a record for N+1 is the one that counts; after a release
    // (N+2 -> N+3) it no longer matches.
    let current = writer_presence(store, &id, 1);
    assign_writer(store, &id, Some(&subject(1)), Some(&current)).unwrap();
    assign_writer(store, &id, None, None).unwrap();
    assert_eq!(state(store, &id).writer_epoch, epoch + 3);
    assert_eq!(
        code(assign_writer(store, &id, Some(&subject(1)), Some(&current))),
        ResidentErrorCode::PresenceInvalid
    );
    let again = make_writer(store, &id, 1);
    assert_eq!(again.external.unwrap().writer, Some(subject(1)));
}

/// An admission's presence is bound to the Task's grant epoch before it, and
/// an admission request is decided once (#445 review): after a revoke, the
/// same admission with the same record is refused by the entrance and by the
/// reducer, a fresh record does not reuse the request either, and a new
/// request of the same subject on its own connection is admitted.
#[test]
fn an_admission_record_is_not_replayed_after_a_revoke() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "admission-replay");
    let first = admission(1, ResidentRoleV1::Reader);
    let record = admission_presence_now(store, &id, &first);
    admit_resident(store, &id, &first, &record, NOW).unwrap();
    change_grant(
        store,
        &id,
        &subject(1),
        GrantChangeV1::Revoked,
        "owner_revoked",
    )
    .unwrap();
    let event = |presence: &OwnerPresenceRecordV1, grant_epoch: u64| {
        TaskEventV1::ResidentAdmitted(ResidentAdmittedV1 {
            resident_session_id: first.resident_session_id.clone(),
            admission_request_id: first.admission_request_id.clone(),
            subject_id: first.subject_id.clone(),
            connection_id: first.connection_id.clone(),
            display_name: first.display_name.clone(),
            provider: first.provider.clone(),
            provider_verified: first.provider_verified,
            role: first.role,
            operations: first.operations.clone(),
            expires_at_unix_ms: first.expires_at_unix_ms,
            grant_epoch,
            presence: presence.clone(),
            oauth: None,
        })
    };
    // The same admission and record.
    assert_eq!(
        code(admit_resident(store, &id, &first, &record, NOW)),
        ResidentErrorCode::PresenceInvalid
    );
    let task = store.load(&id).unwrap();
    let next = task.external.as_ref().unwrap().grant_epoch + 1;
    assert!(matches!(
        store.append(&id, task.sequence, event(&record, next)),
        Err(TaskError::InvalidTransition(_))
    ));
    // A fresh record for the same admission request.
    let fresh = admission_presence_now(store, &id, &first);
    assert_eq!(
        code(admit_resident(store, &id, &first, &fresh, NOW)),
        ResidentErrorCode::InvalidInput
    );
    assert!(matches!(
        store.append(&id, task.sequence, event(&fresh, next)),
        Err(TaskError::InvalidTransition(_))
    ));
    assert_eq!(store.load(&id).unwrap().sequence, task.sequence);
    // A new admission request of the same subject over its own connection.
    let mut again = first.clone();
    again.admission_request_id = "admission-1-again".into();
    let admitted = admit_resident(
        store,
        &id,
        &again,
        &admission_presence_now(store, &id, &again),
        NOW,
    )
    .unwrap();
    assert_eq!(
        admitted.external.unwrap().residents[0].state,
        ResidentStateV1::Active
    );
}

// Work unit 3 (#447): the candidate, runs and their stops.
#[path = "resident_exec_tests.rs"]
mod exec;

#[test]
fn consultation_is_single_use_and_only_its_bound_measurement_can_follow() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "build-id-consultation");
    admit(store, &id, 1, ResidentRoleV1::Writer);
    make_writer(store, &id, 1);
    let ask = request(store, &id, "ask", sample_input(OperationKindV1::Consult));
    let send = |r: &OperationRequestV1| operate_now(store, &id, &principal(1), r);
    let (_, issued) = recorded(send(&ask).unwrap());
    let mut changed = ask.clone();
    if let OperationInputV1::Consult(ref mut observation) = changed.input {
        observation.expected_build_sha256 = "f".repeat(64);
    }
    assert_eq!(code(send(&changed)), Code::RequestConflict);
    changed = ask.clone();
    changed.request_id = "second".into();
    assert_eq!(code(send(&changed)), Code::RequestConflict);
    let mut report = request(
        store,
        &id,
        "measured",
        sample_input(OperationKindV1::ReportMeasurement),
    );
    if let OperationInputV1::ReportMeasurement(ref mut r) = report.input {
        r.consult_operation_id = issued.operation_id.clone();
        r.consult_input_sha256 = issued.input_sha256.clone();
    }
    assert_eq!(code(send(&report)), Code::RequestConflict);
    start_operation(store, &id, &issued.operation_id, "mac-session").unwrap();
    // The reply here is a state-machine fixture, with no provider invocation.
    let result = OperationResultV1::Advice {
        local_fixture: true,
        request_sha256: issued.input_sha256.clone(),
        advice: consult::Advice {
            session_id: "abcdefab-abcd-abcd-abcd-abcdefabcdef".into(),
            hypothesis: "old image".into(),
            measurement: consult::Measurement::ReadBootImageId,
            expected_result: "image identity differs".into(),
            uncertainty: "installed version".into(),
        },
    };
    finish_operation(
        store,
        &id,
        &issued.operation_id,
        OperationOutcomeV1::Succeeded,
        OperationEffectV1::None,
        ReclaimV1::Done,
        result.clone(),
        vec![],
    )
    .unwrap();
    assert_eq!(recorded(send(&ask).unwrap()).1.result, Some(result));
    let mut mismatch = report.clone();
    if let OperationInputV1::ReportMeasurement(ref mut r) = mismatch.input {
        r.input_sha256 = "f".repeat(64);
    }
    assert_eq!(code(send(&mismatch)), Code::RequestConflict);
    assert_eq!(
        recorded(send(&report).unwrap()).1.result,
        Some(OperationResultV1::MeasurementReported)
    );
    assert!(!recorded(send(&report).unwrap()).0);
}

#[test]
fn consultation_lost_after_start_never_issues_a_second_call() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "lost-consultation");
    admit(store, &id, 1, ResidentRoleV1::Writer);
    make_writer(store, &id, 1);
    let ask = request(store, &id, "ask", sample_input(OperationKindV1::Consult));
    let send = |r: &OperationRequestV1| operate_now(store, &id, &principal(1), r);
    let (_, issued) = recorded(send(&ask).unwrap());
    start_operation(store, &id, &issued.operation_id, "lost-provider").unwrap();
    crate::runner::recover_interrupted(store).unwrap();
    let (new, repeated) = recorded(send(&ask).unwrap());
    assert!(!new);
    assert_eq!(repeated.state, OperationStateV1::Unknown);
    assert!(
        state(store, &id)
            .blocked_by_unknown
            .contains(&issued.operation_id)
    );
    let mut second = ask;
    second.request_id = "second-call".into();
    assert!(send(&second).is_err());
}

#[test]
fn validate_and_handoff_refuse_what_they_cannot_do_before_anything_is_recorded() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "unavailable");
    admit(store, &id, 1, ResidentRoleV1::Writer);
    make_writer(store, &id, 1);
    let who = principal(1);
    let before = record_digests(&store.task_dir(&id).unwrap());
    // Nothing saved yet: no candidate to fix; a handoff only to a subject
    // admitted with the writer role.
    let validate = request(
        store,
        &id,
        "validate",
        sample_input(OperationKindV1::Validate),
    );
    assert_eq!(
        code(operate_now(store, &id, &who, &validate)),
        ResidentErrorCode::InvalidInput
    );
    let handoff = request(
        store,
        &id,
        "handoff",
        sample_input(OperationKindV1::Handoff),
    );
    assert_eq!(
        code(operate_now(store, &id, &who, &handoff)),
        ResidentErrorCode::NotFoundOrForbidden
    );
    // Stale epochs are said first; a request naming a boot is stale before
    // that.
    let mut stale = request(store, &id, "stale", sample_input(OperationKindV1::Validate));
    stale.expected_workspace_revision = Some(1);
    stale.writer_epoch = Some(0);
    assert_eq!(
        code(operate_now(store, &id, &who, &stale)),
        ResidentErrorCode::StaleWriter
    );
    stale.boot_id = Some("boot-1".into());
    assert_eq!(
        code(operate_now(store, &id, &who, &stale)),
        ResidentErrorCode::StaleBoot
    );
    assert_eq!(record_digests(&store.task_dir(&id).unwrap()), before);
    // Without execute profiles, execute is unavailable for good.
    let mut request_without = v4_request("no-execute");
    if let TaskWorkV1::ExternalResident {
        execute_profiles,
        base_tree_visible_to_execute,
        ..
    } = &mut request_without.work
    {
        execute_profiles.clear();
        *base_tree_visible_to_execute = false;
    }
    let submitted = store.submit(request_without).unwrap();
    crate::runner::dispatch_task_with(
        store,
        &submitted.task_id,
        &crate::runner::RunnerConfig::default(),
    )
    .unwrap();
    admit(store, &submitted.task_id, 1, ResidentRoleV1::Writer);
    let OperationReplyV1::Read(described) = operate_now(
        store,
        &submitted.task_id,
        &who,
        &request(
            store,
            &submitted.task_id,
            "describe",
            sample_input(OperationKindV1::Describe),
        ),
    )
    .unwrap() else {
        panic!("not a read");
    };
    let available = described["participant"]["available"].to_string();
    assert!(available.contains("interact") && !available.contains("execute"));
    assert_eq!(
        described["participant"]["task"]["execute_profiles"],
        json!([])
    );
    assert_eq!(
        described["participant"]["task"]["base_tree_visible_to_execute"],
        false
    );
}

#[test]
fn a_task_that_is_not_ready_says_so() {
    let world = world();
    let store = &world.store;
    let id = ready(store, "not-ready");
    admit(store, &id, 1, ResidentRoleV1::Reader);
    awaiting_review(store, &id);
    let sent = request(store, &id, "message", interact("承認待ち"));
    let error = operate_now(store, &id, &principal(1), &sent).unwrap_err();
    assert_eq!(error.code, ResidentErrorCode::TaskNotReady);
    assert_eq!(error.retry, RetryClassV1::ObserveFirst);
    // Leaving does not wait for the review.
    let leave = request(
        store,
        &id,
        "leave",
        OperationInputV1::Leave(EmptyInputV1 {}),
    );
    let (_, left) = recorded(operate_now(store, &id, &principal(1), &leave).unwrap());
    assert_eq!(left.state, OperationStateV1::Succeeded);
    // Nothing is admitted into a Task the dispatcher has not admitted yet.
    let submitted = store.submit(v4_request("not-admitted")).unwrap();
    let second = admission(2, ResidentRoleV1::Reader);
    assert_eq!(
        code(admit_resident(
            store,
            &submitted.task_id,
            &second,
            &admission_presence(&submitted.task_id, 0, &second),
            NOW
        )),
        ResidentErrorCode::TaskNotReady
    );
}

/// Brings a Ready v4 Task to its review: a fixed candidate that passed.
fn awaiting_review(store: &FileTaskStore, task_id: &str) -> TaskSnapshotV1 {
    let (operation_id, fixed) = fixing_started(store, task_id);
    let mut task = store.load(task_id).unwrap();
    for event in [
        TaskEventV1::ResidentCandidateFixed(fixed.clone()),
        TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
            verification_id: fixed.verification_id.clone(),
            fix_id: fixed.fix_id.clone(),
            passed: true,
            outcome: VerificationOutcomeV1::Completed,
            evidence_refs: Vec::new(),
        }),
        validated(&operation_id, &fixed, true),
        TaskEventV1::ApprovalRequested {
            review: json!({"fix_id": fixed.fix_id, "diff_sha256": "b".repeat(64)}),
        },
    ] {
        task = store.append(task_id, task.sequence, event).unwrap();
    }
    assert_eq!(task.state, TaskState::AwaitingApproval);
    task
}
