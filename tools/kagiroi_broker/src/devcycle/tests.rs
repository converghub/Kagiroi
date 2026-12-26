use super::*;
use crate::{fsio, gitio::Git, policy::testing::checkout_policy, sourcegen};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn python() -> &'static str {
    if cfg!(target_os = "macos") {
        "/Library/Developer/CommandLineTools/usr/bin/python3"
    } else {
        "/usr/bin/python3"
    }
}
fn python_command() -> Command {
    let mut cmd = Command::new(python());
    cmd.args(["-I", "-S"])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty");
    cmd
}
fn run_git(git: &Git, root: &Path, args: &[&str]) {
    let output = git
        .command(root)
        .args(args)
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
}
fn argv(args: &[&str]) -> Vec<Vec<u8>> {
    args.iter().map(|s| s.as_bytes().to_vec()).collect()
}

#[test]
fn development_command_selects_root_but_never_reads_a_plan_flag_from_a_value() {
    let root = Path::new("/repo");
    let command = argv(&[
        "cargo",
        "run",
        "-p",
        "xtask",
        "--",
        "--arch=aarch64",
        "dev",
        "--goal",
        "--plan-only",
        "--artifact-dir=out/cycle",
    ]);
    assert_eq!(
        artifact_root(root, &command).unwrap(),
        Some(root.join("out/cycle"))
    );
    assert!(!command_plan_only(&command).unwrap());
    let mut command = command;
    command.push(b"--plan-only".to_vec());
    assert!(command_plan_only(&command).unwrap());
    command.push(b"--plan-only".to_vec());
    assert!(command_plan_only(&command).is_err());
    assert!(
        command_plan_only(&argv(&[
            "cargo", "run", "-p", "xtask", "--", "dev", "--goal"
        ]))
        .is_err()
    );
    assert_eq!(
        artifact_root(
            root,
            &argv(&[
                "cargo",
                "run",
                "--package",
                "xtask",
                "--",
                "dev",
                "--feedback-only"
            ])
        )
        .unwrap(),
        None
    );
    assert_eq!(
        artifact_root(
            root,
            &argv(&["cargo", "run", "--package", "elsewhere", "--", "dev"])
        )
        .unwrap(),
        None
    );
}

#[test]
fn development_command_excludes_non_run_commands_filters_and_runtime_option_values() {
    let root = Path::new("/repo");
    for verb in [
        "clean", "check", "build", "test", "bench", "doc", "metadata",
    ] {
        let command = argv(&["cargo", verb, "--package", "xtask", "--profile", "dev"]);
        assert_eq!(artifact_root(root, &command).unwrap(), None, "{verb}");
        assert!(command_plan_only(&command).is_err());
    }
    for words in [
        vec!["cargo", "test", "-p", "xtask", "dev"],
        vec![
            "cargo",
            "run",
            "-p",
            "xtask",
            "--",
            "--qemu-binary",
            "dev",
            "check",
            "doc-lint",
        ],
        vec![
            "cargo", "run", "-p", "xtask", "--", "docs", "audit", "--report", "dev",
        ],
        vec![
            "cargo",
            "run",
            "--features",
            "--package",
            "xtask",
            "--",
            "dev",
        ],
        vec![
            "cargo",
            "run",
            "-p",
            "xtask",
            "--example",
            "other",
            "--",
            "dev",
        ],
        vec!["cargo", "run", "-p", "xtask", "--bin", "other", "--", "dev"],
        vec!["cargo", "run", "-p", "other", "--", "dev"],
        vec!["cargo", "run", "-p", "xtask", "dev"],
    ] {
        assert_eq!(
            artifact_root(root, &argv(&words)).unwrap(),
            None,
            "{words:?}"
        );
    }
}

