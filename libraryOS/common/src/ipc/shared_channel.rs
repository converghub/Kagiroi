//! One connection over two shared rings: what a libOS shows as one AF_UNIX
//! stream socket, and what DisplayOS reads as one Wayland client.
//!
//! The creator formats both regions and keeps the first as its sending ring;
//! the peer attaches with the regions swapped. Each side holds a doorbell for
//! the other (an EventTx the other created) and rings it only when the other
//! said it is about to sleep (`SharedRingV1` reports that). Nothing passes
//! through the Kernel except the doorbell.
//!
//! Stream semantics follow AF_UNIX: a receive on an empty channel blocks
//! (`WouldBlock`) until the peer sends or shuts its sending side, then reads
//! end of stream (`Ok` with 0 bytes); a send after the peer stopped receiving
//! fails (`InvalidArgument`, the libOS maps it to EPIPE); capability records
//! arrive with the first byte of the send that carried them.

use super::shared_ring::{SharedRingCapRecordV1, SharedRingV1};
use crate::{Error, Result};

pub use abi::spawn::{
    WAYLAND_CHANNEL_CHILD_UVA_V1, WAYLAND_CHANNEL_PAGES_V1, WAYLAND_CHANNEL_POOL_PAGE_V1,
    WAYLAND_CHANNEL_RECORD_POOL_V1, WAYLAND_CHANNEL_RING_BYTES_V1,
};

