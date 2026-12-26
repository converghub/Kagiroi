#![allow(dead_code)]

use crate::drivers::framebuffer::{self, ClipRect};
use crate::drivers::virtio_gpu;
use crate::orchestrator;
use crate::util::sync::Mutex;
use abi::gsp::{
    GSP_ENTRY_SIZE, GSP_MAGIC, GSP_VER_MAJOR, GSP_VER_MINOR, GspAlphaMode, GspCmd64, GspCmdType,
    GspDamageKind, GspDamageRect, GspEvt64, GspEvtType, GspFrameDescHdr, GspPath, GspPresentMode,
    GspRenderItem, GspRingHdr, GspTransform,
};
use abi::gsp_v1::{
    GSP_V1_MAGIC, GSP_V1_VER_MAJOR, GSP_V1_VER_MINOR, GspV1ColorSpace, GspV1DamageKind,
    GspV1DamageRect, GspV1FrameDescHdr, GspV1HdrEotf, GspV1PresentMode, GspV1RenderItem,
};
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering, fence};

const CMD_RING_ENTRIES: usize = 64;
const EVT_RING_ENTRIES: usize = 64;
const PAYLOAD_BYTES: usize = 64 * 1024;
const MAX_INFLIGHT: usize = 64;
const MAX_DAMAGE_RECTS: usize = 16;
const MAX_RENDER_ITEMS: usize = 32;

const CAPS_SUPPORTS_DAMAGE_RECTS: u64 = 1 << 0;
const CAPS_SUPPORTS_PARTIAL_UPDATE: u64 = 1 << 1;
const CAPS_SUPPORTS_VIRTIO_GPU: u64 = 1 << 2;
const CAPS_SUPPORTS_GSP_V1: u64 = 1 << 3;

pub(crate) const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> libos_common::xchan2::XChan2EndpointV1 {
    libos_common::xchan2::gpu_service_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GspWireVersion {
    V0,
    V1,
}

impl GspWireVersion {
    const fn as_str(self) -> &'static str {
        match self {
            Self::V0 => "v0",
            Self::V1 => "v1",
        }
    }

    const fn magic(self) -> u32 {
        match self {
            Self::V0 => GSP_MAGIC,
            Self::V1 => GSP_V1_MAGIC,
        }
    }

    const fn ver_major(self) -> u16 {
        match self {
            Self::V0 => GSP_VER_MAJOR,
            Self::V1 => GSP_V1_VER_MAJOR,
        }
    }

    const fn ver_minor(self) -> u16 {
        match self {
            Self::V0 => GSP_VER_MINOR,
            Self::V1 => GSP_V1_VER_MINOR,
        }
    }
}

fn selected_wire_version() -> GspWireVersion {
    let Some(raw) = option_env!("KAGIROI_GSP_VERSION") else {
        return GspWireVersion::V1;
    };
    match raw.trim() {
        "0" | "v0" | "V0" => GspWireVersion::V0,
        "1" | "v1" | "V1" => GspWireVersion::V1,
        _ => GspWireVersion::V1,
    }
}

const GSP_CMD_ZERO: GspCmd64 = GspCmd64 {
    type_: 0,
    flags: 0,
    seq: 0,
    a0: 0,
    a1: 0,
    a2: 0,
    a3: 0,
    a4: 0,
    reserved0: 0,
};

const GSP_EVT_ZERO: GspEvt64 = GspEvt64 {
    type_: 0,
    flags: 0,
    seq: 0,
    a0: 0,
    a1: 0,
    a2: 0,
    a3: 0,
    a4: 0,
    reserved0: 0,
};

const GSP_ITEM_ZERO: GspRenderItem = GspRenderItem {
    surface_id: 0,
    buffer_id: 0,
    dst_x: 0,
    dst_y: 0,
    dst_w: 0,
    dst_h: 0,
    z: 0,
    transform: 0,
    alpha_mode: 0,
    reserved0: 0,
};

#[derive(Clone, Copy, Debug, Default)]
struct PayloadAlloc {
    offset: usize,
    len: usize,
    pad: bool,
}

struct PayloadArena {
    buf: [u8; PAYLOAD_BYTES],
    head: usize,
    tail: usize,
    used: usize,
    allocs: [PayloadAlloc; MAX_INFLIGHT],
    alloc_head: usize,
    alloc_tail: usize,
    alloc_len: usize,
}

impl PayloadArena {
    const fn new() -> Self {
        Self {
            buf: [0u8; PAYLOAD_BYTES],
            head: 0,
            tail: 0,
            used: 0,
            allocs: [PayloadAlloc {
                offset: 0,
                len: 0,
                pad: false,
            }; MAX_INFLIGHT],
            alloc_head: 0,
            alloc_tail: 0,
            alloc_len: 0,
        }
    }

    fn reset(&mut self) {
        self.head = 0;
        self.tail = 0;
        self.used = 0;
        self.alloc_head = 0;
        self.alloc_tail = 0;
        self.alloc_len = 0;
    }

    fn available(&self) -> usize {
        self.buf.len().saturating_sub(self.used)
    }

    fn pop_alloc(&mut self) -> Option<PayloadAlloc> {
        if self.alloc_len == 0 {
            return None;
        }
        let alloc = self.allocs[self.alloc_tail];
        self.alloc_tail = (self.alloc_tail + 1) % MAX_INFLIGHT;
        self.alloc_len -= 1;
        Some(alloc)
    }

