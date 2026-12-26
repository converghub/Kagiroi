//! Demand paging に備えた #PF イベント処理ユーティリティ。
//!
//! `EXO_EVENT_PGF` を受信した際に Telemetry と突き合わせてログを生成したり、
//! 登録済みのリージョンに対して demand-zero マッピングを行うための
//! ヘルパーを提供する。

use crate::cow;
use crate::mem::PagePerm;
#[cfg(not(target_arch = "wasm32"))]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicUsize, Ordering};
use kagiroi_compat_rt as lc_pfault;
use libos_common::event::{EVENT_TYPE_PGF, ExoEvent};
#[cfg(not(test))]
use libos_common::{Error as LibosError, cap::Perm};
use libos_common::{MmapFlags, MmapProt};
use spin::Mutex;

const PAGE_SIZE: usize = 4096;
const MAX_DEMAND_ZERO_REGIONS: usize = 8;
#[cfg(not(target_arch = "wasm32"))]
const AUTO_STACK_PAGES: usize = 512;
#[cfg(not(target_arch = "wasm32"))]
const AUTO_STACK_GUARD_PAGES: usize = 16;

#[cfg(target_arch = "aarch64")]
const HEAP_BASE: usize = 0x0000_0003_3000_0000;
#[cfg(not(any(target_arch = "aarch64", target_arch = "wasm32")))]
const HEAP_BASE: usize = 0x0000_4000_0000;

/// Telemetry 由来のページフォルト関連情報。
#[derive(Clone, Copy, Debug, Default)]
pub struct PageFaultTelemetry {
    pub version: u32,
    pub user_faults: u64,
    pub last_addr: u64,
    pub last_code: u32,
    pub last_pid: u32,
}

impl From<abi::TelemetryV1> for PageFaultTelemetry {
    fn from(t: abi::TelemetryV1) -> Self {
        Self {
            version: t.version,
            user_faults: t.user_page_faults,
            last_addr: t.last_user_page_fault_addr,
            last_code: t.last_user_page_fault_code,
            last_pid: t.last_user_page_fault_pid,
        }
    }
}

/// ページフォルトイベントを高水準に扱うための情報セット。
#[derive(Clone, Copy, Debug)]
pub struct PageFaultInfo {
    pub fault_addr: u64,
    pub error_code: u32,
    pub telemetry: Option<PageFaultTelemetry>,
    pub auto_handled: bool,
}

impl PageFaultInfo {
    /// Telemetry が利用可能な場合は、直近の #PF 状態と突き合わせて
    /// ラックの競合や配送遅延を検知できる。
    pub fn pid_hint(&self) -> Option<u32> {
        self.telemetry
            .as_ref()
            .map(|t| t.last_pid)
            .filter(|pid| *pid != 0)
    }
}

/// `ExoEvent` がページフォルト通知であれば `PageFaultInfo` を返す。
pub fn decode(event: &ExoEvent) -> Option<PageFaultInfo> {
    if event.type_ != EVENT_TYPE_PGF {
        return None;
    }
    let telemetry = libos_common::query_telemetry()
        .ok()
        .map(PageFaultTelemetry::from);
    Some(PageFaultInfo {
        fault_addr: event.data64,
        error_code: event.data32,
        telemetry,
        auto_handled: false,
    })
}

/// `decode` を内部で呼び出し、ページフォルト時のみコールバックを起動する。
pub fn try_handle<F>(event: &ExoEvent, mut handler: F) -> bool
where
    F: FnMut(PageFaultInfo),
{
    if let Some(mut info) = decode(event) {
        if demand_zero_auto_map(info.fault_addr, info.error_code) {
            info.auto_handled = true;
        }
        handler(info);
        true
    } else {
        false
    }
}

#[derive(Clone, Copy)]
struct DemandZeroRegion {
    base: usize,
    end: usize,
    perm: PagePerm,
    active: bool,
}

impl DemandZeroRegion {
    const fn empty() -> Self {
        Self {
            base: 0,
            end: 0,
            perm: PagePerm::empty(),
            active: false,
        }
    }
}

struct DemandZeroRegistry {
    regions: [DemandZeroRegion; MAX_DEMAND_ZERO_REGIONS],
}

