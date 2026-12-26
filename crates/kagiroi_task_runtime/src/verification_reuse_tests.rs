//! Synthetic receipt/custody regressions plus the real Task log / closeout.
//! These are not OS containment or a real canonical gate execution proof.
use super::*;
use crate::{
    CommandSpecV1, CreateTaskRequestV1, SourceIdentityV1, TASK_CREATE_SCHEMA, TaskBudgetV1,
    TaskEventV1, TaskWorkV1,
};
use autogenesis_core::gate_plan::{
    ChildArtifactObservation, ChildExecutionInput, HOST_TEST_GATE_SCHEMA, artifact_subject_digest,
    child_execution_verdict_value,
};
use autogenesis_core::libtest::libtest_report_value;
use autogenesis_core::schema::validate_child_execution_verdict_v1;
use serde_json::json;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

fn digest(label: &str) -> String {
    sha256(label.as_bytes())
}

fn context() -> ReuseContextV1 {
    ReuseContextV1 {
        gate_id: POWER_GATE_ID.into(),
        semantic_version: 1,
        input_contract: POWER_CONTRACT.into(),
        executor_kind: "cargo".into(),
        verifier_sha256: digest("verifier"),
        policy_sha256: digest("policy"),
        executor_sha256: digest("executor"),
        toolchain_sha256: digest("toolchain"),
        public_environment_sha256: digest("complete-public-environment"),
        effective_argv: POWER_COMMAND.split(' ').map(String::from).collect(),
        scope: "local".into(),
        lane: "local_interactive".into(),
        strictness: "non_strict".into(),
        execution_class: DIAGNOSTIC_CLASS.into(),
        candidate_execution: ISOLATED_CANDIDATE.into(),
    }
}

fn current() -> CurrentGateV1 {
    CurrentGateV1 {
        cycle_id: "current-cycle".into(),
        source_generation: digest("current-source"),
        plan_sha256: digest("current-plan-bytes"),
        plan_input_digest: digest("current-plan-input"),
        context: context(),
    }
}

fn materialize(root: &Path) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in inputs::FILES {
        let to = root.join(path);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(repo.join(path), to).unwrap();
    }
    fs::write(
        root.join("crates/kagiroi_contract_checks/tests/broker_policy_v1.rs"),
        b"unselected target",
    )
    .unwrap();
    fs::canonicalize(root).unwrap()
}

struct StrictFixtureValidator(String);
impl OriginalReceiptValidator for StrictFixtureValidator {
    fn verifier_sha256(&self) -> &str {
        &self.0
    }
    fn validate(
        &self,
        bytes: &[u8],
        artifacts: &BTreeMap<String, Vec<u8>>,
    ) -> ReuseResult<OriginalBindingV1> {
        let value: Value =
            serde_json::from_slice(bytes).map_err(|_| Refusal::OriginalValidatorRejected)?;
        let checked = validate_child_execution_verdict_v1(&value)
            .map_err(|_| Refusal::OriginalValidatorRejected)?;
        let host: Value = serde_json::from_slice(
            artifacts
                .get("host_test")
                .ok_or(Refusal::OriginalValidatorRejected)?,
        )
        .map_err(|_| Refusal::OriginalValidatorRejected)?;
        if host["test_report"]
            != libtest_report_value(
                artifacts
                    .get("stdout")
                    .ok_or(Refusal::OriginalValidatorRejected)?,
                1,
            )
            || host["evidence_verdict"]["subject_digest"] != artifact_subject_digest(&host)
        {
            return Err(Refusal::OriginalValidatorRejected);
        }
        let custody: Value = serde_json::from_slice(
            artifacts
                .get("custody")
                .ok_or(Refusal::OriginalValidatorRejected)?,
        )
        .map_err(|_| Refusal::OriginalValidatorRejected)?;
        if custody["schema"] != "synthetic.reuse.custody.v1"
            || custody["source_generation"] != checked.source_generation
            || custody["producer_run_id"] != checked.producer_run_id
            || custody["execution_nonce"] != checked.execution_nonce
            || custody["cleanup_complete"] != true
        {
            return Err(Refusal::OriginalValidatorRejected);
        }
        Ok(OriginalBindingV1 {
            producer_run_id: checked.producer_run_id,
            execution_nonce: checked.execution_nonce,
            source_generation: checked.source_generation,
            plan_input_digest: checked.plan_input_digest,
            gate_id: checked.gate_id,
            execution_class: custody["execution_class"].as_str().unwrap_or("").into(),
            candidate_execution: checked.candidate_execution.unwrap_or_default(),
        })
    }
}

