//! While a reader trial is active, retain just the fixed public fields
//! actually consumed from the shared ring. The producer's receipt alone
//! cannot supply a missing frame or repair a gap.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
use abi::diagnostic_turn::{Frame, MAX_FRAMES};
use abi::diagnostic_turn::{History, Receipt, Request};
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
use alloc::vec::Vec;

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
struct Samples {
    owner: Request,
    frames: Vec<Frame>,
    invalid: bool,
}
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
impl Samples {
    fn push(&mut self, frame: Frame) {
        if self.invalid {
            return;
        }
        if self.frames.len() >= MAX_FRAMES || !frame.follows(self.frames.last().copied()) {
            self.invalid = true;
            return;
        }
        self.frames.push(frame);
    }
    fn take(&mut self, row: Receipt, prior: History) -> Result<Option<(History, Vec<u8>)>, u64> {
        if self.invalid
            || row.request.job != self.owner.job
            || row.request.nonce != self.owner.nonce
            || !row.valid()
            || row.pid != libos_common::spawn_policy::DIAGNOSTICSOS_PID
        {
            return Err(11);
        }
        let expected = row.start + 1;
        if self.frames.last().is_none_or(|f| f.seq < expected) {
            return Ok(None);
        }
        let begin = prior
            .last
            .map_or(Some(row.start), |f| f.seq.checked_add(1))
            .ok_or(12u64)?;
        let index = self
            .frames
            .iter()
            .position(|s| s.seq == begin)
            .ok_or(12u64)?;
        if index > 0 && prior.last.is_some() {
            return Err(12);
        }
        let end = self
            .frames
            .iter()
            .position(|s| s.seq == expected)
            .ok_or(12u64)?;
        if index >= end {
            return Err(12);
        }
        let mut data = Vec::with_capacity(Receipt::SIZE + (1 + end - index) * Frame::SIZE);
        data.extend_from_slice(&row.encode());
        for frame in &self.frames[index..=end] {
            data.extend_from_slice(&frame.encode());
        }
        let next = row.verify(prior, &data[Receipt::SIZE..]).ok_or(13u64)?;
        self.frames.drain(..=end);
        Ok(Some((next, data)))
    }
}

#[derive(Default)]
pub(super) struct Probe {
    pub(super) pending: Option<Request>,
    prior: Option<Receipt>,
    history: History,
    owner: Option<Request>,
}

