//! Fixed development transaction over an existing telemetry channel.
//! One measurement straddles two adjacent, ordinary telemetry emissions.
//! Only public counters are encoded. There are no addresses or capabilities.
use sha2::{Digest, Sha256};

pub const MAX_FRAMES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub generation: u8,
    pub job: u64,
    pub nonce: [u8; 16],
    pub storage_seq: u64,
    pub network_rpc: u64,
}
impl Request {
    pub const SIZE: usize = 48;
    pub fn valid(self) -> bool {
        (1..=4).contains(&self.generation)
            && self.job != 0
            && self.network_rpc != 0
            && (1..u64::MAX).contains(&self.storage_seq)
            && self
                .nonce
                .iter()
                .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f'))
    }
    pub fn follows(self, previous: Option<Self>) -> bool {
        self.valid()
            && match previous {
                None => self.generation == 1,
                Some(p) => {
                    p.valid()
                        && self.generation == p.generation + 1
                        && self.nonce == p.nonce
                        && self.job == p.job
                        && self.storage_seq > p.storage_seq
                        && self.network_rpc != p.network_rpc
                }
            }
    }
    pub fn before(self) -> u8 {
        if self.generation % 2 == 1 { 1 } else { 2 }
    }
    pub fn after(self) -> u8 {
        3 - self.before()
    }
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut bytes = [0; Self::SIZE];
        bytes[..4].copy_from_slice(b"DT01");
        bytes[4] = self.generation;
        bytes[8..16].copy_from_slice(&self.job.to_le_bytes());
        bytes[16..32].copy_from_slice(&self.nonce);
        bytes[32..40].copy_from_slice(&self.storage_seq.to_le_bytes());
        bytes[40..48].copy_from_slice(&self.network_rpc.to_le_bytes());
        bytes
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = bytes.try_into().ok()?;
        if &b[..4] != b"DT01" || b[5..8] != [0; 3] {
            return None;
        }
        let r = Self {
            generation: b[4],
            job: u64::from_le_bytes(b[8..16].try_into().ok()?),
            nonce: b[16..32].try_into().ok()?,
            storage_seq: u64::from_le_bytes(b[32..40].try_into().ok()?),
            network_rpc: u64::from_le_bytes(b[40..48].try_into().ok()?),
        };
        r.valid().then_some(r)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub seq: u64,
    pub ticks: u64,
    pub drops: u64,
    pub preempts: u64,
    pub active: u32,
    pub returned: u32,
}

