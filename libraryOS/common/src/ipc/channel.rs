//! The Kernel's channels for a native service (`abi::channel`, stages U-0 to
//! U-4) and the arming of its ends (`abi::poll_arm`).
//!
//! A channel is two ends, each with a bounded byte queue and a queue of
//! records (bytes with the Kernel table objects and the sender's stamp sent
//! with them), the rights `SEND` and `RECV`, its holders and the threads
//! armed on it. The Kernel never sleeps in an operation: what cannot move
//! now answers `WouldBlock`, and a service waits for an arming's WaitSet
//! bits (`arm_readable`). Every operation names an end of the caller's own
//! table; the Kernel's names (keys) are opaque bytes.
//!
//! The operations are issued through the service's own native call
//! (`Native`): a native number goes through the Kernel's native entry, never
//! through a Linux-number helper (which refuses numbers above the Linux
//! range). This module keeps no state: the ends are the Kernel's, and what a
//! service makes of them (a Wayland or D-Bus client's socket, a clipboard's
//! pipe) is the service's.
use abi::channel as wire;

/// A native call: the number and its six argument registers; the Kernel's
/// answer (a negative errno, or `-abi::poll_arm::WOULD_BLOCK_V1`).
pub type Native = fn(usize, [usize; 6]) -> isize;

/// Why an operation moved nothing: it would block, or the Kernel's errno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    WouldBlock,
    Errno(isize),
}

/// The channel operations of one service.
#[derive(Clone, Copy)]
pub struct Channels(pub Native);

/// One receive's facts: the bytes taken, the record's facts and the numbers
/// the Kernel installed for its objects.
#[derive(Clone, Copy, Debug)]
pub struct Received<const N: usize> {
    pub count: usize,
    pub info: wire::RecvInfoV1,
    pub numbers: [i32; N],
}

#[repr(C)]
struct Output<const N: usize> {
    info: wire::RecvInfoV1,
    numbers: [i32; N],
}

impl Channels {
    fn call(&self, op: u64, a: [usize; 5]) -> Result<usize, Refused> {
        let ret = (self.0)(
            abi::syscall::SYS_EXO_CHANNEL_V1,
            [op as usize, a[0], a[1], a[2], a[3], a[4]],
        );
        answer(ret)
    }

    /// A channel: capacities of the queues into its ends, `x3` its rights,
    /// close-on-exec and records (`abi::channel::OP_CREATE_V1`), `words` the
    /// ends' descriptor flags words. Its two numbers.
    pub fn create(&self, capacity: [u64; 2], x3: u64, words: u64) -> Result<[i32; 2], Refused> {
        let mut ends = [-1i32; 2];
        self.call(
            wire::OP_CREATE_V1,
            [
                capacity[0] as usize,
                capacity[1] as usize,
                x3 as usize,
                ends.as_mut_ptr() as usize,
                words as usize,
            ],
        )?;
        Ok(ends)
    }

    /// Queue (a prefix of) `bytes` for the peer of `end`, with `objects`
    /// (numbers of the caller's table) as one record; the bytes queued.
    pub fn send(
        &self,
        end: i32,
        bytes: &[u8],
        flags: u64,
        objects: &[i32],
    ) -> Result<usize, Refused> {
        let at = if objects.is_empty() {
            0
        } else {
            objects.as_ptr() as usize
        };
        self.call(
            wire::OP_SEND_V1,
            [
                end as usize,
                bytes.as_ptr() as usize,
                bytes.len(),
                (flags | (objects.len() as u64) << wire::COUNT_SHIFT_V1) as usize,
                at,
            ],
        )
    }

    /// Take up to `out.len()` bytes queued for `end` (never past a record),
    /// with room for `N` objects. Zero bytes outside a record: the queue is
    /// empty and no peer may send (end of file).
    pub fn recv<const N: usize>(
        &self,
        end: i32,
        out: &mut [u8],
        flags: u64,
    ) -> Result<Received<N>, Refused> {
        let mut output = Output {
            info: wire::RecvInfoV1::default(),
            numbers: [-1; N],
        };
        let count = self.call(
            wire::OP_RECV_V1,
            [
                end as usize,
                out.as_mut_ptr() as usize,
                out.len(),
                (flags | (N as u64) << wire::COUNT_SHIFT_V1) as usize,
                (&raw mut output) as usize,
            ],
        )?;
        Ok(Received {
            count,
            info: output.info,
            numbers: output.numbers,
        })
    }

    /// The facts of `end`.
    pub fn query(&self, end: i32) -> Result<wire::QueryV1, Refused> {
        let mut info = wire::QueryV1::default();
        self.call(
            wire::OP_QUERY_V1,
            [
                end as usize,
                (&raw mut info) as usize,
                wire::QUERY_BYTES_V1,
                0,
                0,
            ],
        )?;
        Ok(info)
    }

    /// Keep only the rights `keep` of `end` (a shutdown).
    pub fn narrow(&self, end: i32, keep: u64) -> Result<(), Refused> {
        self.call(wire::OP_NARROW_V1, [end as usize, keep as usize, 0, 0, 0])
            .map(drop)
    }