/// The peer's doorbell. Ringing it wakes the peer if it waits on it.
pub trait DoorbellV1 {
    fn ring(&self) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelRecvV1 {
    pub read: usize,
    pub caps: usize,
    pub caps_truncated: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChannelReadinessV1 {
    /// Bytes are waiting, or the peer shut its sending side (end of stream).
    pub readable: bool,
    /// There is room to send.
    pub writable: bool,
    /// The peer stopped receiving: a send would fail.
    pub peer_gone: bool,
}

pub struct SharedChannelV1<D: DoorbellV1> {
    tx: SharedRingV1,
    rx: SharedRingV1,
    peer: D,
}

impl<D: DoorbellV1> SharedChannelV1<D> {
    /// The creator's side: formats both regions; it sends on the first.
    ///
    /// # Safety
    /// Both regions must stay mapped readable and writable, 8-byte aligned,
    /// for the life of the channel, and must not overlap.
    pub unsafe fn create(
        first: (*mut u8, usize),
        second: (*mut u8, usize),
        peer: D,
    ) -> Result<Self> {
        let tx = unsafe { SharedRingV1::format(first.0, first.1)? };
        let rx = unsafe { SharedRingV1::format(second.0, second.1)? };
        Ok(Self { tx, rx, peer })
    }

    /// The peer's side: attaches to regions the creator formatted, in the
    /// creator's order (it receives on the first, sends on the second).
    ///
    /// # Safety
    /// Same as [`SharedChannelV1::create`].
    pub unsafe fn attach(
        first: (*mut u8, usize),
        second: (*mut u8, usize),
        peer: D,
    ) -> Result<Self> {
        let rx = unsafe { SharedRingV1::attach(first.0, first.1)? };
        let tx = unsafe { SharedRingV1::attach(second.0, second.1)? };
        Ok(Self { tx, rx, peer })
    }

    /// The child's side of the Wayland channel its creator mapped, before it
    /// ran, at `WAYLAND_CHANNEL_CHILD_UVA_V1` (`WAYLAND_SESSION_FLAG_CHANNEL_V1`).
    ///
    /// # Safety
    /// The creator mapped the channel pages there; the caller checked that the
    /// first page is readable.
    pub unsafe fn attach_child_wayland_v1(peer: D) -> Result<Self> {
        let base = usize::try_from(WAYLAND_CHANNEL_CHILD_UVA_V1)
            .map_err(|_| Error::InvalidArgument)? as *mut u8;
        let ring = WAYLAND_CHANNEL_RING_BYTES_V1;
        unsafe { Self::attach((base, ring), (base.add(ring), ring), peer) }
    }

    /// Sends as many bytes as fit; `caps` ride on the first byte.
    pub fn send(&self, bytes: &[u8], caps: &[SharedRingCapRecordV1]) -> Result<usize> {
        let sent = self.tx.send(bytes, caps)?;
        if sent.wake_consumer {
            self.peer.ring()?;
        }
        Ok(sent.written)
    }

    pub fn recv(
        &self,
        out: &mut [u8],
        caps_out: &mut [SharedRingCapRecordV1],
    ) -> Result<ChannelRecvV1> {
        if out.is_empty() {
            return Ok(ChannelRecvV1::default());
        }
        let got = self.rx.recv(out, caps_out)?;
        if got.wake_producer {
            self.peer.ring()?;
        }
        if got.read == 0 {
            // Checked after the ring was found empty: bytes sent before the
            // shutdown are always read first.
            return if self.rx.producer_closed() && self.rx.readable_len()? == 0 {
                Ok(ChannelRecvV1::default())
            } else {
                Err(Error::WouldBlock)
            };
        }
        Ok(ChannelRecvV1 {
            read: got.read,
            caps: got.caps,
            caps_truncated: got.caps_truncated,
        })
    }

    pub fn readiness(&self) -> Result<ChannelReadinessV1> {
        Ok(ChannelReadinessV1 {
            readable: self.rx.readable_len()? != 0 || self.rx.producer_closed(),
            writable: self.tx.writable_len()? != 0 && !self.tx.consumer_closed(),
            peer_gone: self.tx.consumer_closed(),
        })
    }

    /// Call before sleeping on this side's own doorbell. Returns true when the
    /// channel became readable meanwhile, so the caller must not sleep.
    pub fn prepare_read_wait(&self) -> Result<bool> {
        self.rx.prepare_consumer_wait()
    }

    /// Call before sleeping until there is room to send.
    pub fn prepare_write_wait(&self) -> Result<bool> {
        self.tx.prepare_producer_wait()
    }

    /// Shuts both directions (close(2) on the socket) and wakes the peer.
    pub fn shutdown(&self) -> Result<()> {
        self.tx.close_producer();
        self.rx.close_consumer();
        self.peer.ring()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::vec;
    use std::vec::Vec;

    const LEN: usize = 16384;

    #[derive(Clone, Default)]
    struct Bell(Rc<Cell<u32>>);

    impl DoorbellV1 for Bell {
        fn ring(&self) -> Result<()> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }

    struct Pair {
        _first: Vec<u64>,
        _second: Vec<u64>,
        creator: SharedChannelV1<Bell>,
        peer: SharedChannelV1<Bell>,
        rings_to_peer: Rc<Cell<u32>>,
        rings_to_creator: Rc<Cell<u32>>,
    }

    fn pair() -> Pair {
        let mut first = vec![0u64; LEN / 8];
        let mut second = vec![0u64; LEN / 8];
        let a = (first.as_mut_ptr().cast::<u8>(), LEN);
        let b = (second.as_mut_ptr().cast::<u8>(), LEN);
        let to_peer = Bell::default();
        let to_creator = Bell::default();
        let creator = unsafe { SharedChannelV1::create(a, b, to_peer.clone()) }.unwrap();
        let peer = unsafe { SharedChannelV1::attach(a, b, to_creator.clone()) }.unwrap();
        Pair {
            _first: first,
            _second: second,
            creator,
            peer,
            rings_to_peer: to_peer.0,
            rings_to_creator: to_creator.0,
        }
    }

    fn cap(res_id: u32) -> SharedRingCapRecordV1 {
        SharedRingCapRecordV1 {
            kind: 1,
            res_id,
            rights: 3,
            mac: 7,
            extent: 4096,
            ..Default::default()
        }
    }

    #[test]
    fn both_directions_carry_bytes_and_capabilities() {
        let p = pair();
        assert_eq!(p.creator.send(b"wl_display", &[]).unwrap(), 10);
        let mut out = [0u8; 32];
        let mut caps = [SharedRingCapRecordV1::default(); 2];
        let got = p.peer.recv(&mut out, &mut caps).unwrap();
        assert_eq!(&out[..got.read], b"wl_display");
        assert_eq!(p.peer.send(b"create_pool", &[cap(41)]).unwrap(), 11);
        let got = p.creator.recv(&mut out, &mut caps).unwrap();
        assert_eq!((&out[..got.read], got.caps), (&b"create_pool"[..], 1));
        assert_eq!(caps[0].res_id, 41);
    }

    #[test]
    fn empty_channel_blocks_until_data_or_end_of_stream() {
        let p = pair();
        let mut out = [0u8; 8];
        assert_eq!(
            p.peer.recv(&mut out, &mut []).err(),
            Some(Error::WouldBlock)
        );
        p.creator.send(b"last", &[]).unwrap();
        p.creator.shutdown().unwrap();
        // Bytes sent before the shutdown come first, then end of stream.
        assert_eq!(p.peer.recv(&mut out, &mut []).unwrap().read, 4);
        assert_eq!(
            p.peer.recv(&mut out, &mut []).unwrap(),
            ChannelRecvV1::default()
        );
        assert!(p.peer.readiness().unwrap().readable);
    }

    #[test]
    fn sending_to_a_peer_that_stopped_receiving_fails() {
        let p = pair();
        p.peer.shutdown().unwrap();
        assert!(p.creator.readiness().unwrap().peer_gone);
        assert_eq!(
            p.creator.send(b"x", &[]).err(),
            Some(Error::InvalidArgument)
        );
    }

    #[test]
    fn the_peer_is_woken_only_when_it_waits() {
        let p = pair();
        p.creator.send(b"a", &[]).unwrap();
        assert_eq!(p.rings_to_peer.get(), 0);
        let mut out = [0u8; 4];
        p.peer.recv(&mut out, &mut []).unwrap();
        assert!(!p.peer.prepare_read_wait().unwrap());
        p.creator.send(b"b", &[]).unwrap();
        assert_eq!(p.rings_to_peer.get(), 1);
        p.creator.send(b"c", &[]).unwrap();
        assert_eq!(p.rings_to_peer.get(), 1);
        assert_eq!(p.rings_to_creator.get(), 0);
    }

    #[test]
    fn a_full_channel_reports_no_room_until_the_peer_reads() {
        let p = pair();
        let big = vec![1u8; 9000];
        assert_eq!(p.creator.send(&big, &[]).unwrap(), 8192);
        assert!(!p.creator.readiness().unwrap().writable);
        assert_eq!(p.creator.send(&big, &[]).err(), Some(Error::WouldBlock));
        assert!(!p.creator.prepare_write_wait().unwrap());
        let mut out = vec![0u8; 4096];
        p.peer.recv(&mut out, &mut []).unwrap();
        assert_eq!(p.rings_to_creator.get(), 1);
        assert!(p.creator.readiness().unwrap().writable);
    }
}
