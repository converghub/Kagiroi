use super::{Command, ObservedInputs, Session, command::*, inputs};
use crate::{argv::Parsed, fsio, hostproc, policy::testing::checkout_policy};
use serde_json::json;
use std::{
    fs::{self, File, FileTimes},
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
};

fn deadline() -> u64 {
    hostproc::monotonic_ms() + 10_000
}
fn private(path: &Path) {
    fs::create_dir_all(path).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn file(path: &Path, bytes: &[u8], mode: u32) {
    private(path.parent().unwrap());
    fs::write(path, bytes).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}
fn hash(path: &Path) -> String {
    fsio::sha256_label(&fs::read(path).unwrap())
}
fn text(path: &Path) -> String {
    path.to_str().unwrap().into()
}

struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    source: String,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let fixture = Self {
            _temp: temp,
            root,
            source: "a".repeat(64),
        };
        private(&fixture.root.join("out/run"));
        file(&fixture.root.join(LAUNCHER), b"#!/bin/sh\nexit 0\n", 0o700);
        file(
            &fixture.root.join(RUNNER),
            b"synthetic unsigned runner\n",
            0o500,
        );
        file(&fixture.boot(), b"{}\n", 0o600);
        file(&fixture.builder(), b"{}\n", 0o600);
        file(&fixture.workload().join("manifest.json"), b"{}\n", 0o400);
        fixture
    }
    fn boot(&self) -> PathBuf {
        self.root.join(BOOT).join("materialization.json")
    }
    fn builder(&self) -> PathBuf {
        self.root.join(BUILDER).join(BUILDER_RECORD)
    }
    fn workload(&self) -> PathBuf {
        self.root.join(workload_root(&self.source))
    }
    fn args(&self) -> Vec<String> {
        let mut args = vec!["bash".into(), LAUNCHER.into(), FLAG.into()];
        let runner = self.root.join(RUNNER);
        args.extend([text(&runner), hash(&runner)]);
        for record in [
            self.boot(),
            self.builder(),
            self.workload().join("manifest.json"),
        ] {
            args.extend([text(record.parent().unwrap()), hash(&record)]);
        }
        let evidence = format!("{EVIDENCE_PREFIX}{}", self.source);
        args.push(text(&self.root.join("out/run").join(evidence)));
        args
    }
    fn command(&self) -> Command {
        parse(&self.args(), false, false).unwrap()
    }
    fn read(&self, command: &Command) -> std::io::Result<ObservedInputs> {
        ObservedInputs::read(&self.root, &self.source, command, deadline())
    }
}
fn parse(args: &[String], forbidden: bool, redacted: bool) -> std::io::Result<Command> {
    Command::parse(
        &checkout_policy().policy,
        &request(args, forbidden),
        redacted,
    )
}
fn request(args: &[String], forbidden: bool) -> Parsed {
    let mut argv: Vec<Vec<u8>> = ["--scope", "vm-fixture", "--execution-class", CLASS]
        .iter()
        .map(|value| value.as_bytes().to_vec())
        .collect();
    if forbidden {
        argv.extend([b"--artifact-dir".to_vec(), b"/unused".to_vec()]);
    }
    argv.push(b"--".to_vec());
    argv.extend(args.iter().map(|value| value.as_bytes().to_vec()));
    crate::argv::parse(&checkout_policy().policy, &argv).unwrap()
}

