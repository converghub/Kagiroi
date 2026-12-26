use anyhow::{Result, anyhow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ProbeRemoteOpsArgs;

pub(super) fn parse_probe_remote_ops_args(args: &[String]) -> Result<Option<ProbeRemoteOpsArgs>> {
    if !args.iter().any(|arg| arg == "--probe-remote-ops") {
        return Ok(None);
    }

    if args.len() != 1 || args[0] != "--probe-remote-ops" {
        let rejected = args
            .iter()
            .find(|arg| arg.as_str() != "--probe-remote-ops")
            .map(String::as_str)
            .unwrap_or("duplicate --probe-remote-ops");
        return Err(anyhow!("retired RemoteOps probe argument: {}", rejected));
    }

    Ok(Some(ProbeRemoteOpsArgs))
}
