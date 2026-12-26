//! #239 K3-2b: the source context a flight hands its child, the cargo
//! target runner, and the caller handoff that reaches no child.

use super::*;
use autogenesis_core::source_context::launch::{self, Sealed};
use autogenesis_core::source_context::{self as context, ContextRequest, SourceRole};
use sha2::{Digest, Sha256};

/// A sealed handoff reserves its exact number in the issuing process. An
/// unrelated thread of the full flight suite may already own that number as
/// an ordinary pipe or file. Exercise the real issuer in a separate copy of
/// this test binary, with no other test sharing its descriptor table.
fn isolated_issuer(probe: &str) {
    let scratch = tempfile::tempdir().unwrap();
    let witness = scratch.path().join("completed");
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            probe,
            "--test-threads=1",
            "--nocapture",
        ])
        .env("KAGIROI_FLIGHT_ISSUER_COMPLETION", &witness)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    // libtest returns success when an exact filter selected zero cases.
    assert_eq!(fs::read_to_string(witness).unwrap(), pid.to_string());
}

fn record_completed_issuer() {
    let witness = std::env::var_os("KAGIROI_FLIGHT_ISSUER_COMPLETION").unwrap();
    fs::write(witness, std::process::id().to_string()).unwrap();
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

/// The flight fixture with the controller checkout shape (a workspace
/// manifest and xtask's), committed.
fn context_checkout(members: bool) -> Checkout {
    let fixture = checkout();
    let root = &fixture.root;
    fs::create_dir_all(root.join("xtask/src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        if members {
            "[workspace]\nmembers = [\"xtask\"]\nresolver = \"2\"\n"
        } else {
            "[workspace]\n"
        },
    )
    .unwrap();
    fs::write(
        root.join("xtask/Cargo.toml"),
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fixture
}

fn commit(fixture: &Checkout) {
    git(&fixture.root, &["add", "-A"]);
    git(
        &fixture.root,
        &["commit", "-q", "-m", "source context fixture"],
    );
}

/// A caller's own handoff: a descriptor sealed for some other executable,
/// attached at 197, and a grant variable without its descriptor.
fn caller_handoff(fixture: &Checkout) -> Sealed {
    let private = fixture.scratch.join("caller-private");
    fs::create_dir_all(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    let request = ContextRequest {
        role: SourceRole::ControllerCheckout,
        root: &fixture.root,
        view: context::ViewRequest::Attested {
            kind: context::ViewKind::GitGeneration,
            digest: "sha256:6363636363636363636363636363636363636363636363636363636363636363",
        },
        attempt_id: "caller",
        attempt_nonce: "caller",
        read: &["."],
        write: &["."],
        write_external: &[],
    };
    let digest = format!("sha256:{}", "c".repeat(64));
    launch::seal_descriptor(&request, &digest, &private).unwrap()
}

/// What a child script records: the handoff variables, the runner variable
/// and descriptors 196 and 197 (the bytes at 197).
const RECORDER: &str = r#"#!/bin/bash
if /bin/cat <&197 > "$1.bytes" 2>/dev/null; then fd197=open; else fd197=closed; rm -f "$1.bytes"; fi
if /bin/cat <&196 >/dev/null 2>&1; then fd196=open; else fd196=closed; fi
{
  printf 'descriptor=%s\n' "${KAGIROI_SOURCE_CONTEXT-unset}"
  printf 'grant=%s\n' "${KAGIROI_SOURCE_CONTEXT_GRANT-unset}"
  printf 'runner=%s\n' "${CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER-${CARGO_TARGET_X86_64_APPLE_DARWIN_RUNNER-${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER-${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER-unset}}}}"
  echo "fd196=$fd196"
  echo "fd197=$fd197"
} > "$1"
"#;
fn recorded(path: &Path) -> (Vec<String>, Vec<u8>) {
    let lines = fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let bytes = fs::read(path.with_extension("txt.bytes")).unwrap_or_default();
    (lines, bytes)
}

/// The prebuilt xtask of the checkout gets the flight's own descriptor (the
/// checkout, the fenced generation, the action and owner nonce, its own
/// executable digest), recorded in the owner root; the caller's handoff
/// (its 197, its variables) reaches neither that child nor a generic one,
/// and does not change the action identity.
#[test]
fn a_prebuilt_child_gets_the_flight_descriptor_and_no_caller_handoff() {
    isolated_issuer("source_context::prebuilt_handoff_issuer_probe");
}

#[test]
#[ignore = "invoked by the isolated source-context issuer test"]
fn prebuilt_handoff_issuer_probe() {
    let fixture = context_checkout(false);
    commit(&fixture);
    let root = &fixture.root;
    let prebuilt = root.join("out/cargo/debug/xtask");
    fs::create_dir_all(prebuilt.parent().unwrap()).unwrap();
    fs::write(&prebuilt, RECORDER).unwrap();
    fs::set_permissions(&prebuilt, fs::Permissions::from_mode(0o755)).unwrap();
    let caller = caller_handoff(&fixture);

    let record = fixture.scratch.join("prebuilt.txt");
    let args = flight_args(
        "source-context-prebuilt",
        &["--timeout-secs", "30"],
        &["out/cargo/debug/xtask", record.to_str().unwrap()],
    );
    let mut command = binary(root, &args);
    caller.attach(&mut command).unwrap();
    command.env(context::GRANT_ENV, "fd:196,sha256:caller");
    let output = command.output().unwrap();
    drop(command);
    assert!(output.status.success(), "{output:?}");
    let terminal = json_at(root, evidence(&output).last().unwrap());
    let (lines, bytes) = recorded(&record);
    let issued = sha256(&bytes);
    assert_ne!(issued, caller.sha256());
    assert_eq!(
        lines,
        [
            format!("descriptor=fd:197,{issued}"),
            "grant=unset".into(),
            "runner=unset".into(),
            "fd196=closed".into(),
            "fd197=open".into(),
        ]
    );
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["schema"], context::SCHEMA);
    assert_eq!(value["role"], "controller_checkout");
    assert_eq!(value["root"], root.to_str().unwrap());
    assert_eq!(
        value["view"],
        json!({
            "kind": "kagiroi.source_view.git_generation.v1",
            "digest": format!("sha256:{}", terminal["source_generation"].as_str().unwrap()),
        })
    );
    assert_eq!(value["attempt"]["id"], terminal["action_id"]);
    assert_eq!(value["attempt"]["nonce"], terminal["owner_nonce"]);
    assert_eq!(
        value["compile_inputs"]["executable_sha256"],
        sha256(RECORDER.as_bytes())
    );
    let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    let receipt = json_at(
        root,
        owner
            .join("source-context-handoff.v1.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(receipt["sha256"], issued);
    assert_eq!(receipt["slot"], "descriptor");
    assert_eq!(receipt["bytes"], value);
    assert_eq!(receipt["acceptance_eligible"], false);

    // A generic child gets nothing from a caller's handoff, and the handoff
    // is not an input of the action: the same command without it is the
    // same action (adopted from the completed first).
    let generic = script(&fixture, "generic.sh", RECORDER);
    let record = fixture.scratch.join("generic.txt");
    let args = flight_args(
        "source-context-generic",
        &["--timeout-secs", "30"],
        &["/bin/bash", &generic, record.to_str().unwrap()],
    );
    let mut actions = Vec::new();
    for with_caller in [true, false] {
        let mut command = binary(root, &args);
        if with_caller {
            caller.attach(&mut command).unwrap();
            command.env(context::GRANT_ENV, "fd:196,sha256:caller");
        }
        let output = command.output().unwrap();
        drop(command);
        assert!(output.status.success(), "{output:?}");
        let terminal = json_at(root, evidence(&output).last().unwrap());
        actions.push(terminal["action_id"].clone());
        if with_caller {
            let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
                .parent()
                .unwrap()
                .to_path_buf();
            assert!(!owner.join("source-context-handoff.v1.json").exists());
            assert_eq!(
                recorded(&record).0,
                [
                    "descriptor=unset",
                    "grant=unset",
                    "runner=unset",
                    "fd196=closed",
                    "fd197=closed",
                ]
            );
        }
    }
    assert_eq!(actions[0], actions[1]);
    record_completed_issuer();
}

/// A `cargo run` of xtask reaches the built binary through the flight's
/// target runner with the descriptor of exactly that binary at 197 (and no
/// grant, runner variable or 196 left); `cargo test` gets no runner and no
/// handoff (decision 1a: the test executables keep the cargo test
/// declaration until K3-2c/K3-2d).
#[test]
fn cargo_run_gets_the_runner_descriptor_and_cargo_test_gets_none() {
    let fixture = context_checkout(true);
    let root = &fixture.root;
    let run_record = fixture.scratch.join("run.txt");
    let test_record = fixture.scratch.join("test.txt");
    let recorder = fixture.scratch.join("recorder.sh");
    fs::write(&recorder, RECORDER).unwrap();
    fs::write(
        root.join("xtask/src/main.rs"),
        format!(
            r#"fn record(path: &str) {{
    let status = std::process::Command::new("/bin/bash")
        .args([{recorder:?}, path])
        .status()
        .unwrap();
    assert!(status.success());
}}
fn main() {{
    record({run_record:?});
}}
#[test]
fn probe() {{
    record({test_record:?});
}}
"#
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = \"out/cargo\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    commit(&fixture);
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let cargo = |scope: &str, words: &[&str]| {
        let mut command = binary(root, &flight_args(scope, &["--timeout-secs", "300"], words));
        command.env("HOME", &account).env(
            "PATH",
            format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
        );
        let output = command.output().unwrap();
        assert!(output.status.success(), "{scope}: {output:?}");
        json_at(root, evidence(&output).last().unwrap())
    };
    let terminal = cargo(
        "source-context-cargo-run",
        &[
            "cargo",
            "run",
            "--locked",
            "--offline",
            "--package",
            "xtask",
            "--",
        ],
    );
    let (lines, bytes) = recorded(&run_record);
    let issued = sha256(&bytes);
    assert_eq!(
        lines,
        [
            format!("descriptor=fd:197,{issued}"),
            "grant=unset".into(),
            "runner=unset".into(),
            "fd196=closed".into(),
            "fd197=open".into(),
        ]
    );
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["schema"], context::SCHEMA);
    assert_eq!(value["root"], root.to_str().unwrap());
    assert_eq!(value["attempt"]["id"], terminal["action_id"]);
    let built = root.join("out/cargo/debug/xtask");
    assert_eq!(
        value["compile_inputs"]["executable_sha256"],
        sha256(&fs::read(&built).unwrap())
    );
    let owner = Path::new(terminal["owner_artifacts"]["result_path"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();
    let receipt = json_at(
        root,
        owner
            .join("source-context-handoff.v1.json")
            .to_str()
            .unwrap(),
    );
    assert_eq!(receipt["slot"], "launch_grant");
    assert_eq!(receipt["bytes"]["schema"], context::GRANT_SCHEMA);
    assert!(receipt["runner_env"].as_str().unwrap().ends_with("_RUNNER"));

    cargo(
        "source-context-cargo-test",
        &[
            "cargo",
            "test",
            "--locked",
            "--offline",
            "--package",
            "xtask",
        ],
    );
    assert_eq!(
        recorded(&test_record).0,
        [
            "descriptor=unset",
            "grant=unset",
            "runner=unset",
            "fd196=closed",
            "fd197=closed",
        ]
    );
}

/// The runner mode refuses with a typed record (exit 78) and starts nothing
/// without a grant, with a grant variable but no descriptor, and with a
/// grant whose bytes are not the digest the variable names.
#[test]
fn the_runner_refuses_a_missing_or_mismatched_grant() {
    isolated_issuer("source_context::runner_grant_issuer_probe");
}

#[test]
#[ignore = "invoked by the isolated source-context issuer test"]
fn runner_grant_issuer_probe() {
    let fixture = context_checkout(false);
    commit(&fixture);
    let marker = fixture.scratch.join("started");
    // The runner starts only a file below the checkout's `out/cargo`.
    let target_path = fixture.root.join("out/cargo/debug/target.sh");
    fs::create_dir_all(target_path.parent().unwrap()).unwrap();
    fs::write(&target_path, format!("#!/bin/sh\n: > {marker:?}\n")).unwrap();
    fs::set_permissions(&target_path, fs::Permissions::from_mode(0o700)).unwrap();
    let target = target_path.to_str().unwrap().to_string();
    let private = fixture.scratch.join("grant-private");
    fs::create_dir_all(&private).unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    let request = ContextRequest {
        role: SourceRole::ControllerCheckout,
        root: &fixture.root,
        view: context::ViewRequest::Attested {
            kind: context::ViewKind::GitGeneration,
            digest: "sha256:6363636363636363636363636363636363636363636363636363636363636363",
        },
        attempt_id: "runner",
        attempt_nonce: "runner",
        read: &["."],
        write: &["."],
        write_external: &[],
    };
    let grant = launch::seal(&context::launch_grant(&request).unwrap(), &private).unwrap();
    let run = |configure: &dyn Fn(&mut Command)| {
        let mut command = Command::new(broker_program());
        command
            .args(["--source-context-runner", &target])
            .current_dir(&fixture.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null());
        configure(&mut command);
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(78), "{output:?}");
        let line: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(line["blocked"], true);
        assert_eq!(line["acceptance_eligible"], false);
        assert!(!marker.exists());
        line["blocking_reason"].as_str().unwrap().to_string()
    };
    assert_eq!(run(&|_| {}), "source_context_missing");
    assert_eq!(
        run(&|command| {
            command.env(context::GRANT_ENV, grant.env_value());
        }),
        "source_context_descriptor_unreadable"
    );
    assert_eq!(
        run(&|command| {
            grant.attach(command).unwrap();
            command.env(
                context::GRANT_ENV,
                format!("fd:196,sha256:{}", "0".repeat(64)),
            );
        }),
        "source_context_descriptor_digest_mismatch"
    );
    // The same grant, intact: the target starts.
    let mut command = Command::new(broker_program());
    command
        .args(["--source-context-runner", &target])
        .current_dir(&fixture.root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null());
    grant.attach(&mut command).unwrap();
    let output = command.output().unwrap();
    drop(command);
    assert!(output.status.success(), "{output:?}");
    assert!(marker.exists());
    record_completed_issuer();
}

/// A command of an issued shape whose executable or
/// manifest is not, by construction, the checkout's own, or whose target is
/// not the host's, is refused before the child: the flight stops with the
/// typed reason (exit 78) and nothing it would have started ran (no marker).
#[test]
fn shapes_not_bound_to_the_checkout_are_refused_before_the_child() {
    let fixture = context_checkout(true);
    let root = &fixture.root;
    let marker = |name: &str| fixture.scratch.join(name);
    fs::write(
        root.join("xtask/src/main.rs"),
        format!(
            "fn main() {{ std::fs::write({:?}, b\"ran\").unwrap(); }}\n",
            marker("checkout-xtask-ran")
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join(".cargo")).unwrap();
    fs::write(
        root.join(".cargo/config.toml"),
        "[build]\ntarget-dir = \"out/cargo\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\nversion = 4\n\n[[package]]\nname = \"xtask\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    commit(&fixture);
    // Another crate named xtask, outside the checkout.
    let other = fixture.scratch.join("other");
    fs::create_dir_all(other.join("src")).unwrap();
    fs::write(
        other.join("Cargo.toml"),
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        other.join("src/main.rs"),
        format!(
            "fn main() {{ std::fs::write({:?}, b\"ran\").unwrap(); }}\n",
            marker("other-xtask-ran")
        ),
    )
    .unwrap();
    // A prebuilt-looking executable outside the checkout.
    let elsewhere = fixture.scratch.join("elsewhere/out/cargo/debug/xtask");
    fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    fs::write(&elsewhere, RECORDER).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o755)).unwrap();
    let account = kagiroi_broker::cargo_tool::account_home().unwrap();
    let manifest = other.join("Cargo.toml");
    let elsewhere_record = marker("elsewhere-ran.txt");
    let cases: Vec<(&str, Vec<String>, Vec<(&str, &str)>, &str)> = vec![
        (
            "source-context-outside-prebuilt",
            vec![
                elsewhere.to_str().unwrap().into(),
                elsewhere_record.to_str().unwrap().into(),
            ],
            vec![],
            "source_context_prebuilt_outside_checkout",
        ),
        (
            "source-context-outside-manifest",
            vec![
                "cargo".into(),
                "run".into(),
                "--offline".into(),
                "--manifest-path".into(),
                manifest.to_str().unwrap().into(),
                "--package".into(),
                "xtask".into(),
                "--".into(),
            ],
            vec![],
            "source_context_cargo_manifest_path_forbidden",
        ),
        (
            "source-context-other-target",
            vec![
                "cargo".into(),
                "run".into(),
                "--locked".into(),
                "--offline".into(),
                "--target".into(),
                "x86_64-unknown-linux-gnu".into(),
                "--package".into(),
                "xtask".into(),
                "--".into(),
            ],
            vec![],
            "source_context_cargo_target_not_host",
        ),
        (
            "source-context-other-target-env",
            vec![
                "cargo".into(),
                "run".into(),
                "--locked".into(),
                "--offline".into(),
                "--package".into(),
                "xtask".into(),
                "--".into(),
            ],
            vec![("CARGO_BUILD_TARGET", "x86_64-unknown-linux-gnu")],
            "source_context_cargo_target_not_host",
        ),
    ];
    for (scope, words, env, reason) in cases {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        let mut command = binary(
            root,
            &flight_args(scope, &["--timeout-secs", "300"], &words),
        );
        command.env("HOME", &account).env(
            "PATH",
            format!("{}:/usr/bin:/bin", account.join(".cargo/bin").display()),
        );
        for (name, value) in env {
            command.env(name, value);
        }
        let output = command.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(78), "{scope}: {output:?}");
        assert!(
            stderr.contains(&format!("source_context_handoff_failed={reason}:")),
            "{scope}: {stderr}"
        );
        for ran in ["checkout-xtask-ran", "other-xtask-ran", "elsewhere-ran.txt"] {
            assert!(!marker(ran).exists(), "{scope}: {ran} exists");
        }
        assert!(!root.join("out/cargo/debug/xtask").exists(), "{scope}");
    }
}
