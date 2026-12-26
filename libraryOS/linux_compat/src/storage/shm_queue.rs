extern crate alloc;

use crate::storage::arch::{flush_cache_range, log_header_after_init, queue_base, queue_perm};
use crate::storage_client;
use abi::storage::{
    STORAGE_QUEUE_MAGIC, STORAGE_QUEUE_MAX_IOV, STORAGE_QUEUE_STATUS_COMPLETED,
    STORAGE_QUEUE_STATUS_EMPTY, STORAGE_QUEUE_STATUS_READY, STORAGE_QUEUE_VERSION,
    StorageCompletion, StorageIov, StorageIpcRequestHeader, StorageQueueCap, StorageQueueDebugSlot,
    StorageQueueEntry, StorageQueueHeader,
};
use alloc::format;
use alloc::vec::Vec;
use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Rights};
use libos_common::flow_telemetry::{XchanDoorbellDecisionV1, XchanFlowTelemetryV1};
use libos_common::resid::ResId;
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor, DoorbellReason};
use libos_common::{Error, Result};
use spin::{Mutex, Once};

pub const STORAGE_IPC_QUEUE_PAGE_COUNT: usize = 3;
const PAGE_SIZE: usize = 4096;
const EXPECTED_ENTRY_COUNT: u32 = 64;

#[derive(Clone, Copy)]
struct QueueLayout {
    entry_offset: usize,
    entry_stride: usize,
    entry_count: u32,
}

static INIT_DONE: AtomicBool = AtomicBool::new(false);
static LAYOUT: Once<QueueLayout> = Once::new();
static BASE_PFN: Once<u32> = Once::new();
static REINIT_ATTEMPTS: AtomicU32 = AtomicU32::new(0);
#[cfg(target_arch = "aarch64")]
static QUEUE_CAPS: Once<[Capability; STORAGE_IPC_QUEUE_PAGE_COUNT]> = Once::new();

static DOORBELL_CAP: Mutex<Option<Capability>> = Mutex::new(None);
static DOORBELL_GOV: Mutex<DoorbellGovernor> = Mutex::new(DoorbellGovernor::new(
    libos_common::kxps_generated::CH_DISPLAY_TO_STORAGE.doorbell_governor,
));
static DOORBELL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(target_arch = "aarch64")]
static STORAGE_IPC_CACHE_MAINT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static STORAGE_IPC_POLL_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);

#[cfg(target_arch = "aarch64")]
fn cache_maint_range(ptr: *const u8, len: usize, op: u32) {
    use abi::cache::{CACHE_MAINT_FLUSH, CACHE_MAINT_FLUSH_INVALIDATE, CACHE_MAINT_INVALIDATE};

    if len == 0 {
        return;
    }
    if !matches!(
        op,
        CACHE_MAINT_FLUSH | CACHE_MAINT_INVALIDATE | CACHE_MAINT_FLUSH_INVALIDATE
    ) {
        return;
    }
    let Some(caps) = QUEUE_CAPS.get() else {
        return;
    };
    let base = queue_base();
    let start = ptr as usize;
    let end = start.saturating_add(len);
    let queue_bytes = STORAGE_IPC_QUEUE_PAGE_COUNT * PAGE_SIZE;
    if start < base || end > base.saturating_add(queue_bytes) {
        return;
    }
    let start_page = (start - base) / PAGE_SIZE;
    let end_page = (end.saturating_sub(1) - base) / PAGE_SIZE;
    for page_idx in start_page..=end_page {
        let Some(cap) = caps.get(page_idx) else {
            break;
        };
        let page_uva = base + page_idx * PAGE_SIZE;
        let ok_uva =
            crate::sys_exo_cache_maint(cap as *const _, page_uva as u64, PAGE_SIZE as u64, op)
                .is_ok();
        let ok_phys = crate::sys_exo_cache_maint(cap as *const _, 0, PAGE_SIZE as u64, op).is_ok();
        if !(ok_uva || ok_phys) {
            if !STORAGE_IPC_CACHE_MAINT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
                let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
                serial_println!(
                    "[FSDBG] storage cache_maint failed res=0x{:08x} uva=0x{:x} op=0x{:x}",
                    res_id,
                    page_uva,
                    op
                );
            }
            break;
        }
    }
}

#[cfg(not(target_arch = "aarch64"))]
fn cache_maint_range(_ptr: *const u8, _len: usize, _op: u32) {}

