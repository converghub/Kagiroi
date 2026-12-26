//! Diagnostic-only file continuity in a disconnected reader trial.
//! A receipt describes data that was already read. It carries no address,
//! descriptor token, endpoint right, command or authority to switch.
use sha2::{Digest, Sha256};

pub const BLOCK: usize = 64;
pub const READS: u8 = 8;

pub fn sample(nonce: [u8; 16], ordinal: u8) -> [u8; BLOCK] {
    let mut block = [ordinal; BLOCK];
    for part in block[..48].chunks_exact_mut(16) {
        part.copy_from_slice(&nonce);
    }
    block
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub ordinal: u8,
    pub image: u8,
    pub probed: bool,
    pub nonce: [u8; 16],
    pub server: u32,
    pub position: u32,
    pub generation: u64,
    pub inode: u64,
    pub polls: u64,
    pub skipped: u64,
    pub code: [u8; 32],
    pub binding: [u8; 32],
    pub content: [u8; 32],
}

impl Receipt {
    pub const SIZE: usize = 160;

    pub fn valid(self) -> bool {
        self.ordinal < READS
            && self.image == 1 + ((self.ordinal + 1) / 2) % 2
            && self
                .nonce
                .iter()
                .all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
            && crate::proc::is_dynamic_pid_v1(self.server)
            && self.position == (u32::from(self.ordinal) + 1) * BLOCK as u32
            && self.generation != 0
            && self.inode != 0
            && self.polls != 0
            && self.skipped < self.polls
            && (self.probed || self.skipped == 0)
            && self.code != [0; 32]
            && self.binding != [0; 32]
            && self.content == <[u8; 32]>::from(Sha256::digest(sample(self.nonce, self.ordinal)))
    }
    pub fn follows(self, previous: Option<Self>) -> bool {
        if !self.valid() {
            return false;
        }
        let Some(p) = previous else {
            return self.ordinal == 0 && self.skipped == 0;
        };
        p.valid()
            && self.ordinal == p.ordinal + 1
            && self.nonce == p.nonce
            && self.server == p.server
            && self.generation == p.generation
            && self.inode == p.inode
            && self.binding == p.binding
            && (self.image == p.image) == (self.code == p.code)
            && (!p.probed || self.probed)
            && self.polls > p.polls
            && self.skipped.checked_sub(p.skipped).is_some_and(|saved| {
                let elapsed = self.polls - p.polls;
                if self.image == 1 && p.image == 1 {
                    saved == 0
                } else if self.image == 2 && p.probed {
                    saved == elapsed
                } else if self.image == 1 {
                    saved < elapsed
                } else {
                    saved <= elapsed
                }
            })
    }
    pub fn encode(self) -> Option<[u8; Self::SIZE]> {
        if !self.valid() {
            return None;
        }
        let mut raw = [0; Self::SIZE];
        raw[..4].copy_from_slice(b"LX01");
        raw[4] = self.ordinal;
        raw[5] = self.image;
        raw[6] = self.probed as u8;
        raw[8..24].copy_from_slice(&self.nonce);
        raw[24..28].copy_from_slice(&self.server.to_le_bytes());
        raw[28..32].copy_from_slice(&self.position.to_le_bytes());
        for (out, n) in raw[32..64].chunks_exact_mut(8).zip([
            self.generation,
            self.inode,
            self.polls,
            self.skipped,
        ]) {
            out.copy_from_slice(&n.to_le_bytes())
        }
        raw[64..96].copy_from_slice(&self.code);
        raw[96..128].copy_from_slice(&self.binding);
        raw[128..].copy_from_slice(&self.content);
        Some(raw)
    }
    pub fn decode(raw: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = raw.try_into().ok()?;
        if &b[..4] != b"LX01" || b[6] > 1 || b[7] != 0 {
            return None;
        }
        let n = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let row = Self {
            ordinal: b[4],
            image: b[5],
            probed: b[6] == 1,
            nonce: b[8..24].try_into().ok()?,
            server: u32::from_le_bytes(b[24..28].try_into().ok()?),
            position: u32::from_le_bytes(b[28..32].try_into().ok()?),
            generation: n(32),
            inode: n(40),
            polls: n(48),
            skipped: n(56),
            code: b[64..96].try_into().ok()?,
            binding: b[96..128].try_into().ok()?,
            content: b[128..].try_into().ok()?,
        };
        row.valid().then_some(row)
    }
}

/// DisplayOS attaches the child and exact active storage request to an
/// independently framed Files receipt. The position is read back by the
/// client using lseek, never copied here from a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Observed {
    pub row: Receipt,
    pub child: u32,
    pub fd: u32,
    pub job: u64,
    pub request_seq: u64,
}

