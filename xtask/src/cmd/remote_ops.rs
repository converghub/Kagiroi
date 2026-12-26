use anyhow::Result;
use remoteops_auth_protocol::RemoteOpsSecurityFloorReportV1;

/// The only pre-maturity RemoteOps host entrypoint.
///
/// No endpoint, token, request, retry, transport, or fallback argument is
/// accepted until `remoteops.authenticated_transport.v1` has a production
/// origin and strict live evidence.
#[derive(clap::Subcommand, Debug, Clone)]
pub enum RemoteOpsCommand {
    #[command(name = "security-floor")]
    SecurityFloor,
}

pub fn run(command: RemoteOpsCommand) -> Result<()> {
    let RemoteOpsCommand::SecurityFloor = command;
    block_remoteops_security_floor()
}

pub(crate) fn remoteops_security_floor_report_json() -> &'static str {
    core::str::from_utf8(RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes())
        .expect("canonical RemoteOps security-floor JSON must be UTF-8")
}

pub(crate) fn block_remoteops_security_floor<T>() -> Result<T> {
    Err(RemoteOpsSecurityFloorReportV1::canonical().into())
}

pub(crate) fn is_remoteops_security_floor_error(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<RemoteOpsSecurityFloorReportV1>()
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_entry_is_a_zero_effect_typed_blocker() {
        let error = run(RemoteOpsCommand::SecurityFloor).expect_err("security floor must block");
        assert!(is_remoteops_security_floor_error(&error));
        assert_eq!(
            error.to_string().as_bytes(),
            RemoteOpsSecurityFloorReportV1::canonical().canonical_json_bytes()
        );
    }
}