// xchan(flow_control) telemetry (v0): keep it lock-free and cheap.
static XCHAN_WRITES_TOTAL: AtomicU64 = AtomicU64::new(0);
static XCHAN_SIGNALS_ATTEMPTED: AtomicU64 = AtomicU64::new(0);
static XCHAN_SIGNALS_OK: AtomicU64 = AtomicU64::new(0);
static XCHAN_LAST_FILL_LEN: AtomicU32 = AtomicU32::new(0);
static XCHAN_LAST_CAPACITY: AtomicU32 = AtomicU32::new(0);
static XCHAN_LAST_FILL_PERMILLE: AtomicU32 = AtomicU32::new(0);
static XCHAN_LAST_DECISION: AtomicU32 = AtomicU32::new(0);

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + (align - 1)) & !(align - 1)
}

fn layout() -> QueueLayout {
    *LAYOUT.call_once(|| QueueLayout {
        entry_offset: align_up(
            size_of::<StorageQueueHeader>(),
            align_of::<StorageQueueEntry>(),
        ),
        entry_stride: size_of::<StorageQueueEntry>(),
        entry_count: EXPECTED_ENTRY_COUNT,
    })
}

fn header_ptr() -> *mut StorageQueueHeader {
    queue_base() as *mut StorageQueueHeader
}

fn entry_ptr(slot: usize, layout: QueueLayout) -> *mut StorageQueueEntry {
    (queue_base() + layout.entry_offset + slot * layout.entry_stride) as *mut StorageQueueEntry
}

fn init_header_if_needed(layout: QueueLayout) {
    let hdr = unsafe { &mut *header_ptr() };
    cache_maint_range(
        hdr as *const StorageQueueHeader as *const u8,
        size_of::<StorageQueueHeader>(),
        abi::cache::CACHE_MAINT_INVALIDATE,
    );
    fence(Ordering::Acquire);
    hdr.magic = STORAGE_QUEUE_MAGIC;
    hdr.version = STORAGE_QUEUE_VERSION;
    hdr.entry_count = layout.entry_count;
    hdr.entry_stride = layout.entry_stride as u32;
    hdr.head.store(0, Ordering::Release);
    hdr.tail.store(0, Ordering::Release);
    hdr.seq.store(0, Ordering::Release);
    // reserved0: producer ack_head (v0)
    hdr.reserved0.store(0, Ordering::Release);
    // reserved1: doorbell publish flag (0=none, 1=ready)
    hdr.reserved1.store(0, Ordering::Release);
    // reserved2/3: doorbell Capability (packed + mac)
    hdr.reserved2 = 0;
    hdr.reserved3 = 0;
    // reserved4: debug counters (iter/coop packed)
    hdr.reserved4 = 0;

    for slot in 0..layout.entry_count as usize {
        let entry = unsafe { &mut *entry_ptr(slot, layout) };
        entry
            .status
            .store(STORAGE_QUEUE_STATUS_EMPTY, Ordering::Release);
        entry.namespace_id = 0;
        entry.opcode = 0;
        entry.reserved = 0;
        entry.lba = 0;
        entry.block_count = 0;
        entry.iov_count = 0;
        entry.flags = 0;
        entry.user_token = 0;
        entry.seq_no = 0;
        for i in 0..STORAGE_QUEUE_MAX_IOV {
            entry.iov[i] = StorageIov {
                phys_addr: 0,
                len: 0,
                flags: 0,
            };
            entry.caps[i] = StorageQueueCap {
                res_id: 0,
                rights: 0,
                mac: 0,
            };
        }
    }
    unsafe {
        flush_cache_range(
            hdr as *const StorageQueueHeader as *const u8,
            size_of::<StorageQueueHeader>(),
        );
    }
}

fn ring_dist(tail: u32, head: u32, capacity: u32) -> u32 {
    if capacity == 0 {
        return 0;
    }
    let tail = tail % capacity;
    let head = head % capacity;
    if tail >= head {
        tail - head
    } else {
        capacity - (head - tail)
    }
}

pub fn xchan_flow_telemetry_snapshot() -> XchanFlowTelemetryV1 {
    let decision = match XCHAN_LAST_DECISION.load(Ordering::Relaxed) {
        1 => XchanDoorbellDecisionV1::SignalEmptyToNonEmpty,
        2 => XchanDoorbellDecisionV1::SignalThreshold,
        3 => XchanDoorbellDecisionV1::SignalMaxWrites,
        _ => XchanDoorbellDecisionV1::Noop,
    };
    XchanFlowTelemetryV1 {
        version: libos_common::flow_telemetry::XCHAN_FLOW_TELEMETRY_VERSION_V1,
        writes_total: XCHAN_WRITES_TOTAL.load(Ordering::Relaxed),
        signals_attempted: XCHAN_SIGNALS_ATTEMPTED.load(Ordering::Relaxed),
        signals_ok: XCHAN_SIGNALS_OK.load(Ordering::Relaxed),
        last_fill_len: XCHAN_LAST_FILL_LEN.load(Ordering::Relaxed),
        last_capacity: XCHAN_LAST_CAPACITY.load(Ordering::Relaxed),
        last_fill_permille: XCHAN_LAST_FILL_PERMILLE.load(Ordering::Relaxed),
        last_decision: decision,
    }
}

