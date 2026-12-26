use crate::capability::CapToken;
use core::sync::atomic::AtomicU32;

/// Canonical shared-memory contract for the kernel -> DisplayOS stdout SPSC
/// ring.  The producer owns `prod`, the consumer owns `cons`, and both sides
/// may atomically update/read `dropped`.
pub const STDOUT_RING_MAGIC_V2: u32 = 0x584f_524f; // "XORO"
pub const STDOUT_RING_VERSION_V2: u16 = 2;
pub const STDOUT_RING_HEADER_BYTES_V2: usize = 24;
pub const STDOUT_RING_HEADER_ALIGN_V2: usize = 4;
pub const STDOUT_RING_RECORD_HEADER_BYTES_V2: usize = 4;
/// A complete record-header-sized gap makes `prod == cons` unambiguously empty.
pub const STDOUT_RING_RESERVED_GAP_BYTES_V2: usize = STDOUT_RING_RECORD_HEADER_BYTES_V2;
pub const STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2: usize = 2048;
pub const STDOUT_RING_MIN_CAPACITY_BYTES_V2: usize =
    STDOUT_RING_RESERVED_GAP_BYTES_V2 + STDOUT_RING_RECORD_HEADER_BYTES_V2 + 1;

pub const STDOUT_RING_MAGIC_OFFSET_V2: usize = 0;
pub const STDOUT_RING_VERSION_OFFSET_V2: usize = 4;
pub const STDOUT_RING_FLAGS_OFFSET_V2: usize = 6;
pub const STDOUT_RING_CAPACITY_OFFSET_V2: usize = 8;
pub const STDOUT_RING_PROD_OFFSET_V2: usize = 12;
pub const STDOUT_RING_CONS_OFFSET_V2: usize = 16;
pub const STDOUT_RING_DROPPED_OFFSET_V2: usize = 20;

#[repr(C)]
pub struct StdoutRingHeaderV2 {
    pub magic: u32,
    pub ver: u16,
    pub flags: u16,
    pub size: u32,
    pub prod: AtomicU32,
    pub cons: AtomicU32,
    pub dropped: AtomicU32,
}

const _: [(); STDOUT_RING_HEADER_BYTES_V2] = [(); core::mem::size_of::<StdoutRingHeaderV2>()];
const _: [(); STDOUT_RING_HEADER_ALIGN_V2] = [(); core::mem::align_of::<StdoutRingHeaderV2>()];

pub const fn stdout_ring_capacity_is_valid_v2(capacity: usize) -> bool {
    capacity >= STDOUT_RING_MIN_CAPACITY_BYTES_V2 && capacity <= u32::MAX as usize
}

/// Maximum payload accepted by both producer and consumer for this capacity.
pub const fn stdout_ring_max_payload_bytes_v2(capacity: usize) -> Option<usize> {
    if !stdout_ring_capacity_is_valid_v2(capacity) {
        return None;
    }
    let bounded = capacity - STDOUT_RING_RESERVED_GAP_BYTES_V2 - STDOUT_RING_RECORD_HEADER_BYTES_V2;
    Some(if bounded < STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2 {
        bounded
    } else {
        STDOUT_RING_MAX_RECORD_PAYLOAD_BYTES_V2
    })
}

/// Returns the complete wire length only for a payload accepted by both ends.
pub const fn stdout_ring_record_wire_len_v2(capacity: usize, payload_len: usize) -> Option<usize> {
    let Some(max_payload) = stdout_ring_max_payload_bytes_v2(capacity) else {
        return None;
    };
    if payload_len == 0 || payload_len > max_payload {
        return None;
    }
    STDOUT_RING_RECORD_HEADER_BYTES_V2.checked_add(payload_len)
}

/// Bytes currently committed by the producer.  With the reserved gap intact,
/// equal cursors mean empty and can never mean full.
pub const fn stdout_ring_used_bytes_v2(capacity: usize, prod: usize, cons: usize) -> Option<usize> {
    if !stdout_ring_capacity_is_valid_v2(capacity) || prod >= capacity || cons >= capacity {
        return None;
    }
    let used = if prod >= cons {
        prod - cons
    } else {
        capacity - (cons - prod)
    };
    if used > capacity - STDOUT_RING_RESERVED_GAP_BYTES_V2 {
        None
    } else {
        Some(used)
    }
}

pub const fn stdout_ring_producer_available_bytes_v2(
    capacity: usize,
    prod: usize,
    cons: usize,
) -> Option<usize> {
    let Some(used) = stdout_ring_used_bytes_v2(capacity, prod, cons) else {
        return None;
    };
    Some(capacity - STDOUT_RING_RESERVED_GAP_BYTES_V2 - used)
}

pub const fn stdout_ring_producer_admits_wire_len_v2(
    capacity: usize,
    prod: usize,
    cons: usize,
    wire_len: usize,
) -> bool {
    wire_len > STDOUT_RING_RECORD_HEADER_BYTES_V2
        && wire_len < capacity
        && match stdout_ring_producer_available_bytes_v2(capacity, prod, cons) {
            Some(available) => wire_len <= available,
            None => false,
        }
}

pub const fn stdout_ring_record_is_readable_v2(
    capacity: usize,
    prod: usize,
    cons: usize,
    payload_len: usize,
) -> bool {
    let Some(wire_len) = stdout_ring_record_wire_len_v2(capacity, payload_len) else {
        return false;
    };
    match stdout_ring_used_bytes_v2(capacity, prod, cons) {
        Some(used) => wire_len <= used,
        None => false,
    }
}

/// Versioned capability envelope for a strictly registered LogSink.
///
/// The caller initializes `version` and `flags`, then passes the structure as
/// the output buffer to `SYS_LOG_REGISTER_SINK`.  On success the kernel fills
/// the remaining fields and authenticates `token`.  The whole structure must
/// subsequently be presented to `SYS_LOG_BIND`; a numeric sink id alone is
/// deliberately insufficient for strict sinks.
pub const LOG_SINK_CAPABILITY_VERSION_V1: u16 = 1;
pub const LOG_SINK_CAPABILITY_FLAG_STRICT: u16 = 1 << 0;
pub const LOG_SINK_CAPABILITY_FLAGS_KNOWN_MASK: u16 = LOG_SINK_CAPABILITY_FLAG_STRICT;

