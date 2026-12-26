//! Unidirectional, byte-oriented SPSC socket data ring. RX and TX use separate
//! views. Map the producer cursor and bytes writable only to the producer, and
//! the consumer cursor writable only to the consumer. The control plane owns
//! the actual mapping capabilities, their lifetime and the two event handles.
use core::cell::Cell;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

pub const VERSION: u32 = 4;
pub const PAGE_BYTES: usize = 4096;
pub const MAX_BYTES: usize = 1 << 20;
const CLOSED: u32 = 1;
const ARMED: u32 = 2;
const ERROR_REPORTED: u32 = 4;
// Set by a producer only after the optional trailing fields have been initialized.
const HAS_OPTION: u32 = 8;
// Optional tail of a V4 page. Older consumers leave this capability bit clear.
const SUPPORTS_SPACE_CURSOR: u32 = 16;
const SPACE_CURSOR_ARMED: u32 = 32;
pub const OPTION_BYTES: usize = 104;

#[repr(C)]
struct PublishedOption {
    key: AtomicU64,
    len: AtomicU32,
    words: [AtomicU64; OPTION_BYTES / 8],
}
impl PublishedOption {
    const fn new() -> Self {
        Self {
            key: AtomicU64::new(0),
            len: AtomicU32::new(0),
            words: [const { AtomicU64::new(0) }; OPTION_BYTES / 8],
        }
    }
}

/// Opaque bytes published by the protocol owner. Never a pointer into its memory.
pub struct OptionValue {
    len: usize,
    bytes: [u8; OPTION_BYTES],
}
impl OptionValue {
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}
pub const fn option_key(level: i32, name: i32) -> u64 {
    ((level as u32 as u64) << 32) | name as u32 as u64
}

#[path = "net_datagram.rs"]
pub mod datagram;

/// Linux socket option 13 uses two native signed 32-bit words. This codec
/// keeps its get/set representation in the shared open description. NetworkOS
/// interprets the value when the last producer is withdrawn.
pub const SO_LINGER: i32 = 13;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LingerValue(pub [u8; 8]);
impl LingerValue {
    pub fn enabled(self) -> bool {
        self.0[..4] != [0; 4]
    }
    pub fn seconds(self) -> i32 {
        i32::from_le_bytes(self.0[4..].try_into().unwrap())
    }
    pub fn updated(self, incoming: [u8; 8]) -> Self {
        let mut next = self;
        let enabled = incoming[..4] != [0; 4];
        next.0[..4].copy_from_slice(&i32::from(enabled).to_le_bytes());
        if enabled {
            next.0[4..].copy_from_slice(&incoming[4..]);
        }
        next
    }
}

/// A last-fd close can await its correlated reply. Cleanup during task exit
/// relinquishes the same resources without retaining a waiter.
pub const CLOSE_WAITS: u16 = 1;
/// Monotonic measurements of one open description and ring direction. These
/// values describe successful publications or explicit local refusals; they
/// never authorize cursor movement or stand in for hardware loss statistics.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowCounters {
    pub version: u32,
    pub socket: u32,
    pub epoch: u64,
    pub request: u64,
    pub direction: u64,
    pub published_bytes: u64,
    pub consumed_bytes: u64,
    pub empty_waits: u64,
    pub full_waits: u64,
    pub rejected_receive_bytes: u64,
    pub retransmitted_send_bytes: u64,
}

