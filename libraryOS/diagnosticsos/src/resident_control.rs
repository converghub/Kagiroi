//! One observation uses two adjacent successful publications. Its first
//! checkpoint stays with the process until the other executable completes
//! the work. A rejected or missing response moves the observer back to the
//! primary only, without resetting the telemetry producer or its counters.
use abi::diagnostic_turn::{Frame, History, Receipt, Request};
use libos_common::spawn_policy::DIAGNOSTICSOS_PID;

#[derive(Clone, Copy)]
struct Pending {
    request: Request,
    code: [u8; 32],
    start: u64,
    checkpoint: [u8; 32],
}

#[derive(Default)]
pub(crate) struct Control {
    prior: Option<Receipt>,
    half: Option<Pending>,
    history: History,
    closed: bool,
}

impl Control {
    pub(crate) fn secondary(&self) -> bool {
        !self.closed
            && self
                .half
                .map(|p| p.request)
                .or_else(|| self.prior.map(|p| p.request))
                .is_some_and(|r| r.after() == 2)
    }

    fn emitted(
        &mut self,
        frame: Frame,
        pending: Option<Request>,
        identity: impl FnOnce() -> Option<(u32, u8, [u8; 32])>,
        publish: impl FnOnce(Receipt) -> bool,
    ) {
        if self.closed || (self.prior.is_none() && self.half.is_none() && pending.is_none()) {
            return;
        }
        if self.step(frame, pending, identity, publish).is_none() {
            self.closed = true;
        }
    }
    fn step(
        &mut self,
        frame: Frame,
        pending: Option<Request>,
        identity: impl FnOnce() -> Option<(u32, u8, [u8; 32])>,
        publish: impl FnOnce(Receipt) -> bool,
    ) -> Option<()> {
        if self.prior.is_some_and(|p| p.request.generation == 4) {
            return Some(());
        }
        self.history.append(frame)?;
        let Some(r) = pending else {
            return self.half.is_none().then_some(());
        };
        if !r.follows(self.prior.map(|p| p.request)) {
            return None;
        }
        let (pid, image, code) = identity()?;
        let expected = if self.secondary() { 2 } else { 1 };
        if pid != DIAGNOSTICSOS_PID || image != expected || code == [0; 32] {
            return None;
        }
        let checkpoint = Receipt::checkpoint(r, image, code, self.history);
        if let Some(before) = self.half {
            if r != before.request
                || before.start.checked_add(1) != Some(frame.seq)
                || self.prior.is_some_and(|p| p.code[0] != code)
            {
                return None;
            }
            let row = Receipt {
                request: r,
                pid,
                before: r.before(),
                after: image,
                start: before.start,
                code: [before.code, code],
                checkpoints: [before.checkpoint, checkpoint],
            };
            if !row.valid() || !publish(row) {
                return None;
            }
            self.prior = Some(row);
            self.half = None;
        } else {
            if image != r.before() || self.prior.is_some_and(|p| p.code[1] != code) {
                return None;
            }
            self.half = Some(Pending {
                request: r,
                code,
                start: frame.seq,
                checkpoint,
            });
        }
        Some(())
    }

    #[cfg(all(
        feature = "resident-images",
        target_arch = "aarch64",
        target_os = "none"
    ))]
    pub(crate) fn observe(&mut self, frame: Frame) {
        use libos_common::{diagnostic_turn::Mailbox, resident};
        // SAFETY: called by the producer only on a successful push to the
        // same mapped ring. All five capabilities were mapped together.
        let Some(page) = (unsafe { Mailbox::mapped() }) else {
            return;
        };
        self.emitted(
            frame,
            page.pending(),
            || {
                Some((
                    kagiroi_rt::process::getpid().ok()?,
                    resident::executing().try_into().ok()?,
                    resident::text_digest()?,
                ))
            },
            |row| page.complete(row),
        );
    }
}

