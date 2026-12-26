pub use abi::capability::ResId;

/// Convert one observed numeric identity into an exact `ResId` without the
/// masking behavior of the legacy infallible constructor.
#[allow(
    dead_code,
    reason = "the host lifecycle-core target omits architecture inventory adapters"
)]
pub(crate) fn checked_res_id_v2(ty: u8, payload: u64) -> Option<ResId> {
    let payload = u32::try_from(payload).ok()?;
    let res = ResId::try_make(ty, payload)?;
    (res.ty() == ty && u64::from(res.payload()) == u64::from(payload)).then_some(res)
}

/// Resource identities whose authority is minted only by a typed Kernel
/// mechanism, never by the generic `exo_claim` path.
///
/// Keeping this protection rule architecture-neutral prevents one syscall
/// adapter from accidentally reopening an allocator-owned namespace.  The
/// owning mechanisms still decide allocation policy; this function only
/// protects their minting boundary.
#[allow(
    dead_code,
    reason = "host lifecycle-core tests omit the architecture exo_claim adapters that consume this shared policy"
)]
pub(crate) const fn generic_claim_is_unconditionally_denied(res: ResId) -> bool {
    res.payload() == 0
        || res.0 == 0xEFFF_FFFF
        || abi::capability::resource_type_is_kernel_minted_v1(res.ty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_minted_resource_origin_registry_is_complete_and_generic_mint_denied() {
        let expected = [
            abi::capability::DMA_REGION_RESOURCE_TYPE_V1,
            abi::sched::PREEMPT_EVENT_CONSUMER_RESOURCE_TYPE,
            abi::capability::PROTECTED_ENDPOINT_RESOURCE_TYPE_V1,
            abi::proc::SPAWN_ENDPOINT_RESOURCE_TYPE,
            abi::proc::ENV_ABORT_RESOURCE_TYPE,
            abi::capability::SCHED_RESERVATION_RESOURCE_TYPE_V1,
            abi::capability::LOG_SINK_RESOURCE_TYPE_V1,
            abi::capability::EVENT_TX_RESOURCE_TYPE_V1,
            abi::proc::ENV_ROOT_RESOURCE_TYPE,
            0x0f,
        ];
        assert_eq!(
            abi::capability::KERNEL_MINTED_RESOURCE_TYPES_V1,
            expected.as_slice()
        );
        assert_eq!(
            abi::capability::SCHED_RESERVATION_RESOURCE_TYPE_V1,
            crate::sched::reservation::RESERVATION_RESOURCE_TYPE
        );
        assert_eq!(
            abi::capability::LOG_SINK_RESOURCE_TYPE_V1,
            abi::log::LOG_SINK_RESOURCE_TYPE
        );
        for resource_type in expected {
            assert!(generic_claim_is_unconditionally_denied(ResId::make(
                resource_type,
                1
            )));
        }
    }
}

#[macro_export]
macro_rules! phys_page {
    ($pfn:expr) => {
        $crate::cap::resid::ResId::make(0x0, $pfn)
    };
}

#[macro_export]
macro_rules! io_port {
    ($port:expr, $len:expr) => {
        $crate::cap::resid::ResId::make(0x2, (($len - 1) << 16) | ($port & 0xFFFF))
    };
}

#[macro_export]
macro_rules! irq_line {
    ($irq:expr) => {
        $crate::cap::resid::ResId::make(0x1, ($irq as u32) & 0xFF)
    };
}
