//! Exact cache-line coverage for an already owned, nonempty memory range.
//! This is arithmetic only: no mapping, execution, cache or CPU authority.

pub(crate) struct DataCacheLineRangeV1 {
    next: Option<usize>,
    last: usize,
    stride: usize,
}

impl DataCacheLineRangeV1 {
    pub(crate) fn from_ctr(start: usize, len: usize, ctr_el0: u64) -> Option<Self> {
        let last_byte = start.checked_add(len.checked_sub(1)?)?;
        // CTR_EL0.DminLine encodes log2(words); an architectural word is 4 bytes.
        let stride = 4usize << ((ctr_el0 >> 16) & 15);
        let mask = stride - 1;
        Some(Self {
            next: Some(start & !mask),
            last: last_byte & !mask,
            stride,
        })
    }
}

impl Iterator for DataCacheLineRangeV1 {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        let address = self.next?;
        // The last covered line may end at usize::MAX. Do not step past it.
        self.next = if address == self.last {
            None
        } else {
            Some(address + self.stride)
        };
        Some(address)
    }
}

const CTR_IDC: u64 = 1 << 28;
const CTR_DIC: u64 = 1 << 29;

/// DIC and effective IDC are common to the Inner Shareable domain. Only
/// trust the architectural encoding where DIC implies IDC.
pub(super) fn instruction_aliases_need_invalidation(ctr: u64) -> bool {
    ctr & (CTR_IDC | CTR_DIC) != (CTR_IDC | CTR_DIC)
}

/// Check every written range even when data-to-instruction coherence is
/// provided by hardware. Otherwise clean every data alias to the PoU.
/// A nonempty result requires one instruction-domain publication afterwards.
pub(super) fn clean_code_ranges(
    ranges: impl IntoIterator<Item = (usize, usize)>,
    ctr: u64,
    mut clean: impl FnMut(usize),
) -> Option<bool> {
    let mut any = false;
    for (start, len) in ranges {
        if len != 0 {
            let lines = DataCacheLineRangeV1::from_ctr(start, len, ctr)?;
            if ctr & CTR_IDC == 0 {
                for address in lines {
                    clean(address);
                }
            }
            any = true;
        }
    }
    Some(any)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn every_input_byte_is_covered_once_without_an_extra_line() {
        for field in 0..9 {
            let width = 4usize << field;
            for start in 0x1000..0x1080 {
                for len in 1..67 {
                    let mut reference = Vec::new();
                    for byte in start..start + len {
                        let line = byte / width * width;
                        if reference.last() != Some(&line) {
                            reference.push(line);
                        }
                    }
                    assert_eq!(
                        DataCacheLineRangeV1::from_ctr(start, len, field << 16)
                            .unwrap()
                            .collect::<Vec<_>>(),
                        reference
                    );
                }
            }
        }
    }

    #[test]
    fn empty_or_overflowing_ranges_cannot_create_a_partial_plan() {
        for start in [0, 0x1000, usize::MAX] {
            assert!(DataCacheLineRangeV1::from_ctr(start, 0, 4 << 16).is_none());
        }
        assert!(DataCacheLineRangeV1::from_ctr(usize::MAX, 2, 4 << 16).is_none());
        assert!(DataCacheLineRangeV1::from_ctr(usize::MAX - 31, 33, 4 << 16).is_none());
        assert_eq!(
            DataCacheLineRangeV1::from_ctr(usize::MAX, 1, 4 << 16)
                .unwrap()
                .collect::<Vec<_>>(),
            vec![usize::MAX - 63]
        );
    }

    #[test]
    fn disjoint_code_aliases_are_all_clean_before_one_publication() {
        let mut lines = Vec::new();
        assert_eq!(
            clean_code_ranges([(0, 0)], 4 << 16, |_| unreachable!()),
            Some(false)
        );
        assert_eq!(
            clean_code_ranges(
                [(0x2001, 64), (0x8000, 0), (0x1000, 128)],
                4 << 16,
                |line| lines.push(line)
            ),
            Some(true)
        );
        assert_eq!(lines, [0x2000, 0x2040, 0x1000, 0x1040]);
        assert_eq!(
            clean_code_ranges([(usize::MAX, 2)], 4 << 16, |_| unreachable!()),
            None
        );
    }

    #[test]
    fn coherence_features_preserve_range_validation_and_required_maintenance() {
        for (features, clean_count, invalidate) in [
            (0, 2, true),
            (CTR_IDC, 0, true),
            (CTR_IDC | CTR_DIC, 0, false),
            (CTR_DIC, 2, true),
        ] {
            let ctr = features | (4 << 16);
            let mut visited = 0;
            assert_eq!(
                clean_code_ranges([(63, 2)], ctr, |_| visited += 1),
                Some(true)
            );
            assert_eq!(visited, clean_count);
            assert_eq!(instruction_aliases_need_invalidation(ctr), invalidate);
            assert_eq!(
                clean_code_ranges([(0, 0)], ctr, |_| unreachable!()),
                Some(false)
            );
            assert_eq!(
                clean_code_ranges([(usize::MAX, 2)], ctr, |_| unreachable!()),
                None
            );
        }
    }

    #[test]
    fn production_instruction_publication_uses_exact_ranges_and_broadcast_alias_invalidation() {
        let cpu = include_str!("cpu.rs");
        let source = cpu
            .split_once("pub(crate) unsafe fn cache_clean_invalidate_icache_ranges(")
            .unwrap()
            .1;
        let mut previous = 0;
        for required in [
            "mrs {ctr}, ctr_el0",
            "cache_range::clean_code_ranges",
            "dc cvau, {x}",
            "if !nonempty",
            "dsb ish",
            "if cache_range::instruction_aliases_need_invalidation(ctr_el0)",
            "ic ialluis",
        ] {
            let at = source.find(required).expect(required);
            assert!(at > previous, "wrong maintenance order: {required}");
            previous = at;
        }
        let suffix = source.split_once("ic ialluis").unwrap().1;
        assert!(suffix.find("dsb ish").unwrap() < suffix.find("isb").unwrap());
        for forbidden in ["ic ivau", "DCACHE_LINE", "saturating_add", "options(nomem"] {
            assert!(
                !source.contains(forbidden),
                "unexpected instruction publication: {forbidden}"
            );
        }
        assert!(cpu.contains("mod cache_range;"));
    }
}
