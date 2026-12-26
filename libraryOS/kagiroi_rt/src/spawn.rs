use abi::spawn::{
    SPAWN_ENTRY_STATUS_CONSUMING, SPAWN_ENTRY_STATUS_EMPTY, SPAWN_ENTRY_STATUS_INVALIDATED,
    SPAWN_ENTRY_STATUS_READY, SPAWN_ENTRY_STATUS_RESERVED, SPAWN_RING_ENTRY_COUNT_V2,
    SPAWN_RING_ENTRY_STRIDE_V2, SPAWN_RING_MAGIC, SPAWN_RING_OWNER_DISPLAYOS,
    SPAWN_RING_OWNER_IOOS, SPAWN_RING_VERSION_V2, SpawnRingEntryV2, SpawnRingHeaderV2,
};
use core::mem::{align_of, size_of};
use core::sync::atomic::{Ordering, fence};

#[path = "spawn_coherent.rs"]
pub mod coherent;

pub type Capability = abi::capability::CapToken;

pub const SPAWN_RING_ENTRY_STRIDE: usize = SPAWN_RING_ENTRY_STRIDE_V2;
pub const SPAWN_RING_ENTRY_COUNT: u32 = SPAWN_RING_ENTRY_COUNT_V2;
pub const SPAWN_RING_HEADER_BYTES: usize = size_of::<SpawnRingHeaderV2>();
pub const SPAWN_RING_BYTES: usize =
    SPAWN_RING_HEADER_BYTES + SPAWN_RING_ENTRY_STRIDE * SPAWN_RING_ENTRY_COUNT as usize;
pub const SPAWN_RING_PAGE_SIZE: usize = 4096;
pub const SPAWN_RING_PAGE_COUNT: usize = SPAWN_RING_BYTES.div_ceil(SPAWN_RING_PAGE_SIZE);
pub const SPAWN_RING_MAP_BYTES: usize = SPAWN_RING_PAGE_COUNT * SPAWN_RING_PAGE_SIZE;

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::XChan2EndpointV1::new(
        crate::xchan2::XChan2LaneId::SpawnTransport,
        SPAWN_RING_MAGIC,
        SPAWN_RING_VERSION_V2,
        trace_id,
        doorbell_res_id,
        abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_LEASE,
        lease_res_id,
    )
}

#[cfg(target_arch = "aarch64")]
pub const SPAWN_REQ_RING_BASE_UVA: usize = 0x0000_0003_0400_0000;
#[cfg(target_arch = "aarch64")]
pub const SPAWN_RESP_RING_BASE_UVA: usize = SPAWN_REQ_RING_BASE_UVA + SPAWN_RING_MAP_BYTES;

#[cfg(target_arch = "x86_64")]
pub const SPAWN_REQ_RING_BASE_UVA: usize = 0x0000_0003_0400_0000;
#[cfg(target_arch = "x86_64")]
pub const SPAWN_RESP_RING_BASE_UVA: usize = SPAWN_REQ_RING_BASE_UVA + SPAWN_RING_MAP_BYTES;

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "wasm32"
)))]
pub const SPAWN_REQ_RING_BASE_UVA: usize = 0x1A00_0000_0000;
#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "wasm32"
)))]
pub const SPAWN_RESP_RING_BASE_UVA: usize = SPAWN_REQ_RING_BASE_UVA + SPAWN_RING_MAP_BYTES;

/// Base in this process's address space. Authority to use the ring is
/// established separately by the existing mapping and capability contract.
#[inline]
pub fn spawn_request_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        SPAWN_REQ_RING_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use crate::wasm_window::Window;
        static mut WINDOW: Window<SPAWN_RING_MAP_BYTES> = Window([0; SPAWN_RING_MAP_BYTES]);
        core::ptr::addr_of_mut!(WINDOW) as usize
    }
}
#[inline]
pub fn spawn_response_base() -> usize {
    #[cfg(not(target_arch = "wasm32"))]
    {
        SPAWN_RESP_RING_BASE_UVA
    }
    #[cfg(target_arch = "wasm32")]
    {
        use crate::wasm_window::Window;
        static mut WINDOW: Window<SPAWN_RING_MAP_BYTES> = Window([0; SPAWN_RING_MAP_BYTES]);
        core::ptr::addr_of_mut!(WINDOW) as usize
    }
}
#[derive(Clone, Copy, Debug)]
pub struct SpawnRingCaps<'a> {
    pub req: &'a [Capability],
    pub resp: &'a [Capability],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnRingError {
    BadLayout,
    Full,
    PayloadTooLarge,
    Corrupt,
    SequenceExhausted,
    CursorExhausted,
    ReservationStalled,
    ConsumerStalled,
    SinkFull,
}

type RingResult<T> = core::result::Result<T, SpawnRingError>;

/// One exclusive producer/consumer lane in the spawn XChan2 transport.
///
/// DisplayOS occupies even physical entries and IOOS occupies odd entries.
/// Unknown and legacy owner labels have no lane and are rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnRingLaneV2 {
    DisplayOs,
    IoOs,
}

impl SpawnRingLaneV2 {
    pub const fn from_owner_flags(flags: u32) -> Option<Self> {
        match abi::spawn::spawn_ring_entry_owner(flags) {
            SPAWN_RING_OWNER_DISPLAYOS => Some(Self::DisplayOs),
            SPAWN_RING_OWNER_IOOS => Some(Self::IoOs),
            _ => None,
        }
    }

    pub const fn owner(self) -> u32 {
        match self {
            Self::DisplayOs => SPAWN_RING_OWNER_DISPLAYOS,
            Self::IoOs => SPAWN_RING_OWNER_IOOS,
        }
    }

