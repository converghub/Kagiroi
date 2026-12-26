extern crate alloc;

use abi::maptx::{
    MAPTX_FAILED_INDEX_NONE, MAPTX_OP_UNMAP, MAPTX_VERSION_V1, MapTxHeaderV1, MapTxOpV1,
    MapTxRejectReasonV1, MapTxResultV1,
};
use abi::proc::ProcStateV1;
use abi::reclaim::{ExoReclaimReleaseV1, PRESSURE_HARD, RELEASE_FLAG_DIRTY_FLUSHED};
use abi::reclaim::{STATUS_DEFER, STATUS_PARTIAL};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use kagiroi_compat_rt as host;
use libos_common::{
    cap::{Capability, Perm, Rights},
    mem::{MmapFlags, MmapProt, ReclaimStats},
    resid::ResId,
    scheduler::{QosClassV1, QosProfileV1},
    spawn_policy,
};
use spin::{Mutex, Once};

use crate::serial_println;
use crate::swap;

const PAGE_SIZE: usize = 4096;
const TRACKER_CAPACITY: usize = 8192;
const TRACKER_INIT_CAPACITY: usize = 256;

static GLOBAL_TICK: AtomicU64 = AtomicU64::new(1);
static LAST_PRESSURE: AtomicU64 = AtomicU64::new(0);
static RECLAIM_RELEASED_TOTAL: AtomicU64 = AtomicU64::new(0);
static LAST_QOS_DEGRADE_PID: AtomicU64 = AtomicU64::new(0);
static LAST_OOM_KILL_PID: AtomicU64 = AtomicU64::new(0);
static HARD_PRESSURE_START_TICK: AtomicU64 = AtomicU64::new(0);

const PROC_STATS_CAPACITY: usize = 128;
const HARD_PRESSURE_QOS_DEGRADE_THRESHOLD: u64 = 2;
const HARD_PRESSURE_KILL_THRESHOLD: u64 = 4;
const HARD_PRESSURE_ABORT_THRESHOLD: u64 = 6;

#[derive(Default)]
struct HardPressureRetries {
    streak: u64,
    next_tick: u64,
    last_tick: u64,
}

impl HardPressureRetries {
    const fn new() -> Self {
        Self {
            streak: 0,
            next_tick: 0,
            last_tick: 0,
        }
    }

    /// After the initial escalation, retry at most once per reclaim deadline.
    /// An unavailable clock still allows periodic retries on continued requests.
    fn observe(&mut self, tick: u64, deadline_usec: u32) -> bool {
        self.streak = self.streak.saturating_add(1);
        let due = self.streak <= HARD_PRESSURE_ABORT_THRESHOLD
            || if tick == 0 {
                self.streak.is_multiple_of(256)
            } else {
                tick >= self.next_tick || tick < self.last_tick
            };
        self.last_tick = tick;
        if due {
            let interval = u64::from(deadline_usec).div_ceil(1_000).max(1);
            self.next_tick = tick.saturating_add(interval);
        }
        due
    }
}

#[derive(Clone, Copy)]
struct TrackedPage {
    uva: usize,
    pfn: u32,
    perm: Perm,
    touch_count: u32,
    last_touch_tick: u64,
    ref_bit: bool,
    dirty: bool,
    swap_token: Option<u64>,
}

#[derive(Clone, Copy)]
struct SwapInfo {
    token: u64,
    perm: Perm,
}

struct Tracker {
    pages: Vec<TrackedPage>,
    index: BTreeMap<usize, usize>,
    hand: usize,
    total_registered: u32,
    total_released: u32,
    released_in_session: u32,
    last_session_id: u32,
    hard_pressure: HardPressureRetries,
    swapped: BTreeMap<usize, SwapInfo>,
}

impl Tracker {
    const fn new() -> Self {
        Self {
            pages: Vec::new(),
            index: BTreeMap::new(),
            hand: 0,
            total_registered: 0,
            total_released: 0,
            released_in_session: 0,
            last_session_id: 0,
            hard_pressure: HardPressureRetries::new(),
            swapped: BTreeMap::new(),
        }
    }

    fn ensure_capacity(&mut self) {
        let cap = self.pages.capacity();
        if cap >= TRACKER_CAPACITY {
            return;
        }
        if cap == 0 {
            let initial = TRACKER_INIT_CAPACITY.min(TRACKER_CAPACITY);
            if initial > 0 {
                self.pages.reserve(initial);
            }
            return;
        }
        if self.pages.len() >= cap {
            let target = (cap.saturating_mul(2)).min(TRACKER_CAPACITY);
            let additional = target.saturating_sub(cap);
            if additional > 0 {
                self.pages.reserve(additional);
            }
        }
    }

