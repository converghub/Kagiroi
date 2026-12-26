extern crate alloc;

use crate::net::arch::{
    V1_SLOT_UVA_STRIDE, maybe_log_ring_map_perm, next_req_id, request_base, request_v1_base,
    response_base, response_v1_base,
};
use abi::bootchk::{BootchkRingError, BootchkRingMeta};
#[cfg(target_arch = "aarch64")]
use abi::cache::{CACHE_MAINT_FLUSH_INVALIDATE, CACHE_MAINT_INVALIDATE};
use abi::errno::{EACCES, EAGAIN, EINVAL, ENOENT, EPERM};
use abi::net::{
    NET_SOCK_MAX_PAYLOAD, NET_SOCK_RING_MAGIC, NET_SOCK_RING_VERSION, NET_SOCK_RING_VERSION_V1,
    NET_SOCK_STATUS_EMPTY, NET_SOCK_STATUS_READY, NetCfgV1, NetCfgV2, NetDnsOverrideV1,
    NetQueueHealthV1, NetSockOpcode, NetSockRingHeader, NetSockRingHeaderV1, NetSockRpcEntry,
};
use alloc::vec::Vec;
use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::resid::ResId;
use libos_common::telemetry_ring as diag_ring;
#[cfg(not(test))]
use libos_common::xchan::DoorbellReason;
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor};
use libos_common::{Error, Result};
use spin::{Mutex, Once};

const DISPLAYOS_PID: u32 = 2;
const NETWORKOS_PID: u32 = 4;

pub const NET_XCHAN_PAGES_PER_RING: usize = abi::net::NET_XCHAN_V1_PAGES_PER_RING;
pub const NET_XCHAN_TOTAL_PAGES: usize = NET_XCHAN_PAGES_PER_RING * 2;
pub const NET_XCHAN_V1_PAGES_PER_SLOT: usize = abi::net::NET_XCHAN_V1_PAGES_PER_SLOT;
pub const NET_XCHAN_RING_BYTES: usize = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
pub const NET_XCHAN_V1_SLOT_BYTES: usize = NET_XCHAN_V1_PAGES_PER_SLOT * PAGE_SIZE;
pub const NET_XCHAN_V1_MAX_INFLIGHT: u32 = EXPECTED_ENTRY_COUNT;

const PAGE_SIZE: usize = 4096;

// Request/response ring UVAs are arch-specific (net::arch).

const EXPECTED_ENTRY_COUNT: u32 = 8;
const NET_SOCK_V1_CANARY_HEADER: u64 = 0x4E53_5631_4844_5231; // "NSV1HDR1"
const NET_SOCK_V1_CANARY_TAIL: u64 = 0x4E53_5631_544C_3130; // "NSV1TL10"
const NET_SOCK_V1_CORRUPT_MODE: Option<&'static str> = option_env!("KAGIROI_NETSOCK_V1_CORRUPT");
const NET_SOCK_DEBUG_TRACE: bool = option_env!("KAGIROI_NET_DEBUG_RING_WATCH").is_some();
static NET_SOCK_RPC_REQ_ID_SEQ: AtomicU64 = AtomicU64::new(0);
static NET_SOCK_RPC_TRACE_ID_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
struct RingLayout {
    entry_offset: usize,
    entry_stride: usize,
    entry_count: u32,
}

fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + (align - 1)) & !(align - 1)
}

fn layout() -> RingLayout {
    *LAYOUT.call_once(|| {
        let entry_offset = align_up(
            size_of::<NetSockRingHeader>(),
            align_of::<NetSockRpcEntry>(),
        );
        let entry_stride = size_of::<NetSockRpcEntry>();
        let entry_count = EXPECTED_ENTRY_COUNT;
        debug_assert!(
            entry_offset + entry_stride.saturating_mul(entry_count as usize)
                <= NET_XCHAN_PAGES_PER_RING * PAGE_SIZE
        );
        RingLayout {
            entry_offset,
            entry_stride,
            entry_count,
        }
    })
}

fn layout_v1() -> RingLayout {
    *LAYOUT_V1.call_once(|| {
        let entry_offset = align_up(
            size_of::<NetSockRingHeaderV1>(),
            align_of::<NetSockRpcEntry>(),
        );
        let entry_stride = size_of::<NetSockRpcEntry>();
        let entry_count = EXPECTED_ENTRY_COUNT;
        debug_assert!(
            entry_offset + entry_stride.saturating_mul(entry_count as usize)
                <= NET_XCHAN_PAGES_PER_RING * PAGE_SIZE
        );
        RingLayout {
            entry_offset,
            entry_stride,
            entry_count,
        }
    })
}

#[inline(always)]
fn v1_ring_perm() -> Perm {
    #[cfg(target_arch = "aarch64")]
    {
        if NET_SOCK_V1_MAP_UC {
            return Perm::R | Perm::W | Perm::UC;
        }
    }
    Perm::R | Perm::W
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn v1_u32_load(value: &AtomicU32, order: Ordering) -> u32 {
    if NET_SOCK_V1_MAP_UC {
        let v = unsafe { core::ptr::read_volatile(value.as_ptr()) };
        match order {
            Ordering::Acquire | Ordering::AcqRel | Ordering::SeqCst => fence(Ordering::Acquire),
            _ => {}
        }
        v
    } else {
        value.load(order)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub fn v1_u32_load(value: &AtomicU32, order: Ordering) -> u32 {
    value.load(order)
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn v1_u32_store(value: &AtomicU32, new: u32, order: Ordering) {
    if NET_SOCK_V1_MAP_UC {
        match order {
            Ordering::Release | Ordering::AcqRel | Ordering::SeqCst => fence(Ordering::Release),
            _ => {}
        }
        unsafe { core::ptr::write_volatile(value.as_ptr(), new) }
        if matches!(order, Ordering::SeqCst) {
            fence(Ordering::SeqCst);
        }
    } else {
        value.store(new, order)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub fn v1_u32_store(value: &AtomicU32, new: u32, order: Ordering) {
    value.store(new, order)
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn v1_u64_load(value: &AtomicU64, order: Ordering) -> u64 {
    if NET_SOCK_V1_MAP_UC {
        let v = unsafe { core::ptr::read_volatile(value.as_ptr()) };
        match order {
            Ordering::Acquire | Ordering::AcqRel | Ordering::SeqCst => fence(Ordering::Acquire),
            _ => {}
        }
        v
    } else {
        value.load(order)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub fn v1_u64_load(value: &AtomicU64, order: Ordering) -> u64 {
    value.load(order)
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
pub fn v1_u64_store(value: &AtomicU64, new: u64, order: Ordering) {
    if NET_SOCK_V1_MAP_UC {
        match order {
            Ordering::Release | Ordering::AcqRel | Ordering::SeqCst => fence(Ordering::Release),
            _ => {}
        }
        unsafe { core::ptr::write_volatile(value.as_ptr(), new) }
        if matches!(order, Ordering::SeqCst) {
            fence(Ordering::SeqCst);
        }
    } else {
        value.store(new, order)
    }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub fn v1_u64_store(value: &AtomicU64, new: u64, order: Ordering) {
    value.store(new, order)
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

fn cap_res_id(cap: &Capability) -> u32 {
    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) }
}

fn cap_rights(cap: &Capability) -> u32 {
    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)) }
}

fn cap_mac(cap: &Capability) -> u64 {
    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.mac)) }
}

fn pack_cap(cap: &Capability) -> (u64, u64) {
    let res_id = cap_res_id(cap);
    let rights = cap_rights(cap);
    let mac = cap_mac(cap);
    let packed = (res_id as u64) | ((rights as u64) << 32);
    (packed, mac)
}

fn unpack_cap(packed: u64, mac: u64) -> Option<Capability> {
    let res_id = (packed & 0xFFFF_FFFF) as u32;
    let rights = (packed >> 32) as u32;
    if res_id == 0 || rights == 0 || mac == 0 {
        return None;
    }
    Some(Capability {
        res_id,
        rights,
        mac,
    })
}

fn unpack_optional_cap_v1(ready: u32, packed: u64, mac: u64) -> Result<Option<Capability>> {
    if ready == 0 {
        return Ok(None);
    }
    Ok(Some(unpack_cap(packed, mac).ok_or(Error::IOError)?))
}

fn same_eventtx_cap(lhs: &Capability, rhs: &Capability) -> bool {
    libos_common::eventtx::event_id_of(lhs) == libos_common::eventtx::event_id_of(rhs)
}

fn ensure_v1_doorbells_distinct(
    response: Option<&Capability>,
    heartbeat: Option<&Capability>,
) -> Result<()> {
    if let (Some(response), Some(heartbeat)) = (response, heartbeat) {
        if same_eventtx_cap(response, heartbeat) {
            return Err(Error::IOError);
        }
    }
    Ok(())
}

fn ensure_v1_doorbell_distinct_from_live_lane(
    candidate: Option<&Capability>,
    live_cache: &Mutex<Option<Capability>>,
    live_event_id: &AtomicU32,
) -> Result<()> {
    let Some(candidate) = candidate else {
        return Ok(());
    };
    if let Some(live_cap) = *live_cache.lock() {
        if same_eventtx_cap(candidate, &live_cap) {
            return Err(Error::IOError);
        }
    }
    let live_event_id = live_event_id.load(Ordering::Acquire);
    if live_event_id != 0 && libos_common::eventtx::event_id_of(candidate) == live_event_id {
        return Err(Error::IOError);
    }
    Ok(())
}

fn ensure_v1_doorbells_do_not_alias_live_cross_lane(
    response: Option<&Capability>,
    heartbeat: Option<&Capability>,
) -> Result<()> {
    ensure_v1_doorbells_distinct(response, heartbeat)?;
    ensure_v1_doorbell_distinct_from_live_lane(
        response,
        &HEARTBEAT_DOORBELL_CAP_V1,
        &HEARTBEAT_DOORBELL_EVENT_ID_V1,
    )?;
    ensure_v1_doorbell_distinct_from_live_lane(
        heartbeat,
        &RESP_DOORBELL_CAP_V1,
        &RESP_DOORBELL_EVENT_ID_V1,
    )?;
    Ok(())
}

fn req_header_ptr() -> *mut NetSockRingHeader {
    request_base() as *mut NetSockRingHeader
}

fn resp_header_ptr() -> *mut NetSockRingHeader {
    response_base() as *mut NetSockRingHeader
}

pub fn req_base_uva_v1(slot: usize) -> usize {
    request_v1_base() + slot.saturating_mul(V1_SLOT_UVA_STRIDE)
}

pub fn resp_base_uva_v1(slot: usize) -> usize {
    response_v1_base() + slot.saturating_mul(V1_SLOT_UVA_STRIDE)
}

fn req_header_ptr_v1(base_uva: usize) -> *mut NetSockRingHeaderV1 {
    base_uva as *mut NetSockRingHeaderV1
}

fn resp_header_ptr_v1(base_uva: usize) -> *mut NetSockRingHeaderV1 {
    base_uva as *mut NetSockRingHeaderV1
}

fn ring_entry_ptr_v1(base_uva: usize, slot: usize, layout: RingLayout) -> *mut NetSockRpcEntry {
    (base_uva + layout.entry_offset + slot * layout.entry_stride) as *mut NetSockRpcEntry
}

#[cfg(target_arch = "aarch64")]
fn v1_slot_from_base(base_uva: usize) -> Option<(usize, bool)> {
    if base_uva >= request_v1_base() {
        let delta = base_uva - request_v1_base();
        if delta.is_multiple_of(V1_SLOT_UVA_STRIDE) {
            return Some((delta / V1_SLOT_UVA_STRIDE, false));
        }
    }
    if base_uva >= response_v1_base() {
        let delta = base_uva - response_v1_base();
        if delta.is_multiple_of(V1_SLOT_UVA_STRIDE) {
            return Some((delta / V1_SLOT_UVA_STRIDE, true));
        }
    }
    None
}

#[cfg(target_arch = "aarch64")]
fn cache_maint_v1_ring_range(
    slot_index: usize,
    is_resp: bool,
    base_uva: usize,
    start: usize,
    len: usize,
    op: u32,
) {
    if cfg!(test) {
        return;
    }
    if !NET_SOCK_V1_CACHE_MAINT {
        return;
    }
    if len == 0 || slot_index >= NET_XCHAN_V1_CACHE_SLOTS {
        return;
    }
    let caps = if is_resp {
        NET_XCHAN_V1_RESP_CAP_CACHE.lock()[slot_index]
    } else {
        NET_XCHAN_V1_REQ_CAP_CACHE.lock()[slot_index]
    };
    let Some(caps) = caps else {
        return;
    };
    let ring_bytes = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
    let start = start.min(ring_bytes);
    let end = start.saturating_add(len).min(ring_bytes);
    if end <= start {
        return;
    }
    let start_page = start / PAGE_SIZE;
    let end_page = (end.saturating_sub(1)) / PAGE_SIZE;
    let page_count = end_page.saturating_sub(start_page).saturating_add(1);
    for (idx, cap) in caps.iter().skip(start_page).take(page_count).enumerate() {
        let page_uva = base_uva + (start_page + idx) * PAGE_SIZE;
        // Maintain both UVA and direct-map aliases to avoid stale WB lines.
        let ok_uva =
            crate::sys_exo_cache_maint(cap as *const _, page_uva as u64, PAGE_SIZE as u64, op)
                .is_ok();
        let ok_phys = crate::sys_exo_cache_maint(cap as *const _, 0, PAGE_SIZE as u64, op).is_ok();
        if NET_SOCK_DEBUG_TRACE
            && is_resp
            && op == CACHE_MAINT_INVALIDATE
            && !NET_SOCK_CACHE_MAINT_TRACE_LOGGED.swap(true, Ordering::AcqRel)
        {
            let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
            serial_println!(
                "[NET][sock][dbg] v1 cache_maint trace slot={} op=0x{:x} uva=0x{:x} ok_uva={} ok_phys={} res=0x{:08x}",
                slot_index,
                op,
                page_uva,
                ok_uva as u8,
                ok_phys as u8,
                res_id
            );
        }
        if !(ok_uva || ok_phys) {
            if !NET_SOCK_CACHE_MAINT_FAIL_LOGGED.swap(true, Ordering::AcqRel) {
                let res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)) };
                serial_println!(
                    "[NET][sock] cache_maint failed res=0x{:08x} uva=0x{:x} op=0x{:x}",
                    res_id,
                    page_uva,
                    op
                );
            }
            break;
        }
    }
}

#[cfg(target_arch = "aarch64")]
fn maybe_cache_maint_v1_range(base_uva: usize, start: usize, len: usize, op: u32) {
    if let Some((slot_index, is_resp)) = v1_slot_from_base(base_uva) {
        cache_maint_v1_ring_range(slot_index, is_resp, base_uva, start, len, op);
    }
}

#[cfg(target_arch = "aarch64")]
#[inline(always)]
fn v1_dsb_sy() {
    unsafe { core::arch::asm!("dsb sy", options(nostack, preserves_flags)) }
}

#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
fn v1_dsb_sy() {}

fn v1_tail_canary_ptr(base_uva: usize, layout: RingLayout) -> Option<*mut u64> {
    let ring_bytes = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
    let entry_end = layout.entry_offset.saturating_add(
        layout
            .entry_stride
            .saturating_mul(layout.entry_count as usize),
    );
    let tail_off = ring_bytes.saturating_sub(core::mem::size_of::<u64>());
    if tail_off < entry_end || tail_off >= ring_bytes {
        return None;
    }
    Some((base_uva + tail_off) as *mut u64)
}

fn write_v1_canaries(base_uva: usize, layout: RingLayout) {
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeaderV1) };
    hdr.reserved1 = NET_SOCK_V1_CANARY_HEADER;
    if let Some(ptr) = v1_tail_canary_ptr(base_uva, layout) {
        unsafe {
            core::ptr::write_volatile(ptr, NET_SOCK_V1_CANARY_TAIL);
        }
    }
}

#[derive(Clone, Copy)]
struct V1CanarySnapshot {
    hdr: u64,
    tail: u64,
    tail_valid: bool,
}

