//! Keep the existing QEMU diagnostic split: host POSIX session observation
//! and the separately verified same-run guest workload binding. Neither is
//! host descendant containment, acceptance or release authority.
use super::{launch::Launch, prebound::Frozen, terminal::Successful};
use crate::{evidence, fsio, protected_data as data};
use std::io;

fn invalid() -> io::Error {
    data::invalid("native_guest_diagnostic_changed_or_invalid")
}

/// Only an original successful guest closure may supply the nested verdict.
/// No caller boolean or unvalidated JSON can manufacture that prerequisite.
pub fn render(
    frozen: &Frozen,
    launch: &Launch,
    successful: &Successful,
    deadline: u64,
) -> io::Result<Vec<u8>> {
    successful.check(frozen, launch, deadline)?;
    let pre = frozen.blob().json()?;
    let action = pre["action_id"].as_str().ok_or_else(invalid)?;
    let nonce = pre["owner_nonce"].as_str().ok_or_else(invalid)?;
    let epoch = pre["lease_epoch"].as_u64().ok_or_else(invalid)?;
    let bytes = evidence::native_diagnostic(&evidence::NativeDiagnostic {
        // The six admitted fixed QEMU profiles require macOS arm64/HVF and
        // the native Containerization entries require macOS Virtualization.
        // This matches the existing Bash diagnostic arms, independently of
        // the operating system on which a historical record is read.
        platform: "macos",
        replacement_contract: "MacVzExecutionDomainV1",
        execution_class: frozen.workload().execution_class(),
        action_id: action,
        epoch,
        nonce,
        custody_terminal_path: &successful.blob().path.to_string_lossy(),
        custody_terminal_digest: &successful.blob().digest,
    });
    let mut value = data::unique_json(&bytes)?;
    value["guest_workload_containment"] = successful.runtime().value().clone();
    successful.check(frozen, launch, deadline)?;
    Ok(data::encode(&value))
}

/// Original published bytes and inode, retained across every later check.
/// Reading this diagnostic never grants launch, signal or retirement rights.
pub struct Observed {
    held: data::HeldBlob,
}
impl Observed {
    pub fn open(
        frozen: &Frozen,
        launch: &Launch,
        successful: &Successful,
        deadline: u64,
    ) -> io::Result<Self> {
        let path = frozen
            .owner()
            .join("native-same-posix-session-diagnostic.json");
        let blob = data::Blob::read(&path, fsio::MAX_RECEIPT_BYTES, Some(0o600))?;
        let observed = Self { held: blob.hold()? };
        observed.check(frozen, launch, successful, deadline)?;
        Ok(observed)
    }
    pub fn check(
        &self,
        frozen: &Frozen,
        launch: &Launch,
        successful: &Successful,
        deadline: u64,
    ) -> io::Result<()> {
        if !self.held.unchanged()
            || self.held.blob.path.as_os_str()
                != frozen
                    .owner()
                    .join("native-same-posix-session-diagnostic.json")
                    .as_os_str()
            || self.held.blob.bytes != render(frozen, launch, successful, deadline)?
        {
            return Err(invalid());
        }
        launch
            .resources()
            .verify_published_diagnostic(frozen, &self.held.blob.bytes)?;
        successful.check(frozen, launch, deadline)?;
        if !self.held.metadata_unchanged() || !launch.unchanged(frozen) {
            return Err(invalid());
        }
        Ok(())
    }
    pub fn blob(&self) -> &data::Blob {
        &self.held.blob
    }
}
