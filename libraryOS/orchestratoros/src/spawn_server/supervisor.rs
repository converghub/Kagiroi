//! One job, eight read-only status proofs. A response sitting in the
//! producer's backlog is not permission to run the following image.
use abi::supervisor_turn::Receipt;

pub(super) struct Journal {
    previous: Option<Receipt>,
    reserved: Option<Receipt>,
    images: [Option<[u8; 32]>; 2],
    traces: [u64; 8],
    finished: usize,
}

impl Journal {
    pub(super) const fn new() -> Self {
        Self {
            previous: None,
            reserved: None,
            images: [None; 2],
            traces: [0; 8],
            finished: 0,
        }
    }
    pub(super) fn reserve(&mut self, row: Receipt) -> bool {
        if self.reserved.is_some()
            || self.finished >= self.traces.len()
            || !row.follows(self.previous)
            || self.traces.contains(&row.trace)
            || row.pid != libos_common::spawn_policy::ORCHESTRATOROS_PID
            || self.images[usize::from(row.image - 1)].is_some_and(|code| code != row.code)
        {
            return false;
        }
        self.reserved = Some(row);
        true
    }
    pub(super) fn publish(&mut self, row: Receipt) -> Option<bool> {
        if self.reserved != Some(row) {
            return None;
        }
        self.reserved = None;
        self.images[usize::from(row.image - 1)] = Some(row.code);
        self.traces[self.finished] = row.trace;
        self.finished += 1;
        self.previous = Some(row);
        Some(row.request.edge.after() == 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::{
        diagnostic_turn::Request as Edge, proof::Digest256, spawn::LinuxCompatReadyV1,
        supervisor_turn::Request,
    };
    fn reply(n: u8) -> Receipt {
        let generation = n / 2 + 1;
        let request = Request {
            incoming: n % 2 == 1,
            edge: Edge {
                generation,
                job: 1,
                nonce: *b"0123456789abcdef",
                network_rpc: u64::from(generation),
                storage_seq: 2 * u64::from(generation),
            },
        };
        Receipt {
            request,
            image: request.image(),
            pid: 1,
            endpoint: 4102,
            sequence: 10 + u64::from(n),
            trace: 21 + u64::from(n),
            passes: 90 + u64::from(n),
            waits: 89 + u64::from(n),
            service: 20 + u64::from(n),
            rechecks: [2, 2, 2, 3, 4, 4, 4, 5][n as usize],
            code: [request.image(); 32],
            binding: LinuxCompatReadyV1 {
                binding_generation: 3,
                endpoint_role_digest: Digest256([6; 32]),
                handoff_digest: Digest256([7; 32]),
            },
        }
    }
    #[test]
    fn response_contains_no_capability_and_must_match_the_bound_request() {
        use super::super::{
            SpawnResponseDiagnostic, SpawnResponseV2, bind_response_owner, build_response_packet,
            response_wire_payload_v1,
        };
        use abi::spawn::*;
        let row = reply(0);
        let packet = |seq, pid, owner| {
            let mut p = build_response_packet(seq, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, pid, 0);
            p.diagnostic = Some(alloc::boxed::Box::new(SpawnResponseDiagnostic::Supervisor(
                row,
            )));
            bind_response_owner(p, owner)
        };
        let owner = SPAWN_RING_OWNER_DISPLAYOS;
        let good = packet(row.sequence, row.endpoint, owner);
        let prefix = core::mem::size_of::<SpawnResponseV2>();
        let mut b = [0; core::mem::size_of::<SpawnResponseV2>() + Receipt::SIZE];
        let checked = response_wire_payload_v1(&good, row.trace, &mut b).unwrap();
        assert_eq!(checked, (abi::supervisor_turn::RESPONSE_KIND, b.len()));
        assert_eq!(Receipt::decode(&b[prefix..]), Some(row));
        assert!(response_wire_payload_v1(&good, row.trace + 1, &mut b).is_err());
        assert!(response_wire_payload_v1(&good, row.trace, &mut b[..prefix]).is_err());
        for mismatch in [
            packet(row.sequence + 1, row.endpoint, owner),
            packet(row.sequence, 17, owner),
            packet(row.sequence, row.endpoint, SPAWN_RING_OWNER_IOOS),
        ] {
            assert!(response_wire_payload_v1(&mismatch, row.trace, &mut b).is_err());
        }
    }

    #[test]
    fn a_pending_publication_cannot_switch_and_duplicate_release_cannot_advance() {
        let mut history = Journal::new();
        assert!(!history.reserve(reply(1)));
        for i in 0..8 {
            let row = reply(i);
            assert_eq!(history.publish(row), None);
            assert!(history.reserve(row));
            assert!(!history.reserve(row));
            let other = Receipt {
                trace: row.trace + 1,
                ..row
            };
            assert_eq!(history.publish(other), None);
            assert_eq!(history.finished, i as usize);
            assert_eq!(history.publish(row), Some(i / 2 % 2 == 0));
            assert_eq!(history.publish(row), None);
            assert!(!history.reserve(row));
        }
        assert!(!history.reserve(reply(0)));
    }
    #[test]
    fn a_return_to_the_first_image_must_keep_its_code_and_use_a_new_trace() {
        let mut history = Journal::new();
        for i in 0..3 {
            assert!(history.reserve(reply(i)));
            history.publish(reply(i)).unwrap();
        }
        for row in [
            Receipt {
                trace: reply(0).trace,
                ..reply(3)
            },
            Receipt {
                code: [8; 32],
                ..reply(3)
            },
            Receipt { pid: 2, ..reply(3) },
            Receipt {
                endpoint: 8102,
                ..reply(3)
            },
        ] {
            assert!(!history.reserve(row));
        }
        assert!(history.reserve(reply(3)));
    }
}
