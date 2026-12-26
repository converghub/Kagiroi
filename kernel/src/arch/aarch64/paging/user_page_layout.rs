//! Canonical user leaf geometry shared by publication and reclaim.
//!
//! These are shape checks, not mapping authority: callers must retain the
//! exact root/allocator generations and validate every live table descriptor.
//! Tagged addresses must first pass the active MMU canonicalization contract.

/// Avoid per-leaf work only over verified zero hardware descriptors.
/// Dense tables stay on the ordinary exact reader between probes.
#[derive(Default)]
pub(crate) struct EmptyUserLeafProbe {
    next_probe: u64,
}

impl EmptyUserLeafProbe {
    pub(crate) fn checked_prefix_end(
        &mut self,
        va: u64,
        end: u64,
        observe: impl FnOnce(usize, usize) -> Option<usize>,
        permits: impl FnOnce(u64) -> bool,
    ) -> Option<u64> {
        if va < self.next_probe || va & 4095 != 0 || end & 4095 != 0 {
            return None;
        }
        let remaining = end.checked_sub(va)?;
        if remaining < 8 * 4096 {
            return None;
        }
        let index = ((va >> 12) & 511) as usize;
        let pages = ((remaining / 4096).min((512 - index) as u64)) as usize;
        self.next_probe = va + pages.min(32) as u64 * 4096;
        let empty = observe(index, pages)?;
        if empty == 0 || empty > pages || !permits(empty as u64 * 4096) {
            return None;
        }
        let next = va + empty as u64 * 4096;
        self.next_probe = next;
        Some(next)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UserPageRegionV1 {
    Low,
    High12,
    High13,
    Private(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UserL2EntryV1 {
    Empty,
    LowBlock,
    Table,
}

impl UserPageRegionV1 {
    pub(crate) const ALL: [Self; abi::aarch64_private_memory::L2_CONTEXT_PAGES] = {
        let mut regions = [Self::Low; abi::aarch64_private_memory::L2_CONTEXT_PAGES];
        regions[1] = Self::High12;
        regions[2] = Self::High13;
        let mut i = 0;
        while i < abi::aarch64_private_memory::PRIVATE_SLOTS {
            regions[3 + i] = Self::Private(i);
            i += 1;
        }
        regions
    };

    pub(crate) fn for_canonical_address(va: u64) -> Option<Self> {
        if va >> 39 != 0 {
            return None;
        }
        match (va >> 30) & 0x1ff {
            0 => Some(Self::Low),

            12 => Some(Self::High12),
            13 => Some(Self::High13),
            slot if (abi::aarch64_private_memory::FIRST_PRIVATE_SLOT
                ..abi::aarch64_private_memory::PRIVATE_END_SLOT)
                .contains(&(slot as usize)) =>
            {
                Some(Self::Private(
                    slot as usize - abi::aarch64_private_memory::FIRST_PRIVATE_SLOT,
                ))
            }
            _ => None,
        }
    }

    /// Classify topology without treating a table as a 2 MiB data block.
    /// Table address membership and exact root ownership are checked by the
    /// architecture adapter before any descriptor is followed or reclaimed.
    pub(crate) fn classify_l2(self, descriptor: u64) -> Result<UserL2EntryV1, ()> {
        const TABLE_ADDRESS_MASK: u64 = 0x0000_ffff_ffff_f000;
        if descriptor == 0 {
            return Ok(UserL2EntryV1::Empty);
        }
        match descriptor & 3 {
            1 if self == Self::Low && descriptor & (1 << 6) != 0 => Ok(UserL2EntryV1::LowBlock),
            3 if descriptor & !(TABLE_ADDRESS_MASK | 3) == 0
                && descriptor & TABLE_ADDRESS_MASK != 0 =>
            {
                Ok(UserL2EntryV1::Table)
            }
            _ => Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_other_l1_slot_and_upper_address_alias_is_rejected() {
        for index in 0..512u64 {
            let expected = match index {
                0 => Some(UserPageRegionV1::Low),
                12 => Some(UserPageRegionV1::High12),
                13 => Some(UserPageRegionV1::High13),
                14..=29 => Some(UserPageRegionV1::Private((index - 14) as usize)),
                _ => None,
            };
            assert_eq!(
                UserPageRegionV1::for_canonical_address(index << 30),
                expected
            );
            for upper in [1 << 39, 1 << 48, 1 << 56, 0xffff_8000_0000_0000] {
                assert_eq!(
                    UserPageRegionV1::for_canonical_address(upper | index << 30),
                    None
                );
            }
        }
    }

    #[test]
    fn mixed_low_tables_and_blocks_have_distinct_inventory_roles() {
        let block = 0x8000_0000 | (1 << 6) | 1;
        let table = 0x9000_1000 | 3;
        assert_eq!(
            UserPageRegionV1::Low.classify_l2(0),
            Ok(UserL2EntryV1::Empty)
        );
        assert_eq!(
            UserPageRegionV1::Low.classify_l2(block),
            Ok(UserL2EntryV1::LowBlock)
        );
        for region in UserPageRegionV1::ALL {
            assert_eq!(region.classify_l2(table), Ok(UserL2EntryV1::Table));
            if region != UserPageRegionV1::Low {
                assert_eq!(region.classify_l2(block), Err(()));
            }
        }
    }

    #[test]
    fn reserved_invalid_kernel_only_and_attributed_tables_are_not_complete() {
        for region in UserPageRegionV1::ALL {
            for invalid in [
                1,
                2,
                3,
                0x1000,
                0x1002,
                0x1003 | (1 << 63),
                0x1003 | (1 << 6),
            ] {
                assert_eq!(region.classify_l2(invalid), Err(()));
            }
        }
        // AP=10 grants EL1 read-only, but no EL0 access. AP=11 is EL0 RO.
        assert_eq!(
            UserPageRegionV1::Low.classify_l2(0x8000_0001 | (2 << 6)),
            Err(())
        );
        assert_eq!(
            UserPageRegionV1::Low.classify_l2(0x8000_0001 | (3 << 6)),
            Ok(UserL2EntryV1::LowBlock)
        );
    }
}

#[cfg(test)]
mod empty_leaf_tests {
    use super::EmptyUserLeafProbe;

    #[test]
    fn only_a_verified_prefix_in_one_table_can_skip_exact_page_checks() {
        let mut probe = EmptyUserLeafProbe::default();
        let va = 508 * 4096;
        let end = va + 64 * 4096;
        assert_eq!(
            probe.checked_prefix_end(
                va,
                end,
                |index, pages| {
                    assert_eq!((index, pages), (508, 4));
                    Some(4)
                },
                |bytes| bytes == 4 * 4096
            ),
            Some(512 * 4096)
        );
        let va = 512 * 4096;
        assert_eq!(
            probe.checked_prefix_end(va, end, |_, _| Some(2), |bytes| bytes == 8192),
            Some(va + 8192)
        );
        for observed in [None, Some(0), Some(99)] {
            assert_eq!(
                EmptyUserLeafProbe::default().checked_prefix_end(
                    va,
                    end,
                    |_, _| observed,
                    |_| true
                ),
                None
            );
        }
        assert_eq!(
            EmptyUserLeafProbe::default().checked_prefix_end(va, end, |_, n| Some(n), |_| false),
            None
        );
        assert_eq!(
            EmptyUserLeafProbe::default().checked_prefix_end(
                va + 1,
                end,
                |_, _| panic!(),
                |_| panic!()
            ),
            None
        );
    }
}