    fn drain_pad(&mut self) {
        loop {
            let Some(next) = self.peek_alloc() else {
                return;
            };
            if !next.pad {
                return;
            }
            let _ = self.pop_alloc();
            self.tail = (self.tail + next.len) % self.buf.len();
            self.used = self.used.saturating_sub(next.len);
        }
    }

    fn peek_alloc(&self) -> Option<PayloadAlloc> {
        if self.alloc_len == 0 {
            None
        } else {
            Some(self.allocs[self.alloc_tail])
        }
    }

    fn alloc(&mut self, len: usize) -> Result<PayloadAlloc, &'static str> {
        let len = align_up(len, 8);
        if len == 0 || len > self.buf.len() {
            return Err("invalid len");
        }
        if self.available() < len {
            return Err("payload full");
        }
        if self.head >= self.tail {
            let remaining = self.buf.len() - self.head;
            if remaining >= len {
                return self.commit_alloc(self.head, len, false);
            }
            if self.tail == 0 || len > self.tail {
                return Err("payload wrap blocked");
            }
            if remaining > 0 {
                self.commit_alloc(self.head, remaining, true)?;
            }
            self.head = 0;
        }
        if self.head + len > self.tail {
            return Err("payload overlap");
        }
        self.commit_alloc(self.head, len, false)
    }

    fn commit_alloc(
        &mut self,
        offset: usize,
        len: usize,
        pad: bool,
    ) -> Result<PayloadAlloc, &'static str> {
        if self.alloc_len == MAX_INFLIGHT {
            return Err("inflight full");
        }
        if offset.checked_add(len).is_none() || offset + len > self.buf.len() {
            return Err("payload bounds");
        }
        let alloc = PayloadAlloc { offset, len, pad };
        self.allocs[self.alloc_head] = alloc;
        self.alloc_head = (self.alloc_head + 1) % MAX_INFLIGHT;
        self.alloc_len += 1;
        self.head = offset + len;
        self.used += len;
        Ok(alloc)
    }

    fn free(&mut self, offset: usize, len: usize) -> Result<(), &'static str> {
        self.drain_pad();
        let Some(alloc) = self.pop_alloc() else {
            return Err("payload empty");
        };
        if alloc.offset != offset || alloc.len != len || alloc.pad {
            return Err("payload mismatch");
        }
        self.tail = (self.tail + alloc.len) % self.buf.len();
        self.used = self.used.saturating_sub(alloc.len);
        self.drain_pad();
        Ok(())
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.buf.as_mut_ptr()
    }
}

#[derive(Clone, Copy)]
struct PendingItems {
    items: [GspRenderItem; MAX_RENDER_ITEMS],
    len: usize,
}

impl PendingItems {
    const fn new() -> Self {
        Self {
            items: [GSP_ITEM_ZERO; MAX_RENDER_ITEMS],
            len: 0,
        }
    }
}

static PENDING_ITEMS: Mutex<PendingItems> = Mutex::new(PendingItems::new());

#[derive(Clone, Copy)]
pub(crate) struct PendingFrameMeta {
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub acquire_timeline_id: u64,
    pub acquire_fence_value: u64,
    pub release_timeline_id: u64,
    pub release_fence_value: u64,
}

impl PendingFrameMeta {
    pub const fn default_v1() -> Self {
        Self {
            colorspace: GspV1ColorSpace::Srgb as u32,
            hdr_eotf: GspV1HdrEotf::Sdr as u32,
            acquire_timeline_id: 0,
            acquire_fence_value: 0,
            release_timeline_id: 0,
            release_fence_value: 0,
        }
    }
}

static PENDING_FRAME_META: Mutex<PendingFrameMeta> = Mutex::new(PendingFrameMeta::default_v1());

pub(crate) fn set_pending_render_items(items: &[GspRenderItem]) {
    let mut pending = PENDING_ITEMS.lock();
    let count = items.len().min(MAX_RENDER_ITEMS);
    pending.items[..count].copy_from_slice(&items[..count]);
    pending.len = count;
}

pub(crate) fn set_pending_frame_meta(meta: PendingFrameMeta) {
    *PENDING_FRAME_META.lock() = meta;
}

fn take_pending_render_items() -> Option<PendingItems> {
    let mut pending = PENDING_ITEMS.lock();
    if pending.len == 0 {
        return None;
    }
    let out = *pending;
    pending.len = 0;
    Some(out)
}

fn pending_frame_meta() -> PendingFrameMeta {
    *PENDING_FRAME_META.lock()
}

struct Ring<T: Copy, const N: usize> {
    hdr: GspRingHdr,
    entries: [T; N],
    prod: AtomicU32,
    cons: AtomicU32,
    mask: u32,
}

impl<T: Copy, const N: usize> Ring<T, N> {
    const fn new(entry_zero: T) -> Self {
        Self {
            hdr: GspRingHdr {
                magic: 0,
                ver_major: 0,
                ver_minor: 0,
                entry_size: 0,
                entry_count: 0,
                prod: 0,
                cons: 0,
                session_epoch: 0,
                doorbell_id: 0,
                reserved0: 0,
            },
            entries: [entry_zero; N],
            prod: AtomicU32::new(0),
            cons: AtomicU32::new(0),
            mask: (N as u32).wrapping_sub(1),
        }
    }

