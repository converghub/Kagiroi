//! Telemetry ring (shared-mem + doorbell) for DiagnosticsOS.
//!
//! 圏論的に安全な最小構成:
//! - Presence (Present/Missing) を object とみなし、遷移を射として閉じる。
//! - WaitSet を単位元とするモノイドと直積し、空集合を返さない。
//! - JSONL 変換は副作用のない全域関数として提供する。

extern crate alloc;

use alloc::string::String;
use core::cmp::min;
use core::fmt::Write;
use core::mem::{align_of, size_of};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering, fence};

use crate::cap::Capability;
use crate::flow_telemetry::{GateFlowTelemetryV1, XchanFlowTelemetryV1};
use crate::proc::ProcStatsSnapshotV1;
use crate::task::WaitSet;
use crate::{Error, Result};
use abi::TelemetryV1;
use abi::eventtx::EventTxStatsV1;

pub const TELEMETRY_RING_MAGIC: u32 = 0x544C_4D52; // "TLMR"
pub const TELEMETRY_RING_VERSION_V1: u32 = 1;
pub const TELEMETRY_FRAME_VERSION_V1: u32 = 1;
pub const TELEMETRY_RING_VERSION_V2: u32 = 2;
pub const TELEMETRY_FRAME_VERSION_V2: u32 = 2;

pub const OPS_STATUS_VERSION_V1: u32 = 1;
pub const OPS_TIMEBASE_UNKNOWN: u8 = 0;
pub const OPS_TIMEBASE_MONO_MS: u8 = 1;
pub const OPS_EXPECTED_APP_ID_MAX: usize = 64;

pub const OPS_ERR_NONE: u32 = 0;
pub const OPS_ERR_PARSE: u32 = 1;
pub const OPS_ERR_INVALID: u32 = 2;
pub const OPS_ERR_UNAUTHORIZED: u32 = 3;
pub const OPS_ERR_RATE_LIMIT: u32 = 4;
pub const OPS_ERR_METHOD: u32 = 5;
pub const OPS_ERR_TOO_LARGE: u32 = 6;
pub const OPS_ERR_INTERNAL: u32 = 7;

// Preserve the telemetry queue's capacity. The fifth delegated page carries
// the one-shot Display -> Diagnostics -> Display hello-hotload receipt transaction.
const TELEMETRY_FRAME_PAGE_COUNT: usize = 4;
pub const TELEMETRY_RING_PAGE_COUNT: usize =
    TELEMETRY_FRAME_PAGE_COUNT + if cfg!(target_arch = "aarch64") { 1 } else { 0 };
pub const TELEMETRY_RING_PAGE_SIZE: usize = 4096;
// AArch64 userhi12 UVA (L1=12) to satisfy map_caps constraints.
// Keep away from SURF v2 backbuffer window (0x0000_0003_3800_0000+).
#[cfg(not(target_arch = "wasm32"))]
pub const TELEMETRY_RING_BASE_UVA: usize = 0x0000_0003_2F00_0000;
#[cfg(not(target_arch = "wasm32"))]
pub const HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA: usize =
    TELEMETRY_RING_BASE_UVA + TELEMETRY_FRAME_PAGE_COUNT * TELEMETRY_RING_PAGE_SIZE;

/// Returns the mapping location in the current execution domain. An empty
/// browser staging window has no boot records or granted device authority.
#[inline]
pub fn telemetry_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        TELEMETRY_RING_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use kagiroi_rt::wasm_window::Window;
        static mut WINDOW: Window<{ TELEMETRY_RING_PAGE_COUNT * TELEMETRY_RING_PAGE_SIZE }> =
            Window([0; TELEMETRY_RING_PAGE_COUNT * TELEMETRY_RING_PAGE_SIZE]);
        core::ptr::addr_of_mut!(WINDOW) as usize
    }
}
pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::telemetry_ring_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

// Marker for diagnostics shared pages: R/W/D/S (avoid net-socket v1 pool).
// Rights::R(1) | Rights::W(2) | Rights::S(32) | Rights::D(64)
pub const TELEMETRY_RING_RIGHTS_BITS: u32 = (1 << 0) | (1 << 1) | (1 << 5) | (1 << 6);

pub const TELEMETRY_ENTRY_STATUS_EMPTY: u32 = 0;
pub const TELEMETRY_ENTRY_STATUS_READY: u32 = 1;

// Shared diagnostic flags (latched; low 32-bit payload stored in header.reserved[1]).
pub const DIAG_FLAGS_MAGIC: u64 = 0x4449_4147_464C_4147; // "DIAGFLAG"
pub const DIAG_FLAG_NETSOCK_V1: u32 = 1 << 0;
pub const DIAG_FLAG_VIRTIO_QUEUE: u32 = 1 << 1;
pub const DIAG_FLAG_DOORBELL_MONO: u32 = 1 << 2;
pub const DIAG_FLAG_BOOTCHK_LIBOS_EARLY: u32 = 1 << 3;
pub const DIAG_FLAG_BOOTCHK_RUNTIME_PREUNLOCK: u32 = 1 << 4;

static DIAG_RING_MAPPED: AtomicBool = AtomicBool::new(false);
static DIAG_FLAGS_LOCAL: AtomicU32 = AtomicU32::new(0);

