use std::process::Command;

use remoteops_auth_protocol::RemoteOpsSecurityFloorReportV1;

// The other test of this target that runs the real xtask binary.
#[cfg(target_os = "macos")]
#[path = "cli/workspace_relocation.rs"]
mod workspace_relocation;

#[test]
fn direct_remoteops_cli_is_exact_and_precedes_cargo_home_creation() {
    let working_dir = tempfile::tempdir().expect("tempdir");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(working_dir.path())
        .args(["remote-ops", "security-floor"])
        .output()
        .expect("run xtask RemoteOps CLI");

    assert_eq!(output.status.code(), Some(78));
    assert_eq!(
        output.stdout.as_slice(),
        RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes()
    );
    assert!(output.stderr.is_empty());
    assert!(!working_dir.path().join(".cargo-local").exists());
}

#[test]
fn app_run_is_exact_and_rejects_deleted_transport_arguments() {
    let working_dir = tempfile::tempdir().expect("tempdir");
    let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .current_dir(working_dir.path())
        .args(["app", "run", "--app-id", "org.example.App"])
        .output()
        .expect("run app security floor");
    assert_eq!(output.status.code(), Some(78));
    assert_eq!(
        output.stdout.as_slice(),
        RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes()
    );
    assert!(output.stderr.is_empty());
    assert!(!working_dir.path().join(".cargo-local").exists());

    for deleted in ["--host", "--port", "--timeout-ms", "--out-dir"] {
        let output = Command::new(env!("CARGO_BIN_EXE_xtask"))
            .current_dir(working_dir.path())
            .args([
                "app",
                "run",
                "--app-id",
                "org.example.App",
                deleted,
                "ignored",
            ])
            .output()
            .expect("run app with deleted transport argument");
        assert_eq!(output.status.code(), Some(2), "{deleted}");
        assert!(output.stdout.is_empty(), "{deleted}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unexpected argument"),
            "{deleted}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
