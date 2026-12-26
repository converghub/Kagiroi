//! Kernel DRAM descriptor geometry. Linker bytes and actual descriptors are
//! observations; neither a range nor this helper grants Frame/DMA authority.
pub(crate) const DRAM_START: u64 = 0x4000_0000;
pub(crate) const DRAM_MID: u64 = 0x8000_0000;
pub(crate) const DRAM_END: u64 = 0xc000_0000;
pub(crate) const BLOCK_BYTES: u64 = 0x20_0000;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
const AP_EL1_READ_ONLY: u64 = 2 << 6;
const NORMAL_WB_INNER_AF_BLOCK: u64 = (3 << 8) | (1 << 10) | 1;

/// A block of code or constants that nothing writes to any more.
#[allow(
    dead_code,
    reason = "only a Kernel that takes newer code while it runs settles one"
)]
pub(crate) fn settled_descriptor(physical: u64, executable: bool) -> Option<u64> {
    let inside = physical >= DRAM_START && physical < DRAM_MID && physical % BLOCK_BYTES == 0;
    let never = if executable { UXN } else { UXN | PXN };
    inside.then_some(physical | NORMAL_WB_INNER_AF_BLOCK | AP_EL1_READ_ONLY | never)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct KernelExecExtent {
    first_block: u64,
    end_block: u64,
}
impl KernelExecExtent {
    pub(crate) fn checked(start: u64, end: u64) -> Option<Self> {
        if start < DRAM_START || start >= end || end > DRAM_MID || start % 4 != 0 || end % 4 != 0 {
            return None;
        }
        let first_block = start & !(BLOCK_BYTES - 1);
        let end_block = end.checked_add(BLOCK_BYTES - 1)? & !(BLOCK_BYTES - 1);
        Some(Self {
            first_block,
            end_block,
        })
    }
    pub(crate) fn low_descriptor(self, index: usize) -> Option<u64> {
        if index >= 512 {
            return None;
        }
        let physical = DRAM_START.checked_add((index as u64).checked_mul(BLOCK_BYTES)?)?;
        let executable = physical >= self.first_block && physical < self.end_block;
        // Kernel code runs at EL1 only. AP stays supervisor RW; cache/share
        // stay Normal WB / Inner. Every other block has both execution-never bits.
        Some(physical | NORMAL_WB_INNER_AF_BLOCK | UXN | if executable { 0 } else { PXN })
    }
    #[allow(
        dead_code,
        reason = "actual owned Frame Kernel-alias readback adapter is next"
    )]
    pub(crate) fn accepts_frame_span(self, start: u64, len: u64, ram_end: u64) -> bool {
        if start % 4096 != 0 || len == 0 || len % 4096 != 0 {
            return false;
        }
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        start >= DRAM_START
            && (ram_end <= DRAM_END
                || (ram_end <= super::virt_ram::MAX_END && ram_end % super::virt_ram::GIB == 0))
            && end <= ram_end
            && (end <= self.first_block || start >= self.end_block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whole_vector_section_and_partial_last_exec_block_remain_executable() {
        // A handler crosses a block boundary beyond the first 2KiB of vectors.
        let vectors = 0x401f_f800;
        let layout = KernelExecExtent::checked(0x4008_0000, vectors + 0x1800).unwrap();
        for index in [0, 1] {
            let descriptor = layout.low_descriptor(index).unwrap();
            assert_eq!(descriptor & PXN, 0);
            assert_ne!(descriptor & UXN, 0);
            assert_eq!(
                descriptor & ((7 << 2) | (3 << 8) | (3 << 6) | (1 << 10) | 3),
                NORMAL_WB_INNER_AF_BLOCK
            );
        }
        assert_eq!(layout.low_descriptor(2).unwrap() & (PXN | UXN), PXN | UXN);
        assert!(!layout.accepts_frame_span(0x4020_2000, 4096, DRAM_END));
        assert!(layout.accepts_frame_span(0x4040_0000, 4096, DRAM_END));
    }
    #[test]
    fn invalid_extent_and_frame_ranges_fail_closed() {
        for (start, end) in [
            (0, 4),
            (DRAM_START, DRAM_START),
            (DRAM_START + 1, DRAM_START + 8),
            (DRAM_START, DRAM_MID + 4),
            (u64::MAX - 3, u64::MAX),
        ] {
            assert!(KernelExecExtent::checked(start, end).is_none());
        }
        let layout = KernelExecExtent::checked(0x4008_0000, 0x4020_0000).unwrap();
        assert!(layout.low_descriptor(512).is_none());
        for (start, len) in [
            (DRAM_START, 4096),
            (DRAM_END, 4096),
            (0x4020_0001, 4096),
            (0x4020_0000, 0),
            (u64::MAX - 4095, 4096),
        ] {
            assert!(!layout.accepts_frame_span(start, len, DRAM_END));
        }
        assert!(layout.accepts_frame_span(DRAM_MID, 4096, DRAM_END));
        assert!(layout.accepts_frame_span(DRAM_END - 4096, 4096, DRAM_END));
        for gib in 3..=8 {
            let ram_end = DRAM_START + gib * super::super::virt_ram::GIB;
            assert!(layout.accepts_frame_span(DRAM_END, 4096, ram_end));
            assert!(layout.accepts_frame_span(ram_end - 4096, 4096, ram_end));
            assert!(!layout.accepts_frame_span(ram_end, 4096, ram_end));
            assert!(!layout.accepts_frame_span(DRAM_END, 4096, ram_end + 4096));
        }
        assert!(!layout.accepts_frame_span(
            DRAM_END,
            4096,
            super::super::virt_ram::MAX_END + (1 << 30)
        ));
    }
}