/// Native streaming control. Only the producer supplies RAM capabilities.
/// A consumer is selected by the kernel's outstanding open operation.
pub const OPEN_DIRECT: u16 = 0x5258;
pub const OPEN_DUPLEX: u16 = 0x5458;
pub const OFFER_DUPLEX: usize = 4;
pub const NOTIFY_WRITABLE: usize = 5;
/// Revoke production on the offered TX ring, retaining its committed prefix.
pub const SEAL_WRITER: usize = 6;
/// Offer an endpoint whose monotonically allocated socket ID is independent of
/// the reusable page bank. Subsequent notifications use the regular bank key.
pub const OFFER_LOCAL_DUPLEX: usize = 7;
pub fn local_offer_key(socket: u32, channel: usize, bank: usize) -> Option<u64> {
    if !crate::net::is_local_tcp_socket(socket)
        || channel >= crate::net::NET_XCHAN_V1_SLOT_COUNT
        || bank >= crate::net::NETOS_VIRTIO_TCP_MAX_SOCKETS
    {
        return None;
    }
    Some((u64::from(socket) << 32) | ((channel as u64) << 16) | (bank as u64 + 1))
}
pub fn decode_local_offer(word: u64) -> Option<(u32, u64)> {
    let socket = (word >> 32) as u32;
    let channel = ((word >> 16) & 0xffff) as usize;
    let bank = ((word & 0xffff) as usize).checked_sub(1)?;
    (local_offer_key(socket, channel, bank)? == word)
        .then_some((socket, ((channel as u64) << 32) | (bank as u64 + 1)))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketStreams {
    Rpc,
    Receive,
    Duplex,
}
impl SocketStreams {
    pub const fn from_open_tag(tag: u16) -> Self {
        match tag {
            OPEN_DIRECT => Self::Receive,
            OPEN_DUPLEX => Self::Duplex,
            _ => Self::Rpc,
        }
    }
}

pub const OFFER: usize = 1;
pub const NOTIFY: usize = 2;
/// Optional fourth argument to NOTIFY. All registered readers are signalled.
/// A positive return names the sole registered, blocked reader at publication.
/// It is an advisory target for an ordinary, independently validated directed yield.
pub const REPORT_BLOCKED_READER: u64 = 1;
pub const RETIRE: usize = 3;
/// Replace a TCP receive payload with the larger service-owned bank.
/// Arguments are the current registration key, epoch, request, capacity, and RAM tokens.
pub const GROW_RX: usize = 9;
#[cfg(target_pointer_width = "64")]
pub const RX_SERVICE_BASE: usize = 0x0000_0003_3900_0000;
#[cfg(target_pointer_width = "64")]
pub const TX_SERVICE_BASE: usize = 0x0000_0003_3a00_0000;
pub const RX_BYTES: usize = 64 * 1024;
pub const READ_SAMPLES: usize = 512;
pub const RX_PAGES: usize = 2 + RX_BYTES / PAGE_BYTES;
pub const LARGE_RX_PAGES: usize = MAX_BYTES / PAGE_BYTES;
pub const LARGE_RX_COVERAGE: usize = MAX_BYTES / 8;
/// A distinct service VA range for TCP payloads and private reorder coverage.
/// Fixed RX, TX and datagram addresses retain their original layout.
#[cfg(target_pointer_width = "64")]
pub const fn large_rx_base(slot: usize) -> Option<usize> {
    if slot >= crate::net::NETOS_VIRTIO_TCP_MAX_SOCKETS {
        return None;
    }
    Some(0x0000_0003_3b00_0000 + slot * (MAX_BYTES + LARGE_RX_COVERAGE))
}

/// Sampled positive, consuming reads. Each KLog2 record carries one consecutive
/// slice of the sample, with totals so a verifier can detect truncation.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ReadBatch {
    pub version: u32,
    pub socket: u32,
    pub epoch: u64,
    pub request: u64,
    pub bytes: u64,
    pub reads: u64,
    pub peeks: u64,
    pub offset: u32,
    pub count: u32,
    pub sizes: [u32; 16],
}
/// Each peer owns a separate page. A new socket or direction requires a new
/// grant. An epoch is a consistency check, not lifetime or access authority.
#[repr(C, align(4096))]
pub struct CursorPage {
    version: AtomicU32,
    capacity: AtomicU32,
    epoch: AtomicU64,
    cursor: AtomicU64,
    flags: AtomicU32,
    terminal_error: AtomicU32,
    positive_reads: AtomicU64,
    positive_peeks: AtomicU64,
    samples: [AtomicU32; READ_SAMPLES],
    option_sequence: AtomicU64,
    options: [PublishedOption; 2],
    close_metadata: AtomicU64,
    wait_transitions: AtomicU64,
    rejected_receive_bytes: AtomicU64,
    retransmitted_send_bytes: AtomicU64,
    space_wake_cursor: AtomicU64,
}

const _: () = assert!(core::mem::size_of::<CursorPage>() == PAGE_BYTES);