/// Resource type used by strict LogSink capability tokens.
pub const LOG_SINK_RESOURCE_TYPE: u8 = 0x0c;
pub const LOG_SINK_CAPABILITY_REQUIRED_RIGHTS: u32 = (1 << 1) | (1 << 6); // W | D
pub const LOG_SINK_ID_BITS: u32 = 8;
pub const LOG_SINK_ID_MASK: u32 = (1 << LOG_SINK_ID_BITS) - 1;
pub const LOG_SINK_GENERATION_MASK: u32 = 0x000f_ffff;

pub const fn log_sink_resource_id(sink_id: u32, generation: u32) -> u32 {
    ((LOG_SINK_RESOURCE_TYPE as u32) << 28)
        | ((generation & LOG_SINK_GENERATION_MASK) << LOG_SINK_ID_BITS)
        | (sink_id & LOG_SINK_ID_MASK)
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogSinkCapabilityV1 {
    pub version: u16,
    pub flags: u16,
    pub sink_id: u32,
    /// Generation-bearing process id of the registering process.
    pub owner_pid: u32,
    /// LogSink registry generation.  This is independent of PID generation.
    pub generation: u32,
    pub token: CapToken,
}

impl LogSinkCapabilityV1 {
    pub const fn strict_request() -> Self {
        Self {
            version: LOG_SINK_CAPABILITY_VERSION_V1,
            flags: LOG_SINK_CAPABILITY_FLAG_STRICT,
            sink_id: 0,
            owner_pid: 0,
            generation: 0,
            token: CapToken::empty(),
        }
    }

    pub const fn has_only_known_flags(&self) -> bool {
        (self.flags & !LOG_SINK_CAPABILITY_FLAGS_KNOWN_MASK) == 0
    }

    pub const fn is_strict_request(&self) -> bool {
        self.version == LOG_SINK_CAPABILITY_VERSION_V1
            && self.flags == LOG_SINK_CAPABILITY_FLAG_STRICT
            && self.sink_id == 0
            && self.owner_pid == 0
            && self.generation == 0
            && self.token.res_id == 0
            && self.token.rights == 0
            && self.token.mac == 0
    }

    /// Performs ABI-level structural checks only.  Authenticity and current
    /// resource ownership remain kernel responsibilities.
    pub const fn is_structurally_valid_strict(&self) -> bool {
        self.version == LOG_SINK_CAPABILITY_VERSION_V1
            && self.flags == LOG_SINK_CAPABILITY_FLAG_STRICT
            && self.sink_id != 0
            && self.owner_pid != 0
            && self.generation != 0
            && self.sink_id <= LOG_SINK_ID_MASK
            && self.generation <= LOG_SINK_GENERATION_MASK
            && self.token.res_id == log_sink_resource_id(self.sink_id, self.generation)
            && self.token.rights == LOG_SINK_CAPABILITY_REQUIRED_RIGHTS
            && self.token.mac != 0
    }
}

// ---- stdio ring V3 ---------------------------------------------------------

/// Stdio ring V3 (`docs/plans/observation-timeline-phase1-stdio-v1-20261024.md`
/// §3.3): the SPSC skeleton of stdout ring V2 (byte-wise wrap modulo
/// `capacity`, a reserved gap that keeps `prod == cons` empty, Release `prod`
/// and Acquire reads) with a 64-byte header and a 40-byte record header that
/// names the writer (`pid`, `tgid`, `fd`, `stream`), the sink-local order
/// (`sink_seq`) and, when present, the accept time.
///
/// Phase 1 stage 0 defines only these constants and pure functions; there is
/// no producer or consumer yet. The V2 contract above stays the wire of the
/// current producers and consumers until stage 2 replaces it.
pub const STDIO_RING_MAGIC_V3: u32 = u32::from_le_bytes(*b"KSO3");
pub const STDIO_RING_VERSION_V3: u16 = 3;
pub const STDIO_RING_HEADER_BYTES_V3: usize = 64;
/// Alignment of the header, and the granularity of `capacity`.
pub const STDIO_RING_HEADER_ALIGN_V3: usize = 8;
pub const STDIO_RECORD_HEADER_BYTES_V3: usize = 40;
/// A complete record-header-sized gap makes `prod == cons` unambiguously empty.
pub const STDIO_RING_RESERVED_GAP_BYTES_V3: usize = STDIO_RECORD_HEADER_BYTES_V3;
pub const STDIO_RECORD_MAX_PAYLOAD_BYTES_V3: usize = 2048;
pub const STDIO_RING_MIN_CAPACITY_BYTES_V3: usize =
    STDIO_RING_RESERVED_GAP_BYTES_V3 + STDIO_RECORD_HEADER_BYTES_V3 + 1;
pub const STDIO_RECORD_VERSION_V3: u8 = 3;
pub const STDIO_RECORD_FLAG_TIME_PRESENT: u16 = 1 << 0;
pub const STDIO_RECORD_FLAG_WRITE_START: u16 = 1 << 1;
pub const STDIO_RECORD_FLAGS_KNOWN_MASK_V3: u16 =
    STDIO_RECORD_FLAG_TIME_PRESENT | STDIO_RECORD_FLAG_WRITE_START;
pub const STDIO_STREAM_STDOUT: u8 = 1;
pub const STDIO_STREAM_STDERR: u8 = 2;
/// Header plus buffer of the default stdio sink (64 pages, the
/// `MAX_LOG_SINK_PAGES` bound); its capacity is 262,080 bytes.
pub const STDIO_DEFAULT_SINK_TOTAL_BYTES: usize = 262_144;

pub const STDIO_RING_MAGIC_OFFSET_V3: usize = 0;
pub const STDIO_RING_VERSION_OFFSET_V3: usize = 4;
pub const STDIO_RING_FLAGS_OFFSET_V3: usize = 6;
pub const STDIO_RING_CAPACITY_OFFSET_V3: usize = 8;
pub const STDIO_RING_PROD_OFFSET_V3: usize = 12;
pub const STDIO_RING_CONS_OFFSET_V3: usize = 16;
pub const STDIO_RING_FULL_REFUSALS_OFFSET_V3: usize = 20;
pub const STDIO_RING_WRITER_WAITING_OFFSET_V3: usize = 24;
pub const STDIO_RING_COUNTER_KIND_OFFSET_V3: usize = 28;
pub const STDIO_RING_RESERVED0_OFFSET_V3: usize = 30;
pub const STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3: usize = 32;
pub const STDIO_RING_RESERVED1_OFFSET_V3: usize = 40;

pub const STDIO_RECORD_PAYLOAD_LEN_OFFSET_V3: usize = 0;
pub const STDIO_RECORD_VERSION_OFFSET_V3: usize = 4;
pub const STDIO_RECORD_STREAM_OFFSET_V3: usize = 5;
pub const STDIO_RECORD_FLAGS_OFFSET_V3: usize = 6;
pub const STDIO_RECORD_PID_OFFSET_V3: usize = 8;
pub const STDIO_RECORD_TGID_OFFSET_V3: usize = 12;
pub const STDIO_RECORD_FD_OFFSET_V3: usize = 16;
pub const STDIO_RECORD_RESERVED_OFFSET_V3: usize = 20;
pub const STDIO_RECORD_SINK_SEQ_OFFSET_V3: usize = 24;
pub const STDIO_RECORD_T_ACCEPT_OFFSET_V3: usize = 32;

/// Shared-memory header of a stdio ring V3. The owner writes `magic`,
/// `version`, `flags` and `capacity`; the Kernel writes `prod`,
/// `full_refusals`, `writer_waiting = 1` and, at registration,
/// `counter_kind` and `counter_frequency_hz`; the consumer writes `cons`
/// and `writer_waiting = 0`.
#[repr(C)]
pub struct StdioRingHeaderV3 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub capacity: u32,
    pub prod: AtomicU32,
    /// Stored with SeqCst by the consumer.
    pub cons: AtomicU32,
    /// Wrapping count of pushes refused as Full: unaccepted bytes, not loss.
    pub full_refusals: AtomicU32,
    pub writer_waiting: AtomicU32,
    /// `abi::stop_record::CounterKind` code; 0 means no accept time.
    pub counter_kind: u16,
    pub reserved0: u16,
    /// 0 means no accept time.
    pub counter_frequency_hz: u64,
    pub reserved1: [u64; 3],
}