    fn register(&mut self, page: TrackedPage) {
        self.ensure_capacity();
        if let Some(idx) = self.index.get(&page.uva).copied() {
            let existing = &mut self.pages[idx];
            existing.pfn = page.pfn;
            existing.perm = page.perm;
            existing.touch_count = existing.touch_count.saturating_add(1);
            existing.last_touch_tick = page.last_touch_tick;
            existing.ref_bit = true;
            if page.dirty {
                existing.dirty = true;
            }
            if page.swap_token.is_some() {
                existing.swap_token = page.swap_token;
            }
            return;
        }
        if self.pages.len() >= TRACKER_CAPACITY {
            self.evict_for_capacity();
        }
        let idx = self.pages.len();
        self.pages.push(page);
        self.index.insert(page.uva, idx);
        self.total_registered = self.total_registered.wrapping_add(1);
    }

    fn remember_swap(&mut self, page: &TrackedPage) {
        if let Some(token) = page.swap_token {
            let info = SwapInfo {
                token,
                perm: page.perm,
            };
            self.swapped.insert(page.uva, info);
        }
    }

    fn restore_swap(&mut self, uva: usize, info: SwapInfo) {
        self.swapped.insert(uva, info);
    }

    fn take_swapped(&mut self, uva: usize) -> Option<SwapInfo> {
        self.swapped.remove(&uva)
    }

    fn take_candidate(&mut self, pressure: u16) -> Option<TrackedPage> {
        if self.pages.is_empty() {
            return None;
        }
        if let Some(idx) = self.pick_clock_candidate(pressure) {
            return Some(self.drop_index(idx));
        }
        let idx = self
            .pages
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| compare_pages(a, b, pressure))
            .map(|(idx, _)| idx)?;
        Some(self.drop_index(idx))
    }

    fn requeue(&mut self, mut page: TrackedPage) {
        page.touch_count = page.touch_count.saturating_add(1);
        page.last_touch_tick = GLOBAL_TICK.fetch_add(1, AtomicOrdering::Relaxed);
        page.ref_bit = true;
        self.register(page);
    }

    fn pick_clock_candidate(&mut self, pressure: u16) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        let len = self.pages.len();
        let mut dirty_idx: Option<usize> = None;
        for _ in 0..len {
            let idx = self.hand % len;
            let page = &mut self.pages[idx];
            if page.ref_bit {
                page.ref_bit = false;
                self.hand = (idx + 1) % len;
                continue;
            }
            if pressure != PRESSURE_HARD && page.dirty {
                if dirty_idx.is_none() {
                    dirty_idx = Some(idx);
                }
            } else {
                self.hand = (idx + 1) % len;
                return Some(idx);
            }
            self.hand = (idx + 1) % len;
        }
        dirty_idx
    }

    fn evict_for_capacity(&mut self) {
        if self.pages.is_empty() {
            return;
        }
        let len = self.pages.len();
        for _ in 0..len {
            let idx = self.hand % len;
            if self.pages[idx].ref_bit {
                self.pages[idx].ref_bit = false;
                self.hand = (idx + 1) % len;
                continue;
            }
            self.drop_index(idx);
            return;
        }
        let idx = self.hand % len;
        self.drop_index(idx);
    }

    fn drop_index(&mut self, idx: usize) -> TrackedPage {
        let page = self.pages.swap_remove(idx);
        self.index.remove(&page.uva);
        if idx < self.pages.len() {
            let moved = self.pages[idx];
            self.index.insert(moved.uva, idx);
        }
        if self.hand >= self.pages.len() {
            self.hand = 0;
        }
        page
    }
}

static TRACKER: Mutex<Tracker> = Mutex::new(Tracker::new());
static SCRATCH: Once<Option<usize>> = Once::new();

fn scratch_ptr() -> Option<usize> {
    *SCRATCH.call_once(allocate_scratch)
}

fn prefault_page(uva: usize) {
    let ptr = uva as *mut u8;
    unsafe {
        let value = core::ptr::read_volatile(ptr);
        core::ptr::write_volatile(ptr, value);
    }
}

fn allocate_scratch() -> Option<usize> {
    let prot = (MmapProt::READ | MmapProt::WRITE).to_raw();
    let flags = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
    match host::sys_mmap(0, PAGE_SIZE, prot, flags, -1, 0) {
        Ok(ptr) => {
            // demand paging 環境では out_uva 自体が未presentだと pte_query が 0 件返すため、
            // scratch を先に触って常に writable-present な状態にしておく。
            prefault_page(ptr);
            Some(ptr)
        }
        Err(err) => {
            serial_println!("[RECLAIM] scratch mmap failed: {:?}", err);
            None
        }
    }
}