fn check_v1_canaries(hdr: &NetSockRingHeaderV1, layout: RingLayout) -> (bool, V1CanarySnapshot) {
    let hdr_val = hdr.reserved1;
    let base_uva = hdr as *const _ as usize;
    let (tail_val, tail_valid) = if let Some(ptr) = v1_tail_canary_ptr(base_uva, layout) {
        let val = unsafe { core::ptr::read_volatile(ptr) };
        (val, true)
    } else {
        (0, false)
    };
    let ok = if hdr_val != NET_SOCK_V1_CANARY_HEADER {
        false
    } else if tail_valid {
        tail_val == NET_SOCK_V1_CANARY_TAIL
    } else {
        true
    };
    (
        ok,
        V1CanarySnapshot {
            hdr: hdr_val,
            tail: tail_val,
            tail_valid,
        },
    )
}

fn status_valid(status: u32) -> bool {
    status == NET_SOCK_STATUS_EMPTY || status == NET_SOCK_STATUS_READY
}

fn bootchk_v1_ring(base_uva: usize, layout: RingLayout, id: &'static str) {
    let hdr = unsafe { &*(base_uva as *const NetSockRingHeaderV1) };
    let latch = v1_u32_load(&hdr.reserved0, Ordering::Acquire);
    let (canary_ok, canary) = check_v1_canaries(hdr, layout);
    let head_raw = v1_u32_load(&hdr.head, Ordering::Acquire);
    let tail_raw = v1_u32_load(&hdr.tail, Ordering::Acquire);
    let mut head = head_raw;
    let mut tail = tail_raw;
    let mut head_status = 0;
    let mut tail_status = 0;

    let mut reason: Option<&'static str> = None;
    if latch != 1 {
        reason = Some("latch");
    } else if hdr.magic != NET_SOCK_RING_MAGIC
        || hdr.version != NET_SOCK_RING_VERSION_V1
        || hdr.entry_count != layout.entry_count
        || hdr.entry_stride != layout.entry_stride as u32
    {
        reason = Some("header");
    } else if !canary_ok {
        reason = Some("canary");
    } else {
        let capacity = hdr.entry_count.max(1);
        head = head_raw % capacity;
        tail = tail_raw % capacity;
        let head_entry = unsafe { &*ring_entry_ptr_v1(base_uva, head as usize, layout) };
        let tail_entry = unsafe { &*ring_entry_ptr_v1(base_uva, tail as usize, layout) };
        head_status = v1_u32_load(&head_entry.status, Ordering::Acquire);
        tail_status = v1_u32_load(&tail_entry.status, Ordering::Acquire);
        if !status_valid(head_status) || !status_valid(tail_status) {
            reason = Some("entry_status");
        }
    }

    if let Some(reason) = reason {
        let meta = BootchkRingMeta {
            base_uva: base_uva as u64,
            base_kva: 0,
            magic: hdr.magic as u64,
            version: hdr.version,
            entry_count: hdr.entry_count,
            stride: hdr.entry_stride,
            head,
            tail,
            seq: v1_u64_load(&hdr.seq, Ordering::Acquire),
            latch,
            canary_hdr: canary.hdr,
            canary_tail: if canary.tail_valid { canary.tail } else { 0 },
            owner_pid: v1_u32_load(&hdr.client_pid, Ordering::Acquire),
            expected_magic: NET_SOCK_RING_MAGIC as u64,
            expected_version: NET_SOCK_RING_VERSION_V1,
            expected_count: layout.entry_count,
            expected_stride: layout.entry_stride as u32,
            head_status,
            tail_status,
        };
        serial_println!("{}", BootchkRingError { id, reason, meta });
        let _ = crate::exo_abort();
        loop {
            core::hint::spin_loop();
        }
    }
}

fn debug_v1_canary_snapshot(base_uva: usize, layout: RingLayout) -> NetSockCanarySnapshotV1 {
    let hdr = unsafe { &*(base_uva as *const NetSockRingHeaderV1) };
    let (_, snap) = check_v1_canaries(hdr, layout);
    NetSockCanarySnapshotV1 {
        hdr: snap.hdr,
        tail: snap.tail,
        tail_valid: snap.tail_valid,
        expect_hdr: NET_SOCK_V1_CANARY_HEADER,
        expect_tail: NET_SOCK_V1_CANARY_TAIL,
    }
}

fn maybe_corrupt_v1_ring(base_uva: usize, layout: RingLayout) {
    let Some(mode) = NET_SOCK_V1_CORRUPT_MODE else {
        return;
    };
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeaderV1) };
    match mode {
        "header" => {
            hdr.magic ^= 0x1;
        }
        "tail" => {
            if let Some(ptr) = v1_tail_canary_ptr(base_uva, layout) {
                unsafe {
                    core::ptr::write_volatile(ptr, 0);
                }
            }
        }
        "both" => {
            hdr.magic ^= 0x1;
            if let Some(ptr) = v1_tail_canary_ptr(base_uva, layout) {
                unsafe {
                    core::ptr::write_volatile(ptr, 0);
                }
            }
        }
        _ => {}
    }
    if !NET_SOCK_V1_CORRUPT_LOGGED.swap(true, Ordering::AcqRel) {
        serial_println!("[NET][sock][WARN] v1 ring corrupt enabled mode={}", mode);
    }
}

static LAYOUT: Once<RingLayout> = Once::new();
static LAYOUT_V1: Once<RingLayout> = Once::new();

static CLIENT_INIT_DONE: AtomicBool = AtomicBool::new(false);
static SERVER_INIT_LOGGED: AtomicBool = AtomicBool::new(false);

// Producer-side doorbell (DisplayOS -> NetworkOS) loaded from req ring header.
static REQ_DOORBELL_CAP: Mutex<Option<Capability>> = Mutex::new(None);
static REQ_DOORBELL_GOV: Mutex<DoorbellGovernor> = Mutex::new(DoorbellGovernor::new(
    libos_common::kxps_generated::CH_DISPLAY_TO_NETWORK.doorbell_governor,
));
static REQ_DOORBELL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

// Producer-side doorbell (NetworkOS -> DisplayOS) loaded from resp ring header.
static RESP_DOORBELL_CAP: Mutex<Option<Capability>> = Mutex::new(None);
static RESP_DOORBELL_GOV: Mutex<DoorbellGovernor> = Mutex::new(DoorbellGovernor::new(
    libos_common::kxps_generated::CH_NETWORK_TO_DISPLAY.doorbell_governor,
));
static RESP_DOORBELL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClientPending {
    Bind {
        req_id: u64,
        port: u16,
    },
    Bind6 {
        req_id: u64,
        port: u16,
    },
    Send {
        req_id: u64,
        sock_id: u32,
    },
    Send6 {
        req_id: u64,
        sock_id: u32,
    },
    Recv {
        req_id: u64,
        sock_id: u32,
    },
    Recv6 {
        req_id: u64,
        sock_id: u32,
    },
    NetCfgGet {
        req_id: u64,
    },
    NetCfgGetV2 {
        req_id: u64,
    },
    NetCfgSetDnsOverride {
        req_id: u64,
        ip: [u8; 4],
        port: u16,
    },
    DhcpStart {
        req_id: u64,
    },
    DnsResolve {
        req_id: u64,
        name_hash: u64,
    },
    DnsResolve6 {
        req_id: u64,
        name_hash: u64,
    },
    TcpOpen {
        req_id: u64,
        dst_ip: [u8; 4],
        dst_port: u16,
    },
    TcpOpen6 {
        req_id: u64,
        dst_ip: [u8; 16],
        dst_port: u16,
    },
    TcpSend {
        req_id: u64,
        sock_id: u32,
    },
    TcpRecv {
        req_id: u64,
        sock_id: u32,
    },
    TcpClose {
        req_id: u64,
        sock_id: u32,
    },
    DiagQueueHealth {
        req_id: u64,
    },
    ResidentTurn {
        req_id: u64,
        request: abi::net::resident::Request,
    },
}

static CLIENT_PENDING: Mutex<Option<ClientPending>> = Mutex::new(None);

// DisplayOS publishes a resp doorbell (NetworkOS -> DisplayOS) so NetworkOS can:
// - notify readiness for responses (v1)
// - send Orchestrator health heartbeats (NetworkOS self-report)
static RESP_DOORBELL_EVENT_ID: AtomicU32 = AtomicU32::new(0);
static RESP_DOORBELL_LAST_TOTAL: AtomicU64 = AtomicU64::new(0);
static RESP_DOORBELL_PUBLISH_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

// ---- net-socket v1 (ring-per-client) client-side state ----
static CLIENT_V1_INIT_DONE: AtomicBool = AtomicBool::new(false);
static CLIENT_V1_PENDING: Mutex<Option<ClientPending>> = Mutex::new(None);
static CLIENT_V1_PENDING_TRACE_ID: AtomicU64 = AtomicU64::new(0);
static CLIENT_V1_STASHED_RECV: Mutex<Option<StashedRecvResponse>> = Mutex::new(None);
static CLIENT_V1_SLOT: AtomicUsize = AtomicUsize::new(usize::MAX);
static HEADER_V1_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StashedRecvKind {
    Recv,
    Recv6,
}

#[derive(Clone, Copy, Debug)]
struct StashedRecvResponse {
    kind: StashedRecvKind,
    req_id: u64,
    sock_id: u32,
    msg: NetSockRpcMsg,
}

#[inline(always)]
fn set_client_v1_pending_trace_id(trace_id: u64) {
    CLIENT_V1_PENDING_TRACE_ID.store(trace_id, Ordering::Release);
}

#[inline(always)]
fn client_v1_pending_trace_id() -> u64 {
    CLIENT_V1_PENDING_TRACE_ID.load(Ordering::Acquire)
}

#[inline(always)]
fn clear_client_v1_pending_locked(pending_v1: &mut Option<ClientPending>) {
    *pending_v1 = None;
    CLIENT_V1_PENDING_TRACE_ID.store(0, Ordering::Release);
}

#[inline(always)]
fn clear_client_v1_pending() {
    let mut pending_v1 = CLIENT_V1_PENDING.lock();
    clear_client_v1_pending_locked(&mut pending_v1);
}

#[inline(always)]
fn clear_client_pending_on_req_mismatch_locked(pending_v1: &mut Option<ClientPending>) {
    *CLIENT_PENDING.lock() = None;
    clear_client_v1_pending_locked(pending_v1);
    *CLIENT_V1_STASHED_RECV.lock() = None;
}

#[inline(always)]
fn clear_client_pending_on_req_mismatch() {
    let mut pending_v1 = CLIENT_V1_PENDING.lock();
    clear_client_pending_on_req_mismatch_locked(&mut pending_v1);
}

#[inline(always)]
fn clear_client_v1_stashed_recv() {
    *CLIENT_V1_STASHED_RECV.lock() = None;
}

#[inline(always)]
fn clear_client_v1_stashed_recv_locked(stashed_recv: &mut Option<StashedRecvResponse>) {
    *stashed_recv = None;
}

#[inline(always)]
fn v1_resp_matches(expected_req_id: u64, expected_trace_id: u64, resp: &NetSockRpcMsg) -> bool {
    resp.req_id == expected_req_id && resp.trace_id == expected_trace_id
}

#[inline(always)]
fn v1_resp_req_mismatch_retry(
    expected_req_id: u64,
    expected_trace_id: u64,
    actual_req_id: u64,
    actual_trace_id: u64,
    sock_id: u32,
    context: &'static str,
) -> bool {
    let stale_req = actual_req_id != 0 && actual_req_id < expected_req_id;
    let stale_trace = actual_req_id == expected_req_id
        && actual_trace_id != 0
        && actual_trace_id < expected_trace_id;
    if !stale_req && !stale_trace {
        return false;
    }
    use core::sync::atomic::AtomicU32;
    static V1_STALE_RESP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
    #[cfg(not(test))]
    {
        let ticket = V1_STALE_RESP_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        if ticket <= 8 || ticket.is_power_of_two() {
            serial_println!(
                "[NET][sock][WARN] v1 stale response ignored ctx={} sock_id={} expect_req_id={} expect_trace_id={} actual_req_id={} actual_trace_id={}",
                context,
                sock_id,
                expected_req_id,
                expected_trace_id,
                actual_req_id,
                actual_trace_id
            );
        }
    }
    #[cfg(test)]
    let _ = (
        &V1_STALE_RESP_LOG_COUNT,
        context,
        sock_id,
        expected_req_id,
        expected_trace_id,
        actual_req_id,
        actual_trace_id,
    );
    true
}

fn stash_client_v1_recv_response(
    kind: StashedRecvKind,
    req_id: u64,
    sock_id: u32,
    msg: &NetSockRpcMsg,
) -> Result<()> {
    let mut stash = CLIENT_V1_STASHED_RECV.lock();
    if let Some(existing) = *stash {
        if existing.kind == kind && existing.req_id == req_id && existing.sock_id == sock_id {
            *stash = Some(StashedRecvResponse {
                kind,
                req_id,
                sock_id,
                msg: *msg,
            });
            return Ok(());
        }
        return Err(Error::IOError);
    }
    *stash = Some(StashedRecvResponse {
        kind,
        req_id,
        sock_id,
        msg: *msg,
    });
    Ok(())
}

fn take_client_v1_recv_response(
    kind: StashedRecvKind,
    req_id: u64,
    sock_id: u32,
    out: &mut NetSockRpcMsg,
) -> Result<bool> {
    let mut stash = CLIENT_V1_STASHED_RECV.lock();
    match *stash {
        None => Ok(false),
        Some(existing)
            if existing.kind == kind
                && existing.req_id == req_id
                && existing.sock_id == sock_id =>
        {
            *out = existing.msg;
            *stash = None;
            Ok(true)
        }
        Some(_) => Err(Error::IOError),
    }
}

fn has_client_v1_recv_response(kind: StashedRecvKind, req_id: u64, sock_id: u32) -> Result<bool> {
    let stash = CLIENT_V1_STASHED_RECV.lock();
    match *stash {
        None => Ok(false),
        Some(existing)
            if existing.kind == kind
                && existing.req_id == req_id
                && existing.sock_id == sock_id =>
        {
            Ok(true)
        }
        Some(_) => Err(Error::IOError),
    }
}

#[inline(always)]
fn pop_client_response_v0(
    base_uva: usize,
    layout: RingLayout,
    out: &mut NetSockRpcMsg,
) -> Result<bool> {
    match pop_ring_msg(base_uva, layout, out) {
        Ok(()) => Ok(true),
        Err(Error::NotFound) => Ok(false),
        Err(err) => {
            clear_client_pending_on_req_mismatch();
            Err(err)
        }
    }
}

#[inline(always)]
fn client_response_notification_v1() -> Result<bool> {
    poll_resp_doorbell_signals_v1().map_err(|err| match err {
        // Readiness handles bootstrap separately. Losing the lane while an RPC
        // is pending must not look like an empty ring that can be retried.
        Error::NotFound => Error::IOError,
        other => other,
    })
}

#[inline(always)]
#[cfg_attr(not(test), allow(dead_code))]
fn pop_client_response_v1_with_cleanup<F>(
    base_uva: usize,
    layout: RingLayout,
    out: &mut NetSockRpcMsg,
    mut cleanup: F,
) -> Result<bool>
where
    F: FnMut(),
{
    if base_uva == 0 {
        cleanup();
        return Err(Error::NotFound);
    }
    match client_response_notification_v1() {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(err) => {
            cleanup();
            return Err(err);
        }
    }
    match pop_ring_msg_v1(base_uva, layout, out) {
        Ok(()) => Ok(true),
        Err(Error::NotFound) => {
            cleanup();
            Err(Error::IOError)
        }
        Err(err) => {
            cleanup();
            Err(err)
        }
    }
}

#[inline(always)]
#[cfg_attr(not(test), allow(dead_code))]
fn pop_client_response_v1(
    base_uva: usize,
    layout: RingLayout,
    out: &mut NetSockRpcMsg,
) -> Result<bool> {
    pop_client_response_v1_with_cleanup(base_uva, layout, out, clear_client_pending_on_req_mismatch)
}