    fn init(&mut self, epoch: u64, wire_version: GspWireVersion) {
        self.hdr.magic = wire_version.magic();
        self.hdr.ver_major = wire_version.ver_major();
        self.hdr.ver_minor = wire_version.ver_minor();
        self.hdr.entry_size = GSP_ENTRY_SIZE;
        self.hdr.entry_count = N as u32;
        self.hdr.session_epoch = epoch;
        self.hdr.doorbell_id = 0;
        self.hdr.reserved0 = 0;
        self.prod.store(0, Ordering::Release);
        self.cons.store(0, Ordering::Release);
        self.hdr.prod = 0;
        self.hdr.cons = 0;
    }

    fn push(&mut self, entry: T) -> Result<(), &'static str> {
        let prod = self.prod.load(Ordering::Relaxed);
        let cons = self.cons.load(Ordering::Acquire);
        if prod.wrapping_sub(cons) >= N as u32 {
            return Err("ring full");
        }
        let idx = (prod & self.mask) as usize;
        self.entries[idx] = entry;
        fence(Ordering::Release);
        let next = prod.wrapping_add(1);
        self.prod.store(next, Ordering::Release);
        self.hdr.prod = next;
        Ok(())
    }

    fn pop(&mut self) -> Option<T> {
        let cons = self.cons.load(Ordering::Relaxed);
        let prod = self.prod.load(Ordering::Acquire);
        if cons == prod {
            return None;
        }
        let idx = (cons & self.mask) as usize;
        let entry = self.entries[idx];
        fence(Ordering::Release);
        let next = cons.wrapping_add(1);
        self.cons.store(next, Ordering::Release);
        self.hdr.cons = next;
        Some(entry)
    }
}

#[derive(Clone, Copy, Debug)]
enum PresentStatus {
    Presented = 0,
    Dropped = 1,
}

#[derive(Clone, Copy, Debug)]
enum DropReason {
    None = 0,
    MailboxReplaced = 1,
    QueueFull = 2,
    BackendFail = 3,
    PayloadInvalid = 4,
}

#[derive(Clone, Copy, Debug, Default)]
struct MailboxQueue {
    pending: Option<u64>,
    submitted: Option<u64>,
    max_present_queue: u32,
    max_gpu_submitted: u32,
}

#[derive(Clone, Copy, Debug)]
enum DropEvent {
    None,
    Replaced(u64),
    Rejected(u64),
}

impl MailboxQueue {
    fn reset(&mut self, max_present_queue: u32, max_gpu_submitted: u32) {
        self.pending = None;
        self.submitted = None;
        self.max_present_queue = max_present_queue.min(1);
        let _ = max_gpu_submitted;
        self.max_gpu_submitted = 1;
    }

    fn submit(&mut self, frame_id: u64) -> DropEvent {
        if let Some(old) = self.pending.take() {
            self.pending = Some(frame_id);
            return DropEvent::Replaced(old);
        }
        if self.pending.is_none() && self.submitted.is_some() && self.max_present_queue == 0 {
            return DropEvent::Rejected(frame_id);
        }
        self.pending = Some(frame_id);
        DropEvent::None
    }

    fn gpu_submit(&mut self) -> Option<u64> {
        if self.submitted.is_some() && self.max_gpu_submitted == 1 {
            return None;
        }
        if let Some(frame) = self.pending.take() {
            self.submitted = Some(frame);
            return Some(frame);
        }
        None
    }