#[test]
fn only_the_exact_command_without_broker_options_is_accepted() {
    const SHAPE: &str = "containerization_lifecycle_command_shape_invalid";
    const OPTION: &str = "containerization_lifecycle_broker_option_forbidden";
    type Change = fn(&mut Vec<String>);
    let f = Fixture::new();
    f.command();
    let extra: Change = |a| a.push("extra".into());
    let missing: Change = |a| drop(a.pop());
    let flag: Change = |a| a[2] = "--vm-lifecycle".into();
    let runner: Change = |a| a[3] = "relative".into();
    let digest: Change = |a| a[4] = format!("sha256:{}", "F".repeat(64));
    let evidence: Change = |a| a[11] = "relative".into();
    let same: Change = |_| {};
    for (name, change, forbidden, redacted, reason) in [
        ("extra word", extra, false, false, SHAPE),
        ("missing word", missing, false, false, SHAPE),
        ("other flag", flag, false, false, SHAPE),
        ("relative runner", runner, false, false, SHAPE),
        ("upper-case digest", digest, false, false, SHAPE),
        ("relative evidence", evidence, false, false, SHAPE),
        ("broker option", same, true, false, OPTION),
        ("redacted word", same, false, true, OPTION),
    ] {
        let mut args = f.args();
        change(&mut args);
        let error = parse(&args, forbidden, redacted).unwrap_err();
        assert_eq!(error.to_string(), reason, "{name}");
    }
    let mut parsed = request(&f.args(), false);
    for class in [
        None,
        Some("authority-free-local-diagnostic"),
        Some("qemu-guest-contained"),
        Some("containerization-guest-contained"),
    ] {
        parsed.execution_class = class.map(String::from);
        assert!(Command::parse(&checkout_policy().policy, &parsed, false).is_err());
    }
}

#[test]
fn the_logical_command_resolves_to_the_files_of_this_checkout_and_a_fresh_evidence_root() {
    let f = Fixture::new();
    let resolve = || {
        let policy = checkout_policy().policy;
        let logical = super::boundary_request::resolve(&f.root, &f.source, &policy).unwrap();
        Command::parse(&policy, &logical, false).unwrap()
    };
    let (first, mut second) = (resolve(), resolve());
    assert_ne!(first.evidence, second.evidence);
    assert_eq!(first.builder.digest, hash(&f.builder()));
    assert!(f.read(&first).is_ok());
    assert!(f.read(&second).is_ok());
    assert!(!first.evidence.exists());
    second.evidence.set_file_name("wrong-source-or-attempt");
    assert!(f.read(&second).is_err());
}

#[test]
fn an_observation_names_the_exact_bytes_of_every_input() {
    let f = Fixture::new();
    let command = f.command();
    let inputs = f.read(&command).unwrap();
    let references = inputs.references();
    for (key, field, path) in [
        ("launcher", "digest", f.root.join(LAUNCHER)),
        ("unsigned_runner", "digest", f.root.join(RUNNER)),
        ("boot_input", "record_digest", f.boot()),
        ("builder_input", "record_digest", f.builder()),
    ] {
        assert_eq!(references[key][field], json!(hash(&path)), "{key}");
    }
}

#[test]
fn wrong_roots_aliases_source_and_digest_fail_before_any_effect() {
    for case in 0..8 {
        let f = Fixture::new();
        let mut command = f.command();
        match case {
            0=>command.boot.root=f.root.join("out/run"),
            1=>command.boot.root=f.root.join(format!("{BOOT}-other")),
            2=>command.boot.root=f.root.join("out/run/../run/containerization-boot-input-materialization-v1"),
            3=>command.evidence=f.root.join("out/run"),
            4=>command.evidence=f.root.join("out/run/containerization-surface-capture-v1-bad"),
            5=>command.runner=f.root.join("out/swiftpm/./containerization-controller-v1/out/Products/Debug/kagiroi-containerization-execution-binding-diagnostic"),
            6=>command.boot.digest=format!("sha256:{}","f".repeat(64)),
            7=>command.builder.root=f.root.join(BOOT),
            _=>unreachable!(),
        }
        let existed = command.evidence.exists();
        assert!(f.read(&command).is_err(), "case {case}");
        assert_eq!(command.evidence.exists(), existed);
    }
    let f = Fixture::new();
    let c = f.command();
    assert!(ObservedInputs::read(&f.root, &"d".repeat(64), &c, deadline()).is_err());
}