struct PopMatchingClientResponseV1Input<'a> {
    base_uva: usize,
    layout: RingLayout,
    expected_req_id: u64,
    expected_trace_id: u64,
    sock_id: u32,
    context: &'static str,
    out: &'a mut NetSockRpcMsg,
}

#[inline(always)]
fn pop_matching_client_response_v1_with_cleanup<F>(
    input: PopMatchingClientResponseV1Input<'_>,
    mut cleanup: F,
) -> Result<bool>
where
    F: FnMut(),
{
    let PopMatchingClientResponseV1Input {
        base_uva,
        layout,
        expected_req_id,
        expected_trace_id,
        sock_id,
        context,
        out,
    } = input;
    let mut require_signal = true;
    loop {
        if require_signal {
            match client_response_notification_v1() {
                Ok(true) => {}
                Ok(false) => return Ok(false),
                Err(err) => {
                    // An unavailable notification lane is a transport failure, even if
                    // bytes are visible. Do not consume a response after failed admission.
                    cleanup();
                    return Err(err);
                }
            }
        }
        match pop_ring_msg_v1(base_uva, layout, out) {
            Ok(()) => {}
            Err(Error::NotFound) => {
                if require_signal {
                    cleanup();
                    return Err(Error::IOError);
                }
                return Ok(false);
            }
            Err(err) => {
                cleanup();
                return Err(err);
            }
        }
        if v1_resp_matches(expected_req_id, expected_trace_id, out) {
            return Ok(true);
        }
        if v1_resp_req_mismatch_retry(
            expected_req_id,
            expected_trace_id,
            out.req_id,
            out.trace_id,
            sock_id,
            context,
        ) {
            require_signal = false;
            continue;
        }
        cleanup();
        return Err(Error::IOError);
    }
}

#[inline(always)]
fn pop_matching_client_response_v1(
    base_uva: usize,
    layout: RingLayout,
    expected_req_id: u64,
    expected_trace_id: u64,
    sock_id: u32,
    context: &'static str,
    out: &mut NetSockRpcMsg,
) -> Result<bool> {
    pop_matching_client_response_v1_with_cleanup(
        PopMatchingClientResponseV1Input {
            base_uva,
            layout,
            expected_req_id,
            expected_trace_id,
            sock_id,
            context,
            out,
        },
        clear_client_pending_on_req_mismatch,
    )
}

// Producer-side doorbell (client -> NetworkOS) loaded from v1 req ring header.
static REQ_DOORBELL_CAP_V1: Mutex<Option<Capability>> = Mutex::new(None);
static REQ_DOORBELL_GOV_V1: Mutex<DoorbellGovernor> = Mutex::new(DoorbellGovernor::new(
    libos_common::kxps_generated::CH_DISPLAY_TO_NETWORK.doorbell_governor,
));
static REQ_DOORBELL_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);
static REQ_PUSH_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);

// Producer-side doorbell (NetworkOS -> client) published by client into v1 resp ring header.
static RESP_DOORBELL_CAP_V1: Mutex<Option<Capability>> = Mutex::new(None);
static RESP_DOORBELL_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);
static RESP_PUSH_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);

static RESP_DOORBELL_EVENT_ID_V1: AtomicU32 = AtomicU32::new(0);
static RESP_DOORBELL_LAST_TOTAL_V1: AtomicU64 = AtomicU64::new(0);
static RESP_DOORBELL_PUBLISH_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);
static HEARTBEAT_DOORBELL_CAP_V1: Mutex<Option<Capability>> = Mutex::new(None);
static HEARTBEAT_DOORBELL_EVENT_ID_V1: AtomicU32 = AtomicU32::new(0);
static HEARTBEAT_DOORBELL_LAST_TOTAL_V1: AtomicU64 = AtomicU64::new(0);
static HEARTBEAT_DOORBELL_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);
static HEARTBEAT_DOORBELL_PUBLISH_LOG_COUNT_V1: AtomicUsize = AtomicUsize::new(0);
static CLIENT_V1_INIT_RESET_LOCK: Mutex<()> = Mutex::new(());
static CLIENT_V1_HDR_LOGGED: AtomicBool = AtomicBool::new(false);
static DOORBELL_MONO_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NET_SOCK_V1_CONTAM_LATCH: AtomicBool = AtomicBool::new(false);
static NET_SOCK_V1_CORRUPT_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static NET_SOCK_V1_STALE_TAIL_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_arch = "aarch64")]
// One memory type for both peers of native shared channels.
const NET_SOCK_V1_MAP_UC: bool = true;
#[cfg(target_arch = "aarch64")]
const NET_SOCK_V1_CACHE_MAINT: bool = true;
const NET_XCHAN_V1_CACHE_SLOTS: usize = abi::net::NET_XCHAN_V1_SLOT_COUNT;
static NET_XCHAN_V1_CLAIM_CACHE: Mutex<[Option<[Capability; 4]>; NET_XCHAN_V1_CACHE_SLOTS]> =
    Mutex::new([None; NET_XCHAN_V1_CACHE_SLOTS]);
type NetSockRingCaps = [Capability; NET_XCHAN_PAGES_PER_RING];
static NET_XCHAN_V1_REQ_CAP_CACHE: Mutex<[Option<NetSockRingCaps>; NET_XCHAN_V1_CACHE_SLOTS]> =
    Mutex::new([None; NET_XCHAN_V1_CACHE_SLOTS]);
static NET_XCHAN_V1_RESP_CAP_CACHE: Mutex<[Option<NetSockRingCaps>; NET_XCHAN_V1_CACHE_SLOTS]> =
    Mutex::new([None; NET_XCHAN_V1_CACHE_SLOTS]);
#[cfg(target_arch = "aarch64")]
static NET_SOCK_CACHE_MAINT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "aarch64")]
static NET_SOCK_CACHE_MAINT_TRACE_LOGGED: AtomicBool = AtomicBool::new(false);
#[derive(Clone, Copy, Debug)]
pub struct NetSockRingSnapshotV1 {
    pub slot: usize,
    pub client_pid: u32,
    pub head: u32,
    pub tail: u32,
    pub capacity: u32,
    pub next_tail_eq_head: bool,
    pub head_status: u32,
    pub head_opcode: u32,
    pub head_req_id: u64,
    pub head_trace_id: u64,
    pub tail_status: u32,
    pub pending_kind: u32,
    pub pending_req_id: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct NetSockCanarySnapshotV1 {
    pub hdr: u64,
    pub tail: u64,
    pub tail_valid: bool,
    pub expect_hdr: u64,
    pub expect_tail: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetSockV1XchanAuthority {
    pub slot_index: usize,
    pub ring_base_uva: u64,
    pub ring_len: u32,
    pub max_inflight: u32,
    pub response_doorbell_event_id: u32,
    pub response_doorbell_res_id: u32,
    pub response_doorbell_rights: u32,
    pub response_doorbell_mac: u64,
    pub heartbeat_doorbell_event_id: u32,
    pub heartbeat_doorbell_res_id: u32,
}

pub fn xchan_v1_endpoint_authority(slot_index: usize) -> Result<NetSockV1XchanAuthority> {
    let response = (*RESP_DOORBELL_CAP_V1.lock()).ok_or(Error::NotFound)?;
    let heartbeat = (*HEARTBEAT_DOORBELL_CAP_V1.lock()).ok_or(Error::NotFound)?;
    ensure_v1_doorbells_distinct(Some(&response), Some(&heartbeat))?;

    let response_event_id = RESP_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire);
    let heartbeat_event_id = HEARTBEAT_DOORBELL_EVENT_ID_V1.load(Ordering::Acquire);
    let response_doorbell_res_id = cap_res_id(&response);
    let response_doorbell_rights = cap_rights(&response);
    let response_doorbell_mac = cap_mac(&response);
    let heartbeat_doorbell_res_id = cap_res_id(&heartbeat);
    if response_event_id == 0
        || heartbeat_event_id == 0
        || response_doorbell_res_id == 0
        || response_doorbell_rights == 0
        || response_doorbell_mac == 0
        || heartbeat_doorbell_res_id == 0
    {
        return Err(Error::NotFound);
    }
    Ok(NetSockV1XchanAuthority {
        slot_index,
        ring_base_uva: req_base_uva_v1(slot_index) as u64,
        ring_len: NET_XCHAN_V1_SLOT_BYTES.min(u32::MAX as usize) as u32,
        max_inflight: NET_XCHAN_V1_MAX_INFLIGHT,
        response_doorbell_event_id: response_event_id,
        response_doorbell_res_id,
        response_doorbell_rights,
        response_doorbell_mac,
        heartbeat_doorbell_event_id: heartbeat_event_id,
        heartbeat_doorbell_res_id,
    })
}

#[cfg(target_arch = "wasm32")]
fn select_xchan_v1_slots_from_bootinfo(boot_info: *const BootInfo) -> Result<Vec<[Capability; 4]>> {
    let boot =
        unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }.ok_or(Error::InvalidArgument)?;
    let caps = unsafe { boot.cap_array() };
    let mut exclude_pfns: Vec<u32> = Vec::new();
    unsafe {
        for cap in boot.net_caps().iter().copied() {
            let res = ResId::new(cap.res_id);
            if res.ty() == 0x0 {
                exclude_pfns.push(res.payload());
            }
        }
        for cap in boot.storage_caps().iter().copied() {
            let res = ResId::new(cap.res_id);
            if res.ty() == 0x0 {
                exclude_pfns.push(res.payload());
            }
        }
    }
    let mut found: Vec<(u32, Capability)> = Vec::new();
    for cap in caps.iter().copied() {
        let res = ResId::new(cap.res_id);
        if res.ty() != 0x0 {
            continue;
        }
        let rights = Rights::from_bits_truncate(cap.rights);
        // net-socket v1 xchan pages are dedicated shared pages:
        // - CAP_D is required so DisplayOS can grant them to clients
        // - CAP_M must be absent so virtio-net DMA discovery cannot clobber them
        // - keep the marker strict (exact R/W/D) to avoid mixing unrelated shared pages
        //   such as irq rings (X/D/...) or other service queues.
        let want = (Rights::R | Rights::W | Rights::D).bits();
        if rights.bits() != want {
            continue;
        }
        let pfn = res.payload();
        if exclude_pfns.contains(&pfn) {
            continue;
        }
        found.push((pfn, cap));
    }
    if found.len() < NET_XCHAN_V1_PAGES_PER_SLOT {
        return Err(Error::NotFound);
    }
    found.sort_by_key(|(pfn, _)| *pfn);

    // Sanity: ensure v1 slot PFNs do not overlap DMA pools.
    static V1_SLOT_DMA_CHECK_LOGGED: AtomicBool = AtomicBool::new(false);
    if !V1_SLOT_DMA_CHECK_LOGGED.swap(true, Ordering::Relaxed) {
        let mut overlap_net = 0usize;
        let mut overlap_storage = 0usize;
        let mut net_min = u32::MAX;
        let mut net_max = 0u32;
        let mut net_count = 0u32;
        let mut storage_min = u32::MAX;
        let mut storage_max = 0u32;
        let mut storage_count = 0u32;
        let found_pfns = |pfn: u32| found.iter().any(|(f, _)| *f == pfn);
        unsafe {
            for cap in boot.net_caps().iter().copied() {
                let res = ResId::new(cap.res_id);
                if res.ty() != 0x0 {
                    continue;
                }
                let pfn = res.payload();
                net_min = net_min.min(pfn);
                net_max = net_max.max(pfn);
                net_count = net_count.saturating_add(1);
                if found_pfns(pfn) {
                    overlap_net = overlap_net.saturating_add(1);
                }
            }
            for cap in boot.storage_caps().iter().copied() {
                let res = ResId::new(cap.res_id);
                if res.ty() != 0x0 {
                    continue;
                }
                let pfn = res.payload();
                storage_min = storage_min.min(pfn);
                storage_max = storage_max.max(pfn);
                storage_count = storage_count.saturating_add(1);
                if found_pfns(pfn) {
                    overlap_storage = overlap_storage.saturating_add(1);
                }
            }
        }
        if NET_SOCK_DEBUG_TRACE && net_count > 0 {
            serial_println!(
                "[NET][sock][dbg] net_dma pfns=0x{:x}..0x{:x} count={}",
                net_min,
                net_max,
                net_count
            );
        }
        if NET_SOCK_DEBUG_TRACE && storage_count > 0 {
            serial_println!(
                "[NET][sock][dbg] storage_dma pfns=0x{:x}..0x{:x} count={}",
                storage_min,
                storage_max,
                storage_count
            );
        }
        if overlap_net > 0 || overlap_storage > 0 {
            serial_println!(
                "[NET][sock][WARN] v1 slot PFN overlaps dma net={} storage={}",
                overlap_net,
                overlap_storage
            );
        }
    }

    // NOTE: Some processes may carry extra (private) frames that also look like `R|W|D`.
    // To keep slot indexing stable across processes, pick the *largest* contiguous PFN run
    // and chunk it into fixed 4-page slots (req[0..2] + resp[2..4]).
    //
    // This matches the kernel-side allocation strategy for the net-socket v1 pool
    // (ring-per-client slots reserved as a contiguous block).
    let mut best_start = 0usize;
    let mut best_len = 0usize;
    let mut run_start = 0usize;
    for idx in 1..=found.len() {
        let end = idx == found.len();
        let contiguous = !end && found[idx].0 == found[idx - 1].0.saturating_add(1);
        if contiguous {
            continue;
        }
        let run_len = idx.saturating_sub(run_start);
        if run_len > best_len {
            best_len = run_len;
            best_start = run_start;
        }
        run_start = idx;
    }

    if best_len < NET_XCHAN_V1_PAGES_PER_SLOT {
        return Err(Error::NotFound);
    }
    let usable_len = best_len - (best_len % NET_XCHAN_V1_PAGES_PER_SLOT);
    if usable_len < NET_XCHAN_V1_PAGES_PER_SLOT {
        return Err(Error::NotFound);
    }

    let mut slots: Vec<[Capability; 4]> = Vec::new();
    let mut idx = 0usize;
    while idx + 3 < usable_len {
        let (_, c0) = found[best_start + idx];
        let (_, c1) = found[best_start + idx + 1];
        let (_, c2) = found[best_start + idx + 2];
        let (_, c3) = found[best_start + idx + 3];
        slots.push([c0, c1, c2, c3]);
        idx = idx.saturating_add(4);
    }
    if slots.is_empty() {
        return Err(Error::NotFound);
    }

    // Low-frequency diagnostics to validate that DisplayOS/NetworkOS select the same PFN pool.
    static V1_SLOT_POOL_LOGGED: AtomicBool = AtomicBool::new(false);
    if !V1_SLOT_POOL_LOGGED.swap(true, Ordering::Relaxed) {
        let base_pfn = found[best_start].0;
        let end_pfn = found[best_start + usable_len - 1].0;
        serial_println!(
            "[NET][sock] v1 slot pool selected base_pfn=0x{:x} end_pfn=0x{:x} pages={} slots={}",
            base_pfn,
            end_pfn,
            usable_len,
            slots.len()
        );
        for s in 0..core::cmp::min(slots.len(), 4) {
            let i0 = best_start + s * 4;
            serial_println!(
                "[NET][sock] v1 slot={} pfns=0x{:x},0x{:x},0x{:x},0x{:x}",
                s,
                found[i0].0,
                found[i0 + 1].0,
                found[i0 + 2].0,
                found[i0 + 3].0
            );
        }
    }
    Ok(slots)
}

pub fn xchan_v1_slot_caps_from_bootinfo(
    boot_info: *const BootInfo,
    slot_index: usize,
) -> Result<[Capability; 4]> {
    #[cfg(target_arch = "wasm32")]
    {
        let slots = select_xchan_v1_slots_from_bootinfo(boot_info)?;
        #[cfg(target_arch = "wasm32")]
        {
            // This BootInfo profile contains only the app's own slot; it
            // deliberately does not provide the preceding NetworkOS slot.
            if slot_index != abi::net::NET_XCHAN_V1_SLOT_USER_APP
                || slots.len() != 1
                || slots[0][0].res_id != abi::net::WASM_USER_SOCKET_FIRST_PAGE_V1
            {
                return Err(Error::NotFound);
            }
            Ok(slots[0])
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let boot =
            unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }.ok_or(Error::InvalidArgument)?;
        if let Some(channels) =
            unsafe { boot.net_socket_channels() }.map_err(|_| Error::InvalidArgument)?
        {
            return channels
                .slot_caps(unsafe { boot.cap_array() }, slot_index)
                .ok_or(Error::NotFound);
        }
        Err(Error::NotFound)
    }
}