fn try_load_doorbell_cap() -> Option<Capability> {
    {
        let guard = DOORBELL_CAP.lock();
        if let Some(cap) = *guard {
            return Some(cap);
        }
    }
    if !INIT_DONE.load(Ordering::Acquire) {
        return None;
    }
    let hdr = unsafe { &*header_ptr() };
    if hdr.reserved1.load(Ordering::Acquire) == 0 {
        return None;
    }
    let packed = unsafe { core::ptr::read_volatile(&hdr.reserved2) };
    let mac = unsafe { core::ptr::read_volatile(&hdr.reserved3) };
    let res_id = (packed & 0xFFFF_FFFF) as u32;
    let rights = (packed >> 32) as u32;
    if res_id == 0 || mac == 0 || rights == 0 {
        return None;
    }
    let cap = Capability {
        res_id,
        rights,
        mac,
    };
    *DOORBELL_CAP.lock() = Some(cap);

    let ticket = DOORBELL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket == 0 {
        serial_println!(
            "[FSDBG] xchan storage doorbell cap loaded res=0x{:08x}",
            res_id
        );
    }
    Some(cap)
}

pub fn select_queue_pages_from_bootinfo(
    boot_info: *const BootInfo,
) -> Result<[Capability; STORAGE_IPC_QUEUE_PAGE_COUNT]> {
    let caps = bootinfo_cap_array(boot_info)?;

    // Queue pages are marked with Rights::X (only for ResId type=PHYS_PAGE).
    let mut found: Vec<(u32, Capability)> = Vec::new();
    for cap in caps.iter().copied() {
        let res = ResId::new(cap.res_id);
        if res.ty() != 0x0 {
            continue;
        }
        let rights = Rights::from_bits_truncate(cap.rights);
        if !rights.contains(Rights::X) {
            continue;
        }
        found.push((res.payload(), cap));
    }

    if found.len() < STORAGE_IPC_QUEUE_PAGE_COUNT {
        return Err(Error::NotFound);
    }

    found.sort_by_key(|(pfn, _)| *pfn);
    let window = STORAGE_IPC_QUEUE_PAGE_COUNT;
    if found.len() < window {
        return Err(Error::NotFound);
    }
    for start in 0..=found.len() - window {
        let base = found[start].0;
        let mut contiguous = true;
        for offset in 0..window {
            if found[start + offset].0 != base + offset as u32 {
                contiguous = false;
                break;
            }
        }
        if !contiguous {
            continue;
        }
        let mut caps_out = [Capability::default(); STORAGE_IPC_QUEUE_PAGE_COUNT];
        for offset in 0..window {
            caps_out[offset] = found[start + offset].1;
        }
        return Ok(caps_out);
    }

    Err(Error::NotFound)
}

fn bootinfo_cap_array(boot_info: *const BootInfo) -> Result<&'static [Capability]> {
    let boot_info =
        unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }.ok_or(Error::InvalidArgument)?;
    Ok(unsafe { boot_info.cap_array() })
}

pub fn init_from_bootinfo(boot_info: *const BootInfo) -> Result<()> {
    if INIT_DONE.load(Ordering::Acquire) {
        return Ok(());
    }
    let caps = select_queue_pages_from_bootinfo(boot_info)?;
    let layout = layout();

    for (idx, cap) in caps.iter().enumerate() {
        let vaddr = queue_base() + idx * PAGE_SIZE;
        crate::exo_page_map_rootless(cap, vaddr, queue_perm())?;
    }

    // publish base PFN for compatibility queries (queue_dma_info)
    let base_pfn = ResId::new(caps[0].res_id).payload();
    let _ = BASE_PFN.call_once(|| base_pfn);

    init_header_if_needed(layout);
    let hdr = unsafe { &*header_ptr() };
    log_header_after_init(hdr);
    #[cfg(target_arch = "aarch64")]
    let _ = QUEUE_CAPS.call_once(|| caps);
    cache_maint_range(
        hdr as *const StorageQueueHeader as *const u8,
        size_of::<StorageQueueHeader>(),
        abi::cache::CACHE_MAINT_FLUSH,
    );
    INIT_DONE.store(true, Ordering::Release);
    Ok(())
}

