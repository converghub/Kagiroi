extern crate alloc;

use crate::mem::PagePerm;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_compat_rt as lc_cow;
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::resid::ResId;
use libos_common::{Error, Result};
use spin::Mutex;

use abi::maptx::{
    MAPTX_OP_MAP, MAPTX_OP_UNMAP, MAPTX_VERSION_V1, MapTxHeaderV1, MapTxOpV1, MapTxRejectReasonV1,
    MapTxResultV1,
};

const PAGE_SIZE: usize = 4096;
const MAX_REGIONS: usize = 32;

#[cfg(target_arch = "aarch64")]
const COW_SCRATCH_UVA: usize = 0x0000_0003_34F0_0000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "wasm32")))]
const COW_SCRATCH_UVA: usize = 0x0000_6FFF_7000_0000;

fn scratch_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        COW_SCRATCH_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use libos_common::wasm_window::Window;
        static mut SCRATCH: Window<PAGE_SIZE> = Window([0; PAGE_SIZE]);
        core::ptr::addr_of_mut!(SCRATCH) as usize
    }
}
#[derive(Clone, Copy, Debug)]
struct CowRegion {
    start: usize,
    end: usize,
    perm: PagePerm,
    active: bool,
}

impl CowRegion {
    const fn empty() -> Self {
        Self {
            start: 0,
            end: 0,
            perm: PagePerm::empty(),
            active: false,
        }
    }
}

struct CowRegistry {
    regions: [CowRegion; MAX_REGIONS],
}

impl CowRegistry {
    const fn new() -> Self {
        Self {
            regions: [CowRegion::empty(); MAX_REGIONS],
        }
    }

    fn clear(&mut self) {
        for region in self.regions.iter_mut() {
            *region = CowRegion::empty();
        }
    }

    fn register(&mut self, start: usize, len: usize, perm: PagePerm) -> Result<()> {
        if len == 0 {
            return Err(Error::InvalidArgument);
        }
        let aligned_start = align_down(start);
        let aligned_end = align_up(start.saturating_add(len));
        if aligned_end <= aligned_start {
            return Err(Error::InvalidArgument);
        }
        for region in self.regions.iter() {
            if region.active && ranges_overlap(aligned_start, aligned_end, region.start, region.end)
            {
                return Err(Error::InvalidArgument);
            }
        }
        for region in self.regions.iter_mut() {
            if !region.active {
                *region = CowRegion {
                    start: aligned_start,
                    end: aligned_end,
                    perm,
                    active: true,
                };
                return Ok(());
            }
        }
        Err(Error::IOError)
    }

    fn find(&self, addr: usize) -> Option<PagePerm> {
        for region in self.regions.iter() {
            if region.active && addr >= region.start && addr < region.end {
                return Some(region.perm);
            }
        }
        None
    }

    fn snapshot(&self) -> Vec<(usize, usize, PagePerm)> {
        let mut out = Vec::new();
        for region in self.regions.iter() {
            if region.active {
                out.push((region.start, region.end, region.perm));
            }
        }
        out
    }
}

static REGISTRY: Mutex<CowRegistry> = Mutex::new(CowRegistry::new());
static SCRATCH_READY: AtomicBool = AtomicBool::new(false);
static SCRATCH_LOCK: Mutex<()> = Mutex::new(());

fn align_down(addr: usize) -> usize {
    addr & !(PAGE_SIZE - 1)
}

