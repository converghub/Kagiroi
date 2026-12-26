//! Real Cargo maintenance never acquires a DevelopmentCycle writer merely
//! because a profile, filter or another option's value is named `dev`.
use super::*;

fn run(root: &Path, command: &[&str]) -> (Output, Value) {
    let mut request = binary(
        root,
        &flight_args("development-command", &["--timeout-secs", "120"], command),
    );
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    request.env("HOME", &account).env(
        "PATH",
        format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
    );
    let output = request.output().unwrap();
    let terminal = evidence(&output)
        .iter()
        .map(|p| json_at(root, p))
        .find(|v| v["schema"] == "kagiroi.build_flight_broker.terminal.v2")
        .unwrap();
    (output, terminal)
}

#[test]
fn cargo_profile_and_test_filter_dev_do_not_require_or_mutate_a_cycle_closeout() {
    let fixture = prebuilt_checkout();
    let root = &fixture.root;
    // The existing conservative external-input selector may require this
    // synthetic input for a runtime argument named dev. No guest is launched.
    fs::create_dir_all(root.join("dist/compat")).unwrap();
    fs::write(
        root.join("dist/compat/rootfs.cpio"),
        b"synthetic host-only fixture input\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-q", "-m", "non-cycle runtime fixture input"],
    );
    let original = root.join("out/reactor/development-cycle-v1/forensic-quarantine/KEEP");
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, b"preserved original forensic bytes\n").unwrap();
    let identity = fs::metadata(&original).unwrap();
    for command in [
        vec!["cargo", "build", "--package", "xtask", "--profile", "dev"],
        vec!["cargo", "check", "--package", "xtask", "--profile", "dev"],
        vec!["cargo", "test", "--package", "xtask", "--profile", "dev"],
        vec!["cargo", "test", "--package", "xtask", "dev"],
        vec![
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "autogenesis",
            "goal-current",
            "--goal",
            "dev",
        ],
        vec![
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "autogenesis",
            "other",
            "--foo",
            "dev",
        ],
        vec!["cargo", "clean", "--package", "xtask", "--profile", "dev"],
    ] {
        let (output, terminal) = run(root, &command);
        if runtime_unavailable(&output) {
            return;
        }
        assert_eq!(output.status.code(), Some(0), "{command:?}: {output:?}");
        assert_eq!(terminal["verdict"]["blocked"], false);
        let result = json_at(
            root,
            terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
        );
        assert_eq!(result["execution"]["wrapper_exit_code"], 0);
        assert_eq!(result["artifact_writer"]["required"], false);
        assert_eq!(
            result["development_cycle_parent_observation"]["required"],
            false
        );
        assert_eq!(terminal["snapshot_manifest"]["required"], false);
        assert_eq!(terminal["acceptance_eligible"], false);
        assert_eq!(
            fs::read(&original).unwrap(),
            b"preserved original forensic bytes\n"
        );
        let observed = fs::metadata(&original).unwrap();
        assert_eq!(
            (observed.dev(), observed.ino(), observed.mode()),
            (identity.dev(), identity.ino(), identity.mode())
        );
        assert!(
            !root
                .join("out/reactor/development-cycle-v1/development-cycle.json")
                .exists()
        );
        assert!(!active(root).exists());
    }
}