fn query_pfn_and_perm(uva: usize) -> Option<(u32, Perm)> {
    let scratch = scratch_ptr()?;
    prefault_page(scratch);
    let mut wrote = match host::sys_debug_pte_query(uva, 1, scratch) {
        Ok(count) => count,
        Err(err) => {
            serial_println!(
                "[RECLAIM] pte-query syscall failed uva=0x{:x} err={:?}",
                uva,
                err
            );
            return None;
        }
    };
    if wrote == 0 {
        prefault_page(scratch);
        wrote = match host::sys_debug_pte_query(uva, 1, scratch) {
            Ok(count) => count,
            Err(err) => {
                serial_println!(
                    "[RECLAIM] pte-query retry failed uva=0x{:x} err={:?}",
                    uva,
                    err
                );
                return None;
            }
        };
    }
    if wrote == 0 {
        serial_println!(
            "[RECLAIM] pte-query empty uva=0x{:x} out=0x{:x}",
            uva,
            scratch
        );
        return None;
    }
    unsafe {
        let flags = core::ptr::read_volatile(scratch as *const u64);
        let pa = core::ptr::read_volatile((scratch as *const u64).add(1));
        if (flags & 0x1) == 0 {
            serial_println!(
                "[RECLAIM] pte-query nonpresent uva=0x{:x} flags=0x{:x} pa=0x{:x}",
                uva,
                flags,
                pa
            );
            return None;
        }
        let mut perm = Perm::R;
        if (flags & 0x2) != 0 {
            perm |= Perm::W;
        }
        if (flags & (1u64 << 63)) == 0 {
            perm |= Perm::X;
        }
        Some(((pa >> 12) as u32, perm))
    }
}

fn perm_to_rights(perm: Perm) -> Rights {
    let mut rights = Rights::R;
    if perm.contains(Perm::W) {
        rights |= Rights::W;
    }
    if perm.contains(Perm::X) {
        rights |= Rights::X;
    }
    rights
}

fn observe_existing_page_cap(res: ResId, rights: Rights) -> libos_common::Result<Capability> {
    let (capability, disposition) = host::exo_claim_with_disposition(res, rights)?;
    if disposition != abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller {
        // Reclaim only observes the process's existing page authority. It is
        // never an allocator and therefore cannot own Fresh claim rollback.
        return Err(libos_common::Error::PermissionDenied);
    }
    Ok(capability)
}

#[repr(C)]
struct MapTxOneOp {
    header: MapTxHeaderV1,
    ops: [MapTxOpV1; 1],
}

fn unmap_for_reclaim(uva: usize) -> Result<(), libos_common::Error> {
    let tx_unmap = MapTxOneOp {
        header: MapTxHeaderV1 {
            version: MAPTX_VERSION_V1,
            flags: 0,
            op_count: 1,
            reserved0: 0,
        },
        ops: [MapTxOpV1 {
            kind: MAPTX_OP_UNMAP,
            flags: 0,
            perm: 0,
            vaddr: uva as u64,
            cap_res_id: 0,
            cap_rights: 0,
            cap_mac: 0,
        }],
    };
    let mut out = MapTxResultV1::default();
    host::sys_exo_pt_commit(
        &tx_unmap as *const _ as usize,
        core::mem::size_of::<MapTxOneOp>(),
        &mut out as *mut _ as usize,
        core::mem::size_of::<MapTxResultV1>(),
    )?;
    if out.failed_index != MAPTX_FAILED_INDEX_NONE || out.reason != MapTxRejectReasonV1::Ok as u32 {
        serial_println!(
            "[RECLAIM] pt_commit unmap rejected idx=0x{:x} reason=0x{:x}",
            out.failed_index,
            out.reason
        );
        return Err(libos_common::Error::IOError);
    }
    Ok(())
}

fn remap_page(page: &TrackedPage) {
    let rid = ResId::make(0, page.pfn);
    let rights = perm_to_rights(page.perm);
    match observe_existing_page_cap(rid, rights) {
        Ok(cap) => {
            if let Err(err) = host::exo_page_map_rootless(&cap, page.uva, page.perm) {
                serial_println!(
                    "[RECLAIM] remap failed uva=0x{:x} pfn=0x{:x} err={:?}",
                    page.uva,
                    page.pfn,
                    err
                );
            }
        }
        Err(err) => {
            serial_println!(
                "[RECLAIM] exo_claim failed for pfn=0x{:x}: {:?}",
                page.pfn,
                err
            );
        }
    }
}