fn align_up(addr: usize) -> usize {
    (addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

fn ranges_overlap(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    a_start < b_end && b_start < a_end
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn is_internal_page(page: usize) -> bool {
    let reg_page = align_down(&REGISTRY as *const _ as usize);
    let scratch_page = align_down(&SCRATCH_READY as *const _ as usize);
    let lock_page = align_down(&SCRATCH_LOCK as *const _ as usize);
    page == reg_page || page == scratch_page || page == lock_page
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn internal_pages() -> [usize; 3] {
    [
        align_down(&REGISTRY as *const _ as usize),
        align_down(&SCRATCH_READY as *const _ as usize),
        align_down(&SCRATCH_LOCK as *const _ as usize),
    ]
}

pub fn clear_regions() {
    let mut guard = REGISTRY.lock();
    guard.clear();
}

pub fn register_region(start: usize, len: usize, perm: PagePerm) -> Result<()> {
    let mut guard = REGISTRY.lock();
    guard.register(start, len, perm)
}

pub fn regions_snapshot() -> Vec<(usize, usize, PagePerm)> {
    REGISTRY.lock().snapshot()
}

fn ensure_scratch_page() -> Result<()> {
    let perm = Perm::R | Perm::W;
    let _ = lc_cow::sys_munmap(scratch_base(), PAGE_SIZE);
    match lc_cow::exo_alloc_and_map_rootless(scratch_base(), perm) {
        Ok(()) => {
            SCRATCH_READY.store(true, Ordering::Release);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn query_pte(uva: usize) -> Result<(u64, u64)> {
    let mut buf = [0u64; 2];
    let wrote = lc_cow::sys_debug_pte_query(uva, 1, buf.as_mut_ptr() as usize)?;
    if wrote == 0 {
        return Err(Error::NotFound);
    }
    Ok((buf[0], buf[1]))
}

fn cap_from_pfn(pfn: u32) -> Result<Capability> {
    let res = ResId::make(0, pfn);
    let rights = Rights::R | Rights::W | Rights::D;
    let (capability, disposition) = lc_cow::exo_claim_with_disposition(res, rights)?;
    if disposition != abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller {
        return Err(Error::PermissionDenied);
    }
    Ok(capability)
}

fn query_pfn(uva: usize) -> Result<u32> {
    let (flags, pa) = query_pte(uva)?;
    if (flags & 0x1) == 0 || pa == 0 {
        return Err(Error::NotFound);
    }
    Ok((pa >> 12) as u32)
}

fn perm_to_cap_perm(perm: PagePerm) -> Perm {
    let mut out = Perm::R;
    if perm.contains(PagePerm::W) {
        out |= Perm::W;
    }
    if perm.contains(PagePerm::X) {
        out |= Perm::X;
    }
    out
}

#[allow(dead_code)]
struct MapTxOneOp {
    header: MapTxHeaderV1,
    op: MapTxOpV1,
}

fn pt_commit_one(op: MapTxOpV1) -> Result<()> {
    let tx = MapTxOneOp {
        header: MapTxHeaderV1 {
            version: MAPTX_VERSION_V1,
            flags: 0,
            op_count: 1,
            reserved0: 0,
        },
        op,
    };
    let mut out = MapTxResultV1::default();
    lc_cow::sys_exo_pt_commit(
        &tx as *const _ as usize,
        core::mem::size_of::<MapTxOneOp>(),
        &mut out as *mut _ as usize,
        core::mem::size_of::<MapTxResultV1>(),
    )?;
    if out.failed_index != abi::maptx::MAPTX_FAILED_INDEX_NONE
        || out.reason != MapTxRejectReasonV1::Ok as u32
    {
        return Err(Error::IOError);
    }
    Ok(())
}

fn pt_commit_unmap_page(vaddr: usize) -> Result<()> {
    pt_commit_one(MapTxOpV1 {
        kind: MAPTX_OP_UNMAP,
        flags: 0,
        perm: 0,
        vaddr: vaddr as u64,
        cap_res_id: 0,
        cap_rights: 0,
        cap_mac: 0,
    })
}

fn pt_commit_map_page(vaddr: usize, cap: &Capability, perm: Perm) -> Result<()> {
    pt_commit_one(MapTxOpV1 {
        kind: MAPTX_OP_MAP,
        flags: 0,
        perm: perm.bits(),
        vaddr: vaddr as u64,
        cap_res_id: cap.res_id,
        cap_rights: cap.rights,
        cap_mac: cap.mac,
    })
}

pub fn handle_fault(addr: u64, error_code: u32) -> bool {
    if (error_code & 0x2) == 0 {
        return false;
    }
    let page = align_down(addr as usize);
    let perm = {
        let guard = REGISTRY.lock();
        guard.find(page)
    };
    let Some(orig_perm) = perm else {
        return false;
    };
    if !orig_perm.contains(PagePerm::W) {
        return false;
    }
    let _guard = SCRATCH_LOCK.lock();
    let orig_pfn = match query_pfn(page) {
        Ok(pfn) => pfn,
        Err(_) => return false,
    };
    if ensure_scratch_page().is_err() {
        return false;
    }
    // Copy original content into scratch
    unsafe {
        core::ptr::copy_nonoverlapping(page as *const u8, scratch_base() as *mut u8, PAGE_SIZE);
    }
    let scratch_pfn = match query_pfn(scratch_base()) {
        Ok(pfn) => pfn,
        Err(_) => return false,
    };
    let cap_new = match cap_from_pfn(scratch_pfn) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let cap_old = match cap_from_pfn(orig_pfn) {
        Ok(c) => c,
        Err(_) => return false,
    };
    if pt_commit_unmap_page(page).is_err() {
        return false;
    }
    if pt_commit_map_page(page, &cap_new, perm_to_cap_perm(orig_perm)).is_err() {
        let _ = pt_commit_map_page(page, &cap_old, perm_to_cap_perm(orig_perm));
        return false;
    }
    let _ = pt_commit_unmap_page(scratch_base());
    true
}