#[test]
fn development_command_preserves_cargo_and_xtask_global_option_positions() {
    let root = Path::new("/repo");
    for package in [
        vec!["--package", "xtask"],
        vec!["-p", "xtask"],
        vec!["--package=xtask"],
        vec!["-pxtask"],
    ] {
        let mut words = vec![
            "cargo",
            "+nightly",
            "--color",
            "always",
            "--offline",
            "run",
            "--profile",
            "dev",
        ];
        words.extend(package);
        words.extend([
            "--bin",
            "xtask",
            "--features",
            "dev",
            "--",
            "--arch=aarch64",
            "--qemu-binary",
            "dev",
            "dev",
            "--kernel-features",
            "dev",
            "--no-live",
            "--artifact-dir",
            "out/cycle",
            "--goal",
            "--feedback-only",
            "--plan-only",
        ]);
        assert_eq!(
            artifact_root(root, &argv(&words)).unwrap(),
            Some(root.join("out/cycle"))
        );
        assert!(command_plan_only(&argv(&words)).unwrap());
    }
    let words = argv(&[
        "cargo",
        "run",
        "-p",
        "xtask",
        "--",
        "dev",
        "--goal=--plan-only",
        "--target",
        "--artifact-dir",
        "--baseline=--feedback-only",
    ]);
    assert_eq!(
        artifact_root(root, &words).unwrap(),
        Some(root.join("out/reactor/development-cycle-v1"))
    );
    assert!(!command_plan_only(&words).unwrap());
}

#[test]
fn development_command_rejects_ambiguous_cycle_options_without_new_prebuilt_routes() {
    for tail in [
        vec!["--artifact-dir", "out/one", "--artifact-dir=out/two"],
        vec!["--plan-only", "--plan-only"],
        vec!["--goal"],
        vec!["--unknown-value", "dev"],
    ] {
        let mut words = vec!["cargo", "run", "-p", "xtask", "--", "dev"];
        words.extend(tail);
        assert!(artifact_root(Path::new("/repo"), &argv(&words)).is_err());
        assert!(command_plan_only(&argv(&words)).is_err());
    }
    for words in [
        vec![
            "cargo",
            "run",
            "-p",
            "xtask",
            "--package",
            "xtask",
            "--",
            "dev",
        ],
        vec![
            "cargo",
            "run",
            "-p",
            "xtask",
            "--future-unknown-flag",
            "--",
            "dev",
        ],
    ] {
        assert!(artifact_root(Path::new("/repo"), &argv(&words)).is_err());
    }
    for profile in [
        crate::prebuilt::Profile::Debug,
        crate::prebuilt::Profile::Release,
    ] {
        let producer = argv(&profile.command());
        assert_eq!(crate::prebuilt::Profile::detect(&producer), Some(profile));
        assert_eq!(artifact_root(Path::new("/repo"), &producer).unwrap(), None);
        let direct = argv(&[profile.binary(), "dev", "--plan-only"]);
        assert_eq!(artifact_root(Path::new("/repo"), &direct).unwrap(), None);
    }
}

#[test]
fn nested_autogenesis_dev_preserves_cycle_plan_and_feedback_boundaries() {
    let root = Path::new("/repo");
    for plan in [false, true] {
        let mut words = vec![
            "cargo",
            "run",
            "-p",
            "xtask",
            "--",
            "--arch",
            "aarch64",
            "autogenesis",
            "--qemu-binary",
            "dev",
            "dev",
            "--kernel-features",
            "dev",
            "--artifact-dir",
            "out/cycle",
            "--no-live",
        ];
        if plan {
            words.push("--plan-only");
        }
        assert_eq!(
            artifact_root(root, &argv(&words)).unwrap(),
            Some(root.join("out/cycle"))
        );
        assert_eq!(command_plan_only(&argv(&words)).unwrap(), plan);
    }
    let value = argv(&[
        "cargo",
        "run",
        "-p",
        "xtask",
        "--",
        "autogenesis",
        "dev",
        "--goal=--feedback-only",
        "--plan-only",
    ]);
    assert_eq!(
        artifact_root(root, &value).unwrap(),
        Some(root.join("out/reactor/development-cycle-v1"))
    );
    assert!(command_plan_only(&value).unwrap());
    let feedback = argv(&[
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
    ]);
    assert_eq!(artifact_root(root, &feedback).unwrap(), None);
    assert!(command_plan_only(&feedback).is_err());
    for tail in [
        vec!["autogenesis", "goal-current", "--goal", "dev"],
        vec!["autogenesis", "other", "--foo", "dev"],
        vec![
            "--qemu-binary",
            "dev",
            "autogenesis",
            "goal-current",
            "--goal",
            "dev",
        ],
    ] {
        let mut words = vec!["cargo", "run", "-p", "xtask", "--"];
        words.extend(tail);
        assert_eq!(artifact_root(root, &argv(&words)).unwrap(), None);
        assert!(command_plan_only(&argv(&words)).is_err());
    }
}