    fn gpu_presented(&mut self) {
        self.submitted = None;
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct GspCounters {
    presented: u64,
    dropped: u64,
    mailbox_replaced: u64,
    present_failed: u64,
}

#[derive(Clone, Copy, Debug, Default)]
struct GspCaps {
    tier: u32,
    caps: u64,
    tile_w: u32,
    tile_h: u32,
    max_present_queue: u32,
    max_gpu_submitted: u32,
}

#[derive(Clone, Copy)]
struct PresentJob {
    frame_id: u64,
    render_item_count: usize,
    colorspace: u32,
    hdr_eotf: u32,
    rects: [ClipRect; MAX_DAMAGE_RECTS],
    rects_len: usize,
    payload: PayloadAlloc,
}

struct GspState {
    wire_version: GspWireVersion,
    ready: bool,
    epoch: u64,
    cmd_ring: Ring<GspCmd64, CMD_RING_ENTRIES>,
    evt_ring: Ring<GspEvt64, EVT_RING_ENTRIES>,
    payload: PayloadArena,
    seq: u64,
    next_frame_id: u64,
    mailbox: MailboxQueue,
    pending_job: Option<PresentJob>,
    last_present_ok: bool,
    counters: GspCounters,
    caps: GspCaps,
}

impl GspState {
    const fn new() -> Self {
        Self {
            wire_version: GspWireVersion::V0,
            ready: false,
            epoch: 0,
            cmd_ring: Ring::new(GSP_CMD_ZERO),
            evt_ring: Ring::new(GSP_EVT_ZERO),
            payload: PayloadArena::new(),
            seq: 1,
            next_frame_id: 1,
            mailbox: MailboxQueue {
                pending: None,
                submitted: None,
                max_present_queue: 1,
                max_gpu_submitted: 1,
            },
            pending_job: None,
            last_present_ok: true,
            counters: GspCounters {
                presented: 0,
                dropped: 0,
                mailbox_replaced: 0,
                present_failed: 0,
            },
            caps: GspCaps {
                tier: 0,
                caps: 0,
                tile_w: 0,
                tile_h: 0,
                max_present_queue: 0,
                max_gpu_submitted: 0,
            },
        }
    }

    fn init(&mut self) {
        self.wire_version = selected_wire_version();
        let epoch = orchestrator::monotonic_ms();
        self.epoch = epoch;
        self.ready = false;
        self.seq = 1;
        self.next_frame_id = 1;
        self.payload.reset();
        self.pending_job = None;
        self.cmd_ring.init(epoch, self.wire_version);
        self.evt_ring.init(epoch, self.wire_version);
        self.counters = GspCounters::default();
        self.caps = GspCaps {
            tier: if virtio_gpu::is_active() { 1 } else { 3 },
            caps: CAPS_SUPPORTS_DAMAGE_RECTS | CAPS_SUPPORTS_PARTIAL_UPDATE,
            tile_w: 16,
            tile_h: 16,
            max_present_queue: 1,
            max_gpu_submitted: 1,
        };
        if virtio_gpu::is_active() {
            self.caps.caps |= CAPS_SUPPORTS_VIRTIO_GPU;
        }
        if self.wire_version == GspWireVersion::V1 {
            self.caps.caps |= CAPS_SUPPORTS_GSP_V1;
        }
        self.mailbox
            .reset(self.caps.max_present_queue, self.caps.max_gpu_submitted);
        let _ = self.send_hello();
        let _ = self.service_poll();
        self.drain_events();
        if self.ready {
            crate::serial_println!(
                "[GUI] gsp ready wire={} epoch=0x{:x} caps=0x{:x}",
                self.wire_version.as_str(),
                self.epoch,
                self.caps.caps
            );
        } else {
            crate::serial_println!(
                "[GUI] gsp init failed wire={} (no ack)",
                self.wire_version.as_str()
            );
        }
    }

    fn send_hello(&mut self) -> Result<(), &'static str> {
        let ver =
            ((self.wire_version.ver_major() as u64) << 16) | (self.wire_version.ver_minor() as u64);
        let cmd = GspCmd64 {
            type_: GspCmdType::Hello as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: ver,
            a1: 0,
            a2: 0,
            a3: 0,
            a4: 0,
            reserved0: 0,
        };
        self.cmd_ring.push(cmd)
    }

    fn next_seq(&mut self) -> u64 {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        seq
    }

    fn submit_present(&mut self, rects: &[ClipRect]) -> Result<Option<PresentJob>, &'static str> {
        let frame_id = self.next_frame_id;
        self.next_frame_id = self.next_frame_id.wrapping_add(1);
        let pending = take_pending_render_items();
        let frame_meta = pending_frame_meta();
        let mut items = [GSP_ITEM_ZERO; MAX_RENDER_ITEMS];
        let mut items_len = 0usize;
        if let Some(p) = pending {
            items = p.items;
            items_len = p.len;
        }
        let payload = if items_len > 0 {
            self.build_commit_payload(frame_id, &items[..items_len], rects, frame_meta)?
        } else {
            self.build_commit_payload(frame_id, &[], rects, frame_meta)?
        };
        let cmd = GspCmd64 {
            type_: GspCmdType::Commit as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: payload.offset as u64,
            a1: payload.len as u64,
            a2: 0,
            a3: 0,
            a4: 0,
            reserved0: 0,
        };
        if let Err(err) = self.cmd_ring.push(cmd) {
            let _ = self.payload.free(payload.offset, payload.len);
            return Err(err);
        }
        if items_len > 0 {
            let _ = crate::ui::gpu::render_graph::bind_gsp_frame(frame_id, &items[..items_len]);
        }
        self.last_present_ok = true;
        let job = self.service_poll();
        self.drain_events();
        Ok(job)
    }