fn validator() -> StrictFixtureValidator {
    StrictFixtureValidator(context().verifier_sha256)
}

fn host_test_artifact(binding: &OriginalBindingV1, stdout: &[u8], clean: bool) -> Vec<u8> {
    let mut artifact = json!({ "schema": HOST_TEST_GATE_SCHEMA, "run_id": binding.producer_run_id,
        "gate_id": binding.gate_id, "command_digest": sha256(POWER_COMMAND.as_bytes()),
        "source_generation": binding.source_generation, "process_exit_code": 0,
        "process_exit_success": true, "deadline_exceeded": false, "cleanup_complete": clean,
        "process_group_survived_leader_exit": false, "process_group_quiescent": clean,
        "stdout_digest": sha256(stdout), "stderr_digest": sha256(b""),
        "test_report": libtest_report_value(stdout, 1), "release_proof": false,
        "acceptance_eligible": true, "role": "structured_verification_receipt",
        "blocking_reason": "not_applicable", "producer_blocking_reason": "not_applicable",
        "test_blocking_reason": "not_applicable" });
    let subject = artifact_subject_digest(&artifact);
    artifact["evidence_verdict"] = json!({
        "schema": "kagiroi.autogenesis.evidence_verdict.v1", "producer_schema": HOST_TEST_GATE_SCHEMA,
        "producer_run_id": binding.producer_run_id, "execution_nonce": binding.execution_nonce,
        "subject_digest": subject, "work_item_id": null, "verdict_scope": "development_verification",
        "evidence_class": "structured_verification", "lane": "local_interactive", "strictness": "non_strict",
        "source_generation": binding.source_generation, "verdict": "pass", "status": "done", "blocked": false,
        "acceptance_eligible": true, "release_proof": false, "role": "structured_verification_receipt",
        "blocking_reason": "not_applicable" });
    serde_json::to_vec(&artifact).unwrap()
}

fn original_receipt(binding: &OriginalBindingV1, stdout: &[u8], clean: bool) -> Vec<u8> {
    let gate = json!({ "gate_id": POWER_GATE_ID, "command": POWER_COMMAND,
        "completion_contract": "typed_artifact", "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification", "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
        "expected_artifact": { "path": "host-test.json", "schema": HOST_TEST_GATE_SCHEMA } });
    let host_bytes = host_test_artifact(binding, stdout, clean);
    let value = child_execution_verdict_value(
        ChildExecutionInput {
            gate: &gate,
            plan_input_digest: &binding.plan_input_digest,
            producer_run_id: &binding.producer_run_id,
            execution_nonce: &binding.execution_nonce,
            preexisting_artifact_digest: None,
            expected_source_generation: &binding.source_generation,
            observed_source_generation: &binding.source_generation,
            process_executed: true,
            process_success: true,
            process_code: Some(0),
            deadline_exceeded: false,
            output_limit_exceeded: false,
            cleanup_complete: clean,
            process_group_survived_leader_exit: false,
            process_group_quiescent: clean,
            stdout,
            stderr: b"",
            launch_error: None,
            candidate_execution: Some(ISOLATED_CANDIDATE),
            isolated_tree_kept: true,
        },
        |_| ChildArtifactObservation::Loaded {
            value: serde_json::from_slice(&host_bytes).unwrap(),
            digest: sha256(&host_bytes),
        },
    );
    validate_child_execution_verdict_v1(&value).unwrap();
    serde_json::to_vec(&value).unwrap()
}

fn reference(name: &str, bytes: &[u8]) -> ArtifactRefV1 {
    ArtifactRefV1 {
        name: name.into(),
        sha256: crate::sha256(bytes),
        bytes: bytes.len() as u64,
    }
}