impl Frame {
    pub const SIZE: usize = 40;
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        for (chunk, v) in
            b[..32]
                .chunks_exact_mut(8)
                .zip([self.seq, self.ticks, self.drops, self.preempts])
        {
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        b[32..36].copy_from_slice(&self.active.to_le_bytes());
        b[36..40].copy_from_slice(&self.returned.to_le_bytes());
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = bytes.try_into().ok()?;
        Some(Self {
            seq: u64::from_le_bytes(b[..8].try_into().ok()?),
            ticks: u64::from_le_bytes(b[8..16].try_into().ok()?),
            drops: u64::from_le_bytes(b[16..24].try_into().ok()?),
            preempts: u64::from_le_bytes(b[24..32].try_into().ok()?),
            active: u32::from_le_bytes(b[32..36].try_into().ok()?),
            returned: u32::from_le_bytes(b[36..40].try_into().ok()?),
        })
    }
    pub fn follows(self, last: Option<Self>) -> bool {
        self.seq > 0
            && self.ticks > 0
            && self.active > 0
            && self.returned <= self.active
            && last.is_none_or(|p| {
                p.seq.checked_add(1) == Some(self.seq)
                    && self.ticks > p.ticks
                    && p.drops == self.drops
            })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub last: Option<Frame>,
    pub digest: [u8; 32],
}

impl History {
    pub fn append(&mut self, frame: Frame) -> Option<[u8; 32]> {
        if !frame.follows(self.last) {
            return None;
        }
        let mut h = Sha256::new();
        h.update(b"kagiroi.diagnostic.history.v1\0");
        h.update(self.digest);
        h.update(frame.encode());
        self.digest = h.finalize().into();
        self.last = Some(frame);
        Some(self.digest)
    }
}

/// The first image admits the observation at 'start'. The next image
/// completes it at 'start+1', retaining every intervening frame across
/// successive requests. The request identity is part of both checkpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    pub request: Request,
    pub pid: u32,
    pub before: u8,
    pub after: u8,
    pub start: u64,
    pub code: [[u8; 32]; 2],
    pub checkpoints: [[u8; 32]; 2],
}
impl Receipt {
    pub const SIZE: usize = 192;
    pub fn checkpoint(request: Request, image: u8, code: [u8; 32], history: History) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"kagiroi.diagnostic.turn.v1\0");
        h.update(request.encode());
        h.update([image]);
        h.update(code);
        h.update(history.digest);
        h.finalize().into()
    }
    pub fn valid(self) -> bool {
        self.request.valid()
            && self.pid != 0
            && (1..u64::MAX).contains(&self.start)
            && self.before == self.request.before()
            && self.after == self.request.after()
            && self.code[0] != self.code[1]
            && !self.code.contains(&[0; 32])
            && self.checkpoints[0] != self.checkpoints[1]
            && !self.checkpoints.contains(&[0; 32])
    }
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..48].copy_from_slice(&self.request.encode());
        b[48..52].copy_from_slice(&self.pid.to_le_bytes());
        b[52] = self.before;
        b[53] = self.after;
        b[56..64].copy_from_slice(&self.start.to_le_bytes());
        b[64..96].copy_from_slice(&self.code[0]);
        b[96..128].copy_from_slice(&self.code[1]);
        b[128..160].copy_from_slice(&self.checkpoints[0]);
        b[160..192].copy_from_slice(&self.checkpoints[1]);
        b
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = bytes.try_into().ok()?;
        if b[54..56] != [0; 2] {
            return None;
        }
        let row = Self {
            request: Request::decode(&b[..48])?,
            pid: u32::from_le_bytes(b[48..52].try_into().ok()?),
            before: b[52],
            after: b[53],
            start: u64::from_le_bytes(b[56..64].try_into().ok()?),
            code: [b[64..96].try_into().ok()?, b[96..128].try_into().ok()?],
            checkpoints: [b[128..160].try_into().ok()?, b[160..192].try_into().ok()?],
        };
        row.valid().then_some(row)
    }

    /// The input is the consecutive interval actually consumed by DisplayOS.
    /// Require exactly two frames on the first turn, then all frames since.
    pub fn verify(self, prior: History, frames: &[u8]) -> Option<History> {
        let count = frames.len() / Frame::SIZE;
        if !self.valid()
            || !(2..=MAX_FRAMES).contains(&count)
            || frames.len() != count * Frame::SIZE
            || (self.request.generation == 1) != (prior == History::default())
            || (self.request.generation == 1 && count != 2)
        {
            return None;
        }
        let mut history = prior;
        for (i, chunk) in frames.chunks_exact(Frame::SIZE).enumerate() {
            let frame = Frame::decode(chunk)?;
            history.append(frame)?;
            if i >= count - 2 {
                let j = i - (count - 2);
                let image = [self.before, self.after][j];
                if frame.seq != self.start + j as u64
                    || self.checkpoints[j]
                        != Self::checkpoint(self.request, image, self.code[j], history)
                {
                    return None;
                }
            }
        }
        Some(history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(seq: u64) -> Frame {
        Frame {
            seq,
            ticks: seq * 50,
            drops: 3,
            preempts: 43,
            active: 7,
            returned: 6,
        }
    }
    fn request(g: u8) -> Request {
        Request {
            generation: g,
            job: 42,
            nonce: *b"0123456789abcdef",
            storage_seq: g as u64 * 13,
            network_rpc: g as u64 * 7,
        }
    }
    #[test]
    fn turns_require_all_intervening_frames_and_the_same_rolling_history() {
        let mut past = History::default();
        let mut p = None;
        let mut cursor = 73;
        for g in 1..=4 {
            let r = request(g);
            assert!(r.follows(p));
            assert!(!r.follows(Some(r)));
            let mut history = past;
            let mut samples = std::vec::Vec::<u8>::new();
            let mut checkpoints = [[0; 32]; 2];
            let code = [[r.before(); 32], [r.after(); 32]];
            let start = cursor + if g == 1 { 0 } else { 10 };
            for seq in cursor..=start + 1 {
                let f = frame(seq);
                history.append(f).unwrap();
                samples.extend_from_slice(&f.encode());
                if seq >= start {
                    let j = (seq - start) as usize;
                    checkpoints[j] =
                        Receipt::checkpoint(r, [r.before(), r.after()][j], code[j], history);
                }
            }
            let row = Receipt {
                request: r,
                pid: 5,
                start,
                code,
                checkpoints,
                before: r.before(),
                after: r.after(),
            };
            assert_eq!(Receipt::decode(&row.encode()), Some(row));
            assert_eq!(row.verify(past, &samples), Some(history));
            for i in 0..samples.len() {
                samples[i] ^= 1;
                assert!(row.verify(past, &samples).is_none(), "{g} {i}");
                samples[i] ^= 1;
            }
            assert!(row.verify(past, &samples[Frame::SIZE..]).is_none());
            for i in 0..Receipt::SIZE {
                let mut b = row.encode();
                b[i] ^= 1;
                if let Some(other) = Receipt::decode(&b) {
                    assert!(
                        other.pid != 5 || other.verify(past, &samples).is_none(),
                        "{g} {i}"
                    );
                }
            }
            if g > 1 {
                assert!(row.verify(History::default(), &samples).is_none());
            }
            p = Some(r);
            past = history;
            cursor = start + 2;
        }
    }
    #[test]
    fn changing_a_job_or_losing_a_frame_does_not_advance_history() {
        let p = request(1);
        let r = request(2);
        for bad in [
            Request {
                nonce: *b"abcdef0123456789",
                ..r
            },
            Request { job: 41, ..r },
            Request {
                network_rpc: p.network_rpc,
                ..r
            },
            Request {
                storage_seq: p.storage_seq,
                ..r
            },
        ] {
            assert!(!bad.follows(Some(p)));
        }
        let mut h = History::default();
        h.append(frame(22)).unwrap();
        let before = h;
        for bad in [
            frame(22),
            frame(24),
            Frame {
                drops: 4,
                ..frame(23)
            },
            Frame {
                ticks: 17,
                ..frame(23)
            },
        ] {
            assert!(h.append(bad).is_none());
            assert_eq!(h, before);
        }
    }
}
