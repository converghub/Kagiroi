//! Bound lease insertion and copyout failure rollback, shared with host regression.
use super::{
    MappingLeaseKernelError, MappingLeasePageObservation, MappingLeaseRegistry,
    mapping_lease_terminal_fail_stop,
};
use abi::mapping_lease::{
    MappingLeaseBindRequestV1, MappingLeasePhysicalSpanV1, MappingLeaseRangeV1,
    MappingLeaseReceiptV1,
};

pub(super) fn bind_and_publish<F, P>(
    registry: &mut MappingLeaseRegistry,
    root: u64,
    pid: u32,
    request: MappingLeaseBindRequestV1,
    ranges: &[MappingLeaseRangeV1],
    span_capacity: usize,
    observe: F,
    mut publish: P,
) -> Result<(), MappingLeaseKernelError>
where
    F: FnMut(u64, u64) -> Option<MappingLeasePageObservation>,
    P: FnMut(&MappingLeaseReceiptV1, &[MappingLeasePhysicalSpanV1]) -> Result<(), ()>,
{
    if registry.identity_for_pid(pid).map(|identity| identity.root) != Some(root) {
        return Err(MappingLeaseKernelError::Fault);
    }
    let outcome = registry.bind(pid, request, ranges, span_capacity, observe)?;
    if publish(&outcome.receipt, &outcome.spans).is_err() {
        // A replay did not create anything: its previously published lease
        // must survive even if this particular copyout fails.
        if outcome.created && !registry.rollback_new_lease(outcome.receipt.lease_id) {
            mapping_lease_terminal_fail_stop();
        }
        return Err(MappingLeaseKernelError::Fault);
    }
    Ok(())
}
