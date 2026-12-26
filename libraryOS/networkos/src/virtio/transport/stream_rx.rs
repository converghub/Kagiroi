//! NetworkOS owns only the producer view of a negotiated stream. The consumer
//! cursor is mapped read-only here, including during admission and reuse.
//!
//! Stage B4-2c: a TCP socket of a network connection keeps both rings in this
//! server's own memory (`open_private`): this server is also the
//! application's end (`Client`), serving the group's sends and receives over
//! the connection, and no other process maps them.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use abi::net::stream::CursorPage;
use abi::net::stream::{Consumer, Producer};
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use core::sync::atomic::AtomicU8;

pub(super) const CAPACITY: usize = abi::net::stream::RX_BYTES;
/// Resident cost of one grown TCP receive ring: payload plus reorder coverage.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) const LARGE_BANK_BYTES: usize =
    abi::net::stream::MAX_BYTES + abi::net::stream::LARGE_RX_COVERAGE;
/// Every grown ring belongs to one of the fixed TCP slots, so all sockets
/// together can never hold more than this, however many connections lag.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) const LARGE_BANK_LIMIT_BYTES: usize =
    abi::net::NETOS_VIRTIO_TCP_MAX_SOCKETS * LARGE_BANK_BYTES;
pub(crate) struct ReceiveStream<'a> {
    producer: Producer<'a>,
    outbound: Option<Consumer<'a>>,
    growth: Growth,
    /// The Kernel's lease of the native slot; `None` for a private stream.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    lease: Option<native::SlotLease>,
    #[cfg(test)]
    spare: Option<host::Spare>,
    /// The application's ends of a private stream (stage B4-2c).
    client: Option<Client<'a>>,
    /// The memory of a private stream's rings; dropped after the views.
    rings: Option<PrivateRings>,
}

/// The application's ends of a private stream: the receive ring's reader and
/// the send ring's writer.
pub(crate) struct Client<'a> {
    reader: Consumer<'a>,
    writer: Producer<'a>,
}

/// A private stream's two rings in this server's memory: the four cursor
/// pages (receive producer and consumer, send producer and consumer) and
/// the two payloads.
pub(crate) struct PrivateRings {
    pages: *mut [abi::net::stream::CursorPage; 4],
    receive: *mut [core::sync::atomic::AtomicU8],
    send: *mut [core::sync::atomic::AtomicU8],
}

impl Drop for PrivateRings {
    fn drop(&mut self) {
        // SAFETY: allocated by `open_private` as boxes; every view of them
        // (declared before `rings` in the stream) is gone.
        unsafe {
            drop(alloc::boxed::Box::from_raw(self.pages));
            drop(alloc::boxed::Box::from_raw(self.receive));
            drop(alloc::boxed::Box::from_raw(self.send));
        }
    }
}

/// The epoch of a private stream's cursor pages: its memory is never reused.
const PRIVATE_EPOCH: u64 = 1;