#[cfg(all(target_arch = "wasm32", feature = "browser-network-slot"))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_net_cap_buffer() -> *mut u8 {
    libos_common::wasm_window::net_cap_buffer()
}
#[cfg(all(target_arch = "wasm32", feature = "browser-network-slot"))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_net_bootinfo() -> *const u8 {
    libos_common::wasm_window::net_bootinfo()
}
#[cfg(all(target_arch = "wasm32", feature = "browser-network-slot"))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_net_page_address(index: usize) -> usize {
    let slot = abi::net::NET_XCHAN_V1_SLOT_USER_APP;
    match index {
        0 | 1 => req_base_uva_v1(slot) + index * PAGE_SIZE,
        2 | 3 => resp_base_uva_v1(slot) + (index - 2) * PAGE_SIZE,
        _ => 0,
    }
}
#[cfg(all(target_arch = "wasm32", feature = "browser-network-slot"))]
#[unsafe(no_mangle)]
pub extern "C" fn browser_delegate_net_slot(boot: *const BootInfo) -> bool {
    grant_xchan_v1_slot_from_bootinfo_no_claim(
        boot,
        NETWORKOS_PID,
        abi::net::NET_XCHAN_V1_SLOT_USER_APP,
    )
    .is_ok()
}

pub(super) fn register_v1_slot_caps(slot_index: usize, slot: &[Capability; 4]) {
    if slot_index >= NET_XCHAN_V1_CACHE_SLOTS {
        return;
    }
    let mut req = [Capability::default(); NET_XCHAN_PAGES_PER_RING];
    let mut resp = [Capability::default(); NET_XCHAN_PAGES_PER_RING];
    req.copy_from_slice(&slot[0..NET_XCHAN_PAGES_PER_RING]);
    resp.copy_from_slice(&slot[NET_XCHAN_PAGES_PER_RING..NET_XCHAN_V1_PAGES_PER_SLOT]);
    NET_XCHAN_V1_REQ_CAP_CACHE.lock()[slot_index] = Some(req);
    NET_XCHAN_V1_RESP_CAP_CACHE.lock()[slot_index] = Some(resp);
}

fn claim_xchan_v1_caps(slot: &mut [Capability; 4]) -> Result<()> {
    for cap in slot.iter_mut() {
        let expected = *cap;
        let res = ResId::new(cap.res_id);
        let rights = Rights::from_bits_truncate(cap.rights);
        let (claimed, disposition) = crate::exo_claim_with_disposition(res, rights)?;
        if disposition != abi::capability::ClaimDispositionV1::AlreadyOwnedByCaller
            || claimed != expected
        {
            return Err(Error::PermissionDenied);
        }
        *cap = claimed;
    }
    Ok(())
}

pub fn grant_xchan_v1_slot_from_bootinfo(
    boot_info: *const BootInfo,
    to_pid: u32,
    slot_index: usize,
) -> Result<[Capability; 4]> {
    let slot = claim_xchan_v1_slot_from_bootinfo(boot_info, slot_index)?;
    for cap in slot.iter() {
        if let Err(err) = exo_grant(to_pid, cap) {
            serial_println!(
                "[NET][sock] v1 slot grant failed slot={} err={:?} source_custody=retained_shared",
                slot_index,
                err
            );
            return Err(err);
        }
    }
    Ok(slot)
}

/// Grant a v1 xchan slot without claiming it in the current process.
/// Caller must already hold the slot caps in its cap table (e.g. via pre-grant).
pub fn grant_xchan_v1_slot_from_bootinfo_no_claim(
    boot_info: *const BootInfo,
    to_pid: u32,
    slot_index: usize,
) -> Result<[Capability; 4]> {
    let slot = xchan_v1_slot_caps_from_bootinfo(boot_info, slot_index)?;
    for cap in slot.iter() {
        if let Err(err) = exo_grant(to_pid, cap) {
            serial_println!(
                "[NET][sock] v1 slot grant(no-claim) failed slot={} err={:?} source_custody=retained_shared",
                slot_index,
                err
            );
            return Err(err);
        }
    }
    Ok(slot)
}

pub fn claim_xchan_v1_slot_from_bootinfo(
    boot_info: *const BootInfo,
    slot_index: usize,
) -> Result<[Capability; 4]> {
    if slot_index < NET_XCHAN_V1_CACHE_SLOTS {
        if let Some(cached) = NET_XCHAN_V1_CLAIM_CACHE.lock()[slot_index] {
            return Ok(cached);
        }
    }
    let mut slot = xchan_v1_slot_caps_from_bootinfo(boot_info, slot_index)?;
    claim_xchan_v1_caps(&mut slot)?;
    if slot_index < NET_XCHAN_V1_CACHE_SLOTS {
        NET_XCHAN_V1_CLAIM_CACHE.lock()[slot_index] = Some(slot);
    }
    Ok(slot)
}

fn init_producer_header(base: usize, layout: RingLayout) {
    let hdr = unsafe { &mut *(base as *mut NetSockRingHeader) };
    hdr.magic = NET_SOCK_RING_MAGIC;
    hdr.version = NET_SOCK_RING_VERSION;
    hdr.entry_count = layout.entry_count;
    hdr.entry_stride = layout.entry_stride as u32;
    hdr.head.store(0, Ordering::Release);
    hdr.tail.store(0, Ordering::Release);
    hdr.seq.store(0, Ordering::Release);
    v1_u32_store(&hdr.reserved0, 0, Ordering::Release);
    hdr.reserved1.store(0, Ordering::Release);
    hdr.reserved2 = 0;
    hdr.reserved3 = 0;
    hdr.reserved4 = 0;

    for slot in 0..layout.entry_count as usize {
        let entry = unsafe {
            &mut *((base + layout.entry_offset + slot * layout.entry_stride)
                as *mut NetSockRpcEntry)
        };
        entry.status.store(NET_SOCK_STATUS_EMPTY, Ordering::Release);
        entry.opcode = 0;
        entry.errno = 0;
        entry.reserved0 = 0;
        entry.req_id = 0;
        entry.sock_id = 0;
        entry.local_port = 0;
        entry.reserved1 = 0;
        entry.src_ip = [0; 4];
        entry.dst_ip = [0; 4];
        entry.src_port = 0;
        entry.dst_port = 0;
        entry.payload_len = 0;
        entry.reserved2 = 0;
        entry.payload = [0; NET_SOCK_MAX_PAYLOAD];
    }
}

fn init_producer_header_v1(base: usize, layout: RingLayout, client_pid: u32, client_net_ns: u32) {
    unsafe {
        core::ptr::write_bytes(base as *mut u8, 0, NET_XCHAN_PAGES_PER_RING * PAGE_SIZE);
    }
    let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
    // v1 rings may be initialised after NetworkOS has already started polling the slot.
    // Use `reserved0` (AtomicU32) as a "header ready" latch to avoid UB/data-race on the
    // non-atomic header fields (magic/version/stride/count) during bringup.
    v1_u32_store(&hdr.reserved0, 0, Ordering::Release);
    hdr.magic = NET_SOCK_RING_MAGIC;
    hdr.version = NET_SOCK_RING_VERSION_V1;
    hdr.entry_count = layout.entry_count;
    hdr.entry_stride = layout.entry_stride as u32;
    v1_u32_store(&hdr.head, 0, Ordering::Release);
    v1_u32_store(&hdr.tail, 0, Ordering::Release);
    v1_u64_store(&hdr.seq, 0, Ordering::Release);
    v1_u32_store(&hdr.client_pid, client_pid, Ordering::Release);
    v1_u32_store(&hdr.client_net_namespace, client_net_ns, Ordering::Release);
    v1_u32_store(&hdr.doorbell_ready, 0, Ordering::Release);
    hdr.doorbell_packed = 0;
    hdr.doorbell_mac = 0;
    hdr.reserved1 = 0;
    v1_u32_store(&hdr.heartbeat_doorbell_ready, 0, Ordering::Release);
    v1_u32_store(
        &hdr.rx_ready_sock_id,
        abi::net::NET_SOCK_V1_RX_READY_NONE,
        Ordering::Release,
    );
    hdr.heartbeat_doorbell_packed = 0;
    hdr.heartbeat_doorbell_mac = 0;
    let blocked = unsafe { &*((base + abi::net::NET_SOCK_V1_TX_STATE_OFFSET) as *const AtomicU32) };
    v1_u32_store(blocked, 0, Ordering::Release);
    for slot in 0..layout.entry_count as usize {
        let entry = unsafe { &mut *ring_entry_ptr_v1(base, slot, layout) };
        v1_u32_store(&entry.status, NET_SOCK_STATUS_EMPTY, Ordering::Release);
        entry.opcode = 0;
        entry.errno = 0;
        entry.reserved0 = 0;
        entry.req_id = 0;
        entry.sock_id = 0;
        entry.local_port = 0;
        entry.reserved1 = 0;
        entry.src_ip = [0; 4];
        entry.dst_ip = [0; 4];
        entry.src_port = 0;
        entry.dst_port = 0;
        entry.payload_len = 0;
        entry.reserved2 = 0;
        entry.payload = [0; NET_SOCK_MAX_PAYLOAD];
    }

    write_v1_canaries(base, layout);
    maybe_corrupt_v1_ring(base, layout);
    fence(Ordering::Release);
    v1_u32_store(&hdr.reserved0, 1, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        // Ensure initial header/entry state is visible to peer processes.
        maybe_cache_maint_v1_range(
            base,
            0,
            NET_XCHAN_PAGES_PER_RING * PAGE_SIZE,
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
}

fn reset_producer_ring_v1_clear_doorbells(
    base: usize,
    layout: RingLayout,
    client_pid: u32,
    client_net_ns: u32,
) {
    init_producer_header_v1(base, layout, client_pid, client_net_ns);
}

enum HeaderReadiness {
    Ready,
    Blank,
    Corrupt,
}

fn classify_header_readiness(hdr: &NetSockRingHeader, layout: RingLayout) -> HeaderReadiness {
    let ready = hdr.magic == NET_SOCK_RING_MAGIC
        && hdr.version == NET_SOCK_RING_VERSION
        && hdr.entry_count == layout.entry_count
        && hdr.entry_stride == layout.entry_stride as u32;
    if ready {
        return HeaderReadiness::Ready;
    }

    let blank = hdr.magic == 0
        && hdr.version == 0
        && hdr.entry_count == 0
        && hdr.entry_stride == 0
        && hdr.head.load(Ordering::Acquire) == 0
        && hdr.tail.load(Ordering::Acquire) == 0
        && hdr.seq.load(Ordering::Acquire) == 0
        && v1_u32_load(&hdr.reserved0, Ordering::Acquire) == 0
        && hdr.reserved1.load(Ordering::Acquire) == 0
        && hdr.reserved2 == 0
        && hdr.reserved3 == 0
        && hdr.reserved4 == 0;
    if blank {
        HeaderReadiness::Blank
    } else {
        HeaderReadiness::Corrupt
    }
}

fn is_header_ready(hdr: &NetSockRingHeader, layout: RingLayout) -> bool {
    matches!(
        classify_header_readiness(hdr, layout),
        HeaderReadiness::Ready
    )
}

fn require_header_ready(hdr: &NetSockRingHeader, layout: RingLayout) -> Result<()> {
    match classify_header_readiness(hdr, layout) {
        HeaderReadiness::Ready => Ok(()),
        HeaderReadiness::Blank => Err(Error::NotFound),
        HeaderReadiness::Corrupt => Err(Error::IOError),
    }
}

fn is_header_ready_v1(hdr: &NetSockRingHeaderV1, layout: RingLayout) -> bool {
    matches!(
        classify_header_readiness_v1(hdr, layout),
        HeaderReadinessV1::Ready
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HeaderReadinessV1 {
    Ready,
    Blank,
    Corrupt,
}

fn classify_header_readiness_v1(
    hdr: &NetSockRingHeaderV1,
    layout: RingLayout,
) -> HeaderReadinessV1 {
    // `reserved0` is the v1 "init done" latch (set with Release after header initialisation).
    let latch = v1_u32_load(&hdr.reserved0, Ordering::Acquire);
    let ok = latch == 1
        && hdr.magic == NET_SOCK_RING_MAGIC
        && hdr.version == NET_SOCK_RING_VERSION_V1
        && hdr.entry_count == layout.entry_count
        && hdr.entry_stride == layout.entry_stride as u32;
    if ok {
        let (canary_ok, snap) = check_v1_canaries(hdr, layout);
        if !canary_ok {
            mark_net_sock_v1_contam(ContamDetail::Canary {
                hdr: snap.hdr,
                tail: snap.tail,
                tail_valid: snap.tail_valid,
            });
            return HeaderReadinessV1::Corrupt;
        }
        return HeaderReadinessV1::Ready;
    }
    if latch == 1 {
        mark_net_sock_v1_contam(ContamDetail::Header {
            latch,
            magic: hdr.magic,
            version: hdr.version,
            entry_count: hdr.entry_count,
            entry_stride: hdr.entry_stride,
            expect_count: layout.entry_count,
            expect_stride: layout.entry_stride as u32,
        });
        return HeaderReadinessV1::Corrupt;
    }
    let fields_nonzero =
        hdr.magic != 0 || hdr.version != 0 || hdr.entry_count != 0 || hdr.entry_stride != 0;
    if latch == 0 && !fields_nonzero {
        return HeaderReadinessV1::Blank;
    }
    let ticket = HEADER_V1_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        serial_println!(
            "[NET][sock][WARN] v1 header not ready latch={} magic=0x{:x} ver={} count={} stride={} expect_count={} expect_stride={}",
            latch,
            hdr.magic,
            hdr.version,
            hdr.entry_count,
            hdr.entry_stride,
            layout.entry_count,
            layout.entry_stride
        );
    }
    HeaderReadinessV1::Corrupt
}

fn require_header_ready_v1(hdr: &NetSockRingHeaderV1, layout: RingLayout) -> Result<()> {
    match classify_header_readiness_v1(hdr, layout) {
        HeaderReadinessV1::Ready => Ok(()),
        HeaderReadinessV1::Blank => Err(Error::NotFound),
        HeaderReadinessV1::Corrupt => Err(Error::IOError),
    }
}

fn mark_doorbell_monotonic_violation(prev: u64, cur: u64, label: &'static str) {
    diag_ring::diag_flags_mark(diag_ring::DIAG_FLAG_DOORBELL_MONO);
    let ticket = DOORBELL_MONO_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        serial_println!(
            "[NET][poll][WARN] doorbell signals_total regressed label={} prev={} cur={}",
            label,
            prev,
            cur
        );
    }
}

#[cfg_attr(test, allow(dead_code))]
enum ContamDetail {
    Canary {
        hdr: u64,
        tail: u64,
        tail_valid: bool,
    },
    Header {
        latch: u32,
        magic: u32,
        version: u32,
        entry_count: u32,
        entry_stride: u32,
        expect_count: u32,
        expect_stride: u32,
    },
    EntryStatus {
        slot: u32,
        status: u32,
        head: u32,
        tail: u32,
        reason: &'static str,
    },
}

fn mark_net_sock_v1_contam(_detail: ContamDetail) {
    #[cfg(not(test))]
    diag_ring::diag_flags_mark(diag_ring::DIAG_FLAG_NETSOCK_V1);
    if !NET_SOCK_V1_CONTAM_LATCH.swap(true, Ordering::AcqRel) {
        #[cfg(not(test))]
        match _detail {
            ContamDetail::Canary {
                hdr,
                tail,
                tail_valid,
            } => {
                serial_println!(
                    "[NET][sock][WARN] v1 ring contamination reason=canary hdr=0x{:016x} tail=0x{:016x} tail_valid={} expect_hdr=0x{:016x} expect_tail=0x{:016x}",
                    hdr,
                    tail,
                    tail_valid as u8,
                    NET_SOCK_V1_CANARY_HEADER,
                    NET_SOCK_V1_CANARY_TAIL
                );
            }
            ContamDetail::Header {
                latch,
                magic,
                version,
                entry_count,
                entry_stride,
                expect_count,
                expect_stride,
            } => {
                serial_println!(
                    "[NET][sock][WARN] v1 ring contamination reason=header latch={} magic=0x{:08x} ver={} count={} stride={} expect_count={} expect_stride={}",
                    latch,
                    magic,
                    version,
                    entry_count,
                    entry_stride,
                    expect_count,
                    expect_stride
                );
            }
            ContamDetail::EntryStatus {
                slot,
                status,
                head,
                tail,
                reason,
            } => {
                serial_println!(
                    "[NET][sock][WARN] v1 ring contamination reason={} slot={} status={} head={} tail={}",
                    reason,
                    slot,
                    status,
                    head,
                    tail
                );
            }
        }
    }
}

fn net_sock_entry_status_valid(status: u32) -> bool {
    status == NET_SOCK_STATUS_EMPTY || status == NET_SOCK_STATUS_READY
}

fn try_load_doorbell_cap_from_header(
    header_ptr: *const NetSockRingHeader,
    cache: &Mutex<Option<Capability>>,
    _log_prefix: &'static str,
    _log_count: &AtomicUsize,
) -> Result<Capability> {
    let hdr = unsafe { &*header_ptr };
    match classify_header_readiness(hdr, layout()) {
        HeaderReadiness::Ready => {}
        HeaderReadiness::Blank => return Err(Error::NotFound),
        HeaderReadiness::Corrupt => return Err(Error::IOError),
    }
    {
        let guard = cache.lock();
        if let Some(cap) = *guard {
            return Ok(cap);
        }
    }
    if hdr.reserved1.load(Ordering::Acquire) == 0 {
        return Err(Error::NotFound);
    }
    let packed = unsafe { core::ptr::read_volatile(&hdr.reserved2) };
    let mac = unsafe { core::ptr::read_volatile(&hdr.reserved3) };
    let cap = unpack_cap(packed, mac).ok_or(Error::IOError)?;
    *cache.lock() = Some(cap);

    #[cfg(not(test))]
    {
        let ticket = _log_count.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&cap);
            serial_println!(
                "[NET][sock] {} doorbell cap loaded res=0x{:08x}",
                _log_prefix,
                res_id
            );
        }
    }
    Ok(cap)
}