#[test]
fn a_plan_is_accepted_only_with_its_exact_phase_records() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let script = root.join("fixture.py");
    fs::write(
        &script,
        include_str!("../testdata/development_cycle_plan_fixture.py"),
    )
    .unwrap();
    for mutation in [
        "valid-live",
        "valid-host",
        "generation-body-blocked",
        "goal-body-schema",
        "impact-body-source",
        "cleanup-body-cycle",
        "cleanup-body-survivor",
        "goal-body-result",
        "impact-body-result",
        "gate-executed",
        "live-executed",
        "preflight-executed",
        "generation-ref-swap",
        "goal-ref-swap",
        "impact-ref-swap",
        "cleanup-ref-swap",
        "phase-source-mismatch",
        "failed-impact",
        "proof-overclaim",
        "source-mismatch",
        "valid-mode0640-over1m",
        "valid-mode0644-over16m",
        "valid-plan-size-limit",
        "oversized-plan-input",
        "group-writable-plan-input",
        "world-writable-plan-input",
    ] {
        let artifact = root.join(mutation);
        let output = python_command()
            .arg(&script)
            .args(["--artifact-dir", artifact.to_str().unwrap()])
            .env("KAGIROI_BUILD_BROKER_TEST_PLAN_MUTATION", mutation)
            .env(
                "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
                format!("sha256:{}", "a".repeat(64)),
            )
            .env(
                "KAGIROI_BUILD_BROKER_ACTION_ID",
                format!("sha256:{}", "b".repeat(64)),
            )
            .env(
                "KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST",
                format!("sha256:{}", "c".repeat(64)),
            )
            .env(
                "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
                format!("sha256:{}", "d".repeat(64)),
            )
            .output()
            .unwrap();
        assert!(output.status.success(), "{mutation}: {output:?}");
        let cycle: Value =
            serde_json::from_slice(&fs::read(artifact.join("development-cycle.json")).unwrap())
                .unwrap();
        let slo: Value =
            serde_json::from_slice(&fs::read(artifact.join("development-cycle-slo.json")).unwrap())
                .unwrap();
        let native = plan::Inputs::read(&artifact)
            .and_then(|inputs| plan::validate(&cycle, &slo, &inputs, &artifact, &root));
        assert_eq!(
            native.is_ok(),
            mutation.starts_with("valid-"),
            "{mutation}: {native:?}"
        );
    }
}

#[test]
fn a_dirty_checkout_is_recorded_path_by_path() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    let git = Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"));
    for name in ["changed", "deleted", "staged"] {
        fs::write(repo.join(name), "original\n").unwrap();
    }
    run_git(&git, &repo, &["init", "-q"]);
    run_git(&git, &repo, &["add", "-A"]);
    run_git(&git, &repo, &["commit", "-q", "-m", "source fixture"]);
    fs::write(repo.join("changed"), "new\n").unwrap();
    fs::remove_file(repo.join("deleted")).unwrap();
    fs::write(repo.join("staged"), "staged\n").unwrap();
    run_git(&git, &repo, &["add", "staged"]);
    fs::write(repo.join("untracked"), [0u8, 255, 10]).unwrap();
    std::os::unix::fs::symlink("changed", repo.join("link")).unwrap();
    let file = |text: &[u8]| json!({"type":"file","mode":0o600,"size":text.len(),"sha256":fsio::sha256_hex(text)});
    assert_eq!(
        source::capture(&git, &repo).unwrap(),
        json!({"schema":"kagiroi.build_source_path_state.v1","paths":{
            "changed":file(b"new\n"), "staged":file(b"staged\n"), "untracked":file(&[0, 255, 10]),
            "deleted":{"type":"missing"},
            "link":{"type":"symlink","target_sha256":fsio::sha256_hex(b"changed")}}})
    );
}

