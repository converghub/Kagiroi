/// Architecture-owned EL0 stage-1 translation identity.
///
/// This module is intentionally free of register access and allocator state so
/// descriptor-policy tests can consume the exact same identity on a host. A
/// second handwritten TCR value is not an authority boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct Aarch64UserMmuConfigContractV1 {
    pub(crate) tcr_el1: u64,
    pub(crate) physical_address_bits: u8,
    pub(crate) virtual_address_bits: u8,
    pub(crate) granule_shift: u8,
    pub(crate) shareability: u8,
    pub(crate) outer_cacheability: u8,
    pub(crate) inner_cacheability: u8,
    pub(crate) top_byte_ignore: bool,
}

/// Complete TCR_EL1 identity programmed by `mmu` and consumed by descriptor
/// canonicalization and MappingLease validation.
///
/// Encoded-zero fields (including TG0, EPD0, HPD0, TBID0, E0PD0, TCMA0 and DS)
/// are deliberately part of the full-value equality contract.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) const AARCH64_USER_MMU_CONFIG_V1: Aarch64UserMmuConfigContractV1 =
    Aarch64UserMmuConfigContractV1 {
        tcr_el1: 16
            | (16 << 16)
            | (0b10 << 30) // TG1 = 4 KiB
            | (0b010 << 32) // IPS = 40-bit PA
            | (0b11 << 12) // SH0 = Inner Shareable
            | (0b11 << 28) // SH1 = Inner Shareable
            | (0b01 << 8) // IRGN0 = WB RA WA
            | (0b01 << 10) // ORGN0 = WB RA WA
            | (0b01 << 24) // IRGN1 = WB RA WA
            | (0b01 << 26) // ORGN1 = WB RA WA
            | (1 << 37), // TBI0
        physical_address_bits: 40,
        virtual_address_bits: 48,
        granule_shift: 12,
        shareability: 0b11,
        outer_cacheability: 0b01,
        inner_cacheability: 0b01,
        top_byte_ignore: true,
    };

#[cfg(any(target_arch = "aarch64", test))]
pub(crate) const CONFIGURED_TCR_EL1_V1: u64 = AARCH64_USER_MMU_CONFIG_V1.tcr_el1;
/// The configured MAIR contract assigns Normal WB/NC to indices 0/2.
/// Device and unknown indices must not reach ordinary Kernel usercopy.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn usercopy_ram_attribute_v1(descriptor: u64) -> bool {
    matches!((descriptor >> 2) & 7, 0 | 2)
}

#[cfg(test)]
mod usercopy_memory_attribute_tests {
    #[test]
    fn device_and_unknown_attributes_reject_before_any_copy_access() {
        for attribute in 0..8u64 {
            for permissions in [0, 1 << 6, 3 << 6, (1 << 54) | (1 << 6)] {
                let descriptor = (attribute << 2) | permissions | 3;
                assert_eq!(
                    super::usercopy_ram_attribute_v1(descriptor),
                    matches!(attribute, 0 | 2)
                );
            }
        }
    }
}
