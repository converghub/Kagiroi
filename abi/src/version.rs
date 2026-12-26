pub const EXO_ABI_MAJOR: u16 = 0x0001;
pub const EXO_ABI_MINOR: u16 = 0x0047;
pub const EXO_ABI_FEATURE_AARCH64_EL0_SHA1: u64 = 1 << 40;
pub const EXO_ABI_FEATURE_AARCH64_EL0_LSE: u64 = 1 << 41;
/// CNTPCT_EL0 and its nonzero architectural frequency are readable on every admitted CPU.
pub const EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER: u64 = 1 << 44;
/// CLOCK_MONOTONIC uses CNTVCT_EL0 at EL0 and in Linux syscall results.
/// Realtime keeps its physical epoch. Both counters and CNTFRQ are accessible.
pub const EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK: u64 = 1 << 45;
/// On return to AArch64 EL0, TPIDRRO_EL0 holds the task ID (low word) and
/// its personality's public task tag (high word). Neither value conveys rights.
pub const EXO_ABI_FEATURE_AARCH64_EL0_TASK_IDENTITY: u64 = 1 << 46;
pub const AARCH64_EL0_CPU_FEATURES: [(u16, u64); 7] = [
    (
        EXO_ABI_AARCH64_EL0_SHA256_MIN_MINOR,
        EXO_ABI_FEATURE_AARCH64_EL0_SHA256,
    ),
    (
        EXO_ABI_AARCH64_EL0_CRC32_MIN_MINOR,
        EXO_ABI_FEATURE_AARCH64_EL0_CRC32,
    ),
    (0x003E, EXO_ABI_FEATURE_AARCH64_EL0_SHA1),
    (0x003E, EXO_ABI_FEATURE_AARCH64_EL0_LSE),
    (0x0040, EXO_ABI_FEATURE_AARCH64_EL0_PHYSICAL_COUNTER),
    (0x0042, EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK),
    (0x0043, EXO_ABI_FEATURE_AARCH64_EL0_TASK_IDENTITY),
];
pub const EXO_ABI_FEATURE_AARCH64_EL0_CRC32: u64 = 1 << 39;
pub const EXO_ABI_AARCH64_EL0_CRC32_MIN_MINOR: u16 = 0x003D;
/// Optional boot-scoped instruction guarantee. Never implied by architecture alone.
pub const EXO_ABI_FEATURE_AARCH64_EL0_SHA256: u64 = 1 << 37;
pub const EXO_ABI_AARCH64_EL0_SHA256_MIN_MINOR: u16 = 0x003B;
// Minor 0x003A: AArch64 clone/clone3 enter the Kernel clone origin as
// ThreadClone lifecycle offers; a ThreadClone endpoint Permit (628) returns
// the exact admitted receipt. No feature bit; no acceptance claim.
pub const EXO_ABI_MAGIC: u32 = 0x4B41_4249; // "KABI"
pub const EXO_ABI_FEATURE_BOOTINFO_TLV: u64 = 1 << 0;
pub const EXO_ABI_FEATURE_EXO_ABI_QUERY: u64 = 1 << 1;
pub const EXO_ABI_FEATURE_WAITSET_V1: u64 = 1 << 2;
pub const EXO_ABI_FEATURE_SCHED_RESERVATION_V1: u64 = 1 << 3;
pub const EXO_ABI_FEATURE_PGFAULT_UPCALL_V1: u64 = 1 << 4;
pub const EXO_ABI_FEATURE_RECLAIM_NOTIFY_V1: u64 = 1 << 5;
pub const EXO_ABI_FEATURE_LEASE_V1: u64 = 1 << 6;
pub const EXO_ABI_FEATURE_COMMIT_V1: u64 = 1 << 7;
pub const EXO_ABI_FEATURE_CACHE_MAINT_V1: u64 = 1 << 8;
pub const EXO_ABI_FEATURE_LINUX_FORWARD_V1: u64 = 1 << 9;
pub const EXO_ABI_FEATURE_LOG_SINK_CAPABILITY_V1: u64 = 1 << 10;
/// Reserved by ABI minor 0x000E. M0 intentionally advertises this on no arch.
pub const EXO_ABI_FEATURE_PINNED_MAPPING_LEASE_V1: u64 = 1 << 11;
pub const EXO_ABI_FEATURE_SCHED_PREEMPT_EVENT_V1: u64 = 1 << 12;
/// Epoch-bound reserved/bootstrap initial-image result delivery. AArch64 is
/// the only architecture that implements the corresponding syscall family.
pub const EXO_ABI_FEATURE_INITIAL_IMAGE_DELIVERY_V1: u64 = 1 << 13;
/// The BootInfo parser understands digest-bound exact DMA pool grants.
/// Advertising the schema does not imply that a particular BootInfo carries
/// DMA authority; authority presence is represented only by the record.
pub const EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1: u64 = 1 << 14;
/// ABI minor `0x0012` activates the exact protected-endpoint surface on both
/// production architectures. Unknown architecture IDs remain fail-closed.
pub const EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1: u64 = 1 << 15;
/// ABI minor `0x0013` activates the AArch64-only policy-free UART RX lease.
pub const EXO_ABI_FEATURE_OPAQUE_UART_RX_LEASE_V1: u64 = 1 << 16;
/// ABI minor `0x0013` activates the AArch64-only absent-only private file
/// mechanism used by libOS-owned protocols after an opaque transport receive.
pub const EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1: u64 = 1 << 17;