impl CursorPage {
    /// Move the unread prefix to a larger payload, leaving all the other shared
    /// state (including cursor positions, waits, options and statistics) intact.
    ///
    /// # Safety
    /// The holder must exclude both endpoints while binding the new data grant.
    /// All four extents must be distinct and pinned. The producer must have
    /// no unpublished bytes in the old payload.
    pub unsafe fn grow_pair(
        producer: &Self,
        consumer: &Self,
        epoch: u64,
        old: &[AtomicU8],
        new: &[AtomicU8],
    ) -> Result<(), Error> {
        if core::ptr::eq(producer, consumer)
            || epoch == 0
            || old.len() != RX_BYTES
            || new.len() != MAX_BYTES
            || [producer, consumer].iter().any(|page| {
                page.version.load(Ordering::Acquire) != VERSION
                    || page.epoch.load(Ordering::Acquire) != epoch
                    || page.capacity.load(Ordering::Acquire) as usize != old.len()
            })
        {
            return Err(Error::Binding);
        }
        if (producer.flags.load(Ordering::Acquire) | consumer.flags.load(Ordering::Acquire))
            & CLOSED
            != 0
        {
            return Err(Error::Closed);
        }
        let head = consumer.cursor.load(Ordering::Acquire);
        let used = producer.cursor.load(Ordering::Acquire).wrapping_sub(head);
        if used > old.len() as u64 {
            return Err(Error::Cursor);
        }
        for offset in 0..used as usize {
            let index = (head as usize).wrapping_add(offset);
            new[index & (new.len() - 1)].store(
                old[index & (old.len() - 1)].load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
        }
        producer.capacity.store(new.len() as u32, Ordering::Release);
        consumer.capacity.store(new.len() as u32, Ordering::Release);
        Ok(())
    }

    /// A reader never waits for the publisher: a preempted writer leaves its
    /// previous buffer current. A racing second publication is retried boundedly.
    pub fn read_option(&self, epoch: u64, key: u64) -> Result<Option<OptionValue>, Error> {
        if self.epoch.load(Ordering::Acquire) != epoch {
            return Err(Error::Binding);
        }
        if self.flags.load(Ordering::Acquire) & HAS_OPTION == 0 {
            return Ok(None);
        }
        for _ in 0..3 {
            let generation = self.option_sequence.load(Ordering::Acquire);
            let bank = &self.options[generation as usize & 1];
            let found = bank.key.load(Ordering::Relaxed) == key;
            let len = bank.len.load(Ordering::Relaxed) as usize;
            let mut value = OptionValue {
                len,
                bytes: [0; OPTION_BYTES],
            };
            if found && len <= OPTION_BYTES {
                for (dest, word) in value
                    .bytes
                    .chunks_exact_mut(8)
                    .zip(&bank.words)
                    .take(len.div_ceil(8))
                {
                    dest.copy_from_slice(&word.load(Ordering::Relaxed).to_ne_bytes());
                }
            }
            core::sync::atomic::fence(Ordering::Acquire);
            if self.option_sequence.load(Ordering::Relaxed) == generation {
                return if len > OPTION_BYTES {
                    Err(Error::Binding)
                } else {
                    Ok(found.then_some(value))
                };
            }
        }
        Err(Error::Cursor)
    }
    pub fn flow_counters(
        &self,
        consumer: &CursorPage,
        epoch: u64,
        socket: u32,
        request: u64,
        direction: u64,
    ) -> Option<FlowCounters> {
        if self.epoch.load(Ordering::Acquire) != epoch
            || consumer.epoch.load(Ordering::Acquire) != epoch
        {
            return None;
        }
        Some(FlowCounters {
            version: 1,
            socket,
            epoch,
            request,
            direction,
            published_bytes: self.cursor.load(Ordering::Acquire),
            consumed_bytes: consumer.cursor.load(Ordering::Acquire),
            empty_waits: consumer.wait_transitions.load(Ordering::Relaxed),
            full_waits: self.wait_transitions.load(Ordering::Relaxed),
            rejected_receive_bytes: self.rejected_receive_bytes.load(Ordering::Relaxed),
            retransmitted_send_bytes: self.retransmitted_send_bytes.load(Ordering::Relaxed),
        })
    }
    pub fn read_counts(&self) -> (u64, u64, u64) {
        (
            self.positive_reads.load(Ordering::Acquire),
            self.positive_peeks.load(Ordering::Acquire),
            self.cursor.load(Ordering::Acquire),
        )
    }
    pub fn read_batch(&self, socket: u32, request: u64, offset: usize) -> ReadBatch {
        let (reads, peeks, bytes) = self.read_counts();
        let mut batch = ReadBatch {
            version: 1,
            socket,
            epoch: self.epoch.load(Ordering::Acquire),
            request,
            bytes,
            reads,
            peeks,
            offset: offset as u32,
            ..Default::default()
        };
        for (i, n) in batch.sizes.iter_mut().enumerate() {
            let Some(sample) = self.read_sample(offset + i) else {
                break;
            };
            *n = sample;
            batch.count += 1;
        }
        batch
    }
    pub fn read_sample(&self, index: usize) -> Option<u32> {
        (index < READ_SAMPLES && (index as u64) < self.positive_reads.load(Ordering::Acquire))
            .then(|| self.samples[index].load(Ordering::Relaxed))
    }
    pub const fn new(epoch: u64, capacity: usize) -> Option<Self> {
        if epoch == 0
            || capacity < PAGE_BYTES
            || capacity > MAX_BYTES
            || !capacity.is_power_of_two()
        {
            return None;
        }
        Some(Self {
            version: AtomicU32::new(VERSION),
            capacity: AtomicU32::new(capacity as u32),
            epoch: AtomicU64::new(epoch),
            cursor: AtomicU64::new(0),
            flags: AtomicU32::new(SUPPORTS_SPACE_CURSOR),
            terminal_error: AtomicU32::new(0),
            positive_reads: AtomicU64::new(0),
            positive_peeks: AtomicU64::new(0),
            samples: [const { AtomicU32::new(0) }; READ_SAMPLES],
            option_sequence: AtomicU64::new(0),
            options: [const { PublishedOption::new() }; 2],
            close_metadata: AtomicU64::new(0),
            wait_transitions: AtomicU64::new(0),
            rejected_receive_bytes: AtomicU64::new(0),
            retransmitted_send_bytes: AtomicU64::new(0),
            space_wake_cursor: AtomicU64::new(0),
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Binding,
    Cursor,
    Closed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Progress {
    pub bytes: usize,
    /// Signal the other endpoint's event if it has armed a wait.
    pub notify: bool,
}

// The exclusive endpoint wrappers ensure callers serialize their own cursor.
// Fork/dup must share an open description, not create another logical reader.
struct View<'a, Data> {
    producer: &'a CursorPage,
    consumer: &'a CursorPage,
    data: Data,
    capacity: usize,
}

impl<'a, Data> View<'a, Data> {
    fn bind(
        producer: &'a CursorPage,
        consumer: &'a CursorPage,
        data: Data,
        capacity: usize,
        epoch: u64,
    ) -> Result<Self, Error> {
        if core::ptr::eq(producer, consumer)
            || epoch == 0
            || [producer, consumer].iter().any(|p| {
                p.version.load(Ordering::Acquire) != VERSION
                    || p.epoch.load(Ordering::Acquire) != epoch
                    || p.capacity.load(Ordering::Acquire) as usize != capacity
            })
            || !capacity.is_power_of_two()
            || !(PAGE_BYTES..=MAX_BYTES).contains(&capacity)
        {
            return Err(Error::Binding);
        }
        Ok(Self {
            producer,
            consumer,
            data,
            capacity,
        })
    }

    fn available(&self, tail: u64, head: u64) -> Result<usize, Error> {
        let used = tail.wrapping_sub(head);
        if used > self.capacity as u64 {
            return Err(Error::Cursor);
        }
        Ok(used as usize)
    }
}

/// Two physical spans of a bounded operation on a circular buffer.
pub fn spans(
    capacity: usize,
    start: usize,
    len: usize,
) -> Option<(core::ops::Range<usize>, core::ops::Range<usize>)> {
    if start >= capacity || len > capacity {
        return None;
    }
    let first = len.min(capacity - start);
    Some((start..start + first, 0..len - first))
}

pub struct Producer<'a, Data = &'a [AtomicU8]>(View<'a, Data>, Cell<u64>);
pub struct Consumer<'a, Data = &'a [AtomicU8]>(View<'a, Data>, Cell<u64>);
/// Operations on these views can access only the two pinned cursor pages.
pub type ProducerCursors<'a> = Producer<'a, ()>;
pub type ConsumerCursors<'a> = Consumer<'a, ()>;

fn observe(
    cursor: &AtomicU64,
    last: &Cell<u64>,
    capacity: usize,
    order: Ordering,
) -> Result<u64, Error> {
    let now = cursor.load(order);
    if now.wrapping_sub(last.get()) > capacity as u64 {
        return Err(Error::Cursor);
    }
    Ok(now)
}

macro_rules! bind_endpoint {
    ($peer:ident) => {
        /// # Safety
        /// The caller owns the only active endpoint of this kind for the
        /// direction. The capability-backed mappings must remain pinned for
        /// the view's lifetime. All three extents have distinct backing. Only
        /// the producer can write the data and producer page, and only the
        /// consumer can write the consumer page. Neither cursor page may be
        /// reinitialized until every alias of this generation is retired.
        pub unsafe fn bind(
            producer: &'a CursorPage,
            consumer: &'a CursorPage,
            data: &'a [AtomicU8],
            epoch: u64,
        ) -> Result<Self, Error> {
            let v = View::bind(producer, consumer, data, data.len(), epoch)?;
            let last = Cell::new(v.$peer.cursor.load(Ordering::Acquire));
            Ok(Self(v, last))
        }
    };
}

macro_rules! bind_cursors {
    ($endpoint:ident, $peer:ident) => {
        impl<'a> $endpoint<'a, ()> {
            /// # Safety
            /// Both exact cursor mappings must stay pinned throughout the view.
            /// The caller serializes this endpoint with every copy or rebind.
            pub unsafe fn bind_cursors(
                producer: &'a CursorPage,
                consumer: &'a CursorPage,
                capacity: usize,
                epoch: u64,
            ) -> Result<Self, Error> {
                let view = View::bind(producer, consumer, (), capacity, epoch)?;
                let last = Cell::new(view.$peer.cursor.load(Ordering::Acquire));
                Ok(Self(view, last))
            }
        }
    };
}
bind_cursors!(Producer, consumer);
bind_cursors!(Consumer, producer);

impl<'a> Producer<'a> {
    bind_endpoint!(consumer);

    pub fn capacity(&self) -> usize {
        self.0.capacity
    }

    /// # Safety
    /// The caller owns the replacement bytes and has completed the exclusive
    /// binding to these same cursor pages. No grant may expire during this view.
    pub unsafe fn rebind_payload(
        &mut self,
        bytes: &'a [AtomicU8],
        epoch: u64,
    ) -> Result<(), Error> {
        self.0 = View::bind(self.0.producer, self.0.consumer, bytes, bytes.len(), epoch)?;
        Ok(())
    }
}

impl<Data> Producer<'_, Data> {
    pub fn publish_option(&mut self, key: u64, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > OPTION_BYTES {
            return Err(Error::Binding);
        }
        let p = self.0.producer;
        let next = p
            .option_sequence
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or(Error::Cursor)?;
        let bank = &p.options[next as usize & 1];
        // Before reusing an old bank, the previous bank switch must be visible.
        core::sync::atomic::fence(Ordering::Release);
        for (word, src) in bank.words.iter().zip(bytes.chunks(8)) {
            let mut bits = [0; 8];
            bits[..src.len()].copy_from_slice(src);
            word.store(u64::from_ne_bytes(bits), Ordering::Relaxed);
        }
        bank.len.store(bytes.len() as u32, Ordering::Relaxed);
        bank.key.store(key, Ordering::Relaxed);
        p.option_sequence.store(next, Ordering::Release);
        p.flags.fetch_or(HAS_OPTION, Ordering::Release);
        Ok(())
    }
    pub fn record_transport_refusal(&mut self, bytes: usize) {
        self.0
            .producer
            .rejected_receive_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }
    pub fn record_transport_retransmission(&mut self, bytes: usize) {
        self.0
            .producer
            .retransmitted_send_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
    }
    pub fn set_close_metadata(&mut self, bytes: [u8; 8]) {
        self.0
            .producer
            .close_metadata
            .store(u64::from_le_bytes(bytes), Ordering::Release);
    }
    pub fn peer_closed(&self) -> bool {
        self.0.consumer.flags.load(Ordering::Acquire) & CLOSED != 0
    }
    fn used(&self, order: Ordering) -> Result<usize, Error> {
        let v = &self.0;
        let head = observe(&v.consumer.cursor, &self.1, v.capacity, order)?;
        let used = v.available(v.producer.cursor.load(Ordering::Relaxed), head)?;
        self.1.set(head);
        Ok(used)
    }
    pub fn space(&self) -> Result<usize, Error> {
        if self.0.producer.flags.load(Ordering::Acquire) & CLOSED != 0 || self.peer_closed() {
            return Err(Error::Closed);
        }
        Ok(self.0.capacity - self.used(Ordering::Acquire)?)
    }
}

impl Producer<'_> {
    fn copy_unpublished(&self, offset: usize, bytes: &[u8]) -> Result<(), Error> {
        let v = &self.0;
        let tail = v.producer.cursor.load(Ordering::Relaxed) as usize;
        let pos = tail.wrapping_add(offset) & (v.capacity - 1);
        let (a, b) = spans(v.capacity, pos, bytes.len()).ok_or(Error::Cursor)?;
        for (cell, byte) in v.data[a].iter().chain(&v.data[b]).zip(bytes) {
            cell.store(*byte, Ordering::Relaxed);
        }
        Ok(())
    }

    fn publish(&mut self, n: usize) -> Progress {
        let v = &self.0;
        let pos = v.producer.cursor.load(Ordering::Relaxed);
        if n != 0 {
            v.producer
                .cursor
                .store(pos.wrapping_add(n as u64), Ordering::SeqCst);
        }
        Progress {
            bytes: n,
            notify: n != 0
                && v.consumer.flags.load(Ordering::SeqCst) & ARMED != 0
                && v.consumer.cursor.load(Ordering::SeqCst) == pos,
        }
    }

    /// Write relative to the current tail. This does not make any bytes readable.
    pub fn stage_at(&mut self, offset: usize, bytes: &[u8]) -> Result<(), Error> {
        let available = self.space()?;
        if offset
            .checked_add(bytes.len())
            .is_none_or(|end| end > available)
        {
            return Err(Error::Cursor);
        }
        self.copy_unpublished(offset, bytes)
    }

    /// Publish a prefix that this producer has completely filled since its last
    /// tail advance. Out-of-order callers retain that coverage in their protocol state.
    pub fn publish_staged(&mut self, count: usize) -> Result<Progress, Error> {
        if count > self.space()? {
            return Err(Error::Cursor);
        }
        Ok(self.publish(count))
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<Progress, Error> {
        let n = self.space()?.min(bytes.len());
        self.copy_unpublished(0, &bytes[..n])?;
        Ok(self.publish(n))
    }
}

impl<Data> Producer<'_, Data> {
    /// Arm before parking, then recheck the peer cursor to prevent a missed wake.
    pub fn supports_space_cursor(&self) -> bool {
        self.0.consumer.flags.load(Ordering::Acquire) & SUPPORTS_SPACE_CURSOR != 0
    }

    pub fn arm_space(&mut self) -> Result<bool, Error> {
        self.arm_space_until(1)
    }

    /// Arm the first transition to `minimum` free bytes. Only the producer
    /// writes the target. The consumer compares the target with the interval it
    /// actually committed, so repeated reads above the threshold do not notify.
    /// An old consumer can signal only the first byte released from a full ring.
    pub fn arm_space_until(&mut self, minimum: usize) -> Result<bool, Error> {
        let v = &self.0;
        if minimum == 0 || minimum > v.capacity {
            return Err(Error::Binding);
        }
        let threshold = minimum > 1 && self.supports_space_cursor();
        let required = if threshold { minimum } else { 1 };
        let previous = if threshold {
            let target = v
                .producer
                .cursor
                .load(Ordering::Relaxed)
                .wrapping_sub(v.capacity as u64)
                .wrapping_add(required as u64);
            v.producer.space_wake_cursor.store(target, Ordering::SeqCst);
            v.producer
                .flags
                .fetch_or(ARMED | SPACE_CURSOR_ARMED, Ordering::SeqCst)
        } else {
            v.producer
                .flags
                .fetch_and(!SPACE_CURSOR_ARMED, Ordering::SeqCst);
            v.producer.flags.fetch_or(ARMED, Ordering::SeqCst)
        };
        let wait = v.capacity - self.used(Ordering::SeqCst)? < required
            && v.consumer.flags.load(Ordering::SeqCst) & CLOSED == 0
            && v.producer.flags.load(Ordering::SeqCst) & CLOSED == 0;
        if wait && previous & ARMED == 0 {
            v.producer.wait_transitions.fetch_add(1, Ordering::Relaxed);
        }
        Ok(wait)
    }
    pub fn disarm(&mut self) {
        self.0
            .producer
            .flags
            .fetch_and(!(ARMED | SPACE_CURSOR_ARMED), Ordering::SeqCst);
    }
    pub fn close(&mut self) -> bool {
        self.finish(0)
    }
    /// Publish the final status after all accepted bytes. A later reset can
    /// supersede FIN, but a duplicate publication does not generate an edge.
    pub fn finish(&mut self, error: u32) -> bool {
        let changed = error != 0
            && self
                .0
                .producer
                .terminal_error
                .compare_exchange(0, error, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok();
        let previous = self.0.producer.flags.fetch_or(CLOSED, Ordering::SeqCst);
        (changed || previous & CLOSED == 0)
            && self.0.consumer.flags.load(Ordering::SeqCst) & ARMED != 0
    }
}

impl<'a> Consumer<'a> {
    bind_endpoint!(producer);
}

impl<Data> Consumer<'_, Data> {
    fn used(&self, order: Ordering) -> Result<usize, Error> {
        let v = &self.0;
        let tail = observe(&v.producer.cursor, &self.1, v.capacity, order)?;
        let used = v.available(tail, v.consumer.cursor.load(Ordering::Relaxed))?;
        self.1.set(tail);
        Ok(used)
    }
    /// EOF is observed only after the producer's final publication is drained.
    pub fn readable(&self) -> Result<(usize, bool), Error> {
        let v = &self.0;
        let closed = v.producer.flags.load(Ordering::Acquire) & CLOSED != 0;
        let used = self.used(Ordering::Acquire)?;
        Ok((used, closed && used == 0))
    }
    pub fn read_batch(&self, socket: u32, request: u64, offset: usize) -> ReadBatch {
        self.0.consumer.read_batch(socket, request, offset)
    }
    /// Record successful application copyouts. Ring peeks used to stage a
    /// validated iovec are not application calls. Only the reader writes.
    pub fn record_copy(&mut self, n: usize, peek: bool) {
        let c = self.0.consumer;
        if peek {
            c.positive_peeks.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let count = c.positive_reads.load(Ordering::Relaxed);
        if count < READ_SAMPLES as u64 {
            c.samples[count as usize].store(n as u32, Ordering::Relaxed);
        }
        c.positive_reads
            .store(count.saturating_add(1), Ordering::Release);
    }
    pub fn close_metadata(&self) -> [u8; 8] {
        self.0
            .producer
            .close_metadata
            .load(Ordering::Acquire)
            .to_le_bytes()
    }
    pub fn terminal(&self) -> Option<u32> {
        if self.0.producer.flags.load(Ordering::Acquire) & CLOSED == 0 {
            return None;
        }
        Some(
            if self.0.consumer.flags.load(Ordering::Acquire) & ERROR_REPORTED == 0 {
                self.0.producer.terminal_error.load(Ordering::Acquire)
            } else {
                0
            },
        )
    }
    pub fn acknowledge_error(&mut self) {
        self.0
            .consumer
            .flags
            .fetch_or(ERROR_REPORTED, Ordering::SeqCst);
    }
    /// Advance only bytes whose copyout was successful. The caller serializes
    /// the peek/copy/consume transaction on the open description.
    pub fn consume(&mut self, bytes: usize) -> Result<Progress, Error> {
        if bytes > self.readable()?.0 {
            return Err(Error::Cursor);
        }
        let v = &self.0;
        let pos = v.consumer.cursor.load(Ordering::Relaxed);
        if bytes != 0 {
            v.consumer
                .cursor
                .store(pos.wrapping_add(bytes as u64), Ordering::SeqCst);
        }
        let flags = v.producer.flags.load(Ordering::SeqCst);
        let notify = bytes != 0
            && flags & ARMED != 0
            && if flags & SPACE_CURSOR_ARMED != 0 {
                let distance = v
                    .producer
                    .space_wake_cursor
                    .load(Ordering::SeqCst)
                    .wrapping_sub(pos);
                distance != 0 && distance <= bytes as u64
            } else {
                v.producer.cursor.load(Ordering::SeqCst).wrapping_sub(pos) == v.capacity as u64
            };
        Ok(Progress { bytes, notify })
    }
}

impl Consumer<'_> {
    /// Copy from an unconsumed prefix for transmission or retransmission.
    /// No cursor or notification is changed by a staged copy.
    pub fn peek_at(&self, offset: usize, out: &mut [u8]) -> Result<usize, Error> {
        let v = &self.0;
        if v.consumer.flags.load(Ordering::Acquire) & CLOSED != 0 {
            return Err(Error::Closed);
        }
        let n = self
            .readable()?
            .0
            .checked_sub(offset)
            .ok_or(Error::Cursor)?
            .min(out.len());
        let pos = v
            .consumer
            .cursor
            .load(Ordering::Relaxed)
            .wrapping_add(offset as u64);
        let (a, b) = spans(v.capacity, pos as usize & (v.capacity - 1), n).ok_or(Error::Cursor)?;
        for (byte, cell) in out.iter_mut().zip(v.data[a].iter().chain(&v.data[b])) {
            *byte = cell.load(Ordering::Relaxed);
        }
        Ok(n)
    }
    pub fn read(&mut self, out: &mut [u8], peek: bool) -> Result<Progress, Error> {
        let n = self.peek_at(0, out)?;
        if peek {
            Ok(Progress {
                bytes: n,
                notify: false,
            })
        } else {
            self.consume(n)
        }
    }
}

impl<Data> Consumer<'_, Data> {
    pub fn arm_data(&mut self) -> Result<bool, Error> {
        let v = &self.0;
        let previous = v.consumer.flags.fetch_or(ARMED, Ordering::SeqCst);
        let empty = self.used(Ordering::SeqCst)? == 0;
        let wait = empty
            && v.producer.flags.load(Ordering::SeqCst) & CLOSED == 0
            && v.consumer.flags.load(Ordering::SeqCst) & CLOSED == 0;
        if wait && previous & ARMED == 0 {
            v.consumer.wait_transitions.fetch_add(1, Ordering::Relaxed);
        }
        Ok(wait)
    }
    pub fn disarm(&mut self) {
        self.0.consumer.flags.fetch_and(!ARMED, Ordering::SeqCst);
    }
    pub fn close(&mut self) -> bool {
        let before = self.0.consumer.flags.fetch_or(CLOSED, Ordering::SeqCst);
        before & CLOSED == 0 && self.0.producer.flags.load(Ordering::SeqCst) & ARMED != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CAP: usize = 4096;

    #[test]
    fn staged_holes_are_invisible_until_the_completed_prefix_is_published() {
        let p = CursorPage::new(3, PAGE_BYTES).unwrap();
        let c = CursorPage::new(3, PAGE_BYTES).unwrap();
        let data = [const { AtomicU8::new(0) }; PAGE_BYTES];
        let mut writer = unsafe { Producer::bind(&p, &c, &data, 3).unwrap() };
        let mut reader = unsafe { Consumer::bind(&p, &c, &data, 3).unwrap() };
        let original = [42; PAGE_BYTES - 3];
        writer.write(&original).unwrap();
        let mut dst = [0; PAGE_BYTES];
        reader.read(&mut dst, false).unwrap();
        assert!(reader.arm_data().unwrap());
        writer.stage_at(3, b"def").unwrap();
        assert_eq!(reader.readable().unwrap().0, 0);
        assert!(writer.stage_at(usize::MAX, b"x").is_err());
        assert!(writer.publish_staged(PAGE_BYTES + 1).is_err());
        writer.stage_at(0, b"abc").unwrap();
        assert!(writer.publish_staged(6).unwrap().notify);
        assert_eq!(reader.read(&mut dst, false).unwrap().bytes, 6);
        assert_eq!(&dst[..6], b"abcdef");
    }
    #[test]
    fn independent_views_wrap_peek_and_drain_before_eof() {
        let p = CursorPage::new(9, CAP).unwrap();
        let c = CursorPage::new(9, CAP).unwrap();
        let data = [const { AtomicU8::new(0) }; CAP];
        p.cursor.store(u64::MAX - 13, Ordering::Relaxed);
        c.cursor.store(u64::MAX - 13, Ordering::Relaxed);
        let mut tx = unsafe { Producer::bind(&p, &c, &data, 9).unwrap() };
        let mut rx = unsafe { Consumer::bind(&p, &c, &data, 9).unwrap() };
        let mut src = [0; CAP];
        for (i, b) in src.iter_mut().enumerate() {
            *b = i as u8;
        }
        assert!(rx.arm_data().unwrap());
        assert_eq!(
            tx.write(&src).unwrap(),
            Progress {
                bytes: CAP,
                notify: true
            }
        );
        assert!(tx.arm_space().unwrap());
        assert!(!rx.arm_data().unwrap());
        rx.disarm();
        let mut tail = [0; 17];
        assert_eq!(rx.peek_at(CAP - 11, &mut tail), Ok(11));
        assert_eq!(tail[..11], src[CAP - 11..]);
        assert_eq!(rx.peek_at(CAP + 1, &mut tail), Err(Error::Cursor));
        assert_eq!(rx.peek_at(12, &mut tail), Ok(17));
        assert_eq!(tail, src[12..29]);
        let mut out = [0; CAP];
        assert_eq!(
            rx.read(&mut out, true).unwrap(),
            Progress {
                bytes: CAP,
                notify: false
            }
        );
        assert_eq!(tx.space(), Ok(0));
        assert_eq!(out, src);
        tx.close();
        assert_eq!(rx.readable(), Ok((CAP, false)));
        assert_eq!(
            rx.read(&mut out, false).unwrap(),
            Progress {
                bytes: CAP,
                notify: true
            }
        );
        assert_eq!(rx.readable(), Ok((0, true)));
        assert!(!rx.arm_data().unwrap());
        assert_eq!(tx.write(&[1]), Err(Error::Closed));
    }

    #[test]
    fn stale_epoch_bad_geometry_and_cursor_rollback_are_rejected() {
        let p = CursorPage::new(4, CAP).unwrap();
        let c = CursorPage::new(4, CAP).unwrap();
        let data = [const { AtomicU8::new(0) }; CAP];
        assert!(CursorPage::new(0, CAP).is_none());
        assert!(CursorPage::new(4, 6000).is_none());
        assert!(unsafe { Producer::bind(&p, &p, &data, 4) }.is_err());
        assert!(unsafe { Consumer::bind(&p, &c, &data, 5) }.is_err());
        let mut rx = unsafe { Consumer::bind(&p, &c, &data, 4).unwrap() };
        p.cursor.store(64, Ordering::Release);
        assert_eq!(rx.read(&mut [0; 4], false).unwrap().bytes, 4);
        p.cursor.store(63, Ordering::Release);
        assert_eq!(rx.readable(), Err(Error::Cursor));
        p.cursor.store(10000, Ordering::Release);
        assert_eq!(rx.readable(), Err(Error::Cursor));
    }
    #[test]
    fn producer_rejects_ahead_or_rewound_readers_without_poisoning_its_cursor() {
        let p = CursorPage::new(1, CAP).unwrap();
        let c = CursorPage::new(1, CAP).unwrap();
        let data = [const { AtomicU8::new(0) }; CAP];
        let mut tx = unsafe { Producer::bind(&p, &c, &data, 1).unwrap() };
        tx.write(&[7; 80]).unwrap();
        c.cursor.store(81, Ordering::Release);
        assert_eq!(tx.write(&[8]), Err(Error::Cursor));
        c.cursor.store(43, Ordering::Release);
        assert_eq!(tx.space(), Ok(CAP - 37));
        c.cursor.store(42, Ordering::Release);
        assert_eq!(tx.arm_space(), Err(Error::Cursor));
        c.cursor.store(u64::MAX, Ordering::Release);
        assert_eq!(tx.space(), Err(Error::Cursor));
        c.cursor.store(80, Ordering::Release);
        assert_eq!(tx.write(&[8]).unwrap().bytes, 1);
        assert_eq!(p.cursor.load(Ordering::Acquire), 81);
    }

    #[test]
    fn credit_wake_crosses_a_wrapping_target_once_and_preserves_older_readers() {
        let p = CursorPage::new(8, CAP).unwrap();
        let c = CursorPage::new(8, CAP).unwrap();
        let bytes = [const { AtomicU8::new(0) }; CAP];
        let head = u64::MAX - 2;
        c.cursor.store(head, Ordering::Relaxed);
        p.cursor
            .store(head.wrapping_add(CAP as u64 - 1), Ordering::Relaxed);
        let mut w = unsafe { Producer::bind(&p, &c, &bytes, 8).unwrap() };
        let mut r = unsafe { Consumer::bind(&p, &c, &bytes, 8).unwrap() };
        assert!(w.arm_space_until(5).unwrap());
        assert!(!r.consume(3).unwrap().notify);
        assert!(!r.consume(0).unwrap().notify);
        assert!(r.consume(1).unwrap().notify);
        assert!(!r.consume(1).unwrap().notify);
        assert!(!w.arm_space_until(5).unwrap());
        w.disarm();
        assert_eq!(w.arm_space_until(CAP + 1), Err(Error::Binding));
        c.flags.fetch_and(!SUPPORTS_SPACE_CURSOR, Ordering::Release);
        assert!(!w.supports_space_cursor());
        assert!(!w.arm_space_until(12).unwrap());
        w.disarm();
        w.write(&[0; 6]).unwrap();
        assert!(w.arm_space_until(12).unwrap());
        assert!(r.consume(1).unwrap().notify);
    }

    #[test]
    fn only_the_armed_empty_or_full_edge_notifies_and_arm_rechecks() {
        let p = CursorPage::new(1, CAP).unwrap();
        let c = CursorPage::new(1, CAP).unwrap();
        let data = [const { AtomicU8::new(0) }; CAP];
        let mut tx = unsafe { Producer::bind(&p, &c, &data, 1).unwrap() };
        let mut rx = unsafe { Consumer::bind(&p, &c, &data, 1).unwrap() };
        assert!(rx.arm_data().unwrap());
        assert!(tx.write(&[4]).unwrap().notify);
        assert!(!tx.write(&[5; CAP - 1]).unwrap().notify);
        assert!(!rx.arm_data().unwrap());
        assert_eq!(tx.space(), Ok(0));
        assert!(tx.arm_space().unwrap());
        assert_eq!(rx.readable(), Ok((CAP, false)));
        assert_eq!(rx.read(&mut [0], true).unwrap().bytes, 1);
        assert!(rx.consume(1).unwrap().notify);
        assert!(!rx.consume(1).unwrap().notify);
        assert!(!tx.arm_space().unwrap());
        rx.disarm();
        assert!(!tx.write(&[1]).unwrap().notify);
    }

    #[test]
    fn terminal_error_and_eof_follow_all_queued_and_peeked_bytes() {
        for errno in [0, 104] {
            let p = CursorPage::new(3, CAP).unwrap();
            let c = CursorPage::new(3, CAP).unwrap();
            let data = [const { AtomicU8::new(0) }; CAP];
            let mut tx = unsafe { Producer::bind(&p, &c, &data, 3).unwrap() };
            let mut rx = unsafe { Consumer::bind(&p, &c, &data, 3).unwrap() };
            assert!(rx.arm_data().unwrap());
            tx.write(b"abcd").unwrap();
            assert!(tx.finish(errno));
            assert!(!tx.finish(errno));
            let mut one = [0];
            assert_eq!(rx.read(&mut one, true).unwrap().bytes, 1);
            assert_eq!(one, [b'a']);
            rx.record_copy(1, true);
            assert_eq!(rx.readable(), Ok((4, false)));
            // A staged user copy that fails does not commit a consumer cursor.
            assert_eq!(rx.read(&mut [0; 4], true).unwrap().bytes, 4);
            assert_eq!(rx.consume(5), Err(Error::Cursor));
            let mut actual = [0; 4];
            assert_eq!(rx.read(&mut actual, false).unwrap().bytes, 4);
            rx.record_copy(4, false);
            assert_eq!(&actual, b"abcd");
            assert_eq!(rx.readable(), Ok((0, true)));
            assert_eq!(rx.terminal(), Some(errno));
            if errno != 0 {
                rx.acknowledge_error();
            }
            assert_eq!(rx.terminal(), Some(0));
            assert!(!rx.arm_data().unwrap());
            let batch = rx.read_batch(1, 8, 0);
            assert_eq!(
                (
                    batch.reads,
                    batch.peeks,
                    batch.bytes,
                    batch.count,
                    batch.sizes[0]
                ),
                (1, 1, 4, 1, 4)
            );
        }
    }
}
