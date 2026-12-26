//! Deferred PL011 output after the boot core has enabled ordinary memory.
//! Callers mask local IRQ/FIQ through each bounded write or drain. No caller
//! formats text or reads user memory while it owns the FIFO.
use crate::sync::{Mutex, MutexGuard};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub(super) trait Device {
    fn put(&mut self, byte: u8) -> bool;
}

struct Queue<const N: usize> {
    bytes: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Queue<N> {
    /// The caller reserves room for the complete record before either copy.
    fn append(&mut self, bytes: &[u8]) {
        let tail = (self.head + self.len) % N;
        let first = bytes.len().min(N - tail);
        self.bytes[tail..tail + first].copy_from_slice(&bytes[..first]);
        self.bytes[..bytes.len() - first].copy_from_slice(&bytes[first..]);
        self.len += bytes.len();
    }

    fn drain(&mut self, limit: usize, device: &mut impl Device) -> usize {
        let mut written = 0;
        while self.len != 0 && written < limit && device.put(self.bytes[self.head]) {
            self.head = (self.head + 1) % N;
            self.len -= 1;
            written += 1;
        }
        written
    }
}

pub(super) struct Transmit<const N: usize> {
    queue: Mutex<Queue<N>>,
    deferred: AtomicBool,
    stopping: AtomicBool,
    pending: AtomicUsize,
    // New fallback bytes which could not be accepted during a stuck-device
    // condition or a terminal reentry. Previously accepted bytes stay in FIFO.
    unaccepted: AtomicUsize,
}

impl<const N: usize> Transmit<N> {
    pub(super) const fn new() -> Self {
        assert!(N > 0);
        Self {
            queue: Mutex::new(Queue {
                bytes: [0; N],
                head: 0,
                len: 0,
            }),
            deferred: AtomicBool::new(false),
            stopping: AtomicBool::new(false),
            pending: AtomicUsize::new(0),
            unaccepted: AtomicUsize::new(0),
        }
    }

    pub(super) fn defer(&self) {
        self.deferred.store(true, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn unaccepted(&self) -> usize {
        self.unaccepted.load(Ordering::Relaxed)
    }

    pub(super) fn pending(&self) -> usize {
        self.pending.load(Ordering::Acquire)
    }

    fn acquire_writer(&self) -> Option<MutexGuard<'_, Queue<N>>> {
        loop {
            if let Some(queue) = self.queue.try_lock() {
                return Some(queue);
            }
            // A terminal callback may have interrupted its very own owner.
            // Its structured stop record was published before this point.
            if self.stopping.load(Ordering::Acquire) {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    /// Submit one already-copied, single-line write without a device drain
    /// under the mask. On refusal the ordinary bounded writer owns all bytes.
    pub(super) fn try_line<D: Device>(&self, body: &[u8], open: impl Fn() -> D) -> bool {
        if !self.deferred.load(Ordering::Acquire) || body.len() >= 4096 {
            return false;
        }
        let Some(mut queue) = self.acquire_writer() else {
            return false;
        };
        let fits = body.len() + 2 <= N - queue.len;
        if fits {
            queue.append(body);
            queue.append(b"\r\n");
        }
        self.finish(queue, open);
        fits
    }

    pub(super) fn write<D: Device>(&self, bytes: &[u8], open: impl Fn() -> D) {
        let Some(mut queue) = self.acquire_writer() else {
            self.unaccepted.fetch_add(bytes.len(), Ordering::Relaxed);
            return;
        };
        let mut device = open();
        for (i, &byte) in bytes.iter().enumerate() {
            if queue.len == N && queue.drain(1, &mut device) == 0 {
                self.unaccepted
                    .fetch_add(bytes.len() - i, Ordering::Relaxed);
                break;
            }
            let tail = (queue.head + queue.len) % N;
            queue.bytes[tail] = byte;
            queue.len += 1;
        }
        if !self.deferred.load(Ordering::Acquire) || self.stopping.load(Ordering::Acquire) {
            queue.drain(usize::MAX, &mut device);
        }
        drop(device);
        self.finish(queue, open);
    }

    pub(super) fn drain<D: Device>(&self, limit: usize, open: impl Fn() -> D) -> usize {
        let Some(mut queue) = self.queue.try_lock() else {
            return 0;
        };
        let mut device = open();
        let count = queue.drain(limit, &mut device);
        drop(device);
        self.finish(queue, open);
        count
    }

    pub(super) fn stop<D: Device>(&self, open: impl Fn() -> D) {
        self.stopping.swap(true, Ordering::AcqRel);
        self.try_flush(open);
    }

    fn finish<D: Device>(&self, queue: MutexGuard<'_, Queue<N>>, open: impl Fn() -> D) {
        self.pending.store(queue.len, Ordering::Release);
        drop(queue);
        // Both sides perform an RMW on the same flag. If stop wins this
        // ordering, the outgoing owner flushes. Otherwise stop acquires the
        // unlock above and can flush itself, or hands off to the next owner.
        if self.stopping.fetch_or(false, Ordering::AcqRel) && self.pending() != 0 {
            self.try_flush(open);
        }
    }

    fn try_flush<D: Device>(&self, open: impl Fn() -> D) {
        if let Some(mut queue) = self.queue.try_lock() {
            queue.drain(usize::MAX, &mut open());
            self.pending.store(queue.len, Ordering::Release);
        }
    }
}
