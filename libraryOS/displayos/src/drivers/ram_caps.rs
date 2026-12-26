use crate::util::sync::Mutex;
use alloc::vec::Vec;

static RESERVED_RANGES: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

fn overlaps(pfn: u32, ranges: &[(u32, u32)]) -> bool {
    ranges
        .iter()
        .any(|(start, end)| *start <= pfn && pfn < *end)
}

fn range_overlaps(base: u32, pages: u32, ranges: &[(u32, u32)]) -> bool {
    if pages == 0 {
        return false;
    }
    let end = base.wrapping_add(pages);
    ranges.iter().any(|(start, stop)| {
        let a0 = *start;
        let a1 = *stop;
        let b0 = base;
        let b1 = end;
        a0 < b1 && b0 < a1
    })
}

pub fn snapshot_reserved_ranges() -> Vec<(u32, u32)> {
    RESERVED_RANGES.lock().clone()
}