/// ABI minor 0x0018: V2-only base BootInfo and explicit initial-export intent.
/// The export producer is separately gated by bit 22.
pub const EXO_ABI_FEATURE_INITIAL_IMAGE_CREATION_INPUTS_V2: u64 = 1 << 18;
/// ABI minor 0x0015: AArch64 allocator-owned, unmapped resident RAM batches.
pub const EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1: u64 = 1 << 19;
/// ABI minor 0x0016: explicit non-transferable RAM publication on AArch64.
pub const EXO_ABI_FEATURE_SHARED_UNMAPPED_RAM_V1: u64 = 1 << 20;
/// ABI minor 0x0017: AArch64 shared data RAM without M or T rights.
pub const EXO_ABI_FEATURE_SHARED_DATA_RAM_V1: u64 = 1 << 21;
/// AArch64 initial-image export mechanism. A sealed grant selects the adapter
/// for one image; availability alone does not imply that image has an export.
pub const EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1: u64 = 1 << 22;

/// ABI minor 0x0019: non-consuming, nonblocking completion observation.
pub const EXO_ABI_FEATURE_WAIT_OBSERVE_V1: u64 = 1 << 23;

/// ABI minor 0x001A: typed IOMMU root/endpoint/domain/binding control.
pub const EXO_ABI_FEATURE_IOMMU_CONTROL_V2: u64 = 1 << 24;
/// Minor0x001B: typed binding-bound owned-page MAP/UNMAP control. No DMA enforcement claim.
pub const EXO_ABI_FEATURE_IOMMU_PAGE_MAPPING_V2: u64 = 1 << 25;
/// Minor0x001C: typed target-bound CPU MMIO projection and self query.
/// Device/NX mappings do not imply IRQ/DMA activation or hardware enforcement.
pub const EXO_ABI_FEATURE_ENDPOINT_MMIO_V1: u64 = 1 << 26;
/// Explicit bounded PCI DWORD read under an existing IOMMU root/endpoint.
pub const EXO_ABI_FEATURE_IOMMU_PCI_CONFIG_V2: u64 = 1 << 27;
/// Minor 0x001E: binding-owned contiguous RAM run mapping; no DMA activation.
pub const EXO_ABI_FEATURE_IOMMU_MAP_RUN_V2: u64 = 1 << 28;
/// Minor 0x0021: explicit bounded-fault V2 probe, ordinary DMA stays Disabled.
pub const EXO_ABI_FEATURE_IOMMU_PROBE_V2: u64 = 1 << 29;
/// Minor 0x0021: read-only retained fault batch audit. No fault drain or DMA authority.
pub const EXO_ABI_FEATURE_IOMMU_FAULT_AUDIT_V2: u64 = 1 << 30;
/// Minor 0x0023: canonical explicit-binding DMA request; not activation authority.
pub const EXO_ABI_FEATURE_BOUND_DMA_REGISTRATION_V2: u64 = 1 << 31;
/// Exact ENV_ROOT-bound IOMMU binding holder delegation/revoke (syscall 642).
/// Advertised on AArch64 only, where the Kernel handler exists and the
/// standard PCI input activation consumes it. x86_64 keeps `ENOSYS` and stays
/// unadvertised; availability grants no device, binding or DMA authority.
pub const EXO_ABI_FEATURE_IOMMU_BINDING_DELEGATION_V2: u64 = 1 << 32;
/// Minor 0x0034: authenticated EventTx projection mechanism availability.
/// This does not advertise any service's target consumption or live closure.
pub const EXO_ABI_FEATURE_EVENTTX_PROJECTION_V1: u64 = 1 << 33;
/// Minor 0x0034: exact scoped EventTx observation mechanism availability.
/// Callers still require actual R holders; counters are not lifecycle proof.
pub const EXO_ABI_FEATURE_EVENTTX_OBSERVE_V1: u64 = 1 << 34;
/// Minor 0x0035: latest non-consuming actual wait-guard diagnostic input.
/// Minor 0x0037 carries wire2 postguard terminals. Availability grants no
/// CPU-service, guest-instruction or acceptance claim.
pub const EXO_ABI_FEATURE_DISPATCH_WAIT_OBSERVATION_V1: u64 = 1 << 35;
/// Actual one-shot initial queue mechanism; never CPU-service/budget evidence.
pub const EXO_ABI_FEATURE_INITIAL_IMAGE_ACTIVATION_V1: u64 = 1 << 36;
/// Exact native exit subscriptions, completed by a normal WaitSet wait.
pub const EXO_ABI_FEATURE_EXIT_SUBSCRIPTIONS_V1: u64 = 1 << 37;