#[test]
fn dirty_generated_preimage_cannot_authorize_a_source_transition() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let repo = root.join("repo");
    fs::create_dir(&repo).unwrap();
    let git = Git::new(&checkout_policy().policy, Path::new("/usr/bin/git"));
    fs::create_dir_all(repo.join("docs/reference/traceability")).unwrap();
    for name in crate::docgen::OUTPUTS {
        fs::write(repo.join(name), "committed output\n").unwrap();
    }
    run_git(&git, &repo, &["init", "-q"]);
    run_git(&git, &repo, &["add", "-A"]);
    run_git(&git, &repo, &["commit", "-q", "-m", "preimages"]);
    fs::write(
        repo.join(crate::docgen::OUTPUTS[0]),
        "uncommitted user work\n",
    )
    .unwrap();
    let before = source::capture(&git, &repo).unwrap();
    let pre = sourcegen::source_generation(&git, &repo).unwrap();
    fs::write(
        repo.join(crate::docgen::OUTPUTS[0]),
        "generated replacement\n",
    )
    .unwrap();
    let after = source::capture(&git, &repo).unwrap();
    let post = sourcegen::source_generation(&git, &repo).unwrap();
    let preparation = json!({"schema":"kagiroi.autogenesis.generation_preparation.v1","acceptance_eligible":true,"release_proof":false,"authorized_generation_transition":true,"generated_paths_were_clean_before_write":true,"pre_source_generation":format!("sha256:{pre}"),"post_source_generation":format!("sha256:{post}"),"outputs":crate::docgen::OUTPUTS.iter().map(|p|json!({"path":p,"exists":true,"digest":fsio::sha256_label(&fs::read(repo.join(p)).unwrap())})).collect::<Vec<_>>()});
    assert!(
        source::generated_transition(&repo, &preparation, &before, &after, &pre, &post).is_err(),
        "a dirty preimage was authorized"
    );

    // A clean generated preimage must remain usable even while unrelated user
    // work is dirty. The ownership check is scoped to the five fixed outputs.
    run_git(&git, &repo, &["add", "-A"]);
    run_git(
        &git,
        &repo,
        &["commit", "-q", "-m", "clean generated baseline"],
    );
    fs::write(repo.join("unrelated-user-work"), "retain me\n").unwrap();
    let before = source::capture(&git, &repo).unwrap();
    let pre = sourcegen::source_generation(&git, &repo).unwrap();
    fs::write(
        repo.join(crate::docgen::OUTPUTS[0]),
        "next generated output\n",
    )
    .unwrap();
    let after = source::capture(&git, &repo).unwrap();
    let post = sourcegen::source_generation(&git, &repo).unwrap();
    let mut clean = preparation;
    clean["pre_source_generation"] = json!(format!("sha256:{pre}"));
    clean["post_source_generation"] = json!(format!("sha256:{post}"));
    clean["outputs"][0]["digest"] = json!(fsio::sha256_label(
        &fs::read(repo.join(crate::docgen::OUTPUTS[0])).unwrap()
    ));
    for case in [
        "clean",
        "unexpected-delta",
        "digest",
        "missing-output",
        "duplicate-output",
    ] {
        let mut preparation = clean.clone();
        let mut after = after.clone();
        match case {
            "unexpected-delta" => {
                after["paths"]["unrelated-user-work"]["sha256"] = json!("0".repeat(64))
            }
            "digest" => {
                preparation["outputs"][0]["digest"] = json!(format!("sha256:{}", "0".repeat(64)))
            }
            "missing-output" => {
                preparation["outputs"].as_array_mut().unwrap().pop();
            }
            "duplicate-output" => {
                let item = preparation["outputs"][0].clone();
                preparation["outputs"].as_array_mut().unwrap().push(item);
            }
            _ => {}
        }
        let native =
            source::generated_transition(&repo, &preparation, &before, &after, &pre, &post);
        assert_eq!(native.is_ok(), case == "clean", "{case}: {native:?}");
    }
}