fn release_candidate(session_id: u32, tracker: &mut Tracker, pressure: u16) -> bool {
    let Some(mut page) = tracker.take_candidate(pressure) else {
        return false;
    };

    if page.swap_token.is_none() {
        page.swap_token = Some(swap::reserve_token());
    }

    if let Some((pfn, perm)) = query_pfn_and_perm(page.uva) {
        page.pfn = pfn;
        page.perm = perm;
    } else {
        serial_println!("[RECLAIM] candidate pte miss uva=0x{:x}", page.uva);
        tracker.requeue(page);
        return false;
    }

    let rid = ResId::make(0, page.pfn);
    let rights = perm_to_rights(page.perm);
    let _cap = match observe_existing_page_cap(rid, rights) {
        Ok(cap) => cap,
        Err(err) => {
            serial_println!(
                "[RECLAIM] exo_claim before release failed pfn=0x{:x} err={:?}",
                page.pfn,
                err
            );
            tracker.requeue(page);
            return false;
        }
    };

    let mut snapshot = [0u8; PAGE_SIZE];
    unsafe {
        core::ptr::copy_nonoverlapping(page.uva as *const u8, snapshot.as_mut_ptr(), PAGE_SIZE);
    }

    if let Err(err) = swap::write_page(page.swap_token.unwrap(), &snapshot, page.dirty, page.pfn) {
        serial_println!(
            "[RECLAIM] swap write failed token=0x{:x} err={:?}",
            page.swap_token.unwrap(),
            err
        );
        tracker.requeue(page);
        return false;
    }

    if let Err(err) = unmap_for_reclaim(page.uva) {
        serial_println!("[RECLAIM] unmap failed uva=0x{:x} err={:?}", page.uva, err);
        tracker.requeue(page);
        return false;
    }

    let mut flags = 0;
    if page.dirty {
        flags |= RELEASE_FLAG_DIRTY_FLUSHED;
    }
    let entry = ExoReclaimReleaseV1 {
        res_id: ResId::make(0, page.pfn).0,
        flags,
        swap_token: page.swap_token.unwrap_or(0),
    };
    let entries = [entry];

    match host::exo_reclaim_release(session_id, &entries) {
        Ok(1) => {
            tracker.total_released = tracker.total_released.wrapping_add(1);
            tracker.released_in_session = tracker.released_in_session.saturating_add(1);
            tracker.remember_swap(&page);
            RECLAIM_RELEASED_TOTAL.fetch_add(1, AtomicOrdering::Relaxed);
            serial_println!(
                "[RECLAIM] released uva=0x{:x} pfn=0x{:x} token=0x{:x}",
                page.uva,
                page.pfn,
                page.swap_token.unwrap_or(0)
            );
            true
        }
        Ok(_) => {
            serial_println!("[RECLAIM] release returned 0 for pfn=0x{:x}", page.pfn);
            remap_page(&page);
            tracker.requeue(page);
            false
        }
        Err(err) => {
            serial_println!("[RECLAIM] release error pfn=0x{:x}: {:?}", page.pfn, err);
            remap_page(&page);
            tracker.requeue(page);
            false
        }
    }
}

pub fn record_zero_page(fault_addr: u64, error_code: u32) {
    if (error_code & 0x1) != 0 {
        return;
    }
    let uva = (fault_addr as usize) & !(PAGE_SIZE - 1);
    let Some((pfn, perm)) = query_pfn_and_perm(uva) else {
        return;
    };

    let tick = GLOBAL_TICK.fetch_add(1, AtomicOrdering::Relaxed);
    let dirty = (error_code & 0x2) != 0;
    if track_page_internal(uva, pfn, perm, dirty, tick) {
        serial_println!(
            "[RECLAIM] register uva=0x{:x} pfn=0x{:x} dirty={}",
            uva,
            pfn,
            dirty
        );
    }
}

fn track_page_internal(uva: usize, pfn: u32, perm: Perm, dirty: bool, tick: u64) -> bool {
    let page = TrackedPage {
        uva,
        pfn,
        perm,
        touch_count: 1,
        last_touch_tick: tick,
        ref_bit: true,
        dirty,
        swap_token: None,
    };

    let mut tracker = TRACKER.lock();
    tracker.register(page);
    true
}

