#[cfg(target_arch = "aarch64")]
pub mod aarch64;
#[cfg(target_arch = "x86_64")]
pub mod x86_64;

use crate::cap::resid::ResId;

/// Exact type-0 resource range enclosing one non-empty physical byte range.
///
/// This is mechanism only: callers retain policy over which byte range may be
/// exposed. The constructor prevents the 28-bit `ResId` payload from silently
/// aliasing a different physical frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CheckedPhysicalPfnRangeV2 {
    base_pfn: u32,
    page_count: u32,
}

impl CheckedPhysicalPfnRangeV2 {
    pub(crate) const fn base_pfn(self) -> u32 {
        self.base_pfn
    }

    pub(crate) const fn page_count(self) -> u32 {
        self.page_count
    }

    pub(crate) fn pfn_at(self, offset: u32) -> Option<u64> {
        if offset >= self.page_count {
            return None;
        }
        self.base_pfn
            .checked_add(offset)
            .map(u64::from)
            .filter(|pfn| *pfn < abi::iommu::DMA_PFN_EXCLUSIVE_END_V1)
    }
}

/// Construct one exact physical-page resource without payload truncation.
pub(crate) fn checked_pfn_res_v2(pfn: u64) -> Option<ResId> {
    if pfn >= abi::iommu::DMA_PFN_EXCLUSIVE_END_V1 {
        return None;
    }
    crate::cap::resid::checked_res_id_v2(0, pfn)
}

/// Return the exact PFN enclosure of `[phys_start, phys_start + len)`.
///
/// Unaligned starts are intentionally supported here because resource-table
/// registration owns complete physical pages. Protocols that cannot encode a
/// leading byte offset must additionally reject an unaligned `phys_start`.
pub(crate) fn checked_physical_pfn_range_v2(
    phys_start: u64,
    len: usize,
) -> Option<CheckedPhysicalPfnRangeV2> {
    let len = u64::try_from(len).ok()?;
    if len == 0 {
        return None;
    }
    let byte_end = phys_start.checked_add(len)?;
    let last_byte = byte_end.checked_sub(1)?;
    let base_pfn = phys_start / abi::iommu::PAGE_SIZE;
    let exclusive_end_pfn = (last_byte / abi::iommu::PAGE_SIZE).checked_add(1)?;
    if exclusive_end_pfn > abi::iommu::DMA_PFN_EXCLUSIVE_END_V1 {
        return None;
    }
    let page_count = exclusive_end_pfn.checked_sub(base_pfn)?;
    let base_pfn = u32::try_from(base_pfn).ok()?;
    let page_count = u32::try_from(page_count).ok()?;
    if page_count == 0 {
        return None;
    }
    checked_pfn_res_v2(u64::from(base_pfn))?;
    checked_pfn_res_v2(u64::from(base_pfn.checked_add(page_count - 1)?))?;
    Some(CheckedPhysicalPfnRangeV2 {
        base_pfn,
        page_count,
    })
}

#[cfg(target_arch = "aarch64")]
pub use aarch64::*;
#[cfg(target_arch = "x86_64")]
pub use x86_64::*;

#[cfg(target_arch = "aarch64")]
pub use aarch64::{maptx, reclaim};
#[cfg(target_arch = "x86_64")]
pub use x86_64::{maptx, reclaim};

#[cfg(target_arch = "x86_64")]
pub use x86_64::{register_fb_pfns_raw, register_irq_line_raw};