bitflags::bitflags! {
    #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TelemetryFrameFlags: u32 {
        const DOORBELL = 1 << 0;
        const GATE = 1 << 1;
        const XCHAN = 1 << 2;
        const OPS = 1 << 3;
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OpsStatusV1 {
    pub version: u32,
    pub ready: u8,
    pub port: u16,
    pub timebase: u8,
    pub last_rx_ms: u64,
    pub last_tx_ms: u64,
    pub rx_total: u64,
    pub tx_total: u64,
    pub inflight: u32,
    pub sendq_len: u32,
    pub rate_limited_total: u64,
    pub dedupe_hit_total: u64,
    pub last_err_code: u32,
    pub last_err_ms: u64,
    pub wayland_hint_seq: u64,
    pub wayland_hint_app_id_len: u8,
    pub wayland_hint_app_id: [u8; OPS_EXPECTED_APP_ID_MAX],
}

impl OpsStatusV1 {
    pub fn new() -> Self {
        Self {
            version: OPS_STATUS_VERSION_V1,
            ..Self::default()
        }
    }

    pub fn clear_wayland_hint(&mut self) {
        self.wayland_hint_seq = 0;
        self.wayland_hint_app_id_len = 0;
        self.wayland_hint_app_id = [0; OPS_EXPECTED_APP_ID_MAX];
    }

    pub fn set_wayland_hint(&mut self, seq: u64, app_id: &str) -> bool {
        self.clear_wayland_hint();
        let Some(validated) = validate_wayland_hint_app_id(app_id) else {
            return false;
        };
        if seq == 0 {
            return false;
        }
        let bytes = validated.as_bytes();
        let take = min(bytes.len(), self.wayland_hint_app_id.len());
        self.wayland_hint_app_id[..take].copy_from_slice(&bytes[..take]);
        self.wayland_hint_app_id_len = take as u8;
        self.wayland_hint_seq = seq;
        true
    }

    pub fn wayland_hint(&self) -> Option<(u64, &str)> {
        if self.wayland_hint_seq == 0 {
            return None;
        }
        let len = min(
            self.wayland_hint_app_id_len as usize,
            self.wayland_hint_app_id.len(),
        );
        if len == 0 {
            return None;
        }
        let app_id = core::str::from_utf8(&self.wayland_hint_app_id[..len]).ok()?;
        let validated = validate_wayland_hint_app_id(app_id)?;
        if validated.len() != len {
            return None;
        }
        Some((self.wayland_hint_seq, validated))
    }
}

impl Default for OpsStatusV1 {
    fn default() -> Self {
        Self {
            version: 0,
            ready: 0,
            port: 0,
            timebase: OPS_TIMEBASE_UNKNOWN,
            last_rx_ms: 0,
            last_tx_ms: 0,
            rx_total: 0,
            tx_total: 0,
            inflight: 0,
            sendq_len: 0,
            rate_limited_total: 0,
            dedupe_hit_total: 0,
            last_err_code: 0,
            last_err_ms: 0,
            wayland_hint_seq: 0,
            wayland_hint_app_id_len: 0,
            wayland_hint_app_id: [0; OPS_EXPECTED_APP_ID_MAX],
        }
    }
}

fn validate_wayland_hint_app_id(app_id: &str) -> Option<&str> {
    let trimmed = app_id.trim();
    if trimmed.is_empty() || !trimmed.is_ascii() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    Some(trimmed)
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.bytes() {
        match ch {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(ch as char),
            _ => {
                let _ = write!(out, "\\u{:04x}", ch);
            }
        }
    }
    out.push('"');
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TelemetryFrameV1 {
    pub version: u32,
    pub flags: u32,
    pub seq: u64,
    pub monotonic_ms: u64,
    pub telemetry: TelemetryV1,
    pub proc_header: ProcStatsSnapshotV1,
    pub doorbell: EventTxStatsV1,
    pub gate: GateFlowTelemetryV1,
    pub xchan: XchanFlowTelemetryV1,
}

impl TelemetryFrameV1 {
    pub fn new(
        seq: u64,
        monotonic_ms: u64,
        telemetry: TelemetryV1,
        proc_header: ProcStatsSnapshotV1,
    ) -> Self {
        Self {
            version: TELEMETRY_FRAME_VERSION_V1,
            flags: 0,
            seq,
            monotonic_ms,
            telemetry,
            proc_header,
            doorbell: EventTxStatsV1::default(),
            gate: GateFlowTelemetryV1::default(),
            xchan: XchanFlowTelemetryV1::default(),
        }
    }

    pub fn with_doorbell(mut self, doorbell: EventTxStatsV1) -> Self {
        self.flags |= TelemetryFrameFlags::DOORBELL.bits();
        self.doorbell = doorbell;
        self
    }

    pub fn with_gate(mut self, gate: GateFlowTelemetryV1) -> Self {
        self.flags |= TelemetryFrameFlags::GATE.bits();
        self.gate = gate;
        self
    }

    pub fn with_xchan(mut self, xchan: XchanFlowTelemetryV1) -> Self {
        self.flags |= TelemetryFrameFlags::XCHAN.bits();
        self.xchan = xchan;
        self
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TelemetryFrameV2 {
    pub version: u32,
    pub flags: u32,
    pub seq: u64,
    pub monotonic_ms: u64,
    pub trace_id: u64,
    pub telemetry: TelemetryV1,
    pub proc_header: ProcStatsSnapshotV1,
    pub doorbell: EventTxStatsV1,
    pub gate: GateFlowTelemetryV1,
    pub xchan: XchanFlowTelemetryV1,
    pub ops: OpsStatusV1,
}

impl TelemetryFrameV2 {
    pub fn new(
        seq: u64,
        monotonic_ms: u64,
        telemetry: TelemetryV1,
        proc_header: ProcStatsSnapshotV1,
    ) -> Self {
        Self {
            version: TELEMETRY_FRAME_VERSION_V2,
            flags: 0,
            seq,
            monotonic_ms,
            trace_id: 0,
            telemetry,
            proc_header,
            doorbell: EventTxStatsV1::default(),
            gate: GateFlowTelemetryV1::default(),
            xchan: XchanFlowTelemetryV1::default(),
            ops: OpsStatusV1::default(),
        }
    }

    pub fn with_trace_id(mut self, trace_id: u64) -> Self {
        self.trace_id = trace_id;
        self
    }

    pub fn with_doorbell(mut self, doorbell: EventTxStatsV1) -> Self {
        self.flags |= TelemetryFrameFlags::DOORBELL.bits();
        self.doorbell = doorbell;
        self
    }

    pub fn with_gate(mut self, gate: GateFlowTelemetryV1) -> Self {
        self.flags |= TelemetryFrameFlags::GATE.bits();
        self.gate = gate;
        self
    }

    pub fn with_xchan(mut self, xchan: XchanFlowTelemetryV1) -> Self {
        self.flags |= TelemetryFrameFlags::XCHAN.bits();
        self.xchan = xchan;
        self
    }

    pub fn with_ops(mut self, ops: OpsStatusV1) -> Self {
        self.flags |= TelemetryFrameFlags::OPS.bits();
        self.ops = ops;
        self
    }

    pub fn from_v1(frame: &TelemetryFrameV1) -> Self {
        Self {
            version: frame.version,
            flags: frame.flags & !TelemetryFrameFlags::OPS.bits(),
            seq: frame.seq,
            monotonic_ms: frame.monotonic_ms,
            trace_id: 0,
            telemetry: frame.telemetry,
            proc_header: frame.proc_header,
            doorbell: frame.doorbell,
            gate: frame.gate,
            xchan: frame.xchan,
            ops: OpsStatusV1::default(),
        }
    }
}

impl TelemetryFrameV1 {
    pub fn from_v2(frame: &TelemetryFrameV2) -> Self {
        Self {
            version: TELEMETRY_FRAME_VERSION_V1,
            flags: frame.flags & !TelemetryFrameFlags::OPS.bits(),
            seq: frame.seq,
            monotonic_ms: frame.monotonic_ms,
            telemetry: frame.telemetry,
            proc_header: frame.proc_header,
            doorbell: frame.doorbell,
            gate: frame.gate,
            xchan: frame.xchan,
        }
    }
}

#[repr(C)]
pub struct TelemetryRingHeaderV1 {
    pub magic: u32,
    pub version: u32,
    pub entry_count: u32,
    pub entry_stride: u32,
    pub head: AtomicU32,
    pub tail: AtomicU32,
    pub seq: AtomicU64,
    pub drops: AtomicU64,
    pub doorbell_ready: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
    pub reserved: [u64; 2],
}

#[repr(C)]
pub struct TelemetryRingHeaderV2 {
    pub magic: u32,
    pub version: u32,
    pub entry_count: u32,
    pub entry_stride: u32,
    pub head: AtomicU32,
    pub tail: AtomicU32,
    pub seq: AtomicU64,
    pub drops: AtomicU64,
    pub doorbell_ready: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
    pub reserved: [u64; 2],
}

#[repr(C)]
pub struct TelemetryRingEntryV1 {
    pub status: AtomicU32,
    pub frame: TelemetryFrameV1,
}

#[repr(C)]
pub struct TelemetryRingEntryV2 {
    pub status: AtomicU32,
    pub frame: TelemetryFrameV2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelemetryRingLayout {
    pub entry_offset: usize,
    pub entry_stride: usize,
    pub entry_count: u32,
    pub total_bytes: usize,
}

impl TelemetryRingLayout {
    pub fn new() -> Self {
        let total = TELEMETRY_FRAME_PAGE_COUNT * TELEMETRY_RING_PAGE_SIZE;
        let entry_offset = align_up(
            size_of::<TelemetryRingHeaderV1>(),
            align_of::<TelemetryRingEntryV1>(),
        );
        let entry_stride = size_of::<TelemetryRingEntryV1>();
        let avail = total.saturating_sub(entry_offset);
        let entry_count = min((avail / entry_stride) as u32, u32::MAX);
        Self {
            entry_offset,
            entry_stride,
            entry_count,
            total_bytes: total,
        }
    }
}

impl Default for TelemetryRingLayout {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelemetryRingLayoutV2 {
    pub entry_offset: usize,
    pub entry_stride: usize,
    pub entry_count: u32,
    pub total_bytes: usize,
}

impl TelemetryRingLayoutV2 {
    pub fn new() -> Self {
        let total = TELEMETRY_FRAME_PAGE_COUNT * TELEMETRY_RING_PAGE_SIZE;
        let entry_offset = align_up(
            size_of::<TelemetryRingHeaderV2>(),
            align_of::<TelemetryRingEntryV2>(),
        );
        let entry_stride = size_of::<TelemetryRingEntryV2>();
        let avail = total.saturating_sub(entry_offset);
        let entry_count = min((avail / entry_stride) as u32, u32::MAX);
        Self {
            entry_offset,
            entry_stride,
            entry_count,
            total_bytes: total,
        }
    }
}

impl Default for TelemetryRingLayoutV2 {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
pub fn header_ptr(base_uva: usize) -> *mut TelemetryRingHeaderV1 {
    base_uva as *mut TelemetryRingHeaderV1
}

#[inline]
pub fn header_ptr_v2(base_uva: usize) -> *mut TelemetryRingHeaderV2 {
    base_uva as *mut TelemetryRingHeaderV2
}

#[inline]
pub fn entry_ptr(
    base_uva: usize,
    layout: TelemetryRingLayout,
    slot: usize,
) -> *mut TelemetryRingEntryV1 {
    (base_uva + layout.entry_offset + slot * layout.entry_stride) as *mut TelemetryRingEntryV1
}

#[inline]
pub fn entry_ptr_v2(
    base_uva: usize,
    layout: TelemetryRingLayoutV2,
    slot: usize,
) -> *mut TelemetryRingEntryV2 {
    (base_uva + layout.entry_offset + slot * layout.entry_stride) as *mut TelemetryRingEntryV2
}

#[inline]
fn align_up(value: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (value + (align - 1)) & !(align - 1)
}

pub fn init_consumer_header(base_uva: usize, layout: TelemetryRingLayout) {
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    hdr.magic = TELEMETRY_RING_MAGIC;
    hdr.version = TELEMETRY_RING_VERSION_V1;
    hdr.entry_count = layout.entry_count.max(1);
    hdr.entry_stride = layout.entry_stride as u32;
    hdr.head.store(0, Ordering::Release);
    hdr.tail.store(0, Ordering::Release);
    hdr.seq.store(0, Ordering::Release);
    hdr.drops.store(0, Ordering::Release);
    hdr.doorbell_ready.store(0, Ordering::Release);
    hdr.doorbell_packed = 0;
    hdr.doorbell_mac = 0;
    hdr.reserved = [DIAG_FLAGS_MAGIC, 0];

    for slot in 0..layout.entry_count as usize {
        let entry = unsafe { &mut *entry_ptr(base_uva, layout, slot) };
        entry
            .status
            .store(TELEMETRY_ENTRY_STATUS_EMPTY, Ordering::Release);
        entry.frame = TelemetryFrameV1::default();
    }
    fence(Ordering::Release);
}

pub fn init_consumer_header_v2(base_uva: usize, layout: TelemetryRingLayoutV2) {
    let hdr = unsafe { &mut *header_ptr_v2(base_uva) };
    hdr.magic = TELEMETRY_RING_MAGIC;
    hdr.version = TELEMETRY_RING_VERSION_V2;
    hdr.entry_count = layout.entry_count.max(1);
    hdr.entry_stride = layout.entry_stride as u32;
    hdr.head.store(0, Ordering::Release);
    hdr.tail.store(0, Ordering::Release);
    hdr.seq.store(0, Ordering::Release);
    hdr.drops.store(0, Ordering::Release);
    hdr.doorbell_ready.store(0, Ordering::Release);
    hdr.doorbell_packed = 0;
    hdr.doorbell_mac = 0;
    hdr.reserved = [DIAG_FLAGS_MAGIC, 0];

    for slot in 0..layout.entry_count as usize {
        let entry = unsafe { &mut *entry_ptr_v2(base_uva, layout, slot) };
        entry
            .status
            .store(TELEMETRY_ENTRY_STATUS_EMPTY, Ordering::Release);
        entry.frame = TelemetryFrameV2::default();
    }
    fence(Ordering::Release);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelemetryRingVersion {
    V1,
    V2,
}

pub fn ring_version(base_uva: usize) -> Option<TelemetryRingVersion> {
    let hdr = unsafe { &*header_ptr(base_uva) };
    if hdr.magic != TELEMETRY_RING_MAGIC {
        return None;
    }
    match hdr.version {
        TELEMETRY_RING_VERSION_V1 => Some(TelemetryRingVersion::V1),
        TELEMETRY_RING_VERSION_V2 => Some(TelemetryRingVersion::V2),
        _ => None,
    }
}

pub fn ring_ready(base_uva: usize) -> bool {
    ring_version(base_uva).is_some()
}

pub fn publish_doorbell_cap(base_uva: usize, cap: &Capability) {
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let packed = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, packed.0);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, packed.1);
    }
    hdr.doorbell_ready.store(1, Ordering::Release);
}

pub fn try_load_doorbell_cap(base_uva: usize) -> Option<Capability> {
    let hdr = unsafe { &*header_ptr(base_uva) };
    if hdr.doorbell_ready.load(Ordering::Acquire) == 0 {
        return None;
    }
    let packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
    let mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
    unpack_cap(packed, mac)
}

fn pack_cap(cap: &Capability) -> (u64, u64) {
    let packed = ((cap.rights as u64) << 32) | (cap.res_id as u64);
    (packed, cap.mac)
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

pub fn ring_dist(tail: u32, head: u32, capacity: u32) -> u32 {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelemetryRingError {
    NotReady,
    /// The producer has published no more records. No state was consumed.
    Empty,
    Full,
    Invalid,
}

// Validate the fixed layout and cursors before classifying an empty
// queue. Modulo would turn an invalid cursor into a valid slot.
fn cursors(
    count: u32,
    stride: u32,
    head: &AtomicU32,
    tail: &AtomicU32,
    expected: (u32, usize),
) -> core::result::Result<(u32, u32), TelemetryRingError> {
    if (count, stride as usize) != expected || count < 2 {
        return Err(TelemetryRingError::Invalid);
    }
    let head = head.load(Ordering::Acquire);
    let tail = tail.load(Ordering::Acquire);
    if head >= count || tail >= count {
        return Err(TelemetryRingError::Invalid);
    }
    Ok((head, tail))
}

pub fn push_frame(
    base_uva: usize,
    layout: TelemetryRingLayout,
    frame: &TelemetryFrameV1,
) -> core::result::Result<u64, TelemetryRingError> {
    if ring_version(base_uva) != Some(TelemetryRingVersion::V1) {
        return Err(TelemetryRingError::NotReady);
    }
    let hdr = unsafe { &*header_ptr(base_uva) };
    if layout != TelemetryRingLayout::new() {
        return Err(TelemetryRingError::Invalid);
    }
    let capacity = layout.entry_count;
    let (head, tail) = cursors(
        hdr.entry_count,
        hdr.entry_stride,
        &hdr.head,
        &hdr.tail,
        (capacity, layout.entry_stride),
    )?;
    let next_tail = (tail + 1) % capacity;
    if next_tail == head {
        hdr.drops.fetch_add(1, Ordering::Relaxed);
        return Err(TelemetryRingError::Full);
    }

    let entry = unsafe { &mut *entry_ptr(base_uva, layout, tail as usize) };
    if entry.status.load(Ordering::Acquire) != TELEMETRY_ENTRY_STATUS_EMPTY {
        hdr.drops.fetch_add(1, Ordering::Relaxed);
        return Err(TelemetryRingError::Full);
    }

    let seq = hdr.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let mut payload = *frame;
    payload.seq = seq;

    entry.frame = payload;
    fence(Ordering::Release);
    entry
        .status
        .store(TELEMETRY_ENTRY_STATUS_READY, Ordering::Release);
    fence(Ordering::Release);
    hdr.tail.store(next_tail, Ordering::Release);
    Ok(seq)
}

pub fn pop_frame(
    base_uva: usize,
    layout: TelemetryRingLayout,
    out: &mut TelemetryFrameV1,
) -> core::result::Result<(), TelemetryRingError> {
    if ring_version(base_uva) != Some(TelemetryRingVersion::V1) {
        return Err(TelemetryRingError::NotReady);
    }
    let hdr = unsafe { &*header_ptr(base_uva) };
    if layout != TelemetryRingLayout::new() {
        return Err(TelemetryRingError::Invalid);
    }
    let capacity = layout.entry_count;
    let (head, tail) = cursors(
        hdr.entry_count,
        hdr.entry_stride,
        &hdr.head,
        &hdr.tail,
        (capacity, layout.entry_stride),
    )?;
    if head == tail {
        return Err(TelemetryRingError::Empty);
    }
    let entry = unsafe { &mut *entry_ptr(base_uva, layout, head as usize) };
    if entry.status.load(Ordering::Acquire) != TELEMETRY_ENTRY_STATUS_READY {
        return Err(TelemetryRingError::Invalid);
    }

    fence(Ordering::Acquire);
    *out = entry.frame;
    fence(Ordering::Release);
    entry
        .status
        .store(TELEMETRY_ENTRY_STATUS_EMPTY, Ordering::Release);
    fence(Ordering::Release);
    hdr.head.store((head + 1) % capacity, Ordering::Release);
    Ok(())
}

pub fn push_frame_v2(
    base_uva: usize,
    layout: TelemetryRingLayoutV2,
    frame: &TelemetryFrameV2,
) -> core::result::Result<u64, TelemetryRingError> {
    if ring_version(base_uva) != Some(TelemetryRingVersion::V2) {
        return Err(TelemetryRingError::NotReady);
    }
    let hdr = unsafe { &*header_ptr_v2(base_uva) };
    if layout != TelemetryRingLayoutV2::new() {
        return Err(TelemetryRingError::Invalid);
    }
    let capacity = layout.entry_count;
    let (head, tail) = cursors(
        hdr.entry_count,
        hdr.entry_stride,
        &hdr.head,
        &hdr.tail,
        (capacity, layout.entry_stride),
    )?;
    let next_tail = (tail + 1) % capacity;
    if next_tail == head {
        hdr.drops.fetch_add(1, Ordering::Relaxed);
        return Err(TelemetryRingError::Full);
    }

    let entry = unsafe { &mut *entry_ptr_v2(base_uva, layout, tail as usize) };
    if entry.status.load(Ordering::Acquire) != TELEMETRY_ENTRY_STATUS_EMPTY {
        hdr.drops.fetch_add(1, Ordering::Relaxed);
        return Err(TelemetryRingError::Full);
    }

    let seq = hdr.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
    let mut payload = *frame;
    payload.seq = seq;

    entry.frame = payload;
    fence(Ordering::Release);
    entry
        .status
        .store(TELEMETRY_ENTRY_STATUS_READY, Ordering::Release);
    fence(Ordering::Release);
    hdr.tail.store(next_tail, Ordering::Release);
    Ok(seq)
}

pub fn pop_frame_v2(
    base_uva: usize,
    layout: TelemetryRingLayoutV2,
    out: &mut TelemetryFrameV2,
) -> core::result::Result<(), TelemetryRingError> {
    if ring_version(base_uva) != Some(TelemetryRingVersion::V2) {
        return Err(TelemetryRingError::NotReady);
    }
    let hdr = unsafe { &*header_ptr_v2(base_uva) };
    if layout != TelemetryRingLayoutV2::new() {
        return Err(TelemetryRingError::Invalid);
    }
    let capacity = layout.entry_count;
    let (head, tail) = cursors(
        hdr.entry_count,
        hdr.entry_stride,
        &hdr.head,
        &hdr.tail,
        (capacity, layout.entry_stride),
    )?;
    if head == tail {
        return Err(TelemetryRingError::Empty);
    }
    let entry = unsafe { &mut *entry_ptr_v2(base_uva, layout, head as usize) };
    if entry.status.load(Ordering::Acquire) != TELEMETRY_ENTRY_STATUS_READY {
        return Err(TelemetryRingError::Invalid);
    }

    fence(Ordering::Acquire);
    *out = entry.frame;
    fence(Ordering::Release);
    entry
        .status
        .store(TELEMETRY_ENTRY_STATUS_EMPTY, Ordering::Release);
    fence(Ordering::Release);
    hdr.head.store((head + 1) % capacity, Ordering::Release);
    Ok(())
}

pub fn push_frame_any(
    base_uva: usize,
    layout_v1: TelemetryRingLayout,
    layout_v2: TelemetryRingLayoutV2,
    frame: &TelemetryFrameV2,
) -> core::result::Result<u64, TelemetryRingError> {
    match ring_version(base_uva) {
        Some(TelemetryRingVersion::V1) => {
            let frame_v1 = TelemetryFrameV1::from_v2(frame);
            push_frame(base_uva, layout_v1, &frame_v1)
        }
        Some(TelemetryRingVersion::V2) => push_frame_v2(base_uva, layout_v2, frame),
        None => Err(TelemetryRingError::NotReady),
    }
}

pub fn pop_frame_any(
    base_uva: usize,
    layout_v1: TelemetryRingLayout,
    layout_v2: TelemetryRingLayoutV2,
    out: &mut TelemetryFrameV2,
) -> core::result::Result<TelemetryRingVersion, TelemetryRingError> {
    match ring_version(base_uva) {
        Some(TelemetryRingVersion::V1) => {
            let mut frame_v1 = TelemetryFrameV1::default();
            pop_frame(base_uva, layout_v1, &mut frame_v1)?;
            *out = TelemetryFrameV2::from_v1(&frame_v1);
            Ok(TelemetryRingVersion::V1)
        }
        Some(TelemetryRingVersion::V2) => {
            pop_frame_v2(base_uva, layout_v2, out)?;
            Ok(TelemetryRingVersion::V2)
        }
        None => Err(TelemetryRingError::NotReady),
    }
}

pub fn drops_total(base_uva: usize) -> u64 {
    let hdr = unsafe { &*header_ptr(base_uva) };
    hdr.drops.load(Ordering::Relaxed)
}

pub fn mark_mapped() {
    DIAG_RING_MAPPED.store(true, Ordering::Release);
}

pub fn is_mapped() -> bool {
    DIAG_RING_MAPPED.load(Ordering::Acquire)
}

pub fn diag_flags_local() -> u32 {
    DIAG_FLAGS_LOCAL.load(Ordering::Acquire)
}

pub fn diag_flags_mark(flag: u32) {
    DIAG_FLAGS_LOCAL.fetch_or(flag, Ordering::Release);
    let _ = diag_flags_sync(telemetry_base());
}

pub fn diag_flags_shared(base_uva: usize) -> u32 {
    if !DIAG_RING_MAPPED.load(Ordering::Acquire) {
        return 0;
    }
    if !ring_ready(base_uva) {
        return 0;
    }
    diag_flags_init(base_uva);
    diag_flags_shared_raw(base_uva)
}

pub fn diag_flags_snapshot(base_uva: usize) -> u32 {
    diag_flags_local() | diag_flags_shared(base_uva)
}

pub fn diag_flags_sync(base_uva: usize) -> bool {
    if !DIAG_RING_MAPPED.load(Ordering::Acquire) {
        return false;
    }
    if !ring_ready(base_uva) {
        return false;
    }
    diag_flags_init(base_uva);
    let local = DIAG_FLAGS_LOCAL.load(Ordering::Acquire);
    if local == 0 {
        return true;
    }
    diag_flags_or_shared(base_uva, local);
    true
}

fn diag_flags_init(base_uva: usize) {
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let magic_ptr = core::ptr::addr_of_mut!(hdr.reserved[0]) as *mut AtomicU64;
    let flags_ptr = core::ptr::addr_of_mut!(hdr.reserved[1]) as *mut AtomicU64;
    let magic = unsafe { (*magic_ptr).load(Ordering::Acquire) };
    if magic == DIAG_FLAGS_MAGIC {
        return;
    }
    if magic != 0 {
        return;
    }
    if unsafe {
        (*magic_ptr)
            .compare_exchange(0, DIAG_FLAGS_MAGIC, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    } {
        unsafe {
            (*flags_ptr).store(0, Ordering::Release);
        }
    }
}

fn diag_flags_shared_raw(base_uva: usize) -> u32 {
    let hdr = unsafe { &*header_ptr(base_uva) };
    let magic_ptr = core::ptr::addr_of!(hdr.reserved[0]) as *const AtomicU64;
    let magic = unsafe { (*magic_ptr).load(Ordering::Acquire) };
    if magic != DIAG_FLAGS_MAGIC {
        return 0;
    }
    let flags_ptr = core::ptr::addr_of!(hdr.reserved[1]) as *const AtomicU64;
    let flags = unsafe { (*flags_ptr).load(Ordering::Acquire) };
    (flags & 0xFFFF_FFFF) as u32
}

fn diag_flags_or_shared(base_uva: usize, flags: u32) {
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let flags_ptr = core::ptr::addr_of_mut!(hdr.reserved[1]) as *mut AtomicU64;
    unsafe {
        (*flags_ptr).fetch_or(flags as u64, Ordering::AcqRel);
    }
}

/// # Safety
///
/// `boot_info` must be non-null and point to a mapped, valid `BootInfo` for
/// the duration of this call.
pub unsafe fn select_ring_caps_from_bootinfo(
    boot_info: *const crate::bootinfo::BootInfo,
) -> Result<[Capability; TELEMETRY_RING_PAGE_COUNT]> {
    unsafe {
        let boot = crate::bootinfo::BootInfo::from_ptr(boot_info.cast::<u8>())
            .ok_or(Error::InvalidArgument)?;
        if let Some(slice) = boot.telemetry_ring_caps() {
            if slice.len() < TELEMETRY_RING_PAGE_COUNT {
                return Err(Error::NotFound);
            }
            let mut out = [Capability::default(); TELEMETRY_RING_PAGE_COUNT];
            for (idx, cap) in slice
                .iter()
                .copied()
                .take(TELEMETRY_RING_PAGE_COUNT)
                .enumerate()
            {
                if cap.rights != TELEMETRY_RING_RIGHTS_BITS {
                    return Err(Error::InvalidArgument);
                }
                out[idx] = cap;
            }
            return Ok(out);
        }

        let caps = boot.cap_array();
        let mut found: alloc::vec::Vec<(u32, Capability)> = alloc::vec::Vec::new();
        for cap in caps.iter().copied() {
            let res = crate::resid::ResId::new(cap.res_id);
            if res.ty() != 0x0 {
                continue;
            }
            if cap.rights != TELEMETRY_RING_RIGHTS_BITS {
                continue;
            }
            found.push((res.payload(), cap));
        }
        if found.len() < TELEMETRY_RING_PAGE_COUNT {
            return Err(Error::NotFound);
        }
        found.sort_by_key(|(pfn, _)| *pfn);

        let mut best_start = None;
        for idx in 0..=found.len().saturating_sub(TELEMETRY_RING_PAGE_COUNT) {
            let base = found[idx].0;
            let mut ok = true;
            for off in 1..TELEMETRY_RING_PAGE_COUNT {
                if found[idx + off].0 != base.saturating_add(off as u32) {
                    ok = false;
                    break;
                }
            }
            if ok {
                best_start = Some(idx);
                break;
            }
        }
        let start = best_start.ok_or(Error::NotFound)?;
        let mut out = [Capability::default(); TELEMETRY_RING_PAGE_COUNT];
        for i in 0..TELEMETRY_RING_PAGE_COUNT {
            out[i] = found[start + i].1;
        }
        Ok(out)
    }
}

/// Telemetry frame -> JSONL (single-line JSON, no trailing newline).
pub fn telemetry_frame_to_jsonl(frame: &TelemetryFrameV2) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"v\":{},\"seq\":{},\"ts_ms\":{},\"trace_id\":{},\"telemetry\":{{\"version\":{},\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_addr\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},\"proc\":{{\"version\":{},\"total\":{},\"active\":{},\"returned\":{},\"running\":{},\"truncated\":{},\"scheduler_ticks\":{}}},",
        frame.version,
        frame.seq,
        frame.monotonic_ms,
        frame.trace_id,
        frame.telemetry.version,
        frame.telemetry.scheduler_ticks,
        frame.telemetry.quantum_preempts,
        frame.telemetry.user_page_faults,
        frame.telemetry.last_user_page_fault_addr,
        frame.telemetry.last_user_page_fault_code,
        frame.telemetry.last_user_page_fault_pid,
        frame.proc_header.version,
        frame.proc_header.total_slots,
        frame.proc_header.active_count,
        frame.proc_header.returned_count,
        frame.proc_header.running_count,
        frame.proc_header.truncated_count,
        frame.proc_header.scheduler_ticks,
    );

    if frame.flags & TelemetryFrameFlags::DOORBELL.bits() != 0 {
        let _ = write!(
            out,
            "\"doorbell\":{{\"version\":{},\"active\":{},\"total\":{},\"suppressed\":{},\"coalesced\":{}}},",
            frame.doorbell.version,
            frame.doorbell.active_events,
            frame.doorbell.signals_total,
            frame.doorbell.signals_suppressed,
            frame.doorbell.signals_coalesced
        );
    } else {
        out.push_str("\"doorbell\":null,");
    }

    if frame.flags & TelemetryFrameFlags::GATE.bits() != 0 {
        let g = frame.gate;
        let _ = write!(
            out,
            "\"gate\":{{\"version\":{},\"input\":{{\"last_epoch\":{},\"last_entries\":{},\"last_remain\":{},\"last_reason\":{},\"total_drained\":{}}},\"autoscript\":{{\"last_epoch\":{},\"last_entries\":{},\"last_remain\":{},\"last_reason\":{},\"total_drained\":{}}}}},",
            g.version,
            g.input.last_epoch,
            g.input.last_entries,
            g.input.last_remain,
            g.input.last_reason as u32,
            g.input.total_drained,
            g.autoscript.last_epoch,
            g.autoscript.last_entries,
            g.autoscript.last_remain,
            g.autoscript.last_reason as u32,
            g.autoscript.total_drained
        );
    } else {
        out.push_str("\"gate\":null,");
    }

    if frame.flags & TelemetryFrameFlags::XCHAN.bits() != 0 {
        let x = frame.xchan;
        let _ = write!(
            out,
            "\"xchan\":{{\"version\":{},\"writes\":{},\"signals_attempted\":{},\"signals_ok\":{},\"last_fill_len\":{},\"last_capacity\":{},\"last_fill_permille\":{},\"last_decision\":{}}}",
            x.version,
            x.writes_total,
            x.signals_attempted,
            x.signals_ok,
            x.last_fill_len,
            x.last_capacity,
            x.last_fill_permille,
            x.last_decision as u32
        );
    } else {
        out.push_str("\"xchan\":null");
    }

    out.push(',');
    if frame.flags & TelemetryFrameFlags::OPS.bits() != 0 {
        let o = frame.ops;
        let _ = write!(
            out,
            "\"ops\":{{\"version\":{},\"ready\":{},\"port\":{},\"timebase\":{},\"last_rx_ms\":{},\"last_tx_ms\":{},\"rx_total\":{},\"tx_total\":{},\"inflight\":{},\"sendq_len\":{},\"rate_limited_total\":{},\"dedupe_hit_total\":{},\"last_err_code\":{},\"last_err_ms\":{}",
            o.version,
            o.ready,
            o.port,
            o.timebase,
            o.last_rx_ms,
            o.last_tx_ms,
            o.rx_total,
            o.tx_total,
            o.inflight,
            o.sendq_len,
            o.rate_limited_total,
            o.dedupe_hit_total,
            o.last_err_code,
            o.last_err_ms
        );
        out.push_str(",\"wayland_hint\":");
        if let Some((seq, app_id)) = o.wayland_hint() {
            let _ = write!(out, "{{\"seq\":{},\"app_id\":", seq);
            push_json_string(&mut out, app_id);
            out.push_str("}}");
        } else {
            out.push_str("null");
        }
        out.push('}');
    } else {
        out.push_str("\"ops\":null");
    }
    out.push('}');
    out
}

// ---- Typestate / WaitSet product --------------------------------------------------------------

/// Ring is usable (mapped & valid) marker.
pub enum Present {}
/// Ring is missing/unmapped marker.
pub enum Missing {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Witness<P> {
    _p: core::marker::PhantomData<P>,
}

impl<P> Witness<P> {
    pub const fn new() -> Self {
        Self {
            _p: core::marker::PhantomData,
        }
    }
}

impl<P> Default for Witness<P> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RingPhase {
    Idle,
    Emitting,
    Full,
}

#[derive(Clone, Copy, Debug)]
pub struct TelemetryRingMachine {
    phase: RingPhase,
    present: bool,
    last_seq: u64,
    drops: u64,
}

impl Default for TelemetryRingMachine {
    fn default() -> Self {
        Self {
            phase: RingPhase::Idle,
            present: false,
            last_seq: 0,
            drops: 0,
        }
    }
}

impl TelemetryRingMachine {
    pub fn mark_present(&mut self) -> Witness<Present> {
        self.present = true;
        self.phase = RingPhase::Idle;
        Witness::new()
    }

    pub fn mark_missing(&mut self) -> Witness<Missing> {
        self.present = false;
        self.phase = RingPhase::Full;
        Witness::new()
    }

    pub fn record_emit(&mut self, _w: Witness<Present>, seq: u64) {
        self.phase = RingPhase::Emitting;
        self.last_seq = seq;
    }

    pub fn record_drop(&mut self, _w: Witness<Present>) {
        self.phase = RingPhase::Full;
        self.drops = self.drops.saturating_add(1);
    }

    pub fn wait_hint(&self) -> WaitSet {
        let mut ws = WaitSet::TIMER0;
        if matches!(self.phase, RingPhase::Full) || !self.present {
            ws |= WaitSet::TIMER0;
        }
        ws
    }

    pub fn invariant_holds(&self) -> bool {
        self.present || matches!(self.phase, RingPhase::Full)
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn drops(&self) -> u64 {
        self.drops
    }
}

#[cfg(test)]
mod telemetry_trace_tests {
    use super::*;
    use core::mem::size_of;

    #[test]
    fn telemetry_jsonl_includes_trace_id() {
        let frame = TelemetryFrameV2::new(
            7,
            123,
            TelemetryV1::default(),
            ProcStatsSnapshotV1::default(),
        )
        .with_trace_id(0x1234);
        let json = telemetry_frame_to_jsonl(&frame);
        assert!(json.contains("\"trace_id\":4660"));
    }

    #[test]
    fn only_an_empty_valid_queue_is_treated_as_exhausted() {
        let one = TelemetryRingLayout::new();
        let two = TelemetryRingLayoutV2::new();
        let mut backing = alloc::vec![0u64;two.total_bytes.div_ceil(8)];
        let base = backing.as_mut_ptr() as usize;
        for version in [TelemetryRingVersion::V1, TelemetryRingVersion::V2] {
            let (cap, next) = match version {
                TelemetryRingVersion::V1 => {
                    init_consumer_header(base, one);
                    (one.entry_count, one.entry_stride)
                }
                TelemetryRingVersion::V2 => {
                    init_consumer_header_v2(base, two);
                    (two.entry_count, two.entry_stride)
                }
            };
            let mut out = TelemetryFrameV2::default();
            let input = TelemetryFrameV2::default().with_trace_id(43);
            for seq in 1..=2 * cap + 3 {
                assert_eq!(
                    pop_frame_any(base, one, two, &mut out),
                    Err(TelemetryRingError::Empty)
                );
                assert_eq!(push_frame_any(base, one, two, &input), Ok(seq.into()));
                assert_eq!(pop_frame_any(base, one, two, &mut out), Ok(version));
                assert_eq!(out.seq, u64::from(seq));
            }
            assert_eq!(drops_total(base), 0);
            // SAFETY: both ring versions have the same aligned prefix;
            // there is a single owner of this page in the fixture.
            let hdr = header_ptr(base);
            for (head, tail, count, stride) in [
                (cap, 0, cap, next),
                (0, cap, cap, next),
                (0, 0, 0, next),
                (0, 0, cap + 1, next),
                (0, 0, cap, next + 8),
            ] {
                unsafe {
                    (*hdr).head.store(head, Ordering::Release);
                    (*hdr).tail.store(tail, Ordering::Release);
                    (*hdr).entry_count = count;
                    (*hdr).entry_stride = stride as u32;
                }
                assert_eq!(
                    pop_frame_any(base, one, two, &mut out),
                    Err(TelemetryRingError::Invalid)
                );
                assert_eq!(
                    push_frame_any(base, one, two, &input),
                    Err(TelemetryRingError::Invalid)
                );
            }
            // A claimed position with no ready payload still means invalid.
            unsafe {
                (*hdr).head.store(0, Ordering::Release);
                (*hdr).tail.store(1, Ordering::Release);
                (*hdr).entry_count = cap;
                (*hdr).entry_stride = next as u32;
            }
            assert_eq!(
                pop_frame_any(base, one, two, &mut out),
                Err(TelemetryRingError::Invalid)
            );
            assert_eq!(out.seq, u64::from(2 * cap + 3));
        }
    }

    #[test]
    fn telemetry_ring_v2_preserves_trace_id() {
        let layout = TelemetryRingLayoutV2::new();
        let words = layout.total_bytes.div_ceil(size_of::<u64>());
        let mut backing = alloc::vec![0u64; words];
        let base_uva = backing.as_mut_ptr() as usize;
        init_consumer_header_v2(base_uva, layout);

        let frame = TelemetryFrameV2::new(
            0,
            10,
            TelemetryV1::default(),
            ProcStatsSnapshotV1::default(),
        )
        .with_trace_id(42);
        push_frame_v2(base_uva, layout, &frame).expect("push");

        let mut out = TelemetryFrameV2::default();
        pop_frame_v2(base_uva, layout, &mut out).expect("pop");
        assert_eq!(out.trace_id, 42);
    }

    #[test]
    fn ops_status_wayland_hint_round_trips_valid_ascii() {
        let mut ops = OpsStatusV1::new();
        assert!(ops.set_wayland_hint(7, "org.gtk.Demo4"));
        assert_eq!(ops.wayland_hint(), Some((7, "org.gtk.Demo4")));

        ops.clear_wayland_hint();
        assert_eq!(ops.wayland_hint(), None);
        assert!(!ops.set_wayland_hint(0, "org.gtk.Demo4"));
        assert!(!ops.set_wayland_hint(9, "org gtk Demo4"));
    }

    #[test]
    fn telemetry_jsonl_includes_ops_wayland_hint() {
        let mut ops = OpsStatusV1::new();
        assert!(ops.set_wayland_hint(11, "org.gtk.Demo4"));
        let frame =
            TelemetryFrameV2::new(1, 2, TelemetryV1::default(), ProcStatsSnapshotV1::default())
                .with_ops(ops);
        let json = telemetry_frame_to_jsonl(&frame);
        assert!(json.contains("\"wayland_hint\":{\"seq\":11,\"app_id\":\"org.gtk.Demo4\"}"));
    }
}
