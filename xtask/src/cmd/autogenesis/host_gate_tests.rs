use super::*;

const TEST_GENERATION: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn host_gate_receipt_uses_scoped_non_release_evidence_contract() {
    let evidence = evidence_verdict_value(
        "host-gate-test-run",
        "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        TEST_GENERATION,
        true,
        "not_applicable",
    );
    let validated =
        validate_evidence_verdict_v1(&evidence).expect("host gate evidence must validate");
    assert_eq!(validated.verdict_scope, "development_verification");
    assert_eq!(validated.evidence_class, "structured_verification");
    assert_eq!(validated.lane, "local_interactive");
    assert_eq!(validated.strictness, "non_strict");
    assert!(validated.acceptance_eligible);
    assert!(!validated.release_proof);
}

fn script_of(command: &std::process::Command) -> String {
    let script = command.get_args().last().unwrap();
    script.to_string_lossy().into_owned()
}

/// Each script exists, is named once and runs without the caller's Python
/// site, shell profile or broker test controls.
#[test]
fn build_orchestration_scripts_exist_once_and_run_isolated() {
    let repo = crate::env::workspace_context::test_source_root();
    let mut seen = std::collections::BTreeSet::new();
    for command in &build_orchestration_regression_commands() {
        let script = script_of(command);
        assert!(repo.join(&script).is_file(), "{script}");
        assert!(seen.insert(script.clone()), "{script} is listed twice");
        if script == "scripts/tests/host_bootstrap_contract_test.py" {
            // tomllib requires Python 3.11+, newer than the macOS system Python.
            assert_eq!(command.get_program(), "python3");
        }
        let args = command.get_args().collect::<Vec<_>>();
        match command.get_program().to_str().unwrap() {
            "/bin/bash" => assert_eq!(args[0], "-p", "{script}"),
            "python3" | "/usr/bin/python3" => assert_eq!(args[..2], ["-I", "-S"], "{script}"),
            other => panic!("{script}: {other}"),
        }
        let removed = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(key, _)| key.to_string_lossy().into_owned())
            .collect::<std::collections::BTreeSet<_>>();
        for key in BUILD_ORCHESTRATION_FORBIDDEN_AMBIENT_ENV_KEYS {
            assert!(removed.contains(*key), "{script}: {key}");
        }
    }
}