impl Probe {
    pub(super) fn finished(&self) -> bool {
        self.pending.is_none()
            && self.owner.is_none()
            && self.prior.is_some_and(|r| {
                r.request.generation == 4
                    && r.valid()
                    && r.pid == libos_common::spawn_policy::DIAGNOSTICSOS_PID
                    && Receipt::checkpoint(r.request, r.after, r.code[1], self.history)
                        == r.checkpoints[1]
                    && self
                        .history
                        .last
                        .is_some_and(|frame| r.start.checked_add(1) == Some(frame.seq))
            })
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod live {
    use super::*;
    use crate::util::sync::Mutex;
    use core::sync::atomic::{AtomicBool, Ordering};
    use libos_common::{
        diagnostic_turn::{Mailbox, sample},
        telemetry_ring as ring,
    };

    static SAMPLES: Mutex<Option<Samples>> = Mutex::new(None);
    static ACTIVE: AtomicBool = AtomicBool::new(false);

    pub(crate) fn received(frame: &ring::TelemetryFrameV2) {
        if ACTIVE.load(Ordering::Acquire)
            && let Some(s) = SAMPLES.lock().as_mut()
        {
            s.push(sample(
                frame,
                frame.seq,
                ring::drops_total(ring::TELEMETRY_RING_BASE_UVA),
            ));
        }
    }
    impl Probe {
        pub(crate) fn begin(&mut self, r: Request) -> Result<(), u64> {
            if !r.follows(self.prior.map(|v| v.request)) || self.pending.is_some() {
                return Err(8);
            }
            // SAFETY: Display owns all five delegated pages. The accessor
            // checks the mapping and the ring header before using the tail.
            let page = unsafe { Mailbox::mapped() }.ok_or(9u64)?;
            if self.owner.is_none() {
                let mut capture = SAMPLES.lock();
                if capture.is_some() {
                    return Err(8);
                }
                self.owner = Some(r);
                *capture = Some(Samples {
                    owner: r,
                    frames: Vec::new(),
                    invalid: false,
                });
                ACTIVE.store(true, Ordering::Release);
            }
            if !page.submit(r) {
                return Err(10);
            }
            self.pending = Some(r);
            Ok(())
        }
        pub(crate) fn poll(&mut self) -> Result<Option<&'static [u8]>, u64> {
            let r = self.pending.ok_or(8u64)?;
            // SAFETY: these are the same process-lifetime mappings as begin.
            let page = unsafe { Mailbox::mapped() }.ok_or(9u64)?;
            let Some(row) = page.response(r) else {
                return Ok(None);
            };
            if self
                .prior
                .is_some_and(|p| row.code != [p.code[1], p.code[0]])
            {
                return Err(11);
            }
            let done = SAMPLES
                .lock()
                .as_mut()
                .ok_or(11u64)?
                .take(row, self.history)?;
            let Some((next, data)) = done else {
                return Ok(None);
            };
            if !crate::trace::klog2::emit_diagnostic_image(&row, &data) {
                return Err(14);
            }
            self.prior = Some(row);
            self.history = next;
            self.pending = None;
            if r.generation == 4 {
                self.detach();
            }
            Ok(Some(b"continue\n"))
        }
        fn detach(&mut self) {
            if let Some(owner) = self.owner.take() {
                let mut slot = SAMPLES.lock();
                if slot.as_ref().is_some_and(|s| s.owner == owner) {
                    ACTIVE.store(false, Ordering::Release);
                    *slot = None;
                }
            }
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.detach();
        }
    }
}
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) use live::received;

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(seq: u64) -> Frame {
        Frame {
            seq,
            ticks: seq * 50,
            drops: 2,
            preempts: seq,
            active: 8,
            returned: 8,
        }
    }
    fn packet() -> Receipt {
        let request = Request {
            generation: 1,
            nonce: *b"0123456789abcdef",
            job: 71,
            storage_seq: 19,
            network_rpc: 43,
        };
        let mut h = History::default();
        h.append(sample(20)).unwrap();
        let a = Receipt::checkpoint(request, 1, [1; 32], h);
        h.append(sample(21)).unwrap();
        let b = Receipt::checkpoint(request, 2, [2; 32], h);
        Receipt {
            request,
            pid: 5,
            start: 20,
            code: [[1; 32], [2; 32]],
            checkpoints: [a, b],
            before: 1,
            after: 2,
        }
    }
    fn new() -> Samples {
        Samples {
            owner: packet().request,
            invalid: false,
            frames: Vec::new(),
        }
    }

    #[test]
    fn success_requires_the_last_consumed_frame_and_no_outstanding_capture() {
        let mut row = packet();
        row.request.generation = 4;
        row.before = 2;
        row.after = 1;
        row.code.swap(0, 1);
        let mut probe = Probe::default();
        probe.prior = Some(row);
        probe.owner = Some(row.request);
        assert!(!probe.finished());
        probe.history.append(sample(row.start)).unwrap();
        probe.history.append(sample(row.start + 1)).unwrap();
        assert!(!probe.finished());
        probe.owner = None;
        assert!(!probe.finished());
        row.checkpoints[1] =
            Receipt::checkpoint(row.request, row.after, row.code[1], probe.history);
        probe.prior = Some(row);
        assert!(probe.finished());
        probe.pending = Some(row.request);
        assert!(!probe.finished());
    }

    #[test]
    fn producer_completion_waits_for_real_input_and_retains_the_next_frame() {
        let mut s = new();
        let mut h = History::default();
        s.push(sample(19));
        s.push(sample(20));
        assert_eq!(s.take(packet(), h), Ok(None));
        s.push(sample(21));
        s.push(sample(22));
        let (seen, bytes) = s.take(packet(), h).unwrap().unwrap();
        h.append(sample(20)).unwrap();
        h.append(sample(21)).unwrap();
        assert_eq!(seen, h);
        assert_eq!(&bytes[..192], &packet().encode());
        assert_eq!(bytes.len(), Receipt::SIZE + 2 * Frame::SIZE);
        assert_eq!(s.frames, [sample(22)]);
        assert!(s.take(packet(), h).is_err());
    }
    #[test]
    fn a_gap_replay_tampered_sample_or_overflow_cannot_complete() {
        for fault in 0..5 {
            let mut s = new();
            s.push(sample(20));
            s.push(match fault {
                0 => sample(22),
                1 => sample(20),
                2 => Frame {
                    preempts: 8,
                    ..sample(21)
                },
                3 => Frame {
                    drops: 3,
                    ..sample(21)
                },
                _ => sample(21),
            });
            if fault == 4 {
                for seq in 22..=20 + MAX_FRAMES as u64 {
                    s.push(sample(seq));
                }
            }
            assert!(s.take(packet(), History::default()).is_err());
        }
    }
}
