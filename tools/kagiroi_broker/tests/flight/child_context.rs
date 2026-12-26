use super::*;

#[cfg(target_os = "macos")]
#[test]
fn an_inherited_admission_fd_is_retained_here_and_closed_on_fixture_exec() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("original");
    let marker = dir.path().join("completed");
    fs::write(&input, b"admission-probe").unwrap();
    // A spawn file action installs the fixture's own original descriptor
    // without touching an FD of this process or running post-fork Rust.
    let run = Command::new("/usr/bin/python3")
        .args(["-I", "-S", "-c", r#"import os, sys
exe, path = sys.argv[1:]
argv = [exe, "--ignored", "--exact", "child_context::inherited_fd_startup_probe", "--test-threads=1"]
pid = os.posix_spawn(exe, argv, os.environ, file_actions=[(os.POSIX_SPAWN_OPEN, 201, path, os.O_RDONLY, 0)])
status = os.waitpid(pid, 0)[1]
sys.exit(os.waitstatus_to_exitcode(status))"#])
        .arg(std::env::current_exe().unwrap()).arg(&input)
        .env("KAGIROI_FD_STARTUP_INPUT", &input)
        .env("KAGIROI_FD_STARTUP_MARKER", &marker)
        .output().unwrap();
    assert!(run.status.success(), "{run:?}");
    assert_eq!(fs::read(&marker).unwrap(), b"admission-probe");
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "launched with a known inherited descriptor by the startup test"]
fn inherited_fd_startup_probe() {
    use std::os::fd::{AsFd, BorrowedFd};
    use std::os::unix::fs::FileExt;
    let fd = kagiroi_broker::supervise::ADMISSION_FD;
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);
    // SAFETY: F_GETFD succeeded above. The child owns this fd for the
    // duration of this test and reads only via its duplicate.
    let original = unsafe { BorrowedFd::borrow_raw(fd) };
    let file = fs::File::from(original.as_fd().try_clone_to_owned().unwrap());
    let expected = fs::metadata(std::env::var_os("KAGIROI_FD_STARTUP_INPUT").unwrap()).unwrap();
    let observed = file.metadata().unwrap();
    assert_eq!(
        (observed.dev(), observed.ino()),
        (expected.dev(), expected.ino())
    );
    let mut bytes = [0; 15];
    file.read_exact_at(&mut bytes, 0).unwrap();
    let result = Command::new("/usr/bin/python3")
        .args([
            "-I",
            "-S",
            "-c",
            r#"import errno, os
try: os.fstat(201)
except OSError as error: assert error.errno == errno.EBADF
else: raise AssertionError('fixture inherited a foreign fd201')"#,
        ])
        .status()
        .unwrap();
    assert!(result.success());
    fs::write(
        std::env::var_os("KAGIROI_FD_STARTUP_MARKER").unwrap(),
        bytes,
    )
    .unwrap();
}

#[test]
fn generic_child_context_is_bound_to_its_actual_owner_receipt() {
    let fixture = checkout();
    let child = script(
        &fixture,
        "context.sh",
        r#"#!/bin/sh
set -eu
printf '%s\n' "$KAGIROI_BUILD_BROKER_EXECUTION_CLASS" \
  "$KAGIROI_BUILD_BROKER_ACTION_ID" \
  "$KAGIROI_BUILD_BROKER_OWNER_EPISODE_DIGEST" \
  "$KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS" \
  "$KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST" \
  "$KAGIROI_BUILD_BROKER_SOURCE_GENERATION" \
  "$KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256" \
  "$KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH" > "$1"
"#,
    );
    let captured = fixture.scratch.join("child-context.txt");
    let args = flight_args(
        "generic-child-context",
        &["--timeout-secs", "10"],
        &["/bin/sh", &child, captured.to_str().unwrap()],
    );
    let mut command = binary(&fixture.root, &args);
    // A caller cannot replace the owner-derived values with its ambient
    // projection. These names are not authority supplied by the caller.
    for name in [
        "EXECUTION_CLASS",
        "ACTION_ID",
        "OWNER_EPISODE_DIGEST",
        "REQUEST_STARTED_MONOTONIC_MS",
        "SEMANTIC_ENV_DIGEST",
        "SOURCE_GENERATION",
        "EXTERNAL_COMPILE_INPUT_SHA256",
        "EXTERNAL_COMPILE_INPUT_PATH",
    ] {
        command.env(
            format!("KAGIROI_BUILD_BROKER_{name}"),
            "forged-caller-value",
        );
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let terminal = json_at(&fixture.root, evidence(&output).last().unwrap());
    let result = json_at(
        &fixture.root,
        terminal["owner_artifacts"]["result_path"].as_str().unwrap(),
    );
    let fields = fs::read_to_string(captured).unwrap();
    let fields: Vec<_> = fields.lines().collect();
    assert_eq!(fields.len(), 8);
    assert_eq!(fields[0], FREE);
    assert_eq!(
        fields[1],
        format!("sha256:{}", terminal["action_id"].as_str().unwrap())
    );
    assert_eq!(
        fields[2],
        kagiroi_broker::identity::owner_episode_digest(
            terminal["action_id"].as_str().unwrap(),
            terminal["lease_epoch"].as_u64().unwrap(),
            terminal["owner_nonce"].as_str().unwrap(),
        )
    );
    assert!(fields[3].parse::<u64>().unwrap() > 0);
    assert_eq!(
        fields[4],
        result["action_identity"]["semantic_env_digest"]
            .as_str()
            .unwrap()
    );
    assert_eq!(
        fields[5],
        format!("sha256:{}", terminal["source_generation"].as_str().unwrap())
    );
    assert_eq!(fields[6], "");
    assert_eq!(fields[7], "");
    assert_eq!(terminal["acceptance_eligible"], false);
    assert_eq!(terminal["release_proof"], false);
}

#[test]
fn an_ambient_compiler_or_wrapper_refuses_cargo_and_generic_children_before_admission() {
    use kagiroi_broker::compiler_wrapper::{COMPILER_ENV, Refusal, WRAPPER_ENV};
    let fixture = checkout();
    let marker = fixture.scratch.join("child");
    for key in WRAPPER_ENV.iter().chain(COMPILER_ENV).copied() {
        for child in [
            &["/bin/touch", marker.to_str().unwrap()][..],
            &["cargo", "check"][..],
        ] {
            let args = flight_args("wrapper-request-refused", &["--timeout-secs", "10"], child);
            let mut command = binary(&fixture.root, &args);
            command.env(key, "/caller/override");
            let output = command.output().unwrap();
            assert_eq!(output.status.code(), Some(78), "{key} {output:?}");
            let record: Value = serde_json::from_slice(&output.stdout).unwrap();
            let refusal = if WRAPPER_ENV.contains(&key) {
                Refusal::AmbientWrapper(key)
            } else {
                Refusal::CompilerOverride(key.to_string())
            };
            assert_eq!(record["blocking_reason"], refusal.reason());
            assert_eq!(record["child_started"], false);
            assert_eq!(record["helper_started"], false);
            assert!(!marker.exists());
            assert!(
                !fixture
                    .root
                    .join("out/run/build-broker/owner-artifacts-v2")
                    .exists()
            );
        }
    }
}
