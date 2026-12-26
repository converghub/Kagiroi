//! The two producers of the VM command, run by the real broker binary in a
//! small checkout: a finished run is joined, an interrupted one is finished
//! from its signed plan or closed as failed, and changed history is refused.
//! The worker and the archive are made-up bytes; no VM is started.
use super::*;
use kagiroi_broker::{
    boundary_checker_sources, containerization_producer as producer, fsio, protected_data as data,
};

const PLAN: &str = "containerization-producer-plan.json";

fn worker() -> Vec<u8> {
    let mut bytes = vec![0; 124];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    for (at, value) in [(16, 2u16), (18, 183), (54, 56), (56, 1)] {
        bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }
    for (at, value) in [
        (24, 0x4000u64),
        (32, 64),
        (72, 120),
        (80, 0x4000),
        (96, 4),
        (104, 4),
    ] {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[64..68].copy_from_slice(&1u32.to_le_bytes());
    bytes[68..72].copy_from_slice(&5u32.to_le_bytes());
    bytes
}

fn fixed_fixture() -> Checkout {
    fixed_fixture_options(false)
}

fn fixed_fixture_options(hold_after_assets: bool) -> Checkout {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    fs::create_dir_all(root.join("dist/compat")).unwrap();
    fs::write(
        root.join("dist/compat/rootfs.cpio"),
        b"synthetic host-only fixture input\n",
    )
    .unwrap();
    for path in boundary_checker_sources::PATHS {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), format!("// synthetic {path}\n")).unwrap();
    }
    let files = [
        ("worker", worker()),
        ("source.tar", b"synthetic archive, never unpacked".to_vec()),
    ];
    let seeds = root.join("fixture-assets");
    fs::create_dir(&seeds).unwrap();
    for (name, bytes) in &files {
        fs::write(seeds.join(name), bytes).unwrap();
    }
    let file = |index: usize| {
        let (name, bytes) = &files[index];
        json!({"path":name,"bytes":bytes.len(),"sha256":fsio::sha256_label(bytes)})
    };
    // The program below replaces the words that only a run knows.
    let build_inputs = data::encode(&json!({
        "schema":"kagiroi.boundary_policy.build_inputs.v1","source_root":"__ROOT__",
        "source_generation":"__BARE_SOURCE__",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }));
    let manifest = data::encode(&json!({
        "schema":"kagiroi.boundary_policy.workload_input.v1","role":"diagnostic_build_provenance",
        "source_generation":"__SOURCE__","producer_action_id":"__ACTION__","git_commit":"__HEAD__",
        "source_root":"__ROOT__","worker":file(0),"source_archive":file(1),
        "build_inputs":{"path":"build-inputs.json","bytes":0,"sha256":"__BUILD_INPUTS__"},
        "checker_source_sha256":boundary_checker_sources::from_root(root).unwrap(),
        "operation":"check boundary-policy","timeout_secs":300,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false
    }));
    let rows = files
        .iter()
        .map(|(name, _)| {
            format!(
                "({name:?}, include_bytes!(\"../fixture-assets/{name}\").to_vec(), {}u32)",
                if *name == "worker" { 0o500 } else { 0o400 }
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    let counter = fixture.scratch.join("producer-executions");
    let barrier = if hold_after_assets {
        format!(
            r#"
    fs::write({ready:?},std::process::id().to_string()).unwrap();
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(90);
    while !std::path::Path::new({release:?}).exists() {{
        assert!(std::time::Instant::now()<deadline,"bounded fixture barrier expired");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }}
"#,
            ready = fixture.scratch.join("assets-ready"),
            release = fixture.scratch.join("assets-release")
        )
    } else {
        String::new()
    };
    let body = format!(
        r#"
use std::{{fs,io::Write,os::unix::fs::{{DirBuilderExt,OpenOptionsExt}},path::{{Path,PathBuf}},process::Command}};
fn publish(path: &Path, bytes: &[u8], mode: u32) {{
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(mode).open(path).unwrap();
    file.write_all(bytes).unwrap();file.sync_all().unwrap();
}}
fn main() {{
    assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(), ["boundary-policy-prepare"]);
    let source=std::env::var("KAGIROI_BUILD_BROKER_SOURCE_GENERATION").unwrap();
    let action=std::env::var("KAGIROI_BUILD_BROKER_ACTION_ID").unwrap();
    assert!(source.starts_with("sha256:") && source.len()==71);
    assert!(action.starts_with("sha256:") && action.len()==71);
    assert_eq!(std::env::var("KAGIROI_BUILD_BROKER_EXECUTION_CLASS").unwrap(),"authority-free-local-diagnostic");
    let mut counter=fs::OpenOptions::new().create(true).append(true).mode(0o600).open({counter:?}).unwrap();
    counter.write_all(b"run\n").unwrap();counter.sync_all().unwrap();
    fs::create_dir_all("out/run").unwrap();
    let root=PathBuf::from(format!("out/run/boundary_policy-workload-input-v1-{{}}",&source[7..]));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    for (name,bytes,mode) in [{rows}] {{
        publish(&root.join(name),&bytes,mode);
    }}
    let head=Command::new("/usr/bin/git").args(["-c","core.fsmonitor=false","-c","core.hooksPath=/dev/null","rev-parse","HEAD"])
        .env("GIT_CONFIG_GLOBAL","/dev/null").env("GIT_CONFIG_NOSYSTEM","1").output().unwrap();assert!(head.status.success());
    let head=String::from_utf8(head.stdout).unwrap();
    let here=std::env::current_dir().unwrap().canonicalize().unwrap();
    let here=here.to_str().unwrap();
    let inputs={build_inputs:?}.replace("__ROOT__",here).replace("__BARE_SOURCE__",&source[7..]);
    let inputs_path=root.join("build-inputs.json");
    publish(&inputs_path,inputs.as_bytes(),0o400);
    let digest=Command::new("/usr/bin/shasum").args(["-a","256"]).arg(&inputs_path).output().unwrap();assert!(digest.status.success());
    let digest=format!("sha256:{{}}",&String::from_utf8(digest.stdout).unwrap()[..64]);
    let bytes={manifest:?}.replace("__SOURCE__",&source).replace("__ACTION__",&action).replace("__HEAD__",head.trim())
        .replace("__ROOT__",here).replace("__BUILD_INPUTS__",&digest).replace("\"bytes\":0",&format!("\"bytes\":{{}}",inputs.len()));
    publish(&root.join("manifest.json"),bytes.as_bytes(),0o400);
    fs::File::open(&root).unwrap().sync_all().unwrap();
    {barrier}
}}
"#,
        counter = counter.to_string_lossy(),
        build_inputs = String::from_utf8(build_inputs).unwrap(),
        manifest = String::from_utf8(manifest).unwrap()
    );
    fs::write(root.join("src/main.rs"), body).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "synthetic workload inputs"]);
    fixture
}

