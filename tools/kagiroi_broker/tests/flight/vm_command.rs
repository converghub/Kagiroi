//! The one command that starts a VM, as the real binary admits it: a wrong
//! class, shape or timeout, or files that are not there, start nothing.
use super::*;

/// The refusal `reason` of a Mac. Every other host refuses the command before
/// it looks at the shape.
fn on_macos(reason: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        reason
    } else {
        "containerization_lifecycle_requires_macos"
    }
}

/// Exit 78 with exactly one pre-exec rejection record; nothing started.
fn reject(root: &Path, class: &str, timeout: &str, command: &[String]) -> String {
    let mut args = vec![
        "--scope",
        "vm-command-fixture",
        "--execution-class",
        class,
        "--timeout-secs",
        timeout,
        "--",
    ];
    args.extend(command.iter().map(String::as_str));
    let output = binary(root, &args).output().unwrap();
    assert_eq!(output.status.code(), Some(78), "{output:?}");
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    let rows: Vec<Value> = stdout
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "{output:?}");
    let value = &rows[0];
    assert_eq!(value["contract"], "BuildFlightBrokerPreExecRejectionV1");
    assert_eq!(value["blocked"], true);
    assert_eq!(value["child_started"], false);
    assert_eq!(value["helper_started"], false);
    assert_eq!(value["acceptance_eligible"], false);
    assert!(!root.join("missing").exists());
    assert!(!active(root).exists());
    value["blocking_reason"].as_str().unwrap().to_string()
}

#[test]
fn a_vm_command_that_is_not_exact_starts_nothing() {
    const SHAPE: &str = "containerization_lifecycle_command_shape_invalid";
    let fixture = checkout();
    let root = &fixture.root;
    let mut command: Vec<String> = vec![
        "bash".into(),
        "scripts/tests/kagiroi_mac_vz_containerization_controller_test.sh".into(),
        "--boundary-policy-capture".into(),
    ];
    for name in ["runner", "boot", "builder", "workload"] {
        command.push(root.join("missing").join(name).display().to_string());
        command.push(format!("sha256:{}", "a".repeat(64)));
    }
    command.push(root.join("missing/evidence").display().to_string());

    for class in [
        FREE,
        "qemu-guest-contained",
        "containerization-guest-contained",
    ] {
        let reason = reject(root, class, "900", &command);
        assert!(
            !reason.starts_with("containerization_lifecycle"),
            "{class}: {reason}"
        );
    }
    let contained =
        |timeout, command: &[String]| reject(root, "descendant-contained", timeout, command);
    let mut extra = command.clone();
    extra.push("--extra".into());
    let mut digest = command.clone();
    digest[4] = "not-a-digest".into();
    let mut flag = command.clone();
    flag[2] = "--input-vm-capture".into();
    for case in [&command[..command.len() - 1], &extra, &digest, &flag] {
        assert_eq!(contained("900", case), on_macos(SHAPE));
    }
    // The exact shape still needs its files and its fixed timeout.
    assert_eq!(
        contained("900", &command),
        on_macos("containerization_lifecycle_input_identity_invalid")
    );
    assert_eq!(
        contained("30", &command),
        on_macos("containerization_lifecycle_timeout_invalid")
    );
}
