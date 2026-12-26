//! A byte stream with attached capability records, laid out in memory that two
//! processes map at the same time (shared-page ring + doorbell, the transport
//! that replaces the Kernel's AF_UNIX for libOS peers).
//!
//! One region carries one direction. The creator formats it, the peer attaches
//! to it, and each side derives the layout from the mapping length it holds
//! itself: nothing in the shared header is trusted for addressing. A peer that
//! corrupts the indices or the records poisons this ring (`Error::IOError`) but
//! cannot steer a copy outside the mapping.
//!
//! Capability records follow the AF_UNIX stream rule for `SCM_RIGHTS`: they
//! belong to the first byte of the send that carried them, and a receive never
//! crosses the start of a segment that carries records, so the records arrive
//! with that segment's first byte.
//!
//! The ring never signals by itself. `send` reports whether the consumer asked
//! to be woken, and `recv` whether the producer did; the caller rings the
//! doorbell it holds for the peer (an EventTx the peer created).

use core::mem::size_of;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, Ordering, fence};

use crate::{Error, Result};

pub const SHARED_RING_MAGIC_V1: u32 = 0x4b53_5231;
pub const SHARED_RING_VERSION_V1: u32 = 1;
pub const SHARED_RING_CAP_SLOTS_V1: u32 = 64;
pub const SHARED_RING_MIN_DATA_V1: u32 = 4096;
pub const SHARED_RING_MAX_DATA_V1: u32 = 1 << 30;

const HEADER_BYTES: usize = 64;
const CAP_RECORD_BYTES: usize = 32;
const POISONED: u32 = 1;

#[repr(C)]
pub struct SharedRingHeaderV1 {
    magic: u32,
    version: u32,
    data_capacity: u32,
    cap_slots: u32,
    data_head: AtomicU32,
    data_tail: AtomicU32,
    cap_head: AtomicU32,
    cap_tail: AtomicU32,
    producer_closed: AtomicU32,
    consumer_closed: AtomicU32,
    consumer_waiting: AtomicU32,
    producer_waiting: AtomicU32,
    poisoned: AtomicU32,
    reserved: [u32; 3],
}

const _: () = assert!(size_of::<SharedRingHeaderV1>() == HEADER_BYTES);
const _: () = assert!(size_of::<SharedRingCapRecordV1>() == CAP_RECORD_BYTES);

/// One capability passed with the stream. `kind` and `extent` describe what the
/// sender passed (for a memfd: its page capability and its length); the ring
/// does not interpret them.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharedRingCapRecordV1 {
    pub stream_pos: u32,
    pub kind: u32,
    pub res_id: u32,
    pub rights: u32,
    pub mac: u64,
    pub extent: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedRingLayoutV1 {
    pub data_capacity: u32,
    pub cap_slots: u32,
    caps_offset: usize,
    data_offset: usize,
}