pub fn is_ready() -> bool {
    INIT_DONE.load(Ordering::Acquire)
}

pub fn queue_base_pfn() -> Option<u32> {
    if !INIT_DONE.load(Ordering::Acquire) {
        return None;
    }
    Some(*BASE_PFN.get().unwrap_or(&0))
}

pub fn query_base_pfn_from_bootinfo(boot_info: *const BootInfo) -> Result<u32> {
    let caps = select_queue_pages_from_bootinfo(boot_info)?;
    Ok(ResId::new(caps[0].res_id).payload())
}

pub fn submit_wire(req: *const u8, len: usize) -> Result<u64> {
    if !is_ready() {
        if INIT_DONE.load(Ordering::Acquire) {
            let attempts = REINIT_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
            if attempts < 2 {
                let layout = layout();
                init_header_if_needed(layout);
            }
        }
        if !is_ready() {
            let msg = format!(
                "[FSDBG] storage shm queue not ready init_done={} (header_unavailable)",
                INIT_DONE.load(Ordering::Acquire) as u8
            );
            storage_client::log_serial_unchecked(&[msg.as_bytes()]);
            return Err(Error::NotFound);
        }
    }
    if req.is_null() {
        return Err(Error::InvalidArgument);
    }
    let header_len = size_of::<StorageIpcRequestHeader>();
    if len < header_len {
        return Err(Error::InvalidArgument);
    }
    let hdr = read_submit_wire_header(req);
    let iov_count = (hdr.iov_count as usize).min(STORAGE_QUEUE_MAX_IOV);
    let iov_len = iov_count * size_of::<StorageIov>();
    let caps_len = if (hdr.reserved & abi::storage::STORAGE_IPC_FLAG_HAS_CAPS) != 0 {
        iov_count * size_of::<StorageQueueCap>()
    } else {
        0
    };
    if len < header_len + iov_len + caps_len {
        return Err(Error::InvalidArgument);
    }

    let layout = layout();
    let queue = unsafe { &mut *header_ptr() };
    let capacity = queue.entry_count.max(1);
    let ack_head = queue.reserved0.load(Ordering::Acquire) % capacity;
    let head_for_notify = queue.head.load(Ordering::Acquire) % capacity;
    let tail = queue.tail.load(Ordering::Acquire) % capacity;
    let next_tail = (tail + 1) % capacity;
    if next_tail == ack_head {
        return Err(Error::WouldBlock);
    }

    let slot = tail as usize;
    let entry = unsafe { &mut *entry_ptr(slot, layout) };
    if entry.status.load(Ordering::Acquire) != STORAGE_QUEUE_STATUS_EMPTY {
        return Err(Error::IOError);
    }

    let seq = queue.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    entry.namespace_id = hdr.namespace_id;
    entry.opcode = hdr.opcode;
    entry.reserved = 0;
    entry.lba = hdr.lba;
    entry.block_count = hdr.block_count;
    entry.iov_count = iov_count as u16;
    entry.flags = hdr.reserved;
    entry.user_token = hdr.user_token;
    entry.seq_no = seq;

    for idx in 0..STORAGE_QUEUE_MAX_IOV {
        if idx < iov_count {
            entry.iov[idx] = read_submit_wire_iov(req, header_len, idx);
            if caps_len > 0 {
                entry.caps[idx] = read_submit_wire_cap(req, header_len, iov_len, idx);
            } else {
                entry.caps[idx] = StorageQueueCap::default();
            }
        } else {
            entry.iov[idx] = StorageIov {
                phys_addr: 0,
                len: 0,
                flags: 0,
            };
            entry.caps[idx] = StorageQueueCap::default();
        }
    }

    unsafe {
        flush_cache_range(
            entry as *const StorageQueueEntry as *const u8,
            size_of::<StorageQueueEntry>(),
        );
    }
    cache_maint_range(
        entry as *const StorageQueueEntry as *const u8,
        size_of::<StorageQueueEntry>(),
        abi::cache::CACHE_MAINT_FLUSH,
    );
    fence(Ordering::Release);
    entry
        .status
        .store(STORAGE_QUEUE_STATUS_READY, Ordering::Release);
    fence(Ordering::Release);
    queue.tail.store(next_tail, Ordering::Release);
    unsafe {
        flush_cache_range(
            queue as *const StorageQueueHeader as *const u8,
            size_of::<StorageQueueHeader>(),
        );
    }
    cache_maint_range(
        queue as *const StorageQueueHeader as *const u8,
        size_of::<StorageQueueHeader>(),
        abi::cache::CACHE_MAINT_FLUSH,
    );

    XCHAN_WRITES_TOTAL.fetch_add(1, Ordering::Relaxed);
    let fill_after = ring_dist(next_tail, head_for_notify, capacity);
    XCHAN_LAST_FILL_LEN.store(fill_after, Ordering::Relaxed);
    XCHAN_LAST_CAPACITY.store(capacity, Ordering::Relaxed);
    let permille = (fill_after as u64)
        .saturating_mul(1000)
        .checked_div(capacity.max(1) as u64)
        .unwrap_or(0) as u32;
    XCHAN_LAST_FILL_PERMILLE.store(permille.min(1000), Ordering::Relaxed);

    // xchan doorbell governor (DisplayOS -> StorageOS). doorbell は wake-hint なので、
    // 未設定/失敗時は縮退（poll で進む）させる。
    if let Some(doorbell) = try_load_doorbell_cap() {
        let fill_before = ring_dist(tail, head_for_notify, capacity);
        let decision = {
            let mut gov = DOORBELL_GOV.lock();
            gov.on_write(fill_before, fill_after, capacity)
        };
        let decision_code = match decision {
            DoorbellDecision::Noop => 0,
            DoorbellDecision::Signal {
                reason: DoorbellReason::Refresh,
            } => 4,
            DoorbellDecision::Signal {
                reason: DoorbellReason::EmptyToNonEmpty,
            } => 1,
            DoorbellDecision::Signal {
                reason: DoorbellReason::Threshold,
            } => 2,
            DoorbellDecision::Signal {
                reason: DoorbellReason::MaxWrites,
            } => 3,
        };
        XCHAN_LAST_DECISION.store(decision_code, Ordering::Relaxed);
        if matches!(decision, DoorbellDecision::Signal { .. }) {
            XCHAN_SIGNALS_ATTEMPTED.fetch_add(1, Ordering::Relaxed);
            let ok = libos_common::eventtx::event_signal(&doorbell).is_ok();
            if ok {
                XCHAN_SIGNALS_OK.fetch_add(1, Ordering::Relaxed);
            }
            DOORBELL_GOV.lock().on_signal_result(ok);
            let ticket = DOORBELL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if ticket < 8 || ticket.is_power_of_two() {
                serial_println!(
                    "[FSDBG] xchan storage doorbell signal ok={} fill={}/{}",
                    ok as u8,
                    fill_after,
                    capacity
                );
            }
        }
    }

    Ok(seq)
}

