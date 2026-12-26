//! Native owner adapter for the shared retained-RAM reader.
use anyhow::Result;
pub(crate) use kagiroi_artifact_stream_host::reader::{
    InitialExportAuthorityObservationV1, InitialExportRamReaderCustodyV1,
};
impl kagiroi_artifact_stream_host::InitialExportExecution
    for crate::qemu::run::ExactPrimarySerialStartedV1
{
    fn initial_export_observation_is_live(&self) -> bool {
        self.initial_export_observation_is_live()
    }
    fn initial_export_authority(
        &self,
    ) -> Option<&dyn kagiroi_artifact_stream_host::LoadedInitialExport> {
        self.initial_export_authority()
            .map(|v| v as &dyn kagiroi_artifact_stream_host::LoadedInitialExport)
    }
    fn process_id(&self) -> u32 {
        self.process_id
    }
    fn process_start_identity_digest(&self) -> [u8; 32] {
        self.process_start_identity_digest
    }
    fn endpoint_binding_digest(&self) -> [u8; 32] {
        self.endpoint_binding_digest
    }
    fn execution_epoch(&self) -> std::time::Instant {
        self.execution_epoch()
    }
    fn write_serial_bounded(&self, payload: &[u8], timeout: std::time::Duration) -> Result<()> {
        self.write_serial_bounded(payload, timeout)
            .map_err(anyhow::Error::msg)
    }
}
impl kagiroi_artifact_stream_host::InitialExportRuntime
    for crate::qemu::run::ExactPrimarySerialRuntimeV1
{
    type Started = crate::qemu::run::ExactPrimarySerialStartedV1;
    fn wait_started(
        &self,
        deadline: std::time::Instant,
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<Self::Started> {
        self.wait_started(deadline, stop)
            .map_err(anyhow::Error::msg)
    }
}