fn request() -> CreateTaskRequestV1 {
    CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA.into(),
        request_id: "reuse-original".into(),
        intent: "再利用試験".into(),
        service: "test".into(),
        source: SourceIdentityV1 {
            repository: "/source".into(),
            commit: "a".repeat(40),
        },
        work: TaskWorkV1::ExplicitPatch {
            allowed_paths: vec!["a.rs".into()],
            proposal_diff:
                "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n".into(),
            verification: CommandSpecV1 {
                program: "/usr/bin/true".into(),
                args: vec![],
            },
            expected_failure_exit: 1,
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 10000,
            max_output_bytes: 65536,
            max_steps: 10,
            max_attempts: 1,
        },
    }
}

fn publish(
    store: &FileTaskStore,
    inputs: &CapturedInputs,
    binding: OriginalBindingV1,
) -> (RetainedOriginalV1, OriginalRecordV1) {
    let stdout = b"running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
    let receipt = original_receipt(&binding, stdout, true);
    let host = host_test_artifact(&binding, stdout, true);
    let custody = serde_json::to_vec(&json!({ "schema": "synthetic.reuse.custody.v1",
        "producer_run_id": binding.producer_run_id, "source_generation": binding.source_generation,
        "execution_nonce": binding.execution_nonce, "execution_class": binding.execution_class,
        "cleanup_complete": true }))
    .unwrap();
    let artifacts = BTreeMap::from([
        (
            "stdout".into(),
            (reference("gate.stdout", stdout), stdout.to_vec()),
        ),
        ("stderr".into(), (reference("gate.stderr", b""), vec![])),
        (
            "custody".into(),
            (reference("gate.custody.json", &custody), custody),
        ),
        (
            "host_test".into(),
            (reference("gate.host-test.json", &host), host),
        ),
    ]);
    let fresh = FreshOriginal {
        binding,
        receipt_ref: reference("gate.verdict.json", &receipt),
        receipt: &receipt,
        artifacts,
    };
    let record = record_original(&context(), inputs, inputs, &fresh, &validator()).unwrap();
    let record_bytes = serde_json::to_vec(&record).unwrap();
    let record_ref = reference("gate.reuse-original.json", &record_bytes);
    let mut task = store.submit(request()).unwrap();
    task = store
        .append(&task.task_id, task.sequence, TaskEventV1::TaskAdmitted)
        .unwrap();
    task = store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::StepStarted {
                step: "cycle-record".into(),
            },
        )
        .unwrap();
    let dir = store.task_dir(&task.task_id).unwrap();
    let mut refs = vec![fresh.receipt_ref.clone(), record_ref.clone()];
    fs::write(dir.join(&fresh.receipt_ref.name), &receipt).unwrap();
    fs::write(dir.join(&record_ref.name), &record_bytes).unwrap();
    for (reference, bytes) in fresh.artifacts.values() {
        fs::write(dir.join(&reference.name), bytes).unwrap();
        refs.push(reference.clone());
    }
    store.append(&task.task_id, task.sequence, TaskEventV1::ToolCompleted { step: "cycle-record".into(),
        receipt: json!({ "schema": crate::canonical::RECORD_SCHEMA, "outcome": "passed", "artifacts": refs }) }).unwrap();
    (
        RetainedOriginalV1::new(store, task.task_id, record_ref).unwrap(),
        record,
    )
}

fn old_binding() -> OriginalBindingV1 {
    OriginalBindingV1 {
        producer_run_id: "original-cycle".into(),
        execution_nonce: digest("original-nonce"),
        source_generation: digest("original-source"),
        plan_input_digest: digest("original-plan-input"),
        gate_id: POWER_GATE_ID.into(),
        execution_class: DIAGNOSTIC_CLASS.into(),
        candidate_execution: ISOLATED_CANDIDATE.into(),
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    inputs: CapturedInputs,
    store: FileTaskStore,
    reference: RetainedOriginalV1,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = materialize(&temp.path().join("candidate"));
        let inputs = capture_power_inputs(&root).unwrap();
        let store =
            FileTaskStore::open(fs::canonicalize(temp.path()).unwrap().join("tasks")).unwrap();
        let (reference, _) = publish(&store, &inputs, old_binding());
        Self {
            _temp: temp,
            root,
            inputs,
            store,
            reference,
        }
    }
    fn load(&self) -> RetainedEvidence {
        RetainedEvidence::load(&self.store, &self.reference).unwrap()
    }
}

