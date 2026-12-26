//! Synthetic same-run evidence. No VM, runner or launcher is executed: the
//! files are the exact shapes the Swift runner writes, used as data only.
use super::*;
use crate::fsio;
use std::os::unix::fs::PermissionsExt;

const ACTION: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SOURCE: &str = "2222222222222222222222222222222222222222222222222222222222222222";

fn label(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}
fn private(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn write(path: &Path, bytes: &[u8], mode: u32) {
    private(path.parent().unwrap());
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
fn deadline() -> u64 {
    hostproc::monotonic_ms() + 30_000
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    projection: Value,
    semantic: String,
    episode: String,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = fs::canonicalize(temp.path()).unwrap();
        let source = format!("sha256:{SOURCE}");
        let action = format!("sha256:{ACTION}");
        let (semantic, episode) = (label('8'), label('9'));

        // What the producer published before the run.
        let workload = repo.join(format!(
            "out/run/boundary_policy-workload-input-v1-{SOURCE}"
        ));
        let input = |name: &str, bytes: &[u8]| json!({"path":name,"bytes":bytes.len(),"sha256":fsio::sha256_label(bytes)});
        let files: [(&str, &[u8]); 3] = [
            ("worker", b"synthetic worker"),
            ("build-inputs.json", b"{}\n"),
            ("source.tar", b"synthetic archive"),
        ];
        let manifest = json!({
            "schema":"kagiroi.boundary_policy.workload_input.v1",
            "source_root":repo,"source_generation":source,"git_commit":"b".repeat(40),
            "checker_source_sha256":label('d'),
            "worker":input(files[0].0, files[0].1),
            "build_inputs":input(files[1].0, files[1].1),
            "source_archive":input(files[2].0, files[2].1),
        });
        let manifest_bytes = data::encode(&manifest);
        write(&workload.join("manifest.json"), &manifest_bytes, 0o400);

        // What the runner and the worker wrote during the run.
        let root = repo.join(format!(
            "out/run/containerization-boundary-policy-capture-v1-{SOURCE}"
        ));
        private(&root);
        let signed = b"synthetic signed runner bytes".to_vec();
        write(&root.join(SIGNED_RUNNER), &signed, 0o700);
        let binding = json!({
            "schema_version":"kagiroi.containerization.execution_input_binding.v1",
            "role":"diagnostic_execution_input_binding","action_id":action,
            "source_generation":source,"semantic_env_digest":semantic,
            "unsigned_build_product_sha256":label('4'),"signed_self_sha256":fsio::sha256_label(&signed),
            "signed_self_size_bytes":signed.len(),"signed_self_mode":0o700,
            "signed_self_owner":unsafe { libc::geteuid() },"signed_self_links":1,
            "dynamic_cdhash_algorithm":2,"dynamic_cdhash":"c".repeat(40),
            "static_cdhash_algorithm":2,"static_cdhash":"c".repeat(40),
            "signing_identifier":"kagiroi-containerization-execution-binding-diagnostic-x",
            "boot_materialization_record_sha256":label('5'),
            "boot_root_tree_sha256_before":label('a'),"boot_root_tree_sha256_after":label('a'),
            "runtime":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        let binding_bytes = data::encode(&binding);
        write(&root.join("execution-binding.json"), &binding_bytes, 0o600);
        for (name, bytes) in files {
            write(
                &root.join("boundary_policy-inputs").join(name),
                bytes,
                0o400,
            );
        }
        let request = data::encode(&json!({
            "schema":"kagiroi.boundary_policy.vm_request.v1","source_root":repo,
            "source_generation":source,"git_commit":manifest["git_commit"],
            "source_archive_sha256":manifest["source_archive"]["sha256"],
            "build_inputs_sha256":manifest["build_inputs"]["sha256"],
            "checker_source_sha256":manifest["checker_source_sha256"],"nonce":"e".repeat(64),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}));
        write(
            &root.join("boundary_policy-inputs/request.json"),
            &request,
            0o400,
        );
        let request_digest = fsio::sha256_label(&request);
        let run = format!("boundary_policy-vm-{request_digest}");
        let worker = data::encode(&json!({
            "schema":"kagiroi.boundary_policy.vm_worker_result.v1","role":"diagnostic_contained_checker",
            "request_sha256":request_digest.strip_prefix("sha256:").unwrap(),"run_id":run,
            "source_generation":source,"git_commit":manifest["git_commit"],
            "checker_source_sha256":manifest["checker_source_sha256"],
            "source_archive_sha256":manifest["source_archive"]["sha256"],
            "build_inputs_sha256":manifest["build_inputs"]["sha256"],
            "source_tree_digest":label('f'),"source_file_count":4,
            "source_unchanged":true,"source_stage_removed":true,
            "logical_command":["cargo","run","--package","xtask","--","check","boundary-policy"],
            "checker_report":{"passed_checks":2,"total_checks":2,"failures":[]},
            "execution_error":null,"succeeded":true,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}));
        let output = root.join("boundary_policy-output");
        write(
            &output.join("boundary_policy-worker-result.json"),
            &worker,
            0o600,
        );
        write(&output.join("worker.stdout"), b"", 0o600);
        write(&output.join("worker.stderr"), b"", 0o600);
        let receipt = json!({
            "schema":"kagiroi.containerization.boundary_policy_capture.v1",
            "role":"diagnostic_boundary_policy_vm_capture","execution_class":CLASS,
            "source_generation":source,"action_id":action,"semantic_env_digest":semantic,
            "owner_episode_digest":episode,
            "workload_manifest_sha256":fsio::sha256_label(&manifest_bytes),
            "workload_producer_sha256":label('c'),"operation":"check boundary-policy",
            "observed_states":["stopped","starting","running","stopping","stopped"],
            "start_call_count":1,"stop_call_count":1,"agent_close_call_count":1,"agent_close_returned":true,
            "process_create_call_count":1,"process_start_call_count":1,"process_wait_call_count":1,
            "process_kill_call_count":0,"process_reap_observed_count":1,"process_delete_call_count":1,
            "process_delete_returned":true,"process_exit_code":0,"operation_task_terminal":true,
            "workspace_cleanup_observed":true,"status":"stopped_observed","quarantined":false,
            "input_tree_changes":[],"input_trees_unchanged":true,"capture_valid":true,"passed":true,
            "runtime":true,"request_sha256":request_digest,"run_id":run,
            "worker_result_sha256":fsio::sha256_label(&worker),
            "execution_binding_receipt_sha256":fsio::sha256_label(&binding_bytes),
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
        write(&root.join(RECEIPT), &data::encode(&receipt), 0o600);

        let domain = Domain::new(MODE);
        let mut projection = json!({
            "schema":"kagiroi.build_broker.native_containerization_projection.v1",
            "contract":"NativeContainerizationProjectionV1","required":true,"valid":true,
            "mode":domain.name(),"workload":MODE,"execution_class":CLASS,"platform":"macos_aarch64",
            "execution_backend":"apple_containerization_vz",
            "containment_scope":"containerization_guest_workload_only","host_descendant_containment_claim":false,
        "source_generation":source,"repo_root":repo,
            "command":(0..12).map(|i| format!("arg{i}")).collect::<Vec<_>>(),
            "launcher":{"path":"/l","digest":label('3')},
            "unsigned_runner":{"path":"/r","digest":label('4')},"unsigned_runner_producer":{},
            "boot_input":{"record_digest":label('5')},"builder_input":{"record_digest":label('7')},
            "workload_input":{"root":workload,
                "manifest":{"digest":fsio::sha256_label(&manifest_bytes)},"producer":{"digest":label('c')}},
            "evidence_root":root,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false,
        });
        projection["projection_digest"] = json!(session::projection_digest(&projection).unwrap());
        Self {
            _temp: temp,
            root,
            projection,
            semantic,
            episode,
        }
    }
    fn expected(&self) -> Expected<'_> {
        Expected {
            projection: &self.projection,
            action: ACTION,
            source: SOURCE,
            semantic: &self.semantic,
            episode: &self.episode,
        }
    }
    fn rejected(&self) -> bool {
        Runtime::verify(&self.expected(), deadline()).is_err()
    }
    fn receipt_path(&self) -> PathBuf {
        self.root.join(RECEIPT)
    }
    fn edit_receipt(&self, edit: impl FnOnce(&mut Value)) {
        let path = self.receipt_path();
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        edit(&mut value);
        fs::remove_file(&path).unwrap();
        write(&path, &data::encode(&value), 0o600);
    }
}

#[test]
fn a_passed_check_binds_every_receipt_and_file_and_can_be_read_again() {
    let f = Fixture::new();
    let runtime = Runtime::verify(&f.expected(), deadline()).unwrap();
    let value = runtime.value();
    assert_eq!(value["vm_stop_observed"], true);
    assert_eq!(value["vm_lifecycle"]["stop_call_count"], 1);
    assert_eq!(value["boundary_policy"]["checks"]["total_checks"], 2);
    assert_eq!(value["host_descendant_containment_claim"], false);
    assert_eq!(value["acceptance_eligible"], false);
    assert_eq!(runtime.bindings().len(), 9);
    // A later reader verifies again and must reproduce the recorded value.
    let reopened = Runtime::reopen(&f.expected(), value, deadline()).unwrap();
    assert_eq!(reopened.value(), value);
    let mut tampered = value.clone();
    tampered["vm_stop_observed"] = json!(false);
    assert!(Runtime::reopen(&f.expected(), &tampered, deadline()).is_err());
}

#[test]
fn tampered_or_foreign_receipts_are_rejected() {
    // A kill, a missing delete, an unstopped VM, a quarantined task or a
    // receipt of another run can never close as success.
    for (key, value) in [
        ("process_kill_call_count", json!(1)),
        ("process_delete_call_count", json!(0)),
        ("stop_call_count", json!(0)),
        ("process_exit_code", json!(1)),
        ("observed_states", json!(["stopped", "running"])),
        ("quarantined", json!(true)),
        ("input_trees_unchanged", json!(false)),
        ("passed", json!(false)),
        ("acceptance_eligible", json!(true)),
        ("source_generation", json!(label('4'))),
        ("owner_episode_digest", json!(label('4'))),
        ("workload_producer_sha256", json!(label('4'))),
        ("request_sha256", json!(label('4'))),
        ("worker_result_sha256", json!(label('4'))),
        ("execution_binding_receipt_sha256", json!(label('4'))),
    ] {
        let f = Fixture::new();
        f.edit_receipt(|v| v[key] = value);
        assert!(f.rejected(), "{key}");
    }
    // Another owner's action or semantic environment is rejected even with
    // otherwise exact receipts.
    let f = Fixture::new();
    let (action, semantic) = ("3".repeat(64), label('1'));
    let mut expected = f.expected();
    expected.action = &action;
    assert!(Runtime::verify(&expected, deadline()).is_err());
    let mut expected = f.expected();
    expected.semantic = &semantic;
    assert!(Runtime::verify(&expected, deadline()).is_err());
    // A projection whose digest no longer matches is not a projection.
    let mut f = Fixture::new();
    f.projection["evidence_root"] = json!("/elsewhere");
    assert!(f.rejected());
}

#[test]
fn changed_bytes_or_an_extra_entry_invalidate_success() {
    let f = Fixture::new();
    let runtime = Runtime::verify(&f.expected(), deadline()).unwrap();
    let archive = f.root.join("boundary_policy-inputs/source.tar");
    fs::set_permissions(&archive, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&archive, b"synthetic archivf").unwrap();
    assert!(runtime.unchanged(deadline()).is_err());
    assert!(Runtime::reopen(&f.expected(), runtime.value(), deadline()).is_err());
    for extra in [
        "boundary_policy-inputs/extra",
        "boundary_policy-output/extra",
        "boundary_policy-workspace.ext4",
    ] {
        let f = Fixture::new();
        write(&f.root.join(extra), b"x", 0o600);
        assert!(f.rejected(), "{extra}");
    }
}

#[test]
fn failed_runner_stop_evidence_is_held_or_recorded_absent_never_inferred() {
    // Present receipt: the stop counts are recorded as observed.
    let f = Fixture::new();
    f.edit_receipt(|v| v["process_exit_code"] = json!(2));
    let stopped = Stopped::open(&f.expected(), deadline()).unwrap();
    assert_eq!(stopped.value()["stop_receipt_observed"], true);
    assert_eq!(stopped.value()["vm_stop_observed"], true);
    assert_eq!(stopped.value()["capture_success_proven"], false);
    assert_eq!(stopped.bindings().len(), 1);
    // A VM that did not reach "stopped" is recorded as such.
    let f = Fixture::new();
    f.edit_receipt(|v| v["observed_states"] = json!(["stopped", "running"]));
    let stopped = Stopped::open(&f.expected(), deadline()).unwrap();
    assert_eq!(stopped.value()["vm_stop_observed"], false);
    // Absent receipt (runner killed before writing it): recorded absent and
    // a receipt that appears later is never adopted by the same observation.
    let f = Fixture::new();
    fs::remove_file(f.receipt_path()).unwrap();
    let stopped = Stopped::open(&f.expected(), deadline()).unwrap();
    assert_eq!(stopped.value()["stop_receipt_observed"], false);
    assert_eq!(stopped.value()["vm_stop_observed"], false);
    assert!(stopped.check(deadline()).is_ok());
    write(&f.receipt_path(), b"{}", 0o600);
    assert!(stopped.metadata_check(deadline()).is_err());
    // A receipt of another action is held as foreign, never as this run's
    // stop evidence, and must stay unchanged.
    let f = Fixture::new();
    f.edit_receipt(|v| v["action_id"] = json!(format!("sha256:{}", "5".repeat(64))));
    let stopped = Stopped::open(&f.expected(), deadline()).unwrap();
    assert_eq!(stopped.value()["stop_receipt_observed"], false);
    assert_eq!(stopped.value()["vm_stop_observed"], false);
    assert!(stopped.value()["foreign_receipt"].is_object());
    f.edit_receipt(|v| v["quarantined"] = json!(true));
    assert!(stopped.check(deadline()).is_err());
}