fn command(root: &Path) -> Command {
    let mut command = binary(
        root,
        &flight_args(
            "producer-fixed-fixture",
            &["--timeout-secs", "120"],
            &[
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "boundary-policy-prepare",
            ],
        ),
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    command.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    command
}

fn with_context<T>(
    root: &Path,
    operation: impl FnOnce(&kagiroi_broker::scheduler::ActiveContext<'_>) -> T,
) -> T {
    let policy = kagiroi_broker::policy::load_from(root).unwrap();
    let git = kagiroi_broker::gitio::Git::new(&policy.policy, Path::new("/usr/bin/git"));
    let roots = kagiroi_broker::scheduler::StateRoots::discover(&git, root, &Vec::new()).unwrap();
    let platform = std::env::consts::OS;
    operation(&kagiroi_broker::scheduler::ActiveContext {
        roots: &roots,
        native_platform: platform,
        replacement_contract: &policy.policy.flight.native_replacement_contracts[platform],
        class_ids: &policy.policy.execution_classes.ids,
    })
}

#[test]
fn native_fixed_producer_requires_the_signed_plan_for_completion_and_join() {
    let fixture = fixed_fixture();
    let root = &fixture.root;
    let first = command(root).output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let terminal_path = PathBuf::from(evidence(&first).last().expect("owner TerminalV2"));
    let terminal = json_at(root, terminal_path.to_str().unwrap());
    assert_eq!(terminal["role"], "owner");
    let source = terminal["source_generation"].as_str().unwrap();
    let receipt_path = root.join(format!(
        "out/run/boundary_policy-workload-input-v1-{source}/producer.json"
    ));
    let receipt = json_at(root, receipt_path.to_str().unwrap());
    with_context(root, |context| {
        let checked = producer::verify_completed(
            context,
            producer::Kind::BoundaryPolicyWorkload,
            source,
            &terminal_path,
        )
        .unwrap();
        assert_eq!(checked.receipt(), &receipt);
        checked.require_current().unwrap();
    });
    let second = command(root).output().unwrap();
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let joined = json_at(root, evidence(&second).last().unwrap());
    assert_eq!(joined["role"], "joiner");
    assert_eq!(
        fs::read(fixture.scratch.join("producer-executions")).unwrap(),
        b"run\n"
    );
    let plan = terminal_path.parent().unwrap().join(PLAN);
    let retained = fixture.scratch.join("original-plan.json");
    fs::rename(&plan, &retained).unwrap();
    with_context(root, |context| {
        assert!(
            producer::verify_completed(
                context,
                producer::Kind::BoundaryPolicyWorkload,
                source,
                &terminal_path
            )
            .is_err()
        );
    });
    let refused = command(root).output().unwrap();
    assert_ne!(
        refused.status.code(),
        Some(0),
        "generic done Terminal must not complete a producer"
    );
    assert!(!plan.exists());
    assert_eq!(
        fs::read(fixture.scratch.join("producer-executions")).unwrap(),
        b"run\n"
    );
    fs::rename(&retained, &plan).unwrap();
    with_context(root, |context| {
        producer::verify_completed(
            context,
            producer::Kind::BoundaryPolicyWorkload,
            source,
            &terminal_path,
        )
        .unwrap()
        .require_current()
        .unwrap();
    });
}

const STEMS: [&str; 4] = [
    "result",
    "publication",
    "native-same-posix-session-diagnostic",
    "terminal",
];

fn signed_active_anchor(root: &Path, plan: &Value, terminal: &Value) -> PathBuf {
    root.join(".git/kagiroi/build-broker/active-retirements-v2")
        .join(terminal["action_id"].as_str().unwrap())
        .join(format!(
            "{}.{}.{}.json",
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
            plan["original_owner"]["active"]["digest"]
                .as_str()
                .unwrap()
                .strip_prefix("sha256:")
                .unwrap()
        ))
}

fn restore_active(root: &Path, anchor: &Path, bytes: &[u8]) {
    assert!(!active(root).exists());
    assert_eq!(fs::read(anchor).unwrap(), bytes);
    fs::rename(anchor, active(root)).unwrap();
}

fn reserve_from_public(public: &Path, private: &Path, bytes: &[u8]) {
    assert!(!private.exists());
    fs::rename(public, private).unwrap();
    fs::set_permissions(private, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(private, bytes).unwrap();
}

fn restore_stem(owner: &Path, stem: &str, bytes: &[u8], frontier: &str) {
    let private = owner
        .join("native-publication-reservations")
        .join(format!("{stem}.bin"));
    let write = owner.join(format!(".{stem}.write.json"));
    let stage = owner.join(format!(".{stem}.stage.json"));
    let public = owner.join(format!("{stem}.json"));
    fs::write(
        &private,
        if frontier == "reserved_partial" {
            &bytes[..bytes.len() / 2]
        } else if frontier == "reserved_empty" {
            b""
        } else {
            bytes
        },
    )
    .unwrap();
    match frontier {
        "reserved_empty" | "reserved_partial" | "reserved_full" => (),
        "reserved_linked" => fs::hard_link(&private, &write).unwrap(),
        "write" => fs::rename(&private, &write).unwrap(),
        "write_linked" => {
            fs::rename(&private, &write).unwrap();
            fs::hard_link(&write, &stage).unwrap();
        }
        "stage" => fs::rename(&private, &stage).unwrap(),
        "stage_linked" => {
            fs::rename(&private, &stage).unwrap();
            fs::hard_link(&stage, &public).unwrap();
        }
        "final" => fs::rename(&private, &public).unwrap(),
        _ => panic!("unknown fixture frontier {frontier}"),
    }
}

#[test]
fn native_fixed_recovery_resumes_every_original_publication_frontier_without_replay() {
    let fixture = fixed_fixture();
    let root = &fixture.root;
    let first = command(root).output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let terminal_path = PathBuf::from(evidence(&first).last().unwrap());
    let terminal = json_at(root, terminal_path.to_str().unwrap());
    let owner = terminal_path.parent().unwrap();
    let source = terminal["source_generation"].as_str().unwrap();
    let receipt_path = root.join(format!(
        "out/run/boundary_policy-workload-input-v1-{source}/producer.json"
    ));
    let original_receipt = fs::read(&receipt_path).unwrap();
    let receipt_inode = fsio::device_inode(&receipt_path).unwrap();
    let plan_path = owner.join(PLAN);
    let original_plan = fs::read(&plan_path).unwrap();
    let plan = data::unique_json(&original_plan).unwrap();
    let plan_private = PathBuf::from(
        plan["binding"]["publication_plan"]["path"]
            .as_str()
            .unwrap(),
    );
    let receipt_private = PathBuf::from(plan["binding"]["reservation"]["path"].as_str().unwrap());
    let anchor = signed_active_anchor(root, &plan, &terminal);
    let original_active = fs::read(&anchor).unwrap();
    let records = STEMS
        .iter()
        .map(|stem| {
            let path = owner.join(format!("{stem}.json"));
            (
                *stem,
                fs::read(&path).unwrap(),
                fsio::device_inode(&path).unwrap(),
            )
        })
        .collect::<Vec<_>>();
    let mut cases = vec![("plan_linked".to_string(), None)];
    for (index, (stem, _, _)) in records.iter().enumerate() {
        for frontier in [
            "reserved_empty",
            "reserved_partial",
            "reserved_full",
            "reserved_linked",
            "write",
            "write_linked",
            "stage",
            "stage_linked",
            "final",
        ] {
            cases.push((format!("{stem}/{frontier}"), Some((index, frontier))));
        }
    }
    for frontier in [
        "receipt_written",
        "receipt_sealed",
        "receipt_linked",
        "complete",
        "active_linked",
    ] {
        cases.push((frontier.into(), None));
    }
    for (label, selected) in cases {
        restore_active(root, &anchor, &original_active);
        let owner_done =
            label.starts_with("receipt_") || matches!(label.as_str(), "complete" | "active_linked");
        if !owner_done {
            for (stem, _, _) in &records {
                reserve_from_public(
                    &owner.join(format!("{stem}.json")),
                    &owner
                        .join("native-publication-reservations")
                        .join(format!("{stem}.bin")),
                    b"",
                );
            }
        }
        if !matches!(label.as_str(), "complete" | "active_linked") {
            reserve_from_public(
                &receipt_path,
                &receipt_private,
                if label.starts_with("receipt_") {
                    &original_receipt
                } else {
                    b""
                },
            );
            if matches!(label.as_str(), "receipt_sealed" | "receipt_linked") {
                fs::set_permissions(&receipt_private, fs::Permissions::from_mode(0o400)).unwrap();
            }
            if label == "receipt_linked" {
                fs::hard_link(&receipt_private, &receipt_path).unwrap();
            }
        }
        if label == "plan_linked" {
            fs::rename(&plan_path, &plan_private).unwrap();
            fs::hard_link(&plan_private, &plan_path).unwrap();
        }
        if let Some((index, frontier)) = selected {
            for (stem, bytes, _) in &records[..index] {
                restore_stem(owner, stem, bytes, "final");
            }
            let (stem, bytes, _) = &records[index];
            restore_stem(owner, stem, bytes, frontier);
        }
        if label == "active_linked" {
            fs::hard_link(active(root), &anchor).unwrap();
        }
        let output = binary(
            root,
            &flight_args(
                "producer-recovery-follower",
                &["--timeout-secs", "30"],
                &["/usr/bin/true"],
            ),
        )
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(0), "{label}: {output:?}");
        assert!(!active(root).exists(), "{label}");
        assert_eq!(fs::read(&plan_path).unwrap(), original_plan, "{label}");
        assert_eq!(
            fs::read(&receipt_path).unwrap(),
            original_receipt,
            "{label}"
        );
        assert_eq!(
            fsio::device_inode(&receipt_path).unwrap(),
            receipt_inode,
            "{label}"
        );
        assert_eq!(
            fs::metadata(&receipt_path).unwrap().mode() & 0o777,
            0o400,
            "{label}"
        );
        assert!(
            !plan_private.exists() && !receipt_private.exists(),
            "{label}"
        );
        for (stem, bytes, inode) in &records {
            let path = owner.join(format!("{stem}.json"));
            assert_eq!(fs::read(&path).unwrap(), *bytes, "{label}/{stem}");
            assert_eq!(fsio::device_inode(&path).unwrap(), *inode, "{label}/{stem}");
        }
        assert_eq!(
            fs::read(fixture.scratch.join("producer-executions")).unwrap(),
            b"run\n",
            "{label}"
        );
        with_context(root, |context| {
            producer::verify_completed(
                context,
                producer::Kind::BoundaryPolicyWorkload,
                source,
                &terminal_path,
            )
            .unwrap()
            .require_current()
            .unwrap();
        });
    }
}

#[test]
fn native_fixed_unpublished_plan_frontiers_preserve_assets_and_never_recreate_success() {
    for frontier in ["empty", "partial", "full"] {
        let fixture = fixed_fixture();
        let root = &fixture.root;
        let first = command(root).output().unwrap();
        assert_eq!(first.status.code(), Some(0), "{first:?}");
        let terminal_path = PathBuf::from(evidence(&first).last().unwrap());
        let terminal = json_at(root, terminal_path.to_str().unwrap());
        let owner = terminal_path.parent().unwrap();
        let source = terminal["source_generation"].as_str().unwrap();
        let receipt = root.join(format!(
            "out/run/boundary_policy-workload-input-v1-{source}/producer.json"
        ));
        let plan_path = owner.join(PLAN);
        let original_plan = fs::read(&plan_path).unwrap();
        let plan = data::unique_json(&original_plan).unwrap();
        let private_plan = PathBuf::from(
            plan["binding"]["publication_plan"]["path"]
                .as_str()
                .unwrap(),
        );
        let private_receipt =
            PathBuf::from(plan["binding"]["reservation"]["path"].as_str().unwrap());
        let anchor = signed_active_anchor(root, &plan, &terminal);
        let active_bytes = fs::read(&anchor).unwrap();
        restore_active(root, &anchor, &active_bytes);
        for stem in STEMS {
            reserve_from_public(
                &owner.join(format!("{stem}.json")),
                &owner
                    .join("native-publication-reservations")
                    .join(format!("{stem}.bin")),
                b"",
            );
        }
        reserve_from_public(&receipt, &private_receipt, b"");
        let bytes = match frontier {
            "empty" => &b""[..],
            "partial" => &original_plan[..original_plan.len() / 2],
            "full" => &original_plan,
            _ => unreachable!(),
        };
        reserve_from_public(&plan_path, &private_plan, bytes);
        let plan_identity = data::Identity::at(&private_plan).unwrap();
        let receipt_identity = data::Identity::at(&private_receipt).unwrap();
        let assets = fs::read_dir(receipt.parent().unwrap())
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let blob = data::Blob::read(&path, 16 << 20, None).unwrap();
                (path, blob)
            })
            .collect::<Vec<_>>();
        let output = binary(
            root,
            &flight_args(
                "producer-unplanned-follower",
                &["--timeout-secs", "30"],
                &["/usr/bin/true"],
            ),
        )
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(0), "{frontier}: {output:?}");
        assert!(!active(root).exists());
        assert!(!plan_path.exists() && !receipt.exists());
        assert_eq!(fs::read(&private_plan).unwrap(), bytes);
        assert!(plan_identity.unchanged(&private_plan));
        assert!(receipt_identity.unchanged(&private_receipt));
        assert!(assets.iter().all(|(_, blob)| blob.unchanged()));
        let closed = json_at(
            root,
            owner
                .join("containerization-unplanned-resources.json")
                .to_str()
                .unwrap(),
        );
        assert_eq!(closed["state"], "failure_only_resources_retained");
        assert_eq!(closed["resources"]["success_authorized"], false);
        assert_eq!(
            closed["resources"]["private_plan"]["digest"],
            fsio::sha256_label(bytes)
        );
        let failed = json_at(root, terminal_path.to_str().unwrap());
        assert_eq!(failed["verdict"]["blocked"], true);
        assert_eq!(failed["verdict"]["exit_code"], 78);
        with_context(root, |context| {
            assert!(
                producer::verify_completed(
                    context,
                    producer::Kind::BoundaryPolicyWorkload,
                    source,
                    &terminal_path
                )
                .is_err()
            )
        });
        assert_eq!(
            fs::read(fixture.scratch.join("producer-executions")).unwrap(),
            b"run\n"
        );
    }
}