#[test]
fn same_inputs_reuse_across_sources_without_rewriting_original_bytes() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let original_bytes = original.receipt.clone();
    let (decision, hit) = probe(&current(), &fixture.inputs, Some(&original), &validator());
    assert_eq!(decision.decision, DecisionKind::Hit, "{decision:?}");
    let observation = hit
        .unwrap()
        .adopt_isolated_diagnostic(&validator())
        .unwrap();
    assert_ne!(
        observation.current.source_generation,
        observation.original_binding.source_generation
    );
    assert_eq!(observation.execution_kind, "reused_result");
    assert!(!observation.original_process_executed_this_cycle);
    assert!(!observation.acceptance_eligible && !observation.release_proof);
    validate_observation(
        &serde_json::to_vec(&observation).unwrap(),
        &current(),
        &fixture.inputs,
        &original,
        &validator(),
    )
    .unwrap();
    assert_eq!(fixture.load().receipt, original_bytes);
}

#[test]
fn byte_change_with_same_size_and_mtime_is_a_miss() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let path = fixture.root.join("boot/build.rs");
    let meta = fs::metadata(&path).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    let cpath = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    let times = [
        libc::timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        libc::timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    ];
    assert_eq!(
        unsafe { libc::utimensat(libc::AT_FDCWD, cpath.as_ptr(), times.as_ptr(), 0) },
        0
    );
    assert_eq!(fs::metadata(&path).unwrap().mtime_nsec(), meta.mtime_nsec());
    let inputs = capture_power_inputs(&fixture.root).unwrap();
    let (decision, hit) = probe(&current(), &inputs, Some(&original), &validator());
    assert_eq!(decision.reason, Some(Refusal::InputNotEquivalent));
    assert!(hit.is_none());
}

#[test]
fn directory_membership_add_remove_and_rename_invalidate() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let test_dir = fixture.root.join("crates/kagiroi_contract_checks/tests");
    fs::rename(
        test_dir.join("broker_policy_v1.rs"),
        test_dir.join("renamed.rs"),
    )
    .unwrap();
    let inputs = capture_power_inputs(&fixture.root).unwrap();
    assert_eq!(
        probe(&current(), &inputs, Some(&original), &validator())
            .0
            .decision,
        DecisionKind::Miss
    );
}

#[test]
fn missing_input_and_appearance_of_absent_build_script_refuse() {
    let fixture = Fixture::new();
    let source = fixture.root.join("boot/build.rs");
    fs::rename(&source, fixture.root.join("boot/renamed.rs")).unwrap();
    assert!(matches!(
        capture_power_inputs(&fixture.root),
        Err(Refusal::InputUnavailable)
    ));
    fs::rename(fixture.root.join("boot/renamed.rs"), source).unwrap();
    fs::write(
        fixture.root.join("crates/kagiroi_contract_checks/build.rs"),
        b"fn main() {}",
    )
    .unwrap();
    assert!(matches!(
        capture_power_inputs(&fixture.root),
        Err(Refusal::UnauditedChecker)
    ));
}

#[test]
fn reuse_requires_the_reviewed_workspace_license_and_exact_inheritance() {
    for (file, from, to) in [
        (inputs::MANIFEST, "license.workspace = true", ""),
        (
            inputs::MANIFEST,
            "license.workspace = true",
            "license.workspace = false",
        ),
        (
            inputs::MANIFEST,
            "license.workspace = true",
            "license = 'Apache-2.0'",
        ),
        (inputs::WORKSPACE_MANIFEST, "license = \"Apache-2.0\"", ""),
        (
            inputs::WORKSPACE_MANIFEST,
            "license = \"Apache-2.0\"",
            "license = 'MIT'",
        ),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = materialize(temp.path());
        let path = root.join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from), "{file}: {from}");
        fs::write(path, text.replacen(from, to, 1)).unwrap();
        assert!(
            matches!(
                capture_power_inputs(&root),
                Err(Refusal::UnauditedBuildGraph)
            ),
            "{file} with {to:?}"
        );
    }
}