#[test]
fn symlink_hardlink_mode_and_oversize_inputs_are_rejected() {
    for case in 0..5 {
        let f = Fixture::new();
        let command = f.command();
        let path = f.boot();
        match case {
            0 => {
                let original = path.with_file_name("saved.json");
                fs::rename(&path, &original).unwrap();
                symlink(&original, &path).unwrap();
            }
            1 => fs::hard_link(&path, path.with_file_name("second-link.json")).unwrap(),
            2 => fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap(),
            3 => {
                File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_len((64 << 20) + 1)
                    .unwrap();
            }
            4 => {
                fs::set_permissions(f.root.join(RUNNER), fs::Permissions::from_mode(0o400)).unwrap()
            }
            _ => unreachable!(),
        }
        assert!(f.read(&command).is_err(), "case {case}");
    }
}

#[test]
fn every_observed_json_rejects_duplicate_keys_before_reporting_inputs() {
    let f = Fixture::new();
    for path in [f.boot(), f.builder()] {
        let original = fs::read(&path).unwrap();
        file(&path, b"{\"nested\":{\"x\":1,\"x\":2}}\n", 0o600);
        assert!(f.read(&f.command()).is_err(), "{path:?}");
        file(&path, &original, 0o600);
        assert!(f.read(&f.command()).is_ok());
    }
}

