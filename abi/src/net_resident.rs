//! A fixed diagnostic on DisplayOS's existing NetworkOS control slot.
//! The request can name only a local test connection holding a full known
//! challenge. It cannot choose an address, code pointer or arbitrary data.
use sha2::{Digest, Sha256};

pub const OPCODE: u32 = 62;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Phase {
    Before = 0,
    After = 1,
    Drained = 2,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub generation: u8,
    pub phase: Phase,
    pub storage_seq: u64,
    pub job: u64,
    pub nonce: [u8; 16],
    pub source: u16,
    pub listener: u16,
}

impl Request {
    pub const SIZE: usize = 48;
    pub fn marker(self) -> u64 {
        u64::from(self.generation) * 256 + self.phase as u64
    }
    pub fn valid(&self) -> bool {
        (1..=4).contains(&self.generation)
            && (self.phase != Phase::Drained || self.generation == 4)
            && (1..u64::MAX).contains(&self.storage_seq)
            && self.job != 0
            && self
                .nonce
                .iter()
                .all(|n| matches!(n,b'0'..=b'9'|b'a'..=b'f'))
            && self.source > 0
            && self.listener > 0
            && self.listener != self.source
    }
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(b"NT01");
        b[4] = self.generation;
        b[5] = self.phase as u8;
        b[8..16].copy_from_slice(&self.storage_seq.to_le_bytes());
        b[16..24].copy_from_slice(&self.job.to_le_bytes());
        b[24..40].copy_from_slice(&self.nonce);
        b[40..42].copy_from_slice(&self.source.to_le_bytes());
        b[42..44].copy_from_slice(&self.listener.to_le_bytes());
        b
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = data.try_into().ok()?;
        if &b[..4] != b"NT01" || b[6..8] != [0; 2] || b[44..] != [0; 4] {
            return None;
        }
        let req = Self {
            generation: b[4],
            phase: match b[5] {
                0 => Phase::Before,
                1 => Phase::After,
                2 => Phase::Drained,
                _ => return None,
            },
            storage_seq: u64::from_le_bytes(b[8..16].try_into().ok()?),
            job: u64::from_le_bytes(b[16..24].try_into().ok()?),
            nonce: b[24..40].try_into().ok()?,
            source: u16::from_le_bytes(b[40..42].try_into().ok()?),
            listener: u16::from_le_bytes(b[42..44].try_into().ok()?),
        };
        req.valid().then_some(req)
    }
    pub fn same_trial(self, other: Self) -> bool {
        (self.job, self.nonce, self.source, self.listener)
            == (other.job, other.nonce, other.source, other.listener)
    }
    pub fn follows(self, prior: Option<Self>) -> bool {
        if !self.valid() {
            return false;
        }
        let Some(p) = prior else {
            return self.generation == 1 && self.phase == Phase::Before;
        };
        if !p.valid() || !self.same_trial(p) {
            return false;
        }
        match self.phase {
            Phase::Before => {
                p.phase == Phase::After
                    && self.generation == p.generation + 1
                    && self.storage_seq > p.storage_seq
            }
            Phase::After => {
                p.phase == Phase::Before
                    && self.generation == p.generation
                    && self.storage_seq == p.storage_seq
            }
            Phase::Drained => {
                p.phase == Phase::After && p.generation == 4 && self.storage_seq == p.storage_seq
            }
        }
    }
    pub fn image(self) -> u32 {
        1 + u32::from((self.generation ^ u8::from(self.phase == Phase::Before)) & 1)
    }
    pub fn frame(self) -> [u8; 128] {
        let mut bytes = [self.generation.saturating_sub(1); 128];
        for part in bytes[..112].chunks_exact_mut(16) {
            part.copy_from_slice(&self.nonce);
        }
        bytes
    }
    pub fn consumed(self) -> [u64; 2] {
        let n = if self.phase == Phase::Drained {
            4
        } else {
            u64::from(self.generation.saturating_sub(1))
        };
        [n / 2 * 128, n.div_ceil(2) * 128]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pair {
    pub connection: u64,
    pub sender: u32,
    pub receiver: u32,
    pub namespace: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Receipt {
    pub request: Request,
    pub pid: u32,
    pub image: u32,
    pub pair: Pair,
    pub queued: u32,
    pub consumed: [u64; 2],
    pub code: [u8; 32],
    pub queued_sha256: [u8; 32],
    pub rpc: u64,
    pub trace: u64,
}

impl Receipt {
    pub const SIZE: usize = 176;
    pub fn valid(&self) -> bool {
        let drained = self.request.phase == Phase::Drained;
        let expected: [u8; 32] = if drained {
            Sha256::digest([]).into()
        } else {
            Sha256::digest(self.request.frame()).into()
        };
        self.request.valid()
            && self.pid != 0
            && self.image == self.request.image()
            && self.pair.connection != 0
            && super::is_local_tcp_socket(self.pair.sender)
            && super::is_local_tcp_socket(self.pair.receiver)
            && self.pair.receiver != self.pair.sender
            && self.queued == if drained { 0 } else { 128 }
            && self.queued_sha256 == expected
            && self.consumed == self.request.consumed()
            && self.code != [0; 32]
            && self.rpc != 0
            && self.trace != 0
    }
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..48].copy_from_slice(&self.request.encode());
        for (off, value) in [
            (48, self.pid),
            (52, self.image),
            (64, self.pair.sender),
            (68, self.pair.receiver),
            (72, self.pair.namespace),
            (76, self.queued),
        ] {
            b[off..off + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (off, value) in [
            (56, self.pair.connection),
            (80, self.consumed[0]),
            (88, self.consumed[1]),
            (160, self.rpc),
            (168, self.trace),
        ] {
            b[off..off + 8].copy_from_slice(&value.to_le_bytes());
        }
        b[96..128].copy_from_slice(&self.code);
        b[128..160].copy_from_slice(&self.queued_sha256);
        b
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = data.try_into().ok()?;
        let d = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let q = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let row = Self {
            request: Request::decode(&b[..48])?,
            pid: d(48),
            image: d(52),
            pair: Pair {
                connection: q(56),
                sender: d(64),
                receiver: d(68),
                namespace: d(72),
            },
            queued: d(76),
            consumed: [q(80), q(88)],
            code: b[96..128].try_into().ok()?,
            queued_sha256: b[128..160].try_into().ok()?,
            rpc: q(160),
            trace: q(168),
        };
        row.valid().then_some(row)
    }
}
#[test]
fn both_sides_of_four_handoffs_and_the_last_drain_bind_a_single_trial() {
    let mut last = None;
    for (g, phase) in (1..=4)
        .flat_map(|g| [(g, Phase::Before), (g, Phase::After)])
        .chain([(4, Phase::Drained)])
    {
        let req = Request {
            generation: g,
            phase,
            storage_seq: u64::from(g) * 14,
            job: 567,
            nonce: *b"0123456789abcdef",
            source: 49153,
            listener: 49152,
        };
        assert!(req.follows(last));
        assert!(!req.follows(Some(req)));
        assert_eq!(Request::decode(&req.encode()), Some(req));
        if last.is_some() {
            assert!(!Request { job: 12, ..req }.follows(last));
            assert!(
                !Request {
                    source: 49154,
                    ..req
                }
                .follows(last)
            );
        }
        let empty = phase == Phase::Drained;
        let record = Receipt {
            request: req,
            pid: 4,
            image: req.image(),
            pair: Pair {
                connection: 763,
                sender: super::NET_SOCK_LOCAL_TCP_BASE + 1,
                receiver: super::NET_SOCK_LOCAL_TCP_BASE + 2,
                namespace: 0,
            },
            queued: if empty { 0 } else { 128 },
            consumed: req.consumed(),
            code: [req.image() as u8; 32],
            queued_sha256: if empty {
                Sha256::digest([]).into()
            } else {
                Sha256::digest(req.frame()).into()
            },
            rpc: 255,
            trace: 345,
        };
        assert_eq!(Receipt::decode(&record.encode()), Some(record));
        for at in [0, 6, 44, 52, 76, 80, 88, 128, 159] {
            let mut bad = record.encode();
            bad[at] ^= 8;
            assert!(Receipt::decode(&bad).is_none(), "{at}");
        }
        last = Some(req);
    }
    assert_eq!(last.unwrap().consumed(), [256, 256]);
}