#[test]
fn wrapper_include_path_patch_and_new_lock_graph_require_a_new_audit() {
    let fixture = Fixture::new();
    // One change at a time; an empty `from` appends.
    for (path, from, to) in [
        (
            ".cargo/config.toml",
            "",
            "\n[build]\nrustc-wrapper = 'wrapper.sh'\n",
        ),
        (".cargo/config.toml", "", "\ninclude = ['extra.toml']\n"),
        (".cargo/config.toml", "", "\n[env]\nSERDE_X = '1'\n"),
        (
            ".cargo/config.toml",
            "",
            "\n[target.aarch64-apple-darwin]\nrustflags = ['--cfg','x']\n",
        ),
        (
            ".cargo/config.toml",
            "",
            "\n[target.'cfg(unix)']\nrustflags = ['--cfg','x']\n",
        ),
        (
            "Cargo.toml",
            "",
            "\n[patch.crates-io]\nserde_json = {path='local-serde'}\n",
        ),
        (
            "Cargo.toml",
            "[profile.test]\n",
            "[profile.test]\ninherits = 'dev-fast'\n",
        ),
        (
            "Cargo.toml",
            "    \"crates/kagiroi_contract_checks\",\n",
            "",
        ),
        (
            "Cargo.toml",
            "[workspace]\n",
            "[workspace]\nexclude = [\"crates\"]\n",
        ),
        (
            "Cargo.lock",
            "83fc039473c5595ace860d8c4fafa220ff474b3fc6bfdb4293327f1a37e94d86",
            "83fc039473c5595ace860d8c4fafa220ff474b3fc6bfdb4293327f1a37e94d87",
        ),
        (
            "Cargo.lock",
            "name = \"kagiroi_contract_checks\"\nversion = \"0.0.4\"\ndependencies = [\n",
            "name = \"kagiroi_contract_checks\"\nversion = \"0.0.4\"\ndependencies = [\n \"libc\",\n",
        ),
        (
            inputs::MANIFEST,
            "",
            "\n[build-dependencies]\nserde_json = \"1.0\"\n",
        ),
    ] {
        let file = fixture.root.join(path);
        let kept = fs::read_to_string(&file).unwrap();
        let changed = if from.is_empty() {
            format!("{kept}{to}")
        } else {
            assert!(kept.contains(from), "{path}: {from}");
            kept.replacen(from, to, 1)
        };
        fs::write(&file, changed).unwrap();
        assert!(
            matches!(
                capture_power_inputs(&fixture.root),
                Err(Refusal::UnauditedBuildGraph)
            ),
            "{path}: {to}"
        );
        fs::write(&file, kept).unwrap();
    }
}

#[test]
fn executor_policy_toolchain_environment_changes_cannot_hit() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let changed = || json!(digest("changed"));
    for (field, other) in [
        ("executor_sha256", changed()),
        ("policy_sha256", changed()),
        ("toolchain_sha256", changed()),
        ("public_environment_sha256", changed()),
        ("verifier_sha256", changed()),
        ("gate_id", json!("live")),
        ("execution_class", json!("descendant-contained")),
        ("candidate_execution", json!("host")),
        (
            "effective_argv",
            json!(["cargo", "test", "nonexistent-filter"]),
        ),
    ] {
        let mut value = serde_json::to_value(current()).unwrap();
        value["context"][field] = other;
        let changed: CurrentGateV1 = serde_json::from_value(value).unwrap();
        let (_, hit) = probe(&changed, &fixture.inputs, Some(&original), &validator());
        assert!(hit.is_none(), "{field}");
    }
}

#[test]
fn original_nonce_source_class_or_cleanup_forgery_cannot_pass() {
    let fixture = Fixture::new();
    for (key, value) in [
        ("execution_nonce", json!(digest("forged"))),
        ("source_generation", json!(digest("forged"))),
        ("process_exit_success", json!(false)),
        ("timeout_cleanup_complete", json!(false)),
    ] {
        let mut original = fixture.load();
        let mut receipt: Value = serde_json::from_slice(&original.receipt).unwrap();
        receipt[key] = value;
        original.receipt = serde_json::to_vec(&receipt).unwrap();
        assert!(
            verify_original(
                &context(),
                &old_binding(),
                &original.receipt,
                &original.artifacts,
                &validator()
            )
            .is_err(),
            "{key}"
        );
        assert!(
            probe(&current(), &fixture.inputs, Some(&original), &validator())
                .1
                .is_none(),
            "{key}"
        );
    }
    let mut original = fixture.load();
    let mut custody: Value = serde_json::from_slice(&original.artifacts["custody"]).unwrap();
    custody["execution_class"] = json!("descendant-contained");
    original
        .artifacts
        .insert("custody".into(), serde_json::to_vec(&custody).unwrap());
    assert!(
        verify_original(
            &context(),
            &old_binding(),
            &original.receipt,
            &original.artifacts,
            &validator()
        )
        .is_err()
    );
    assert!(
        probe(&current(), &fixture.inputs, Some(&original), &validator())
            .1
            .is_none()
    );
}

