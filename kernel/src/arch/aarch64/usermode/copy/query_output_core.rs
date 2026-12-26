//! Bounded output geometry/RAM-permission validation. Values grant no custody.
pub(crate) const BYTES: usize = 64;
#[derive(Clone, Copy)]
pub(crate) struct OutputRange {
    pub(crate) start: u64,
    pub(crate) len: usize,
}
pub(crate) fn prepare_output(
    start: u64,
    len: usize,
    mut observe_ram_permissions: impl FnMut(u64) -> Option<u32>,
) -> Option<OutputRange> {
    let last = start.checked_add(len.checked_sub(1)? as u64)?;
    if start == 0
        || len != BYTES
        || start & 0xffff_8000_0000_0000 != 0
        || last & 0xffff_8000_0000_0000 != 0
    {
        return None;
    }
    let mut offset = 0;
    while offset < len {
        let va = start.checked_add(offset as u64)?;
        if observe_ram_permissions(va)? & abi::mapping_lease::MAPPING_LEASE_PERM_WRITE == 0 {
            return None;
        }
        offset += core::cmp::min(len - offset, 4096 - (va & 4095) as usize);
    }
    Some(OutputRange { start, len })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_output_checks_all_pages_before_any_copy_and_rejects_nonram_or_readonly() {
        let mut pages = alloc::vec::Vec::new();
        let p = prepare_output(0x3ff0, 64, |va| {
            pages.push(va);
            Some(3)
        })
        .unwrap();
        assert_eq!((p.start, p.len), (0x3ff0, 64));
        assert_eq!(pages, [0x3ff0, 0x4000]);
        assert!(prepare_output(0x3ff0, 64, |va| (va < 0x4000).then_some(3)).is_none());
        assert!(prepare_output(0x3ff0, 64, |va| Some(if va < 0x4000 { 3 } else { 1 })).is_none());
    }
    #[test]
    fn query_output_rejects_wrong_size_wrap_tag_and_noncanonical_ranges() {
        for (va, len) in [
            (0, 64),
            (0x1000, 63),
            (u64::MAX, 64),
            (0xff00_0000_0000_1000, 64),
            (1 << 47, 64),
        ] {
            let mut calls = 0;
            assert!(
                prepare_output(va, len, |_| {
                    calls += 1;
                    Some(3)
                })
                .is_none()
            );
            assert_eq!(calls, 0);
        }
    }
}