/// A duplex stream whose rings live in this server's own memory, with the
/// application's ends kept here too (stage B4-2c). `None` when memory is
/// short.
pub(super) fn open_private() -> Option<ReceiveStream<'static>> {
    use abi::net::stream::CursorPage;
    use alloc::boxed::Box;
    use alloc::vec::Vec;
    use core::sync::atomic::AtomicU8;
    let payload = || -> Option<*mut [AtomicU8]> {
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(CAPACITY).ok()?;
        bytes.resize_with(CAPACITY, || AtomicU8::new(0));
        Some(Box::into_raw(bytes.into_boxed_slice()))
    };
    let page = || CursorPage::new(PRIVATE_EPOCH, CAPACITY);
    let pages = Box::into_raw(Box::new([page()?, page()?, page()?, page()?]));
    let rings = PrivateRings {
        pages,
        receive: payload()?,
        send: payload()?,
    };
    // SAFETY: the boxes live as long as `rings`, which the stream holds
    // after every view built on them; each role is bound once.
    unsafe {
        let [rp, rc, sp, sc] = &*rings.pages;
        let (receive, send) = (&*rings.receive, &*rings.send);
        let bind = |p, c, data| Producer::bind(p, c, data, PRIVATE_EPOCH).ok();
        let read = |p, c, data| Consumer::bind(p, c, data, PRIVATE_EPOCH).ok();
        Some(ReceiveStream {
            producer: bind(rp, rc, receive)?,
            outbound: Some(read(sp, sc, send)?),
            growth: Growth::Idle,
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            lease: None,
            #[cfg(test)]
            spare: None,
            client: Some(Client {
                reader: read(rp, rc, receive)?,
                writer: bind(sp, sc, send)?,
            }),
            rings: Some(rings),
        })
    }
}
impl core::fmt::Debug for ReceiveStream<'_> {
    fn fmt(&self, fmt: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        fmt.debug_struct("ReceiveStream").finish_non_exhaustive()
    }
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn notify_blocked_reader(mut publish: impl FnMut(u64) -> isize) -> Option<u32> {
    let result = publish(abi::net::stream::REPORT_BLOCKED_READER);
    if result == -abi::errno::EINVAL {
        // Older adapters reject the optional flag before publishing the event.
        publish(0);
    }
    u32::try_from(result).ok().filter(|&pid| pid != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Growth {
    Idle,
    Pending,
    Attempted,
}
/// A reader that leaves this much unread when more arrives is lagging. Its
/// socket then moves to the large ring, long before the small one could
/// fill and stall the sender. A request/response exchange stays below it.
const LAGGING_BYTES: usize = CAPACITY / 4;
impl Growth {
    fn due(&mut self, free: usize, staged: bool) -> bool {
        if *self == Self::Attempted && free >= CAPACITY - LAGGING_BYTES / 2 {
            *self = Self::Idle;
        }
        if *self == Self::Idle && free <= CAPACITY - LAGGING_BYTES {
            *self = Self::Pending;
        }
        if *self == Self::Pending && !staged {
            *self = Self::Attempted;
            return true;
        }
        false
    }
}

impl ReceiveStream<'_> {
    pub(super) fn capacity(&self) -> usize {
        self.producer.capacity()
    }
    pub(super) fn needs_growth_tick(&self, order: &super::receive_order::ReceiveOrder) -> bool {
        self.growth == Growth::Pending
            && !order.has_gaps()
            && order.fin().is_none()
            && !self.reader_gone()
    }
    pub(super) fn consider_growth(&mut self, order: &mut super::receive_order::ReceiveOrder) {
        if self.capacity() != CAPACITY || self.reader_gone() {
            return;
        }
        let Ok(free) = self.producer.space() else {
            return;
        };
        // Only the contiguous unread prefix migrates. Preserve unpublished gaps and FIN.
        // Allocation failure is retried after the smaller ring has drained and filled again.
        if !self
            .growth
            .due(free, order.has_gaps() || order.fin().is_some())
        {
            return;
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if let Some(lease) = &self.lease {
            match lease.promote() {
                native::Promotion::Ready(data, coverage) => {
                    // Both mappings and cursor capacities are already committed under
                    // the open description's lock. Another socket cannot reuse this VA.
                    unsafe { self.producer.rebind_payload(data, lease.epoch) }
                        .expect("exclusive promotion preserves the socket's exact headers");
                    order.use_large(coverage);
                }
                native::Promotion::Preparing => self.growth = Growth::Pending,
                native::Promotion::Refused => {}
            }
        }
        #[cfg(test)]
        if let Some(spare) = &mut self.spare {
            if spare.ticks_to_map != 0 {
                spare.ticks_to_map -= 1;
                self.growth = Growth::Pending;
            } else {
                self.producer = spare.promote();
                self.spare = None;
                *order = Default::default();
            }
        }
    }

    pub(super) fn rejected(&mut self, bytes: usize) {
        self.producer.record_transport_refusal(bytes);
    }
    pub(super) fn retransmitted(&mut self, bytes: usize) {
        self.producer.record_transport_retransmission(bytes);
    }
    pub(super) fn publish_option(&mut self, key: u64, bytes: &[u8]) -> bool {
        self.producer.publish_option(key, bytes).is_ok()
    }
    pub(super) fn space(&self) -> usize {
        self.producer.space().unwrap_or(0)
    }
    pub(crate) fn reader_gone(&self) -> bool {
        self.producer.peer_closed()
    }
    pub(super) fn write(&mut self, bytes: &[u8]) -> (usize, Option<u32>) {
        let Ok(progress) = self.producer.write(bytes) else {
            return (0, None);
        };
        self.report_readable(progress)
    }
    pub(crate) fn enqueue_datagram(
        &mut self,
        peer: abi::net::stream::datagram::Peer,
        bytes: &[u8],
    ) -> bool {
        let Ok(Some(progress)) =
            abi::net::stream::datagram::publish(&mut self.producer, peer, bytes)
        else {
            return false;
        };
        self.report_readable(progress);
        true
    }
    pub(super) fn stage_at(&mut self, offset: usize, data: &[u8]) -> bool {
        self.producer.stage_at(offset, data).is_ok()
    }
    pub(super) fn publish_staged(&mut self, count: usize) -> (usize, Option<u32>) {
        match self.producer.publish_staged(count) {
            Ok(progress) => self.report_readable(progress),
            Err(_) => (0, None),
        }
    }
    fn report_readable(&self, progress: abi::net::stream::Progress) -> (usize, Option<u32>) {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        let reader = if progress.notify {
            self.lease
                .as_ref()
                .and_then(native::SlotLease::notify_reader)
        } else {
            None
        };
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let reader = None;
        (progress.bytes, reader)
    }
    pub(super) fn duplex(&self) -> bool {
        self.outbound.is_some()
    }
    pub(super) fn queued_to_send(&self) -> usize {
        self.outbound
            .as_ref()
            .and_then(|r| r.readable().ok())
            .map_or(0, |v| v.0)
    }
    pub(super) fn peek_send_at(&self, offset: usize, out: &mut [u8]) -> usize {
        self.outbound
            .as_ref()
            .and_then(|r| r.peek_at(offset, out).ok())
            .unwrap_or(0)
    }
    pub(super) fn close_linger(&self) -> abi::net::stream::LingerValue {
        abi::net::stream::LingerValue(
            self.outbound
                .as_ref()
                .map_or([0; 8], |reader| reader.close_metadata()),
        )
    }
    pub(crate) fn epoch(&self) -> u64 {
        if self.client.is_some() {
            return PRIVATE_EPOCH;
        }
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            self.lease.as_ref().map_or(0, |lease| lease.epoch)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            0
        }
    }
    pub(super) fn writer_closed(&self) -> bool {
        self.outbound
            .as_ref()
            .is_some_and(|r| r.terminal().is_some())
    }
    pub(super) fn arm_send(&mut self) -> bool {
        self.outbound
            .as_mut()
            .is_some_and(|r| r.arm_data() == Ok(true))
    }
    pub(super) fn sent(&mut self, n: usize) -> bool {
        let Some(r) = self.outbound.as_mut() else {
            return false;
        };
        let Ok(p) = r.consume(n) else { return false };
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if p.notify
            && let Some(lease) = &self.lease
        {
            lease.notify_writable();
        }
        p.bytes == n
    }
    pub(super) fn seal_sender(&self) -> bool {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        return self.duplex() && self.lease.as_ref().is_some_and(|lease| lease.seal_writer());
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        false
    }
    pub(super) fn disconnect_sender(&mut self) {
        if let Some(r) = self.outbound.as_mut() {
            let notify = r.close();
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            if notify && let Some(lease) = &self.lease {
                lease.notify_writable();
            }
            #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
            let _ = notify;
        }
    }
    pub(super) fn watch_space(&mut self, threshold: Option<usize>) -> usize {
        let free = self.space();
        if let Some(threshold) = threshold
            && free < threshold
        {
            if self.producer.arm_space_until(threshold) == Ok(true) {
                return free;
            }
            self.producer.disarm();
            return self.space();
        }
        self.producer.disarm();
        free
    }
    pub(super) fn needs_legacy_credit_poll(&self) -> bool {
        !self.producer.supports_space_cursor()
    }
    pub(super) fn fail(&mut self, error: u32) {
        if error != 0 {
            self.disconnect_sender();
        }
        let notify = self.producer.finish(error);
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if notify && let Some(lease) = &self.lease {
            lease.notify();
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        let _ = notify;
    }
    pub(super) fn finish(&mut self) {
        self.fail(0);
    }

    /// Whether this is a private stream (`open_private`).
    #[cfg(test)]
    pub(super) fn private(&self) -> bool {
        self.client.is_some()
    }
    /// The application writes `bytes` into the send ring: the bytes taken,
    /// `EAGAIN` with no room, `EPIPE` once it shut writing down.
    pub(super) fn client_write(&mut self, bytes: &[u8]) -> core::result::Result<usize, i32> {
        let client = self.client.as_mut().ok_or(-(abi::errno::EINVAL as i32))?;
        if client.writer.peer_closed()
            || self
                .outbound
                .as_ref()
                .is_some_and(|r| r.terminal().is_some())
        {
            return Err(-(abi::errno::EPIPE as i32));
        }
        match client.writer.write(bytes) {
            Ok(progress) if progress.bytes != 0 || bytes.is_empty() => Ok(progress.bytes),
            Ok(_) => Err(-(abi::errno::EAGAIN as i32)),
            Err(_) => Err(-(abi::errno::EPIPE as i32)),
        }
    }
    /// The application reads into `out` (or peeks): the bytes read, zero at
    /// the end of the stream, the stream's error once, `EAGAIN` when empty.
    pub(super) fn client_read(
        &mut self,
        out: &mut [u8],
        peek: bool,
    ) -> core::result::Result<usize, i32> {
        let client = self.client.as_mut().ok_or(-(abi::errno::EINVAL as i32))?;
        let (available, end) = client
            .reader
            .readable()
            .map_err(|_| -(abi::errno::EIO as i32))?;
        if available == 0 {
            if !end {
                return Err(-(abi::errno::EAGAIN as i32));
            }
            return match client.reader.terminal() {
                Some(error) if error != 0 => {
                    client.reader.acknowledge_error();
                    Err(-(error as i32))
                }
                _ => Ok(0),
            };
        }
        let progress = client
            .reader
            .read(out, peek)
            .map_err(|_| -(abi::errno::EIO as i32))?;
        Ok(progress.bytes)
    }
    /// The application shuts writing down: the send ring closes after the
    /// bytes it holds.
    pub(super) fn client_shutdown_write(&mut self) {
        if let Some(client) = self.client.as_mut() {
            client.writer.close();
        }
    }
    /// The application lets go of the stream: both of its ends close.
    pub(super) fn client_release(&mut self) {
        if let Some(client) = self.client.as_mut() {
            client.writer.close();
            client.reader.close();
        }
    }
    /// The application's ends as Linux poll reports a TCP socket
    /// (`abi::compat_connection::LEVEL_*_V1`, stage B4-2d): readable while
    /// bytes wait or the stream ended (an error too), writable while the send
    /// ring has room or writing is shut down.
    pub(super) fn client_levels(&self, write_shutdown: bool) -> u32 {
        use abi::compat_connection::{
            LEVEL_ERR_V1, LEVEL_HUP_V1, LEVEL_IN_V1, LEVEL_OUT_V1, LEVEL_RDHUP_V1,
        };
        let Some(client) = self.client.as_ref() else {
            return LEVEL_ERR_V1 | LEVEL_HUP_V1;
        };
        let (available, ended) = client.reader.readable().unwrap_or((0, true));
        let error = client.reader.terminal().is_some_and(|e| e != 0)
            || self
                .outbound
                .as_ref()
                .and_then(|r| r.terminal())
                .is_some_and(|e| e != 0);
        let write_closed = write_shutdown
            || client.writer.peer_closed()
            || self
                .outbound
                .as_ref()
                .is_some_and(|r| r.terminal().is_some());
        let mut levels = 0;
        if available != 0 || ended {
            levels |= LEVEL_IN_V1;
        }
        if ended {
            levels |= LEVEL_RDHUP_V1;
        }
        if write_closed || client.writer.space().is_ok_and(|room| room != 0) {
            levels |= LEVEL_OUT_V1;
        }
        if error {
            levels |= LEVEL_ERR_V1 | LEVEL_HUP_V1;
        } else if ended && write_closed {
            levels |= LEVEL_HUP_V1;
        }
        levels
    }
    /// Diagnostic: (readable bytes, end of stream, send room) of the
    /// application's ends.
    pub(super) fn client_counts(&self) -> (usize, bool, usize) {
        let Some(client) = self.client.as_ref() else {
            return (0, true, 0);
        };
        let (available, ended) = client.reader.readable().unwrap_or((0, true));
        (available, ended, client.writer.space().unwrap_or(0))
    }
    /// What the application's ends have seen: bytes published to it, bytes
    /// of its own taken out of the send ring, the end of either ring.
    pub(super) fn client_progress(&self) -> u64 {
        let Some(rings) = &self.rings else {
            return 0;
        };
        // SAFETY: the pages live as long as `rings`.
        let [rp, _, _, sc] = unsafe { &*rings.pages };
        let (_, _, published) = rp.read_counts();
        let (_, _, sent) = sc.read_counts();
        let end = self.client.as_ref().map_or(0, |c| {
            c.reader.readable().map_or(1, |(_, end)| end as u64)
                | (self
                    .outbound
                    .as_ref()
                    .is_some_and(|r| r.terminal().is_some()) as u64)
                    << 1
        });
        published ^ sent.rotate_left(32) ^ end << 62
    }
}

// A single NetworkOS instance owns its TCP slots. Each native slot keeps its
// exact SharedData capability batch for the lifetime of that instance. Partial
// allocations are retained and never reused as a different slot's backing.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod native {
    use super::*;
    use abi::capability::{CapToken, ClaimDispositionV1};
    use abi::net::stream::PAGE_BYTES;
    use abi::syscall::UnmappedRamModeV1;
    use libos_common::cap::{Perm, Rights};
    use libos_common::resid::ResId;
    use spin::Mutex;

    use core::sync::atomic::{AtomicUsize, Ordering};

    const PAGES: usize = 2 + CAPACITY / PAGE_BYTES;
    const BASE: usize = abi::net::stream::RX_SERVICE_BASE;
    static LARGE_BANKS: AtomicUsize = AtomicUsize::new(0);
    /// Mapping one page of a bank takes two system calls. All sockets share
    /// this allowance, refilled once per TCP tick, so that many connections
    /// growing together cannot starve acknowledgements for a retransmission
    /// timeout. A bank of 288 pages is ready after 36 ticks.
    const BANK_PAGES_PER_TICK: usize = 8;
    static BANK_PAGE_BUDGET: AtomicUsize = AtomicUsize::new(BANK_PAGES_PER_TICK);
    pub(crate) fn refill_bank_budget() {
        BANK_PAGE_BUDGET.store(BANK_PAGES_PER_TICK, Ordering::Relaxed);
    }
    struct PageBank {
        allocation: Option<u32>,
        mapped: usize,
        caps: [CapToken; PAGES],
    }
    impl PageBank {
        const fn new() -> Self {
            Self {
                allocation: None,
                mapped: 0,
                caps: [CapToken::empty(); PAGES],
            }
        }
        fn prepare(&mut self, base: usize, service_producer: bool) -> Option<()> {
            let mode = UnmappedRamModeV1::SharedData;
            let first = match self.allocation {
                Some(id) => id,
                None => {
                    let raw = unsafe {
                        kagiroi_rt::sys::raw_syscall3(
                            abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                            PAGES,
                            mode as usize,
                            0,
                        )
                    };
                    let id = u32::try_from(raw).ok()?;
                    self.allocation = Some(id);
                    id
                }
            };
            if first == 0
                || first
                    .checked_add(PAGES as u32 - 1)
                    .is_none_or(|last| last >> 28 != 0)
            {
                return None;
            }
            while self.mapped < PAGES {
                let i = self.mapped;
                let (token, disposition) = kagiroi_compat_rt::exo_claim_with_disposition(
                    ResId(first + i as u32),
                    Rights::from_bits_retain(mode.rights()),
                )
                .ok()?;
                if disposition != ClaimDispositionV1::AlreadyOwnedByCaller
                    || token.res_id != first + i as u32
                    || token.rights != mode.rights()
                {
                    return None;
                }
                self.caps[i] = token;
                kagiroi_compat_rt::exo_page_map_rootless(
                    &token,
                    base + i * PAGE_BYTES,
                    if (i != 1) == service_producer {
                        Perm::R | Perm::W
                    } else {
                        Perm::R
                    },
                )
                .ok()?;
                self.mapped += 1;
            }
            Some(())
        }
    }
    // Payload and sparse-order coverage live in independently allocated RAM,
    // outside the service heap. Only the payload pages are ever offered.
    struct LargeBank {
        first: Option<u32>,
        mapped: usize,
        tokens: alloc::vec::Vec<CapToken>,
    }
    impl LargeBank {
        const fn new() -> Self {
            Self {
                first: None,
                mapped: 0,
                tokens: alloc::vec::Vec::new(),
            }
        }
        /// `Some(false)` leaves the bank partly mapped: the caller resumes
        /// on a later tick. A whole bank costs tens of milliseconds, during
        /// which this single-threaded service acknowledges nothing.
        fn prepare(&mut self, base: usize, slot: usize) -> Option<bool> {
            use abi::net::stream::{LARGE_RX_COVERAGE, LARGE_RX_PAGES};
            let count = LARGE_RX_PAGES + LARGE_RX_COVERAGE / PAGE_BYTES;
            if self.mapped == count {
                return Some(true);
            }
            if BANK_PAGE_BUDGET.load(Ordering::Relaxed) == 0 {
                return Some(false);
            }
            let mode = UnmappedRamModeV1::SharedData;
            if self.tokens.capacity() < LARGE_RX_PAGES {
                self.tokens
                    .try_reserve_exact(LARGE_RX_PAGES - self.tokens.len())
                    .ok()?;
            }
            let first = match self.first {
                Some(first) => first,
                None => {
                    let raw = unsafe {
                        kagiroi_rt::sys::raw_syscall3(
                            abi::syscall::SYS_EXO_ALLOC_UNMAPPED_RAM_V1,
                            count,
                            mode as usize,
                            0,
                        )
                    };
                    let first = u32::try_from(raw).ok()?;
                    if first == 0 || first.checked_add(count as u32 - 1)? >> 28 != 0 {
                        return None;
                    }
                    self.first = Some(first);
                    // Allocation reserves the whole bank, including pages
                    // whose mapping is deferred to later ticks.
                    let banks = LARGE_BANKS.fetch_add(1, Ordering::Relaxed) + 1;
                    crate::serial_println!(
                        "[NET][tcp] receive_bank(v1) slot={} banks={} bank_bytes={} resident_bytes={} limit_bytes={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                        slot,
                        banks,
                        LARGE_BANK_BYTES,
                        banks * LARGE_BANK_BYTES,
                        LARGE_BANK_LIMIT_BYTES,
                    );
                    first
                }
            };
            while self.mapped < count {
                let budget = BANK_PAGE_BUDGET.load(Ordering::Relaxed);
                if budget == 0 {
                    return Some(false);
                }
                BANK_PAGE_BUDGET.store(budget - 1, Ordering::Relaxed);
                let i = self.mapped;
                let id = first.checked_add(i as u32)?;
                let (token, disposition) = kagiroi_compat_rt::exo_claim_with_disposition(
                    ResId(id),
                    Rights::from_bits_retain(mode.rights()),
                )
                .ok()?;
                if disposition != ClaimDispositionV1::AlreadyOwnedByCaller
                    || token.res_id != id
                    || token.rights != mode.rights()
                {
                    return None;
                }
                kagiroi_compat_rt::exo_page_map_rootless(
                    &token,
                    base + i * PAGE_BYTES,
                    Perm::R | Perm::W,
                )
                .ok()?;
                if i < LARGE_RX_PAGES {
                    self.tokens.push(token);
                }
                self.mapped += 1;
            }
            Some(true)
        }
    }
    pub(super) enum Promotion {
        Ready(&'static [AtomicU8], CoverageLease),
        /// The bank is still being mapped. Ask again on a later tick.
        Preparing,
        Refused,
    }
    #[derive(Debug)]
    pub(crate) struct CoverageLease {
        index: usize,
        epoch: u64,
    }
    impl core::ops::Deref for CoverageLease {
        type Target = [u64];
        fn deref(&self) -> &[u64] {
            let base = abi::net::stream::large_rx_base(self.index).expect("TCP grow slot");
            // This lease is the only coverage owner. It prevents reuse of its
            // service-only VA after the data lease retires.
            unsafe {
                core::slice::from_raw_parts(
                    (base + abi::net::stream::MAX_BYTES) as *const u64,
                    abi::net::stream::LARGE_RX_COVERAGE / core::mem::size_of::<u64>(),
                )
            }
        }
    }
    impl core::ops::DerefMut for CoverageLease {
        fn deref_mut(&mut self) -> &mut [u64] {
            let base = abi::net::stream::large_rx_base(self.index).expect("TCP grow slot");
            unsafe {
                core::slice::from_raw_parts_mut(
                    (base + abi::net::stream::MAX_BYTES) as *mut u64,
                    abi::net::stream::LARGE_RX_COVERAGE / core::mem::size_of::<u64>(),
                )
            }
        }
    }
    impl Drop for CoverageLease {
        fn drop(&mut self) {
            let mut table = BACKINGS.lock();
            let slot = table[self.index]
                .as_mut()
                .expect("held coverage fences slot reuse");
            assert_eq!(slot.coverage_epoch, Some(self.epoch));
            slot.coverage_epoch = None;
        }
    }

    struct Backing {
        receive: PageBank,
        large: LargeBank,
        coverage_epoch: Option<u64>,
        send: PageBank,
        active: bool,
        epoch: u64,
    }
    impl Backing {
        const fn new() -> Self {
            Self {
                receive: PageBank::new(),
                large: LargeBank::new(),
                coverage_epoch: None,
                send: PageBank::new(),
                active: false,
                epoch: 0,
            }
        }
    }
    static BACKINGS: Mutex<[Option<Backing>; abi::net::stream::datagram::ALL_BANKS]> =
        Mutex::new([const { Some(Backing::new()) }; abi::net::stream::datagram::ALL_BANKS]);

    pub(super) struct SlotLease {
        index: usize,
        key: usize,
        pub(super) epoch: u64,
        request: u64,
        socket: u32,
        duplex: bool,
    }
    fn control(op: usize, key: usize, epoch: u64, req: u64, trace: u64, caps: usize) -> isize {
        unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_STREAM_REGION_V1,
                op,
                key,
                epoch as usize,
                req as usize,
                trace as usize,
                caps,
            ))
        }
    }
    impl SlotLease {
        pub(super) fn promote(&self) -> Promotion {
            use abi::net::stream::{GROW_RX, LARGE_RX_COVERAGE, MAX_BYTES};
            let Some(base) = abi::net::stream::large_rx_base(self.index) else {
                return Promotion::Refused;
            };
            let taken = {
                let mut table = BACKINGS.lock();
                table.get_mut(self.index).and_then(|slot| {
                    let b = slot.as_ref()?;
                    if !b.active || b.epoch != self.epoch || b.coverage_epoch.is_some() {
                        return None;
                    }
                    slot.take()
                })
            };
            let Some(mut backing) = taken else {
                return Promotion::Refused;
            };
            let mut preparing = false;
            let result = (|| {
                if !backing.large.prepare(base, self.index)? {
                    preparing = true;
                    return None;
                }
                // Only this TCP slot can own these VAs. The previous data
                // lease and coverage lease have both been retired before reuse.
                unsafe {
                    core::ptr::write_bytes(base as *mut u8, 0, MAX_BYTES + LARGE_RX_COVERAGE);
                }
                if control(
                    GROW_RX,
                    self.key,
                    self.epoch,
                    self.request,
                    MAX_BYTES as u64,
                    backing.large.tokens.as_ptr() as usize,
                ) != 0
                {
                    return None;
                }
                backing.coverage_epoch = Some(self.epoch);
                Some((
                    unsafe { core::slice::from_raw_parts(base as *const AtomicU8, MAX_BYTES) },
                    CoverageLease {
                        index: self.index,
                        epoch: self.epoch,
                    },
                ))
            })();
            BACKINGS.lock()[self.index] = Some(backing);
            match result {
                Some((data, coverage)) => Promotion::Ready(data, coverage),
                None if preparing => Promotion::Preparing,
                None => Promotion::Refused,
            }
        }

        pub(super) fn seal_writer(&self) -> bool {
            control(abi::net::stream::SEAL_WRITER, self.key, self.epoch, 0, 0, 0) == 0
        }
        pub(super) fn notify_writable(&self) {
            let _ = control(
                abi::net::stream::NOTIFY_WRITABLE,
                self.key,
                self.epoch,
                0,
                0,
                0,
            );
        }
        pub(super) fn notify_reader(&self) -> Option<u32> {
            notify_blocked_reader(|flags| {
                control(abi::net::stream::NOTIFY, self.key, self.epoch, flags, 0, 0)
            })
        }
        pub(super) fn notify(&self) {
            let _ = control(abi::net::stream::NOTIFY, self.key, self.epoch, 0, 0, 0);
        }
    }
    impl Drop for SlotLease {
        fn drop(&mut self) {
            if control(abi::net::stream::RETIRE, self.key, self.epoch, 0, 0, 0) != 0 {
                // The last reader might still be active. Retain the slot until service exit.
                return;
            }
            if self.index < abi::net::NETOS_VIRTIO_TCP_MAX_SOCKETS {
                // Successful withdrawal fenced the last consumer. The owner
                // still holds the slot until all samples have been copied.
                for (direction, address) in [(0, BASE), (1, abi::net::stream::TX_SERVICE_BASE)] {
                    if direction == 1 && !self.duplex {
                        continue;
                    }
                    let base = address + self.index * PAGES * PAGE_BYTES;
                    let (producer, consumer) = unsafe {
                        (
                            &*(base as *const CursorPage),
                            &*((base + PAGE_BYTES) as *const CursorPage),
                        )
                    };
                    if let Some(sample) = producer.flow_counters(
                        consumer,
                        self.epoch,
                        self.socket,
                        self.request,
                        direction,
                    ) {
                        crate::trace::emit_flow_counters(&sample);
                    }
                }
                let cursor = unsafe {
                    &*((BASE + (self.index * PAGES + 1) * PAGE_BYTES) as *const CursorPage)
                };
                let mut offset = 0;
                loop {
                    let batch = cursor.read_batch(self.socket, self.request, offset);
                    crate::trace::emit_stream_reads(&batch);
                    offset += batch.count as usize;
                    if offset >= abi::net::stream::READ_SAMPLES
                        || offset as u64 >= batch.reads
                        || batch.count == 0
                    {
                        break;
                    }
                }
            }
            BACKINGS.lock()[self.index]
                .as_mut()
                .expect("live receive stream backing")
                .active = false;
        }
    }

    /// Only called after the prior TCP slot has been dropped. Both endpoints
    /// are private to the serialized NetworkOS socket loop. No external alias
    /// is issued by this adapter.
    pub(super) unsafe fn open(
        index: usize,
        channel: usize,
        req: u64,
        trace: u64,
        duplex: bool,
        local: Option<u32>,
    ) -> Option<ReceiveStream<'static>> {
        // Reserve this slot before acquiring RAM. Other entries can progress
        // and a reentrant request for this entry sees the reservation.
        let mut backing = {
            let mut table = BACKINGS.lock();
            let slot = table.get_mut(index)?;
            if slot.as_ref()?.active || slot.as_ref()?.coverage_epoch.is_some() {
                return None;
            }
            slot.take()?
        };
        let stream = (|| {
            let base = BASE + index * PAGES * PAGE_BYTES;
            backing.receive.prepare(base, true)?;
            let txbase = abi::net::stream::TX_SERVICE_BASE + index * PAGES * PAGE_BYTES;
            if duplex {
                backing.send.prepare(txbase, false)?;
            }
            let epoch = backing.epoch.checked_add(1)?;
            backing.epoch = epoch;
            unsafe {
                let p = base as *mut CursorPage;
                let c = (base + PAGE_BYTES) as *mut CursorPage;
                let data = (base + 2 * PAGE_BYTES) as *mut AtomicU8;
                p.write(CursorPage::new(epoch, CAPACITY)?);
                core::ptr::write_bytes(data, 0, CAPACITY);
                let key = (channel << 32) | (index + 1);
                let mut caps = [CapToken::empty(); 2 * PAGES];
                caps[..PAGES].copy_from_slice(&backing.receive.caps);
                let op = if duplex {
                    ((txbase + PAGE_BYTES) as *mut CursorPage)
                        .write(CursorPage::new(epoch, CAPACITY)?);
                    caps[PAGES..].copy_from_slice(&backing.send.caps);
                    abi::net::stream::OFFER_DUPLEX
                } else {
                    abi::net::stream::OFFER
                };
                let datagram = abi::net::stream::datagram::socket_at(channel, index);
                let (offer_op, offer_key) = if datagram.is_some() {
                    (abi::net::stream::datagram::OFFER, key)
                } else if let Some(socket) = local {
                    (
                        abi::net::stream::OFFER_LOCAL_DUPLEX,
                        abi::net::stream::local_offer_key(socket, channel, index)? as usize,
                    )
                } else {
                    (op, key)
                };
                let rc = control(
                    offer_op,
                    offer_key,
                    epoch,
                    req,
                    trace,
                    caps.as_ptr() as usize,
                );
                if rc != 0 {
                    return None;
                }
                let lease = SlotLease {
                    duplex,
                    index,
                    key,
                    epoch,
                    request: req,
                    socket: datagram.or(local).unwrap_or(index as u32 + 1),
                };
                // OFFER initializes the kernel-owned consumer page, which is
                // never writable through the service VA.
                let producer =
                    Producer::bind(&*p, &*c, core::slice::from_raw_parts(data, CAPACITY), epoch)
                        .expect("new captured receive cursors");
                let outbound = duplex.then(|| {
                    Consumer::bind(
                        &*(txbase as *const CursorPage),
                        &*((txbase + PAGE_BYTES) as *const CursorPage),
                        core::slice::from_raw_parts(
                            (txbase + 2 * PAGE_BYTES) as *const AtomicU8,
                            CAPACITY,
                        ),
                        epoch,
                    )
                    .expect("new captured transmit cursors")
                });
                Some(ReceiveStream {
                    growth: Growth::Idle,
                    producer,
                    outbound,
                    lease: Some(lease),
                    client: None,
                    rings: None,
                })
            }
        })();
        backing.active = stream.is_some();
        BACKINGS.lock()[index] = Some(backing);
        stream
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(super) use native::CoverageLease;