fn publish_doorbell_cap_to_header(header_ptr: *mut NetSockRingHeader, cap: &Capability) {
    let hdr = unsafe { &mut *header_ptr };
    let (packed, mac) = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.reserved2, packed);
        core::ptr::write_volatile(&mut hdr.reserved3, mac);
    }
    hdr.reserved1.store(1, Ordering::Release);
}

fn read_v1_doorbell_caps_from_header(
    header_ptr: *const NetSockRingHeaderV1,
) -> Result<(Option<Capability>, Option<Capability>)> {
    let hdr = unsafe { &*header_ptr };
    require_header_ready_v1(hdr, layout_v1())?;
    let response = unpack_optional_cap_v1(
        v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire),
        unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) },
        unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) },
    )?;
    let heartbeat = unpack_optional_cap_v1(
        v1_u32_load(&hdr.heartbeat_doorbell_ready, Ordering::Acquire),
        unsafe { core::ptr::read_volatile(&hdr.heartbeat_doorbell_packed) },
        unsafe { core::ptr::read_volatile(&hdr.heartbeat_doorbell_mac) },
    )?;
    ensure_v1_doorbells_do_not_alias_live_cross_lane(response.as_ref(), heartbeat.as_ref())?;
    Ok((response, heartbeat))
}

#[derive(Clone, Copy)]
struct LoadedDoorbellCapV1 {
    cap: Capability,
    refreshed: bool,
}

fn signal_nonempty_ring_after_doorbell_refresh_v1(
    header_ptr: *const NetSockRingHeaderV1,
    cap: &Capability,
    doorbell_gov: Option<&Mutex<DoorbellGovernor>>,
) -> Result<()> {
    let hdr = unsafe { &*header_ptr };
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    if ring_dist(tail, head, capacity) == 0 {
        return Ok(());
    }

    let signal_result = signal_ring_doorbell(cap);
    if let Some(gov) = doorbell_gov {
        gov.lock().on_signal_result(signal_result.is_ok());
    }
    signal_result
}

fn note_loaded_doorbell_refresh_v1(
    loaded_doorbell: LoadedDoorbellCapV1,
    doorbell_gov: Option<&Mutex<DoorbellGovernor>>,
) {
    if !loaded_doorbell.refreshed {
        return;
    }
    if let Some(gov) = doorbell_gov {
        gov.lock().note_refresh_pending();
    }
}

fn take_doorbell_refresh_pending_v1(
    loaded_doorbell: LoadedDoorbellCapV1,
    doorbell_gov: &Mutex<DoorbellGovernor>,
) -> bool {
    let mut gov = doorbell_gov.lock();
    if loaded_doorbell.refreshed {
        gov.note_refresh_pending();
    }
    gov.take_refresh_pending()
}

fn load_doorbell_cap_from_header_v1(
    header_ptr: *const NetSockRingHeaderV1,
    cache: &Mutex<Option<Capability>>,
    _log_prefix: &'static str,
    _log_count: &AtomicUsize,
) -> Result<LoadedDoorbellCapV1> {
    let cached = {
        let guard = cache.lock();
        *guard
    };
    if let Some(cached) = cached {
        match read_v1_doorbell_caps_from_header(header_ptr) {
            Ok((Some(cap), _)) => {
                if cap != cached {
                    *cache.lock() = Some(cap);
                    return Ok(LoadedDoorbellCapV1 {
                        cap,
                        refreshed: true,
                    });
                }
                return Ok(LoadedDoorbellCapV1 {
                    cap: cached,
                    refreshed: false,
                });
            }
            Ok((None, _)) => {
                *cache.lock() = None;
                return Err(Error::IOError);
            }
            Err(err) => {
                *cache.lock() = None;
                return Err(err);
            }
        }
    }
    let (response, _) = read_v1_doorbell_caps_from_header(header_ptr)?;
    let cap = response.ok_or(Error::IOError)?;
    *cache.lock() = Some(cap);

    #[cfg(not(test))]
    {
        let ticket = _log_count.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&cap);
            serial_println!(
                "[NET][sock] {} doorbell(v1) cap loaded res=0x{:08x}",
                _log_prefix,
                res_id
            );
        }
    }
    Ok(LoadedDoorbellCapV1 {
        cap,
        refreshed: true,
    })
}

fn try_load_doorbell_cap_from_header_v1(
    header_ptr: *const NetSockRingHeaderV1,
    cache: &Mutex<Option<Capability>>,
    doorbell_gov: Option<&Mutex<DoorbellGovernor>>,
    log_prefix: &'static str,
    log_count: &AtomicUsize,
) -> Result<Capability> {
    let loaded_doorbell =
        load_doorbell_cap_from_header_v1(header_ptr, cache, log_prefix, log_count)?;
    note_loaded_doorbell_refresh_v1(loaded_doorbell, doorbell_gov);
    Ok(loaded_doorbell.cap)
}

fn try_load_heartbeat_doorbell_cap_from_header_v1(
    header_ptr: *const NetSockRingHeaderV1,
    cache: &Mutex<Option<Capability>>,
    _log_prefix: &'static str,
    _log_count: &AtomicUsize,
) -> Result<Capability> {
    let cached = {
        let guard = cache.lock();
        *guard
    };
    if let Some(cached) = cached {
        match read_v1_doorbell_caps_from_header(header_ptr) {
            Ok((_, Some(cap))) => {
                if cap != cached {
                    *cache.lock() = Some(cap);
                    return Ok(cap);
                }
                return Ok(cached);
            }
            Ok((_, None)) => {
                *cache.lock() = None;
                return Err(Error::IOError);
            }
            Err(err) => {
                *cache.lock() = None;
                return Err(err);
            }
        }
    }
    let (_, heartbeat) = read_v1_doorbell_caps_from_header(header_ptr)?;
    let cap = heartbeat.ok_or(Error::IOError)?;
    *cache.lock() = Some(cap);

    #[cfg(not(test))]
    {
        let ticket = _log_count.fetch_add(1, Ordering::Relaxed);
        if ticket == 0 {
            let res_id = cap_res_id(&cap);
            serial_println!(
                "[NET][sock] {} heartbeat doorbell(v1) cap loaded res=0x{:08x}",
                _log_prefix,
                res_id
            );
        }
    }
    Ok(cap)
}

fn signal_ring_doorbell(cap: &Capability) -> Result<()> {
    #[cfg(test)]
    {
        if TEST_SIGNAL_RING_DOORBELL_FAIL.replace(false) {
            return Err(Error::IOError);
        }
        bump_test_eventtx_signals_total(cap);
        Ok(())
    }
    #[cfg(not(test))]
    {
        libos_common::eventtx::event_signal(cap)
    }
}

#[cfg(test)]
static TEST_EVENTTX_SIGNALS_TOTAL: [AtomicU64; 8] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
#[cfg(test)]
static TEST_EVENTTX_QUERY_FAIL_ONCE_EVENT_ID: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_EVENTTX_QUERY_NOTFOUND_ONCE_EVENT_ID: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_EVENTTX_QUERY_PERMISSION_DENIED_ONCE_EVENT_ID: AtomicU32 = AtomicU32::new(0);

#[cfg(test)]
fn test_eventtx_signals_total(event_id: u32) -> Option<u64> {
    let idx = usize::try_from(event_id).ok()?;
    TEST_EVENTTX_SIGNALS_TOTAL
        .get(idx)
        .map(|cell| cell.load(Ordering::Acquire))
}

#[cfg(test)]
fn test_eventtx_query_should_fail(event_id: u32) -> bool {
    TEST_EVENTTX_QUERY_FAIL_ONCE_EVENT_ID
        .compare_exchange(event_id, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[cfg(test)]
fn test_eventtx_query_should_notfound(event_id: u32) -> bool {
    TEST_EVENTTX_QUERY_NOTFOUND_ONCE_EVENT_ID
        .compare_exchange(event_id, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[cfg(test)]
fn test_eventtx_query_should_permission_denied(event_id: u32) -> bool {
    TEST_EVENTTX_QUERY_PERMISSION_DENIED_ONCE_EVENT_ID
        .compare_exchange(event_id, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

#[cfg(test)]
fn set_test_eventtx_query_fail_once(event_id: u32) {
    TEST_EVENTTX_QUERY_FAIL_ONCE_EVENT_ID.store(event_id, Ordering::Release);
}

#[cfg(test)]
fn set_test_eventtx_query_notfound_once(event_id: u32) {
    TEST_EVENTTX_QUERY_NOTFOUND_ONCE_EVENT_ID.store(event_id, Ordering::Release);
}

/// The eight test event counters stand in for the Kernel's per-event signal
/// totals and are shared by every test of the process. A test that changes one
/// holds `V1_CLIENT_TEST_LOCK`: otherwise a concurrent test's ring push (its
/// doorbell is event 1) moves a total another test has just rebased and checks.
#[cfg(test)]
fn assert_test_eventtx_change_serialized() {
    assert!(
        V1_CLIENT_TEST_LOCK.is_locked(),
        "a test changed a shared test event counter without V1_CLIENT_TEST_LOCK"
    );
}

#[cfg(test)]
fn set_test_eventtx_signals_total(event_id: u32, total: u64) -> bool {
    assert_test_eventtx_change_serialized();
    let Some(idx) = usize::try_from(event_id).ok() else {
        return false;
    };
    let Some(cell) = TEST_EVENTTX_SIGNALS_TOTAL.get(idx) else {
        return false;
    };
    cell.store(total, Ordering::Release);
    true
}

#[cfg(test)]
fn reset_test_eventtx_signals_total(event_id: u32) {
    let _ = set_test_eventtx_signals_total(event_id, 0);
}

#[cfg(test)]
fn bump_test_eventtx_signals_total(cap: &Capability) {
    assert_test_eventtx_change_serialized();
    let event_id = libos_common::eventtx::event_id_of(cap);
    let Some(idx) = usize::try_from(event_id).ok() else {
        return;
    };
    let Some(cell) = TEST_EVENTTX_SIGNALS_TOTAL.get(idx) else {
        return;
    };
    cell.fetch_add(1, Ordering::AcqRel);
}

fn publish_doorbell_cap_to_header_v1(header_ptr: *mut NetSockRingHeaderV1, cap: &Capability) {
    let hdr = unsafe { &mut *header_ptr };
    #[cfg(target_arch = "aarch64")]
    {
        // Refresh header cache line before writing doorbell fields to avoid clobbering tail/head.
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    let (packed, mac) = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, packed);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, mac);
    }
    v1_u32_store(&hdr.doorbell_ready, 1, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        // Ensure peers observe the updated doorbell fields without regressing header visibility.
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
    }
}

fn clear_doorbell_cap_from_header_v1(header_ptr: *mut NetSockRingHeaderV1) {
    let hdr = unsafe { &mut *header_ptr };
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, 0);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, 0);
    }
    v1_u32_store(&hdr.doorbell_ready, 0, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
    }
}

fn poison_ring_header(header: &mut NetSockRingHeader) {
    header.magic = 0;
    header.version = 0;
    header.reserved1.store(0, Ordering::Release);
}

fn poison_ring_header_v1(
    _base_uva: usize,
    header: &mut NetSockRingHeaderV1,
    slot: usize,
    head: u32,
    tail: u32,
) {
    mark_net_sock_v1_contam(ContamDetail::EntryStatus {
        slot: slot as u32,
        status: NET_SOCK_STATUS_READY,
        head,
        tail,
        reason: "signal_failure",
    });
    header.magic = 0;
    header.version = 0;
    v1_u32_store(&header.reserved0, 0, Ordering::Release);
    v1_u32_store(&header.doorbell_ready, 0, Ordering::Release);
    #[cfg(all(target_arch = "aarch64", not(test)))]
    {
        maybe_cache_maint_v1_range(
            _base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
}

#[cfg(test)]
std::thread_local! {
    // The synchronous signal must consume the failure from its own test.
    static TEST_SIGNAL_RING_DOORBELL_FAIL: core::cell::Cell<bool> =
        const { core::cell::Cell::new(false) };
}
#[cfg(test)]
static TEST_V1_RESP_REFRESH_PAUSE_BEFORE_WRITE_ENABLED: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
fn maybe_pause_test_v1_resp_refresh_before_write(log_prefix: &'static str, refreshed: bool) {
    if !refreshed || log_prefix != "resp" {
        return;
    }
    if !TEST_V1_RESP_REFRESH_PAUSE_BEFORE_WRITE_ENABLED.load(Ordering::Acquire) {
        return;
    }
    TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE.store(true, Ordering::Release);
    while TEST_V1_RESP_REFRESH_PAUSE_BEFORE_WRITE_ENABLED.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE.store(false, Ordering::Release);
}

#[cfg(not(test))]
#[inline(always)]
fn maybe_pause_test_v1_resp_refresh_before_write(_log_prefix: &'static str, _refreshed: bool) {}

#[cfg(test)]
fn set_test_v1_resp_refresh_pause_before_write() {
    TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE.store(false, Ordering::Release);
    TEST_V1_RESP_REFRESH_PAUSE_BEFORE_WRITE_ENABLED.store(true, Ordering::Release);
}

#[cfg(test)]
fn release_test_v1_resp_refresh_pause_before_write() {
    TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE.store(false, Ordering::Release);
    TEST_V1_RESP_REFRESH_PAUSE_BEFORE_WRITE_ENABLED.store(false, Ordering::Release);
}

#[cfg(test)]
fn test_v1_resp_refresh_waiting_before_write() -> bool {
    TEST_V1_RESP_REFRESH_WAITING_BEFORE_WRITE.load(Ordering::Acquire)
}

fn publish_heartbeat_doorbell_cap_to_header_v1(
    header_ptr: *mut NetSockRingHeaderV1,
    cap: &Capability,
) {
    let hdr = unsafe { &mut *header_ptr };
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    let (packed, mac) = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_packed, packed);
        core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_mac, mac);
    }
    v1_u32_store(&hdr.heartbeat_doorbell_ready, 1, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
    }
}

fn clear_heartbeat_doorbell_cap_from_header_v1(header_ptr: *mut NetSockRingHeaderV1) {
    let hdr = unsafe { &mut *header_ptr };
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    unsafe {
        core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_packed, 0);
        core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_mac, 0);
    }
    v1_u32_store(&hdr.heartbeat_doorbell_ready, 0, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            header_ptr as usize,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
    }
}

