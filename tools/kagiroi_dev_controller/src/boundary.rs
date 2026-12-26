use serde_json::Value;
use std::path::Path;
#[derive(Clone, Copy, Debug)]
pub(crate) enum ProcessCustodyContainmentScopeV1 {
    SamePosixSession,
}
impl ProcessCustodyContainmentScopeV1 {
    pub(crate) const fn as_str(self) -> &'static str {
        "same_posix_session"
    }
    pub(crate) const fn local_acceptance_eligible(self) -> bool {
        false
    }
}
pub(crate) fn validate_process_custody_v1(
    compact: &Value,
    owner_root: &Path,
    action: &str,
    epoch: u64,
    nonce: &str,
) -> Result<ProcessCustodyContainmentScopeV1, String> {
    let object = compact
        .as_object()
        .ok_or("process custody reference object missing")?;
    if object.len() != 3
        || !["required", "terminal_path", "terminal_digest"]
            .iter()
            .all(|k| object.contains_key(*k))
        || compact["required"] != true
    {
        return Err("process custody reference shape invalid".into());
    }
    let path = Path::new(
        compact["terminal_path"]
            .as_str()
            .ok_or("process custody path missing")?,
    );
    let digest = compact["terminal_digest"]
        .as_str()
        .ok_or("process custody digest missing")?;
    if path == kagiroi_broker::native_recovery::terminal_path(owner_root) {
        kagiroi_broker::native_recovery::owner::validate_reference(
            owner_root, digest, action, epoch, nonce,
        )
        .map_err(|e| e.to_string())?;
    } else if path == owner_root.join("native-process-supervision-v1/supervision-terminal.json") {
        let root = owner_root
            .ancestors()
            .nth(6)
            .ok_or("native supervision repository root missing")?;
        kagiroi_broker::native_supervision::validate(
            root, owner_root, digest, action, epoch, nonce,
        )?;
    } else {
        return Err("controller_custody_non_native_reference_refused".into());
    }
    Ok(ProcessCustodyContainmentScopeV1::SamePosixSession)
}
pub(crate) fn run() -> anyhow::Result<()> {
    crate::worker::boundary_gate("boundary-policy")
}
#[path = "../../../xtask/src/cmd/boundary_policy/source_io.rs"]
mod source_io;
use crate::env::declared_boundary_root;
pub(crate) use source_io::run_timing;
use source_io::{fs, glob};
#[path = "../../../xtask/src/cmd/boundary_policy/source_checks.rs"]
mod source_checks;
pub(crate) use source_checks::{
    check_boundary_wiring_development, check_kernel_source_inventory_development,
};