pub fn register_touched_range(base: usize, count: usize) {
    if count == 0 {
        return;
    }
    for i in 0..count {
        let uva = base + i * PAGE_SIZE;
        let mut entry = query_pfn_and_perm(uva);
        if entry.is_none() {
            let perm_bits = libos_common::cap::Perm::R | libos_common::cap::Perm::W;
            if let Err(err) = host::exo_alloc_and_map_rootless(uva, perm_bits) {
                serial_println!(
                    "[RECLAIM] touch-register map failed uva=0x{:x} err={:?}",
                    uva,
                    err
                );
            } else {
                entry = query_pfn_and_perm(uva);
            }
        }
        if let Some((pfn, perm)) = entry {
            let tick = GLOBAL_TICK.fetch_add(1, AtomicOrdering::Relaxed);
            let _ = track_page_internal(uva, pfn, perm, true, tick);
            serial_println!("[RECLAIM] touch-register uva=0x{:x} pfn=0x{:x}", uva, pfn);
        } else {
            serial_println!("[RECLAIM] touch-register miss uva=0x{:x}", uva);
        }
    }
}

pub fn force_swap_out_range(base: usize, count: usize) {
    if count == 0 {
        return;
    }
    serial_println!(
        "[RECLAIM] force-swap start base=0x{:x} count={}",
        base,
        count
    );
    for i in 0..count {
        let uva = base + i * PAGE_SIZE;
        let Some((pfn, perm)) = query_pfn_and_perm(uva) else {
            serial_println!("[RECLAIM] force-swap miss uva=0x{:x}", uva);
            continue;
        };
        let token = swap::reserve_token();
        let mut snapshot = [0u8; PAGE_SIZE];
        unsafe {
            core::ptr::copy_nonoverlapping(uva as *const u8, snapshot.as_mut_ptr(), PAGE_SIZE);
        }
        if let Err(err) = swap::write_page(token, &snapshot, true, pfn) {
            serial_println!(
                "[RECLAIM] force-swap write failed uva=0x{:x} token=0x{:x} err={:?}",
                uva,
                token,
                err
            );
            continue;
        }
        if let Err(err) = host::sys_munmap(uva, PAGE_SIZE) {
            serial_println!(
                "[RECLAIM] force-swap munmap failed uva=0x{:x} err={:?}",
                uva,
                err
            );
            continue;
        }
        let tick = GLOBAL_TICK.fetch_add(1, AtomicOrdering::Relaxed);
        let page = TrackedPage {
            uva,
            pfn,
            perm,
            touch_count: 1,
            last_touch_tick: tick,
            ref_bit: true,
            dirty: false,
            swap_token: Some(token),
        };
        let mut tracker = TRACKER.lock();
        tracker.register(page);
        tracker.remember_swap(&page);
        serial_println!(
            "[RECLAIM] force-swap out uva=0x{:x} pfn=0x{:x} token=0x{:x}",
            uva,
            pfn,
            token
        );
    }
}

fn background_throttle_profile() -> QosProfileV1 {
    let available = libos_common::scheduler::default_affinity_mask();
    let primary = available & available.wrapping_neg();
    let mut non_primary = available;
    if primary != 0 {
        non_primary &= !primary;
    }
    let affinity_mask = if non_primary != 0 {
        non_primary
    } else if available != 0 {
        available
    } else {
        1
    };
    QosProfileV1 {
        class: QosClassV1::Background,
        latency_budget_ms: 80,
        affinity_mask,
        reservation_hint: None,
        reclaim_protect: false,
    }
}

fn telemetry_scheduler_ticks() -> u64 {
    libos_common::query_telemetry()
        .ok()
        .map(|t| t.scheduler_ticks)
        .unwrap_or(0)
}

fn is_schedulable_state(state: ProcStateV1) -> bool {
    matches!(
        state,
        ProcStateV1::Running | ProcStateV1::Runnable | ProcStateV1::Dormant
    )
}

fn oom_protected_pid(pid: u32, self_pid: u32) -> bool {
    if pid == 0 || pid == self_pid {
        return true;
    }
    pid <= spawn_policy::DIAGNOSTICSOS_PID
}