#[test]
fn unrecorded_partial_publication_missing_and_tampered_artifacts_refuse() {
    let fixture = Fixture::new();
    let mut partial = fixture.reference.clone();
    partial.record.name = "partial.json".into();
    let dir = fixture.store.task_dir(&partial.task_id).unwrap();
    fs::write(dir.join(&partial.record.name), b"{").unwrap();
    assert!(matches!(
        RetainedEvidence::load(&fixture.store, &partial),
        Err(Refusal::OriginalNotRecorded)
    ));
    let stdout = dir.join("gate.stdout");
    fs::write(&stdout, b"tampered").unwrap();
    assert!(RetainedEvidence::load(&fixture.store, &fixture.reference).is_err());
    fs::remove_file(stdout).unwrap();
    assert!(RetainedEvidence::load(&fixture.store, &fixture.reference).is_err());
}

#[test]
fn mutation_after_probe_is_refused_before_adoption() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let (_, hit) = probe(&current(), &fixture.inputs, Some(&original), &validator());
    fs::write(
        fixture.root.join("boot/build.rs"),
        b"changed while deciding",
    )
    .unwrap();
    assert!(
        hit.unwrap()
            .adopt_isolated_diagnostic(&validator())
            .is_err()
    );
}

#[test]
fn artifact_mutation_after_probe_is_refused_before_adoption() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let (_, hit) = probe(&current(), &fixture.inputs, Some(&original), &validator());
    let dir = fixture.store.task_dir(&fixture.reference.task_id).unwrap();
    fs::write(dir.join("gate.host-test.json"), b"mutated during read").unwrap();
    assert!(
        hit.unwrap()
            .adopt_isolated_diagnostic(&validator())
            .is_err()
    );
}

#[test]
fn zero_test_typed_artifact_cannot_be_used_even_with_pass_flags() {
    let stdout = b"running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n";
    let binding = old_binding();
    let receipt = original_receipt(&binding, stdout, true);
    let host = host_test_artifact(&binding, stdout, true);
    let artifacts = BTreeMap::from([
        ("stdout".into(), stdout.to_vec()), ("stderr".into(), vec![]), ("host_test".into(), host),
        ("custody".into(), serde_json::to_vec(&json!({ "schema": "synthetic.reuse.custody.v1",
            "source_generation": binding.source_generation, "producer_run_id": binding.producer_run_id,
            "execution_nonce": binding.execution_nonce, "execution_class": binding.execution_class,
            "cleanup_complete": true })).unwrap()),
    ]);
    assert!(verify_original(&context(), &binding, &receipt, &artifacts, &validator()).is_err());
}

#[test]
fn symlink_file_or_directory_and_root_replacement_cannot_change_the_input_root() {
    let fixture = Fixture::new();
    let file = fixture.root.join("boot/build.rs");
    let saved = fixture.root.join("boot/saved.rs");
    fs::rename(&file, &saved).unwrap();
    symlink(&saved, &file).unwrap();
    assert!(capture_power_inputs(&fixture.root).is_err());
    fs::remove_file(&file).unwrap();
    fs::rename(saved, file).unwrap();
    let moved = fixture.root.with_file_name("moved");
    fs::rename(&fixture.root, &moved).unwrap();
    materialize(&fixture.root);
    assert!(fixture.inputs.recheck().is_err());
}

#[test]
fn canonical_reader_rejects_forged_current_source_flags_or_original_reference() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let obs = probe(&current(), &fixture.inputs, Some(&original), &validator())
        .1
        .unwrap()
        .adopt_isolated_diagnostic(&validator())
        .unwrap();
    for (path, value) in [
        (
            "/current/source_generation",
            json!(digest("other-candidate")),
        ),
        ("/original/record/sha256", json!(digest("forged"))),
        ("/execution_kind", json!("fresh_execution")),
        ("/acceptance_eligible", json!(true)),
    ] {
        let mut changed = serde_json::to_value(&obs).unwrap();
        *changed.pointer_mut(path).unwrap() = value;
        assert!(
            validate_observation(
                &serde_json::to_vec(&changed).unwrap(),
                &current(),
                &fixture.inputs,
                &original,
                &validator()
            )
            .is_err(),
            "{path}"
        );
    }
}

