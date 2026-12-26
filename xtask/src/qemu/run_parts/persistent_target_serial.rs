//! Exact primary-serial custody for the host-owned persistent Autogenesis target.
//!
//! This only reuses the existing socketpair serial plan: the child endpoint is
//! inherited at the fixed descriptor, the parent keeps the identity-checked
//! peer, writes are bounded, and guest output is drained into the target's own
//! diagnostic serial log. Serial bytes are never acceptance evidence; the
//! target's structured guest records decide completion.
use super::exact_serial_chardev::{
    ExactPrimarySerialChardevPlanV1, ExactPrimarySerialHostSessionV1,
};
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{Read, Write};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

pub(crate) struct PersistentTargetSerialPlanV1 {
    plan: ExactPrimarySerialChardevPlanV1,
}

/// Append the exact serial arguments. The caller must not add any other
/// `-serial` argument; the plan rejects a collision.
pub(crate) fn persistent_target_serial_plan_v1(
    qemu_args: &mut Vec<String>,
) -> Result<PersistentTargetSerialPlanV1> {
    let mut plan = ExactPrimarySerialChardevPlanV1::new()
        .map_err(|error| anyhow::anyhow!("PERSISTENT_TARGET_SERIAL_PLAN_FAILED: {error}"))?;
    plan.append_qemu_args(qemu_args)
        .map_err(|error| anyhow::anyhow!("PERSISTENT_TARGET_SERIAL_ARGUMENTS_INVALID: {error}"))?;
    Ok(PersistentTargetSerialPlanV1 { plan })
}

#[derive(Clone)]
pub(crate) struct PersistentTargetSerialV1 {
    session: Arc<ExactPrimarySerialHostSessionV1>,
}

impl PersistentTargetSerialPlanV1 {
    /// Bind the inherited endpoint to `command` before it is spawned.
    pub(crate) fn bind(mut self, command: &mut Command) -> Result<PersistentTargetSerialV1> {
        let session = self
            .plan
            .bind_to_command(command)
            .map_err(|error| anyhow::anyhow!("PERSISTENT_TARGET_SERIAL_BIND_FAILED: {error}"))?;
        Ok(PersistentTargetSerialV1 {
            session: Arc::new(session),
        })
    }
}

impl PersistentTargetSerialV1 {
    /// Drain guest output into the owned diagnostic log so the guest UART
    /// never blocks on a full socket. The thread ends at EOF or on error.
    pub(crate) fn start_diagnostic_drain(&self, mut log: File) -> Result<()> {
        let mut reader = self
            .session
            .try_clone_reader()
            .map_err(|error| anyhow::anyhow!("PERSISTENT_TARGET_SERIAL_READER_FAILED: {error}"))?;
        std::thread::Builder::new()
            .name("persistent-target-serial-drain".to_string())
            .spawn(move || {
                let mut buffer = [0u8; 8192];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            if log.write_all(&buffer[..read]).is_err() {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })
            .context("PERSISTENT_TARGET_SERIAL_DRAIN_SPAWN_FAILED")?;
        Ok(())
    }

    pub(crate) fn write_bounded(&self, payload: &[u8], timeout: Duration) -> Result<()> {
        self.session
            .write_serial_bounded(payload, timeout)
            .map_err(|error| anyhow::anyhow!("PERSISTENT_TARGET_SERIAL_WRITE_FAILED: {error}"))
    }

    pub(crate) fn endpoint_binding_digest(&self) -> [u8; 32] {
        self.session.endpoint_binding_digest()
    }
}