    pub const fn physical_offset(self) -> u32 {
        match self {
            Self::DisplayOs => 0,
            Self::IoOs => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnRingPushReceiptV2 {
    pub lane: SpawnRingLaneV2,
    pub slot: u32,
    pub sequence: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnRingConsumeDecisionV2<T> {
    Commit(T),
    Retry,
    Invalidate(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnRingConsumeResultV2 {
    Empty {
        lane: SpawnRingLaneV2,
    },
    Committed {
        lane: SpawnRingLaneV2,
        slot: u32,
        sequence: u64,
    },
    Retried {
        lane: SpawnRingLaneV2,
        slot: u32,
        sequence: u64,
    },
    Invalidated {
        lane: SpawnRingLaneV2,
        slot: u32,
        sequence: u64,
    },
}

/// Fixed-capacity custody sink for irreversible spawn-ring consumption.
///
/// The queue owns each output before its source entry is cleared. Its compact
/// `Option` array has no allocator, callback, or metadata-commit window: writing
/// the first empty slot makes custody immediately visible to `iter`/`remove`.
pub struct SpawnRingConsumeSinkV2<T, const N: usize> {
    slots: [Option<T>; N],
}

struct SpawnRingConsumeReservationV2<'a, T> {
    slot: &'a mut Option<T>,
}

impl<T> SpawnRingConsumeReservationV2<'_, T> {
    fn publish(self, output: T) {
        *self.slot = Some(output);
    }
}

impl<T, const N: usize> SpawnRingConsumeSinkV2<T, N> {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; N],
        }
    }

    pub fn len(&self) -> usize {
        self.slots.iter().take_while(|slot| slot.is_some()).count()
    }

    pub const fn capacity(&self) -> usize {
        N
    }

    pub fn is_empty(&self) -> bool {
        self.slots.first().is_none_or(Option::is_none)
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.slots
            .iter()
            .take_while(|slot| slot.is_some())
            .flatten()
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.slots.get(index).and_then(Option::as_ref)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.slots.get_mut(index).and_then(Option::as_mut)
    }

    pub fn try_enqueue(&mut self, output: T) -> Result<(), T> {
        match self.reserve() {
            Some(reservation) => {
                reservation.publish(output);
                Ok(())
            }
            None => Err(output),
        }
    }

    pub fn remove(&mut self, index: usize) -> Option<T> {
        let len = self.len();
        if index >= len {
            return None;
        }
        let removed = self.slots[index].take();
        for cursor in index..len.saturating_sub(1) {
            self.slots[cursor] = self.slots[cursor + 1].take();
        }
        self.slots[len - 1] = None;
        removed
    }

    fn reserve(&mut self) -> Option<SpawnRingConsumeReservationV2<'_, T>> {
        let index = self.len();
        let slot = self.slots.get_mut(index)?;
        if slot.is_some() {
            return None;
        }
        Some(SpawnRingConsumeReservationV2 { slot })
    }
}

impl<T, const N: usize> Default for SpawnRingConsumeSinkV2<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Bind or rotate the caller's Kernel-authenticated spawn endpoint lease.
///
/// The Kernel owns generation monotonicity and validates the caller identity.
/// Shared spawn-ring memory is not consulted by this wrapper.
pub fn exo_spawn_endpoint_bind(result: &mut abi::proc::SpawnEndpointLeaseV1) -> isize {
    unsafe {
        crate::sys::raw_syscall6(crate::sys::Syscall6Args::new(
            abi::syscall::SYS_EXO_SPAWN_ENDPOINT_BIND,
            result as *mut abi::proc::SpawnEndpointLeaseV1 as usize,
            core::mem::size_of::<abi::proc::SpawnEndpointLeaseV1>(),
            0,
            0,
            0,
            0,
        ))
    }
}

#[derive(Clone, Copy)]
pub struct SpawnRingEntryView<'a> {
    pub kind: u32,
    pub flags: u32,
    pub seq: u64,
    pub trace_id: u64,
    /// Cooperative shared-memory generation snapshot. Diagnostic only; it is
    /// never an authorization, freshness, replay, or readiness source.
    pub transport_endpoint_generation: Option<core::num::NonZeroU32>,
    pub payload: &'a [u8],
}

impl core::fmt::Debug for SpawnRingEntryView<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SpawnRingEntryView")
            .field("kind", &self.kind)
            .field("flags", &self.flags)
            .field("seq", &self.seq)
            .field("trace_id", &self.trace_id)
            .field(
                "transport_endpoint_generation",
                &self.transport_endpoint_generation,
            )
            .field("payload_len", &self.payload.len())
            .finish()
    }
}

/// Linear consume guard. Until a caller explicitly commits or invalidates the
/// entry, unwinding restores `READY` so the owned snapshot remains retryable.
struct SpawnConsumeGuardV2 {
    status: *const core::sync::atomic::AtomicU32,
    armed: bool,
}