/// Called once per TCP tick, before any socket considers growth.
pub(super) fn begin_tick() {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    native::refill_bank_budget();
}

pub(super) fn open_for_free_slot(
    index: usize,
    channel: Option<usize>,
    req: u64,
    trace: u64,
    duplex: bool,
    local: Option<u32>,
) -> Option<ReceiveStream<'static>> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        native::open(index, channel?, req, trace, duplex, local)
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        let _ = (index, channel, req, trace, duplex, local);
        None
    }
}

/// Host stand-in for the native slot bank: the same cursor pages and the same
/// ABI growth step, backed by leaked test memory instead of granted RAM.
#[cfg(test)]
pub(super) mod host {
    use super::*;
    use abi::net::stream::{CursorPage, MAX_BYTES};
    use core::sync::atomic::AtomicU8;

    const EPOCH: u64 = 11;
    fn bytes(n: usize) -> &'static [AtomicU8] {
        (0..n).map(|_| AtomicU8::new(0)).collect::<Vec<_>>().leak()
    }
    #[derive(Clone, Copy)]
    pub(crate) struct Spare {
        pages: (&'static CursorPage, &'static CursorPage),
        small: &'static [AtomicU8],
        large: &'static [AtomicU8],
        /// Growth attempts that still find the bank partly mapped.
        pub(crate) ticks_to_map: usize,
    }
    impl Spare {
        pub(super) fn promote(&self) -> Producer<'static> {
            let (p, c) = self.pages;
            unsafe {
                CursorPage::grow_pair(p, c, EPOCH, self.small, self.large).unwrap();
                Producer::bind(p, c, self.large, EPOCH).unwrap()
            }
        }
        /// The application side of the ring at its present capacity.
        pub(crate) fn reader(&self, capacity: usize) -> Consumer<'static> {
            let data = if capacity == CAPACITY {
                self.small
            } else {
                self.large
            };
            unsafe { Consumer::bind(self.pages.0, self.pages.1, data, EPOCH).unwrap() }
        }
    }
    /// A 64 KiB receive stream. `grows` decides whether a large bank exists.
    pub(crate) fn slow_bank(stream: &mut ReceiveStream<'_>, ticks: usize) {
        stream.spare.as_mut().expect("growing stream").ticks_to_map = ticks;
    }
    pub(crate) fn stream(grows: bool) -> (ReceiveStream<'static>, Spare) {
        let page = || &*Box::leak(Box::new(CursorPage::new(EPOCH, CAPACITY).unwrap()));
        let spare = Spare {
            pages: (page(), page()),
            small: bytes(CAPACITY),
            large: bytes(MAX_BYTES),
            ticks_to_map: 0,
        };
        let (p, c) = spare.pages;
        let stream = ReceiveStream {
            producer: unsafe { Producer::bind(p, c, spare.small, EPOCH).unwrap() },
            outbound: None,
            growth: Growth::Idle,
            spare: grows.then_some(spare),
            client: None,
            rings: None,
        };
        (stream, spare)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::net::stream::{Consumer, CursorPage, PAGE_BYTES};
    use core::sync::atomic::AtomicU8;

    #[test]
    fn a_reader_reopening_a_sub_mss_window_wakes_the_protocol_owner() {
        let p = CursorPage::new(9, PAGE_BYTES).unwrap();
        let c = CursorPage::new(9, PAGE_BYTES).unwrap();
        let data = [const { AtomicU8::new(0) }; PAGE_BYTES];
        let mut stream = ReceiveStream {
            producer: unsafe { Producer::bind(&p, &c, &data, 9).unwrap() },
            outbound: None,
            growth: Growth::Idle,
            spare: None,
            client: None,
            rings: None,
        };
        let mut reader = unsafe { Consumer::bind(&p, &c, &data, 9).unwrap() };
        stream.producer.write(&[0; PAGE_BYTES - 735]).unwrap();
        assert_eq!(stream.watch_space(Some(735 + 1440)), 735);
        assert!(!reader.consume(1439).unwrap().notify);
        assert!(reader.consume(1).unwrap().notify);
        assert!(!reader.consume(1).unwrap().notify);
    }

    #[test]
    fn receive_growth_defers_unpublished_bytes_and_bounds_allocation_retries() {
        let mut growth = Growth::Idle;
        let lagging = CAPACITY - LAGGING_BYTES;
        assert!(!growth.due(CAPACITY, false));
        assert!(!growth.due(lagging + 1, false));
        assert!(!growth.due(lagging, true));
        assert!(growth.due(lagging, false));
        // A refused allocation is not retried while the same backlog remains.
        assert!(!growth.due(0, false));
        assert!(!growth.due(CAPACITY / 2, false));
        assert!(!growth.due(lagging, false));
        // Only a drained ring that lags again asks once more.
        assert!(!growth.due(CAPACITY - LAGGING_BYTES / 2, false));
        assert!(growth.due(lagging, false));
    }

    #[test]
    #[cfg(not(target_os = "none"))]
    fn negotiated_udp_sockets_keep_independent_queues_and_retire_the_exact_reader() {
        use crate::net::socket::NetSockState;
        use abi::net::stream::datagram::{HEADER_BYTES, Peer, next};
        type Pages = (CursorPage, CursorPage, [AtomicU8; PAGE_BYTES]);
        static BANKS: std::sync::OnceLock<[Pages; 2]> = std::sync::OnceLock::new();
        let banks = BANKS.get_or_init(|| {
            core::array::from_fn(|_| {
                (
                    CursorPage::new(7, PAGE_BYTES).unwrap(),
                    CursorPage::new(7, PAGE_BYTES).unwrap(),
                    core::array::from_fn(|_| AtomicU8::new(0)),
                )
            })
        });
        let mut state = NetSockState::new();
        let a = state.alloc_socket(51000).unwrap();
        let b = state.alloc_socket_v6(51001).unwrap();
        let mut readers = alloc::vec::Vec::new();
        for ((p, c, data), id) in banks.iter().zip([a, b]) {
            let w = unsafe { Producer::bind(p, c, data, 7).unwrap() };
            let r = unsafe { Consumer::bind(p, c, data, 7).unwrap() };
            state.slot_mut_by_sock_id(id).unwrap().datagrams = Some(ReceiveStream {
                growth: Growth::Idle,
                producer: w,
                outbound: None,
                spare: None,
                client: None,
                rings: None,
            });
            readers.push(r);
        }
        assert_eq!(
            state.ingest_udp4_with_sock_id(51000, [127, 0, 0, 1], 53, &[3; 1232]),
            Some(a)
        );
        assert_eq!(
            state.ingest_udp6_with_sock_id(51001, [42; 16], 54, &[]),
            Some(b)
        );
        assert_eq!(
            next(&readers[0]).unwrap().unwrap().peer,
            Peer::v4([127, 0, 0, 1], 53)
        );
        assert_eq!(next(&readers[0]).unwrap().unwrap().len, 1232);
        assert_eq!(
            next(&readers[1]).unwrap().unwrap().peer,
            Peer::v6([42; 16], 54)
        );
        assert_eq!(next(&readers[1]).unwrap().unwrap().len, 0);
        readers[1].consume(HEADER_BYTES).unwrap();
        assert_eq!(next(&readers[1]).unwrap(), None);
        assert_eq!(next(&readers[0]).unwrap().unwrap().len, 1232);
        readers[0].close();
        state.reap_datagrams();
        assert!(state.slot_mut_by_sock_id(a).is_none());
        assert!(state.direct_datagram(b).is_some());
        assert!(state.release_datagram(b, 99).is_ok());
        assert!(state.direct_datagram(b).is_some());
    }

    #[test]
    fn only_a_reported_registration_yields_and_only_an_unknown_flag_retries() {
        for (reply, target, calls) in [
            (4151, Some(4151), 1),
            (0, None, 1),
            (-abi::errno::ESTALE, None, 1),
            (-abi::errno::EPERM, None, 1),
            (-abi::errno::EINVAL, None, 2),
        ] {
            let mut flags = Vec::new();
            let actual = notify_blocked_reader(|flag| {
                flags.push(flag);
                if flag == 0 { 0 } else { reply }
            });
            assert_eq!(actual, target);
            assert_eq!(flags, [abi::net::stream::REPORT_BLOCKED_READER, 0][..calls]);
        }
    }

    #[test]
    fn duplex_writes_retire_only_after_acceptance_and_keep_the_other_direction_live() {
        let pages: Vec<_> = (0..4)
            .map(|_| Box::new(CursorPage::new(7, PAGE_BYTES).unwrap()))
            .collect();
        let rx: Vec<_> = (0..PAGE_BYTES).map(|_| AtomicU8::new(0)).collect();
        let tx: Vec<_> = (0..PAGE_BYTES).map(|_| AtomicU8::new(0)).collect();
        let mut service = ReceiveStream {
            growth: Growth::Idle,
            producer: unsafe { Producer::bind(&pages[0], &pages[1], &rx, 7).unwrap() },
            outbound: Some(unsafe { Consumer::bind(&pages[2], &pages[3], &tx, 7).unwrap() }),
            spare: None,
            client: None,
            rings: None,
        };
        let mut sender = unsafe { Producer::bind(&pages[2], &pages[3], &tx, 7).unwrap() };
        let mut reader = unsafe { Consumer::bind(&pages[0], &pages[1], &rx, 7).unwrap() };
        assert!(service.arm_send());
        assert!(sender.write(&[3; PAGE_BYTES]).unwrap().notify);
        assert_eq!(sender.space(), Ok(0));
        assert!(sender.arm_space().unwrap());
        let mut packet = [0; 32];
        assert_eq!(service.peek_send_at(0, &mut packet), 32);
        assert_eq!(packet, [3; 32]);
        assert_eq!(service.queued_to_send(), PAGE_BYTES);
        assert!(service.sent(32));
        assert_eq!(sender.space(), Ok(32));
        sender.close();
        assert!(service.sent(PAGE_BYTES - 32));
        assert_eq!(service.queued_to_send(), 0);
        assert_eq!(service.write(b"ok"), (2, None));
        assert_eq!(reader.read(&mut packet, false).unwrap().bytes, 2);
        assert_eq!(&packet[..2], b"ok");
    }

    /// Ordinary consecutive bytes can arrive as a single write or as
    /// several filled pieces published in batches. The private stream's
    /// data-only result must not depend on that grouping, including when
    /// the FIFO wraps. No sockets or transport packets are used here.
    #[test]
    fn private_stream_contiguous_staging_matches_direct_fifo() {
        use alloc::collections::VecDeque;

        const UNWRITTEN: u8 = 0xfd;

        fn check_read(
            stream: &mut ReceiveStream<'_>,
            reference: &VecDeque<u8>,
            width: usize,
            peek: bool,
        ) -> usize {
            let count = reference.len().min(width);
            assert!(count > 0);
            let mut out = alloc::vec![UNWRITTEN; width];
            assert_eq!(stream.client_read(&mut out, peek), Ok(count));
            for (index, (actual, expected)) in out[..count].iter().zip(reference.iter()).enumerate()
            {
                assert_eq!(actual, expected, "ordinary FIFO byte {index}");
            }
            assert!(out[count..].iter().all(|&byte| byte == UNWRITTEN));
            count
        }

        let mut direct = open_private().expect("memory for direct data");
        let mut staged = open_private().expect("memory for staged data");
        let mut reference = VecDeque::new();
        let mut written = 0usize;
        let mut read = 0usize;

        for round in 0..16usize {
            // Keep a nonempty unread tail between batches. Every request
            // fits in the existing ordinary capacity; no refusal is involved.
            let width = CAPACITY / 3 + 73 + round % 5;
            let input: Vec<u8> = (written..written + width)
                .map(|i| ((i * 47 + i / 131 + 19) % 251) as u8)
                .collect();
            assert!(width < CAPACITY - reference.len());
            assert_eq!(direct.write(&input).0, width);

            // Vary the ordinary contiguous piece size and alternate one
            // publication and two publications of the complete filled prefix.
            let mut offset = 0;
            for piece in input.chunks(2_003 + round * 137) {
                assert!(staged.stage_at(offset, piece));
                offset += piece.len();
            }
            assert_eq!(offset, width);
            if round % 2 == 0 {
                assert_eq!(staged.publish_staged(width).0, width);
            } else {
                let first = width / 3 + 7;
                assert_eq!(staged.publish_staged(first).0, first);
                assert_eq!(staged.publish_staged(width - first).0, width - first);
            }
            reference.extend(input);
            written += width;

            // Both actual paths must match a separately kept byte FIFO,
            // not one another's output. Peeking does not change that FIFO.
            let peek_width = 117 + 73 * round;
            check_read(&mut direct, &reference, peek_width, true);
            check_read(&mut staged, &reference, peek_width, true);
            let read_width = CAPACITY / 3 - round % 7;
            let taken = check_read(&mut direct, &reference, read_width, false);
            assert_eq!(
                check_read(&mut staged, &reference, read_width, false),
                taken
            );
            assert_eq!(reference.drain(..taken).count(), taken);
            read += taken;
            assert!(!reference.is_empty());
            assert_eq!(direct.space(), CAPACITY - reference.len());
            assert_eq!(staged.space(), CAPACITY - reference.len());
        }

        // The final ordinary read also checks the unchanged tail of an
        // output buffer larger than the retained data.
        let width = reference.len() + 29;
        let taken = check_read(&mut direct, &reference, width, false);
        assert_eq!(check_read(&mut staged, &reference, width, false), taken);
        assert_eq!(reference.drain(..taken).count(), taken);
        read += taken;
        assert!(reference.is_empty());
        assert_eq!(written, read);
        assert!(written > 4 * CAPACITY);
        assert_eq!(direct.space(), CAPACITY);
        assert_eq!(staged.space(), CAPACITY);
    }

    /// Compare the shared-ABI and private duplex views against a separate
    /// byte FIFO. This is an in-memory data contract, not a socket or guest
    /// integration test. The two views use the same fixed capacity here.
    #[test]
    fn private_duplex_matches_shared_fifo_under_partitioned_io() {
        use alloc::collections::VecDeque;

        const UNWRITTEN: u8 = 0xfd;

        fn sample(offset: usize, count: usize, salt: usize) -> Vec<u8> {
            (offset..offset + count)
                .map(|i| ((i * 37 + i / 257 + salt) % 251) as u8)
                .collect()
        }

        fn check_prefix(out: &[u8], fifo: &VecDeque<u8>, offset: usize, copied: usize) {
            let expected = out.len().min(fifo.len().saturating_sub(offset));
            assert_eq!(copied, expected);
            for (index, (actual, wanted)) in out[..copied]
                .iter()
                .zip(fifo.iter().skip(offset))
                .enumerate()
            {
                assert_eq!(actual, wanted, "byte {index} of FIFO prefix");
            }
            assert!(out[copied..].iter().all(|byte| *byte == UNWRITTEN));
        }

        fn peek_send(
            private: &ReceiveStream<'_>,
            shared: &ReceiveStream<'_>,
            fifo: &VecDeque<u8>,
            offset: usize,
            width: usize,
        ) {
            let mut private_out = alloc::vec![UNWRITTEN; width];
            let mut shared_out = alloc::vec![UNWRITTEN; width];
            let private_count = private.peek_send_at(offset, &mut private_out);
            let shared_count = shared.peek_send_at(offset, &mut shared_out);
            check_prefix(&private_out, fifo, offset, private_count);
            check_prefix(&shared_out, fifo, offset, shared_count);
        }

        fn take_send(
            private: &mut ReceiveStream<'_>,
            shared: &mut ReceiveStream<'_>,
            fifo: &mut VecDeque<u8>,
            width: usize,
        ) -> usize {
            let count = fifo.len().min(width);
            peek_send(private, shared, fifo, 0, width);
            if count != 0 {
                assert!(private.sent(count));
                assert!(shared.sent(count));
                assert_eq!(fifo.drain(..count).count(), count);
            }
            assert_eq!(private.queued_to_send(), fifo.len());
            assert_eq!(shared.queued_to_send(), fifo.len());
            count
        }

        fn read_receive(
            private: &mut ReceiveStream<'_>,
            reader: &mut Consumer<'_>,
            fifo: &mut VecDeque<u8>,
            width: usize,
            peek: bool,
        ) -> usize {
            let mut private_out = alloc::vec![UNWRITTEN; width];
            let mut shared_out = alloc::vec![UNWRITTEN; width];
            let count = fifo.len().min(width);
            let result = private.client_read(&mut private_out, peek);
            if fifo.is_empty() {
                assert_eq!(result, Err(-(abi::errno::EAGAIN as i32)));
            } else {
                assert_eq!(result, Ok(count));
            }
            let shared_count = reader.read(&mut shared_out, peek).unwrap().bytes;
            check_prefix(&private_out, fifo, 0, count);
            check_prefix(&shared_out, fifo, 0, shared_count);
            if !peek {
                assert_eq!(fifo.drain(..count).count(), count);
            }
            assert_eq!(reader.readable(), Ok((fifo.len(), false)));
            count
        }

        let mut private = open_private().expect("memory for the private duplex");
        let pages: Vec<_> = (0..4)
            .map(|_| Box::new(CursorPage::new(7, CAPACITY).unwrap()))
            .collect();
        let rx: Vec<_> = (0..CAPACITY).map(|_| AtomicU8::new(0)).collect();
        let tx: Vec<_> = (0..CAPACITY).map(|_| AtomicU8::new(0)).collect();

        // The same test-owned in-memory shared views as the small duplex test,
        // with a matching capacity and one producer/consumer per direction.
        let mut shared = ReceiveStream {
            growth: Growth::Idle,
            producer: unsafe { Producer::bind(&pages[0], &pages[1], &rx, 7).unwrap() },
            outbound: Some(unsafe { Consumer::bind(&pages[2], &pages[3], &tx, 7).unwrap() }),
            spare: None,
            client: None,
            rings: None,
        };
        let mut sender = unsafe { Producer::bind(&pages[2], &pages[3], &tx, 7).unwrap() };
        let mut reader = unsafe { Consumer::bind(&pages[0], &pages[1], &rx, 7).unwrap() };
        let mut tx_fifo = VecDeque::new();
        let mut rx_fifo = VecDeque::new();
        let mut tx_written = 0;
        let mut rx_written = 0;
        let mut tx_taken = 0;
        let mut rx_taken = 0;
        let mut tx_partial = 0;
        let mut rx_partial = 0;
        let mut tx_full = 0;
        let mut rx_full = 0;

        // Vary the split points independently in each direction, sometimes
        // leaving the buffers full and sometimes asking for a partial write.
        let writes = [1, 31, CAPACITY + 13, 7001, 2, CAPACITY / 2 + 1, CAPACITY, 0];
        let reads = [0, 17, CAPACITY / 3 + 11, 1, 0, 4093, CAPACITY, 37];
        for round in 0..48 {
            let outbound = sample(tx_written, writes[round % writes.len()], 11);
            let accepted = outbound.len().min(CAPACITY - tx_fifo.len());
            let result = private.client_write(&outbound);
            if accepted == 0 && !outbound.is_empty() {
                assert_eq!(result, Err(-(abi::errno::EAGAIN as i32)));
            } else {
                assert_eq!(result, Ok(accepted));
            }
            assert_eq!(sender.write(&outbound).unwrap().bytes, accepted);
            tx_fifo.extend(outbound[..accepted].iter().copied());
            tx_written += accepted;
            tx_partial += usize::from(accepted != 0 && accepted < outbound.len());
            if tx_fifo.len() == CAPACITY {
                assert_eq!(
                    private.client_write(b"x"),
                    Err(-(abi::errno::EAGAIN as i32))
                );
                assert_eq!(sender.write(b"x").unwrap().bytes, 0);
                tx_full += 1;
            }

            let inbound = sample(rx_written, writes[(round + 3) % writes.len()], 149);
            let accepted = inbound.len().min(CAPACITY - rx_fifo.len());
            assert_eq!(private.write(&inbound).0, accepted);
            assert_eq!(shared.write(&inbound).0, accepted);
            rx_fifo.extend(inbound[..accepted].iter().copied());
            rx_written += accepted;
            rx_partial += usize::from(accepted != 0 && accepted < inbound.len());
            if rx_fifo.len() == CAPACITY {
                assert_eq!(private.write(b"y").0, 0);
                assert_eq!(shared.write(b"y").0, 0);
                rx_full += 1;
            }

            peek_send(
                &private,
                &shared,
                &tx_fifo,
                tx_fifo.len() / 3,
                2111 + round * 3,
            );
            assert_eq!(private.queued_to_send(), tx_fifo.len());
            assert_eq!(shared.queued_to_send(), tx_fifo.len());
            let width = reads[round % reads.len()];
            if width != 0 {
                tx_taken += take_send(&mut private, &mut shared, &mut tx_fifo, width);
            }

            let width = reads[(round + 6) % reads.len()];
            read_receive(&mut private, &mut reader, &mut rx_fifo, width.max(7), true);
            if width != 0 {
                rx_taken += read_receive(&mut private, &mut reader, &mut rx_fifo, width, false);
            }
            assert_eq!(private.space(), CAPACITY - rx_fifo.len());
            assert_eq!(shared.space(), CAPACITY - rx_fifo.len());
        }

        tx_taken += take_send(&mut private, &mut shared, &mut tx_fifo, CAPACITY);
        rx_taken += read_receive(&mut private, &mut reader, &mut rx_fifo, CAPACITY, false);
        assert!(tx_fifo.is_empty() && rx_fifo.is_empty());
        assert_eq!(tx_written, tx_taken);
        assert_eq!(rx_written, rx_taken);
        assert!(tx_written > 4 * CAPACITY && rx_written > 4 * CAPACITY);
        assert!(tx_partial > 0 && rx_partial > 0 && tx_full > 0 && rx_full > 0);
    }

    /// Buffered data precedes an ordinary EOF for both representations.
    #[test]
    fn private_duplex_preserves_buffered_tail_before_eof() {
        let mut stream = open_private().expect("memory for the private duplex");
        let p = CursorPage::new(7, CAPACITY).unwrap();
        let c = CursorPage::new(7, CAPACITY).unwrap();
        let data: Vec<_> = (0..CAPACITY).map(|_| AtomicU8::new(0)).collect();
        let mut shared_writer = unsafe { Producer::bind(&p, &c, &data, 7).unwrap() };
        let mut shared_reader = unsafe { Consumer::bind(&p, &c, &data, 7).unwrap() };
        let tail: Vec<_> = (0..73).map(|i| ((i * 17) % 251) as u8).collect();
        assert_eq!(stream.write(&tail).0, tail.len());
        assert_eq!(shared_writer.write(&tail).unwrap().bytes, tail.len());
        stream.finish();
        shared_writer.finish(0);

        let mut private_out = [0; 97];
        let mut shared_out = [0; 97];
        assert_eq!(stream.client_read(&mut private_out[..19], true), Ok(19));
        assert_eq!(
            shared_reader
                .read(&mut shared_out[..19], true)
                .unwrap()
                .bytes,
            19
        );
        assert_eq!(&private_out[..19], &tail[..19]);
        assert_eq!(&shared_out[..19], &tail[..19]);
        assert_eq!(stream.client_read(&mut private_out[..19], false), Ok(19));
        assert_eq!(
            shared_reader
                .read(&mut shared_out[..19], false)
                .unwrap()
                .bytes,
            19
        );
        assert_eq!(stream.client_read(&mut private_out[19..], false), Ok(54));
        assert_eq!(
            shared_reader
                .read(&mut shared_out[19..], false)
                .unwrap()
                .bytes,
            54
        );
        assert_eq!(&private_out[..73], tail.as_slice());
        assert_eq!(&shared_out[..73], tail.as_slice());
        assert_eq!(stream.client_read(&mut private_out, false), Ok(0));
        assert_eq!(shared_reader.read(&mut shared_out, false).unwrap().bytes, 0);
        assert_eq!(shared_reader.readable(), Ok((0, true)));
    }

    /// An ordinary zero-width destination while bytes are queued reads
    /// nothing in either representation. The following normal read still
    /// receives the original bytes in their original order.
    #[test]
    fn private_duplex_empty_output_keeps_pending_fifo() {
        let mut private = open_private().expect("memory for ordinary data");
        let p = CursorPage::new(7, CAPACITY).unwrap();
        let c = CursorPage::new(7, CAPACITY).unwrap();
        let data: Vec<_> = (0..CAPACITY).map(|_| AtomicU8::new(0)).collect();
        let mut shared_writer = unsafe { Producer::bind(&p, &c, &data, 7).unwrap() };
        let mut shared_reader = unsafe { Consumer::bind(&p, &c, &data, 7).unwrap() };

        let first = b"ordinary pending bytes";
        let second = b" and later bytes";
        let expected = b"ordinary pending bytes and later bytes";
        assert_eq!(private.write(first).0, first.len());
        assert_eq!(shared_writer.write(first).unwrap().bytes, first.len());

        // Only the data-present case is compared: empty queues have their
        // own existing API return convention, outside this byte equivalence.
        for peek in [true, false] {
            assert_eq!(private.client_read(&mut [], peek), Ok(0));
            assert_eq!(shared_reader.read(&mut [], peek).unwrap().bytes, 0);
        }
        assert_eq!(private.write(second).0, second.len());
        assert_eq!(shared_writer.write(second).unwrap().bytes, second.len());

        let mut actual = [0xfd; 64];
        let mut shared = [0xfd; 64];
        assert_eq!(private.client_read(&mut actual, false), Ok(expected.len()));
        assert_eq!(
            shared_reader.read(&mut shared, false).unwrap().bytes,
            expected.len()
        );
        assert_eq!(&actual[..expected.len()], expected);
        assert_eq!(&shared[..expected.len()], expected);
        assert!(actual[expected.len()..].iter().all(|&byte| byte == 0xfd));
        assert!(shared[expected.len()..].iter().all(|&byte| byte == 0xfd));
    }

    /// Stage B4-2c: a private stream carries the application's bytes both
    /// ways inside this server, and reports its ends.
    #[test]
    fn a_private_stream_serves_both_ends_and_its_close() {
        let mut stream = open_private().expect("memory for a private stream");
        assert!(stream.private() && stream.duplex());
        let before = stream.client_progress();
        // The application's send is queued for the protocol, then taken.
        assert_eq!(stream.client_write(b"hello"), Ok(5));
        assert_eq!(stream.queued_to_send(), 5);
        let mut wire = [0; 8];
        assert_eq!(stream.peek_send_at(0, &mut wire), 5);
        assert!(stream.sent(5));
        assert_ne!(stream.client_progress(), before);
        // Received bytes reach the application; an empty ring is EAGAIN.
        assert_eq!(stream.write(b"world").0, 5);
        let mut out = [0; 16];
        assert_eq!(stream.client_read(&mut out, true), Ok(5));
        assert_eq!(stream.client_read(&mut out, false), Ok(5));
        assert_eq!(&out[..5], b"world");
        assert_eq!(
            stream.client_read(&mut out, false),
            Err(-(abi::errno::EAGAIN as i32))
        );
        // A full send ring takes nothing more.
        let big = alloc::vec![7u8; CAPACITY];
        assert_eq!(stream.client_write(&big), Ok(CAPACITY));
        assert_eq!(stream.client_write(b"x"), Err(-(abi::errno::EAGAIN as i32)));
        // The end of the received stream, then an error is reported once.
        stream.finish();
        assert_eq!(stream.client_read(&mut out, false), Ok(0));
        // The application lets go: the protocol sees its reader gone.
        stream.client_release();
        assert!(stream.reader_gone());
        assert!(stream.writer_closed());
    }
}