pub const EXO_ABI_FEATURE_WORD_COUNT_V1: usize = 1;
pub const EXO_ABI_FEATURES_COMMON_V1: u64 = EXO_ABI_FEATURE_BOOTINFO_TLV
    | EXO_ABI_FEATURE_EXO_ABI_QUERY
    | EXO_ABI_FEATURE_WAITSET_V1
    | EXO_ABI_FEATURE_SCHED_RESERVATION_V1
    | EXO_ABI_FEATURE_PGFAULT_UPCALL_V1
    | EXO_ABI_FEATURE_RECLAIM_NOTIFY_V1
    | EXO_ABI_FEATURE_LOG_SINK_CAPABILITY_V1
    | EXO_ABI_FEATURE_DMA_POOL_GRANTS_V1
    | EXO_ABI_FEATURE_BOUND_DMA_REGISTRATION_V2
    | EXO_ABI_FEATURE_EXIT_SUBSCRIPTIONS_V1;
pub const EXO_ABI_FEATURES_X86_64_V1: u64 = EXO_ABI_FEATURES_COMMON_V1
    | EXO_ABI_FEATURE_WAIT_OBSERVE_V1
    | EXO_ABI_FEATURE_LEASE_V1
    | EXO_ABI_FEATURE_COMMIT_V1
    | EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1;
pub const EXO_ABI_FEATURES_AARCH64_V1: u64 = EXO_ABI_FEATURES_COMMON_V1
    | EXO_ABI_FEATURE_IOMMU_CONTROL_V2
    | EXO_ABI_FEATURE_IOMMU_PAGE_MAPPING_V2
    | EXO_ABI_FEATURE_ENDPOINT_MMIO_V1
    | EXO_ABI_FEATURE_IOMMU_PCI_CONFIG_V2
    | EXO_ABI_FEATURE_IOMMU_MAP_RUN_V2
    | EXO_ABI_FEATURE_IOMMU_PROBE_V2
    | EXO_ABI_FEATURE_IOMMU_FAULT_AUDIT_V2
    | EXO_ABI_FEATURE_IOMMU_BINDING_DELEGATION_V2
    | EXO_ABI_FEATURE_WAIT_OBSERVE_V1
    | EXO_ABI_FEATURE_CACHE_MAINT_V1
    | EXO_ABI_FEATURE_LINUX_FORWARD_V1
    | EXO_ABI_FEATURE_SCHED_PREEMPT_EVENT_V1
    | EXO_ABI_FEATURE_INITIAL_IMAGE_DELIVERY_V1
    | EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1
    | EXO_ABI_FEATURE_OPAQUE_UART_RX_LEASE_V1
    | EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1
    | EXO_ABI_FEATURE_INITIAL_IMAGE_CREATION_INPUTS_V2
    | EXO_ABI_FEATURE_ALLOC_UNMAPPED_RAM_V1
    | EXO_ABI_FEATURE_SHARED_UNMAPPED_RAM_V1
    | EXO_ABI_FEATURE_SHARED_DATA_RAM_V1
    | EXO_ABI_FEATURE_INITIAL_IMAGE_EXPORT_V1
    | EXO_ABI_FEATURE_EVENTTX_PROJECTION_V1
    | EXO_ABI_FEATURE_EVENTTX_OBSERVE_V1
    | EXO_ABI_FEATURE_DISPATCH_WAIT_OBSERVATION_V1
    | EXO_ABI_FEATURE_INITIAL_IMAGE_ACTIVATION_V1;

const fn pinned_mapping_lease_advertised(bits: u64) -> usize {
    (bits & EXO_ABI_FEATURE_PINNED_MAPPING_LEASE_V1 != 0) as usize
}

const fn protected_endpoint_advertised(bits: u64) -> usize {
    (bits & EXO_ABI_FEATURE_PROTECTED_ENDPOINT_V1 != 0) as usize
}

const fn opaque_uart_rx_lease_advertised(bits: u64) -> usize {
    (bits & EXO_ABI_FEATURE_OPAQUE_UART_RX_LEASE_V1 != 0) as usize
}