const _: [(); STDIO_RING_HEADER_BYTES_V3] = [(); core::mem::size_of::<StdioRingHeaderV3>()];
const _: [(); STDIO_RING_HEADER_ALIGN_V3] = [(); core::mem::align_of::<StdioRingHeaderV3>()];

pub const fn stdio_ring_capacity_is_valid_v3(capacity: usize) -> bool {
    capacity >= STDIO_RING_MIN_CAPACITY_BYTES_V3
        && capacity.is_multiple_of(STDIO_RING_HEADER_ALIGN_V3)
        && capacity <= u32::MAX as usize
}

/// Maximum payload accepted by both producer and consumer for this capacity:
/// `min(2048, capacity - gap - record header)`, so an empty ring always
/// admits one record of the maximum payload.
pub const fn stdio_ring_max_payload_bytes_v3(capacity: usize) -> Option<usize> {
    if !stdio_ring_capacity_is_valid_v3(capacity) {
        return None;
    }
    let bounded = capacity - STDIO_RING_RESERVED_GAP_BYTES_V3 - STDIO_RECORD_HEADER_BYTES_V3;
    Some(if bounded < STDIO_RECORD_MAX_PAYLOAD_BYTES_V3 {
        bounded
    } else {
        STDIO_RECORD_MAX_PAYLOAD_BYTES_V3
    })
}

/// Returns the complete wire length only for a payload accepted by both ends.
pub const fn stdio_ring_record_wire_len_v3(capacity: usize, payload_len: usize) -> Option<usize> {
    let Some(max_payload) = stdio_ring_max_payload_bytes_v3(capacity) else {
        return None;
    };
    if payload_len == 0 || payload_len > max_payload {
        return None;
    }
    STDIO_RECORD_HEADER_BYTES_V3.checked_add(payload_len)
}

/// Bytes currently committed by the producer. With the reserved gap intact,
/// equal cursors mean empty and can never mean full. `None` is an invalid
/// cursor, never a full ring.
pub const fn stdio_ring_used_bytes_v3(capacity: usize, prod: usize, cons: usize) -> Option<usize> {
    if !stdio_ring_capacity_is_valid_v3(capacity) || prod >= capacity || cons >= capacity {
        return None;
    }
    let used = if prod >= cons {
        prod - cons
    } else {
        capacity - (cons - prod)
    };
    if used > capacity - STDIO_RING_RESERVED_GAP_BYTES_V3 {
        None
    } else {
        Some(used)
    }
}

pub const fn stdio_ring_producer_available_bytes_v3(
    capacity: usize,
    prod: usize,
    cons: usize,
) -> Option<usize> {
    let Some(used) = stdio_ring_used_bytes_v3(capacity, prod, cons) else {
        return None;
    };
    Some(capacity - STDIO_RING_RESERVED_GAP_BYTES_V3 - used)
}