#[test]
fn serialized_build_graph_declaration_cannot_bypass_the_verifier_audit() {
    let fixture = Fixture::new();
    let mut snapshot = capture_power_inputs(&fixture.root)
        .unwrap()
        .snapshot()
        .clone();
    let entry = snapshot
        .entries
        .iter_mut()
        .find(|e| e.path == inputs::LOCK)
        .unwrap();
    assert_eq!(entry.kind, "cargo_lock_subgraph");
    let original = std::mem::replace(&mut entry.sha256, digest("candidate-declared-graph"));
    assert_eq!(snapshot.validate(), Err(Refusal::UnauditedBuildGraph));
    snapshot
        .entries
        .iter_mut()
        .find(|e| e.path == inputs::LOCK)
        .unwrap()
        .sha256 = original;
    // A projection entry cannot be relabelled as plain file bytes either.
    let entry = snapshot
        .entries
        .iter_mut()
        .find(|e| e.path == inputs::WORKSPACE_MANIFEST)
        .unwrap();
    assert_eq!(entry.kind, "cargo_workspace_projection");
    entry.kind = "file".into();
    assert_eq!(snapshot.validate(), Err(Refusal::InvalidIdentity));
    snapshot
        .entries
        .iter_mut()
        .find(|e| e.path == inputs::WORKSPACE_MANIFEST)
        .unwrap()
        .kind = "cargo_workspace_projection".into();
    assert_eq!(snapshot.validate(), Ok(()));
}

#[test]
fn valid_but_unsuccessful_original_is_never_reused() {
    let fixture = Fixture::new();
    let mut original = fixture.load();
    original.receipt = original_receipt(&old_binding(), &original.artifacts["stdout"], false);
    assert!(
        verify_original(
            &context(),
            &old_binding(),
            &original.receipt,
            &original.artifacts,
            &validator()
        )
        .is_err()
    );
    assert!(
        probe(&current(), &fixture.inputs, Some(&original), &validator())
            .1
            .is_none()
    );
}

#[test]
fn checker_edit_requires_a_new_audit_and_manifest_comment_is_a_miss() {
    let fixture = Fixture::new();
    let original = fixture.load();
    let file = fixture.root.join(inputs::CHECKER);
    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"\n// added input\n");
    fs::write(file, bytes).unwrap();
    assert!(matches!(
        capture_power_inputs(&fixture.root),
        Err(Refusal::UnauditedChecker)
    ));
    // The package manifest is a key input with a structural audit, not a
    // whole-file pin: a comment is a miss (fresh execution), not a refusal.
    let fixture = Fixture::new();
    let file = fixture.root.join(inputs::MANIFEST);
    let mut bytes = fs::read(&file).unwrap();
    bytes.extend_from_slice(b"\n# added comment\n");
    fs::write(file, bytes).unwrap();
    let inputs = capture_power_inputs(&fixture.root).unwrap();
    let (decision, hit) = probe(&current(), &inputs, Some(&original), &validator());
    assert_eq!(decision.reason, Some(Refusal::InputNotEquivalent));
    assert!(hit.is_none());
}

#[test]
fn live_host_formal_unknown_gate_and_filtered_commands_are_not_reusable() {
    let fixture = Fixture::new();
    let original = fixture.load();
    for (field, value) in [
        ("gate_id", json!("live")),
        ("semantic_version", json!(2)),
        ("execution_class", json!("descendant-contained")),
        ("candidate_execution", json!("host")),
        (
            "effective_argv",
            json!(["cargo", "test", "nonexistent-filter"]),
        ),
    ] {
        let mut changed = serde_json::to_value(current()).unwrap();
        changed["context"][field] = value;
        let changed: CurrentGateV1 = serde_json::from_value(changed).unwrap();
        assert_eq!(
            probe(&changed, &fixture.inputs, Some(&original), &validator())
                .0
                .decision,
            DecisionKind::Refused
        );
    }
}