fn spawn_owned(fixture: &Checkout) -> (ProcessCleanup, kagiroi_broker::hostproc::Observation) {
    let log = fs::File::create(fixture.scratch.join("actual-owner.log")).unwrap();
    let owner = command(&fixture.root)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let birth = kagiroi_broker::hostproc::observe(owner.id() as i32).unwrap();
    (
        ProcessCleanup {
            owner: Some(owner),
            birth: None,
        },
        birth,
    )
}

fn kill_owned(processes: &mut ProcessCleanup, birth: &kagiroi_broker::hostproc::Observation) {
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(
        kagiroi_broker::hostproc::observe(birth.pid)
            .unwrap()
            .start_token,
        birth.start_token
    );
    let mut child = processes.owner.take().unwrap();
    assert_eq!(child.id() as i32, birth.pid);
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGKILL));
}

#[test]
fn native_fixed_owner_sigkill_before_plan_is_failure_only_and_preserves_assets() {
    use kagiroi_broker::{hostproc, native_launch};
    let fixture = fixed_fixture_options(true);
    let root = &fixture.root;
    let (mut processes, birth) = spawn_owned(&fixture);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !fixture.scratch.join("assets-ready").is_file() {
        assert!(
            Instant::now() < deadline,
            "the workload files were not published"
        );
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    let (_, selected) = validated_active(root);
    let owner = &selected.owner_evidence_root;
    let prebound =
        native_launch::read_prebound(owner, &selected.action, selected.epoch, &selected.nonce)
            .unwrap();
    let launch = native_launch::read_launch(owner, &prebound).unwrap();
    launch.resources.validate_active(&selected).unwrap();
    assert_eq!(
        hostproc::observe(launch.birth.pid).unwrap().start_token,
        launch.birth.start_token
    );
    processes.birth = Some(launch.birth.clone());
    let binding = &launch.blob.json().unwrap()["execution_resources"]["containerization_producer"];
    let private_plan = PathBuf::from(binding["publication_plan"]["path"].as_str().unwrap());
    let private_receipt = PathBuf::from(binding["reservation"]["path"].as_str().unwrap());
    assert!(fs::read(&private_plan).unwrap().is_empty());
    let plan_identity = data::Identity::at(&private_plan).unwrap();
    let receipt_identity = data::Identity::at(&private_receipt).unwrap();
    let receipt = root.join(format!(
        "out/run/boundary_policy-workload-input-v1-{}/producer.json",
        selected.generation
    ));
    assert!(!owner.join(PLAN).exists() && !receipt.exists());
    let assets = fs::read_dir(receipt.parent().unwrap())
        .unwrap()
        .map(|entry| data::Blob::read(&entry.unwrap().path(), 16 << 20, None).unwrap())
        .collect::<Vec<_>>();
    kill_owned(&mut processes, &birth);
    let output = binary(
        root,
        &flight_args(
            "producer-after-kill-unplanned",
            &["--timeout-secs", "30"],
            &["/usr/bin/true"],
        ),
    )
    .output()
    .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!active(root).exists());
    assert!(!owner.join(PLAN).exists() && !receipt.exists());
    assert!(plan_identity.unchanged(&private_plan) && receipt_identity.unchanged(&private_receipt));
    assert!(assets.iter().all(data::Blob::unchanged));
    let terminal = owner.join("terminal.json");
    let closed = json_at(root, terminal.to_str().unwrap());
    assert_eq!(closed["verdict"]["blocked"], true);
    assert_eq!(closed["verdict"]["exit_code"], 78);
    let cleanup = json_at(
        root,
        owner
            .join("native-process-supervision-v1/recovery-terminal.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(cleanup["cleanup_complete"], true);
    assert_eq!(cleanup["observed_members_after"], json!([]));
    assert_eq!(
        fs::read(fixture.scratch.join("producer-executions")).unwrap(),
        b"run\n"
    );
    with_context(root, |context| {
        assert!(
            producer::verify_completed(
                context,
                producer::Kind::BoundaryPolicyWorkload,
                &selected.generation,
                &terminal
            )
            .is_err()
        )
    });
    processes.birth = None;
}

#[test]
fn native_fixed_owner_sigkill_after_plan_finishes_original_signature_without_replay() {
    use kagiroi_broker::hostproc;
    let fixture = fixed_fixture();
    let root = &fixture.root;
    let (mut processes, birth) = spawn_owned(&fixture);
    let deadline = Instant::now() + Duration::from_secs(60);
    let owner = loop {
        if let Some(raw) = fs::read(active(root))
            .ok()
            .and_then(|bytes| data::unique_json(&bytes).ok())
            && let Some(path) = raw["owner_evidence_root"].as_str()
        {
            break PathBuf::from(path);
        }
        assert!(Instant::now() < deadline);
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none()
        );
        std::thread::sleep(Duration::from_micros(200));
    };
    let path = owner.join(PLAN);
    loop {
        if path.is_file() {
            assert!(hostproc::signal_observed(&birth, libc::SIGSTOP).unwrap());
            break;
        }
        assert!(Instant::now() < deadline);
        assert!(
            processes
                .owner
                .as_mut()
                .unwrap()
                .try_wait()
                .unwrap()
                .is_none(),
            "owner exited before signed plan observation"
        );
        std::thread::sleep(Duration::from_micros(200));
    }
    loop {
        let mut status = 0;
        // SAFETY: this test still owns this unreaped direct child; no foreign pid or wait is used.
        let result =
            unsafe { libc::waitpid(birth.pid, &mut status, libc::WNOHANG | libc::WUNTRACED) };
        assert!(result >= 0);
        if result == birth.pid {
            assert!(libc::WIFSTOPPED(status));
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let (_, selected) = validated_active(root);
    assert_eq!(selected.owner_evidence_root, owner);
    let original_plan = fs::read(&path).unwrap();
    let plan_inode = fsio::device_inode(&path).unwrap();
    let plan = data::unique_json(&original_plan).unwrap();
    let receipt = PathBuf::from(plan["binding"]["destination"].as_str().unwrap());
    assert!(
        !receipt.exists(),
        "stop must precede completed producer publication"
    );
    let terminal = owner.join("terminal.json");
    kill_owned(&mut processes, &birth);
    let output = command(root).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let joined = json_at(root, evidence(&output).last().unwrap());
    assert_eq!(joined["role"], "joiner");
    assert!(!active(root).exists());
    assert_eq!(fs::read(&path).unwrap(), original_plan);
    assert_eq!(fsio::device_inode(&path).unwrap(), plan_inode);
    assert_eq!(
        fs::read(fixture.scratch.join("producer-executions")).unwrap(),
        b"run\n"
    );
    with_context(root, |context| {
        producer::verify_completed(
            context,
            producer::Kind::BoundaryPolicyWorkload,
            &selected.generation,
            &terminal,
        )
        .unwrap()
        .require_current()
        .unwrap()
    });
    let cleanup = json_at(
        root,
        owner
            .join("native-process-supervision-v1/recovery-terminal.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(cleanup["cleanup_complete"], true);
    assert_eq!(cleanup["observed_members_after"], json!([]));
}

#[cfg(target_os = "macos")]
const SWIFT_EXECUTABLE: &str = "out/swiftpm/containerization-controller-v1/out/Products/Debug/kagiroi-containerization-execution-binding-diagnostic";

#[cfg(target_os = "macos")]
fn swift_fixture() -> Checkout {
    let fixture = checkout();
    let package = fixture
        .root
        .join("tools/mac_vz_execution_domain/containerization_controller");
    fs::create_dir_all(package.join("Sources/Fixture")).unwrap();
    fs::write(package.join("Package.swift"),r#"// swift-tools-version: 6.0
import PackageDescription
let package = Package(name: "SyntheticProducer", platforms: [.macOS(.v15)],
    products: [.executable(name: "kagiroi-containerization-execution-binding-diagnostic", targets: ["Fixture"])],
    targets: [.executableTarget(name: "Fixture")])
"#).unwrap();
    fs::write(
        package.join("Sources/Fixture/main.swift"),
        "print(\"synthetic host fixture; no VM\")\n",
    )
    .unwrap();
    git(&fixture.root, &["add", "-A"]);
    git(
        &fixture.root,
        &["commit", "-q", "-m", "synthetic Swift producer"],
    );
    fixture
}

#[cfg(target_os = "macos")]
fn swift_command(root: &Path) -> Command {
    binary(
        root,
        &flight_args(
            "producer-swift-fixture",
            &["--timeout-secs", "120"],
            &[
                "/usr/bin/swift",
                "build",
                "--package-path",
                "tools/mac_vz_execution_domain/containerization_controller",
                "--scratch-path",
                "out/swiftpm/containerization-controller-v1",
                "--build-tests",
                "--disable-automatic-resolution",
                "--build-system",
                "swiftbuild",
            ],
        ),
    )
}

#[test]
#[cfg(target_os = "macos")]
fn native_swift_producer_replaces_only_its_verified_previous_stamp_and_keeps_original_inode() {
    let fixture = swift_fixture();
    let root = &fixture.root;
    let first = swift_command(root).output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let original_terminal = PathBuf::from(evidence(&first).last().unwrap());
    let receipt = root.join(format!("{SWIFT_EXECUTABLE}.kagiroi-build-receipt.json"));
    let original = fs::read(&receipt).unwrap();
    let old_inode = fsio::device_inode(&receipt).unwrap();
    let old = json_at(root, original_terminal.to_str().unwrap());
    with_context(root, |context| {
        producer::verify_completed(
            context,
            producer::Kind::SwiftRunner,
            old["source_generation"].as_str().unwrap(),
            &original_terminal,
        )
        .unwrap()
        .require_current()
        .unwrap()
    });
    let joined = swift_command(root).output().unwrap();
    assert_eq!(joined.status.code(), Some(0), "{joined:?}");
    assert_eq!(
        json_at(root, evidence(&joined).last().unwrap())["role"],
        "joiner"
    );
    assert_eq!(fs::read(&receipt).unwrap(), original);
    assert_eq!(fsio::device_inode(&receipt).unwrap(), old_inode);
    fs::write(
        root.join(
            "tools/mac_vz_execution_domain/containerization_controller/Sources/Fixture/main.swift",
        ),
        "print(\"second synthetic host fixture; no VM\")\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-q", "-m", "second synthetic Swift source"],
    );
    let second = swift_command(root).output().unwrap();
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let terminal = PathBuf::from(evidence(&second).last().unwrap());
    let value = json_at(root, terminal.to_str().unwrap());
    assert_eq!(value["role"], "owner");
    assert_ne!(value["source_generation"], old["source_generation"]);
    let plan = json_at(
        root,
        terminal.parent().unwrap().join(PLAN).to_str().unwrap(),
    );
    let previous = &plan["binding"]["previous"];
    let archived = PathBuf::from(previous["archive"]["path"].as_str().unwrap())
        .join("previous-swift-stamp.json");
    assert_eq!(fs::read(&archived).unwrap(), original);
    assert_eq!(fsio::device_inode(&archived).unwrap(), old_inode);
    assert_ne!(fsio::device_inode(&receipt).unwrap(), old_inode);
    with_context(root, |context| {
        producer::verify_completed(
            context,
            producer::Kind::SwiftRunner,
            value["source_generation"].as_str().unwrap(),
            &terminal,
        )
        .unwrap()
        .require_current()
        .unwrap()
    });
}

#[test]
fn native_fixed_completed_history_rejects_missing_receipt_rebound_asset_and_coordinated_plan_tamper()
 {
    use base64::{Engine, engine::general_purpose::STANDARD};
    for case in [
        "missing_receipt",
        "same_bytes_foreign_inode",
        "coordinated_plan_and_receipt",
    ] {
        let fixture = fixed_fixture();
        let root = &fixture.root;
        let output = command(root).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let terminal = PathBuf::from(evidence(&output).last().unwrap());
        let record = json_at(root, terminal.to_str().unwrap());
        let source = record["source_generation"].as_str().unwrap();
        let receipt = root.join(format!(
            "out/run/boundary_policy-workload-input-v1-{source}/producer.json"
        ));
        let plan = terminal.parent().unwrap().join(PLAN);
        let original_plan = fs::read(&plan).unwrap();
        let original_receipt = fs::read(&receipt).unwrap();
        let originals = fixture.scratch.join("originals");
        fs::create_dir(&originals).unwrap();
        match case {
            "missing_receipt" => {
                fs::rename(&receipt, originals.join("receipt-original-inode.json")).unwrap()
            }
            "same_bytes_foreign_inode" => {
                let asset = receipt.parent().unwrap().join("source.tar");
                let original = originals.join("source-original-inode.tar");
                fs::rename(&asset, &original).unwrap();
                fs::copy(&original, &asset).unwrap();
                fs::set_permissions(&asset, fs::Permissions::from_mode(0o400)).unwrap();
                assert_ne!(
                    fsio::device_inode(&asset).unwrap(),
                    fsio::device_inode(&original).unwrap()
                );
            }
            "coordinated_plan_and_receipt" => {
                let mut altered = data::unique_json(&original_receipt).unwrap();
                altered["child_receipt_digest"] = json!(format!("sha256:{}", "9".repeat(64)));
                let changed = data::encode(&altered);
                let receipt_identity = fsio::device_inode(&receipt).unwrap();
                fs::set_permissions(&receipt, fs::Permissions::from_mode(0o600)).unwrap();
                fs::write(&receipt, &changed).unwrap();
                fs::set_permissions(&receipt, fs::Permissions::from_mode(0o400)).unwrap();
                assert_eq!(fsio::device_inode(&receipt).unwrap(), receipt_identity);
                let mut value = data::unique_json(&original_plan).unwrap();
                value["producer_receipt"]["digest"] = json!(fsio::sha256_label(&changed));
                value["producer_receipt"]["payload_b64"] = json!(STANDARD.encode(&changed));
                let signature = value["signature"].clone();
                let inode = fsio::device_inode(&plan).unwrap();
                fs::write(&plan, data::encode(&value)).unwrap();
                assert_eq!(fsio::device_inode(&plan).unwrap(), inode);
                assert_eq!(
                    data::unique_json(&fs::read(&plan).unwrap()).unwrap()["signature"],
                    signature
                );
            }
            _ => unreachable!(),
        }
        with_context(root, |context| {
            assert!(
                producer::verify_completed(
                    context,
                    producer::Kind::BoundaryPolicyWorkload,
                    source,
                    &terminal
                )
                .is_err(),
                "{case}"
            )
        });
        let denied = command(root).output().unwrap();
        assert_ne!(denied.status.code(), Some(0), "{case}");
        assert_eq!(
            fs::read(fixture.scratch.join("producer-executions")).unwrap(),
            b"run\n",
            "{case}"
        );
        assert!(!active(root).exists());
    }
}

#[test]
#[cfg(target_os = "macos")]
fn native_swift_recovery_preserves_the_signed_preimage_at_each_publication_frontier() {
    let fixture = swift_fixture();
    let root = &fixture.root;
    let first = swift_command(root).output().unwrap();
    assert_eq!(first.status.code(), Some(0), "{first:?}");
    let receipt = root.join(format!("{SWIFT_EXECUTABLE}.kagiroi-build-receipt.json"));
    let old_bytes = fs::read(&receipt).unwrap();
    let old_inode = fsio::device_inode(&receipt).unwrap();
    fs::write(
        root.join(
            "tools/mac_vz_execution_domain/containerization_controller/Sources/Fixture/main.swift",
        ),
        "print(\"second native Swift frontier fixture; no VM\")\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-q", "-m", "second native Swift frontier source"],
    );
    let second = swift_command(root).output().unwrap();
    assert_eq!(second.status.code(), Some(0), "{second:?}");
    let terminal_path = PathBuf::from(evidence(&second).last().unwrap());
    let terminal = json_at(root, terminal_path.to_str().unwrap());
    let owner = terminal_path.parent().unwrap();
    let source = terminal["source_generation"].as_str().unwrap();
    let plan_path = owner.join(PLAN);
    let plan_bytes = fs::read(&plan_path).unwrap();
    let plan_inode = fsio::device_inode(&plan_path).unwrap();
    let plan = data::unique_json(&plan_bytes).unwrap();
    let receipt_bytes = fs::read(&receipt).unwrap();
    let receipt_inode = fsio::device_inode(&receipt).unwrap();
    let private = PathBuf::from(plan["binding"]["reservation"]["path"].as_str().unwrap());
    let archive = PathBuf::from(
        plan["binding"]["previous"]["archive"]["path"]
            .as_str()
            .unwrap(),
    )
    .join("previous-swift-stamp.json");
    assert_eq!(fs::read(&archive).unwrap(), old_bytes);
    assert_eq!(fsio::device_inode(&archive).unwrap(), old_inode);
    let anchor = signed_active_anchor(root, &plan, &terminal);
    let active_bytes = fs::read(&anchor).unwrap();
    for frontier in [
        "old_archive_and_public_links",
        "old_archived_public_vacant",
        "new_receipt_private_and_public_links",
    ] {
        restore_active(root, &anchor, &active_bytes);
        reserve_from_public(
            &receipt,
            &private,
            if frontier == "new_receipt_private_and_public_links" {
                &receipt_bytes
            } else {
                b""
            },
        );
        if frontier == "old_archive_and_public_links" {
            fs::hard_link(&archive, &receipt).unwrap();
        }
        if frontier == "new_receipt_private_and_public_links" {
            fs::hard_link(&private, &receipt).unwrap();
        }
        let output = binary(
            root,
            &flight_args(
                "producer-swift-frontier-follower",
                &["--timeout-secs", "30"],
                &["/usr/bin/true"],
            ),
        )
        .output()
        .unwrap();
        assert_eq!(output.status.code(), Some(0), "{frontier}: {output:?}");
        assert!(!active(root).exists());
        assert_eq!(fs::read(&plan_path).unwrap(), plan_bytes);
        assert_eq!(fsio::device_inode(&plan_path).unwrap(), plan_inode);
        assert_eq!(fs::read(&archive).unwrap(), old_bytes);
        assert_eq!(fsio::device_inode(&archive).unwrap(), old_inode);
        assert_eq!(fs::read(&receipt).unwrap(), receipt_bytes);
        assert_eq!(fsio::device_inode(&receipt).unwrap(), receipt_inode);
        assert!(!private.exists());
        with_context(root, |context| {
            producer::verify_completed(context, producer::Kind::SwiftRunner, source, &terminal_path)
                .unwrap()
                .require_current()
                .unwrap()
        });
    }
}
