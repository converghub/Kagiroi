// One immutable set of requests for a single index generation.
//
// Only the bytes going to StorageOS are partitioned. The store retains
// the request order, target names, checksums and sole channel authority.
// The failure model here is loss of one volatile owner at a time within
// DisplayOS. Persistence still relies on publishing the index last.

use super::{INDEX_FILE, Index, News, PIECE_BYTES, Request, Step, Why, piece_file};
use abi::storage_channel::file_payload_digest;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use orchestratoros::client::synthesis::{
    Contract, Edge, Guarded, Machine, Protected, Role, propose, verify,
};

const CONTENT: usize = 4;
const INDEX: usize = CONTENT;
const ROLES: usize = CONTENT + 1;
pub(super) static CONFIRMED: spin::Mutex<[u64; 7]> = spin::Mutex::new([0; 7]);

pub(super) struct Change {
    pub piece: u8,
    pub range: Range<usize>,
    pub digest: [u8; 32],
}

// Raw control state: fresh, offered, retryable or submitted for each
// actual effect, then success and failure sinks. The channel keeps the
// sequence, generation and timeout. A failed *submitted* request is never
// a retry. Responses only enter here through the existing matched channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Quiet,
    Offer(usize),
    Sent,
    Complete(usize),
}

#[derive(Clone, Copy)]
enum Event {
    Poll,
    Submit,
    Busy,
    Saved,
    Failed,
}

type Controller = Machine<Signal, 5>;

fn controller(pieces: usize) -> Option<Controller> {
    Controller::derive(&specification(pieces)?, 0)
}

fn specification(pieces: usize) -> Option<Vec<[Edge<Signal>; 5]>> {
    if pieces > super::MAX_PIECES {
        return None;
    }
    let end = 4 * (pieces + 1);
    let edge = |next, output| Edge {
        next: next as u8,
        output,
    };
    let mut spec = Vec::new();
    spec.try_reserve_exact(end + 2).ok()?;
    for state in 0..end + 2 {
        let mut row = [edge(state, Signal::Quiet); 5];
        if state < end {
            let i = state / 4;
            let base = i * 4;
            match state % 4 {
                0 | 2 => row[Event::Poll as usize] = edge(base + 1, Signal::Offer(i)),
                1 => {
                    row[Event::Poll as usize] = edge(state, Signal::Offer(i));
                    row[Event::Submit as usize] = edge(base + 3, Signal::Sent);
                    row[Event::Busy as usize] = edge(base + 2, Signal::Quiet);
                }
                _ => {
                    row[Event::Saved as usize] = edge(base + 4, Signal::Complete(i));
                    row[Event::Failed as usize] = edge(end + 1, Signal::Complete(i));
                }
            }
        }
        spec.push(row);
    }
    Some(spec)
}

pub(super) struct Publication {
    program: Guarded<Signal, 5>,
    pub changes: Vec<Change>,
    payload: Protected<ROLES>,
    next: Index,
    done: News,
}

fn stage_payload(generation: u32, body: &[u8], index: &[u8]) -> Option<Protected<ROLES>> {
    // Balanced byte ranges may cross a UTF-8 character or a file boundary.
    // They are joined as bytes, never decoded separately.
    let boundary = |i: usize| i * (body.len() / CONTENT) + i.min(body.len() % CONTENT);
    let mut parts = [&[][..]; ROLES];
    let mut traffic = [[0; ROLES]; ROLES];
    for i in 0..CONTENT {
        let end = boundary(i + 1);
        parts[i] = &body[boundary(i)..end];
        // All changed files except possibly the last occupy PIECE_BYTES.
        // Price one (offset, length) pair of u16s per join inside a file.
        // The fixed StorageOS channel traffic is common to all layouts.
        if end < body.len() && end % PIECE_BYTES != 0 {
            traffic[i][i + 1] = 4;
        }
    }
    parts[INDEX] = index;
    // A content role cannot also prepare the index that publishes it.
    let contract = Contract {
        epoch: 1 + u64::from(generation),
        roles: core::array::from_fn(|i| {
            let (right, separate) = if i == INDEX {
                (2, (1 << CONTENT) - 1)
            } else {
                (1, 1 << INDEX)
            };
            Role {
                bytes: parts[i].len() as u32,
                needs: right,
                ceiling: right,
                separate,
            }
        }),
        traffic,
    };
    let plan = verify(&contract, &propose(&contract)?)?;
    let mut payload = Protected::pack(plan, parts)?;
    // Retire each original owner once, rebuilding from the other groups
    // and parity. No request is offered until all recovered bytes agree
    // with the caller. Nothing needs to be recovered again on a retry.
    for i in 0..ROLES {
        if payload.plan().owner(i) == i {
            payload.replace_owner(i)?;
        }
    }
    parts
        .iter()
        .enumerate()
        .all(|(i, &part)| payload.read(i) == Some(part))
        .then_some(payload)
}