/// The scripts run in order. The first failure fails the gate without
/// running the rest, and a selection without an executable suite is refused.
#[test]
fn build_orchestration_stops_at_the_first_failure() {
    assert!(
        run_build_orchestration_regression_with(Vec::new(), |_| panic!("empty suite selection"))
            .is_err()
    );
    let all = build_orchestration_regression_commands()
        .iter()
        .map(script_of)
        .collect::<Vec<_>>();
    for fail_at in [0, all.len() / 2, all.len() - 1] {
        let mut calls = Vec::new();
        let result = run_build_orchestration_regression_with(
            build_orchestration_regression_commands(),
            |command| {
                calls.push(script_of(&command));
                if calls.len() == fail_at + 1 {
                    bail!("fixture build orchestration failure");
                }
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, all[..=fail_at]);
    }
}

#[test]
fn routed_scripts_select_their_executing_gate() {
    use autogenesis_core::impact_manifest::{
        impact_manifest_from_value, manifest_classification_for_path,
    };
    let repo = crate::env::workspace_context::test_source_root();
    let path = Path::new("docs/reference/traceability/autogenesis-impact-manifest.json");
    let manifest = impact_manifest_from_value(
        path,
        serde_json::from_slice(&std::fs::read(repo.join(path)).unwrap()).unwrap(),
        &|path| repo.join(path).exists(),
    );
    assert!(manifest.acceptance_eligible);
    let selected = |script: &str, command: &str| {
        let classification = manifest_classification_for_path(script, &manifest);
        assert!(
            classification["verification"]
                .as_str()
                .unwrap()
                .split(';')
                .any(|value| value.trim() == command),
            "{script}: {classification}"
        );
    };
    for script in orchestration_suites::SUITES
        .iter()
        .map(|&(path, _)| path)
        .chain([
            UNITTEST_RUNNER,
            "scripts/kagiroi_check_identity.py",
            "tools/external_ai_probe/probe_server.py",
            "tools/kagiroi_resident_client/resident_client.py",
            "tools/kagiroi_resident_relay/relay_server.py",
            "tools/kagiroi_resident_relay/relay_client.py",
            "scripts/kagiroi_ime_dictionary.py",
            "scripts/kagiroi_ime_mozc.py",
            "scripts/kagiroi_ime_quality.py",
            "tools/ime_mozc/terms.txt",
        ])
    {
        selected(script, "host-gate build-orchestration");
    }
    selected(
        "scripts/tests/kagiroi_broker_install_test.py",
        "host-gate build-source-regular-development",
    );
}

#[test]
fn orchestration_unittest_receipt_requires_executed_successful_cases() {
    let repo = crate::env::workspace_context::test_source_root();
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("sample.py");
    for (body, expected, passed) in [
        ("", 0, false),
        ("    def test_case(self): self.assertTrue(True)", 1, true),
        ("    def test_case(self): self.fail('failed')", 1, false),
        (
            "    def test_case(self): self.skipTest('skipped')",
            1,
            false,
        ),
        (
            "    def test_case(self): subprocess.run([sys.executable, '-c', 'import time; time.sleep(10)'], timeout=0.05)",
            1,
            false,
        ),
    ] {
        std::fs::write(&script, format!("import unittest, subprocess, sys\nclass Probe(unittest.TestCase):\n    pass\n{body}\n")).unwrap();
        let mut command = std::process::Command::new("/usr/bin/python3");
        command
            .current_dir(&repo)
            .args(["-I", "-S", "-B", UNITTEST_RUNNER])
            .arg(&script);
        let mut records = Vec::new();
        assert_eq!(
            run_orchestration_script(command, &mut records).is_ok(),
            passed
        );
        assert_eq!(records.len(), 1);
        let cases = &records[0]["cases"];
        assert_eq!(cases["ran"], expected);
        assert_eq!(cases["expected"].as_array().unwrap().len(), expected);
        assert_eq!(
            cases["passed"].as_array().unwrap().len(),
            usize::from(passed)
        );
        assert_eq!(records[0]["exit_code"] == 0, passed);
    }
}

#[test]
fn build_orchestration_failure_is_saved_before_nonzero_exit() {
    let dir = tempfile::tempdir().unwrap();
    let result = run_host_gate_with_probes(
        "build-orchestration",
        dir.path(),
        false,
        || Some(TEST_GENERATION.to_string()),
        || Ok(TEST_GENERATION.to_string()),
        |_, _, records| {
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", "exit 9"]);
            run_orchestration_script(command, records)
        },
    );
    assert!(result.is_err());
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(
            dir.path()
                .join(host_gate_artifact_filename("build-orchestration")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["verdict"], "blocked");
    assert_eq!(receipt["script_results"][0]["exit_code"], 9);
    assert_eq!(receipt["acceptance_eligible"], false);
}

#[test]
fn build_orchestration_removes_outer_toolchain_and_focused_test_controls() {
    let mut command = std::process::Command::new("bash");
    for (key, value) in [
        ("BASH_ENV", "/outer/startup"),
        ("ENV", "/outer/startup"),
        ("BROKER_TEST_SOURCE_CONTRACT_ONLY", "1"),
        ("KAGIROI_BUILD_BROKER_TEST_PHASE", "direct-cargo"),
        ("KAGIROI_SINGLEFLIGHT_TEST_FAKE_CARGO", "1"),
        ("RUSTC_WRAPPER", "/outer/rustc-wrapper"),
        ("RUSTC_WORKSPACE_WRAPPER", "/outer/workspace-wrapper"),
        ("CARGO_BUILD_RUSTC_WRAPPER", "/outer/build-wrapper"),
        (
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "/outer/build-workspace-wrapper",
        ),
        ("RUSTUP_HOME", "/outer/rustup"),
        ("RUSTUP_TOOLCHAIN", "outer-toolchain"),
        ("CARGO_ALIAS_METADATA", "metadata --no-deps"),
        ("CARGO_HOME", "/cargo-home"),
        ("CARGO_TARGET_DIR", "/cargo-target"),
        ("KAGIROI_SOURCE_GENERATION", TEST_GENERATION),
        ("PATH", "/usr/bin:/bin"),
    ] {
        command.env(key, value);
    }
    sanitize_build_orchestration_ambient_env(
        &mut command,
        [
            "CARGO_ALIAS_METADATA",
            "BROKER_TEST_SOURCE_CONTRACT_ONLY",
            "KAGIROI_BUILD_BROKER_TEST_PHASE",
            "KAGIROI_SINGLEFLIGHT_TEST_FAKE_CARGO",
        ]
        .into_iter()
        .map(std::ffi::OsString::from),
    );
    let env = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();

    for key in [
        "BASH_ENV",
        "ENV",
        "BROKER_TEST_SOURCE_CONTRACT_ONLY",
        "KAGIROI_BUILD_BROKER_TEST_PHASE",
        "KAGIROI_SINGLEFLIGHT_TEST_FAKE_CARGO",
        "RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "CARGO_ALIAS_METADATA",
    ] {
        assert_eq!(env.get(key), Some(&None), "removed {key}");
    }
    for (key, value) in [
        ("CARGO_HOME", "/cargo-home"),
        ("CARGO_TARGET_DIR", "/cargo-target"),
        ("KAGIROI_SOURCE_GENERATION", TEST_GENERATION),
        ("PATH", "/usr/bin:/bin"),
    ] {
        assert_eq!(
            env.get(key),
            Some(&Some(value.to_string())),
            "preserved {key}"
        );
    }
}

#[cfg(unix)]
#[test]
fn the_vm_launcher_test_ignores_ambient_code_injection() {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir().expect("injection fixture directory");
    let marker = temp.path().join("injected");
    std::fs::write(
        temp.path().join("sitecustomize.py"),
        format!(
            "import os\nopen({:?}, 'w').write('python')\nos._exit(0)\n",
            marker.to_str().expect("fixture path")
        ),
    )
    .expect("write Python injection fixture");
    let dirname = temp.path().join("dirname");
    std::fs::write(
        &dirname,
        format!("#!/bin/bash\nprintf path > {:?}\nexit 1\n", marker),
    )
    .expect("write PATH injection fixture");
    std::fs::set_permissions(&dirname, std::fs::Permissions::from_mode(0o700))
        .expect("make fixture executable");
    let output = vm_launcher_test_command()
        .current_dir(crate::env::workspace_context::test_source_root())
        .env("PYTHONPATH", temp.path())
        .env("PATH", format!("{}:/usr/bin:/bin", temp.path().display()))
        .output()
        .expect("run the launcher test with injected ambient paths");
    assert!(
        !marker.exists(),
        "ambient code executed before the launcher test"
    );
    assert!(
        output.status.success(),
        "launcher test failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn static_checks_scrub_secret_and_runtime_ambient_env() {
    let mut command = std::process::Command::new("/usr/bin/python3");
    for (key, value) in [
        ("RUSTC_WRAPPER", "/outer/rustc-wrapper"),
        ("CARGO_ALIAS_METADATA", "metadata --no-deps"),
        ("KAGIROI_REMOTE_OPS_TOKEN_FILE", "/private/token"),
        ("SAMPLE_SECRET", "secret-value"),
        ("KAGIROI_REMOTE_OPS_PORT", "12001"),
        ("KAGIROI_SESSION_SERVICES_MODE", "diagnostic"),
    ] {
        command.env(key, value);
    }
    sanitize_static_check_ambient_env(
        &mut command,
        [
            "RUSTC_WRAPPER",
            "CARGO_ALIAS_METADATA",
            "KAGIROI_REMOTE_OPS_TOKEN_FILE",
            "SAMPLE_SECRET",
            "KAGIROI_REMOTE_OPS_PORT",
            "KAGIROI_SESSION_SERVICES_MODE",
        ]
        .into_iter()
        .map(std::ffi::OsString::from),
    );
    let env = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<std::collections::BTreeMap<_, _>>();

    for key in [
        "RUSTC_WRAPPER",
        "CARGO_ALIAS_METADATA",
        "KAGIROI_REMOTE_OPS_TOKEN_FILE",
        "SAMPLE_SECRET",
        "KAGIROI_REMOTE_OPS_PORT",
    ] {
        assert_eq!(env.get(key), Some(&None), "removed {key}");
    }
    assert_eq!(
        env.get("KAGIROI_SESSION_SERVICES_MODE"),
        Some(&Some("diagnostic".to_string()))
    );
}

#[test]
fn unknown_host_gate_writes_blocked_diagnostic_receipt() {
    let temp = tempfile::tempdir().expect("host gate tempdir");
    let probe_count = std::cell::Cell::new(0_u8);
    run_host_gate_with_probes(
        "unknown/gate",
        temp.path(),
        false,
        || Some(TEST_GENERATION.to_string()),
        || {
            probe_count.set(probe_count.get() + 1);
            Ok(TEST_GENERATION.to_string())
        },
        |_, _, _| panic!("unknown gate validator must not run"),
    )
    .expect("non-strict unknown gate writes typed blocked receipt");
    assert_eq!(probe_count.get(), 2, "standalone pre/post fence count");
    let path = temp
        .path()
        .join(host_gate_artifact_filename("unknown/gate"));
    let receipt: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read unknown host gate receipt"))
            .expect("parse unknown host gate receipt");
    assert_eq!(receipt["schema"], HOST_GATE_SCHEMA);
    assert_eq!(receipt["blocking_reason"], "UNSUPPORTED_HOST_GATE");
    assert_eq!(receipt["acceptance_eligible"], false);
    assert_eq!(receipt["release_proof"], false);
    assert_eq!(receipt["role"], DIAGNOSTIC_ROLE);
    validate_evidence_verdict_v1(&receipt["evidence_verdict"])
        .expect("blocked host gate evidence must validate");
}

#[test]
fn injected_host_gate_probes_preserve_order_and_fail_closed_fences() {
    let cases = [
        (
            "pre-unavailable",
            Some(TEST_GENERATION),
            vec![
                Err(anyhow::anyhow!("pre unavailable")),
                Ok(TEST_GENERATION.to_string()),
            ],
            "SOURCE_GENERATION_UNAVAILABLE",
        ),
        (
            "pre-mismatch",
            Some(TEST_GENERATION),
            vec![
                Ok(
                    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                        .to_string(),
                ),
                Ok(TEST_GENERATION.to_string()),
            ],
            "STALE_SOURCE_GENERATION_BEFORE_EXECUTION",
        ),
        (
            "post-unavailable",
            Some(TEST_GENERATION),
            vec![
                Ok(TEST_GENERATION.to_string()),
                Err(anyhow::anyhow!("post unavailable")),
            ],
            "POST_SOURCE_GENERATION_UNAVAILABLE",
        ),
        (
            "post-drift",
            Some(TEST_GENERATION),
            vec![
                Ok(TEST_GENERATION.to_string()),
                Ok(
                    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
                        .to_string(),
                ),
            ],
            "STALE_SOURCE_GENERATION",
        ),
        (
            "invalid-requested-generation",
            Some("not-a-source-generation"),
            vec![
                Ok(TEST_GENERATION.to_string()),
                Ok(TEST_GENERATION.to_string()),
            ],
            "EXPECTED_SOURCE_GENERATION_INVALID",
        ),
    ];

    for (label, requested, results, expected_reason) in cases {
        let temp = tempfile::tempdir().expect("host gate fence tempdir");
        let mut results = results.into_iter();
        let events = std::cell::RefCell::new(Vec::new());
        run_host_gate_with_probes(
            "doc-lint",
            temp.path(),
            false,
            || requested.map(str::to_string),
            || {
                let event = if events.borrow().is_empty() {
                    "pre"
                } else {
                    "post"
                };
                events.borrow_mut().push(event);
                results.next().expect("exact pre/post probe count")
            },
            |gate_id, _, _| {
                assert_eq!(gate_id, "doc-lint");
                events.borrow_mut().push("validator");
                Ok(())
            },
        )
        .expect("non-strict host gate writes blocked receipt");
        assert!(results.next().is_none(), "{label}: exactly two probes");
        let expected_events = if matches!(label, "post-unavailable" | "post-drift") {
            vec!["pre", "validator", "post"]
        } else {
            vec!["pre", "post"]
        };
        assert_eq!(*events.borrow(), expected_events, "{label}: fence order");
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(temp.path().join(host_gate_artifact_filename("doc-lint")))
                .expect("read host gate fence receipt"),
        )
        .expect("parse host gate fence receipt");
        assert_eq!(receipt["acceptance_eligible"], false, "{label}");
        assert_eq!(receipt["release_proof"], false, "{label}");
        assert_eq!(
            receipt["validator_executed"],
            matches!(label, "post-unavailable" | "post-drift"),
            "{label}"
        );
        assert!(
            receipt["blocking_reasons"]
                .as_array()
                .expect("blocking reasons")
                .iter()
                .any(|reason| reason.as_str() == Some(expected_reason)),
            "{label}: {expected_reason}"
        );
    }
}

#[test]
fn injected_host_gate_happy_path_retains_typed_acceptance_contract() {
    let temp = tempfile::tempdir().expect("host gate happy-path tempdir");
    let events = std::cell::RefCell::new(Vec::new());
    run_host_gate_with_probes(
        "doc-lint",
        temp.path(),
        false,
        || Some(TEST_GENERATION.to_string()),
        || {
            let event = if events.borrow().is_empty() {
                "pre"
            } else {
                "post"
            };
            events.borrow_mut().push(event);
            Ok(TEST_GENERATION.to_string())
        },
        |gate_id, _, _| {
            assert_eq!(gate_id, "doc-lint");
            events.borrow_mut().push("validator");
            Ok(())
        },
    )
    .expect("happy-path host gate receipt");
    assert_eq!(*events.borrow(), ["pre", "validator", "post"]);

    let receipt: Value = serde_json::from_slice(
        &std::fs::read(temp.path().join(host_gate_artifact_filename("doc-lint")))
            .expect("read happy-path host gate receipt"),
    )
    .expect("parse happy-path host gate receipt");
    assert_eq!(receipt["verdict"], "pass");
    assert_eq!(receipt["status"], "done");
    assert_eq!(receipt["validator_executed"], true);
    assert_eq!(receipt["source_generation_matches_before"], true);
    assert_eq!(receipt["source_generation_matches_after"], true);
    assert_eq!(receipt["acceptance_eligible"], true);
    assert_eq!(receipt["release_proof"], false);
    assert_eq!(receipt["role"], HOST_GATE_ROLE);
    assert_eq!(
        receipt["timing"]["schema"],
        "kagiroi.autogenesis.host_gate_timing.v1"
    );
    assert_eq!(receipt["timing"]["acceptance_eligible"], false);
    assert_eq!(receipt["timing"]["release_proof"], false);
    validate_evidence_verdict_v1(&receipt["evidence_verdict"])
        .expect("happy-path host gate evidence must validate");
}
