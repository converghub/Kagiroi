//! Bounded read-only lifecycle queries for one disconnected startup pair.
//! This public data never creates authority. The server consumes an existing
//! private ingress and publishes a separate acknowledgement for each phase.
use crate::{diagnostic_turn::Request as Edge, spawn::LinuxCompatReadyV1};
pub const REQUEST_MAGIC: &[u8; 4] = b"SO01";
pub const RESPONSE_KIND: u32 = 0x104;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub edge: Edge,
    pub incoming: bool,
}

impl Request {
    pub const SIZE: usize = 56;
    pub fn encode(self) -> [u8; Self::SIZE] {
        let mut b = [0; Self::SIZE];
        b[..4].copy_from_slice(REQUEST_MAGIC);
        b[4] = self.incoming as u8;
        b[8..].copy_from_slice(&self.edge.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::SIZE || &b[..4] != REQUEST_MAGIC || b[4] > 1 || b[5..8] != [0; 3] {
            return None;
        }
        Some(Self {
            incoming: b[4] == 1,
            edge: Edge::decode(&b[8..])?,
        })
    }
    pub fn marker(self) -> u64 {
        u64::from(self.edge.generation) * 2 + u64::from(self.incoming)
    }
    pub fn image(self) -> u8 {
        if self.incoming {
            self.edge.after()
        } else {
            self.edge.before()
        }
    }
    pub fn follows(self, prior: Option<Self>) -> bool {
        match prior {
            Some(p) if self.incoming => !p.incoming && p.edge == self.edge && self.edge.valid(),
            Some(p) => p.incoming && self.edge.follows(Some(p.edge)),
            None => !self.incoming && self.edge.follows(None),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Receipt {
    pub request: Request,
    pub image: u8,
    pub pid: u32,
    pub endpoint: u32,
    pub sequence: u64,
    pub trace: u64,
    pub passes: u64,
    /// Repeated bootstrap completion checks after initial publication.
    pub rechecks: u64,
    pub waits: u64,
    pub service: u64,
    pub code: [u8; 32],
    pub binding: LinuxCompatReadyV1,
}
impl Receipt {
    pub const SIZE: usize = 208;
    pub fn valid(self) -> bool {
        self.request.edge.valid()
            && self.request.image() == self.image
            && self.pid != 0
            && self.endpoint != self.pid
            && self.endpoint != 0
            && self.binding.is_valid()
            && self.sequence != 0
            && (1..=crate::spawn::SPAWN_TRACE_ID_VALUE_MASK).contains(&self.trace)
            && self.rechecks <= self.service
            && self.waits.checked_add(1) == Some(self.passes)
            && (1..=self.waits).contains(&self.service)
            && self.code != [0; 32]
    }
    pub fn follows(self, prior: Option<Self>) -> bool {
        self.valid()
            && self.request.follows(prior.map(|p| p.request))
            && prior.is_none_or(|p| {
                p.valid()
                    && self.pid == p.pid
                    && self.endpoint == p.endpoint
                    && self.binding == p.binding
                    && self.trace != p.trace
                    && self.sequence > p.sequence
                    && self.passes > p.passes
                    && self.service > p.service
                    && self.rechecks.checked_sub(p.rechecks).is_some_and(|diff| {
                        let served = self.service - p.service;
                        if self.image != p.image {
                            diff <= served
                        } else if self.image == 1 {
                            diff == served
                        } else {
                            diff == 0
                        }
                    })
                    && (self.image == p.image) == (self.code == p.code)
            })
    }
    pub fn encode(self) -> Option<[u8; Self::SIZE]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::SIZE];
        b[..48].copy_from_slice(&self.request.edge.encode());
        b[..4].copy_from_slice(b"OX01");
        b[5] = self.request.incoming as u8;
        b[6] = self.image;
        b[48..52].copy_from_slice(&self.pid.to_le_bytes());
        b[52..56].copy_from_slice(&self.endpoint.to_le_bytes());
        for (field, n) in b[56..104].chunks_exact_mut(8).zip([
            self.sequence,
            self.trace,
            self.passes,
            self.rechecks,
            self.waits,
            self.service,
        ]) {
            field.copy_from_slice(&n.to_le_bytes())
        }
        b[104..136].copy_from_slice(&self.code);
        b[136..].copy_from_slice(&self.binding.encode()?);
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        let b: &[u8; Self::SIZE] = b.try_into().ok()?;
        if &b[..4] != b"OX01" || b[5] > 1 || b[7] != 0 {
            return None;
        }
        let mut edge: [u8; Edge::SIZE] = b[..48].try_into().ok()?;
        edge[..4].copy_from_slice(b"DT01");
        edge[5..8].fill(0);
        let number = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let row = Self {
            request: Request {
                edge: Edge::decode(&edge)?,
                incoming: b[5] == 1,
            },
            image: b[6],
            pid: u32::from_le_bytes(b[48..52].try_into().ok()?),
            endpoint: u32::from_le_bytes(b[52..56].try_into().ok()?),
            sequence: number(56),
            trace: number(64),
            passes: number(72),
            rechecks: number(80),
            waits: number(88),
            service: number(96),
            code: b[104..136].try_into().ok()?,
            binding: LinuxCompatReadyV1::decode(&b[136..])?,
        };
        row.valid().then_some(row)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::proof::Digest256;
    fn sample(turn: u8) -> Receipt {
        let n = u64::from(turn);
        let g = 1 + turn / 2;
        let request = Request {
            edge: Edge {
                generation: g,
                job: 31,
                nonce: *b"abcd123456781234",
                storage_seq: 10 * u64::from(g),
                network_rpc: u64::from(g) + 22,
            },
            incoming: turn % 2 == 1,
        };
        Receipt {
            request,
            image: request.image(),
            pid: 1,
            endpoint: 4102,
            sequence: n + 4,
            trace: n + 99,
            passes: n + 10,
            rechecks: [2, 2, 2, 3, 4, 4, 4, 5]
                .get(turn as usize)
                .copied()
                .unwrap_or(6),
            waits: n + 9,
            service: n + 3,
            code: [request.image() + 5; 32],
            binding: LinuxCompatReadyV1 {
                binding_generation: 1,
                endpoint_role_digest: Digest256([1; 32]),
                handoff_digest: Digest256([2; 32]),
            },
        }
    }

    #[test]
    fn one_issued_before_and_after_query_per_edge_in_one_lifecycle() {
        let mut prev = None;
        for i in 0..8 {
            let row = sample(i);
            assert!(row.follows(prev));
            let flagged = Receipt {
                trace: row.trace | crate::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED,
                ..row
            };
            assert!(!flagged.valid());
            assert!(flagged.encode().is_none());
            let data = row.encode().unwrap();
            let req = row.request.encode();
            assert_eq!(Receipt::decode(&data), Some(row));
            assert_eq!(Request::decode(&req), Some(row.request));
            for n in 0..data.len() {
                assert!(Receipt::decode(&data[..n]).is_none())
            }
            for n in 0..req.len() {
                assert!(Request::decode(&req[..n]).is_none())
            }
            assert!(!row.follows(Some(row)));
            if let Some(p) = prev {
                assert!(!p.follows(Some(row)));
                for bad in [
                    Receipt {
                        trace: p.trace,
                        ..row
                    },
                    Receipt {
                        sequence: p.sequence,
                        ..row
                    },
                    Receipt {
                        image: 3 - row.image,
                        ..row
                    },
                    Receipt { pid: 99, ..row },
                    Receipt {
                        rechecks: u64::MAX,
                        ..row
                    },
                    Receipt { waits: 0, ..row },
                    Receipt {
                        service: p.service,
                        ..row
                    },
                    Receipt {
                        endpoint: 8199,
                        ..row
                    },
                    Receipt {
                        binding: LinuxCompatReadyV1 {
                            binding_generation: 3,
                            ..row.binding
                        },
                        ..row
                    },
                    Receipt {
                        binding: LinuxCompatReadyV1 {
                            handoff_digest: Digest256([4; 32]),
                            ..row.binding
                        },
                        ..row
                    },
                    Receipt {
                        binding: LinuxCompatReadyV1 {
                            endpoint_role_digest: Digest256([4; 32]),
                            ..row.binding
                        },
                        ..row
                    },
                    Receipt {
                        code: if row.image == p.image {
                            [99; 32]
                        } else {
                            p.code
                        },
                        ..row
                    },
                ] {
                    assert!(!bad.follows(prev));
                }
            }
            prev = Some(row);
        }
        assert!(!sample(0).follows(prev));
        assert!(!sample(2).follows(Some(sample(0))));
        assert!(
            !Receipt {
                rechecks: 3,
                ..sample(2)
            }
            .follows(Some(sample(1)))
        );
        assert!(
            !Receipt {
                rechecks: 3,
                ..sample(4)
            }
            .follows(Some(sample(3)))
        );
        assert!(
            !Receipt {
                rechecks: 1,
                ..sample(1)
            }
            .follows(Some(sample(0)))
        );
        assert!(sample(8).encode().is_none());
        let row = sample(0);
        for i in [0, 4, 5, 6, 7, 16] {
            let mut b = row.encode().unwrap();
            b[i] = 255;
            assert!(Receipt::decode(&b).is_none());
        }
        for i in [0, 4, 5, 6, 7, 8, 12, 13] {
            let mut b = row.request.encode();
            b[i] = 255;
            assert!(Request::decode(&b).is_none());
        }
    }
}
