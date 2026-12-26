//! Instance-local strict stdout capture. The lifecycle owner must serialize
//! reads and reset only after the previous producer has terminated.
use abi::log::{
    LogSinkCapabilityV1, STDOUT_RING_MAGIC_V2, STDOUT_RING_RECORD_HEADER_BYTES_V2,
    STDOUT_RING_VERSION_V2, StdoutRingHeaderV2, stdout_ring_record_is_readable_v2,
    stdout_ring_record_wire_len_v2, stdout_ring_used_bytes_v2,
};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;

#[repr(C, align(4096))]
struct Storage<const N: usize> {
    header: StdoutRingHeaderV2,
    data: [u8; N],
}

pub(crate) struct OutputCapture<const N: usize> {
    storage: UnsafeCell<Storage<N>>,
    capability: Mutex<Option<LogSinkCapabilityV1>>,
    desync: AtomicU32,
}

// Kernel writes use the existing release/acquire ring protocol. The owning
// executor serializes consumer/reset operations for each distinct instance.
unsafe impl<const N: usize> Sync for OutputCapture<N> {}

impl<const N: usize> OutputCapture<N> {
    pub(crate) const fn registered_span_bytes() -> usize {
        core::mem::size_of::<Storage<N>>()
    }
    pub(crate) const fn new() -> Self {
        assert!(N > STDOUT_RING_RECORD_HEADER_BYTES_V2 && N <= u32::MAX as usize);
        Self {
            storage: UnsafeCell::new(Storage {
                header: StdoutRingHeaderV2 {
                    magic: 0,
                    ver: 0,
                    flags: 0,
                    size: 0,
                    prod: AtomicU32::new(0),
                    cons: AtomicU32::new(0),
                    dropped: AtomicU32::new(0),
                },
                data: [0; N],
            }),
            capability: Mutex::new(None),
            desync: AtomicU32::new(0),
        }
    }

    fn reset(&self) {
        unsafe {
            let ring = &mut *self.storage.get();
            ring.header.magic = STDOUT_RING_MAGIC_V2;
            ring.header.ver = STDOUT_RING_VERSION_V2;
            ring.header.flags = 0;
            ring.header.size = N as u32;
            ring.header.prod.store(0, Ordering::Release);
            ring.header.cons.store(0, Ordering::Release);
            ring.header.dropped.store(0, Ordering::Release);
        }
        self.desync.store(0, Ordering::Release);
    }

    pub(crate) fn register(&self) -> Option<LogSinkCapabilityV1> {
        let mut registered = self.capability.lock();
        if let Some(capability) = *registered {
            return Some(capability);
        }
        self.reset();
        let capability = kagiroi_compat_rt::sys_log_register_sink_strict(
            self.storage.get() as usize,
            core::mem::size_of::<Storage<N>>(),
        )
        .ok()?;
        if !capability.is_structurally_valid_strict()
            || capability.owner_pid != libos_common::spawn_policy::DISPLAYOS_PID
        {
            return None;
        }
        *registered = Some(capability);
        Some(capability)
    }

    pub(crate) fn begin_capture(&self) -> Option<LogSinkCapabilityV1> {
        let capability = self.register()?;
        self.reset();
        Some(capability)
    }

    pub(crate) fn loss_count(&self) -> u32 {
        self.dropped_count()
            .saturating_add(self.desync.load(Ordering::Acquire))
    }

    pub(crate) fn is_empty(&self) -> bool {
        if self.capability.lock().is_none() {
            return false;
        }
        unsafe {
            let header = &(&*self.storage.get()).header;
            let prod = header.prod.load(Ordering::Acquire) as usize;
            let cons = header.cons.load(Ordering::Acquire) as usize;
            header.magic == STDOUT_RING_MAGIC_V2
                && header.ver == STDOUT_RING_VERSION_V2
                && header.flags == 0
                && header.size as usize == N
                && stdout_ring_used_bytes_v2(N, prod, cons) == Some(0)
        }
    }
    fn dropped_count(&self) -> u32 {
        unsafe {
            (&*self.storage.get())
                .header
                .dropped
                .load(Ordering::Acquire)
        }
    }