pub(super) fn normal_parent_fixture(context: &Context, mutation: &str) {
    fs::create_dir_all(&context.artifact).unwrap();
    fs::create_dir_all(context.artifact.join("history")).unwrap();
    fs::create_dir_all(&context.owner_root).unwrap();
    let generation = format!("sha256:{}", context.admission_generation);
    let mut cycle = json!({"schema":"kagiroi.autogenesis.development_cycle.v1","cycle_id":"normal-parent","source_generation":generation,"broker_context":context.broker_context(),"plan_only":false,"release_proof":false,"acceptance_eligible":true,"status":"done","verdict":"pass","blocked":false,"blocking_reason":"not_applicable","structured_terminal_event":{"event":"DevelopmentCycleTerminal","emitted_at_unix_ms":1000}});
    let mut slo = json!({"schema":"kagiroi.autogenesis.development_cycle_slo.v1","cycle_id":"normal-parent","source_generation":generation,"release_proof":false,"local_cycle_acceptance_eligible":true,"terminal_to_process_exit":{"applicable":true}});
    match mutation {
        "owner-mismatch" => {
            cycle["broker_context"]["owner_episode_digest"] =
                json!(format!("sha256:{}", "0".repeat(64)))
        }
        "invalid-id" => cycle["cycle_id"] = json!("../escape"),
        "source-mismatch" => {
            cycle["source_generation"] = json!(format!("sha256:{}", "0".repeat(64)))
        }
        "slo-id" => slo["cycle_id"] = json!("another-cycle"),
        "release-overclaim" => cycle["release_proof"] = json!(true),
        "future-terminal" => {
            cycle["structured_terminal_event"]["emitted_at_unix_ms"] = json!(10_000)
        }
        "missing-terminal" => {
            cycle
                .as_object_mut()
                .unwrap()
                .remove("structured_terminal_event");
        }
        "plan-mode-mismatch" => cycle["plan_only"] = Value::Null,
        "child-block" | "unsafe-child-block" => {
            cycle["acceptance_eligible"] = json!(false);
            cycle["blocked"] = json!(true);
            cycle["blocking_reason"] = json!(if mutation == "child-block" {
                "FIXTURE_TYPED_BLOCK"
            } else {
                "unsafe reason"
            });
        }
        "local-slo" => slo["local_cycle_acceptance_eligible"] = json!(false),
        _ => {}
    }
    for (name, value) in [
        ("development-cycle.json", cycle),
        ("development-cycle-slo.json", slo),
        ("artifact-lifecycle-closeout.json", json!({})),
        (
            "review-decision.json",
            json!({"schema":"kagiroi.autogenesis.development_cycle_review_decision.v1","cycle_id":"normal-parent","source_generation":generation,"release_proof":false}),
        ),
    ] {
        fs::write(context.artifact.join(name), data::encode(&value)).unwrap();
    }
    let hashes = json!({"schema":"kagiroi.autogenesis.artifact_hashes.v1","artifacts":(["development-cycle.json","development-cycle-slo.json"].iter().map(|name|json!({"name":name,"exists":true,"sha256":fsio::sha256_hex(&fs::read(context.artifact.join(name)).unwrap())})).collect::<Vec<_>>())});
    fs::write(
        context.artifact.join("artifact-hashes.json"),
        data::encode(&hashes),
    )
    .unwrap();
    if mutation == "stale-hash" {
        fs::write(
            context.artifact.join("development-cycle-slo.json"),
            b"{\"schema\":\"stale\"}\n",
        )
        .unwrap();
    }
    if mutation == "missing-slo" {
        fs::remove_file(context.artifact.join("development-cycle-slo.json")).unwrap();
    }
    if mutation == "missing-cycle" {
        fs::remove_file(context.artifact.join("development-cycle.json")).unwrap();
    }
    if mutation == "malformed-cycle" {
        fs::write(context.artifact.join("development-cycle.json"), b"{broken").unwrap();
    }
}