impl SharedRingLayoutV1 {
    /// The layout both sides derive from the length of their own mapping.
    pub fn for_mapping_len(len: usize) -> Option<Self> {
        let caps_offset = HEADER_BYTES;
        let data_offset = caps_offset + SHARED_RING_CAP_SLOTS_V1 as usize * CAP_RECORD_BYTES;
        let room = len.checked_sub(data_offset)?;
        if room < SHARED_RING_MIN_DATA_V1 as usize {
            return None;
        }
        let room = room.min(SHARED_RING_MAX_DATA_V1 as usize);
        let data_capacity = 1u32 << (usize::BITS - 1 - room.leading_zeros());
        Some(Self {
            data_capacity,
            cap_slots: SHARED_RING_CAP_SLOTS_V1,
            caps_offset,
            data_offset,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharedRingSendV1 {
    pub written: usize,
    pub wake_consumer: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SharedRingRecvV1 {
    pub read: usize,
    pub caps: usize,
    /// Records of this segment that did not fit in `caps_out`; they are
    /// consumed, as Linux closes the descriptors that `MSG_CTRUNC` drops.
    pub caps_truncated: usize,
    pub wake_producer: bool,
}

/// One side's view of a shared region. The region must stay mapped readable
/// and writable while this value exists.
pub struct SharedRingV1 {
    base: NonNull<u8>,
    layout: SharedRingLayoutV1,
}

// The region is shared memory accessed through atomics and volatile copies;
// moving the view between threads does not change who may touch it.
unsafe impl Send for SharedRingV1 {}

impl SharedRingV1 {
    /// Formats a region the caller just allocated and has not shared yet.
    ///
    /// # Safety
    /// `base..base + len` must be mapped readable and writable, 8-byte aligned,
    /// and stay mapped for the life of the returned value.
    pub unsafe fn format(base: *mut u8, len: usize) -> Result<Self> {
        let ring = unsafe { Self::view(base, len)? };
        let header = base.cast::<SharedRingHeaderV1>();
        unsafe {
            core::ptr::write_bytes(base, 0, ring.layout.data_offset);
            (*header).magic = SHARED_RING_MAGIC_V1;
            (*header).version = SHARED_RING_VERSION_V1;
            (*header).data_capacity = ring.layout.data_capacity;
            (*header).cap_slots = ring.layout.cap_slots;
        }
        fence(Ordering::Release);
        Ok(ring)
    }

    /// Attaches to a region a peer formatted. The peer's header must agree with
    /// the layout derived from this side's own mapping length.
    ///
    /// # Safety
    /// Same as [`SharedRingV1::format`].
    pub unsafe fn attach(base: *mut u8, len: usize) -> Result<Self> {
        let ring = unsafe { Self::view(base, len)? };
        fence(Ordering::Acquire);
        let header = base.cast::<SharedRingHeaderV1>();
        let (magic, version, capacity, slots) = unsafe {
            (
                core::ptr::read_volatile(&(*header).magic),
                core::ptr::read_volatile(&(*header).version),
                core::ptr::read_volatile(&(*header).data_capacity),
                core::ptr::read_volatile(&(*header).cap_slots),
            )
        };
        if magic != SHARED_RING_MAGIC_V1
            || version != SHARED_RING_VERSION_V1
            || capacity != ring.layout.data_capacity
            || slots != ring.layout.cap_slots
        {
            return Err(Error::InvalidArgument);
        }
        Ok(ring)
    }

    unsafe fn view(base: *mut u8, len: usize) -> Result<Self> {
        let base = NonNull::new(base).ok_or(Error::InvalidArgument)?;
        if base.as_ptr() as usize % 8 != 0 {
            return Err(Error::InvalidArgument);
        }
        let layout = SharedRingLayoutV1::for_mapping_len(len).ok_or(Error::InvalidArgument)?;
        Ok(Self { base, layout })
    }

    pub fn layout(&self) -> SharedRingLayoutV1 {
        self.layout
    }

    fn header(&self) -> &SharedRingHeaderV1 {
        unsafe { &*self.base.as_ptr().cast::<SharedRingHeaderV1>() }
    }

    fn data(&self) -> *mut u8 {
        unsafe { self.base.as_ptr().add(self.layout.data_offset) }
    }

    fn cap_slot(&self, index: u32) -> *mut SharedRingCapRecordV1 {
        let slot = (index % self.layout.cap_slots) as usize;
        unsafe {
            self.base
                .as_ptr()
                .add(self.layout.caps_offset + slot * CAP_RECORD_BYTES)
                .cast::<SharedRingCapRecordV1>()
        }
    }

    fn poison(&self) -> Error {
        self.header().poisoned.store(POISONED, Ordering::Release);
        Error::IOError
    }

    pub fn is_poisoned(&self) -> bool {
        self.header().poisoned.load(Ordering::Acquire) != 0
    }

    /// Head and tail of the byte stream, refused when the fill exceeds the
    /// capacity this side derived.
    fn data_indices(&self) -> Result<(u32, u32)> {
        if self.is_poisoned() {
            return Err(Error::IOError);
        }
        let head = self.header().data_head.load(Ordering::Acquire);
        let tail = self.header().data_tail.load(Ordering::Acquire);
        if tail.wrapping_sub(head) > self.layout.data_capacity {
            return Err(self.poison());
        }
        Ok((head, tail))
    }

    fn cap_indices(&self) -> Result<(u32, u32)> {
        let head = self.header().cap_head.load(Ordering::Acquire);
        let tail = self.header().cap_tail.load(Ordering::Acquire);
        if tail.wrapping_sub(head) > self.layout.cap_slots {
            return Err(self.poison());
        }
        Ok((head, tail))
    }

    pub fn readable_len(&self) -> Result<usize> {
        let (head, tail) = self.data_indices()?;
        Ok(tail.wrapping_sub(head) as usize)
    }

    pub fn writable_len(&self) -> Result<usize> {
        let (head, tail) = self.data_indices()?;
        Ok((self.layout.data_capacity - tail.wrapping_sub(head)) as usize)
    }

    pub fn close_producer(&self) {
        self.header().producer_closed.store(1, Ordering::Release);
    }

    pub fn close_consumer(&self) {
        self.header().consumer_closed.store(1, Ordering::Release);
    }

    pub fn producer_closed(&self) -> bool {
        self.header().producer_closed.load(Ordering::Acquire) != 0
    }

    pub fn consumer_closed(&self) -> bool {
        self.header().consumer_closed.load(Ordering::Acquire) != 0
    }

    /// Producer side. Copies as many bytes as fit; `caps` attach to the first
    /// byte and need at least one byte to ride on, as `SCM_RIGHTS` does.
    pub fn send(&self, bytes: &[u8], caps: &[SharedRingCapRecordV1]) -> Result<SharedRingSendV1> {
        if self.consumer_closed() {
            return Err(Error::InvalidArgument);
        }
        if bytes.is_empty() {
            return if caps.is_empty() {
                Ok(SharedRingSendV1::default())
            } else {
                Err(Error::InvalidArgument)
            };
        }
        let (head, tail) = self.data_indices()?;
        let free = self.layout.data_capacity - tail.wrapping_sub(head);
        if free == 0 {
            return Err(Error::WouldBlock);
        }
        let (cap_head, cap_tail) = self.cap_indices()?;
        if caps.len() > (self.layout.cap_slots - cap_tail.wrapping_sub(cap_head)) as usize {
            return Err(Error::WouldBlock);
        }
        let n = bytes.len().min(free as usize);
        self.copy_in(tail, &bytes[..n]);
        for (i, record) in caps.iter().enumerate() {
            let record = SharedRingCapRecordV1 {
                stream_pos: tail,
                ..*record
            };
            unsafe {
                core::ptr::write_volatile(self.cap_slot(cap_tail.wrapping_add(i as u32)), record)
            };
        }
        // Records become visible before the bytes they ride on.
        self.header()
            .cap_tail
            .store(cap_tail.wrapping_add(caps.len() as u32), Ordering::Release);
        self.header()
            .data_tail
            .store(tail.wrapping_add(n as u32), Ordering::Release);
        fence(Ordering::SeqCst);
        let wake_consumer = self.header().consumer_waiting.swap(0, Ordering::SeqCst) != 0;
        Ok(SharedRingSendV1 {
            written: n,
            wake_consumer,
        })
    }

    /// Consumer side. Returns the bytes up to the next segment that carries
    /// records; when the read starts at such a segment, its records come too.
    pub fn recv(
        &self,
        out: &mut [u8],
        caps_out: &mut [SharedRingCapRecordV1],
    ) -> Result<SharedRingRecvV1> {
        let (head, tail) = self.data_indices()?;
        let fill = tail.wrapping_sub(head);
        if fill == 0 || out.is_empty() {
            return Ok(SharedRingRecvV1::default());
        }
        let (mut cap_head, cap_tail) = self.cap_indices()?;
        let mut result = SharedRingRecvV1::default();
        let mut limit = fill;
        while cap_head != cap_tail {
            let record = unsafe { core::ptr::read_volatile(self.cap_slot(cap_head)) };
            let distance = record.stream_pos.wrapping_sub(head);
            if distance > self.layout.data_capacity {
                return Err(self.poison());
            }
            if distance != 0 {
                limit = limit.min(distance);
                break;
            }
            if result.caps < caps_out.len() {
                caps_out[result.caps] = record;
                result.caps += 1;
            } else {
                result.caps_truncated += 1;
            }
            cap_head = cap_head.wrapping_add(1);
        }
        let n = out.len().min(limit as usize);
        self.copy_out(head, &mut out[..n]);
        result.read = n;
        self.header().cap_head.store(cap_head, Ordering::Release);
        self.header()
            .data_head
            .store(head.wrapping_add(n as u32), Ordering::Release);
        fence(Ordering::SeqCst);
        result.wake_producer = self.header().producer_waiting.swap(0, Ordering::SeqCst) != 0;
        Ok(result)
    }

    /// Consumer side, before sleeping on its doorbell. Returns true when bytes
    /// arrived meanwhile (or the producer closed), so the caller must not sleep.
    pub fn prepare_consumer_wait(&self) -> Result<bool> {
        self.header().consumer_waiting.store(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let (head, tail) = self.data_indices()?;
        Ok(tail != head || self.producer_closed())
    }

    /// Producer side, before sleeping until space frees up.
    pub fn prepare_producer_wait(&self) -> Result<bool> {
        self.header().producer_waiting.store(1, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let (head, tail) = self.data_indices()?;
        Ok(tail.wrapping_sub(head) < self.layout.data_capacity || self.consumer_closed())
    }

    fn copy_in(&self, pos: u32, bytes: &[u8]) {
        let mask = self.layout.data_capacity - 1;
        let start = (pos & mask) as usize;
        let first = bytes.len().min(self.layout.data_capacity as usize - start);
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), self.data().add(start), first);
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(first),
                self.data(),
                bytes.len() - first,
            );
        }
    }

    fn copy_out(&self, pos: u32, out: &mut [u8]) {
        let mask = self.layout.data_capacity - 1;
        let start = (pos & mask) as usize;
        let first = out.len().min(self.layout.data_capacity as usize - start);
        unsafe {
            core::ptr::copy_nonoverlapping(self.data().add(start), out.as_mut_ptr(), first);
            core::ptr::copy_nonoverlapping(
                self.data(),
                out.as_mut_ptr().add(first),
                out.len() - first,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    const LEN: usize = 16384;

    fn region() -> Vec<u64> {
        vec![0u64; LEN / 8]
    }

    fn pair(mem: &mut [u64]) -> (SharedRingV1, SharedRingV1) {
        let base = mem.as_mut_ptr().cast::<u8>();
        let producer = unsafe { SharedRingV1::format(base, LEN) }.expect("format");
        let consumer = unsafe { SharedRingV1::attach(base, LEN) }.expect("attach");
        (producer, consumer)
    }

    fn cap(res_id: u32) -> SharedRingCapRecordV1 {
        SharedRingCapRecordV1 {
            stream_pos: 0,
            kind: 1,
            res_id,
            rights: 3,
            mac: 0x55,
            extent: 4096,
        }
    }

    fn header(mem: &mut [u64]) -> *mut SharedRingHeaderV1 {
        mem.as_mut_ptr().cast::<SharedRingHeaderV1>()
    }

    #[test]
    fn layout_comes_from_the_local_mapping_length() {
        let layout = SharedRingLayoutV1::for_mapping_len(LEN).unwrap();
        assert_eq!(layout.data_capacity, 8192);
        assert_eq!(layout.cap_slots, SHARED_RING_CAP_SLOTS_V1);
        assert!(SharedRingLayoutV1::for_mapping_len(HEADER_BYTES + 64 * 32 + 4095).is_none());
        let mut mem = region();
        let base = mem.as_mut_ptr().cast::<u8>();
        unsafe { SharedRingV1::format(base, LEN) }.unwrap();
        // A peer that maps a different length derives a different capacity and is refused.
        assert_eq!(
            unsafe { SharedRingV1::attach(base, LEN / 2) }.err(),
            Some(Error::InvalidArgument)
        );
    }

    #[test]
    fn bytes_wrap_around_and_keep_order() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        let mut out = [0u8; 5000];
        let block: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        for round in 0..5 {
            let sent = producer.send(&block, &[]).unwrap();
            assert_eq!(sent.written, 5000, "round {round}");
            let got = consumer.recv(&mut out, &mut []).unwrap();
            assert_eq!(got.read, 5000);
            assert_eq!(&out[..], &block[..]);
        }
        assert_eq!(consumer.readable_len().unwrap(), 0);
    }

    #[test]
    fn full_ring_refuses_and_partial_write_reports_count() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        let big = vec![7u8; 9000];
        assert_eq!(producer.send(&big, &[]).unwrap().written, 8192);
        assert_eq!(producer.send(&big, &[]).err(), Some(Error::WouldBlock));
        let mut out = vec![0u8; 100];
        assert_eq!(consumer.recv(&mut out, &mut []).unwrap().read, 100);
        assert_eq!(producer.send(&big, &[]).unwrap().written, 100);
    }

    #[test]
    fn records_arrive_with_the_first_byte_of_their_segment() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        producer.send(b"plain", &[]).unwrap();
        producer.send(b"pool", &[cap(11), cap(12)]).unwrap();
        producer.send(b"tail", &[]).unwrap();
        let mut out = [0u8; 64];
        let mut caps = [SharedRingCapRecordV1::default(); 4];
        let first = consumer.recv(&mut out, &mut caps).unwrap();
        assert_eq!((&out[..first.read], first.caps), (&b"plain"[..], 0));
        let second = consumer.recv(&mut out, &mut caps).unwrap();
        assert_eq!(&out[..second.read], b"pooltail");
        assert_eq!(second.caps, 2);
        assert_eq!(caps[0].res_id, 11);
        assert_eq!(caps[1].res_id, 12);
        assert_eq!(caps[0].stream_pos, 5);
    }

    #[test]
    fn records_need_a_byte_and_a_free_slot() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        assert_eq!(
            producer.send(&[], &[cap(1)]).err(),
            Some(Error::InvalidArgument)
        );
        let many = vec![cap(2); SHARED_RING_CAP_SLOTS_V1 as usize];
        producer.send(b"a", &many).unwrap();
        assert_eq!(
            producer.send(b"b", &[cap(3)]).err(),
            Some(Error::WouldBlock)
        );
        let mut out = [0u8; 4];
        let mut caps = [SharedRingCapRecordV1::default(); 2];
        let got = consumer.recv(&mut out, &mut caps).unwrap();
        assert_eq!((got.read, got.caps, got.caps_truncated), (1, 2, 62));
        producer.send(b"b", &[cap(3)]).unwrap();
    }

    #[test]
    fn corrupt_indices_poison_instead_of_reaching_outside() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        producer.send(b"hello", &[]).unwrap();
        unsafe {
            (*header(&mut mem))
                .data_tail
                .store(0x4000_0000, Ordering::Release)
        };
        let mut out = [0u8; 8];
        assert_eq!(consumer.recv(&mut out, &mut []).err(), Some(Error::IOError));
        assert!(consumer.is_poisoned());
        assert_eq!(producer.send(b"x", &[]).err(), Some(Error::IOError));
    }

    #[test]
    fn corrupt_record_position_poisons() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        producer.send(b"data", &[cap(9)]).unwrap();
        let slot = unsafe {
            mem.as_mut_ptr()
                .cast::<u8>()
                .add(HEADER_BYTES)
                .cast::<SharedRingCapRecordV1>()
        };
        unsafe { (*slot).stream_pos = 0x8000_0000 };
        let mut out = [0u8; 8];
        let mut caps = [SharedRingCapRecordV1::default(); 1];
        assert_eq!(
            consumer.recv(&mut out, &mut caps).err(),
            Some(Error::IOError)
        );
    }

    #[test]
    fn wake_requests_are_reported_once() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        assert!(!consumer.prepare_consumer_wait().unwrap());
        assert!(producer.send(b"x", &[]).unwrap().wake_consumer);
        assert!(!producer.send(b"y", &[]).unwrap().wake_consumer);
        assert!(consumer.prepare_consumer_wait().unwrap());
        let filler = vec![0u8; 8190];
        producer.send(&filler, &[]).unwrap();
        assert!(!producer.prepare_producer_wait().unwrap());
        let mut out = [0u8; 16];
        assert!(consumer.recv(&mut out, &mut []).unwrap().wake_producer);
    }

    #[test]
    fn closing_either_side_is_visible_to_the_other() {
        let mut mem = region();
        let (producer, consumer) = pair(&mut mem);
        producer.send(b"last", &[]).unwrap();
        producer.close_producer();
        assert!(consumer.producer_closed());
        assert!(consumer.prepare_consumer_wait().unwrap());
        consumer.close_consumer();
        assert_eq!(
            producer.send(b"more", &[]).err(),
            Some(Error::InvalidArgument)
        );
    }
}