#[test]
fn actual_dev_after_cargo_profile_and_runtime_globals_still_binds_its_plan() {
    let fixture = devcycle_checkout("normal");
    let (output, terminal) = run(
        &fixture.root,
        &[
            "cargo",
            "run",
            "--package",
            "xtask",
            "--profile",
            "dev",
            "--",
            "dev",
            "--arch",
            "aarch64",
            "--qemu-binary",
            "dev",
            "--artifact-dir",
            "out/current",
            "--plan-only",
        ],
    );
    if runtime_unavailable(&output) {
        return;
    }
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let bundle = devcycle_bundle(&fixture.root, &terminal);
    assert!(bundle.closeout.plan_only);
    let result = json_at(
        &fixture.root,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    assert_eq!(result["artifact_writer"]["required"], true);
    assert_eq!(result["artifact_writer"]["lease_bound"], true);
    assert_eq!(terminal["acceptance_eligible"], false);
}

#[test]
fn nested_dev_runs_with_the_same_writer_and_parent_closeout_for_both_modes() {
    for plan in [false, true] {
        let fixture = devcycle_checkout("normal");
        let mut command = vec![
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "autogenesis",
            "dev",
            "--artifact-dir",
            "out/current",
        ];
        if plan {
            command.push("--plan-only");
        }
        let (output, terminal) = run(&fixture.root, &command);
        if runtime_unavailable(&output) {
            return;
        }
        assert_eq!(output.status.code(), Some(0), "{output:?}");
        let bundle = devcycle_bundle(&fixture.root, &terminal);
        assert_eq!(bundle.closeout.plan_only, plan);
        let result = json_at(
            &fixture.root,
            terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
        );
        assert_eq!(result["artifact_writer"]["required"], true);
        assert_eq!(result["artifact_writer"]["lease_bound"], true);
        assert_eq!(
            result["development_cycle_parent_observation"]["required"],
            true
        );
        assert_eq!(
            result["development_cycle_parent_observation"]["accepted"],
            false
        );
        // The parent is a completed, same-run host diagnostic. `accepted`
        // deliberately remains false; completion is checked in its bound body.
        let parent = &result["development_cycle_parent_observation"];
        let raw = fs::read(parent["path"].as_str().unwrap()).unwrap();
        assert_eq!(
            kagiroi_broker::fsio::sha256_hex(&raw),
            parent["digest"].as_str().unwrap()
        );
        let observation: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(observation["blocked"], false);
        assert_eq!(observation["status"], if plan { "planned" } else { "done" });
        assert_eq!(observation["plan_only"], plan);
        assert_eq!(observation["cycle_id"], bundle.closeout.cycle["cycle_id"]);
        assert_eq!(
            observation["source_generation"],
            bundle.closeout.cycle["source_generation"]
        );
        assert_eq!(observation["acceptance_eligible"], false);
        assert_eq!(observation["release_proof"], false);
        assert_eq!(
            fs::read(fixture.root.join("out/devcycle-executions.txt")).unwrap(),
            b"1\n"
        );
        assert_eq!(terminal["acceptance_eligible"], false);
    }
}

#[test]
fn nested_feedback_keeps_its_existing_before_child_rejection_and_original_root() {
    let fixture = devcycle_checkout("normal");
    let original = fixture
        .root
        .join("out/reactor/development-cycle-v1/forensic-quarantine/KEEP");
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, b"preserved original forensic bytes\n").unwrap();
    let identity = fs::metadata(&original).unwrap();
    let args = flight_args(
        "retired-diagnostic",
        &["--timeout-secs", "120"],
        &[
            "cargo",
            "run",
            "--package",
            "xtask",
            "--",
            "autogenesis",
            "dev",
            "--changed",
            "--feedback-only",
            "--storage-limit-bytes",
            "27917287424",
            "--artifact-dir",
            "out/reactor/development-feedback-v1",
        ],
    );
    let output = binary(&fixture.root, &args).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let rejection: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        rejection["schema"],
        "kagiroi.build_flight_broker.preexec_rejection.v1"
    );
    assert_eq!(rejection["child_started"], false);
    assert_eq!(rejection["helper_started"], false);
    assert_eq!(
        rejection["blocking_reason"],
        "feedback_only_command_contract_invalid"
    );
    assert!(!fixture.root.join("out/devcycle-executions.txt").exists());
    assert!(
        !fixture
            .root
            .join("out/reactor/development-feedback-v1")
            .exists()
    );
    assert_eq!(
        fs::read(&original).unwrap(),
        b"preserved original forensic bytes\n"
    );
    let observed = fs::metadata(&original).unwrap();
    assert_eq!(
        (observed.dev(), observed.ino(), observed.mode()),
        (identity.dev(), identity.ino(), identity.mode())
    );
    assert!(!active(&fixture.root).exists());
}