const fn linux_compat_ephemeral_private_file_advertised(bits: u64) -> usize {
    (bits & EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1 != 0) as usize
}

const _: [(); 0] = [(); pinned_mapping_lease_advertised(EXO_ABI_FEATURES_COMMON_V1)];
const _: [(); 0] = [(); pinned_mapping_lease_advertised(EXO_ABI_FEATURES_X86_64_V1)];
const _: [(); 0] = [(); pinned_mapping_lease_advertised(EXO_ABI_FEATURES_AARCH64_V1)];
const _: [(); 0] = [(); protected_endpoint_advertised(EXO_ABI_FEATURES_COMMON_V1)];
const _: [(); 1] = [(); protected_endpoint_advertised(EXO_ABI_FEATURES_X86_64_V1)];
const _: [(); 1] = [(); protected_endpoint_advertised(EXO_ABI_FEATURES_AARCH64_V1)];
const _: [(); 0] = [(); opaque_uart_rx_lease_advertised(EXO_ABI_FEATURES_COMMON_V1)];
const _: [(); 0] = [(); opaque_uart_rx_lease_advertised(EXO_ABI_FEATURES_X86_64_V1)];
const _: [(); 1] = [(); opaque_uart_rx_lease_advertised(EXO_ABI_FEATURES_AARCH64_V1)];
const _: [(); 0] = [(); linux_compat_ephemeral_private_file_advertised(EXO_ABI_FEATURES_COMMON_V1)];
const _: [(); 0] = [(); linux_compat_ephemeral_private_file_advertised(EXO_ABI_FEATURES_X86_64_V1)];
const _: [(); 1] =
    [(); linux_compat_ephemeral_private_file_advertised(EXO_ABI_FEATURES_AARCH64_V1)];

pub use crate::arch_ids::{EXO_ABI_ARCH_AARCH64, EXO_ABI_ARCH_WASM32, EXO_ABI_ARCH_X86_64};
pub const EXO_ABI_ENDIAN_LE: u8 = 1;
pub const EXO_ABI_ENDIAN_BE: u8 = 2;
pub const EXO_ABI_PTR_WIDTH_32: u8 = 32;
pub const EXO_ABI_PTR_WIDTH_64: u8 = 64;
pub const EXO_ABI_CALLCONV_SYSV64: u8 = 1;
pub const EXO_ABI_CALLCONV_AAPCS64: u8 = 2;
pub const EXO_ABI_CALLCONV_WASM32: u8 = 3;
// CPUID leaf "KGOR" (0x4B474F52)
pub const CPUID_LEAF_KGOR: u32 = 0x4B47_4F52;

#[inline]
pub const fn exo_abi_feature_word_for_arch(arch_id: u8) -> u64 {
    match arch_id {
        EXO_ABI_ARCH_WASM32 => EXO_ABI_FEATURE_BOOTINFO_TLV,
        EXO_ABI_ARCH_X86_64 => EXO_ABI_FEATURES_X86_64_V1,
        EXO_ABI_ARCH_AARCH64 => EXO_ABI_FEATURES_AARCH64_V1,
        _ => EXO_ABI_FEATURES_COMMON_V1,
    }
}

/// Architecture constants describe the full image. Native images must not
/// advertise endpoints which were omitted from their syscall table.
pub const fn configured_feature_word(arch_id: u8, linux_personality: bool) -> u64 {
    let word = exo_abi_feature_word_for_arch(arch_id);
    if linux_personality {
        word
    } else {
        word & !(EXO_ABI_FEATURE_LINUX_FORWARD_V1
            | EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1)
    }
}

#[inline]
pub const fn exo_abi_feature_words_for_arch(arch_id: u8) -> [u64; EXO_ABI_FEATURE_WORD_COUNT_V1] {
    [exo_abi_feature_word_for_arch(arch_id)]
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_images_advertise_only_implemented_endpoints() {
        use super::*;
        let linux = EXO_ABI_FEATURE_LINUX_FORWARD_V1
            | EXO_ABI_FEATURE_LINUX_COMPAT_EPHEMERAL_PRIVATE_FILE_V1;
        for arch in [
            EXO_ABI_ARCH_AARCH64,
            EXO_ABI_ARCH_X86_64,
            EXO_ABI_ARCH_WASM32,
        ] {
            let full = configured_feature_word(arch, true);
            let native = configured_feature_word(arch, false);
            assert_eq!(full, exo_abi_feature_word_for_arch(arch));
            assert_eq!(native, full & !linux);
            assert_eq!(
                full & linux,
                if arch == EXO_ABI_ARCH_AARCH64 {
                    linux
                } else {
                    0
                }
            );
        }
    }
}