impl SpawnConsumeGuardV2 {
    fn new(status: &core::sync::atomic::AtomicU32) -> Self {
        Self {
            status: status as *const _,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SpawnConsumeGuardV2 {
    fn drop(&mut self) {
        if self.armed {
            unsafe {
                (*self.status).store(SPAWN_ENTRY_STATUS_READY, Ordering::Release);
            }
        }
    }
}

pub struct SpawnRing {
    base: usize,
    entry_count: u32,
    entry_stride: u32,
}

impl SpawnRing {
    pub const fn new(base: usize, entry_count: u32, entry_stride: u32) -> Self {
        Self {
            base,
            entry_count,
            entry_stride,
        }
    }

    /// # Safety
    ///
    /// `self.base` must point to a writable spawn ring mapping with at least
    /// `entry_count * entry_stride + header` bytes owned by the caller.
    pub unsafe fn init(&self) -> RingResult<()> {
        unsafe {
            if self.entry_count < 2
                || !self.entry_count.is_multiple_of(2)
                || self.entry_stride as usize <= size_of::<SpawnRingEntryV2>()
            {
                return Err(SpawnRingError::BadLayout);
            }
            let hdr = &mut *self.header_ptr();
            *hdr = SpawnRingHeaderV2::empty();
            hdr.magic = SPAWN_RING_MAGIC;
            hdr.version = SPAWN_RING_VERSION_V2;
            hdr.entry_count = self.entry_count;
            hdr.entry_stride = self.entry_stride;
            hdr.head.store(0, Ordering::Release);
            hdr.tail.store(0, Ordering::Release);
            hdr.io_head.store(0, Ordering::Release);
            hdr.io_tail.store(0, Ordering::Release);
            hdr.seq.store(0, Ordering::Release);
            hdr.doorbell_ready.store(0, Ordering::Release);
            hdr.doorbell_packed = 0;
            hdr.doorbell_mac = 0;
            for idx in 0..self.entry_count {
                let entry = &mut *self.entry_ptr(idx);
                *entry = SpawnRingEntryV2::empty();
                volatile_zeroize_bytes(
                    self.entry_payload_ptr(entry),
                    self.payload_storage_capacity(),
                );
            }
            fence(Ordering::Release);
            Ok(())
        }
    }

    pub fn payload_capacity(&self) -> usize {
        self.payload_storage_capacity()
            .saturating_sub(SPAWN_RING_HEADER_BYTES % SPAWN_RING_PAGE_SIZE)
    }

    /// Physical bytes following an entry header inside its fixed stride.
    /// A stride that cannot hold the header has zero capacity, even before init.
    /// The tail page skew is initialization-only guard space; producers must
    /// use `payload_capacity()` so one entry never shares a published payload
    /// page with the next entry's control header.
    pub fn payload_storage_capacity(&self) -> usize {
        (self.entry_stride as usize).saturating_sub(size_of::<SpawnRingEntryV2>())
    }

    pub fn fill_len(&self) -> u32 {
        self.lane_fill_len(SpawnRingLaneV2::DisplayOs)
            .and_then(|display| {
                self.lane_fill_len(SpawnRingLaneV2::IoOs)
                    .map(|io| display.saturating_add(io))
            })
            .unwrap_or(0)
    }

    pub fn lane_capacity(&self) -> u32 {
        self.entry_count / 2
    }

    pub fn lane_fill_len(&self, lane: SpawnRingLaneV2) -> RingResult<u32> {
        self.ensure_header_ready()?;
        let (head, tail) = self.lane_cursors(lane);
        let fill = tail
            .load(Ordering::Acquire)
            .checked_sub(head.load(Ordering::Acquire))
            .ok_or(SpawnRingError::Corrupt)?;
        if fill > self.lane_capacity() {
            return Err(SpawnRingError::Corrupt);
        }
        Ok(fill)
    }

    pub fn front_slot(&self, lane: SpawnRingLaneV2) -> RingResult<Option<u32>> {
        self.ensure_header_ready()?;
        let (head, tail) = self.lane_cursors(lane);
        let head = head.load(Ordering::Acquire);
        let fill = tail
            .load(Ordering::Acquire)
            .checked_sub(head)
            .ok_or(SpawnRingError::Corrupt)?;
        if fill > self.lane_capacity() {
            return Err(SpawnRingError::Corrupt);
        }
        if fill == 0 {
            return Ok(None);
        }
        Ok(Some(self.slot_for_cursor(lane, head)))
    }

    pub fn try_push_on_lane_with_trace(
        &self,
        lane: SpawnRingLaneV2,
        kind: u32,
        flags: u32,
        trace_id: u64,
        payload: &[u8],
    ) -> RingResult<SpawnRingPushReceiptV2> {
        self.ensure_header_ready()?;
        if SpawnRingLaneV2::from_owner_flags(flags) != Some(lane) {
            return Err(SpawnRingError::Corrupt);
        }
        let cap = self.payload_capacity();
        if payload.len() > cap {
            return Err(SpawnRingError::PayloadTooLarge);
        }
        unsafe {
            let hdr = &*self.header_ptr();
            let (head_cursor, tail_cursor) = self.lane_cursors(lane);
            let head = head_cursor.load(Ordering::Acquire);
            let tail = tail_cursor.load(Ordering::Acquire);
            let fill = tail.checked_sub(head).ok_or(SpawnRingError::Corrupt)?;
            if fill > self.lane_capacity() {
                return Err(SpawnRingError::Corrupt);
            }
            if fill == self.lane_capacity() {
                let slot = self.slot_for_cursor(lane, head);
                let status = (&*self.entry_ptr(slot)).status.load(Ordering::Acquire);
                return Err(match status {
                    SPAWN_ENTRY_STATUS_CONSUMING => SpawnRingError::ConsumerStalled,
                    SPAWN_ENTRY_STATUS_READY => SpawnRingError::Full,
                    SPAWN_ENTRY_STATUS_RESERVED => SpawnRingError::ReservationStalled,
                    _ => SpawnRingError::Corrupt,
                });
            }
            let next_tail = tail.checked_add(1).ok_or(SpawnRingError::CursorExhausted)?;
            let slot = self.slot_for_cursor(lane, tail);
            let entry = &mut *self.entry_ptr(slot);
            match entry.status.compare_exchange(
                SPAWN_ENTRY_STATUS_EMPTY,
                SPAWN_ENTRY_STATUS_RESERVED,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {}
                Err(SPAWN_ENTRY_STATUS_RESERVED) => {
                    return Err(SpawnRingError::ReservationStalled);
                }
                Err(SPAWN_ENTRY_STATUS_CONSUMING) => {
                    return Err(SpawnRingError::ConsumerStalled);
                }
                Err(SPAWN_ENTRY_STATUS_READY) => return Err(SpawnRingError::Corrupt),
                Err(_) => return Err(SpawnRingError::Corrupt),
            }
            let seq = match allocate_sequence(&hdr.seq) {
                Ok(sequence) => sequence,
                Err(error) => {
                    clear_entry(entry);
                    return Err(error);
                }
            };
            entry.kind = kind;
            entry.flags = flags;
            entry.seq = seq;
            entry.payload_len = payload.len() as u32;
            // This field is a diagnostic snapshot only. Its value cannot
            // accept, reject, bind, or order the request.
            entry.request_endpoint_generation =
                hdr.request_endpoint_generation.load(Ordering::Acquire);
            entry.reserved1 = trace_id;
            let payload_ptr = self.entry_payload_ptr(entry);
            core::ptr::copy_nonoverlapping(payload.as_ptr(), payload_ptr, payload.len());
            fence(Ordering::Release);
            entry
                .status
                .store(SPAWN_ENTRY_STATUS_READY, Ordering::Release);
            tail_cursor.store(next_tail, Ordering::Release);
            Ok(SpawnRingPushReceiptV2 {
                lane,
                slot,
                sequence: seq,
            })
        }
    }

    /// Consume one lane entry only when output custody is pre-reserved.
    ///
    /// A full sink fails before the entry CAS or callback. `Commit` and
    /// `Invalidate` publish their output into the reserved sink slot before
    /// clearing the entry and advancing the lane head. `Retry` and callback
    /// unwind leave the slot empty and restore the entry to `READY`. Because
    /// transport rollback cannot undo external effects, callbacks must finish
    /// fallible preparation before performing an irreversible effect.
    pub fn try_consume_on_lane_with_sink<F, T, const N: usize>(
        &self,
        lane: SpawnRingLaneV2,
        sink: &mut SpawnRingConsumeSinkV2<T, N>,
        f: F,
    ) -> RingResult<SpawnRingConsumeResultV2>
    where
        F: FnOnce(SpawnRingEntryView<'_>) -> SpawnRingConsumeDecisionV2<T>,
    {
        self.ensure_header_ready()?;
        unsafe {
            let (head_cursor, tail_cursor) = self.lane_cursors(lane);
            let head = head_cursor.load(Ordering::Acquire);
            let fill = tail_cursor
                .load(Ordering::Acquire)
                .checked_sub(head)
                .ok_or(SpawnRingError::Corrupt)?;
            if fill > self.lane_capacity() {
                return Err(SpawnRingError::Corrupt);
            }
            if fill == 0 {
                return Ok(SpawnRingConsumeResultV2::Empty { lane });
            }
            let reservation = sink.reserve().ok_or(SpawnRingError::SinkFull)?;
            let next_head = head.checked_add(1).ok_or(SpawnRingError::CursorExhausted)?;
            let slot = self.slot_for_cursor(lane, head);
            let entry = &mut *self.entry_ptr(slot);
            match entry.status.compare_exchange(
                SPAWN_ENTRY_STATUS_READY,
                SPAWN_ENTRY_STATUS_CONSUMING,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {}
                Err(SPAWN_ENTRY_STATUS_RESERVED) => {
                    return Err(SpawnRingError::ReservationStalled);
                }
                Err(SPAWN_ENTRY_STATUS_CONSUMING) => {
                    return Err(SpawnRingError::ConsumerStalled);
                }
                Err(_) => return Err(SpawnRingError::Corrupt),
            }
            let mut consume_guard = SpawnConsumeGuardV2::new(&entry.status);
            fence(Ordering::Acquire);
            let payload_len = entry.payload_len as usize;
            if payload_len > self.payload_capacity() {
                consume_guard.disarm();
                volatile_zeroize_bytes(self.entry_payload_ptr(entry), self.payload_capacity());
                invalidate_and_clear_entry(entry);
                head_cursor.store(next_head, Ordering::Release);
                return Err(SpawnRingError::Corrupt);
            }
            let payload_ptr = self.entry_payload_ptr(entry);
            let payload = core::slice::from_raw_parts(payload_ptr, payload_len);
            let view = SpawnRingEntryView {
                kind: entry.kind,
                flags: entry.flags,
                seq: entry.seq,
                trace_id: entry.reserved1,
                transport_endpoint_generation: core::num::NonZeroU32::new(
                    entry.request_endpoint_generation,
                ),
                payload,
            };
            if SpawnRingLaneV2::from_owner_flags(view.flags) != Some(lane) {
                consume_guard.disarm();
                volatile_zeroize_bytes(payload_ptr, self.payload_capacity());
                invalidate_and_clear_entry(entry);
                head_cursor.store(next_head, Ordering::Release);
                return Err(SpawnRingError::Corrupt);
            }
            let sequence = view.seq;
            match f(view) {
                SpawnRingConsumeDecisionV2::Retry => {
                    consume_guard.disarm();
                    entry
                        .status
                        .store(SPAWN_ENTRY_STATUS_READY, Ordering::Release);
                    Ok(SpawnRingConsumeResultV2::Retried {
                        lane,
                        slot,
                        sequence,
                    })
                }
                SpawnRingConsumeDecisionV2::Commit(output) => {
                    reservation.publish(output);
                    fence(Ordering::Release);
                    consume_guard.disarm();
                    volatile_zeroize_bytes(payload_ptr, self.payload_capacity());
                    clear_entry(entry);
                    head_cursor.store(next_head, Ordering::Release);
                    Ok(SpawnRingConsumeResultV2::Committed {
                        lane,
                        slot,
                        sequence,
                    })
                }
                SpawnRingConsumeDecisionV2::Invalidate(output) => {
                    reservation.publish(output);
                    fence(Ordering::Release);
                    consume_guard.disarm();
                    volatile_zeroize_bytes(payload_ptr, self.payload_capacity());
                    invalidate_and_clear_entry(entry);
                    head_cursor.store(next_head, Ordering::Release);
                    Ok(SpawnRingConsumeResultV2::Invalidated {
                        lane,
                        slot,
                        sequence,
                    })
                }
            }
        }
    }

    pub fn header_ptr(&self) -> *mut SpawnRingHeaderV2 {
        self.base as *mut SpawnRingHeaderV2
    }

    /// Publish a cooperative projection of the private endpoint generation.
    ///
    /// The projection is lossy by design and exists only for observation. It
    /// must never be consumed as authority, freshness, readiness, or a nonce.
    ///
    /// # Safety
    ///
    /// Only the single request consumer may publish this diagnostic field.
    pub unsafe fn publish_request_endpoint_diagnostic_generation(
        &self,
        private_generation: u64,
    ) -> RingResult<u32> {
        self.ensure_header_ready()?;
        if private_generation == 0 {
            return Err(SpawnRingError::Corrupt);
        }
        let diagnostic_generation = u32::try_from(private_generation).unwrap_or(u32::MAX);
        let header = unsafe { &*self.header_ptr() };
        header
            .request_endpoint_generation
            .store(diagnostic_generation, Ordering::Release);
        Ok(diagnostic_generation)
    }

    fn header_ready(&self) -> bool {
        unsafe {
            let header = &*self.header_ptr();
            header.magic == SPAWN_RING_MAGIC
                && header.version == SPAWN_RING_VERSION_V2
                && header.entry_count == self.entry_count
                && header.entry_stride == self.entry_stride
                && self.entry_count >= 2
                && self.entry_count.is_multiple_of(2)
        }
    }

    fn ensure_header_ready(&self) -> RingResult<()> {
        if self.header_ready() {
            Ok(())
        } else {
            Err(SpawnRingError::Corrupt)
        }
    }

    unsafe fn entry_ptr(&self, idx: u32) -> *mut SpawnRingEntryV2 {
        let base = self.base + size_of::<SpawnRingHeaderV2>();
        let off = idx as usize * self.entry_stride as usize;
        (base + off) as *mut SpawnRingEntryV2
    }

    unsafe fn entry_payload_ptr(&self, entry: &SpawnRingEntryV2) -> *mut u8 {
        unsafe {
            let base = entry as *const SpawnRingEntryV2 as *mut u8;
            base.add(size_of::<SpawnRingEntryV2>())
        }
    }

    fn lane_cursors(
        &self,
        lane: SpawnRingLaneV2,
    ) -> (
        &core::sync::atomic::AtomicU32,
        &core::sync::atomic::AtomicU32,
    ) {
        let header = unsafe { &*self.header_ptr() };
        match lane {
            SpawnRingLaneV2::DisplayOs => (&header.head, &header.tail),
            SpawnRingLaneV2::IoOs => (&header.io_head, &header.io_tail),
        }
    }

    fn slot_for_cursor(&self, lane: SpawnRingLaneV2, cursor: u32) -> u32 {
        lane.physical_offset() + 2 * (cursor % self.lane_capacity())
    }
}

fn allocate_sequence(sequence: &core::sync::atomic::AtomicU64) -> RingResult<u64> {
    let mut current = sequence.load(Ordering::Acquire);
    loop {
        let next = current
            .checked_add(1)
            .filter(|sequence| *sequence != 0)
            .ok_or(SpawnRingError::SequenceExhausted)?;
        match sequence.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Ok(next),
            Err(observed) => current = observed,
        }
    }
}

fn clear_entry(entry: &mut SpawnRingEntryV2) {
    entry.payload_len = 0;
    entry.kind = 0;
    entry.flags = 0;
    entry.seq = 0;
    entry.request_endpoint_generation = 0;
    entry.reserved1 = 0;
    entry
        .status
        .store(SPAWN_ENTRY_STATUS_EMPTY, Ordering::Release);
}

unsafe fn volatile_zeroize_bytes(bytes: *mut u8, len: usize) {
    const WORD_BYTES: usize = size_of::<u64>();
    let mut offset = 0;
    // All callers own ordinary RAM. Preserve the complete byte range while
    // reducing volatile store count; neither the head nor tail crosses it.
    while offset < len && (unsafe { bytes.add(offset) } as usize) % align_of::<u64>() != 0 {
        unsafe { core::ptr::write_volatile(bytes.add(offset), 0) };
        offset += 1;
    }
    while len - offset >= WORD_BYTES {
        unsafe { core::ptr::write_volatile(bytes.add(offset).cast::<u64>(), 0) };
        offset += WORD_BYTES;
    }
    while offset < len {
        unsafe { core::ptr::write_volatile(bytes.add(offset), 0) };
        offset += 1;
    }
    core::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn invalidate_and_clear_entry(entry: &mut SpawnRingEntryV2) {
    entry
        .status
        .store(SPAWN_ENTRY_STATUS_INVALIDATED, Ordering::Release);
    fence(Ordering::Release);
    clear_entry(entry);
}

pub fn spawn_ring_header_ready(header: &SpawnRingHeaderV2) -> bool {
    header.magic == SPAWN_RING_MAGIC
        && header.version == SPAWN_RING_VERSION_V2
        && header.entry_count == SPAWN_RING_ENTRY_COUNT
        && header.entry_stride as usize == SPAWN_RING_ENTRY_STRIDE
}

/// Publish a doorbell capability into an already mapped spawn-ring header.
///
/// # Safety
///
/// `header_ptr` must be non-null, properly aligned, valid for mutable access to a
/// `SpawnRingHeaderV2`, and must refer to a live spawn-ring header shared with the
/// caller's synchronization domain. No other writer may concurrently mutate the
/// doorbell fields while this function runs.
pub unsafe fn publish_doorbell_cap(header_ptr: *mut SpawnRingHeaderV2, cap: &Capability) {
    let hdr = unsafe { &mut *header_ptr };
    let (packed, mac) = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, packed);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, mac);
    }
    hdr.doorbell_ready.store(1, Ordering::Release);
}

/// Load a doorbell capability from an already mapped spawn-ring header.
///
/// # Safety
///
/// `header_ptr` must be non-null, properly aligned, valid for shared access to a
/// `SpawnRingHeaderV2`, and must refer to a live spawn-ring header whose
/// `doorbell_ready` flag uses the same acquire/release protocol as this reader.
pub unsafe fn try_load_doorbell_cap(header_ptr: *const SpawnRingHeaderV2) -> Option<Capability> {
    let hdr = unsafe { &*header_ptr };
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn make_test_ring(entry_count: u32, entry_stride: u32) -> (SpawnRing, Vec<u64>) {
        let total_bytes = SPAWN_RING_HEADER_BYTES + entry_count as usize * entry_stride as usize;
        let words = total_bytes.div_ceil(size_of::<u64>());
        let mut backing = vec![0u64; words];
        let ring = SpawnRing::new(backing.as_mut_ptr() as usize, entry_count, entry_stride);
        unsafe {
            ring.init().expect("ring init should succeed");
        }
        (ring, backing)
    }

    fn flags(lane: SpawnRingLaneV2) -> u32 {
        abi::spawn::spawn_ring_owner_pid_flags(lane.owner(), 41)
    }

    fn consume_once<T, F>(
        ring: &SpawnRing,
        lane: SpawnRingLaneV2,
        consume: F,
    ) -> RingResult<SpawnRingConsumeResultV2>
    where
        F: FnOnce(SpawnRingEntryView<'_>) -> SpawnRingConsumeDecisionV2<T>,
    {
        let mut sink = SpawnRingConsumeSinkV2::<T, 1>::new();
        ring.try_consume_on_lane_with_sink(lane, &mut sink, consume)
    }

    unsafe fn payload_snapshot(ring: &SpawnRing, slot: u32, len: usize) -> Vec<u8> {
        unsafe {
            let entry = &*ring.entry_ptr(slot);
            core::slice::from_raw_parts(ring.entry_payload_ptr(entry), len).to_vec()
        }
    }

    #[test]
    fn volatile_zeroization_covers_unaligned_heads_and_tails_without_touching_canaries() {
        for alignment in 0..align_of::<u64>() {
            for len in [
                0, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 4095, 4096, 4097, 8193,
            ] {
                let start = 2 * size_of::<u64>() + alignment;
                let mut backing = vec![u64::MAX; (start + len + 16).div_ceil(size_of::<u64>())];
                let bytes = unsafe {
                    core::slice::from_raw_parts_mut(
                        backing.as_mut_ptr().cast::<u8>(),
                        backing.len() * size_of::<u64>(),
                    )
                };
                unsafe { volatile_zeroize_bytes(bytes.as_mut_ptr().add(start), len) };
                assert!(bytes[..start].iter().all(|byte| *byte == 0xff));
                assert!(bytes[start..start + len].iter().all(|byte| *byte == 0));
                assert!(bytes[start + len..].iter().all(|byte| *byte == 0xff));
            }
        }
    }

    #[test]
    fn producer_lanes_roundtrip_without_cross_slot_overwrite() {
        let (ring, _backing) = make_test_ring(4, 128);
        let display = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                7,
                flags(SpawnRingLaneV2::DisplayOs),
                11,
                b"display",
            )
            .expect("display push");
        let io = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::IoOs,
                8,
                flags(SpawnRingLaneV2::IoOs),
                12,
                b"io",
            )
            .expect("io push");
        assert_eq!(display.slot % 2, 0);
        assert_eq!(io.slot % 2, 1);
        assert_eq!(ring.fill_len(), 2);

        let mut seen = Vec::new();
        let mut sink = SpawnRingConsumeSinkV2::<&str, 1>::new();
        let result = ring
            .try_consume_on_lane_with_sink(SpawnRingLaneV2::IoOs, &mut sink, |entry| {
                seen.extend_from_slice(entry.payload);
                SpawnRingConsumeDecisionV2::Commit("io-response")
            })
            .expect("io consume");
        assert!(matches!(result, SpawnRingConsumeResultV2::Committed { .. }));
        assert_eq!(sink.get(0), Some(&"io-response"));
        assert_eq!(seen, b"io");
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(1));
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::IoOs), Ok(0));
    }

    #[test]
    fn lane_owner_mismatch_and_unknown_legacy_owner_are_rejected() {
        let (ring, _backing) = make_test_ring(4, 128);
        assert_eq!(
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::IoOs),
                7,
                b"bad",
            ),
            Err(SpawnRingError::Corrupt)
        );
        assert_eq!(
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                abi::spawn::SPAWN_RING_OWNER_UNKNOWN,
                8,
                b"legacy",
            ),
            Err(SpawnRingError::Corrupt)
        );
        assert_eq!(ring.fill_len(), 0);
    }

    #[test]
    fn consuming_single_slot_rejects_new_publication_then_publishes_once_after_release() {
        let (ring, _backing) = make_test_ring(2, 128);
        let first = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                10,
                b"first",
            )
            .unwrap();
        let header = unsafe { &*ring.header_ptr() };
        let seq_before = header.seq.load(Ordering::Acquire);
        let tail_before = header.tail.load(Ordering::Acquire);
        let mut sink = SpawnRingConsumeSinkV2::<(), 1>::new();
        ring.try_consume_on_lane_with_sink(SpawnRingLaneV2::DisplayOs, &mut sink, |entry| {
            assert_eq!(entry.trace_id, 10);
            assert_eq!(entry.payload, b"first");
            assert_eq!(
                ring.try_push_on_lane_with_trace(
                    SpawnRingLaneV2::DisplayOs,
                    1,
                    flags(SpawnRingLaneV2::DisplayOs),
                    20,
                    b"second",
                ),
                Err(SpawnRingError::ConsumerStalled)
            );
            assert_eq!(header.seq.load(Ordering::Acquire), seq_before);
            assert_eq!(header.tail.load(Ordering::Acquire), tail_before);
            assert_eq!(entry.payload, b"first");
            SpawnRingConsumeDecisionV2::Commit(())
        })
        .unwrap();
        let second = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                20,
                b"second",
            )
            .unwrap();
        assert_eq!(second.sequence, first.sequence + 1);
        assert_eq!(header.tail.load(Ordering::Acquire), tail_before + 1);
        let mut sink = SpawnRingConsumeSinkV2::<u64, 1>::new();
        ring.try_consume_on_lane_with_sink(SpawnRingLaneV2::DisplayOs, &mut sink, |entry| {
            assert_eq!(entry.payload, b"second");
            SpawnRingConsumeDecisionV2::Commit(entry.trace_id)
        })
        .unwrap();
        assert_eq!(sink.get(0), Some(&20));
        let mut next_sink = SpawnRingConsumeSinkV2::<(), 1>::new();
        assert_eq!(
            ring.try_consume_on_lane_with_sink(SpawnRingLaneV2::DisplayOs, &mut next_sink, |_| {
                panic!("duplicate consume")
            }),
            Ok(SpawnRingConsumeResultV2::Empty {
                lane: SpawnRingLaneV2::DisplayOs
            })
        );
    }

    #[test]
    fn retry_restores_ready_without_advancing_consumer_cursor() {
        let (ring, _backing) = make_test_ring(4, 128);
        let receipt = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                3,
                b"retry",
            )
            .expect("push");
        let head_before = unsafe { (*ring.header_ptr()).head.load(Ordering::Acquire) };
        let first = consume_once(&ring, SpawnRingLaneV2::DisplayOs, |_| {
            SpawnRingConsumeDecisionV2::<()>::Retry
        })
        .expect("retry decision");
        assert_eq!(
            first,
            SpawnRingConsumeResultV2::Retried {
                lane: SpawnRingLaneV2::DisplayOs,
                slot: receipt.slot,
                sequence: receipt.sequence,
            }
        );
        assert_eq!(
            unsafe { (*ring.header_ptr()).head.load(Ordering::Acquire) },
            head_before
        );
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(1));
        assert_eq!(
            unsafe { payload_snapshot(&ring, receipt.slot, b"retry".len()) },
            b"retry",
            "Retry must preserve the exact payload for the next bounded attempt"
        );
        assert!(matches!(
            consume_once(&ring, SpawnRingLaneV2::DisplayOs, |_| {
                SpawnRingConsumeDecisionV2::Commit(())
            }),
            Ok(SpawnRingConsumeResultV2::Committed { .. })
        ));
    }

    #[test]
    fn terminal_consumption_zeroizes_every_payload_page() {
        const ENTRY_STRIDE: u32 = 12 * 1024;
        let payload = vec![0xA5; 8 * 1024 + 173];

        for invalidate in [false, true] {
            let (ring, _backing) = make_test_ring(4, ENTRY_STRIDE);
            let slot = ring.slot_for_cursor(SpawnRingLaneV2::DisplayOs, 0);
            unsafe {
                let entry = &*ring.entry_ptr(slot);
                core::ptr::write_bytes(
                    ring.entry_payload_ptr(entry),
                    0xcc,
                    ring.payload_storage_capacity(),
                );
            }
            let receipt = ring
                .try_push_on_lane_with_trace(
                    SpawnRingLaneV2::DisplayOs,
                    1,
                    flags(SpawnRingLaneV2::DisplayOs),
                    0x5151,
                    &payload,
                )
                .expect("multi-page payload push");
            assert_eq!(
                unsafe { payload_snapshot(&ring, receipt.slot, payload.len()) },
                payload
            );

            let result = consume_once(&ring, SpawnRingLaneV2::DisplayOs, |_| {
                if invalidate {
                    SpawnRingConsumeDecisionV2::Invalidate(())
                } else {
                    SpawnRingConsumeDecisionV2::Commit(())
                }
            })
            .expect("terminal consume");
            assert_eq!(
                matches!(result, SpawnRingConsumeResultV2::Invalidated { .. }),
                invalidate
            );
            assert!(
                unsafe { payload_snapshot(&ring, receipt.slot, ring.payload_capacity()) }
                    .iter()
                    .all(|byte| *byte == 0),
                "Commit and Invalidate must wipe all publishable capacity, including unused bytes"
            );
            assert!(
                unsafe { payload_snapshot(&ring, receipt.slot, ring.payload_storage_capacity()) }
                    [ring.payload_capacity()..]
                    .iter()
                    .all(|byte| *byte == 0xcc),
                "terminal scrub must not extend into the initialization-only storage tail"
            );
        }
    }

    #[test]
    fn corrupt_length_or_lane_owner_zeroizes_all_payload_before_advancing() {
        const ENTRY_STRIDE: u32 = 12 * 1024;
        let payload = vec![0x5A; 8 * 1024 + 29];
        for corrupt_length in [false, true] {
            let (ring, _backing) = make_test_ring(4, ENTRY_STRIDE);
            let slot = ring.slot_for_cursor(SpawnRingLaneV2::DisplayOs, 0);
            unsafe {
                let entry = &*ring.entry_ptr(slot);
                core::ptr::write_bytes(
                    ring.entry_payload_ptr(entry),
                    0xcc,
                    ring.payload_capacity(),
                );
            }
            let receipt = ring
                .try_push_on_lane_with_trace(
                    SpawnRingLaneV2::DisplayOs,
                    1,
                    flags(SpawnRingLaneV2::DisplayOs),
                    0x6262,
                    &payload,
                )
                .expect("multi-page payload push");
            unsafe {
                let entry = &mut *ring.entry_ptr(receipt.slot);
                if corrupt_length {
                    entry.payload_len = (ring.payload_capacity() + 1) as u32;
                } else {
                    entry.flags = flags(SpawnRingLaneV2::IoOs);
                    entry.payload_len = 1;
                }
            }

            assert_eq!(
                consume_once::<(), _>(&ring, SpawnRingLaneV2::DisplayOs, |_| {
                    panic!("corruption must fail before the consumer callback")
                }),
                Err(SpawnRingError::Corrupt)
            );
            assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(0));
            assert!(
                unsafe { payload_snapshot(&ring, receipt.slot, ring.payload_capacity()) }
                    .iter()
                    .all(|byte| *byte == 0),
                "a corrupt length or lane owner must wipe all publishable capacity"
            );
        }
    }

    #[test]
    fn payload_capacities_are_bounded_before_mapping_initialization() {
        let header_bytes = size_of::<SpawnRingEntryV2>() as u32;
        for stride in 0..=header_bytes {
            let ring = SpawnRing::new(0, 2, stride);
            assert_eq!(ring.payload_storage_capacity(), 0, "stride {stride}");
            assert_eq!(ring.payload_capacity(), 0, "stride {stride}");
        }

        // Querying geometry does not dereference the still-unmapped base.
        let one_byte = SpawnRing::new(0, 2, header_bytes + 1);
        assert_eq!(one_byte.payload_storage_capacity(), 1);
        assert_eq!(one_byte.payload_capacity(), 0);

        let guard_bytes = (SPAWN_RING_HEADER_BYTES % SPAWN_RING_PAGE_SIZE) as u32;
        let one_publishable_byte = SpawnRing::new(0, 2, header_bytes + guard_bytes + 1);
        assert_eq!(one_publishable_byte.payload_capacity(), 1);
        assert_eq!(
            one_publishable_byte.payload_storage_capacity(),
            guard_bytes as usize + 1
        );
    }

    #[test]
    fn initialization_zeroizes_every_slot_payload_capacity() {
        const ENTRY_STRIDE: u32 = 12 * 1024;
        let total_bytes = SPAWN_RING_HEADER_BYTES + 4 * ENTRY_STRIDE as usize;
        let words = total_bytes.div_ceil(size_of::<u64>());
        let mut backing = vec![u64::MAX; words];
        let ring = SpawnRing::new(backing.as_mut_ptr() as usize, 4, ENTRY_STRIDE);

        unsafe { ring.init().expect("ring init") };
        for slot in 0..4 {
            assert!(
                unsafe { payload_snapshot(&ring, slot, ring.payload_storage_capacity()) }
                    .iter()
                    .all(|byte| *byte == 0),
                "init must wipe the complete prior payload capacity for slot {slot}"
            );
        }
    }

    #[test]
    fn full_sink_rejects_before_callback_without_consuming_entry_or_payload() {
        let (ring, _backing) = make_test_ring(4, 128);
        let receipt = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                4,
                b"sink-retry",
            )
            .expect("push");
        let head_before = unsafe { (*ring.header_ptr()).head.load(Ordering::Acquire) };
        let payload_before = unsafe {
            let entry = &*ring.entry_ptr(receipt.slot);
            core::slice::from_raw_parts(ring.entry_payload_ptr(entry), entry.payload_len as usize)
                .to_vec()
        };
        let mut full_sink = SpawnRingConsumeSinkV2::<[u8; 4], 0>::new();
        let callback_called = std::cell::Cell::new(false);
        assert_eq!(
            ring.try_consume_on_lane_with_sink(SpawnRingLaneV2::DisplayOs, &mut full_sink, |_| {
                callback_called.set(true);
                SpawnRingConsumeDecisionV2::Commit(*b"resp")
            },),
            Err(SpawnRingError::SinkFull)
        );
        assert!(!callback_called.get());
        assert_eq!(
            unsafe { (*ring.header_ptr()).head.load(Ordering::Acquire) },
            head_before
        );
        unsafe {
            let entry = &*ring.entry_ptr(receipt.slot);
            assert_eq!(
                entry.status.load(Ordering::Acquire),
                SPAWN_ENTRY_STATUS_READY
            );
            assert_eq!(
                core::slice::from_raw_parts(
                    ring.entry_payload_ptr(entry),
                    entry.payload_len as usize,
                ),
                payload_before.as_slice()
            );
        }
    }

    #[test]
    fn empty_lane_is_observed_before_sink_capacity_is_required() {
        let (ring, _backing) = make_test_ring(4, 128);
        let mut full_sink = SpawnRingConsumeSinkV2::<(), 0>::new();
        let callback_called = std::cell::Cell::new(false);

        assert_eq!(
            ring.try_consume_on_lane_with_sink(SpawnRingLaneV2::DisplayOs, &mut full_sink, |_| {
                callback_called.set(true);
                SpawnRingConsumeDecisionV2::Commit(())
            },),
            Ok(SpawnRingConsumeResultV2::Empty {
                lane: SpawnRingLaneV2::DisplayOs,
            })
        );
        assert!(!callback_called.get());
    }

    #[test]
    fn invalidation_advances_once_and_prevents_duplicate_consume() {
        let (ring, _backing) = make_test_ring(4, 128);
        ring.try_push_on_lane_with_trace(
            SpawnRingLaneV2::IoOs,
            1,
            flags(SpawnRingLaneV2::IoOs),
            4,
            b"reject",
        )
        .expect("push");
        assert!(matches!(
            consume_once(&ring, SpawnRingLaneV2::IoOs, |_| {
                SpawnRingConsumeDecisionV2::Invalidate(())
            }),
            Ok(SpawnRingConsumeResultV2::Invalidated { .. })
        ));
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::IoOs), Ok(0));
        assert_eq!(
            consume_once::<(), _>(&ring, SpawnRingLaneV2::IoOs, |_| {
                panic!("empty lane must not invoke consumer")
            }),
            Ok(SpawnRingConsumeResultV2::Empty {
                lane: SpawnRingLaneV2::IoOs,
            })
        );
    }

    #[test]
    fn shared_generation_roundtrips_as_raw_diagnostic_only() {
        let (ring, _backing) = make_test_ring(4, 128);
        let generation = unsafe {
            ring.publish_request_endpoint_diagnostic_generation(7)
                .expect("diagnostic publish")
        };
        ring.try_push_on_lane_with_trace(
            SpawnRingLaneV2::DisplayOs,
            1,
            flags(SpawnRingLaneV2::DisplayOs),
            99,
            b"raw",
        )
        .expect("diagnostic cannot gate push");
        assert!(matches!(
            consume_once(&ring, SpawnRingLaneV2::DisplayOs, |entry| {
                assert_eq!(
                    entry.transport_endpoint_generation,
                    core::num::NonZeroU32::new(generation)
                );
                SpawnRingConsumeDecisionV2::Commit(())
            }),
            Ok(SpawnRingConsumeResultV2::Committed { .. })
        ));
    }

    #[test]
    fn sequence_exhaustion_fails_closed_without_zero_or_duplicate() {
        let (ring, _backing) = make_test_ring(4, 128);
        unsafe {
            (*ring.header_ptr())
                .seq
                .store(u64::MAX - 1, Ordering::Release);
        }
        let last = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                1,
                b"last",
            )
            .expect("last non-zero sequence is valid");
        assert_eq!(last.sequence, u64::MAX);
        assert!(matches!(
            consume_once(&ring, SpawnRingLaneV2::DisplayOs, |_| {
                SpawnRingConsumeDecisionV2::Commit(())
            }),
            Ok(SpawnRingConsumeResultV2::Committed { .. })
        ));
        assert_eq!(
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                2,
                b"wrapped",
            ),
            Err(SpawnRingError::SequenceExhausted)
        );
        assert_eq!(ring.fill_len(), 0);
        assert_eq!(
            unsafe { (*ring.header_ptr()).seq.load(Ordering::Acquire) },
            u64::MAX
        );
    }

    #[test]
    fn cursor_exhaustion_requires_ring_recreation_without_wrap_aba() {
        let (ring, _backing) = make_test_ring(4, 128);
        unsafe {
            (*ring.header_ptr()).head.store(u32::MAX, Ordering::Release);
            (*ring.header_ptr()).tail.store(u32::MAX, Ordering::Release);
        }
        assert_eq!(
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                5,
                b"no-wrap",
            ),
            Err(SpawnRingError::CursorExhausted)
        );
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::DisplayOs), Ok(0));
    }

    #[test]
    fn unpublished_reservation_is_typed_stalled_instead_of_implicit_full() {
        let (ring, _backing) = make_test_ring(4, 128);
        unsafe {
            (*ring.entry_ptr(0))
                .status
                .store(SPAWN_ENTRY_STATUS_RESERVED, Ordering::Release);
        }
        assert_eq!(
            ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                1,
                flags(SpawnRingLaneV2::DisplayOs),
                6,
                b"stalled",
            ),
            Err(SpawnRingError::ReservationStalled)
        );
    }

    #[test]
    fn consume_callback_unwind_restores_ready_and_preserves_retryability() {
        let (ring, _backing) = make_test_ring(4, 128);
        let receipt = ring
            .try_push_on_lane_with_trace(
                SpawnRingLaneV2::IoOs,
                1,
                flags(SpawnRingLaneV2::IoOs),
                7,
                b"retry-after-unwind",
            )
            .expect("push");
        let (head_before, status_before, payload_before) = unsafe {
            let entry = &*ring.entry_ptr(receipt.slot);
            let payload = core::slice::from_raw_parts(
                ring.entry_payload_ptr(entry),
                entry.payload_len as usize,
            )
            .to_vec();
            (
                (*ring.header_ptr()).io_head.load(Ordering::Acquire),
                entry.status.load(Ordering::Acquire),
                payload,
            )
        };
        assert_eq!(status_before, SPAWN_ENTRY_STATUS_READY);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = consume_once::<(), _>(&ring, SpawnRingLaneV2::IoOs, |_| {
                panic!("synthetic consumer unwind")
            });
        }));
        assert!(unwind.is_err());
        let (head_after, status_after, payload_after) = unsafe {
            let entry = &*ring.entry_ptr(receipt.slot);
            let payload = core::slice::from_raw_parts(
                ring.entry_payload_ptr(entry),
                entry.payload_len as usize,
            )
            .to_vec();
            (
                (*ring.header_ptr()).io_head.load(Ordering::Acquire),
                entry.status.load(Ordering::Acquire),
                payload,
            )
        };
        assert_eq!(head_after, head_before);
        assert_eq!(status_after, SPAWN_ENTRY_STATUS_READY);
        assert_eq!(payload_after, payload_before);
        assert_eq!(ring.lane_fill_len(SpawnRingLaneV2::IoOs), Ok(1));
        assert!(matches!(
            consume_once(&ring, SpawnRingLaneV2::IoOs, |_| {
                SpawnRingConsumeDecisionV2::Commit(())
            }),
            Ok(SpawnRingConsumeResultV2::Committed { .. })
        ));
    }
}