impl Publication {
    pub(super) fn stage(
        next: Index,
        done: News,
        text: &[u8],
        mut changes: Vec<Change>,
    ) -> Result<Step, Why> {
        let index = next.encode().ok_or(Why::ListFull)?;
        // A full write can borrow the caller's slice. For a sparse edit
        // compact the changed files only, preserving their request order.
        let mut compact;
        let body = if changes.len() == text.len().div_ceil(PIECE_BYTES) {
            text
        } else {
            compact = Vec::with_capacity(changes.iter().map(|c| c.range.len()).sum());
            for c in &mut changes {
                let start = compact.len();
                compact.extend_from_slice(text.get(c.range.clone()).ok_or(Why::Damaged)?);
                c.range = start..compact.len();
            }
            compact.as_slice()
        };
        let payload = stage_payload(next.generation, body, &index).ok_or(Why::Damaged)?;
        let program = controller(changes.len())
            .and_then(|m| m.protect(file_payload_digest(&index), 1 + u64::from(next.generation)))
            .ok_or(Why::Damaged)?;
        Ok(Step::Write {
            publication: Box::new(Self {
                program,
                changes,
                payload,
                next,
                done,
            }),
        })
    }

    pub(super) fn submit(&mut self) -> bool {
        // The channel already accepted the request. On an undecodable
        // cursor keep the one outstanding slot until its reply is drained.
        // The latched error makes reply() invalidate the cached index.
        matches!(
            self.program.advance(Event::Submit as usize),
            Some(Signal::Sent) | None
        )
    }

    pub(super) fn busy(&mut self) {
        let _ = self.program.advance(Event::Busy as usize);
    }

    pub(super) fn reply(&mut self, success: bool) -> Option<usize> {
        let event = if success { Event::Saved } else { Event::Failed };
        match self.program.advance(event as usize)? {
            Signal::Complete(i) => Some(i),
            _ => None,
        }
    }

    pub(super) fn request(&mut self, report: bool) -> Option<Request> {
        let Signal::Offer(at) = self.program.advance(Event::Poll as usize)? else {
            return None;
        };
        if at == self.changes.len() {
            let bytes = self.payload.read_or_repair(INDEX)?;
            if bytes != self.next.encode()?.as_slice() {
                return None;
            }
            return Some(Request {
                file: String::from(INDEX_FILE),
                content: Some(bytes.to_vec()),
                report: false,
            });
        }
        let change = self.changes.get(at)?;
        let mut bytes = Vec::with_capacity(change.range.len());
        let mut offset = 0;
        for i in 0..CONTENT {
            let part = self.payload.read_or_repair(i)?;
            let from = change.range.start.saturating_sub(offset);
            let to = change.range.end.saturating_sub(offset).min(part.len());
            if from < to {
                bytes.extend_from_slice(&part[from..to]);
            }
            offset += part.len();
        }
        if file_payload_digest(&bytes) != change.digest {
            return None;
        }
        Some(Request {
            file: piece_file(change.piece),
            content: Some(bytes),
            report,
        })
    }

    pub(super) fn confirmed(self) -> (Index, News) {
        let plan = self.payload.plan();
        let mut owners = 0;
        for i in 0..ROLES {
            owners |= (plan.owner(i) as u64) << (i * 4);
        }
        let body = self.changes.last().map_or(0, |change| change.range.end);
        let mut last = CONFIRMED.lock();
        *last = [
            last[0].saturating_add(1),
            u64::from(self.next.generation),
            owners,
            body as u64,
            plan.parity() as u64,
            4 * (self.changes.len() as u64 + 1) + 2,
            self.program.states() as u64,
        ];
        (self.next, self.done)
    }
}