#[cfg(test)]
fn install_test_doorbell_cap(header_ptr: *mut NetSockRingHeader) {
    publish_doorbell_cap_to_header(
        header_ptr,
        &Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        },
    );
}

#[cfg(test)]
fn install_test_doorbell_cap_v1(header_ptr: *mut NetSockRingHeaderV1) {
    publish_doorbell_cap_to_header_v1(
        header_ptr,
        &Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        },
    );
}

#[cfg(test)]
fn install_test_heartbeat_doorbell_cap_v1(header_ptr: *mut NetSockRingHeaderV1) {
    publish_heartbeat_doorbell_cap_to_header_v1(
        header_ptr,
        &Capability {
            res_id: 2,
            rights: 1,
            mac: 1,
        },
    );
}

fn errno_to_error(errno: i32) -> Result<()> {
    if errno == 0 {
        return Ok(());
    }
    let code = (-errno) as isize;
    match code {
        EPERM | EACCES => Err(Error::PermissionDenied),
        ENOENT => Err(Error::NotFound),
        EINVAL => Err(Error::InvalidArgument),
        EAGAIN => Err(Error::WouldBlock),
        _ => Err(Error::IOError),
    }
}

fn hash_name(name: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut hash = FNV_OFFSET;
    for &b in name.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

fn exo_grant(pid: u32, cap: &Capability) -> Result<()> {
    crate::sys_exo_grant(
        pid,
        cap as *const Capability,
        abi::capability::CapabilityDomain::NET,
    )
}

fn grant_v1_notification_to(pid: u32, cap: &Capability) -> Result<()> {
    grant_v1_notification_with(pid, cap, |pid, cap, domain| {
        crate::sys_exo_grant(pid, cap as *const Capability, domain)
    })
}

fn grant_v1_notification_with(
    pid: u32,
    cap: &Capability,
    grant: impl FnOnce(u32, &Capability, abi::capability::CapabilityDomain) -> Result<()>,
) -> Result<()> {
    if pid == 0
        || cap.mac == 0
        || cap.res_id >> 28 != u32::from(abi::capability::EVENT_TX_RESOURCE_TYPE_V1)
    {
        return Err(Error::InvalidArgument);
    }
    // EVENTTX_OBSERVE_V1 authenticates an exact PID-domain holder. RAM channel
    // pages keep NET; v1 notifications follow their resource's PID contract.
    grant(pid, cap, abi::capability::CapabilityDomain::PID)
}

#[cfg(test)]
#[test]
fn v1_notification_delegation_uses_pid_domain_and_rejects_data_before_effect() {
    use abi::capability::CapabilityDomain;
    let notification = Capability {
        res_id: 0xd0000003,
        rights: 0x63,
        mac: 17,
    };
    grant_v1_notification_with(7, &notification, |pid, cap, domain| {
        assert_eq!(pid, 7);
        assert_eq!(*cap, notification);
        assert_eq!(domain, CapabilityDomain::PID);
        Ok(())
    })
    .unwrap();
    for (pid, cap) in [
        (0, notification),
        (
            7,
            Capability {
                res_id: 100,
                ..notification
            },
        ),
        (
            7,
            Capability {
                mac: 0,
                ..notification
            },
        ),
    ] {
        assert_eq!(
            grant_v1_notification_with(pid, &cap, |_, _, _| panic!(
                "invalid notification delegated"
            )),
            Err(Error::InvalidArgument)
        );
    }
}

fn map_ring_pages_with_perm(base_uva: usize, caps: &[Capability], perm: Perm) -> Result<()> {
    if caps.len() != NET_XCHAN_PAGES_PER_RING {
        return Err(Error::InvalidArgument);
    }
    for (idx, cap) in caps.iter().enumerate() {
        let vaddr = base_uva + idx * PAGE_SIZE;
        crate::exo_page_map_rootless(cap, vaddr, perm)?;
    }
    if perm.contains(Perm::UC) {
        use core::sync::atomic::{AtomicBool, Ordering};
        static UC_LOGGED: AtomicBool = AtomicBool::new(false);
        if !UC_LOGGED.swap(true, Ordering::Relaxed) {
            serial_println!("[NET][sock] ring map perm=UC");
        }
    } else {
        // NOTE: net-socket rings are CPU↔CPU shared memory (not DMA).
        // Keep WB mappings to avoid atomic faults on UC-mapped pages.
        maybe_log_ring_map_perm();
    }
    Ok(())
}

fn map_ring_pages(base_uva: usize, caps: &[Capability]) -> Result<()> {
    map_ring_pages_with_perm(base_uva, caps, Perm::R | Perm::W)
}

fn select_xchan_pages_from_bootinfo(boot_info: *const BootInfo) -> Result<[Capability; 4]> {
    let boot =
        unsafe { BootInfo::from_ptr(boot_info.cast::<u8>()) }.ok_or(Error::InvalidArgument)?;
    let declares_v1 = unsafe { boot.net_socket_channels() }
        .map_err(|_| Error::InvalidArgument)?
        .is_some();
    legacy_socket_pages(unsafe { boot.cap_array() }, declares_v1)
}

fn legacy_socket_pages(caps: &[Capability], declares_v1: bool) -> Result<[Capability; 4]> {
    // A declared V1 range belongs to those slots. No V0 channel was
    // declared alongside it; probing other transferable pages can alias DMA.
    if declares_v1 {
        return Err(Error::NotFound);
    }
    let mut found: Vec<(u32, Capability)> = Vec::new();
    for cap in caps.iter().copied() {
        let res = ResId::new(cap.res_id);
        if res.ty() != 0x0 {
            continue;
        }
        let rights = Rights::from_bits_truncate(cap.rights);
        // net-xchan pages are marked with Rights::T.
        if !rights.contains(Rights::T | Rights::R | Rights::W) || rights.contains(Rights::D) {
            continue;
        }
        found.push((res.payload(), cap));
    }
    if found.len() != NET_XCHAN_TOTAL_PAGES {
        return Err(Error::NotFound);
    }
    found.sort_by_key(|(pfn, _)| *pfn);
    let (p0, c0) = found[0];
    let (p1, c1) = found[1];
    let (p2, c2) = found[2];
    let (p3, c3) = found[3];
    if p1 != p0.saturating_add(1) || p2 != p1.saturating_add(1) || p3 != p2.saturating_add(1) {
        return Err(Error::NotFound);
    }
    Ok([c0, c1, c2, c3])
}

#[derive(Clone, Copy, Debug)]
pub struct NetSockRpcMsg {
    pub opcode: u32,
    pub errno: i32,
    pub req_id: u64,
    pub trace_id: u64,
    pub sock_id: u32,
    pub local_port: u16,
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    pub src_port: u16,
    pub dst_port: u16,
    pub payload_len: u16,
    pub payload: [u8; NET_SOCK_MAX_PAYLOAD],
}

#[inline(always)]
fn next_local_req_id() -> u64 {
    let mut current = NET_SOCK_RPC_REQ_ID_SEQ.load(Ordering::Relaxed);
    loop {
        let mut next = current.wrapping_add(1);
        if next == 0 {
            next = 1;
        }
        match NET_SOCK_RPC_REQ_ID_SEQ.compare_exchange_weak(
            current,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(observed) => current = observed,
        }
    }
}

#[inline(always)]
fn next_local_trace_id() -> u64 {
    let mut current = NET_SOCK_RPC_TRACE_ID_SEQ.load(Ordering::Relaxed);
    loop {
        let mut next = current.wrapping_add(1);
        if next == 0 {
            next = 1;
        }
        match NET_SOCK_RPC_TRACE_ID_SEQ.compare_exchange_weak(
            current,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return current.max(1),
            Err(observed) => current = observed,
        }
    }
}

impl NetSockRpcMsg {
    pub fn new(op: NetSockOpcode) -> Self {
        Self {
            opcode: op as u32,
            req_id: next_local_req_id(),
            trace_id: next_local_trace_id(),
            ..Self::default()
        }
    }
}

fn digest_word_be(bytes: &[u8; 32], offset: usize) -> u64 {
    u64::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
        bytes[offset + 6],
        bytes[offset + 7],
    ])
}

impl Default for NetSockRpcMsg {
    fn default() -> Self {
        Self {
            opcode: 0,
            errno: 0,
            req_id: 0,
            trace_id: 0,
            sock_id: 0,
            local_port: 0,
            src_ip: [0; 4],
            dst_ip: [0; 4],
            src_port: 0,
            dst_port: 0,
            payload_len: 0,
            payload: [0; NET_SOCK_MAX_PAYLOAD],
        }
    }
}

fn push_ring_msg(
    base_uva: usize,
    layout: RingLayout,
    msg: &NetSockRpcMsg,
    doorbell_cache: &Mutex<Option<Capability>>,
    doorbell_gov: &Mutex<DoorbellGovernor>,
    log_count: &AtomicUsize,
    log_prefix: &'static str,
) -> Result<u64> {
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeader) };
    require_header_ready(hdr, layout)?;
    let doorbell = match try_load_doorbell_cap_from_header(
        hdr as *const _,
        doorbell_cache,
        log_prefix,
        log_count,
    ) {
        Ok(cap) => cap,
        Err(Error::NotFound) => return Err(Error::IOError),
        Err(err) => return Err(err),
    };
    let capacity = hdr.entry_count.max(1);
    let head_raw = hdr.head.load(Ordering::Acquire);
    let tail_raw = hdr.tail.load(Ordering::Acquire);
    let head = head_raw % capacity;
    let tail = tail_raw % capacity;
    let next_tail = (tail + 1) % capacity;
    if next_tail == head {
        return Err(Error::WouldBlock);
    }
    let slot = tail as usize;
    let entry = unsafe {
        &mut *((base_uva + layout.entry_offset + slot * layout.entry_stride)
            as *mut NetSockRpcEntry)
    };
    if entry.status.load(Ordering::Acquire) != NET_SOCK_STATUS_EMPTY {
        return Err(Error::IOError);
    }

    let req_id = if msg.req_id != 0 {
        msg.req_id
    } else {
        next_req_id(&hdr.seq)
    };

    entry.opcode = msg.opcode;
    entry.errno = msg.errno;
    entry.set_trace_id(msg.trace_id);
    entry.req_id = req_id;
    entry.sock_id = msg.sock_id;
    entry.local_port = msg.local_port;
    entry.src_ip = msg.src_ip;
    entry.dst_ip = msg.dst_ip;
    entry.src_port = msg.src_port;
    entry.dst_port = msg.dst_port;
    entry.payload_len = msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    entry.payload = msg.payload;

    fence(Ordering::Release);
    entry.status.store(NET_SOCK_STATUS_READY, Ordering::Release);
    fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
    hdr.tail.store(next_tail, Ordering::Release);
    #[cfg(all(target_arch = "aarch64", not(test)))]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }

    let fill_before = ring_dist(tail, head, capacity);
    let fill_after = ring_dist(next_tail, head, capacity);
    let decision = {
        let mut gov = doorbell_gov.lock();
        gov.on_write(fill_before, fill_after, capacity)
    };
    if matches!(decision, DoorbellDecision::Signal { .. }) {
        let signal_result = signal_ring_doorbell(&doorbell);
        let ok = signal_result.is_ok();
        doorbell_gov.lock().on_signal_result(ok);
        #[cfg(not(test))]
        {
            let ticket = log_count.fetch_add(1, Ordering::Relaxed);
            if ticket < 8 || ticket.is_power_of_two() {
                let reason_label = match decision {
                    DoorbellDecision::Noop => "noop",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::Refresh,
                    } => "refresh",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::EmptyToNonEmpty,
                    } => "empty_to_nonempty",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::Threshold,
                    } => "threshold",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::MaxWrites,
                    } => "max_writes",
                };
                serial_println!(
                    "[NET][sock] {} doorbell signal ok={} reason={} fill={}/{}",
                    log_prefix,
                    ok as u8,
                    reason_label,
                    fill_after,
                    capacity
                );
            }
        }
        if let Err(err) = signal_result {
            poison_ring_header(hdr);
            return Err(err);
        }
    }

    Ok(req_id)
}

fn pop_ring_msg(base_uva: usize, layout: RingLayout, out: &mut NetSockRpcMsg) -> Result<()> {
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeader) };
    if !is_header_ready(hdr, layout) {
        return Err(Error::IOError);
    }
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    if head == tail {
        return Err(Error::NotFound);
    }
    let slot = head as usize;
    let entry = unsafe {
        &mut *((base_uva + layout.entry_offset + slot * layout.entry_stride)
            as *mut NetSockRpcEntry)
    };
    let status = v1_u32_load(&entry.status, Ordering::Acquire);
    if status != NET_SOCK_STATUS_READY {
        return Err(Error::IOError);
    }
    fence(Ordering::Acquire);
    out.opcode = entry.opcode;
    out.errno = entry.errno;
    out.req_id = entry.req_id;
    out.trace_id = entry.trace_id();
    out.sock_id = entry.sock_id;
    out.local_port = entry.local_port;
    out.src_ip = entry.src_ip;
    out.dst_ip = entry.dst_ip;
    out.src_port = entry.src_port;
    out.dst_port = entry.dst_port;
    out.payload_len = entry.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    out.payload = entry.payload;

    fence(Ordering::Release);
    entry.status.store(NET_SOCK_STATUS_EMPTY, Ordering::Release);
    fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
    hdr.head.store((head + 1) % capacity, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
    Ok(())
}

mod admission;
mod api;
mod init;

// These tests install and withdraw the same process-wide client response and
// heartbeat capabilities even when their simulated header buffers are private.
#[cfg(test)]
static V1_CLIENT_TEST_LOCK: spin::Mutex<()> = spin::Mutex::new(());

pub use admission::{
    admission_wake_refused_count_v1, map_admission_view_v1, read_admission_doorbell_v1,
};
pub use api::*;
pub use init::*;

fn push_ring_msg_v1(
    base_uva: usize,
    layout: RingLayout,
    msg: &NetSockRpcMsg,
    doorbell_cache: &Mutex<Option<Capability>>,
    doorbell_gov: &Mutex<DoorbellGovernor>,
    log_count: &AtomicUsize,
    log_prefix: &'static str,
) -> Result<u64> {
    push_ring_msg_v1_for_owner(PushRingMsgV1ForOwnerInput {
        base_uva,
        layout,
        msg,
        doorbell_cache,
        doorbell_gov,
        log_count,
        log_prefix,
        expected_owner: None,
        owner_header_ptr: None,
    })
}

fn ensure_v1_header_owner_matches(
    hdr: &NetSockRingHeaderV1,
    expected_owner: Option<(u32, u32)>,
) -> Result<()> {
    let Some((expected_pid, expected_net_ns)) = expected_owner else {
        return Ok(());
    };
    let current_pid = v1_u32_load(&hdr.client_pid, Ordering::Acquire);
    let current_net_ns = v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire);
    if current_pid != expected_pid || current_net_ns != expected_net_ns {
        return Err(Error::NotFound);
    }
    Ok(())
}

fn ensure_v1_header_owner_matches_ptr(
    header_ptr: *const NetSockRingHeaderV1,
    layout: RingLayout,
    expected_owner: Option<(u32, u32)>,
) -> Result<()> {
    let Some(_) = expected_owner else {
        return Ok(());
    };
    let hdr = unsafe { &*header_ptr };
    require_header_ready_v1(hdr, layout)?;
    ensure_v1_header_owner_matches(hdr, expected_owner)
}