/// Skip whole blocks containing no ASCII control byte. A low byte
/// (including an allowed newline or tab) falls back to the scalar rule.
/// Never read beyond the record, even on an unaligned final fragment.
#[cfg(target_arch = "aarch64")]
pub(crate) fn text_blocks(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut chunks = bytes.chunks_exact(8);
    for block in &mut chunks {
        // Every byte >= 32 has at least one of its three high bits set.
        let word = u64::from_ne_bytes(block.try_into().unwrap()) & 0xe0e0_e0e0_e0e0_e0e0;
        let has_low =
            (word.wrapping_sub(0x0101_0101_0101_0101) & !word & 0x8080_8080_8080_8080) != 0;
        if has_low && !crate::scalar_text(block) {
            return false;
        }
    }
    chunks.remainder().is_empty() || crate::scalar_text(chunks.remainder())
}

#[cfg(target_arch = "aarch64")]
#[test]
fn text_blocks_and_scalar_agree_across_all_byte_values_tails_and_unaligned_slices() {
    let mut bytes = [0xa5; 36];
    assert!(!text_blocks(&[]));
    for length in [1, 7, 8, 9, 15, 16, 17, 31] {
        for i in 1..=length {
            for byte in 0..=255 {
                bytes[i] = byte;
                let span = &bytes[1..=length];
                assert_eq!(text_blocks(span), crate::scalar_text(span));
            }
            bytes[i] = 0xa5;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(seq: u64) -> Frame {
        Frame {
            seq,
            ticks: seq * 51,
            drops: 0,
            preempts: seq / 10,
            active: 4,
            returned: 4,
        }
    }
    fn request(g: u8) -> Request {
        Request {
            generation: g,
            job: 412,
            nonce: *b"0123456789abcdef",
            storage_seq: g as u64 * 17,
            network_rpc: 17 + g as u64,
        }
    }
    #[test]
    fn every_observation_starts_on_one_image_and_finishes_on_the_other() {
        let mut c = Control::default();
        let mut history = History::default();
        let mut seq = 400;
        let mut frames = std::vec::Vec::new();
        c.emitted(frame(seq), None, || panic!("unused"), |_| panic!("unused"));
        assert!(c.history.last.is_none());
        for g in 1..=4 {
            let r = request(g);
            for g2 in 0..2 {
                seq += 1;
                let f = frame(seq);
                frames.extend_from_slice(&f.encode());
                let image = if c.secondary() { 2 } else { 1 };
                let mut result = None;
                c.emitted(
                    f,
                    Some(r),
                    || Some((5, image, [image; 32])),
                    |row| {
                        result = Some(row);
                        true
                    },
                );
                assert_eq!(c.secondary(), r.after() == 2);
                assert!(!c.closed);
                if g2 == 0 {
                    assert!(result.is_none());
                    continue;
                }
                history = result.unwrap().verify(history, &frames).unwrap();
                assert_eq!(history, c.history);
                frames.clear();
            }
            for _ in 0..5 {
                seq += 1;
                let f = frame(seq);
                frames.extend_from_slice(&f.encode());
                c.emitted(f, None, || panic!("no RPC"), |_| panic!("no RPC"));
            }
        }
        assert!(!c.secondary());
        assert_eq!(c.prior.unwrap().request.generation, 4);
    }
    #[test]
    fn failed_publication_or_lost_input_cannot_leave_the_candidate_selected() {
        for fault in 0..7 {
            let mut c = Control::default();
            let r = request(1);
            c.emitted(
                frame(3),
                Some(r),
                || Some((5, 1, [1; 32])),
                |_| panic!("early completion"),
            );
            assert!(c.secondary());
            let req = match fault {
                0 => None,
                1 => Some(request(2)),
                _ => Some(r),
            };
            let f = match fault {
                2 => frame(5),
                3 => Frame {
                    drops: 1,
                    ..frame(4)
                },
                _ => frame(4),
            };
            let id = match fault {
                4 => None,
                5 => Some((5, 1, [1; 32])),
                _ => Some((5, 2, [2; 32])),
            };
            c.emitted(
                f,
                req,
                || id,
                |_| {
                    assert_eq!(fault, 6);
                    false
                },
            );
            assert!(c.closed && !c.secondary() && c.prior.is_none());
            c.emitted(
                frame(6),
                Some(r),
                || panic!("closed"),
                |_| panic!("late completion"),
            );
        }
    }
}
