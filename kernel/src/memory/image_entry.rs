//! Initial EL0 entry geometry and descriptor permissions, without authority.
//! The caller retains the actual image, page backing and context writer.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ImageEntryRequestV1 {
    entry: u64,
    stack: u64,
}

impl ImageEntryRequestV1 {
    pub(crate) fn new(entry: u64, stack: u64) -> Option<Self> {
        (entry != 0
            && entry & 3 == 0
            && entry.checked_add(4).is_some()
            && stack >= 16
            && stack & 15 == 0)
            .then_some(Self { entry, stack })
    }

    pub(crate) const fn entry(self) -> u64 {
        self.entry
    }
    pub(crate) const fn stack(self) -> u64 {
        self.stack
    }
    pub(crate) const fn entry_page(self) -> u64 {
        self.entry & !4095
    }
    pub(crate) const fn stack_page(self) -> u64 {
        (self.stack - 16) & !4095
    }
    pub(crate) const fn ranges(self) -> [(u64, u64); 2] {
        [(self.entry, 4), (self.stack - 16, 16)]
    }

    pub(crate) fn descriptors_permit_entry(self, entry: u64, stack: u64) -> bool {
        const PAGE: u64 = 3;
        const USER: u64 = 1 << 6;
        const READ_ONLY: u64 = 1 << 7;
        const ACCESS_FLAG: u64 = 1 << 10;
        const USER_EXECUTE_NEVER: u64 = 1 << 54;
        let leaf =
            |descriptor| descriptor & (PAGE | USER | ACCESS_FLAG) == PAGE | USER | ACCESS_FLAG;
        leaf(entry) && entry & USER_EXECUTE_NEVER == 0 && leaf(stack) && stack & READ_ONLY == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RX: u64 = 0x2000 | 3 | (1 << 6) | (1 << 7) | (1 << 10);
    const RW: u64 = 0x3000 | 3 | (1 << 6) | (1 << 10) | (1 << 54);

    #[test]
    fn aligned_entries_and_empty_stack_tops_have_nonempty_exact_access_windows() {
        for entry in (0x1000..0x2000).step_by(4) {
            for stack in [0x3000, 0x3ff0, 0x4000] {
                let request = ImageEntryRequestV1::new(entry, stack).unwrap();
                assert_eq!(request.entry(), entry);
                assert_eq!(request.stack(), stack);
                assert_eq!(request.ranges(), [(entry, 4), (stack - 16, 16)]);
                assert_eq!(request.entry_page(), 0x1000);
                assert_eq!(
                    request.stack_page(),
                    if stack == 0x3000 { 0x2000 } else { 0x3000 }
                );
                assert!(request.descriptors_permit_entry(RX, RW));
            }
        }
    }

    #[test]
    fn null_misaligned_and_overflowing_entry_geometry_is_rejected() {
        for entry in [0, 1, 2, 3, 0x1001, u64::MAX - 3, u64::MAX] {
            assert!(ImageEntryRequestV1::new(entry, 0x4000).is_none());
        }
        for stack in 0..32 {
            assert_eq!(
                ImageEntryRequestV1::new(0x1000, stack).is_some(),
                stack == 16
            );
        }
        assert!(ImageEntryRequestV1::new(0x1000, u64::MAX).is_none());
    }

    #[test]
    fn descriptor_roles_reject_missing_leaf_user_access_execute_and_stack_write() {
        let request = ImageEntryRequestV1::new(0x1000, 0x4000).unwrap();
        for missing in [1, 2, 1 << 6, 1 << 10] {
            assert!(!request.descriptors_permit_entry(RX & !missing, RW));
            assert!(!request.descriptors_permit_entry(RX, RW & !missing));
        }
        assert!(!request.descriptors_permit_entry(RX | (1 << 54), RW));
        assert!(!request.descriptors_permit_entry(RX, RW | (1 << 7)));
        // The mapping owner selects W/X policy. This entry mechanism enforces
        // the requested access roles, without inventing a second W^X policy.
        assert!(request.descriptors_permit_entry(RX & !(1 << 7), RW & !(1 << 54)));
    }
}