    /// Put `end` (or with `PUBLISH_PEER_V1` its peer) under `key` with the
    /// rights `x2` names.
    pub fn publish(&self, end: i32, x2: u64, key: &[u8]) -> Result<(), Refused> {
        self.call(
            wire::OP_PUBLISH_V1,
            [
                end as usize,
                x2 as usize,
                key.as_ptr() as usize,
                key.len(),
                0,
            ],
        )
        .map(drop)
    }

    /// Offer a new two-way channel (`request`) to the end `key` names.
    pub fn offer(&self, key: &[u8], request: &wire::OfferV1) -> Result<i32, Refused> {
        self.call(
            wire::OP_OFFER_V1,
            [
                key.as_ptr() as usize,
                key.len(),
                (request as *const wire::OfferV1) as usize,
                wire::OFFER_BYTES_V1,
                0,
            ],
        )
        .map(|n| n as i32)
    }

    /// Enroll the calling thread on `ends` for input: a send to one, a
    /// connection queued on a listener or a hang-up then sets the WaitSet
    /// bits `abi::poll_arm::WAKE_BITS_V1` until the next arming. How many
    /// are ready now (then nothing is enrolled); zero when enrolled.
    pub fn arm_readable(&self, ends: &[i32]) -> Result<usize, Refused> {
        use abi::poll_arm::{ObjectV1, READY_READ_V1};
        const MOST: usize = 64;
        if ends.len() > MOST {
            return Err(Refused::Errno(-abi::errno::EINVAL));
        }
        let mut objects = [ObjectV1::default(); MOST];
        for (object, fd) in objects.iter_mut().zip(ends) {
            *object = ObjectV1 {
                fd: *fd,
                want: READY_READ_V1,
                ready: 0,
            };
        }
        let request = abi::poll_arm::RequestV1 {
            objects: objects.as_mut_ptr() as u64,
            count: ends.len() as u32,
            ..abi::poll_arm::RequestV1::default()
        };
        answer((self.0)(
            abi::syscall::SYS_EXO_POLL_ARM_V1,
            [
                abi::poll_arm::OP_POLL_V1 as usize,
                (&raw const request) as usize,
                abi::poll_arm::REQUEST_BYTES_V1,
                0,
                0,
                0,
            ],
        ))
    }
}

fn answer(ret: isize) -> Result<usize, Refused> {
    match ret {
        r if r >= 0 => Ok(r as usize),
        r if r == -abi::poll_arm::WOULD_BLOCK_V1 => Err(Refused::WouldBlock),
        r => Err(Refused::Errno(r)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    std::thread_local! {
        static CALLS: RefCell<Vec<(usize, [usize; 6])>> = const { RefCell::new(Vec::new()) };
    }

    fn calls() -> Vec<(usize, [usize; 6])> {
        CALLS.with(|c| c.borrow().clone())
    }

    fn record(nr: usize, a: [usize; 6]) -> isize {
        CALLS.with(|c| c.borrow_mut().push((nr, a)));
        match a[0] as u64 {
            wire::OP_SEND_V1 => a[3] as isize,
            wire::OP_RECV_V1 => -abi::poll_arm::WOULD_BLOCK_V1,
            _ => -abi::errno::EINVAL,
        }
    }

    #[test]
    fn operations_are_the_native_channel_number_with_their_registers() {
        let channels = Channels(record);
        assert_eq!(channels.send(5, b"abc", 0, &[7, 8]), Ok(3));
        assert_eq!(
            channels
                .recv::<2>(5, &mut [0; 4], wire::RECV_CLOEXEC_V1)
                .map(|r| r.count),
            Err(Refused::WouldBlock)
        );
        assert_eq!(
            channels.narrow(5, 0),
            Err(Refused::Errno(-abi::errno::EINVAL))
        );
        let calls = calls();
        assert!(
            calls
                .iter()
                .all(|(nr, _)| *nr == abi::syscall::SYS_EXO_CHANNEL_V1)
        );
        let (_, send) = calls[0];
        assert_eq!((send[0] as u64, send[1], send[3]), (wire::OP_SEND_V1, 5, 3));
        assert_eq!(wire::count_v1(send[4] as u64), 2);
        let (_, recv) = calls[1];
        assert_eq!(
            recv[4] as u64 & wire::RECV_CLOEXEC_V1,
            wire::RECV_CLOEXEC_V1
        );
        assert_eq!(wire::count_v1(recv[4] as u64), 2);
        assert_ne!(recv[5], 0);
    }

    #[test]
    fn a_send_without_objects_names_no_object_array() {
        let channels = Channels(record);
        assert_eq!(channels.send(3, b"x", 0, &[]), Ok(1));
        let (_, send) = calls()[0];
        assert_eq!((wire::count_v1(send[4] as u64), send[5]), (0, 0));
        // The Kernel's shape check agrees.
        let x: [u64; 6] = core::array::from_fn(|i| send[i] as u64);
        assert_eq!(wire::check_v1(&x), Ok(()));
    }
}