fn choose_pressure_victim_pid() -> Option<u32> {
    let self_pid = host::sys_getpid().unwrap_or(0);
    let mut header = libos_common::proc::ProcStatsSnapshotV1::default();
    let mut entries = [libos_common::proc::ProcStatEntryV1::default(); PROC_STATS_CAPACITY];
    let count = match libos_common::query_proc_stats(&mut header, &mut entries) {
        Ok(n) => n.min(entries.len()),
        Err(err) => {
            serial_println!("[RECLAIM][OOM] proc_stats unavailable err={:?}", err);
            return None;
        }
    };

    let mut chosen: Option<libos_common::proc::ProcStatEntryV1> = None;
    for entry in entries.iter().take(count) {
        if !is_schedulable_state(entry.state) {
            continue;
        }
        if oom_protected_pid(entry.pid, self_pid) {
            continue;
        }
        chosen = match chosen {
            None => Some(*entry),
            Some(current) => {
                let better = (entry.last_run_tick, entry.total_ticks, entry.pid)
                    < (current.last_run_tick, current.total_ticks, current.pid);
                if better { Some(*entry) } else { Some(current) }
            }
        };
    }
    chosen.map(|entry| entry.pid)
}

fn maybe_apply_qos_degrade(pid: u32) {
    let prev = LAST_QOS_DEGRADE_PID.load(AtomicOrdering::Relaxed) as u32;
    if prev == pid {
        return;
    }
    match libos_common::scheduler::apply_qos_profile(Some(pid), &background_throttle_profile()) {
        Ok(applied) => {
            LAST_QOS_DEGRADE_PID.store(pid as u64, AtomicOrdering::Relaxed);
            serial_println!(
                "[RECLAIM][OOM] qos degrade pid={} class={:?} mask=0x{:x} slice={} nice={} prio={}",
                pid,
                applied.class,
                applied.applied_affinity_mask,
                applied.base_timeslice_ticks,
                applied.nice,
                applied.priority
            );
        }
        Err(err) => {
            serial_println!(
                "[RECLAIM][OOM] qos degrade failed pid={} err={:?}",
                pid,
                err
            );
        }
    }
}

fn maybe_kill_pressure_victim(pid: u32) -> bool {
    let prev = LAST_OOM_KILL_PID.load(AtomicOrdering::Relaxed) as u32;
    if prev == pid {
        return false;
    }
    match host::exo_kill(pid) {
        Ok(()) => {
            LAST_OOM_KILL_PID.store(pid as u64, AtomicOrdering::Relaxed);
            serial_println!("[RECLAIM][OOM] kill pid={} reason=hard_pressure", pid);
            true
        }
        Err(err) => {
            serial_println!("[RECLAIM][OOM] kill failed pid={} err={:?}", pid, err);
            false
        }
    }
}

fn handle_unresolved_hard_pressure(session_id: u32, target_pages: u32, streak: u64, tick: u64) {
    if streak == 1 {
        if tick != 0 {
            HARD_PRESSURE_START_TICK.store(tick, AtomicOrdering::Relaxed);
            serial_println!(
                "[RECLAIM][settle] begin session={} target={} tick={}",
                session_id,
                target_pages,
                tick
            );
        }
    }
    serial_println!(
        "[RECLAIM] hard pressure unresolved session={} streak={} target={}",
        session_id,
        streak,
        target_pages
    );

    if streak >= HARD_PRESSURE_QOS_DEGRADE_THRESHOLD {
        if let Some(pid) = choose_pressure_victim_pid() {
            maybe_apply_qos_degrade(pid);
        } else {
            serial_println!("[RECLAIM][OOM] qos degrade skipped (victim none)");
        }
    }

    if streak >= HARD_PRESSURE_KILL_THRESHOLD {
        if let Some(pid) = choose_pressure_victim_pid() {
            let _ = maybe_kill_pressure_victim(pid);
        } else {
            serial_println!("[RECLAIM][OOM] kill skipped (victim none)");
        }
    }

    if streak >= HARD_PRESSURE_ABORT_THRESHOLD {
        serial_println!(
            "[RECLAIM][OOM] abort threshold exceeded session={} streak={} target={}",
            session_id,
            streak,
            target_pages
        );
        let _ = host::exo_abort();
    }
}