#[test]
fn parent_observation_names_each_failure_and_never_mutates_an_unowned_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let context = Context {
        workspace: root.clone(),
        artifact: root.join("out/current"),
        owner_root: root.join("owner"),
        action: "a".repeat(64),
        epoch: 1,
        nonce: "b".repeat(64),
        admission_generation: "c".repeat(64),
        owner_episode_digest: format!("sha256:{}", "d".repeat(64)),
        semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
    };
    let command = [
        "cargo",
        "run",
        "--package",
        "xtask",
        "--",
        "dev",
        "--artifact-dir",
        "out/current",
    ];
    // The blocking reason of each case, and whether its owned root is rewritten.
    for (mutation, expected) in [
        (
            "valid",
            ("NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF", true),
        ),
        ("owner-mismatch", (parent::UNOWNED, false)),
        ("invalid-id", (parent::UNOWNED, false)),
        ("missing-cycle", (parent::UNOWNED, false)),
        ("malformed-cycle", (parent::UNOWNED, false)),
        (
            "source-mismatch",
            ("DEVELOPMENT_CYCLE_SLO_SOURCE_GENERATION_MISMATCH", true),
        ),
        ("slo-id", ("DEVELOPMENT_CYCLE_SLO_IDENTITY_MISMATCH", true)),
        (
            "release-overclaim",
            ("DEVELOPMENT_CYCLE_RELEASE_PROOF_OVERCLAIM", true),
        ),
        (
            "future-terminal",
            ("DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID", true),
        ),
        (
            "missing-terminal",
            ("DEVELOPMENT_CYCLE_TERMINAL_EVENT_INVALID", true),
        ),
        (
            "plan-mode-mismatch",
            ("DEVELOPMENT_CYCLE_PLAN_MODE_MISMATCH", true),
        ),
        ("child-block", ("FIXTURE_TYPED_BLOCK", true)),
        (
            "unsafe-child-block",
            ("DEVELOPMENT_CYCLE_NOT_ACCEPTED", true),
        ),
        (
            "local-slo",
            ("DEVELOPMENT_CYCLE_LOCAL_SLO_NOT_ACCEPTED", true),
        ),
        (
            "stale-hash",
            ("DEVELOPMENT_CYCLE_SLO_SCHEMA_MISMATCH", true),
        ),
        (
            "missing-slo",
            ("DEVELOPMENT_CYCLE_SLO_MISSING_OR_MALFORMED", true),
        ),
        (
            "process-exit",
            ("DEVELOPMENT_CYCLE_PROCESS_EXIT_NONZERO", true),
        ),
        (
            "slow-exit",
            (
                "DEVELOPMENT_CYCLE_CURRENT_TERMINAL_EXIT_EXCEEDED_OR_MISSING",
                true,
            ),
        ),
    ] {
        if context.artifact.exists() {
            fs::remove_dir_all(&context.artifact).unwrap();
        }
        normal_parent_fixture(&context, mutation);
        let original = [
            "development-cycle.json",
            "development-cycle-slo.json",
            "artifact-hashes.json",
        ]
        .map(|name| (name, fs::read(context.artifact.join(name)).ok()));
        let exit = if mutation == "process-exit" { 9 } else { 0 };
        let exit_ms = if mutation == "slow-exit" { 6001 } else { 1100 };
        let actual = parent::reconcile(
            &context,
            &context.admission_generation,
            exit,
            exit_ms,
            &argv(&command),
            &parent::History::default(),
        )
        .unwrap();
        let reason = actual.value["blocking_reason"].as_str().unwrap();
        let mutated = actual.value["artifact_root_mutated"] != false;
        assert_eq!((reason, mutated), expected, "{mutation}");
        assert_eq!(actual.complete, mutation == "valid", "{mutation}");
        if actual.value["artifact_root_mutated"] == false {
            for (name, before) in &original {
                assert_eq!(
                    &fs::read(context.artifact.join(name)).ok(),
                    before,
                    "unowned root changed: {mutation}/{name}"
                );
            }
        }
    }
}

#[test]
fn parent_slo_requires_twenty_distinct_bound_samples_and_uses_an_inclusive_threshold() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let context = Context {
        workspace: root.clone(),
        artifact: root.join("current"),
        owner_root: root.join("owner"),
        action: "a".repeat(64),
        epoch: 1,
        nonce: "b".repeat(64),
        admission_generation: "c".repeat(64),
        owner_episode_digest: format!("sha256:{}", "d".repeat(64)),
        semantic_env_digest: format!("sha256:{}", "e".repeat(64)),
    };
    let command = argv(&["cargo", "run", "--package", "xtask", "--", "dev"]);
    let mut history = parent::History::default();
    for i in 0..19 {
        history.add(format!("prior-{i}"), 6000);
    }
    history.add("prior-0".into(), 6000);
    normal_parent_fixture(&context, "valid");
    let first = parent::reconcile(
        &context,
        &context.admission_generation,
        0,
        6000,
        &command,
        &history,
    )
    .unwrap();
    assert!(first.complete);
    assert_eq!(first.value["sample_count"], 19);
    assert_eq!(first.value["baseline_established"], false);
    assert_eq!(first.value["current_sample_slo_met"], true);
    history.add("prior-extra".into(), 6000);
    normal_parent_fixture(&context, "valid");
    let next = parent::reconcile(
        &context,
        &context.admission_generation,
        0,
        6000,
        &command,
        &history,
    )
    .unwrap();
    assert!(!next.complete);
    assert_eq!(next.value["sample_count"], 20);
    assert_eq!(
        next.value["blocking_reason"],
        "DEVELOPMENT_CYCLE_TERMINAL_EXIT_P95_EXCEEDED_OR_MISSING"
    );
}