struct PushRingMsgV1ForOwnerInput<'a> {
    base_uva: usize,
    layout: RingLayout,
    msg: &'a NetSockRpcMsg,
    doorbell_cache: &'a Mutex<Option<Capability>>,
    doorbell_gov: &'a Mutex<DoorbellGovernor>,
    log_count: &'a AtomicUsize,
    log_prefix: &'static str,
    expected_owner: Option<(u32, u32)>,
    owner_header_ptr: Option<*const NetSockRingHeaderV1>,
}

fn push_ring_msg_v1_for_owner(input: PushRingMsgV1ForOwnerInput<'_>) -> Result<u64> {
    let PushRingMsgV1ForOwnerInput {
        base_uva,
        layout,
        msg,
        doorbell_cache,
        doorbell_gov,
        log_count,
        log_prefix,
        expected_owner,
        owner_header_ptr,
    } = input;
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeaderV1) };
    #[cfg(target_arch = "aarch64")]
    {
        // ヘッダのみ先に invalidate し、空リング時の全域キャッシュ維持を避ける。
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
        v1_dsb_sy();
    }
    require_header_ready_v1(hdr, layout)?;
    ensure_v1_header_owner_matches(hdr, expected_owner)?;
    if let Some(owner_header_ptr) = owner_header_ptr {
        ensure_v1_header_owner_matches_ptr(owner_header_ptr, layout, expected_owner)?;
    }
    let loaded_doorbell =
        load_doorbell_cap_from_header_v1(hdr as *const _, doorbell_cache, log_prefix, log_count)?;
    ensure_v1_header_owner_matches(hdr, expected_owner)?;
    if let Some(owner_header_ptr) = owner_header_ptr {
        ensure_v1_header_owner_matches_ptr(owner_header_ptr, layout, expected_owner)?;
    }
    let doorbell = loaded_doorbell.cap;
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    let fill_before = ring_dist(tail, head, capacity);
    let refresh_pending = take_doorbell_refresh_pending_v1(loaded_doorbell, doorbell_gov);
    let next_tail = (tail + 1) % capacity;
    if next_tail == head {
        if refresh_pending {
            if let Err(err) = signal_nonempty_ring_after_doorbell_refresh_v1(
                hdr as *const _,
                &doorbell,
                Some(doorbell_gov),
            ) {
                *doorbell_cache.lock() = None;
                return Err(err);
            }
            doorbell_gov.lock().arm_signal_next_write();
        }
        return Err(Error::WouldBlock);
    }
    maybe_pause_test_v1_resp_refresh_before_write(log_prefix, refresh_pending);
    ensure_v1_header_owner_matches(hdr, expected_owner)?;
    if let Some(owner_header_ptr) = owner_header_ptr {
        ensure_v1_header_owner_matches_ptr(owner_header_ptr, layout, expected_owner)?;
    }
    if refresh_pending {
        doorbell_gov.lock().arm_signal_next_write();
    }
    let slot = tail as usize;
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_INVALIDATE,
        );
        v1_dsb_sy();
    }
    let entry = unsafe { &mut *ring_entry_ptr_v1(base_uva, slot, layout) };
    let status = v1_u32_load(&entry.status, Ordering::Acquire);
    if !net_sock_entry_status_valid(status) {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "entry_status",
        });
        return Err(Error::IOError);
    }
    if status != NET_SOCK_STATUS_EMPTY {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "entry_busy",
        });
        return Err(Error::IOError);
    }

    let req_id = if msg.req_id != 0 {
        msg.req_id
    } else {
        next_req_id(&hdr.seq)
    };

    entry.opcode = msg.opcode;
    entry.errno = msg.errno;
    entry.set_trace_id(msg.trace_id);
    entry.req_id = req_id;
    entry.sock_id = msg.sock_id;
    entry.local_port = msg.local_port;
    entry.src_ip = msg.src_ip;
    entry.dst_ip = msg.dst_ip;
    entry.src_port = msg.src_port;
    entry.dst_port = msg.dst_port;
    entry.payload_len = msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    entry.payload = msg.payload;

    fence(Ordering::Release);
    v1_u32_store(&entry.status, NET_SOCK_STATUS_READY, Ordering::Release);
    v1_dsb_sy();
    fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        // Ensure cache maintenance completes before publishing tail.
        v1_dsb_sy();
    }
    v1_u32_store(&hdr.tail, next_tail, Ordering::Release);
    v1_dsb_sy();
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        // Ensure tail/header visibility before returning to caller.
        v1_dsb_sy();
    }
    let push_log_count = if log_prefix == "resp" {
        &RESP_PUSH_LOG_COUNT_V1
    } else {
        &REQ_PUSH_LOG_COUNT_V1
    };
    let ticket = push_log_count.fetch_add(1, Ordering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        let head_entry = unsafe { &*ring_entry_ptr_v1(base_uva, head as usize, layout) };
        let head_status = v1_u32_load(&head_entry.status, Ordering::Acquire);
        let tail_status = v1_u32_load(&entry.status, Ordering::Acquire);
        let payload_len = usize::from(msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16));
        let payload_digest =
            abi::net::network_socket_payload_digest_v1(&msg.payload[..payload_len]);
        let payload_digest = payload_digest.as_bytes();
        serial_println!(
            "[NET][sock] {} push(v1) head={} tail={} next_tail={} opcode={} req_id={} trace_id={} errno={} sock_id={} local_port={} src_port={} dst_port={} payload_len={} payload_digest={:016x}{:016x}{:016x}{:016x} head_status={} tail_status={}",
            log_prefix,
            head,
            tail,
            next_tail,
            msg.opcode,
            req_id,
            msg.trace_id,
            msg.errno,
            msg.sock_id,
            msg.local_port,
            msg.src_port,
            msg.dst_port,
            msg.payload_len,
            digest_word_be(payload_digest, 0),
            digest_word_be(payload_digest, 8),
            digest_word_be(payload_digest, 16),
            digest_word_be(payload_digest, 24),
            head_status,
            tail_status
        );
    }
    #[cfg(target_arch = "aarch64")]
    {
        if NET_SOCK_DEBUG_TRACE && log_prefix == "resp" {
            use core::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
            static RESP_READBACK_LOGGED: AtomicBool = AtomicBool::new(false);
            if !RESP_READBACK_LOGGED.swap(true, AtomicOrdering::Relaxed) {
                // Force a readback path to confirm memory visibility of head/tail.
                maybe_cache_maint_v1_range(
                    base_uva,
                    0,
                    size_of::<NetSockRingHeaderV1>(),
                    CACHE_MAINT_INVALIDATE,
                );
                v1_dsb_sy();
                let hdr = unsafe { &*(base_uva as *const NetSockRingHeaderV1) };
                let head_dbg = v1_u32_load(&hdr.head, Ordering::Acquire);
                let tail_dbg = v1_u32_load(&hdr.tail, Ordering::Acquire);
                serial_println!(
                    "[NET][sock][dbg] v1 resp readback head={} tail={}",
                    head_dbg,
                    tail_dbg
                );
            }
        }
    }

    let fill_after = ring_dist(next_tail, head, capacity);
    let decision = {
        let mut gov = doorbell_gov.lock();
        gov.on_write(fill_before, fill_after, capacity)
    };
    if matches!(decision, DoorbellDecision::Signal { .. }) {
        let signal_result = signal_ring_doorbell(&doorbell);
        let ok = signal_result.is_ok();
        doorbell_gov.lock().on_signal_result(ok);
        #[cfg(not(test))]
        {
            let ticket = log_count.fetch_add(1, Ordering::Relaxed);
            if ticket < 8 || ticket.is_power_of_two() {
                let reason_label = match decision {
                    DoorbellDecision::Noop => "noop",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::Refresh,
                    } => "refresh",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::EmptyToNonEmpty,
                    } => "empty_to_nonempty",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::Threshold,
                    } => "threshold",
                    DoorbellDecision::Signal {
                        reason: DoorbellReason::MaxWrites,
                    } => "max_writes",
                };
                serial_println!(
                    "[NET][sock] {} doorbell(v1) signal ok={} reason={} fill={}/{}",
                    log_prefix,
                    ok as u8,
                    reason_label,
                    fill_after,
                    capacity
                );
            }
        }
        if let Err(err) = signal_result {
            *doorbell_cache.lock() = None;
            poison_ring_header_v1(base_uva, hdr, slot, head, next_tail);
            return Err(err);
        }
    }

    Ok(req_id)
}

fn push_ring_msg_v1_polling_for_owner(
    base_uva: usize,
    layout: RingLayout,
    msg: &NetSockRpcMsg,
    log_prefix: &'static str,
    expected_owner: Option<(u32, u32)>,
    owner_header_ptr: Option<*const NetSockRingHeaderV1>,
) -> Result<u64> {
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeaderV1) };
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
        v1_dsb_sy();
    }
    require_header_ready_v1(hdr, layout)?;
    ensure_v1_header_owner_matches(hdr, expected_owner)?;
    if let Some(owner_header_ptr) = owner_header_ptr {
        ensure_v1_header_owner_matches_ptr(owner_header_ptr, layout, expected_owner)?;
    }
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    let next_tail = (tail + 1) % capacity;
    if next_tail == head {
        return Err(Error::WouldBlock);
    }

    let slot = tail as usize;
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_INVALIDATE,
        );
        v1_dsb_sy();
    }
    let entry = unsafe { &mut *ring_entry_ptr_v1(base_uva, slot, layout) };
    let status = v1_u32_load(&entry.status, Ordering::Acquire);
    if !net_sock_entry_status_valid(status) {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "polling_entry_status",
        });
        return Err(Error::IOError);
    }
    if status != NET_SOCK_STATUS_EMPTY {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "polling_entry_busy",
        });
        return Err(Error::IOError);
    }

    let req_id = if msg.req_id != 0 {
        msg.req_id
    } else {
        next_req_id(&hdr.seq)
    };

    entry.opcode = msg.opcode;
    entry.errno = msg.errno;
    entry.set_trace_id(msg.trace_id);
    entry.req_id = req_id;
    entry.sock_id = msg.sock_id;
    entry.local_port = msg.local_port;
    entry.src_ip = msg.src_ip;
    entry.dst_ip = msg.dst_ip;
    entry.src_port = msg.src_port;
    entry.dst_port = msg.dst_port;
    entry.payload_len = msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    entry.payload = msg.payload;

    fence(Ordering::Release);
    v1_u32_store(&entry.status, NET_SOCK_STATUS_READY, Ordering::Release);
    v1_dsb_sy();
    fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }
    v1_u32_store(&hdr.tail, next_tail, Ordering::Release);
    v1_dsb_sy();
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        v1_dsb_sy();
    }

    let push_log_count = if log_prefix == "resp" {
        &RESP_PUSH_LOG_COUNT_V1
    } else {
        &REQ_PUSH_LOG_COUNT_V1
    };
    let ticket = push_log_count.fetch_add(1, Ordering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        let head_entry = unsafe { &*ring_entry_ptr_v1(base_uva, head as usize, layout) };
        let head_status = v1_u32_load(&head_entry.status, Ordering::Acquire);
        let tail_status = v1_u32_load(&entry.status, Ordering::Acquire);
        let payload_len = usize::from(msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16));
        let payload_digest =
            abi::net::network_socket_payload_digest_v1(&msg.payload[..payload_len]);
        let payload_digest = payload_digest.as_bytes();
        serial_println!(
            "[NET][sock] {} push(v1 polling) head={} tail={} next_tail={} opcode={} req_id={} trace_id={} errno={} sock_id={} local_port={} src_port={} dst_port={} payload_len={} payload_digest={:016x}{:016x}{:016x}{:016x} head_status={} tail_status={}",
            log_prefix,
            head,
            tail,
            next_tail,
            msg.opcode,
            req_id,
            msg.trace_id,
            msg.errno,
            msg.sock_id,
            msg.local_port,
            msg.src_port,
            msg.dst_port,
            msg.payload_len,
            digest_word_be(payload_digest, 0),
            digest_word_be(payload_digest, 8),
            digest_word_be(payload_digest, 16),
            digest_word_be(payload_digest, 24),
            head_status,
            tail_status
        );
    }

    Ok(req_id)
}

fn pop_ring_msg_v1(base_uva: usize, layout: RingLayout, out: &mut NetSockRpcMsg) -> Result<()> {
    if base_uva == 0 {
        return Err(Error::NotFound);
    }
    let hdr = unsafe { &mut *(base_uva as *mut NetSockRingHeaderV1) };
    #[cfg(target_arch = "aarch64")]
    {
        // ヘッダのみ先に invalidate し、空リング時の全域キャッシュ維持を避ける。
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    v1_dsb_sy();
    require_header_ready_v1(hdr, layout)?;
    let capacity = hdr.entry_count.max(1);
    let head_raw = v1_u32_load(&hdr.head, Ordering::Acquire);
    let tail_raw = v1_u32_load(&hdr.tail, Ordering::Acquire);
    let head = head_raw % capacity;
    let tail = tail_raw % capacity;
    let slot = head as usize;
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    v1_dsb_sy();
    let entry = unsafe { &mut *ring_entry_ptr_v1(base_uva, slot, layout) };
    let status = v1_u32_load(&entry.status, Ordering::Acquire);
    if head == tail {
        #[cfg(target_arch = "aarch64")]
        {
            if status == NET_SOCK_STATUS_READY {
                mark_net_sock_v1_contam(ContamDetail::EntryStatus {
                    slot: slot as u32,
                    status,
                    head,
                    tail,
                    reason: "stale_tail_ready",
                });
                let _ticket = NET_SOCK_V1_STALE_TAIL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                #[cfg(not(test))]
                if _ticket < 4 || _ticket.is_power_of_two() {
                    serial_println!(
                        "[NET][sock][WARN] v1 stale tail: head={} tail={} status={}",
                        head,
                        tail,
                        status
                    );
                }
                return Err(Error::IOError);
            } else {
                if let Some((slot_index, is_resp)) = v1_slot_from_base(base_uva) {
                    if is_resp {
                        use core::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
                        static V1_POP_DBG: AtomicU32 = AtomicU32::new(0);
                        let ticket = V1_POP_DBG.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                        if NET_SOCK_DEBUG_TRACE && (ticket <= 4 || (ticket & (ticket - 1)) == 0) {
                            serial_println!(
                                "[NET][sock][dbg] v1 pop empty slot={} base=0x{:x} latch={} magic=0x{:x} ver={} count={} stride={} head_raw={} tail_raw={} status={}",
                                slot_index,
                                base_uva,
                                v1_u32_load(&hdr.reserved0, Ordering::Acquire),
                                hdr.magic,
                                hdr.version,
                                hdr.entry_count,
                                hdr.entry_stride,
                                head_raw,
                                tail_raw,
                                status
                            );
                        }
                    }
                }
                if !net_sock_entry_status_valid(status) {
                    mark_net_sock_v1_contam(ContamDetail::EntryStatus {
                        slot: slot as u32,
                        status,
                        head,
                        tail,
                        reason: "empty_entry_status",
                    });
                    return Err(Error::IOError);
                }
                if status == NET_SOCK_STATUS_EMPTY {
                    return Err(Error::NotFound);
                }
                mark_net_sock_v1_contam(ContamDetail::EntryStatus {
                    slot: slot as u32,
                    status,
                    head,
                    tail,
                    reason: "empty_entry_not_empty",
                });
                return Err(Error::IOError);
            }
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            if !net_sock_entry_status_valid(status) {
                mark_net_sock_v1_contam(ContamDetail::EntryStatus {
                    slot: slot as u32,
                    status,
                    head,
                    tail,
                    reason: "empty_entry_status",
                });
                return Err(Error::IOError);
            }
            if status == NET_SOCK_STATUS_EMPTY {
                return Err(Error::NotFound);
            }
            mark_net_sock_v1_contam(ContamDetail::EntryStatus {
                slot: slot as u32,
                status,
                head,
                tail,
                reason: "empty_entry_not_empty",
            });
            return Err(Error::IOError);
        }
    }
    if !net_sock_entry_status_valid(status) {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "entry_status",
        });
        return Err(Error::IOError);
    }
    if status != NET_SOCK_STATUS_READY {
        mark_net_sock_v1_contam(ContamDetail::EntryStatus {
            slot: slot as u32,
            status,
            head,
            tail,
            reason: "entry_not_ready",
        });
        return Err(Error::IOError);
    }
    fence(Ordering::Acquire);
    out.opcode = entry.opcode;
    out.errno = entry.errno;
    out.req_id = entry.req_id;
    out.trace_id = entry.trace_id();
    out.sock_id = entry.sock_id;
    out.local_port = entry.local_port;
    out.src_ip = entry.src_ip;
    out.dst_ip = entry.dst_ip;
    out.src_port = entry.src_port;
    out.dst_port = entry.dst_port;
    out.payload_len = entry.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    out.payload = entry.payload;

    fence(Ordering::Release);
    v1_u32_store(&entry.status, NET_SOCK_STATUS_EMPTY, Ordering::Release);
    v1_dsb_sy();
    fence(Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        // Ensure entry clear is visible before advancing head.
        v1_dsb_sy();
    }
    v1_u32_store(&hdr.head, (head + 1) % capacity, Ordering::Release);
    v1_dsb_sy();
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_FLUSH_INVALIDATE,
        );
        // Ensure header/head update is globally visible.
        v1_dsb_sy();
    }
    Ok(())
}

