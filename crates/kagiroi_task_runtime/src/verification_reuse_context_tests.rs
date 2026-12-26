use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::Duration;

fn spec(checkout: &Path, vendor: &Path) -> Value {
    let root = checkout.join("out/isolated-candidate/123-456");
    let toolchain = Path::new("/rust/toolchain");
    let mut argv = vec![
        "/usr/bin/sandbox-exec".to_string(),
        "-f".into(),
        root.join("gate-1.sb").to_string_lossy().into_owned(),
        toolchain.join("bin/cargo").to_string_lossy().into_owned(),
    ];
    argv.extend(crate::isolated::cargo_gate_args(reuse::POWER_COMMAND).unwrap());
    json!({"argv":argv,"cwd":root.join("workspace"),"timeout_ms":10000,"receipt":root.join("gate-1.supervisor.json"),
        "limits":{"memory_stop_bytes":1<<30,"fsize_bytes":1<<30,"nofile":4096},
        "scan_roots":[root.join("workspace"),root.join("workspace"),root.join("target"),root.join("tmp"),root.join("cargo-home")],
        "marked_roots":[vendor],"host_admission_nonce":"a".repeat(64),
        "env":[["PATH","/rust/toolchain/bin:/usr/bin:/bin"],["RUSTC","/rust/toolchain/bin/rustc"],
            ["CARGO_HOME",root.join("cargo-home")],["CARGO_TARGET_DIR",root.join("target")],["TMPDIR",root.join("tmp")],["HOME",root.join("tmp")],
            ["CARGO_NET_OFFLINE","true"],["CARGO_TERM_COLOR","never"],["LC_ALL","C"],
            ["DEVELOPER_DIR","/apple"],["SDKROOT","/apple/sdk"],["CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER","/apple/bin/clang"],
            ["CC_aarch64_apple_darwin","/apple/bin/clang"],["AR_aarch64_apple_darwin","/apple/bin/ar"],
            ["CARGO_INCREMENTAL","0"],["CARGO_PROFILE_TEST_DEBUG","0"],["CARGO_PROFILE_TEST_SPLIT_DEBUGINFO","off"],["CARGO_BUILD_JOBS","3"]]})
}
fn profile(shape: &Shape) -> String {
    let mut text = String::from("(version 1)\n(deny default)\n");
    text.push_str("(allow file-read*");
    for path in shape.roles.keys() {
        text.push_str(&format!(
            " (subpath {})",
            crate::domain::literal(Path::new(path)).unwrap()
        ));
    }
    text.push_str(")\n");
    let mut ancestors = BTreeSet::new();
    for path in shape.roles.keys() {
        ancestors.extend(Path::new(path).ancestors().skip(1).map(Path::to_path_buf));
    }
    text.push_str("(allow file-read-metadata");
    for path in ancestors {
        text.push_str(&format!(
            " (literal {})",
            crate::domain::literal(&path).unwrap()
        ));
    }
    text.push_str(")\n");
    text
}
#[test]
fn unknown_env_secret_override_duplicate_and_path_escape_are_not_reusable() {
    let root = Path::new("/task");
    let vendor = Path::new("/shared/vendor");
    for (key, value) in [
        ("SECRET", "do-not-emit"),
        ("RUSTFLAGS", "--cfg false"),
        ("HOME", "/elsewhere"),
        ("CARGO_BUILD_JOBS", "99"),
    ] {
        let mut test = spec(root, vendor);
        test["env"]
            .as_array_mut()
            .unwrap()
            .push(json!([key, value]));
        assert!(
            normalize_spec(root, &test, vendor, &power_args(), None).is_err(),
            "{key}"
        );
    }
    let mut test = spec(root, vendor);
    test["argv"][4] = json!("build");
    assert!(normalize_spec(root, &test, vendor, &power_args(), None).is_err());
    let mut test = spec(root, vendor);
    test["cwd"] = json!("/another/out/isolated-candidate/x/workspace");
    assert!(normalize_spec(root, &test, vendor, &power_args(), None).is_err());
    let mut test = spec(root, vendor);
    test["unknown"] = json!(true);
    assert!(normalize_spec(root, &test, vendor, &power_args(), None).is_err());
}
#[test]
fn profile_policy_change_is_not_normalized_away() {
    let root = Path::new("/task");
    let vendor = Path::new("/shared/vendor");
    let shape = normalize_spec(root, &spec(root, vendor), vendor, &power_args(), None).unwrap();
    let original = profile(&shape);
    let mut changed = original.clone();
    changed.push_str("(allow network*)\n");
    assert_ne!(
        normalize_profile(&original, &shape.roles).unwrap(),
        normalize_profile(&changed, &shape.roles).unwrap()
    );
    let private = shape.roles.keys().next().unwrap();
    changed = original
        + &format!(
            "(allow file-read-data (literal {}))\n",
            crate::domain::literal(Path::new(private).parent().unwrap()).unwrap()
        );
    let normalized = normalize_profile(&changed, &shape.roles).unwrap();
    assert!(normalized.ends_with(&format!(
        "(allow file-read-data (literal {}))",
        crate::domain::literal(Path::new(private).parent().unwrap()).unwrap()
    )));
}
#[test]
fn content_and_membership_hashes_ignore_checkout_time_but_fence_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let path = root.join("a");
    fs::write(&path, b"old").unwrap();
    let mut first = Capture::new(Instant::now() + Duration::from_secs(30));
    let digest1 = first.tree(&root, true).unwrap();
    let times = fs::metadata(&path).unwrap();
    fs::write(&path, b"new").unwrap();
    let f = OpenOptions::new().write(true).open(&path).unwrap();
    f.set_times(std::fs::FileTimes::new().set_modified(times.modified().unwrap()))
        .unwrap();
    assert!(first.guards.iter().any(|(p, id)| !id.unchanged(p)));
    let mut second = Capture::new(Instant::now() + Duration::from_secs(30));
    assert_ne!(
        second.tree(&root, true).unwrap()["digest"],
        digest1["digest"]
    );
    fs::write(&path, b"old").unwrap();
    let mut third = Capture::new(Instant::now() + Duration::from_secs(30));
    assert_eq!(
        third.tree(&root, true).unwrap()["digest"],
        digest1["digest"]
    );
    fs::rename(&path, root.join("b")).unwrap();
    let mut fourth = Capture::new(Instant::now() + Duration::from_secs(30));
    assert_ne!(
        fourth.tree(&root, true).unwrap()["digest"],
        digest1["digest"]
    );
}
#[test]
fn symlink_escape_and_deadline_refuse_without_tool_execution() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    symlink("/etc/passwd", root.join("escape")).unwrap();
    assert!(
        Capture::new(Instant::now() + Duration::from_secs(10))
            .tree(&root, true)
            .is_err()
    );
    assert_eq!(
        Capture::new(Instant::now()).tree(&root, true),
        Err(Refusal::InputBudgetExceeded)
    );
    let file = root.join("tool");
    fs::write(&file, b"tool").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        Capture::new(Instant::now() + Duration::from_secs(10))
            .file(&file, true)
            .is_err()
    );
}

