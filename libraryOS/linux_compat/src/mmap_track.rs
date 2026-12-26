extern crate alloc;

use alloc::vec::Vec;
use core::cmp::{max, min};
use core::sync::atomic::{AtomicUsize, Ordering};
use spin::Mutex;

const PAGE_SIZE: usize = 4096;
const REGION_LIMIT: usize = 1024;

#[derive(Clone, Copy)]
struct MmapRegion {
    base: usize,
    end: usize,
    prot_bits: u32,
    flag_bits: u32,
}

#[derive(Clone, Copy)]
pub struct MmapRegionInfo {
    pub base: usize,
    pub end: usize,
    pub prot_bits: u32,
    pub flag_bits: u32,
}

static REGIONS: Mutex<Vec<MmapRegion>> = Mutex::new(Vec::new());
static DROPS: AtomicUsize = AtomicUsize::new(0);

fn align_down(addr: usize) -> usize {
    addr & !(PAGE_SIZE - 1)
}

fn align_up(addr: usize) -> usize {
    (addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

fn ranges_overlap(a_base: usize, a_end: usize, b_base: usize, b_end: usize) -> bool {
    a_base < b_end && b_base < a_end
}

fn remove_overlap(regions: &mut Vec<MmapRegion>, base: usize, end: usize) {
    if regions.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(regions.len());
    for region in regions.iter() {
        if !ranges_overlap(base, end, region.base, region.end) {
            out.push(*region);
            continue;
        }
        if region.base < base {
            out.push(MmapRegion {
                base: region.base,
                end: base,
                prot_bits: region.prot_bits,
                flag_bits: region.flag_bits,
            });
        }
        if region.end > end {
            out.push(MmapRegion {
                base: end,
                end: region.end,
                prot_bits: region.prot_bits,
                flag_bits: region.flag_bits,
            });
        }
    }
    *regions = out;
}

pub fn record_mmap(addr: usize, len: usize, prot: i32, flags: i32) {
    if len == 0 || addr == 0 {
        return;
    }
    let base = align_down(addr);
    let end = align_up(addr.saturating_add(len));
    if end <= base {
        return;
    }
    let prot_bits = prot as u32;
    let flag_bits = flags as u32;
    let mut regions = REGIONS.lock();
    remove_overlap(&mut regions, base, end);
    if regions.len() >= REGION_LIMIT {
        let drop_count = regions.len().saturating_sub(REGION_LIMIT / 2);
        if drop_count > 0 {
            regions.drain(0..drop_count);
        }
        DROPS.fetch_add(1, Ordering::Relaxed);
    }
    regions.push(MmapRegion {
        base,
        end,
        prot_bits,
        flag_bits,
    });
}

pub fn record_munmap(addr: usize, len: usize) {
    if len == 0 || addr == 0 {
        return;
    }
    let base = align_down(addr);
    let end = align_up(addr.saturating_add(len));
    if end <= base {
        return;
    }
    let mut regions = REGIONS.lock();
    remove_overlap(&mut regions, base, end);
}

pub fn find_region(addr: usize) -> Option<MmapRegionInfo> {
    if addr == 0 {
        return None;
    }
    let regions = REGIONS.lock();
    for region in regions.iter() {
        if addr >= region.base && addr < region.end {
            return Some(MmapRegionInfo {
                base: region.base,
                end: region.end,
                prot_bits: region.prot_bits,
                flag_bits: region.flag_bits,
            });
        }
    }
    None
}

pub fn trim_to_range(addr: usize, len: usize) -> Option<MmapRegionInfo> {
    let info = find_region(addr)?;
    let base = max(info.base, align_down(addr));
    let end = min(info.end, align_up(addr.saturating_add(len)));
    if end <= base {
        return None;
    }
    Some(MmapRegionInfo {
        base,
        end,
        prot_bits: info.prot_bits,
        flag_bits: info.flag_bits,
    })
}

pub fn clear() {
    REGIONS.lock().clear();
    DROPS.store(0, Ordering::Relaxed);
}