impl Observed {
    pub const SIZE: usize = Receipt::SIZE + 24;
    pub fn valid(self) -> bool {
        self.row.valid()
            && crate::proc::is_dynamic_pid_v1(self.child)
            && self.child != self.row.server
            && (3..1 << 20).contains(&self.fd)
            && self.job != 0
            && self.request_seq != 0
    }
    pub fn follows(self, prev: Option<Self>) -> bool {
        self.valid()
            && self.row.follows(prev.map(|p| p.row))
            && prev.is_none_or(|p| {
                p.valid()
                    && p.child == self.child
                    && p.fd == self.fd
                    && p.job == self.job
                    && if self.row.ordinal % 2 == 1 {
                        p.request_seq == self.request_seq
                    } else {
                        p.request_seq < self.request_seq
                    }
            })
    }
    pub fn encode(self) -> Option<[u8; Self::SIZE]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::SIZE];
        b[..160].copy_from_slice(&self.row.encode()?);
        b[160..164].copy_from_slice(&self.child.to_le_bytes());
        b[164..168].copy_from_slice(&self.fd.to_le_bytes());
        b[168..176].copy_from_slice(&self.job.to_le_bytes());
        b[176..].copy_from_slice(&self.request_seq.to_le_bytes());
        Some(b)
    }
    pub fn decode(raw: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = raw.try_into().ok()?;
        let obs = Self {
            row: Receipt::decode(&b[..160])?,
            child: u32::from_le_bytes(b[160..164].try_into().ok()?),
            fd: u32::from_le_bytes(b[164..168].try_into().ok()?),
            job: u64::from_le_bytes(b[168..176].try_into().ok()?),
            request_seq: u64::from_le_bytes(b[176..].try_into().ok()?),
        };
        obs.valid().then_some(obs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn point(n: u8) -> Observed {
        let nonce = *b"0102aa3399884455";
        let image = [1u8, 2, 2, 1, 1, 2, 2, 1][n as usize];
        Observed {
            row: Receipt {
                ordinal: n,
                image,
                probed: true,
                nonce,
                server: 4102,
                position: u32::from(n + 1) * 64,
                generation: 2,
                inode: 14,
                polls: 11 + 3 * u64::from(n),
                skipped: [0, 3, 6, 6, 6, 9, 12, 12][n as usize],
                code: [image; 32],
                binding: [5; 32],
                content: Sha256::digest(sample(nonce, n)).into(),
            },
            child: 4104,
            fd: 7,
            job: 21,
            request_seq: 9 + u64::from(n / 2),
        }
    }

    #[test]
    fn real_reads_follow_one_description_and_a_unique_drain_order() {
        let mut previous = None;
        for i in 0..READS {
            let obs = point(i);
            assert!(obs.follows(previous));
            assert!(!obs.follows(Some(obs)));
            assert_eq!(Receipt::decode(&obs.row.encode().unwrap()), Some(obs.row));
            let b = obs.encode().unwrap();
            assert_eq!(Observed::decode(&b), Some(obs));
            for j in 0..b.len() {
                assert_eq!(Observed::decode(&b[..j]), None);
            }
            for j in [0, 4, 5, 7, 8, 28, 128, 159] {
                let mut bad = b;
                bad[j] ^= 1;
                assert_eq!(Observed::decode(&bad), None, "byte {j}");
            }
            previous = Some(obs);
        }
    }

    #[test]
    fn a_second_open_or_an_unrelated_service_cannot_finish_an_old_read() {
        let prev = Some(point(1));
        let next = point(2);
        let r = next.row;
        for row in [
            Receipt { server: 4105, ..r },
            Receipt { inode: 13, ..r },
            Receipt { generation: 3, ..r },
            Receipt { polls: 14, ..r },
            Receipt {
                skipped: r.skipped - 1,
                ..r
            },
            Receipt {
                binding: [9; 32],
                ..r
            },
            Receipt { code: [8; 32], ..r },
            Receipt { probed: false, ..r },
        ] {
            assert!(!Observed { row, ..next }.follows(prev))
        }
        for event in [
            Observed { job: 26, ..next },
            Observed {
                child: 4106,
                ..next
            },
            Observed {
                request_seq: 9,
                ..next
            },
            Observed { fd: 10, ..next },
        ] {
            assert!(!event.follows(prev))
        }
        assert!(
            !Observed {
                request_seq: 11,
                ..point(3)
            }
            .follows(Some(next))
        );
        let mut baseline = point(4);
        baseline.row.skipped += 1;
        assert!(!baseline.follows(Some(point(3))));
        let mut absent = point(1);
        absent.row.probed = false;
        absent.row.skipped = 0;
        let mut before = point(0);
        assert!(!absent.follows(Some(before)));
        before.row.probed = false;
        assert!(absent.follows(Some(before)));
        absent.row.skipped = 1;
        assert!(!absent.follows(Some(before)));
    }
}