    fn build_commit_payload(
        &mut self,
        frame_id: u64,
        items: &[GspRenderItem],
        rects: &[ClipRect],
        frame_meta: PendingFrameMeta,
    ) -> Result<PayloadAlloc, &'static str> {
        let (w, h) = framebuffer::fb_size().unwrap_or((0, 0));
        let rect_count = rects.len().min(MAX_DAMAGE_RECTS);
        let damage_bytes = rect_count * size_of::<GspDamageRect>();
        let mut render_items = items.len();
        let mut fallback_item = GSP_ITEM_ZERO;
        if render_items == 0 {
            fallback_item = GspRenderItem {
                surface_id: 1,
                buffer_id: 1,
                dst_x: 0,
                dst_y: 0,
                dst_w: w as u32,
                dst_h: h as u32,
                z: 0,
                transform: GspTransform::Identity as u32,
                alpha_mode: GspAlphaMode::None as u32,
                reserved0: 0,
            };
            render_items = 1;
        }
        let payload_len = if self.wire_version == GspWireVersion::V1 {
            size_of::<GspV1FrameDescHdr>()
                .checked_add(render_items * size_of::<GspV1RenderItem>())
                .and_then(|v| v.checked_add(rect_count * size_of::<GspV1DamageRect>()))
                .ok_or("payload overflow")?
        } else {
            size_of::<GspFrameDescHdr>()
                .checked_add(render_items * size_of::<GspRenderItem>())
                .and_then(|v| v.checked_add(damage_bytes))
                .ok_or("payload overflow")?
        };
        let alloc = self.payload.alloc(payload_len)?;
        let base = unsafe { self.payload.as_mut_ptr().add(alloc.offset) };
        unsafe {
            if self.wire_version == GspWireVersion::V1 {
                let hdr = GspV1FrameDescHdr {
                    frame_id,
                    output_id: 1,
                    present_mode: GspV1PresentMode::Mailbox as u32,
                    render_item_count: render_items as u32,
                    damage_kind: GspV1DamageKind::Rects as u32,
                    damage_bytes: (rect_count * size_of::<GspV1DamageRect>()) as u32,
                    colorspace: frame_meta.colorspace,
                    hdr_eotf: frame_meta.hdr_eotf,
                    acquire_timeline_id: frame_meta.acquire_timeline_id,
                    acquire_fence_value: frame_meta.acquire_fence_value,
                    release_timeline_id: frame_meta.release_timeline_id,
                    release_fence_value: frame_meta.release_fence_value,
                };
                core::ptr::write_unaligned(base as *mut GspV1FrameDescHdr, hdr);
                let mut cursor = base.add(size_of::<GspV1FrameDescHdr>());
                if !items.is_empty() {
                    for item in items.iter().take(render_items) {
                        let v1 = GspV1RenderItem {
                            surface_id: item.surface_id,
                            buffer_id: item.buffer_id,
                            dst_x: item.dst_x,
                            dst_y: item.dst_y,
                            dst_w: item.dst_w,
                            dst_h: item.dst_h,
                            src_x: 0,
                            src_y: 0,
                            src_w: item.dst_w,
                            src_h: item.dst_h,
                            z: item.z,
                            transform: item.transform,
                            alpha_mode: item.alpha_mode,
                            opacity_u8: 255,
                        };
                        core::ptr::write_unaligned(cursor as *mut GspV1RenderItem, v1);
                        cursor = cursor.add(size_of::<GspV1RenderItem>());
                    }
                } else {
                    let v1 = GspV1RenderItem {
                        surface_id: fallback_item.surface_id,
                        buffer_id: fallback_item.buffer_id,
                        dst_x: fallback_item.dst_x,
                        dst_y: fallback_item.dst_y,
                        dst_w: fallback_item.dst_w,
                        dst_h: fallback_item.dst_h,
                        src_x: 0,
                        src_y: 0,
                        src_w: fallback_item.dst_w,
                        src_h: fallback_item.dst_h,
                        z: fallback_item.z,
                        transform: fallback_item.transform,
                        alpha_mode: fallback_item.alpha_mode,
                        opacity_u8: 255,
                    };
                    core::ptr::write_unaligned(cursor as *mut GspV1RenderItem, v1);
                    cursor = cursor.add(size_of::<GspV1RenderItem>());
                }
                for rect in rects.iter().take(rect_count) {
                    let d = GspV1DamageRect {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w as u32,
                        h: rect.h as u32,
                    };
                    core::ptr::write_unaligned(cursor as *mut GspV1DamageRect, d);
                    cursor = cursor.add(size_of::<GspV1DamageRect>());
                }
            } else {
                let hdr = GspFrameDescHdr {
                    frame_id,
                    output_id: 1,
                    present_mode: GspPresentMode::Mailbox as u32,
                    render_item_count: render_items as u32,
                    damage_kind: GspDamageKind::Rects as u32,
                    damage_bytes: damage_bytes as u32,
                    flags: 0,
                };
                core::ptr::write_unaligned(base as *mut GspFrameDescHdr, hdr);
                let mut cursor = base.add(size_of::<GspFrameDescHdr>());
                if !items.is_empty() {
                    for item in items.iter().take(render_items) {
                        core::ptr::write_unaligned(cursor as *mut GspRenderItem, *item);
                        cursor = cursor.add(size_of::<GspRenderItem>());
                    }
                } else {
                    core::ptr::write_unaligned(cursor as *mut GspRenderItem, fallback_item);
                    cursor = cursor.add(size_of::<GspRenderItem>());
                }
                for rect in rects.iter().take(rect_count) {
                    let d = GspDamageRect {
                        x: rect.x,
                        y: rect.y,
                        w: rect.w as u32,
                        h: rect.h as u32,
                    };
                    core::ptr::write_unaligned(cursor as *mut GspDamageRect, d);
                    cursor = cursor.add(size_of::<GspDamageRect>());
                }
            }
        }
        Ok(alloc)
    }

    fn service_poll(&mut self) -> Option<PresentJob> {
        let mut job = None;
        while let Some(cmd) = self.cmd_ring.pop() {
            match cmd.type_ {
                t if t == GspCmdType::Hello as u32 => {
                    self.handle_hello();
                }
                t if t == GspCmdType::Commit as u32 => {
                    if job.is_none() {
                        job = self.handle_commit(cmd);
                    } else {
                        let _ = self.handle_commit(cmd);
                    }
                }
                _ => {
                    self.push_error(cmd.seq, DropReason::PayloadInvalid);
                }
            }
            self.drain_events();
            if job.is_some() {
                break;
            }
        }
        job
    }

    fn handle_hello(&mut self) {
        let ver =
            ((self.wire_version.ver_major() as u64) << 16) | (self.wire_version.ver_minor() as u64);
        let ack = GspEvt64 {
            type_: GspEvtType::HelloAck as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: ver,
            a1: self.epoch,
            a2: 0,
            a3: 0,
            a4: 0,
            reserved0: 0,
        };
        let _ = self.push_evt(ack);
        let caps = GspEvt64 {
            type_: GspEvtType::Caps as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: self.caps.tier as u64,
            a1: self.caps.caps,
            a2: self.caps.tile_w as u64,
            a3: self.caps.tile_h as u64,
            a4: (self.caps.max_present_queue as u64) | ((self.caps.max_gpu_submitted as u64) << 32),
            reserved0: 0,
        };
        let _ = self.push_evt(caps);
    }

    fn handle_commit(&mut self, cmd: GspCmd64) -> Option<PresentJob> {
        let offset = cmd.a0 as usize;
        let len = cmd.a1 as usize;
        if !self.validate_payload(offset, len) {
            self.push_present_feedback(0, PresentStatus::Dropped, DropReason::PayloadInvalid);
            self.push_error(cmd.seq, DropReason::PayloadInvalid);
            let _ = self.push_payload_free(offset, len);
            return None;
        }
        macro_rules! reject_payload {
            ($frame_id:expr) => {{
                self.push_present_feedback(
                    $frame_id,
                    PresentStatus::Dropped,
                    DropReason::PayloadInvalid,
                );
                self.push_error(cmd.seq, DropReason::PayloadInvalid);
                let _ = self.push_payload_free(offset, len);
                return None;
            }};
        }
        let payload_ptr = unsafe { self.payload.as_mut_ptr().add(offset) };
        let mut rects_buf: [ClipRect; MAX_DAMAGE_RECTS] = [ClipRect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        }; MAX_DAMAGE_RECTS];
        let mut rects_len = 0usize;
        let (frame_id, render_item_count, colorspace, hdr_eotf) = if self.wire_version
            == GspWireVersion::V1
        {
            if len < size_of::<GspV1FrameDescHdr>() {
                reject_payload!(0);
            }
            let hdr = unsafe { core::ptr::read_unaligned(payload_ptr as *const GspV1FrameDescHdr) };
            if hdr.render_item_count == 0 {
                reject_payload!(hdr.frame_id);
            }
            match hdr.present_mode {
                x if x == GspV1PresentMode::Mailbox as u32 => {}
                _ => reject_payload!(hdr.frame_id),
            }
            match hdr.damage_kind {
                x if x == GspV1DamageKind::Rects as u32 || x == GspV1DamageKind::Tiles as u32 => {}
                _ => reject_payload!(hdr.frame_id),
            }
            let render_items = hdr.render_item_count as usize;
            let damage_bytes = hdr.damage_bytes as usize;
            let Some(items_bytes) = size_of::<GspV1RenderItem>().checked_mul(render_items) else {
                reject_payload!(hdr.frame_id);
            };
            let Some(total_len) = size_of::<GspV1FrameDescHdr>()
                .checked_add(items_bytes)
                .and_then(|v| v.checked_add(damage_bytes))
            else {
                reject_payload!(hdr.frame_id);
            };
            if align_up(total_len, 8) > len {
                reject_payload!(hdr.frame_id);
            }
            let damage_ptr =
                unsafe { payload_ptr.add(size_of::<GspV1FrameDescHdr>() + items_bytes) };
            let rect_count = if hdr.damage_kind == GspV1DamageKind::Rects as u32 {
                if !damage_bytes.is_multiple_of(size_of::<GspV1DamageRect>()) {
                    reject_payload!(hdr.frame_id);
                }
                damage_bytes / size_of::<GspV1DamageRect>()
            } else {
                0
            };
            if rect_count > 0 {
                let count = rect_count.min(MAX_DAMAGE_RECTS);
                let rects = unsafe {
                    core::slice::from_raw_parts(damage_ptr as *const GspV1DamageRect, count)
                };
                for (idx, r) in rects.iter().enumerate() {
                    rects_buf[idx] = ClipRect {
                        x: r.x,
                        y: r.y,
                        w: r.w as i32,
                        h: r.h as i32,
                    };
                    rects_len += 1;
                }
            }
            (hdr.frame_id, render_items, hdr.colorspace, hdr.hdr_eotf)
        } else {
            if len < size_of::<GspFrameDescHdr>() {
                reject_payload!(0);
            }
            let hdr = unsafe { core::ptr::read_unaligned(payload_ptr as *const GspFrameDescHdr) };
            if hdr.render_item_count == 0 {
                reject_payload!(hdr.frame_id);
            }
            match hdr.present_mode {
                x if x == GspPresentMode::Mailbox as u32 => {}
                _ => reject_payload!(hdr.frame_id),
            }
            match hdr.damage_kind {
                x if x == GspDamageKind::Rects as u32 || x == GspDamageKind::Tiles as u32 => {}
                _ => reject_payload!(hdr.frame_id),
            }
            let render_items = hdr.render_item_count as usize;
            let damage_bytes = hdr.damage_bytes as usize;
            let Some(items_bytes) = size_of::<GspRenderItem>().checked_mul(render_items) else {
                reject_payload!(hdr.frame_id);
            };
            let Some(total_len) = size_of::<GspFrameDescHdr>()
                .checked_add(items_bytes)
                .and_then(|v| v.checked_add(damage_bytes))
            else {
                reject_payload!(hdr.frame_id);
            };
            if align_up(total_len, 8) > len {
                reject_payload!(hdr.frame_id);
            }
            let damage_ptr = unsafe { payload_ptr.add(size_of::<GspFrameDescHdr>() + items_bytes) };
            let rect_count = if hdr.damage_kind == GspDamageKind::Rects as u32 {
                if !damage_bytes.is_multiple_of(size_of::<GspDamageRect>()) {
                    reject_payload!(hdr.frame_id);
                }
                damage_bytes / size_of::<GspDamageRect>()
            } else {
                0
            };
            if rect_count > 0 {
                let count = rect_count.min(MAX_DAMAGE_RECTS);
                let rects = unsafe {
                    core::slice::from_raw_parts(damage_ptr as *const GspDamageRect, count)
                };
                for (idx, r) in rects.iter().enumerate() {
                    rects_buf[idx] = ClipRect {
                        x: r.x,
                        y: r.y,
                        w: r.w as i32,
                        h: r.h as i32,
                    };
                    rects_len += 1;
                }
            }
            (
                hdr.frame_id,
                render_items,
                GspV1ColorSpace::Srgb as u32,
                GspV1HdrEotf::Sdr as u32,
            )
        };
        let job = PresentJob {
            frame_id,
            render_item_count,
            colorspace,
            hdr_eotf,
            rects: rects_buf,
            rects_len,
            payload: PayloadAlloc {
                offset,
                len,
                pad: false,
            },
        };
        let drop = self.mailbox.submit(frame_id);
        if let DropEvent::Replaced(old) = drop {
            self.counters.dropped = self.counters.dropped.wrapping_add(1);
            self.counters.mailbox_replaced = self.counters.mailbox_replaced.wrapping_add(1);
            self.push_present_feedback(old, PresentStatus::Dropped, DropReason::MailboxReplaced);
            if let Some(prev) = self.pending_job.take() {
                let _ = self.push_payload_free(prev.payload.offset, prev.payload.len);
            }
        } else if let DropEvent::Rejected(new_id) = drop {
            self.counters.dropped = self.counters.dropped.wrapping_add(1);
            self.push_present_feedback(new_id, PresentStatus::Dropped, DropReason::QueueFull);
            let _ = self.push_payload_free(offset, len);
            return None;
        }
        self.pending_job = Some(job);
        self.try_dequeue_pending()
    }

    fn try_dequeue_pending(&mut self) -> Option<PresentJob> {
        self.pending_job.as_ref()?;
        if self.mailbox.gpu_submit().is_some() {
            return self.pending_job.take();
        }
        None
    }

    fn finish_present(&mut self, job: PresentJob, present_ok: bool) -> Option<PresentJob> {
        if present_ok {
            self.counters.presented = self.counters.presented.wrapping_add(1);
            self.push_present_feedback(job.frame_id, PresentStatus::Presented, DropReason::None);
        } else {
            self.counters.present_failed = self.counters.present_failed.wrapping_add(1);
            self.counters.dropped = self.counters.dropped.wrapping_add(1);
            self.push_present_feedback(
                job.frame_id,
                PresentStatus::Dropped,
                DropReason::BackendFail,
            );
        }
        self.last_present_ok = present_ok;
        self.push_counters();
        self.mailbox.gpu_presented();
        let _ = self.push_payload_free(job.payload.offset, job.payload.len);
        self.try_dequeue_pending()
    }

    fn validate_payload(&self, offset: usize, len: usize) -> bool {
        if len == 0 || !offset.is_multiple_of(8) || !len.is_multiple_of(8) {
            return false;
        }
        let len = align_up(len, 8);
        offset
            .checked_add(len)
            .map(|end| end <= self.payload.buf.len())
            .unwrap_or(false)
    }

    fn push_present_feedback(&mut self, frame_id: u64, status: PresentStatus, reason: DropReason) {
        let now_ms = orchestrator::monotonic_ms();
        let timestamp_ns = now_ms.saturating_mul(1_000_000);
        let evt = GspEvt64 {
            type_: GspEvtType::PresentFb as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: frame_id,
            a1: status as u64,
            a2: timestamp_ns,
            a3: 0,
            a4: (GspPath::Composed as u64) | ((reason as u64) << 8),
            reserved0: 0,
        };
        let _ = self.push_evt(evt);
    }

    fn push_payload_free(&mut self, offset: usize, len: usize) -> Result<(), &'static str> {
        let evt = GspEvt64 {
            type_: GspEvtType::PayloadFree as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: offset as u64,
            a1: len as u64,
            a2: 0,
            a3: 0,
            a4: 0,
            reserved0: 0,
        };
        if let Err(err) = self.push_evt(evt) {
            let _ = self.payload.free(offset, len);
            return Err(err);
        }
        Ok(())
    }

    fn push_error(&mut self, seq: u64, reason: DropReason) {
        let evt = GspEvt64 {
            type_: GspEvtType::Error as u32,
            flags: 0,
            seq,
            a0: reason as u64,
            a1: 0,
            a2: 0,
            a3: 0,
            a4: 0,
            reserved0: 0,
        };
        let _ = self.push_evt(evt);
    }

    fn push_counters(&mut self) {
        let evt = GspEvt64 {
            type_: GspEvtType::Counters as u32,
            flags: 0,
            seq: self.next_seq(),
            a0: self.counters.presented,
            a1: self.counters.dropped,
            a2: self.counters.mailbox_replaced,
            a3: self.counters.present_failed,
            a4: 0,
            reserved0: 0,
        };
        let _ = self.push_evt(evt);
    }

    fn push_evt(&mut self, evt: GspEvt64) -> Result<(), &'static str> {
        match self.evt_ring.push(evt) {
            Ok(()) => Ok(()),
            Err(_) => {
                self.drain_events();
                self.evt_ring.push(evt)
            }
        }
    }

    fn drain_events(&mut self) {
        while let Some(evt) = self.evt_ring.pop() {
            match evt.type_ {
                t if t == GspEvtType::HelloAck as u32 => {
                    self.ready = true;
                    self.epoch = evt.a1;
                }
                t if t == GspEvtType::Caps as u32 => {
                    self.caps.tier = evt.a0 as u32;
                    self.caps.caps = evt.a1;
                    self.caps.tile_w = evt.a2 as u32;
                    self.caps.tile_h = evt.a3 as u32;
                    self.caps.max_present_queue = evt.a4 as u32;
                    self.caps.max_gpu_submitted = (evt.a4 >> 32) as u32;
                    if let Some(prev) = self.pending_job.take() {
                        let _ = self.payload.free(prev.payload.offset, prev.payload.len);
                    }
                    self.mailbox
                        .reset(self.caps.max_present_queue, self.caps.max_gpu_submitted);
                }
                t if t == GspEvtType::PresentFb as u32 => {
                    self.last_present_ok = evt.a1 == PresentStatus::Presented as u64;
                }
                t if t == GspEvtType::PayloadFree as u32 => {
                    let offset = evt.a0 as usize;
                    let len = evt.a1 as usize;
                    if let Err(err) = self.payload.free(offset, len) {
                        crate::serial_println!(
                            "[GUI][GPU] gsp payload free mismatch off={} len={} err={}",
                            offset,
                            len,
                            err
                        );
                    }
                }
                t if t == GspEvtType::Error as u32 => {
                    crate::serial_println!(
                        "[GUI][GPU] gsp error seq={} reason=0x{:x}",
                        evt.seq,
                        evt.a0
                    );
                }
                t if t == GspEvtType::Counters as u32 => {
                    let idx = GSP_COUNTER_LOGS.fetch_add(1, Ordering::Relaxed) + 1;
                    if idx <= 6 || idx.is_power_of_two() {
                        crate::serial_println!(
                            "[GUI][GPU] gsp counters presented={} dropped={} replaced={} fail={}",
                            evt.a0,
                            evt.a1,
                            evt.a2,
                            evt.a3
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

static GSP_STATE: Mutex<GspState> = Mutex::new(GspState::new());
static GSP_INIT_ONCE: AtomicBool = AtomicBool::new(false);
static GSP_COUNTER_LOGS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn init() {
    if GSP_INIT_ONCE.swap(true, Ordering::Relaxed) {
        return;
    }
    let mut state = GSP_STATE.lock();
    state.init();
}

fn run_present_job(job: &PresentJob) -> bool {
    if job.rects_len > 0 {
        let count = job.rects_len.min(job.rects.len());
        return virtio_gpu::present_damage(&job.rects[..count]);
    }
    if let Some((w, h)) = framebuffer::fb_size() {
        let full = [ClipRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        }];
        return virtio_gpu::present_damage(&full);
    }
    false
}

pub(crate) fn present_damage(rects: &[ClipRect]) -> bool {
    if !virtio_gpu::is_active() {
        return true;
    }
    let mut fallback = false;
    let mut job = None;
    {
        let mut state = GSP_STATE.lock();
        if !state.ready {
            fallback = true;
        } else {
            match state.submit_present(rects) {
                Ok(next) => {
                    job = next;
                }
                Err(err) => {
                    let backpressure = matches!(
                        err,
                        "payload wrap blocked" | "payload full" | "inflight full"
                    );
                    if backpressure {
                        let _ = state.service_poll();
                        state.drain_events();
                    } else {
                        crate::serial_println!("[GUI][GPU] gsp submit failed err={}", err);
                    }
                    fallback = true;
                }
            }
        }
    }
    if fallback {
        let ok = virtio_gpu::present_damage(rects);
        let mut state = GSP_STATE.lock();
        state.last_present_ok = ok;
        return ok;
    }
    let mut last_ok = true;
    let mut job_opt = job;
    while let Some(job_item) = job_opt {
        let present_ok = run_present_job(&job_item);
        last_ok = present_ok;
        let mut state = GSP_STATE.lock();
        job_opt = state.finish_present(job_item, present_ok);
        state.drain_events();
    }
    let state = GSP_STATE.lock();
    state.last_present_ok && last_ok
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}