    /// Reassemble the two ring slices before exposing one original write.
    /// Existing streaming consumers keep using drain_one unchanged.
    pub(crate) fn drain_record(&self, sink: impl FnOnce(&[u8])) -> bool {
        self.drain_record_before(None, sink)
    }

    /// Consume only the complete prefix published when this call begins.
    /// The producer may append while the callback runs; those writes belong to
    /// the next call. The fixed byte frontier bounds work by this ring's size.
    pub(crate) fn drain_published_records(&self, mut sink: impl FnMut(&[u8])) -> usize {
        if self.capability.lock().is_none() {
            return 0;
        }
        let frontier =
            unsafe { (&*self.storage.get()).header.prod.load(Ordering::Acquire) as usize };
        let mut count = 0;
        while self.drain_record_before(Some(frontier), |bytes| sink(bytes)) {
            count += 1;
        }
        count
    }

    fn drain_record_before(&self, frontier: Option<usize>, sink: impl FnOnce(&[u8])) -> bool {
        let mut bytes = [0u8; 2048];
        let mut length = 0usize;
        let mut invalid = false;
        let drained = self.drain_one_before(frontier, |part| {
            if let Some(target) = bytes.get_mut(length..length.saturating_add(part.len())) {
                target.copy_from_slice(part);
                length += part.len();
            } else {
                invalid = true;
            }
        });
        if drained && !invalid {
            sink(&bytes[..length]);
        } else if invalid {
            self.desync.fetch_add(1, Ordering::AcqRel);
        }
        drained
    }

    pub(crate) fn drain_one(&self, sink: impl FnMut(&[u8])) -> bool {
        self.drain_one_before(None, sink)
    }