#[test]
fn held_name_parent_and_evidence_prestate_cannot_be_refreshed() {
    for case in 0..4 {
        let f = Fixture::new();
        let command = f.command();
        if case == 3 {
            private(&command.evidence);
        }
        let inputs = f.read(&command).unwrap();
        let path = f.boot();
        match case {
            0 => {
                let bytes = fs::read(&path).unwrap();
                fs::rename(&path, path.with_file_name("old.json")).unwrap();
                file(&path, &bytes, 0o600);
            }
            1 => {
                let parent = path.parent().unwrap();
                let old = parent.with_file_name("old-boot");
                fs::rename(parent, &old).unwrap();
                file(&path, b"{}\n", 0o600);
            }
            2 => private(&command.evidence),
            3 => fs::rename(
                &command.evidence,
                command.evidence.with_file_name("old-evidence"),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        assert!(inputs.recheck_inputs(deadline()).is_err(), "case {case}");
    }
}

#[test]
fn all_input_tail_rejects_earlier_same_bytes_change_during_last_read() {
    let f = Fixture::new();
    let inputs = f.read(&f.command()).unwrap();
    let path = f.root.join(LAUNCHER);
    let before = fs::metadata(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    let outcome = inputs::mutate_after_last_read(&inputs, deadline(), || {
        crate::test_files::next_file_time();
        fs::write(&path, &bytes).unwrap();
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
            .unwrap();
    });
    let after = fs::metadata(&path).unwrap();
    assert_eq!(before.ino(), after.ino());
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
    assert_eq!(fs::read(path).unwrap(), bytes);
    assert!(outcome.is_err());
}

#[test]
fn one_absolute_deadline_and_read_only_success_are_preserved() {
    let f = Fixture::new();
    let command = f.command();
    let path = f.boot();
    let before = crate::protected_data::Identity::at(&path).unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(ObservedInputs::read(&f.root, &f.source, &command, 0).is_err());
    let inputs = f.read(&command).unwrap();
    inputs.recheck_inputs(deadline()).unwrap();
    assert!(inputs.recheck_inputs(0).is_err());
    assert_eq!(before, crate::protected_data::Identity::at(&path).unwrap());
    assert_eq!(bytes, fs::read(path).unwrap());
    assert!(!command.evidence.exists());
}

#[test]
fn bounded_blob_cannot_replace_the_first_held_identity_with_same_bytes() {
    for replace_inode in [false, true] {
        let f = Fixture::new();
        let path = f.boot();
        let bytes = fs::read(&path).unwrap();
        let before = fs::metadata(&path).unwrap();
        let result = inputs::mutate_between_json_reads(&path, deadline(), || {
            crate::test_files::next_file_time();
            if replace_inode {
                fs::rename(&path, path.with_file_name("original.json")).unwrap();
                file(&path, &bytes, 0o600);
            } else {
                fs::write(&path, &bytes).unwrap();
            }
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(before.modified().unwrap()))
                .unwrap();
        });
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(
            fs::metadata(&path).unwrap().modified().unwrap(),
            before.modified().unwrap()
        );
        assert!(result.is_err(), "replace_inode={replace_inode}");
    }
}

// ---- The session: records, workload and producers ----

fn state_roots(repo: &Path) -> crate::scheduler::StateRoots {
    let state = repo.join(".git/kagiroi/build-broker");
    let evidence = repo.join("out/run/build-broker");
    let roots = crate::scheduler::StateRoots {
        git_common_identity: "g".repeat(64),
        worktree_identity: crate::identity::worktree_identity(repo),
        git_common_dir: repo.join(".git"),
        flights: state.join("flights"),
        receipts: evidence.join("receipts"),
        owner_artifacts: evidence.join("owner-artifacts-v2"),
        artifact_writers: state.join("artifact-writers"),
        active_retirements: state.join("active-retirements-v2"),
        scheduler_lock: state.join("scheduler-v2.lock"),
        intent_lock: state.join("scheduler-publication-intent-v1.lock"),
        active: state.join("active.json"),
        active_stage: state.join(".active.v2.stage.json"),
        epoch: state.join("lease-epoch"),
        evidence_dir: evidence,
        base_dir: state,
        repo_root: repo.into(),
        shared_binding: true,
    };
    roots.create().unwrap();
    roots
}

fn with_context<T>(
    fixture: &Fixture,
    body: impl FnOnce(&crate::scheduler::ActiveContext<'_>, &crate::gitio::Git) -> T,
) -> T {
    let loaded = checkout_policy();
    let roots = state_roots(&fixture.root);
    let context = crate::scheduler::ActiveContext {
        roots: &roots,
        native_platform: "macos",
        replacement_contract: "MacVzExecutionDomainV1",
        class_ids: &loaded.policy.execution_classes.ids,
    };
    let git = crate::gitio::Git::new(&loaded.policy, Path::new("/usr/bin/git"));
    body(&context, &git)
}

fn rejection(fixture: &Fixture, command: Command) -> Option<super::Rejection> {
    with_context(fixture, |context, git| {
        Session::prepare(
            &fixture.root,
            &fixture.source,
            command,
            context,
            git,
            deadline(),
        )
        .err()
    })
}

fn boot_record() -> serde_json::Value {
    json!({"schema_version":"kagiroi.containerization.boot_input_materialization.v1",
        "role":"diagnostic_input_materialization","kernel_relative_name":"kernel",
        "kernel_digest":format!("sha256:{}","1".repeat(64)),"kernel_size_bytes":1,"kernel_allocated_bytes":1,
        "initfs_relative_name":"initfs.ext4","initfs_digest":format!("sha256:{}","2".repeat(64)),
        "initfs_size_bytes":512u64*1024*1024,"initfs_allocated_bytes":1,"image_store_relative_name":"image-store",
        "image_store_digest":"sha256:cde8a93f9861c664bf2b74b4e2893cf877680806f12e7e989eb9c51b2f2e93bf",
        "image_store_size_bytes":1,"image_store_allocated_bytes":1,"upstream_kernel_url":"x",
        "upstream_archive_sha256":"x","upstream_archive_member":"x","upstream_vminit_index_digest":"x",
        "upstream_vminit_arm64_v8_manifest_digest":"sha256:71f6c228becbb32398ee44b8569249524722c2e11030f61cc7a5673695e5a422",
        "runtime":false,"acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}
fn builder_record() -> serde_json::Value {
    json!({"schema_version": "kagiroi.containerization.boundary_policy_builder_input.v1",
        "role": "diagnostic_boundary_policy_builder_input",
        "runtime": false, "acceptance_eligible": false, "release_proof": false, "direct_merge": false})
}
fn write_records(fixture: &Fixture, boot: &serde_json::Value, builder: &serde_json::Value) {
    file(&fixture.boot(), &serde_json::to_vec(boot).unwrap(), 0o600);
    file(
        &fixture.builder(),
        &serde_json::to_vec(builder).unwrap(),
        0o600,
    );
}

#[test]
fn preflight_checks_the_records_before_the_workload_and_its_producer() {
    use super::Rejection::{InputIdentity, WorkloadProducer, WorkloadRoot};
    let fixture = Fixture::new();
    // Placeholder records.
    assert_eq!(rejection(&fixture, fixture.command()), Some(InputIdentity));
    // Valid records proceed to the workload, which has no producer here.
    write_records(&fixture, &boot_record(), &builder_record());
    assert_eq!(
        rejection(&fixture, fixture.command()),
        Some(WorkloadProducer)
    );
    let mut elsewhere = fixture.command();
    elsewhere.workload.root = fixture.root.join("out/run");
    assert_eq!(rejection(&fixture, elsewhere), Some(WorkloadRoot));

    for (builder, key, wrong) in [
        (
            true,
            "schema_version",
            json!("kagiroi.containerization.outer_kvm_builder_input.v1"),
        ),
        (true, "role", json!("diagnostic_outer_kvm_builder_input")),
        (true, "acceptance_eligible", json!(true)),
        (
            false,
            "image_store_digest",
            json!(format!("sha256:{}", "3".repeat(64))),
        ),
        (false, "initfs_size_bytes", json!(1)),
        (false, "release_proof", json!(true)),
        (false, "extra", json!(1)),
    ] {
        let (mut boot, mut other) = (boot_record(), builder_record());
        let record = if builder { &mut other } else { &mut boot };
        record[key] = wrong;
        write_records(&fixture, &boot, &other);
        assert_eq!(
            rejection(&fixture, fixture.command()),
            Some(InputIdentity),
            "{key}"
        );
    }
}

/// The receipt beside the runner has the exact keys and digest, and its owner
/// directory exists, but no closed producer plan stands behind it.
#[test]
fn a_runner_receipt_without_a_closed_producer_is_rejected() {
    let fixture = Fixture::new();
    let action = "c".repeat(64);
    let owner = format!(
        "out/run/build-broker/owner-artifacts-v2/{action}/1.{}",
        "d".repeat(64)
    );
    private(&fixture.root.join(&owner).join("process-custody-v1"));
    file(
        &fixture.root.join(&owner).join("terminal.json"),
        b"{}\n",
        0o600,
    );
    let receipt = json!({"schema":"kagiroi.build_flight_broker.containerization_lifecycle_runner_producer.v1",
        "contract":"BuildFlightBrokerV1.ContainerizationLifecycleRunnerProducerV1",
        "role":"diagnostic_build_provenance","source_generation":format!("sha256:{}",fixture.source),
        "binary_path":RUNNER,"binary_sha256":hash(&fixture.root.join(RUNNER)),"binary_size":1,
        "build_action_id":action,"owner_episode_digest":format!("sha256:{}","e".repeat(64)),
        "child_receipt_digest":format!("sha256:{}","f".repeat(64)),
        "broker_result_path":format!("{owner}/result.json"),
        "broker_result_digest":format!("sha256:{}","1".repeat(64)),
        "broker_terminal_path":format!("{owner}/terminal.json"),
        "broker_terminal_digest":format!("sha256:{}","2".repeat(64)),
        "complete":true,"acceptance_eligible":false,"release_proof":false});
    file(
        &fixture
            .root
            .join(format!("{RUNNER}.kagiroi-build-receipt.json")),
        &serde_json::to_vec(&receipt).unwrap(),
        0o600,
    );
    assert!(with_context(&fixture, |context, _| {
        Session::runner(&fixture.root, &fixture.source, &fixture.command(), context).is_err()
    }));
}