/// The record at `cons` with this payload length lies wholly in `[cons, prod)`.
pub const fn stdio_ring_record_is_readable_v3(
    capacity: usize,
    prod: usize,
    cons: usize,
    payload_len: usize,
) -> bool {
    let Some(wire_len) = stdio_ring_record_wire_len_v3(capacity, payload_len) else {
        return false;
    };
    match stdio_ring_used_bytes_v3(capacity, prod, cons) {
        Some(used) => wire_len <= used,
        None => false,
    }
}

/// Copies `out.len()` bytes starting at ring offset `start` of `buffer` (the
/// `capacity` bytes after the header), wrapping at its end. Returns `false`
/// without copying when `start` is outside the buffer or `out` is longer
/// than the buffer.
pub fn stdio_ring_copy_wrapped_v3(buffer: &[u8], start: usize, out: &mut [u8]) -> bool {
    let capacity = buffer.len();
    if start >= capacity || out.len() > capacity {
        return false;
    }
    let first = core::cmp::min(out.len(), capacity - start);
    let (head, tail) = out.split_at_mut(first);
    head.copy_from_slice(&buffer[start..start + first]);
    tail.copy_from_slice(&buffer[..tail.len()]);
    true
}

/// Plain values of a stdio ring V3 header. `magic`, `version`, `flags = 0`
/// and the reserved words are implied: encode writes them and decode
/// requires them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StdioRingHeaderFieldsV3 {
    pub capacity: u32,
    pub prod: u32,
    pub cons: u32,
    pub full_refusals: u32,
    pub writer_waiting: u32,
    pub counter_kind: u16,
    pub counter_frequency_hz: u64,
}

