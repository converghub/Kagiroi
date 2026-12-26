use std::process::Command;

use remoteops_auth_protocol::RemoteOpsSecurityFloorReportV1;

#[test]
fn rejected_legacy_authority_argument_cannot_change_or_enrich_the_floor() {
    let output = Command::new(env!("CARGO_BIN_EXE_mcp-kagiroi-bridge"))
        .args(["--probe-remote-ops", "--token", "must-not-be-reflected"])
        .output()
        .expect("run MCP probe CLI");

    assert_eq!(output.status.code(), Some(78));
    assert_eq!(
        output.stdout.as_slice(),
        RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes()
    );
    assert!(output.stderr.is_empty());
}