    fn drain_one_before(&self, frontier: Option<usize>, mut sink: impl FnMut(&[u8])) -> bool {
        if self.capability.lock().is_none() {
            return false;
        }
        unsafe {
            let ring = &*self.storage.get();
            if ring.header.magic != STDOUT_RING_MAGIC_V2
                || ring.header.ver != STDOUT_RING_VERSION_V2
                || ring.header.flags != 0
                || ring.header.size as usize != N
            {
                self.desync.fetch_add(1, Ordering::AcqRel);
                return false;
            }
            let prod =
                frontier.unwrap_or_else(|| ring.header.prod.load(Ordering::Acquire) as usize);
            let cons = ring.header.cons.load(Ordering::Acquire) as usize;
            let Some(available) = stdout_ring_used_bytes_v2(N, prod, cons) else {
                self.desync.fetch_add(1, Ordering::AcqRel);
                return false;
            };
            if available < STDOUT_RING_RECORD_HEADER_BYTES_V2 {
                if frontier.is_some() && available != 0 {
                    self.desync.fetch_add(1, Ordering::AcqRel);
                }
                return false;
            }
            let mut len_bytes = [0; STDOUT_RING_RECORD_HEADER_BYTES_V2];
            for (index, byte) in len_bytes.iter_mut().enumerate() {
                *byte = ring.data[(cons + index) % N];
            }
            let len = u32::from_le_bytes(len_bytes) as usize;
            let Some(wire_len) = stdout_ring_record_wire_len_v2(N, len) else {
                self.desync.fetch_add(1, Ordering::AcqRel);
                return false;
            };
            if !stdout_ring_record_is_readable_v2(N, prod, cons, len) {
                if frontier.is_some() {
                    self.desync.fetch_add(1, Ordering::AcqRel);
                }
                return false;
            }
            let start = (cons + STDOUT_RING_RECORD_HEADER_BYTES_V2) % N;
            let first = core::cmp::min(len, N - start);
            sink(&ring.data[start..start + first]);
            if first < len {
                sink(&ring.data[..len - first]);
            }
            ring.header
                .cons
                .store(((cons + wire_len) % N) as u32, Ordering::Release);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::log::STDOUT_RING_HEADER_BYTES_V2;
    #[test]
    fn gio_registered_span_includes_header_and_alignment() {
        const TOTAL: usize = libos_common::gio_probe::OUTPUT_RING_BYTES;
        assert_eq!(
            OutputCapture::<{ TOTAL - STDOUT_RING_HEADER_BYTES_V2 }>::registered_span_bytes(),
            64 * 4096
        );
        assert_eq!(OutputCapture::<TOTAL>::registered_span_bytes(), 65 * 4096);
        assert_eq!(
            abi::log::stdout_ring_max_payload_bytes_v2(TOTAL - STDOUT_RING_HEADER_BYTES_V2),
            Some(2048)
        );
    }
    #[test]
    fn gio_non_power_of_two_data_wraps_a_maximum_payload_without_loss() {
        const N: usize = libos_common::gio_probe::OUTPUT_RING_BYTES - STDOUT_RING_HEADER_BYTES_V2;
        let capture = alloc::boxed::Box::new(OutputCapture::<N>::new());
        capture.reset();
        *capture.capability.lock() = Some(LogSinkCapabilityV1::default());
        let payload = alloc::vec![0x5a;2048];
        let start = N - 2;
        unsafe {
            let ring = &mut *capture.storage.get();
            for (i, b) in (payload.len() as u32)
                .to_le_bytes()
                .iter()
                .chain(&payload)
                .enumerate()
            {
                ring.data[(start + i) % N] = *b;
            }
            ring.header.cons.store(start as u32, Ordering::Release);
            ring.header
                .prod
                .store(((start + 4 + payload.len()) % N) as u32, Ordering::Release);
        }
        let mut actual = Vec::new();
        assert!(capture.drain_one(|b| actual.extend_from_slice(b)));
        assert_eq!(actual, payload);
        assert!(capture.is_empty());
        assert_eq!(capture.loss_count(), 0);
        assert!(stdout_ring_record_wire_len_v2(N, 2049).is_none());
    }
    #[test]
    fn cold_capture_reassembles_wrapped_trace_and_maximum_write_exactly_once() {
        const N: usize = 4096;
        for length in [256, 2048] {
            for start in [N - 2, N - 130] {
                let capture = OutputCapture::<N>::new();
                capture.reset();
                *capture.capability.lock() = Some(LogSinkCapabilityV1::default());
                let payload: Vec<u8> = (0..length).map(|i| (i % 251) as u8).collect();
                unsafe {
                    let ring = &mut *capture.storage.get();
                    for (i, b) in (length as u32)
                        .to_le_bytes()
                        .iter()
                        .chain(&payload)
                        .enumerate()
                    {
                        ring.data[(start + i) % N] = *b;
                    }
                    ring.header.cons.store(start as u32, Ordering::Release);
                    ring.header
                        .prod
                        .store(((start + 4 + length) % N) as u32, Ordering::Release);
                }
                let mut calls = 0;
                let mut actual = Vec::new();
                assert!(capture.drain_record(|b| {
                    calls += 1;
                    actual.extend_from_slice(b);
                }));
                assert_eq!(calls, 1);
                assert_eq!(actual, payload);
                assert!(capture.is_empty());
                assert_eq!(capture.loss_count(), 0);
            }
        }
    }

    fn registered_fixture<const N: usize>(start: usize) -> alloc::boxed::Box<OutputCapture<N>> {
        let capture = alloc::boxed::Box::new(OutputCapture::<N>::new());
        capture.reset();
        *capture.capability.lock() = Some(LogSinkCapabilityV1::default());
        unsafe {
            let ring = &*capture.storage.get();
            ring.header.prod.store(start as u32, Ordering::Release);
            ring.header.cons.store(start as u32, Ordering::Release);
        }
        capture
    }

    // Host producer fixture uses the production ABI's publication/admission
    // rules. It does not register a Kernel sink or execute the Kernel writer.
    fn publish<const N: usize>(capture: &OutputCapture<N>, payload: &[u8]) -> bool {
        unsafe {
            let ring = &mut *capture.storage.get();
            let prod = ring.header.prod.load(Ordering::Acquire) as usize;
            let cons = ring.header.cons.load(Ordering::Acquire) as usize;
            let need = stdout_ring_record_wire_len_v2(N, payload.len()).unwrap();
            if !abi::log::stdout_ring_producer_admits_wire_len_v2(N, prod, cons, need) {
                ring.header.dropped.fetch_add(1, Ordering::AcqRel);
                return false;
            }
            for (i, b) in (payload.len() as u32)
                .to_le_bytes()
                .iter()
                .chain(payload)
                .enumerate()
            {
                ring.data[(prod + i) % N] = *b;
            }
            ring.header
                .prod
                .store(((prod + need) % N) as u32, Ordering::Release);
            true
        }
    }

    #[test]
    fn snapshot_drains_backlog_before_next_burst_at_unchanged_capacity() {
        const N: usize = 65536;
        let legacy = registered_fixture::<N>(0);
        let snapshot = registered_fixture::<N>(0);
        let payload = |ordinal: u64| {
            let mut value = [0x5a; 256];
            value[..8].copy_from_slice(&ordinal.to_le_bytes());
            value
        };
        for ordinal in 0..200 {
            assert!(publish(&legacy, &payload(ordinal)));
            assert!(publish(&snapshot, &payload(ordinal)));
        }
        for _ in 0..128 {
            assert!(legacy.drain_record(|_| {}));
        }
        let mut observed = Vec::new();
        assert_eq!(
            snapshot.drain_published_records(|b| {
                observed.push(u64::from_le_bytes(b[..8].try_into().unwrap()));
            }),
            200
        );
        assert!(snapshot.is_empty());
        for ordinal in 200..400 {
            let _ = publish(&legacy, &payload(ordinal));
            assert!(publish(&snapshot, &payload(ordinal)));
        }
        assert_eq!(legacy.loss_count(), 20);
        assert_eq!(snapshot.loss_count(), 0);
        assert_eq!(
            snapshot.drain_published_records(|b| {
                observed.push(u64::from_le_bytes(b[..8].try_into().unwrap()));
            }),
            200
        );
        assert_eq!(observed, (0..400).collect::<Vec<u64>>());
        assert!(snapshot.is_empty());
    }

    #[test]
    fn snapshot_keeps_callback_appends_for_next_call_even_across_wrap() {
        let capture = registered_fixture::<96>(88);
        for ordinal in 0u64..3 {
            assert!(publish(&capture, &ordinal.to_le_bytes()));
        }
        let mut observed = Vec::new();
        let mut calls = 0;
        assert_eq!(
            capture.drain_published_records(|b| {
                observed.push(u64::from_le_bytes(b.try_into().unwrap()));
                calls += 1;
                let appended = match calls {
                    1 => 3u64..7,
                    2 => 7u64..9,
                    _ => 9u64..9,
                };
                for ordinal in appended {
                    assert!(publish(&capture, &ordinal.to_le_bytes()));
                }
            }),
            3
        );
        assert_eq!(observed, [0, 1, 2]);
        assert!(!capture.is_empty());
        assert_eq!(capture.loss_count(), 0);
        assert_eq!(
            capture.drain_published_records(|b| {
                observed.push(u64::from_le_bytes(b.try_into().unwrap()));
            }),
            6
        );
        assert_eq!(observed, (0..9).collect::<Vec<u64>>());
        assert!(capture.is_empty());
        assert_eq!(
            capture.drain_published_records(|_| panic!("empty frontier")),
            0
        );
        let empty_frontier = unsafe {
            (&*capture.storage.get())
                .header
                .prod
                .load(Ordering::Acquire)
        } as usize;
        assert!(publish(&capture, &9u64.to_le_bytes()));
        assert!(!capture.drain_record_before(Some(empty_frontier), |_| panic!("later append")));
        assert!(!capture.is_empty());
        assert_eq!(capture.loss_count(), 0);
        assert_eq!(
            capture.drain_published_records(|b| assert_eq!(b, 9u64.to_le_bytes())),
            1
        );
    }

    #[test]
    fn snapshot_rejects_record_crossing_frontier_without_advancing_consumer() {
        for published_bytes in [2, 12] {
            let capture = registered_fixture::<64>(62);
            assert!(publish(&capture, &[0x5a; 8]));
            unsafe {
                let ring = &mut *capture.storage.get();
                for (i, b) in 16u32.to_le_bytes().iter().enumerate() {
                    ring.data[(62 + i) % 64] = *b;
                }
                ring.header
                    .prod
                    .store(((62 + published_bytes) % 64) as u32, Ordering::Release);
            }
            assert_eq!(
                capture.drain_published_records(|_| panic!("invalid frontier")),
                0
            );
            assert_eq!(capture.loss_count(), 1);
            assert_eq!(
                unsafe {
                    (&*capture.storage.get())
                        .header
                        .cons
                        .load(Ordering::Acquire)
                },
                62
            );
        }
    }

    fn fixture(capture: &OutputCapture<64>, start: usize, payload: &[u8]) {
        capture.reset();
        // Host fixture only; no Kernel capability is claimed or registered.
        *capture.capability.lock() = Some(LogSinkCapabilityV1::default());
        unsafe {
            let ring = &mut *capture.storage.get();
            for (index, byte) in (payload.len() as u32)
                .to_le_bytes()
                .iter()
                .chain(payload)
                .enumerate()
            {
                ring.data[(start + index) % 64] = *byte;
            }
            ring.header.cons.store(start as u32, Ordering::Release);
            ring.header
                .prod
                .store(((start + 4 + payload.len()) % 64) as u32, Ordering::Release);
        }
    }
    #[test]
    fn distinct_instances_preserve_wrapped_bytes_and_independent_cursors() {
        let left = OutputCapture::<64>::new();
        let right = OutputCapture::<64>::new();
        fixture(&left, 50, b"Hello from Kagiroi User Space!\n");
        fixture(&right, 0, b"other command");
        let mut bytes = Vec::new();
        assert!(left.drain_one(|part| bytes.extend_from_slice(part)));
        assert_eq!(bytes, b"Hello from Kagiroi User Space!\n");
        assert!(!left.drain_one(|_| panic!("repeated output")));
        bytes.clear();
        assert!(right.drain_one(|part| bytes.extend_from_slice(part)));
        assert_eq!(bytes, b"other command");
        left.reset();
        assert_eq!(right.loss_count(), 0);
        assert_eq!(
            core::mem::size_of::<Storage<{ 4096 - STDOUT_RING_HEADER_BYTES_V2 }>>(),
            4096
        );
    }
    #[test]
    fn corrupt_or_uncommitted_record_does_not_advance_consumer() {
        let capture = OutputCapture::<64>::new();
        fixture(&capture, 0, b"abc");
        unsafe {
            (&*capture.storage.get())
                .header
                .prod
                .store(5, Ordering::Release);
        }
        assert!(!capture.drain_one(|_| panic!("partial record")));
        assert!(!capture.is_empty());
        assert_eq!(
            unsafe {
                (&*capture.storage.get())
                    .header
                    .cons
                    .load(Ordering::Acquire)
            },
            0
        );
        unsafe {
            (&mut *capture.storage.get()).header.flags = 1;
        }
        assert!(!capture.drain_one(|_| panic!("corrupt record")));
        assert_eq!(capture.loss_count(), 1);
    }
}