impl DemandZeroRegistry {
    const fn new() -> Self {
        Self {
            regions: [DemandZeroRegion::empty(); MAX_DEMAND_ZERO_REGIONS],
        }
    }

    fn register(&mut self, base: usize, len: usize, perm: PagePerm) -> Result<(), RegisterError> {
        if len == 0 {
            return Err(RegisterError::InvalidLength);
        }
        let aligned_base = align_down(base);
        let Some(end_unaligned) = base.checked_add(len) else {
            return Err(RegisterError::InvalidLength);
        };
        let aligned_end = align_up(end_unaligned);
        if aligned_end <= aligned_base {
            return Err(RegisterError::InvalidLength);
        }
        for region in self.regions.iter() {
            if region.active && ranges_overlap(aligned_base, aligned_end, region.base, region.end) {
                return Err(RegisterError::Overlap);
            }
        }
        for region in self.regions.iter_mut() {
            if !region.active {
                *region = DemandZeroRegion {
                    base: aligned_base,
                    end: aligned_end,
                    perm,
                    active: true,
                };
                return Ok(());
            }
        }
        Err(RegisterError::NoSlot)
    }

    fn find(&self, addr: usize) -> Option<PagePerm> {
        for region in self.regions.iter() {
            if region.active && addr >= region.base && addr < region.end {
                return Some(region.perm);
            }
        }
        None
    }

    fn active_count(&self) -> usize {
        self.regions.iter().filter(|r| r.active).count()
    }
}