fn power_args() -> Vec<String> {
    crate::isolated::cargo_gate_args(reuse::POWER_COMMAND).unwrap()
}

/// The runtime gives the seed reader the same sealed grant that prepares the
/// actual Cargo command. Only the test launch option can differ by attempt.
#[cfg(target_os = "macos")]
#[test]
fn inventory_seed_binds_the_runner_without_keying_on_the_test_attempt() {
    use autogenesis_core::source_context::{
        self as context, ContextRequest, SourceRole, ViewKind, ViewRequest,
    };
    let temp = tempfile::tempdir().unwrap();
    let checkout = fs::canonicalize(temp.path()).unwrap();
    let root = checkout.join("out/isolated-candidate/123-456");
    let workspace = root.join("workspace");
    fs::create_dir_all(workspace.join("xtask")).unwrap();
    fs::write(workspace.join("Cargo.toml"), "[workspace]\n").unwrap();
    fs::write(
        workspace.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\n",
    )
    .unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let vendor = checkout.join("vendor");
    let runner = |nonce| {
        let request = ContextRequest {
            role: SourceRole::TestSourceView,
            root: &workspace,
            view: ViewRequest::Attested {
                kind: ViewKind::GitTree,
                digest: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            },
            attempt_id: "test-input",
            attempt_nonce: nonce,
            read: &["."],
            write: &[],
            write_external: &[],
        };
        InputTestRunner {
            path: checkout.join("out/broker/bin/kagiroi-broker"),
            grant: context::launch::seal(&context::launch_grant(&request).unwrap(), &root).unwrap(),
        }
    };
    let first = runner("earlier");
    let second = runner("later");
    let args = crate::isolated::cargo_gate_args(
        autogenesis_core::gate_plan::CROSS_PACKAGE_INPUT_GUARD_OBLIGATION.verification,
    )
    .unwrap();
    let prepared = |r: &InputTestRunner, number: u32| {
        let mut spec = spec(&checkout, &vendor);
        let argv = spec["argv"].as_array_mut().unwrap();
        argv.truncate(4);
        argv[2] = json!(root.join(format!("gate-{number}.sb")));
        argv.extend(args.iter().map(|word| json!(word)));
        argv.extend([json!("--config"), json!(r.cargo_override().unwrap())]);
        spec["receipt"] = json!(root.join(format!("gate-{number}.supervisor.json")));
        spec["env"]
            .as_array_mut()
            .unwrap()
            .push(json!([context::REQUIRED_TEST_VIEW_ENV, "1"]));
        spec
    };
    let a = prepared(&first, 0);
    let b = prepared(&second, 1);
    assert_ne!(a["argv"], b["argv"]);
    let capture = |spec, runner| normalize_spec(&checkout, spec, &vendor, &args, runner);
    let early = capture(&a, Some(&first)).unwrap();
    let current = capture(&b, Some(&second)).unwrap();
    assert_eq!(early.argv, current.argv);
    assert_eq!(early.env, current.env);
    assert_eq!(early.roles, current.roles);
    assert!(capture(&b, Some(&first)).is_err());
    assert!(capture(&b, None).is_err());
    assert!(normalize_spec(&checkout, &b, &vendor, &power_args(), Some(&second)).is_err());
    let mut leaked = b.clone();
    leaked["env"]
        .as_array_mut()
        .unwrap()
        .push(json!([context::GRANT_ENV, second.grant.env_value()]));
    assert!(capture(&leaked, Some(&second)).is_err());
    let mut wrong = b.clone();
    wrong["argv"].as_array_mut().unwrap().pop();
    wrong["argv"]
        .as_array_mut()
        .unwrap()
        .push(json!("target.somewhere.runner='other'"));
    assert!(capture(&wrong, Some(&second)).is_err());
}

#[test]
fn a_changed_hardlinked_input_is_not_the_previous_content() {
    let temp = tempfile::tempdir().unwrap();
    let first = temp.path().join("first");
    let alias = temp.path().join("alias");
    fs::write(&first, b"first bytes").unwrap();
    fs::hard_link(&first, &alias).unwrap();
    let mut capture = Capture::new(Instant::now() + Duration::from_secs(10));
    assert_eq!(
        capture.file(&first, false).unwrap(),
        capture.file(&alias, false).unwrap()
    );
    assert_eq!(capture.bytes, 11);
    fs::write(&first, b"the new contents are longer").unwrap();
    assert_eq!(
        capture.file(&alias, false),
        Err(Refusal::InputChangedDuringRead)
    );
}