impl StdioRingHeaderFieldsV3 {
    /// The ring names a counter, so a record may carry `TIME_PRESENT`.
    pub const fn time_present(&self) -> bool {
        self.counter_kind != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdioRingHeaderErrorV3 {
    Truncated,
    Magic,
    Version,
    Flags,
    Reserved,
    Capacity,
    /// Not 0 and not an `abi::stop_record::CounterKind` code.
    CounterKind,
    /// `counter_kind` and `counter_frequency_hz` disagree on whether the ring
    /// carries an accept time.
    CounterFrequency,
    /// Neither 0 (no writer waits) nor 1 (a writer waits).
    WriterWaiting,
    /// `prod` or `cons` is outside the capacity, or the used bytes overrun the
    /// reserved gap.
    Cursor,
}

pub fn encode_stdio_ring_header_v3(
    fields: &StdioRingHeaderFieldsV3,
) -> [u8; STDIO_RING_HEADER_BYTES_V3] {
    let mut bytes = [0u8; STDIO_RING_HEADER_BYTES_V3];
    for (offset, value) in [
        (STDIO_RING_MAGIC_OFFSET_V3, STDIO_RING_MAGIC_V3),
        (STDIO_RING_CAPACITY_OFFSET_V3, fields.capacity),
        (STDIO_RING_PROD_OFFSET_V3, fields.prod),
        (STDIO_RING_CONS_OFFSET_V3, fields.cons),
        (STDIO_RING_FULL_REFUSALS_OFFSET_V3, fields.full_refusals),
        (STDIO_RING_WRITER_WAITING_OFFSET_V3, fields.writer_waiting),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [
        (STDIO_RING_VERSION_OFFSET_V3, STDIO_RING_VERSION_V3),
        (STDIO_RING_FLAGS_OFFSET_V3, 0),
        (STDIO_RING_COUNTER_KIND_OFFSET_V3, fields.counter_kind),
    ] {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    bytes[STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3..STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3 + 8]
        .copy_from_slice(&fields.counter_frequency_hz.to_le_bytes());
    bytes
}

/// Decodes the first `STDIO_RING_HEADER_BYTES_V3` bytes and checks every
/// field the header alone can check, including the cursors.
pub fn decode_stdio_ring_header_v3(
    bytes: &[u8],
) -> Result<StdioRingHeaderFieldsV3, StdioRingHeaderErrorV3> {
    if bytes.len() < STDIO_RING_HEADER_BYTES_V3 {
        return Err(StdioRingHeaderErrorV3::Truncated);
    }
    let u16_at = |offset: usize| u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
    let u32_at = |offset: usize| {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let mut frequency = [0u8; 8];
    frequency.copy_from_slice(
        &bytes[STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3..STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3 + 8],
    );
    if u32_at(STDIO_RING_MAGIC_OFFSET_V3) != STDIO_RING_MAGIC_V3 {
        return Err(StdioRingHeaderErrorV3::Magic);
    }
    if u16_at(STDIO_RING_VERSION_OFFSET_V3) != STDIO_RING_VERSION_V3 {
        return Err(StdioRingHeaderErrorV3::Version);
    }
    if u16_at(STDIO_RING_FLAGS_OFFSET_V3) != 0 {
        return Err(StdioRingHeaderErrorV3::Flags);
    }
    if u16_at(STDIO_RING_RESERVED0_OFFSET_V3) != 0
        || bytes[STDIO_RING_RESERVED1_OFFSET_V3..STDIO_RING_HEADER_BYTES_V3]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(StdioRingHeaderErrorV3::Reserved);
    }
    let fields = StdioRingHeaderFieldsV3 {
        capacity: u32_at(STDIO_RING_CAPACITY_OFFSET_V3),
        prod: u32_at(STDIO_RING_PROD_OFFSET_V3),
        cons: u32_at(STDIO_RING_CONS_OFFSET_V3),
        full_refusals: u32_at(STDIO_RING_FULL_REFUSALS_OFFSET_V3),
        writer_waiting: u32_at(STDIO_RING_WRITER_WAITING_OFFSET_V3),
        counter_kind: u16_at(STDIO_RING_COUNTER_KIND_OFFSET_V3),
        counter_frequency_hz: u64::from_le_bytes(frequency),
    };
    let capacity = fields.capacity as usize;
    if !stdio_ring_capacity_is_valid_v3(capacity) {
        return Err(StdioRingHeaderErrorV3::Capacity);
    }
    if fields.counter_kind != 0
        && crate::stop_record::CounterKind::from_code(fields.counter_kind as u64).is_none()
    {
        return Err(StdioRingHeaderErrorV3::CounterKind);
    }
    if fields.time_present() != (fields.counter_frequency_hz != 0) {
        return Err(StdioRingHeaderErrorV3::CounterFrequency);
    }
    if fields.writer_waiting > 1 {
        return Err(StdioRingHeaderErrorV3::WriterWaiting);
    }
    if stdio_ring_used_bytes_v3(capacity, fields.prod as usize, fields.cons as usize).is_none() {
        return Err(StdioRingHeaderErrorV3::Cursor);
    }
    Ok(fields)
}

/// One record header of a stdio ring V3. `record_version` and the reserved
/// word are implied: encode writes them and decode requires them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StdioRecordHeaderV3 {
    /// 1 or more, and at most the per-capacity bound of the ring.
    pub payload_len: u32,
    /// `STDIO_STREAM_STDOUT` or `STDIO_STREAM_STDERR`.
    pub stream: u8,
    pub flags: u16,
    /// Writing thread (generation-bearing Kagiroi pid).
    pub pid: u32,
    /// Thread group; the pid when the thread has no group.
    pub tgid: u32,
    /// fd number passed to the syscall (diagnostic; `stream` tells stdout
    /// from stderr).
    pub fd: u32,
    /// 1-based per sink generation.
    pub sink_seq: u64,
    /// Counter ticks at accept; 0 unless `TIME_PRESENT`.
    pub t_accept: u64,
}

impl StdioRecordHeaderV3 {
    pub const fn time_present(&self) -> bool {
        self.flags & STDIO_RECORD_FLAG_TIME_PRESENT != 0
    }

    /// First record of one write or writev syscall.
    pub const fn write_start(&self) -> bool {
        self.flags & STDIO_RECORD_FLAG_WRITE_START != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdioRecordHeaderErrorV3 {
    /// 0, or above `STDIO_RECORD_MAX_PAYLOAD_BYTES_V3`. The per-capacity
    /// bound is checked by `stdio_ring_record_is_readable_v3`.
    PayloadLen,
    RecordVersion,
    Stream,
    /// A bit outside `STDIO_RECORD_FLAGS_KNOWN_MASK_V3`.
    Flags,
    Reserved,
    /// `sink_seq` starts at 1.
    SinkSeq,
    /// `t_accept` is not 0 although `TIME_PRESENT` is clear.
    TimeWithoutFlag,
}

pub fn encode_stdio_record_header_v3(
    header: &StdioRecordHeaderV3,
) -> [u8; STDIO_RECORD_HEADER_BYTES_V3] {
    let mut bytes = [0u8; STDIO_RECORD_HEADER_BYTES_V3];
    for (offset, value) in [
        (STDIO_RECORD_PAYLOAD_LEN_OFFSET_V3, header.payload_len),
        (STDIO_RECORD_PID_OFFSET_V3, header.pid),
        (STDIO_RECORD_TGID_OFFSET_V3, header.tgid),
        (STDIO_RECORD_FD_OFFSET_V3, header.fd),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[STDIO_RECORD_VERSION_OFFSET_V3] = STDIO_RECORD_VERSION_V3;
    bytes[STDIO_RECORD_STREAM_OFFSET_V3] = header.stream;
    bytes[STDIO_RECORD_FLAGS_OFFSET_V3..STDIO_RECORD_FLAGS_OFFSET_V3 + 2]
        .copy_from_slice(&header.flags.to_le_bytes());
    for (offset, value) in [
        (STDIO_RECORD_SINK_SEQ_OFFSET_V3, header.sink_seq),
        (STDIO_RECORD_T_ACCEPT_OFFSET_V3, header.t_accept),
    ] {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

pub fn decode_stdio_record_header_v3(
    bytes: &[u8; STDIO_RECORD_HEADER_BYTES_V3],
) -> Result<StdioRecordHeaderV3, StdioRecordHeaderErrorV3> {
    let u32_at = |offset: usize| {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    };
    let u64_at = |offset: usize| {
        let mut word = [0u8; 8];
        word.copy_from_slice(&bytes[offset..offset + 8]);
        u64::from_le_bytes(word)
    };
    let header = StdioRecordHeaderV3 {
        payload_len: u32_at(STDIO_RECORD_PAYLOAD_LEN_OFFSET_V3),
        stream: bytes[STDIO_RECORD_STREAM_OFFSET_V3],
        flags: u16::from_le_bytes([
            bytes[STDIO_RECORD_FLAGS_OFFSET_V3],
            bytes[STDIO_RECORD_FLAGS_OFFSET_V3 + 1],
        ]),
        pid: u32_at(STDIO_RECORD_PID_OFFSET_V3),
        tgid: u32_at(STDIO_RECORD_TGID_OFFSET_V3),
        fd: u32_at(STDIO_RECORD_FD_OFFSET_V3),
        sink_seq: u64_at(STDIO_RECORD_SINK_SEQ_OFFSET_V3),
        t_accept: u64_at(STDIO_RECORD_T_ACCEPT_OFFSET_V3),
    };
    if header.payload_len == 0 || header.payload_len as usize > STDIO_RECORD_MAX_PAYLOAD_BYTES_V3 {
        return Err(StdioRecordHeaderErrorV3::PayloadLen);
    }
    if bytes[STDIO_RECORD_VERSION_OFFSET_V3] != STDIO_RECORD_VERSION_V3 {
        return Err(StdioRecordHeaderErrorV3::RecordVersion);
    }
    if header.stream != STDIO_STREAM_STDOUT && header.stream != STDIO_STREAM_STDERR {
        return Err(StdioRecordHeaderErrorV3::Stream);
    }
    if header.flags & !STDIO_RECORD_FLAGS_KNOWN_MASK_V3 != 0 {
        return Err(StdioRecordHeaderErrorV3::Flags);
    }
    if u32_at(STDIO_RECORD_RESERVED_OFFSET_V3) != 0 {
        return Err(StdioRecordHeaderErrorV3::Reserved);
    }
    if header.sink_seq == 0 {
        return Err(StdioRecordHeaderErrorV3::SinkSeq);
    }
    if !header.time_present() && header.t_accept != 0 {
        return Err(StdioRecordHeaderErrorV3::TimeWithoutFlag);
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdout_ring_v1_layout_is_stable_and_atomic_fields_are_aligned() {
        assert_eq!(
            core::mem::size_of::<StdoutRingHeaderV2>(),
            STDOUT_RING_HEADER_BYTES_V2
        );
        assert_eq!(
            core::mem::align_of::<StdoutRingHeaderV2>(),
            STDOUT_RING_HEADER_ALIGN_V2
        );
        let value = StdoutRingHeaderV2 {
            magic: 0,
            ver: 0,
            flags: 0,
            size: 0,
            prod: AtomicU32::new(0),
            cons: AtomicU32::new(0),
            dropped: AtomicU32::new(0),
        };
        let base = (&value as *const StdoutRingHeaderV2) as usize;
        assert_eq!(
            (&value.magic as *const u32) as usize - base,
            STDOUT_RING_MAGIC_OFFSET_V2
        );
        assert_eq!(
            (&value.ver as *const u16) as usize - base,
            STDOUT_RING_VERSION_OFFSET_V2
        );
        assert_eq!(
            (&value.flags as *const u16) as usize - base,
            STDOUT_RING_FLAGS_OFFSET_V2
        );
        assert_eq!(
            (&value.size as *const u32) as usize - base,
            STDOUT_RING_CAPACITY_OFFSET_V2
        );
        assert_eq!(
            (&value.prod as *const AtomicU32) as usize - base,
            STDOUT_RING_PROD_OFFSET_V2
        );
        assert_eq!(
            (&value.cons as *const AtomicU32) as usize - base,
            STDOUT_RING_CONS_OFFSET_V2
        );
        assert_eq!(
            (&value.dropped as *const AtomicU32) as usize - base,
            STDOUT_RING_DROPPED_OFFSET_V2
        );
    }

    #[test]
    fn stdout_ring_v1_producer_and_consumer_share_one_record_bound() {
        let capacity = 4096;
        let max = stdout_ring_max_payload_bytes_v2(capacity).unwrap();
        let wire = stdout_ring_record_wire_len_v2(capacity, max).unwrap();
        assert!(stdout_ring_producer_admits_wire_len_v2(
            capacity, 0, 0, wire
        ));
        assert!(!stdout_ring_record_is_readable_v2(capacity, 0, 0, max));
        assert!(stdout_ring_record_is_readable_v2(capacity, wire, 0, max));
        assert_eq!(stdout_ring_record_wire_len_v2(capacity, max + 1), None);
        assert_eq!(stdout_ring_record_wire_len_v2(capacity, 0), None);
    }

    #[test]
    fn strict_capability_structurally_binds_sink_generation_and_resource() {
        let mut capability = LogSinkCapabilityV1::strict_request();
        capability.sink_id = 7;
        capability.owner_pid = 2;
        capability.generation = 9;
        capability.token = CapToken {
            res_id: log_sink_resource_id(7, 9),
            rights: LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
            mac: 1,
        };
        assert!(capability.is_structurally_valid_strict());
        capability.generation = 10;
        assert!(!capability.is_structurally_valid_strict());
    }

    fn stdio_header_v3() -> StdioRingHeaderFieldsV3 {
        StdioRingHeaderFieldsV3 {
            capacity: 256,
            prod: 0,
            cons: 0,
            full_refusals: 0,
            writer_waiting: 0,
            counter_kind: crate::stop_record::CounterKind::VirtualCount as u16,
            counter_frequency_hz: 62_500_000,
        }
    }

    fn stdio_record_v3() -> StdioRecordHeaderV3 {
        StdioRecordHeaderV3 {
            payload_len: 5,
            stream: STDIO_STREAM_STDERR,
            flags: STDIO_RECORD_FLAG_TIME_PRESENT | STDIO_RECORD_FLAG_WRITE_START,
            pid: 0x1_0042,
            tgid: 0x1_0040,
            fd: 5,
            sink_seq: 7,
            t_accept: 123_456,
        }
    }

    #[test]
    fn stdio_ring_v3_layout_is_stable_and_atomic_fields_are_aligned() {
        assert_eq!(STDIO_RING_MAGIC_V3.to_le_bytes(), *b"KSO3");
        assert_eq!(STDIO_RING_MIN_CAPACITY_BYTES_V3, 81);
        assert_eq!(STDIO_RING_RESERVED_GAP_BYTES_V3, 40);
        assert_eq!(
            core::mem::size_of::<StdioRingHeaderV3>(),
            STDIO_RING_HEADER_BYTES_V3
        );
        assert_eq!(
            core::mem::align_of::<StdioRingHeaderV3>(),
            STDIO_RING_HEADER_ALIGN_V3
        );
        let value = StdioRingHeaderV3 {
            magic: 0,
            version: 0,
            flags: 0,
            capacity: 0,
            prod: AtomicU32::new(0),
            cons: AtomicU32::new(0),
            full_refusals: AtomicU32::new(0),
            writer_waiting: AtomicU32::new(0),
            counter_kind: 0,
            reserved0: 0,
            counter_frequency_hz: 0,
            reserved1: [0; 3],
        };
        let base = (&value as *const StdioRingHeaderV3) as usize;
        for (field, offset) in [
            (
                (&value.magic as *const u32) as usize,
                STDIO_RING_MAGIC_OFFSET_V3,
            ),
            (
                (&value.version as *const u16) as usize,
                STDIO_RING_VERSION_OFFSET_V3,
            ),
            (
                (&value.flags as *const u16) as usize,
                STDIO_RING_FLAGS_OFFSET_V3,
            ),
            (
                (&value.capacity as *const u32) as usize,
                STDIO_RING_CAPACITY_OFFSET_V3,
            ),
            (
                (&value.prod as *const AtomicU32) as usize,
                STDIO_RING_PROD_OFFSET_V3,
            ),
            (
                (&value.cons as *const AtomicU32) as usize,
                STDIO_RING_CONS_OFFSET_V3,
            ),
            (
                (&value.full_refusals as *const AtomicU32) as usize,
                STDIO_RING_FULL_REFUSALS_OFFSET_V3,
            ),
            (
                (&value.writer_waiting as *const AtomicU32) as usize,
                STDIO_RING_WRITER_WAITING_OFFSET_V3,
            ),
            (
                (&value.counter_kind as *const u16) as usize,
                STDIO_RING_COUNTER_KIND_OFFSET_V3,
            ),
            (
                (&value.reserved0 as *const u16) as usize,
                STDIO_RING_RESERVED0_OFFSET_V3,
            ),
            (
                (&value.counter_frequency_hz as *const u64) as usize,
                STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3,
            ),
            (
                (&value.reserved1 as *const [u64; 3]) as usize,
                STDIO_RING_RESERVED1_OFFSET_V3,
            ),
        ] {
            assert_eq!(field - base, offset);
        }
        for (offset, align) in [
            (STDIO_RING_PROD_OFFSET_V3, 4),
            (STDIO_RING_CONS_OFFSET_V3, 4),
            (STDIO_RING_FULL_REFUSALS_OFFSET_V3, 4),
            (STDIO_RING_WRITER_WAITING_OFFSET_V3, 4),
            (STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3, 8),
        ] {
            assert!(
                offset.is_multiple_of(align),
                "atomic and u64 fields are naturally aligned"
            );
        }
    }

    #[test]
    fn stdio_ring_v3_header_round_trips_and_rejects_each_invalid_field() {
        let fields = StdioRingHeaderFieldsV3 {
            prod: 200,
            cons: 100,
            full_refusals: 3,
            writer_waiting: 1,
            ..stdio_header_v3()
        };
        let bytes = encode_stdio_ring_header_v3(&fields);
        assert_eq!(&bytes[..4], b"KSO3");
        assert_eq!(decode_stdio_ring_header_v3(&bytes), Ok(fields));
        assert!(fields.time_present());
        assert_eq!(
            decode_stdio_ring_header_v3(&bytes[..STDIO_RING_HEADER_BYTES_V3 - 1]),
            Err(StdioRingHeaderErrorV3::Truncated)
        );

        let patched = |offset: usize, patch: &[u8]| {
            let mut copy = bytes;
            copy[offset..offset + patch.len()].copy_from_slice(patch);
            decode_stdio_ring_header_v3(&copy)
        };
        assert_eq!(
            patched(STDIO_RING_MAGIC_OFFSET_V3, b"XORO"),
            Err(StdioRingHeaderErrorV3::Magic)
        );
        assert_eq!(
            patched(STDIO_RING_VERSION_OFFSET_V3, &2u16.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::Version)
        );
        assert_eq!(
            patched(STDIO_RING_FLAGS_OFFSET_V3, &1u16.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::Flags)
        );
        assert_eq!(
            patched(STDIO_RING_RESERVED0_OFFSET_V3, &1u16.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::Reserved)
        );
        assert_eq!(
            patched(STDIO_RING_HEADER_BYTES_V3 - 1, &[1]),
            Err(StdioRingHeaderErrorV3::Reserved)
        );
        for capacity in [80u32, 81, 84, 257] {
            assert_eq!(
                patched(STDIO_RING_CAPACITY_OFFSET_V3, &capacity.to_le_bytes()),
                Err(StdioRingHeaderErrorV3::Capacity),
                "capacity {capacity} is below 81 or not 8-byte aligned"
            );
        }
        assert_eq!(
            patched(STDIO_RING_COUNTER_KIND_OFFSET_V3, &9u16.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::CounterKind)
        );
        assert_eq!(
            patched(STDIO_RING_COUNTER_KIND_OFFSET_V3, &0u16.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::CounterFrequency),
            "a frequency without a counter kind"
        );
        assert_eq!(
            patched(STDIO_RING_COUNTER_FREQUENCY_OFFSET_V3, &0u64.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::CounterFrequency),
            "a counter kind without a frequency"
        );
        assert_eq!(
            patched(STDIO_RING_WRITER_WAITING_OFFSET_V3, &2u32.to_le_bytes()),
            Err(StdioRingHeaderErrorV3::WriterWaiting)
        );
        for (offset, cursor) in [
            (STDIO_RING_PROD_OFFSET_V3, 256u32),
            (STDIO_RING_CONS_OFFSET_V3, 256u32),
            (STDIO_RING_PROD_OFFSET_V3, u32::MAX),
        ] {
            assert_eq!(
                patched(offset, &cursor.to_le_bytes()),
                Err(StdioRingHeaderErrorV3::Cursor),
                "a cursor at or above capacity is invalid"
            );
        }
        // prod == cons - gap + 1 overruns the reserved gap: invalid, not full.
        assert_eq!(
            patched(STDIO_RING_PROD_OFFSET_V3, &(100u32 - 39).to_le_bytes()),
            Err(StdioRingHeaderErrorV3::Cursor)
        );

        let timeless = StdioRingHeaderFieldsV3 {
            counter_kind: 0,
            counter_frequency_hz: 0,
            ..stdio_header_v3()
        };
        assert_eq!(
            decode_stdio_ring_header_v3(&encode_stdio_ring_header_v3(&timeless)),
            Ok(timeless)
        );
        assert!(!timeless.time_present());
    }

    #[test]
    fn stdio_ring_v3_record_header_refuses_each_invalid_field() {
        type E = StdioRecordHeaderErrorV3;
        let header = stdio_record_v3();
        let bytes = encode_stdio_record_header_v3(&header);
        assert_eq!(decode_stdio_record_header_v3(&bytes), Ok(header));
        let too_long = STDIO_RECORD_MAX_PAYLOAD_BYTES_V3 as u32 + 1;
        let cases: [(usize, &[u8], E); 8] = [
            (STDIO_RECORD_PAYLOAD_LEN_OFFSET_V3, &[0; 4], E::PayloadLen),
            (
                STDIO_RECORD_PAYLOAD_LEN_OFFSET_V3,
                &too_long.to_le_bytes(),
                E::PayloadLen,
            ),
            (STDIO_RECORD_VERSION_OFFSET_V3, &[2], E::RecordVersion),
            (STDIO_RECORD_STREAM_OFFSET_V3, &[3], E::Stream),
            (STDIO_RECORD_FLAGS_OFFSET_V3, &[0xff, 0xff], E::Flags),
            (STDIO_RECORD_RESERVED_OFFSET_V3, &[1], E::Reserved),
            (STDIO_RECORD_SINK_SEQ_OFFSET_V3, &[0; 8], E::SinkSeq),
            (STDIO_RECORD_FLAGS_OFFSET_V3, &[0, 0], E::TimeWithoutFlag),
        ];
        for (offset, patch, error) in cases {
            let mut altered = bytes;
            altered[offset..offset + patch.len()].copy_from_slice(patch);
            assert_eq!(decode_stdio_record_header_v3(&altered), Err(error));
        }
    }

    #[test]
    fn stdio_ring_v3_capacity_and_payload_bounds_are_shared_by_both_ends() {
        assert!(!stdio_ring_capacity_is_valid_v3(80));
        assert!(
            !stdio_ring_capacity_is_valid_v3(81),
            "81 is not 8-byte aligned"
        );
        assert!(stdio_ring_capacity_is_valid_v3(88));
        assert!(!stdio_ring_capacity_is_valid_v3(u32::MAX as usize));
        assert!(!stdio_ring_capacity_is_valid_v3(u32::MAX as usize + 1));
        assert_eq!(stdio_ring_max_payload_bytes_v3(88), Some(8));
        assert_eq!(stdio_ring_record_wire_len_v3(88, 8), Some(48));
        assert_eq!(stdio_ring_record_wire_len_v3(88, 9), None);
        assert_eq!(stdio_ring_record_wire_len_v3(88, 0), None);
        assert_eq!(stdio_ring_max_payload_bytes_v3(81), None);

        let capacity = STDIO_DEFAULT_SINK_TOTAL_BYTES - STDIO_RING_HEADER_BYTES_V3;
        assert_eq!(capacity, 262_080);
        assert!(stdio_ring_capacity_is_valid_v3(capacity));
        let max = stdio_ring_max_payload_bytes_v3(capacity).unwrap();
        assert_eq!(max, STDIO_RECORD_MAX_PAYLOAD_BYTES_V3);
        let wire = stdio_ring_record_wire_len_v3(capacity, max).unwrap();
        assert_eq!(wire, STDIO_RECORD_HEADER_BYTES_V3 + max);
        assert!(wire <= stdio_ring_producer_available_bytes_v3(capacity, 0, 0).unwrap());
        assert!(!stdio_ring_record_is_readable_v3(capacity, 0, 0, max));
        assert!(stdio_ring_record_is_readable_v3(capacity, wire, 0, max));
        assert!(!stdio_ring_record_is_readable_v3(
            capacity,
            wire,
            0,
            max + 1
        ));
        assert!(!stdio_ring_record_is_readable_v3(capacity, wire, 0, 0));
        assert!(!stdio_ring_record_is_readable_v3(
            capacity, wire, capacity, 1
        ));
        // The smallest ring admits exactly one maximum record when empty.
        assert_eq!(
            stdio_ring_producer_available_bytes_v3(88, 0, 0),
            stdio_ring_record_wire_len_v3(88, 8)
        );
    }

    #[test]
    fn stdio_ring_v3_record_across_the_wrap_boundary_is_bounded_by_prod() {
        let capacity = 128usize;
        let mut buffer = [0u8; 128];
        let header = StdioRecordHeaderV3 {
            payload_len: 30,
            ..stdio_record_v3()
        };
        let wire = stdio_ring_record_wire_len_v3(capacity, 30).unwrap();
        // The record header starts 16 bytes before the end, so both its
        // sink_seq word and the payload wrap to the start of the buffer.
        let cons = capacity - 16;
        let encoded = encode_stdio_record_header_v3(&header);
        for (index, byte) in encoded.iter().chain(&[0x5a; 30]).enumerate() {
            buffer[(cons + index) % capacity] = *byte;
        }
        let prod = (cons + wire) % capacity;
        assert!(prod < cons, "the record wraps");
        assert_eq!(stdio_ring_used_bytes_v3(capacity, prod, cons), Some(wire));
        assert!(stdio_ring_record_is_readable_v3(capacity, prod, cons, 30));
        assert!(
            !stdio_ring_record_is_readable_v3(capacity, prod - 1, cons, 30),
            "a wrapped record that extends past prod is not readable"
        );
        let mut copied = [0u8; STDIO_RECORD_HEADER_BYTES_V3];
        assert!(stdio_ring_copy_wrapped_v3(&buffer, cons, &mut copied));
        assert_eq!(decode_stdio_record_header_v3(&copied), Ok(header));
        let mut payload = [0u8; 30];
        assert!(stdio_ring_copy_wrapped_v3(
            &buffer,
            (cons + STDIO_RECORD_HEADER_BYTES_V3) % capacity,
            &mut payload
        ));
        assert_eq!(payload, [0x5a; 30]);
        assert!(!stdio_ring_copy_wrapped_v3(&buffer, capacity, &mut copied));
        assert!(!stdio_ring_copy_wrapped_v3(&buffer[..16], 0, &mut copied));
        assert!(!stdio_ring_copy_wrapped_v3(&[], 0, &mut []));
    }
}
