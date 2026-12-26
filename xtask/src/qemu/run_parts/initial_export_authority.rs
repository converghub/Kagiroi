//! Native loaded-owner adapter for the shared exact ELF projection.
use anyhow::{Result, bail};
pub(super) use kagiroi_artifact_stream_host::initial_export_authority::{
    InitialExportAuthorityElfV1, resolve_optional,
};
impl super::InitialExportAuthorityLoadedV1 {
    pub(crate) fn kernel_sha256(&self) -> [u8; 32] {
        self.authority.kernel_sha256()
    }

    pub(super) fn matches_process(&self, pid: u32, start_identity: &str) -> bool {
        self.qemu_process_id == pid && self.qemu_process_start_identity == start_identity
    }

    /// Only a comparison against sealed load custody; it does not mint a load witness.
    pub(crate) fn validate_retained_ram_identity(
        &self,
        actual: (u64, u64, u64, u32, u32, u64),
    ) -> Result<()> {
        let expected = &self.ram_identity;
        if actual
            != (
                expected.device,
                expected.inode,
                expected.len,
                expected.uid,
                expected.mode,
                expected.link_count,
            )
        {
            bail!("INITIAL_EXPORT_AUTHORITY_LOADED_RAM_IDENTITY_MISMATCH");
        }
        Ok(())
    }

    pub(crate) fn initial_export_anchor_physical_address(&self) -> u64 {
        self.authority.anchor_physical_address()
    }

    pub(crate) fn validate_initial_export_page_owners(
        &self,
        page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> Result<()> {
        self.authority.validate_initial_export_page_owners(page)
    }
}

impl kagiroi_artifact_stream_host::LoadedInitialExport for super::InitialExportAuthorityLoadedV1 {
    fn kernel_sha256(&self) -> [u8; 32] {
        self.kernel_sha256()
    }
    fn validate_retained_ram_identity(&self, actual: (u64, u64, u64, u32, u32, u64)) -> Result<()> {
        self.validate_retained_ram_identity(actual)
    }
    fn initial_export_anchor_physical_address(&self) -> u64 {
        self.initial_export_anchor_physical_address()
    }
    fn image_replacement_observer_elf(&self) -> Option<&InitialExportAuthorityElfV1> {
        Some(&self.authority)
    }
    fn validate_initial_export_page_owners(
        &self,
        page: &abi::initial_image_export::InitialImageExportAuthorityPageV1,
    ) -> Result<()> {
        self.validate_initial_export_page_owners(page)
    }
}

#[cfg(test)]
#[path = "../../../../crates/kagiroi_artifact_stream_host/src/initial_export_authority_fixture.rs"]
pub(super) mod tests;