pub fn drive() {
    let req = match host::exo_reclaim_poll() {
        Ok(Some(r)) => r,
        Ok(None) => return,
        Err(err) => {
            serial_println!("[RECLAIM] poll failed: {:?}", err);
            return;
        }
    };

    let mut tracker = TRACKER.lock();
    if tracker.last_session_id != req.session_id {
        tracker.last_session_id = req.session_id;
        tracker.released_in_session = 0;
        tracker.hard_pressure = HardPressureRetries::new();
        HARD_PRESSURE_START_TICK.store(0, AtomicOrdering::Relaxed);
    }
    let mut released = 0u32;
    let target = req.target_pages.max(1);

    for _ in 0..target {
        if release_candidate(req.session_id, &mut tracker, req.pressure) {
            released = released.saturating_add(1);
        } else {
            break;
        }
    }

    let status_flags = if released == 0 {
        STATUS_DEFER
    } else if released < req.target_pages {
        STATUS_PARTIAL
    } else {
        0
    };

    LAST_PRESSURE.store(
        ((req.pressure as u64) << 32) | (req.target_pages as u64),
        AtomicOrdering::Relaxed,
    );

    let released_total = tracker.released_in_session;
    let released_global = tracker.total_released;
    let stalled = released == 0 && req.pressure >= PRESSURE_HARD;
    let report;
    if stalled {
        let tick = telemetry_scheduler_ticks();
        report = tracker.hard_pressure.observe(tick, req.deadline_usec);
        let streak = tracker.hard_pressure.streak;
        drop(tracker);
        if report {
            handle_unresolved_hard_pressure(req.session_id, req.target_pages, streak, tick);
        }
    } else {
        let prev_streak = core::mem::take(&mut tracker.hard_pressure).streak;
        drop(tracker);
        report = true;
        if prev_streak > 0 {
            let start_tick = HARD_PRESSURE_START_TICK.swap(0, AtomicOrdering::Relaxed);
            let now_tick = telemetry_scheduler_ticks();
            if start_tick != 0 && now_tick >= start_tick {
                let elapsed = now_tick.saturating_sub(start_tick);
                serial_println!(
                    "[RECLAIM][settle] done session={} elapsed_ticks={} prev_streak={} released={}",
                    req.session_id,
                    elapsed,
                    prev_streak,
                    released
                );
            } else {
                serial_println!(
                    "[RECLAIM][settle] done session={} elapsed_ticks=unknown prev_streak={} released={}",
                    req.session_id,
                    prev_streak,
                    released
                );
            }
        }
    }

    if let Err(err) = host::exo_reclaim_status(req.session_id, status_flags, released_total) {
        serial_println!("[RECLAIM] status update failed: {:?}", err);
    } else if report {
        serial_println!(
            "[RECLAIM] session={} released={} session_total={} total={} flags=0x{:x}",
            req.session_id,
            released,
            released_total,
            released_global,
            status_flags
        );
    }
}

pub fn stats() -> ReclaimStats {
    ReclaimStats {
        released_pages: RECLAIM_RELEASED_TOTAL.load(AtomicOrdering::Relaxed) as u32,
        swapped_pages: swapped_len() as u32,
    }
}

pub fn init_tracker() {
    let mut tracker = TRACKER.lock();
    tracker.ensure_capacity();
    serial_println!(
        "[RECLAIM] tracker init capacity={} tracked={}",
        tracker.pages.capacity(),
        tracker.pages.len()
    );
}

pub fn reset_state(reason: &'static str) {
    let mut tracker = TRACKER.lock();
    let tracked = tracker.pages.len();
    let swapped = tracker.swapped.len();
    tracker.pages.clear();
    tracker.index.clear();
    tracker.swapped.clear();
    tracker.hand = 0;
    tracker.total_registered = 0;
    tracker.total_released = 0;
    tracker.released_in_session = 0;
    tracker.last_session_id = 0;
    RECLAIM_RELEASED_TOTAL.store(0, AtomicOrdering::Relaxed);
    LAST_PRESSURE.store(0, AtomicOrdering::Relaxed);
    tracker.hard_pressure = HardPressureRetries::new();
    LAST_QOS_DEGRADE_PID.store(0, AtomicOrdering::Relaxed);
    LAST_OOM_KILL_PID.store(0, AtomicOrdering::Relaxed);
    HARD_PRESSURE_START_TICK.store(0, AtomicOrdering::Relaxed);
    serial_println!(
        "[RECLAIM] reset reason={} tracked={} swapped={}",
        reason,
        tracked,
        swapped
    );
}

pub fn swapped_len() -> usize {
    let tracker = TRACKER.lock();
    tracker.swapped.len()
}

pub fn peek_swapped_uva() -> Option<usize> {
    let tracker = TRACKER.lock();
    tracker.swapped.keys().next().copied()
}