fn read_submit_wire_header(req: *const u8) -> StorageIpcRequestHeader {
    unsafe { core::ptr::read_unaligned(req.cast::<StorageIpcRequestHeader>()) }
}

fn read_submit_wire_iov(req: *const u8, header_len: usize, idx: usize) -> StorageIov {
    let ptr = unsafe { req.add(header_len + idx * size_of::<StorageIov>()) };
    unsafe { core::ptr::read_unaligned(ptr.cast::<StorageIov>()) }
}

fn read_submit_wire_cap(
    req: *const u8,
    header_len: usize,
    iov_len: usize,
    idx: usize,
) -> StorageQueueCap {
    let ptr = unsafe { req.add(header_len + iov_len + idx * size_of::<StorageQueueCap>()) };
    unsafe { core::ptr::read_unaligned(ptr.cast::<StorageQueueCap>()) }
}

pub fn poll_completion(out: &mut StorageCompletion) -> Result<()> {
    if !is_ready() {
        return Err(Error::NotFound);
    }
    let layout = layout();
    let queue = unsafe { &mut *header_ptr() };
    let capacity = queue.entry_count.max(1);
    let mut ack_head = queue.reserved0.load(Ordering::Acquire) % capacity;
    let mut slot = ack_head as usize;
    let mut entry_ptr_raw = entry_ptr(slot, layout);
    unsafe {
        flush_cache_range(
            entry_ptr_raw as *const StorageQueueEntry as *const u8,
            size_of::<StorageQueueEntry>(),
        );
    }
    cache_maint_range(
        entry_ptr_raw as *const StorageQueueEntry as *const u8,
        size_of::<StorageQueueEntry>(),
        abi::cache::CACHE_MAINT_INVALIDATE,
    );
    let mut status = unsafe { (&*entry_ptr_raw).status.load(Ordering::Acquire) };
    #[cfg(target_arch = "aarch64")]
    cache_maint_range(
        queue as *const StorageQueueHeader as *const u8,
        size_of::<StorageQueueHeader>(),
        abi::cache::CACHE_MAINT_INVALIDATE,
    );
    let producer_head = queue.head.load(Ordering::Acquire) % capacity;
    if status != STORAGE_QUEUE_STATUS_COMPLETED && producer_head != ack_head {
        // ack_head がズレた場合は completed slot を探索して復旧する。
        let mut snapshot = [CompletionSlotSnapshot::default(); EXPECTED_ENTRY_COUNT as usize];
        snapshot[slot] = CompletionSlotSnapshot {
            status,
            seq_no: unsafe { (&*entry_ptr_raw).seq_no },
            user_token: unsafe { (&*entry_ptr_raw).user_token },
            flags: unsafe { (&*entry_ptr_raw).flags },
        };
        for step in 1..capacity {
            let probe_slot = ((ack_head + step) % capacity) as usize;
            let probe_ptr = entry_ptr(probe_slot, layout);
            unsafe {
                flush_cache_range(
                    probe_ptr as *const StorageQueueEntry as *const u8,
                    size_of::<StorageQueueEntry>(),
                );
            }
            cache_maint_range(
                probe_ptr as *const StorageQueueEntry as *const u8,
                size_of::<StorageQueueEntry>(),
                abi::cache::CACHE_MAINT_INVALIDATE,
            );
            let probe_status = unsafe { (&*probe_ptr).status.load(Ordering::Acquire) };
            snapshot[probe_slot] = CompletionSlotSnapshot {
                status: probe_status,
                seq_no: unsafe { (&*probe_ptr).seq_no },
                user_token: unsafe { (&*probe_ptr).user_token },
                flags: unsafe { (&*probe_ptr).flags },
            };
        }
        let recovered = recover_completed_slot_from_snapshot(ack_head, producer_head, &snapshot);
        if let Some(recovered_slot) = recovered {
            ack_head = recovered_slot;
            slot = ack_head as usize;
            entry_ptr_raw = entry_ptr(slot, layout);
            unsafe {
                flush_cache_range(
                    entry_ptr_raw as *const StorageQueueEntry as *const u8,
                    size_of::<StorageQueueEntry>(),
                );
            }
            cache_maint_range(
                entry_ptr_raw as *const StorageQueueEntry as *const u8,
                size_of::<StorageQueueEntry>(),
                abi::cache::CACHE_MAINT_INVALIDATE,
            );
            status = unsafe { (&*entry_ptr_raw).status.load(Ordering::Acquire) };
            if !STORAGE_IPC_POLL_FALLBACK_LOGGED.swap(true, Ordering::AcqRel) {
                let recovered_seq = unsafe { (&*entry_ptr_raw).seq_no };
                serial_println!(
                    "[FSDBG] storage poll_completion recovered head={} ack_head={} recovered_slot={} seq=0x{:016x}",
                    producer_head,
                    queue.reserved0.load(Ordering::Acquire) % capacity,
                    recovered_slot,
                    recovered_seq
                );
            }
        }
    }
    if status != STORAGE_QUEUE_STATUS_COMPLETED {
        // No completion available for the current ack_head.
        // Historically the kernel completion queue used `NotFound` here, and higher-level
        // code treats it as "no completion yet" (not an error).
        return Err(Error::NotFound);
    }

    let out_seq = unsafe { (&*entry_ptr_raw).seq_no };
    let out_token = unsafe { (&*entry_ptr_raw).user_token };
    let out_flags = unsafe { (&*entry_ptr_raw).flags };
    out.seq_no = out_seq;
    out.user_token = out_token;
    out.status = out_flags;
    out.reserved = 0;

    // ACK: producer clears the slot and advances ack_head.
    let entry = unsafe { &mut *entry_ptr_raw };
    entry.seq_no = 0;
    entry.user_token = 0;
    entry.flags = 0;
    entry.iov_count = 0;
    fence(Ordering::Release);
    entry
        .status
        .store(STORAGE_QUEUE_STATUS_EMPTY, Ordering::Release);
    fence(Ordering::Release);
    queue
        .reserved0
        .store((ack_head + 1) % capacity, Ordering::Release);
    unsafe {
        flush_cache_range(
            queue as *const StorageQueueHeader as *const u8,
            size_of::<StorageQueueHeader>(),
        );
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CompletionSlotSnapshot {
    status: u32,
    seq_no: u64,
    user_token: u64,
    flags: u16,
}

fn recover_completed_slot_from_snapshot(
    ack_head: u32,
    producer_head: u32,
    slots: &[CompletionSlotSnapshot],
) -> Option<u32> {
    let capacity = slots.len() as u32;
    if capacity == 0 || producer_head % capacity == ack_head % capacity {
        return None;
    }
    for step in 1..capacity {
        let probe_slot = (ack_head + step) % capacity;
        if slots[probe_slot as usize].status == STORAGE_QUEUE_STATUS_COMPLETED {
            return Some(probe_slot);
        }
    }
    None
}

fn find_matching_completed_slot_from_snapshot(
    ack_head: u32,
    target_seq: u64,
    slots: &[CompletionSlotSnapshot],
) -> Option<u32> {
    let capacity = slots.len() as u32;
    if capacity == 0 {
        return None;
    }
    for step in 0..capacity {
        let probe_slot = (ack_head + step) % capacity;
        let snapshot = slots[probe_slot as usize];
        if snapshot.status == STORAGE_QUEUE_STATUS_COMPLETED && snapshot.seq_no == target_seq {
            return Some(probe_slot);
        }
    }
    None
}

fn find_matching_completed_slot_from_kernel_debug(
    target_seq: u64,
    capacity: u32,
) -> Option<StorageQueueDebugSlot> {
    if target_seq == 0 || capacity == 0 {
        return None;
    }
    for idx in 0..capacity {
        let mut slot = StorageQueueDebugSlot::default();
        match crate::storage_queue_debug_slot(idx as u16, &mut slot) {
            Ok(()) => {
                if slot.slot_status == STORAGE_QUEUE_STATUS_COMPLETED && slot.slot_seq == target_seq
                {
                    return Some(slot);
                }
            }
            Err(err) => {
                if !STORAGE_IPC_POLL_FALLBACK_LOGGED.swap(true, Ordering::AcqRel) {
                    serial_println!(
                        "[FSDBG] storage poll_completion kernel_debug err idx={} seq=0x{:016x} err={:?}",
                        idx,
                        target_seq,
                        err
                    );
                }
                break;
            }
        }
    }
    None
}

pub fn poll_completion_for_seq(target_seq: u64, out: &mut StorageCompletion) -> Result<()> {
    if target_seq == 0 {
        return poll_completion(out);
    }
    if !is_ready() {
        return Err(Error::NotFound);
    }
    let layout = layout();
    let queue = unsafe { &mut *header_ptr() };
    let capacity = queue.entry_count.max(1);
    let ack_head = queue.reserved0.load(Ordering::Acquire) % capacity;
    let mut snapshot = [CompletionSlotSnapshot::default(); EXPECTED_ENTRY_COUNT as usize];

    for step in 0..capacity {
        let probe_slot = ((ack_head + step) % capacity) as usize;
        let probe_ptr = entry_ptr(probe_slot, layout);
        unsafe {
            flush_cache_range(
                probe_ptr as *const StorageQueueEntry as *const u8,
                size_of::<StorageQueueEntry>(),
            );
        }
        cache_maint_range(
            probe_ptr as *const StorageQueueEntry as *const u8,
            size_of::<StorageQueueEntry>(),
            abi::cache::CACHE_MAINT_INVALIDATE,
        );
        let entry = unsafe { &*probe_ptr };
        snapshot[probe_slot] = CompletionSlotSnapshot {
            status: entry.status.load(Ordering::Acquire),
            seq_no: entry.seq_no,
            user_token: entry.user_token,
            flags: entry.flags,
        };
    }

    let Some(matched_slot) = find_matching_completed_slot_from_snapshot(
        ack_head,
        target_seq,
        &snapshot[..capacity as usize],
    )
    .or_else(|| {
        let slot = find_matching_completed_slot_from_kernel_debug(target_seq, capacity)?;
        if !STORAGE_IPC_POLL_FALLBACK_LOGGED.swap(true, Ordering::AcqRel) {
            serial_println!(
                "[FSDBG] storage poll_completion kernel_debug matched ack_head={} slot={} seq=0x{:016x} tail={} head={}",
                ack_head,
                slot.slot_index,
                slot.slot_seq,
                slot.tail,
                slot.head
            );
        }
        Some(slot.slot_index as u32 % capacity)
    }) else {
        return Err(Error::NotFound);
    };

    let entry_ptr_raw = entry_ptr(matched_slot as usize, layout);
    unsafe {
        flush_cache_range(
            entry_ptr_raw as *const StorageQueueEntry as *const u8,
            size_of::<StorageQueueEntry>(),
        );
    }
    cache_maint_range(
        entry_ptr_raw as *const StorageQueueEntry as *const u8,
        size_of::<StorageQueueEntry>(),
        abi::cache::CACHE_MAINT_INVALIDATE,
    );
    let entry = unsafe { &*entry_ptr_raw };
    let matched_snapshot = snapshot[matched_slot as usize];
    out.seq_no = if entry.seq_no != 0 {
        entry.seq_no
    } else {
        matched_snapshot.seq_no
    };
    out.user_token = if entry.user_token != 0 {
        entry.user_token
    } else {
        matched_snapshot.user_token
    };
    out.status = entry.flags;
    out.reserved = 0;

    let entry = unsafe { &mut *entry_ptr_raw };
    entry.seq_no = 0;
    entry.user_token = 0;
    entry.flags = 0;
    entry.iov_count = 0;
    fence(Ordering::Release);
    entry
        .status
        .store(STORAGE_QUEUE_STATUS_EMPTY, Ordering::Release);
    fence(Ordering::Release);

    if matched_slot == ack_head {
        queue
            .reserved0
            .store((ack_head + 1) % capacity, Ordering::Release);
        unsafe {
            flush_cache_range(
                queue as *const StorageQueueHeader as *const u8,
                size_of::<StorageQueueHeader>(),
            );
        }
    } else if !STORAGE_IPC_POLL_FALLBACK_LOGGED.swap(true, Ordering::AcqRel) {
        serial_println!(
            "[FSDBG] storage poll_completion seq_match ack_head={} matched_slot={} seq=0x{:016x}",
            ack_head,
            matched_slot,
            target_seq
        );
    }

    Ok(())
}

pub fn debug_slot(slot_index: u16, out: &mut StorageQueueDebugSlot) -> Result<()> {
    if !is_ready() {
        return Err(Error::NotFound);
    }
    let layout = layout();
    let header = unsafe { &*header_ptr() };
    let capacity = header.entry_count.max(1);
    let slot = (slot_index as u32 % capacity) as usize;
    let entry = unsafe { &*entry_ptr(slot, layout) };

    out.head = header.head.load(Ordering::Acquire);
    out.tail = header.tail.load(Ordering::Acquire);
    out.seq = header.seq.load(Ordering::Acquire);
    out.slot_index = slot_index;
    out.reserved = 0;
    out.slot_status = entry.status.load(Ordering::Acquire);
    out.slot_seq = entry.seq_no;
    out.slot_user_token = entry.user_token;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_completed_slot_skips_pending_ack_head_without_force_complete() {
        let slots = [
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_EMPTY,
                seq_no: 0,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_READY,
                seq_no: 0x8b3,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_READY,
                seq_no: 0x8b4,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_EMPTY,
                seq_no: 0,
                user_token: 0,
                flags: 0,
            },
        ];

        assert_eq!(recover_completed_slot_from_snapshot(1, 3, &slots), None);
    }

    #[test]
    fn recover_completed_slot_finds_first_completed_slot_after_ack_head() {
        let slots = [
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_EMPTY,
                seq_no: 0,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_READY,
                seq_no: 0x8b3,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x8b4,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x8b5,
                user_token: 0,
                flags: 0,
            },
        ];

        assert_eq!(recover_completed_slot_from_snapshot(1, 3, &slots), Some(2));
    }

    #[test]
    fn recover_completed_slot_wraps_ring() {
        let slots = [
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x91,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_EMPTY,
                seq_no: 0,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_READY,
                seq_no: 0x8f,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_READY,
                seq_no: 0x90,
                user_token: 0,
                flags: 0,
            },
        ];

        assert_eq!(recover_completed_slot_from_snapshot(2, 1, &slots), Some(0));
    }

    #[test]
    fn find_matching_completed_slot_ignores_foreign_completed_slots() {
        let slots = [
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x51,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x52,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_COMPLETED,
                seq_no: 0x53,
                user_token: 0,
                flags: 0,
            },
            CompletionSlotSnapshot {
                status: STORAGE_QUEUE_STATUS_EMPTY,
                seq_no: 0,
                user_token: 0,
                flags: 0,
            },
        ];

        assert_eq!(
            find_matching_completed_slot_from_snapshot(0, 0x52, &slots),
            Some(1)
        );
        assert_eq!(
            find_matching_completed_slot_from_snapshot(0, 0x99, &slots),
            None
        );
    }

    #[test]
    fn find_matching_completed_slot_from_kernel_debug_rejects_zero_seq() {
        assert_eq!(find_matching_completed_slot_from_kernel_debug(0, 64), None);
        assert_eq!(
            find_matching_completed_slot_from_kernel_debug(0x10, 0),
            None
        );
    }
}
