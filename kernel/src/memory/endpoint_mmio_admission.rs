// Included beside the private execution-access core by the production adapter
// and its native bridge. Diagnostic records never participate in this decision.
pub(crate) const fn endpoint_unproject_capture_status(
    access: Option<PrepareExecutionUserAccessExclusiveErrorV1>,
) -> isize {
    match access {
        Some(PrepareExecutionUserAccessExclusiveErrorV1::ReadersActive) => {
            abi::endpoint_mmio::UNPROJECT_DEFERRED_READERS_ACTIVE
        }
        _ => -abi::errno::EBUSY,
    }
}