static DEMAND_ZERO: Mutex<DemandZeroRegistry> = Mutex::new(DemandZeroRegistry::new());
static DEMAND_ZERO_FAULTS: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(target_arch = "wasm32"))]
static DEMAND_ZERO_AUTO: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static TEST_LAST_MAPPED_PAGE: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterError {
    InvalidLength,
    Overlap,
    NoSlot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DemandZeroStats {
    pub active_regions: usize,
    pub faults_served: usize,
}

fn align_down(addr: usize) -> usize {
    addr & !(PAGE_SIZE - 1)
}

fn align_up(addr: usize) -> usize {
    (addr + PAGE_SIZE - 1) & !(PAGE_SIZE - 1)
}

fn ranges_overlap(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    a_start < b_end && b_start < a_end
}

fn demand_zero_auto_map(addr: u64, error_code: u32) -> bool {
    // Bit0==0 → not-present fault
    if (error_code & 0x1) != 0 {
        return false;
    }
    #[cfg(target_arch = "aarch64")]
    let addr = addr & 0x00FF_FFFF_FFFF_FFFFu64; // TBI0: ignore top byte
    let page = align_down(addr as usize);
    if page == 0 {
        return false;
    }
    let mut perm = {
        let registry = DEMAND_ZERO.lock();
        registry.find(page)
    };
    #[cfg(not(target_arch = "wasm32"))]
    if perm.is_none() {
        let should_auto = {
            let registry = DEMAND_ZERO.lock();
            registry.active_count() == 0
        };
        if should_auto {
            auto_register_defaults();
            let registry = DEMAND_ZERO.lock();
            perm = registry.find(page);
        }
    }
    if perm.is_none() {
        perm = tracked_mmap_perm(page);
    }
    let Some(perm) = perm else {
        return false;
    };
    if demand_zero_map_page(page, perm).is_ok() {
        DEMAND_ZERO_FAULTS.fetch_add(1, Ordering::Relaxed);
        true
    } else {
        false
    }
}

fn tracked_mmap_perm(addr: usize) -> Option<PagePerm> {
    let info = lc_pfault::mmap_find_region(addr)?;
    let flags = MmapFlags::from_bits_truncate(info.flag_bits);
    if !flags.contains(MmapFlags::ANONYMOUS) {
        return None;
    }
    let prot = MmapProt::from_bits_truncate(info.prot_bits);
    let mut perm = PagePerm::empty();
    if prot.contains(MmapProt::READ) {
        perm |= PagePerm::R;
    }
    if prot.contains(MmapProt::WRITE) {
        perm |= PagePerm::W;
    }
    if prot.contains(MmapProt::EXEC) {
        perm |= PagePerm::X;
    }
    if perm.is_empty() { None } else { Some(perm) }
}

#[cfg(not(target_arch = "wasm32"))]
fn auto_register_defaults() {
    if DEMAND_ZERO_AUTO.swap(true, Ordering::AcqRel) {
        return;
    }
    let sp = current_sp();
    let stack_top = align_up(sp);
    let stack_base = stack_top.saturating_sub(AUTO_STACK_PAGES * PAGE_SIZE);
    let stack_len = stack_top.saturating_sub(stack_base) + (AUTO_STACK_GUARD_PAGES * PAGE_SIZE);
    let _ = register_demand_zero_region(stack_base, stack_len, PagePerm::R | PagePerm::W);

    if let Ok(brk_end) = lc_pfault::sys_brk(0) {
        if brk_end > HEAP_BASE {
            let _ = register_demand_zero_region(
                HEAP_BASE,
                brk_end.saturating_sub(HEAP_BASE),
                PagePerm::R | PagePerm::W,
            );
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn current_sp() -> usize {
    let sp: usize;
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) sp, options(nostack, preserves_flags));
    }
    sp
}

#[cfg(target_arch = "aarch64")]
fn current_sp() -> usize {
    let sp: usize;
    unsafe {
        core::arch::asm!("mov {}, sp", out(reg) sp, options(nostack, preserves_flags));
    }
    sp
}

#[cfg(not(test))]
fn demand_zero_map_page(page: usize, perm: PagePerm) -> Result<(), DemandZeroMapBlockedReasonV1> {
    let perm_bits: Perm = perm.into();
    match lc_pfault::exo_alloc_and_map_rootless(page, perm_bits) {
        Ok(()) => Ok(()),
        // The scalar rootless ABI cannot distinguish AlreadyMappedExact from
        // rejection. Never infer absence from a debug PTE query or overwrite
        // an existing mapping with MAP_FIXED. A typed mapping-transaction
        // receipt is required before this lane can recover either outcome.
        Err(LibosError::InvalidArgument) => Err(DemandZeroMapBlockedReasonV1::Ambiguous),
        Err(LibosError::PermissionDenied) => Err(DemandZeroMapBlockedReasonV1::Permission),
        Err(LibosError::NotFound) => Err(DemandZeroMapBlockedReasonV1::MissingAuthority),
        Err(LibosError::IOError) => Err(DemandZeroMapBlockedReasonV1::Transport),
        Err(LibosError::WouldBlock) => Err(DemandZeroMapBlockedReasonV1::Busy),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DemandZeroMapBlockedReasonV1 {
    Ambiguous,
    Permission,
    MissingAuthority,
    Transport,
    Busy,
}

#[cfg(test)]
static TEST_MAPPING_FAILURE: spin::Mutex<Option<DemandZeroMapBlockedReasonV1>> =
    spin::Mutex::new(None);

#[cfg(test)]
fn demand_zero_map_page(page: usize, _perm: PagePerm) -> Result<(), DemandZeroMapBlockedReasonV1> {
    TEST_LAST_MAPPED_PAGE.store(page, Ordering::Relaxed);
    match *TEST_MAPPING_FAILURE.lock() {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// ユーザ空間ページフォルト発生時に即時処理を試みる。
///
/// 成功した場合は `true` を返し、既存の命令を再試行できる。
pub fn handle_user_fault(addr: u64, error_code: u32) -> bool {
    // Prefer COW handling if this fault hits a registered fork region.
    if cow::handle_fault(addr, error_code) {
        return true;
    }
    demand_zero_auto_map(addr, error_code)
}

/// demand-zero 領域を登録する。
pub fn register_demand_zero_region(
    base: usize,
    len: usize,
    perm: PagePerm,
) -> Result<(), RegisterError> {
    let mut registry = DEMAND_ZERO.lock();
    registry.register(base, len, perm)
}

/// demand-zero リージョンおよびサービング統計を取得する。
pub fn demand_zero_stats() -> DemandZeroStats {
    let registry = DEMAND_ZERO.lock();
    DemandZeroStats {
        active_regions: registry.active_count(),
        faults_served: DEMAND_ZERO_FAULTS.load(Ordering::Relaxed),
    }
}

pub fn sync_fault_stats(total: u64) {
    DEMAND_ZERO_FAULTS.store(total as usize, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::{Mutex, MutexGuard};

    static PFAULT_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn pfault_test_lock() -> MutexGuard<'static, ()> {
        PFAULT_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn reset_state() {
        {
            let mut registry = super::DEMAND_ZERO.lock();
            *registry = super::DemandZeroRegistry::new();
        }
        super::DEMAND_ZERO_FAULTS.store(0, AtomicOrdering::Relaxed);
        super::DEMAND_ZERO_AUTO.store(false, AtomicOrdering::Relaxed);
        super::TEST_LAST_MAPPED_PAGE.store(0, AtomicOrdering::Relaxed);
        *super::TEST_MAPPING_FAILURE.lock() = None;
        crate::cow::clear_regions();
    }

    #[test]
    fn rejected_or_ambiguous_mapping_never_reports_fault_served() {
        let _guard = pfault_test_lock();
        for reason in [
            DemandZeroMapBlockedReasonV1::Ambiguous,
            DemandZeroMapBlockedReasonV1::Permission,
            DemandZeroMapBlockedReasonV1::MissingAuthority,
            DemandZeroMapBlockedReasonV1::Transport,
            DemandZeroMapBlockedReasonV1::Busy,
        ] {
            reset_state();
            super::register_demand_zero_region(0x1000, super::PAGE_SIZE, PagePerm::R | PagePerm::W)
                .unwrap();
            *super::TEST_MAPPING_FAILURE.lock() = Some(reason);
            assert!(!super::handle_user_fault(0x1003, 0), "{reason:?}");
            assert_eq!(super::demand_zero_stats().faults_served, 0);
            assert_eq!(
                super::TEST_LAST_MAPPED_PAGE.load(AtomicOrdering::Relaxed),
                0x1000
            );
            assert_eq!(super::demand_zero_stats().active_regions, 1);
        }
        reset_state();
    }

    #[test]
    fn handle_fault_maps_registered_region() {
        let _guard = pfault_test_lock();
        reset_state();
        super::register_demand_zero_region(0x1003, super::PAGE_SIZE * 2, PagePerm::R | PagePerm::W)
            .unwrap();

        let handled = super::handle_user_fault(0x1003, 0);

        assert!(handled);
        assert_eq!(super::demand_zero_stats().faults_served, 1);
        assert_eq!(
            super::TEST_LAST_MAPPED_PAGE.load(AtomicOrdering::Relaxed),
            0x1000
        );
    }

    #[test]
    fn present_fault_is_ignored() {
        let _guard = pfault_test_lock();
        reset_state();
        super::register_demand_zero_region(0x2000, super::PAGE_SIZE, PagePerm::R | PagePerm::W)
            .unwrap();

        let handled = super::handle_user_fault(0x2000, 0x1);

        assert!(!handled);
        assert_eq!(super::demand_zero_stats().faults_served, 0);
        assert_eq!(
            super::TEST_LAST_MAPPED_PAGE.load(AtomicOrdering::Relaxed),
            0
        );
    }

    #[test]
    fn register_rejects_overlap() {
        let _guard = pfault_test_lock();
        reset_state();
        super::register_demand_zero_region(0x4000, super::PAGE_SIZE * 2, PagePerm::R | PagePerm::W)
            .unwrap();

        let err = super::register_demand_zero_region(
            0x4000 + super::PAGE_SIZE,
            super::PAGE_SIZE,
            PagePerm::R | PagePerm::W,
        );
        assert_eq!(err, Err(super::RegisterError::Overlap));

        super::register_demand_zero_region(0x6000, super::PAGE_SIZE, PagePerm::R | PagePerm::W)
            .unwrap();
        assert_eq!(super::demand_zero_stats().active_regions, 2);
    }

    #[test]
    fn sync_fault_stats_overrides_counter() {
        let _guard = pfault_test_lock();
        reset_state();
        super::DEMAND_ZERO_FAULTS.store(5, AtomicOrdering::Relaxed);
        super::sync_fault_stats(42);
        assert_eq!(super::demand_zero_stats().faults_served, 42);
    }
}