pub fn try_swap_in_fault(addr: u64, error_code: u32) -> bool {
    if (error_code & 0x1) != 0 {
        return false;
    }
    let uva = (addr as usize) & !(PAGE_SIZE - 1);
    let swap_info = {
        let mut tracker = TRACKER.lock();
        tracker.take_swapped(uva)
    };
    let Some(info) = swap_info else {
        return false;
    };

    let cap_perm = perm_to_cap_perm(info.perm);
    if let Err(err) = host::exo_alloc_and_map_rootless(uva, cap_perm) {
        serial_println!("[RECLAIM] swap-in map failed uva=0x{:x} err={:?}", uva, err);
        let mut tracker = TRACKER.lock();
        tracker.restore_swap(uva, info);
        return false;
    }

    let buffer = match swap::read_page(info.token) {
        Ok(buf) => buf,
        Err(err) => {
            serial_println!(
                "[RECLAIM] swap-in read failed token=0x{:x} err={:?}",
                info.token,
                err
            );
            let _ = host::sys_munmap(uva, PAGE_SIZE);
            let mut tracker = TRACKER.lock();
            tracker.restore_swap(uva, info);
            return false;
        }
    };

    let copy_len = buffer.len().min(PAGE_SIZE);
    unsafe {
        ptr::copy_nonoverlapping(buffer.as_ptr(), uva as *mut u8, copy_len);
        if copy_len < PAGE_SIZE {
            ptr::write_bytes((uva + copy_len) as *mut u8, 0, PAGE_SIZE - copy_len);
        }
    }

    let Some((pfn, perm_actual)) = query_pfn_and_perm(uva) else {
        serial_println!("[RECLAIM] swap-in pte query failed uva=0x{:x}", uva);
        let _ = host::sys_munmap(uva, PAGE_SIZE);
        let mut tracker = TRACKER.lock();
        tracker.restore_swap(uva, info);
        return false;
    };

    let tick = GLOBAL_TICK.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tracker = TRACKER.lock();
    tracker.register(TrackedPage {
        uva,
        pfn,
        perm: perm_actual,
        touch_count: 1,
        last_touch_tick: tick,
        ref_bit: true,
        dirty: false,
        swap_token: Some(info.token),
    });
    serial_println!(
        "[RECLAIM] swap-in uva=0x{:x} pfn=0x{:x} token=0x{:x} len={}",
        uva,
        pfn,
        info.token,
        copy_len
    );
    true
}

fn perm_to_cap_perm(perm: Perm) -> libos_common::cap::Perm {
    let mut cap_perm = libos_common::cap::Perm::empty();
    if perm.contains(Perm::R) {
        cap_perm |= libos_common::cap::Perm::R;
    }
    if perm.contains(Perm::W) {
        cap_perm |= libos_common::cap::Perm::W;
    }
    if perm.contains(Perm::X) {
        cap_perm |= libos_common::cap::Perm::X;
    }
    cap_perm
}

fn compare_pages(a: &TrackedPage, b: &TrackedPage, pressure: u16) -> Ordering {
    let swapped_a = if a.swap_token.is_some() { 0 } else { 1 };
    let swapped_b = if b.swap_token.is_some() { 0 } else { 1 };
    if swapped_a != swapped_b {
        return swapped_a.cmp(&swapped_b);
    }

    let dirty_a = if a.dirty { 1 } else { 0 };
    let dirty_b = if b.dirty { 1 } else { 0 };
    if dirty_a != dirty_b {
        return dirty_a.cmp(&dirty_b);
    }

    let touch_cmp = a.touch_count.cmp(&b.touch_count);
    if touch_cmp != Ordering::Equal {
        return touch_cmp;
    }

    if pressure == PRESSURE_HARD {
        return a.last_touch_tick.cmp(&b.last_touch_tick);
    }

    a.last_touch_tick.cmp(&b.last_touch_tick)
}

#[cfg(test)]
mod pressure_retry_tests {
    use super::{HARD_PRESSURE_ABORT_THRESHOLD, HardPressureRetries};

    #[test]
    fn repeated_defer_keeps_initial_escalations_and_paces_subsequent_attempts() {
        let mut episode = HardPressureRetries::new();
        let attempts = (0..1_115_970)
            .filter(|_| episode.observe(1000, 150_000))
            .count();
        assert_eq!(attempts as u64, HARD_PRESSURE_ABORT_THRESHOLD);
        assert_eq!(episode.streak, 1_115_970);
        assert!(!episode.observe(1149, 150_000));
        assert!(episode.observe(1150, 150_000));
        assert!(!episode.observe(1150, 150_000));
        assert!(episode.observe(10, 150_000));
    }

    #[test]
    fn retries_continue_without_a_clock_and_reset_after_progress() {
        let mut episode = HardPressureRetries::new();
        for n in 1..=512 {
            assert_eq!(
                episode.observe(0, 150_000),
                n <= HARD_PRESSURE_ABORT_THRESHOLD || n % 256 == 0
            );
        }
        let finished = core::mem::take(&mut episode);
        assert_eq!(finished.streak, 512);
        assert!(episode.observe(900, 150_000));
        assert_eq!(episode.streak, 1);
    }
}