fn peek_ring_msg_v1(base_uva: usize, layout: RingLayout, out: &mut NetSockRpcMsg) -> Result<()> {
    let hdr = unsafe { &*(base_uva as *const NetSockRingHeaderV1) };
    #[cfg(target_arch = "aarch64")]
    {
        maybe_cache_maint_v1_range(
            base_uva,
            0,
            core::mem::size_of::<NetSockRingHeaderV1>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    v1_dsb_sy();
    require_header_ready_v1(hdr, layout)?;
    let capacity = hdr.entry_count.max(1);
    let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
    let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
    if head == tail {
        return Err(Error::NotFound);
    }
    let slot = head as usize;
    #[cfg(target_arch = "aarch64")]
    {
        let entry_off = layout.entry_offset + slot * layout.entry_stride;
        maybe_cache_maint_v1_range(
            base_uva,
            entry_off,
            size_of::<NetSockRpcEntry>(),
            CACHE_MAINT_INVALIDATE,
        );
    }
    v1_dsb_sy();
    let entry = unsafe { &*ring_entry_ptr_v1(base_uva, slot, layout) };
    let status = v1_u32_load(&entry.status, Ordering::Acquire);
    if !net_sock_entry_status_valid(status) || status != NET_SOCK_STATUS_READY {
        return Err(Error::IOError);
    }
    fence(Ordering::Acquire);
    out.opcode = entry.opcode;
    out.errno = entry.errno;
    out.req_id = entry.req_id;
    out.trace_id = entry.trace_id();
    out.sock_id = entry.sock_id;
    out.local_port = entry.local_port;
    out.src_ip = entry.src_ip;
    out.dst_ip = entry.dst_ip;
    out.src_port = entry.src_port;
    out.dst_port = entry.dst_port;
    out.payload_len = entry.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16);
    out.payload = entry.payload;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_socket_pages_require_one_cpu_only_channel_and_no_declared_slots() {
        use super::{Capability, Rights, legacy_socket_pages};
        let cpu = (Rights::R | Rights::W | Rights::T).bits();
        let pages = |rights| {
            (0..4)
                .map(|i| Capability {
                    res_id: 100 + i,
                    rights,
                    mac: u64::from(i + 1),
                })
                .collect::<Vec<_>>()
        };
        assert!(legacy_socket_pages(&pages(cpu), false).is_ok());
        assert!(legacy_socket_pages(&pages(cpu), true).is_err());
        assert!(legacy_socket_pages(&pages(cpu | Rights::D.bits()), false).is_err());
        let mut ambiguous = pages(cpu);
        ambiguous.push(Capability {
            res_id: 999,
            rights: cpu,
            mac: 8,
        });
        assert!(legacy_socket_pages(&ambiguous, false).is_err());
    }

    use super::*;
    use libos_common::xchan::DoorbellGovernorConfig;
    use std::alloc::{Layout, alloc_zeroed, dealloc};

    struct AlignedBuf {
        ptr: *mut u8,
        layout: Layout,
    }

    impl AlignedBuf {
        fn new(size: usize, align: usize) -> Self {
            let layout = Layout::from_size_align(size, align).expect("layout");
            let ptr = unsafe { alloc_zeroed(layout) };
            assert!(!ptr.is_null(), "alloc failed");
            Self { ptr, layout }
        }

        fn as_usize(&self) -> usize {
            self.ptr as usize
        }
    }

    impl Drop for AlignedBuf {
        fn drop(&mut self) {
            unsafe {
                dealloc(self.ptr, self.layout);
            }
        }
    }

    fn alloc_ring_buf() -> AlignedBuf {
        let size = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
        AlignedBuf::new(size, 4096)
    }

    #[test]
    fn netsock_rpc_msg_v0_roundtrip_preserves_trace_id() {
        // Its push signals event 1 of the shared test event counters.
        let _guard = V1_CLIENT_TEST_LOCK.lock();
        let layout = layout();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header(base, layout);
        install_test_doorbell_cap(base as *mut NetSockRingHeader);

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        msg.req_id = 123;
        msg.trace_id = 0x1122_3344_5566_7788;
        msg.sock_id = 7;
        msg.dst_ip = [10, 0, 2, 2];
        msg.dst_port = 10002;
        msg.payload_len = 3;
        msg.payload[..3].copy_from_slice(b"abc");

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let req_id = push_ring_msg(
            base,
            layout,
            &msg,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "req",
        )
        .expect("push ok");
        assert_eq!(req_id, msg.req_id);

        let mut out = NetSockRpcMsg::default();
        pop_ring_msg(base, layout, &mut out).expect("pop ok");
        assert_eq!(out.req_id, msg.req_id);
        assert_eq!(out.trace_id, msg.trace_id);
    }

    #[test]
    fn netsock_rpc_msg_v1_peek_preserves_head_and_payload() {
        // Its push signals event 1 of the shared test event counters.
        let _guard = V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        REQ_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        msg.req_id = 125;
        msg.trace_id = 0x0102_0304_0506_0708;
        msg.payload_len = 4;
        msg.payload[..4].copy_from_slice(b"peek");

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);
        push_ring_msg_v1(
            base,
            layout,
            &msg,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "req",
        )
        .expect("push ok");

        let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
        assert_eq!(v1_u32_load(&hdr.head, Ordering::Acquire), 0);
        let mut peeked = NetSockRpcMsg::default();
        peek_ring_msg_v1(base, layout, &mut peeked).expect("peek ok");
        assert_eq!(peeked.req_id, msg.req_id);
        assert_eq!(peeked.trace_id, msg.trace_id);
        assert_eq!(&peeked.payload[..4], b"peek");
        assert_eq!(v1_u32_load(&hdr.head, Ordering::Acquire), 0);

        let mut popped = NetSockRpcMsg::default();
        pop_ring_msg_v1(base, layout, &mut popped).expect("pop ok");
        assert_eq!(popped.req_id, msg.req_id);
        assert_eq!(v1_u32_load(&hdr.head, Ordering::Acquire), 1);
    }

    #[test]
    fn netsock_v1_heartbeat_doorbell_uses_separate_publish_slot_from_response() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        install_test_heartbeat_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);

        let resp_cache = Mutex::new(None);
        let hb_cache = Mutex::new(None);
        let resp_log = AtomicUsize::new(0);
        let hb_log = AtomicUsize::new(0);

        let resp = try_load_doorbell_cap_from_header_v1(
            base as *const NetSockRingHeaderV1,
            &resp_cache,
            None,
            "resp",
            &resp_log,
        )
        .expect("load response doorbell");
        let heartbeat = try_load_heartbeat_doorbell_cap_from_header_v1(
            base as *const NetSockRingHeaderV1,
            &hb_cache,
            "resp",
            &hb_log,
        )
        .expect("load heartbeat doorbell");

        assert_ne!(cap_res_id(&resp), cap_res_id(&heartbeat));
    }

    #[test]
    fn netsock_v1_rejects_aliased_heartbeat_and_response_doorbells_from_header() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        let hdr = unsafe { &mut *header_ptr };
        let packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
        let mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
        unsafe {
            core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_packed, packed);
            core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_mac, mac);
        }
        v1_u32_store(&hdr.heartbeat_doorbell_ready, 1, Ordering::Release);

        let resp_cache = Mutex::new(None);
        let hb_cache = Mutex::new(None);
        let resp_log = AtomicUsize::new(0);
        let hb_log = AtomicUsize::new(0);

        assert_eq!(
            try_load_doorbell_cap_from_header_v1(
                header_ptr as *const NetSockRingHeaderV1,
                &resp_cache,
                None,
                "resp",
                &resp_log,
            ),
            Err(Error::IOError)
        );
        assert_eq!(
            try_load_heartbeat_doorbell_cap_from_header_v1(
                header_ptr as *const NetSockRingHeaderV1,
                &hb_cache,
                "resp",
                &hb_log,
            ),
            Err(Error::IOError)
        );
    }

    #[test]
    fn netsock_v1_rejects_heartbeat_header_alias_with_live_response_lane() {
        let _guard = V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        let header_ptr = base as *mut NetSockRingHeaderV1;
        install_test_doorbell_cap_v1(header_ptr);
        let hdr = unsafe { &mut *header_ptr };
        let packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
        let mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
        unsafe {
            core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_packed, packed);
            core::ptr::write_volatile(&mut hdr.heartbeat_doorbell_mac, mac);
        }
        v1_u32_store(&hdr.heartbeat_doorbell_ready, 1, Ordering::Release);

        let live_response = Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        };
        *RESP_DOORBELL_CAP_V1.lock() = Some(live_response);
        RESP_DOORBELL_EVENT_ID_V1.store(
            libos_common::eventtx::event_id_of(&live_response),
            Ordering::Release,
        );

        let hb_cache = Mutex::new(None);
        let hb_log = AtomicUsize::new(0);
        assert_eq!(
            try_load_heartbeat_doorbell_cap_from_header_v1(
                header_ptr as *const NetSockRingHeaderV1,
                &hb_cache,
                "resp",
                &hb_log,
            ),
            Err(Error::IOError)
        );

        *RESP_DOORBELL_CAP_V1.lock() = None;
        RESP_DOORBELL_EVENT_ID_V1.store(0, Ordering::Release);
        RESP_DOORBELL_LAST_TOTAL_V1.store(0, Ordering::Release);
    }

    #[test]
    fn netsock_rpc_msg_v0_rejects_push_without_doorbell() {
        let layout = layout();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header(base, layout);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );
    }

    #[test]
    fn netsock_rpc_msg_v0_rejects_push_with_corrupt_header_as_ioerror() {
        let layout = layout();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header(base, layout);
        install_test_doorbell_cap(base as *mut NetSockRingHeader);

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeader) };
        hdr.magic = 0;

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );
    }

    #[test]
    fn netsock_rpc_msg_v0_signal_failure_poisons_ring_after_publish_attempt() {
        let layout = layout();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header(base, layout);
        install_test_doorbell_cap(base as *mut NetSockRingHeader);
        TEST_SIGNAL_RING_DOORBELL_FAIL.set(true);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );

        let mut out = NetSockRpcMsg::default();
        assert_eq!(pop_ring_msg(base, layout, &mut out), Err(Error::IOError));
    }

    #[test]
    fn netsock_rpc_msg_v0_pop_rejects_corrupt_header_as_ioerror() {
        let layout = layout();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header(base, layout);

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeader) };
        hdr.magic = 0;

        let mut out = NetSockRpcMsg::default();
        assert_eq!(pop_ring_msg(base, layout, &mut out), Err(Error::IOError));
    }

    #[test]
    fn netsock_rpc_msg_v1_rejects_push_without_doorbell() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg_v1(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );
    }

    #[test]
    fn netsock_rpc_msg_v1_signal_failure_poisons_ring_after_publish_attempt() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        REQ_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);
        TEST_SIGNAL_RING_DOORBELL_FAIL.set(true);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg_v1(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );

        let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
        assert_eq!(hdr.magic, 0);
        assert_eq!(hdr.version, 0);
        assert_eq!(v1_u32_load(&hdr.reserved0, Ordering::Acquire), 0);
    }

    #[test]
    fn netsock_rpc_msg_v1_signal_failure_invalidates_cached_doorbell() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        REQ_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);
        TEST_SIGNAL_RING_DOORBELL_FAIL.set(true);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        let doorbell_cache = Mutex::new(Some(Capability {
            res_id: 1,
            rights: 1,
            mac: 1,
        }));
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        assert_eq!(
            push_ring_msg_v1(
                base,
                layout,
                &msg,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "req",
            ),
            Err(Error::IOError)
        );
        assert!(doorbell_cache.lock().is_none());
    }

    #[test]
    fn netsock_rpc_msg_v1_pop_rejects_corrupt_header_as_ioerror() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
        hdr.magic = 0;

        let mut out = NetSockRpcMsg::default();
        assert_eq!(pop_ring_msg_v1(base, layout, &mut out), Err(Error::IOError));
    }

    #[test]
    fn netsock_rpc_msg_v1_pop_rejects_non_ready_entry_as_ioerror() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
        v1_u32_store(&hdr.head, 0, Ordering::Release);
        v1_u32_store(&hdr.tail, 1, Ordering::Release);

        let entry = unsafe { &mut *ring_entry_ptr_v1(base, 0, layout) };
        v1_u32_store(&entry.status, NET_SOCK_STATUS_EMPTY, Ordering::Release);

        let mut out = NetSockRpcMsg::default();
        assert_eq!(pop_ring_msg_v1(base, layout, &mut out), Err(Error::IOError));
    }

    #[test]
    fn client_v1_response_pop_preserves_ring_when_doorbell_lane_unavailable() {
        let _guard = V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        reset_resp_doorbell_event_id_v1();

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
        v1_u32_store(&hdr.head, 0, Ordering::Release);
        v1_u32_store(&hdr.tail, 1, Ordering::Release);

        let entry = unsafe { &mut *ring_entry_ptr_v1(base, 0, layout) };
        entry.req_id = 0x44;
        entry.opcode = NetSockOpcode::Bind as u32;
        v1_u32_store(&entry.status, NET_SOCK_STATUS_READY, Ordering::Release);

        let mut out = NetSockRpcMsg::default();
        assert_eq!(
            pop_client_response_v1(base, layout, &mut out),
            Err(Error::IOError)
        );
        assert_eq!(out.req_id, 0);
        assert_eq!(hdr.head.load(Ordering::Acquire), 0);
        assert_eq!(entry.status.load(Ordering::Acquire), NET_SOCK_STATUS_READY);
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn netsock_rpc_msg_v1_rejects_stale_tail_ready_run_as_io_error() {
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);

        let hdr = unsafe { &mut *(base as *mut NetSockRingHeaderV1) };
        let entry0 = unsafe { &mut *ring_entry_ptr_v1(base, 0, layout) };
        entry0.opcode = NetSockOpcode::Recv as u32;
        entry0.req_id = 501;
        entry0.payload_len = 0;
        v1_u32_store(&entry0.status, NET_SOCK_STATUS_READY, Ordering::Release);

        let entry1 = unsafe { &mut *ring_entry_ptr_v1(base, 1, layout) };
        entry1.opcode = NetSockOpcode::Send as u32;
        entry1.req_id = 502;
        entry1.payload_len = 0;
        v1_u32_store(&entry1.status, NET_SOCK_STATUS_READY, Ordering::Release);

        v1_u32_store(&hdr.head, 0, Ordering::Release);
        v1_u32_store(&hdr.tail, 0, Ordering::Release);

        let mut first = NetSockRpcMsg::default();
        assert_eq!(
            pop_ring_msg_v1(base, layout, &mut first),
            Err(Error::IOError)
        );
        assert_eq!(v1_u32_load(&hdr.tail, Ordering::Acquire), 0);
    }
}
