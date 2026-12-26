//! One development exchange with an in-guest scalar compiler. The reply is
//! evidence, never an invocation. No paths, shell commands or auth fields.
use sha2::{Digest, Sha256};

pub const SOURCE_BYTES: usize = 32;
pub const MODULE_BYTES: usize = 48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Score {
    pub generation: u8,
    pub job: u64,
    pub nonce: [u8; 16],
    pub request_seq: u64,
    pub reads: u32,
    pub transfers: u32,
    pub pid: u32,
    pub previous: [u8; 32],
}
impl Score {
    pub fn valid(self) -> bool {
        self.job != 0
            && self.pid != 0
            && (1..u64::MAX).contains(&self.request_seq)
            && self
                .nonce
                .iter()
                .all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f'))
            && (1..=64).contains(&self.reads)
            && match self.generation {
                0 => self.previous == [0; 32] && self.transfers == 0,
                1 | 3 => {
                    self.previous != [0; 32]
                        && (self.reads..=self.reads * 8).contains(&self.transfers)
                }
                _ => false,
            }
    }
    pub fn follows(self, prior: Option<Reply>) -> bool {
        if !self.valid() {
            return false;
        }
        let Some(p) = prior else {
            return self.generation == 0;
        };
        matches!((p.score.generation, self.generation), (0, 1) | (1, 3))
            && self.nonce == p.score.nonce
            && self.job == p.score.job
            && self.pid == p.score.pid
            && self.request_seq > p.score.request_seq
            && self.reads == p.score.reads
            && self.previous == p.digest()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Candidate = 1,
    Review = 2,
    Hold = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reply {
    pub score: Score,
    pub kind: Kind,
    pub predicted: u32,
    source: [u8; SOURCE_BYTES],
    module: [u8; MODULE_BYTES],
    length: u8,
}
impl Reply {
    pub const SIZE: usize = 168;
    pub fn new(
        score: Score,
        kind: Kind,
        predicted: u32,
        source: &[u8],
        module: &[u8],
    ) -> Option<Self> {
        if !score.valid()
            || source.is_empty()
            || source.len() > SOURCE_BYTES
            || module.len() > MODULE_BYTES
            || !source
                .iter()
                .all(|&b| matches!(b,b'0'..=b'9'|b'a'..=b'z'|b' '|b'='))
            || !match kind {
                Kind::Candidate => {
                    score.generation != 3
                        && (1..=8).contains(&predicted)
                        && module.starts_with(b"\0asm\x01\0\0\0")
                }
                Kind::Review => {
                    score.generation == 3
                        && predicted == 0
                        && module.is_empty()
                        && source == b"review"
                }
                Kind::Hold => {
                    score.generation == 3
                        && predicted == 0
                        && module.is_empty()
                        && source == b"hold"
                }
            }
        {
            return None;
        }
        let mut r = Self {
            score,
            kind,
            predicted,
            source: [0; SOURCE_BYTES],
            module: [0; MODULE_BYTES],
            length: module.len() as u8,
        };
        r.source[..source.len()].copy_from_slice(source);
        r.module[..module.len()].copy_from_slice(module);
        Some(r)
    }
    pub fn source(&self) -> &[u8] {
        &self.source[..self
            .source
            .iter()
            .position(|&v| v == 0)
            .unwrap_or(SOURCE_BYTES)]
    }
    pub fn module(&self) -> &[u8] {
        &self.module[..usize::from(self.length)]
    }
    pub fn digest(self) -> [u8; 32] {
        Sha256::digest(self.encode()).into()
    }
    pub fn encode(self) -> [u8; Self::SIZE] {
        let s = self.score;
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(b"LB01");
        b[4] = s.generation;
        b[5] = self.kind as u8;
        b[6] = self.length;
        b[7] = self.source().len() as u8;
        b[8..16].copy_from_slice(&s.job.to_le_bytes());
        b[16..32].copy_from_slice(&s.nonce);
        b[32..40].copy_from_slice(&s.request_seq.to_le_bytes());
        b[40..44].copy_from_slice(&s.reads.to_le_bytes());
        b[44..48].copy_from_slice(&s.transfers.to_le_bytes());
        b[48..52].copy_from_slice(&self.predicted.to_le_bytes());
        b[52..56].copy_from_slice(&s.pid.to_le_bytes());
        b[56..88].copy_from_slice(&s.previous);
        b[88..120].copy_from_slice(&self.source);
        b[120..].copy_from_slice(&self.module);
        b
    }
    pub fn decode(data: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = data.try_into().ok()?;
        let kind = match b[5] {
            1 => Kind::Candidate,
            2 => Kind::Review,
            3 => Kind::Hold,
            _ => return None,
        };
        let d = |i| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let score = Score {
            generation: b[4],
            job: u64::from_le_bytes(b[8..16].try_into().ok()?),
            nonce: b[16..32].try_into().ok()?,
            request_seq: u64::from_le_bytes(b[32..40].try_into().ok()?),
            reads: d(40),
            transfers: d(44),
            pid: d(52),
            previous: b[56..88].try_into().ok()?,
        };
        let value = Self::new(
            score,
            kind,
            d(48),
            b.get(88..88 + b[7] as usize)?,
            b.get(120..120 + b[6] as usize)?,
        )?;
        (value.encode() == *b).then_some(value)
    }
}

#[test]
fn only_the_same_compiler_can_reply_to_three_matching_measurements() {
    let mut s = Score {
        generation: 0,
        job: 49,
        nonce: *b"0123456789abcdef",
        request_seq: 29,
        reads: 8,
        transfers: 0,
        pid: 4104,
        previous: [0; 32],
    };
    let mut prior = None;
    for (g, transfers) in [(0, 0), (1, 24), (3, 8)] {
        s.generation = g;
        s.transfers = transfers;
        s.request_seq += 12;
        assert!(s.follows(prior));
        if prior.is_some() {
            for bad in [
                Score { pid: 8, ..s },
                Score { job: 1, ..s },
                Score {
                    previous: [3; 32],
                    ..s
                },
                Score {
                    request_seq: 2,
                    ..s
                },
                Score {
                    nonce: *b"1111111111111111",
                    ..s
                },
            ] {
                assert!(!bad.follows(prior));
            }
        }
        let r = if g == 3 {
            assert!(Reply::new(s, Kind::Review, 0, b"review\nextra", b"").is_none());
            Reply::new(s, Kind::Hold, 0, b"hold", b"").unwrap()
        } else {
            assert!(Reply::new(s, Kind::Review, 0, b"review", b"").is_none());
            Reply::new(s, Kind::Candidate, 3, b"remaining", b"\0asm\x01\0\0\0").unwrap()
        };
        assert_eq!(Reply::decode(&r.encode()), Some(r));
        for i in [0, 5, 6, 7, 119, 167] {
            let mut b = r.encode();
            b[i] ^= 128;
            assert!(Reply::decode(&b).is_none());
        }
        assert!(!s.follows(Some(r)));
        prior = Some(r);
        s.previous = r.digest();
    }
}
