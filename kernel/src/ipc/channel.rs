//! Channels (`abi::channel`): a pair of ends and, per direction,
//! a bounded byte queue and a bounded
//! queue of records (stage U-2). The queue into an end is that end's to take;
//! its holders are the queue's readers and the peer's holders its writers,
//! so the descriptor-table accounting, the armed threads and their wake-ups
//! are the pipe's. Each end also has the rights `SEND` and `RECV`, which only
//! narrow, and its creator's stamp. A record marks a run of queued bytes
//! with the objects `O` sent with them and the sender's stamp `S`; a receive
//! never crosses a record's boundary. The Kernel keeps the bytes, the
//! records, the holders and the rights; it never sleeps here and gives no
//! byte a Linux meaning (end of file, EPIPE, O_NONBLOCK, the atomic write
//! size, the control message formats are the personality's).
//!
//! The table of names (stage U-3, `Names`) maps opaque keys to an end and
//! the rights an opening gets. An entry lives while its owner end has a
//! holder; it may hold the end it names (a listener's sending end), so that
//! end stays held while the entry lives.
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::Bound;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use super::bell::End;
use super::channel_queue::{Pipe, PipeFdEndV1};
use crate::sync::Mutex;

pub(crate) const SEND: u8 = 1;
pub(crate) const RECV: u8 = 2;

const fn index(end: End) -> usize {
    match end {
        End::First => 0,
        End::Second => 1,
    }
}

/// Why an operation moved nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The end lacks the right.
    Right,
    /// Nothing can move now.
    WouldBlock,
    /// No holder keeps a peer that may receive.
    PeerGone,
    /// The bytes could not be copied.
    Fault,
    /// All or nothing of more than the queue into the peer holds: it never
    /// fits; or a record on a channel made without records.
    TooLong,
    /// The record a receive was checked against is no longer the next.
    Changed,
    /// The creating group holds its most channels or bytes.
    Quota,
    /// A live entry has the key (stage U-3).
    Exists,
    /// The named end has a right its entry does not give.
    Denied,
    /// The proposed record would keep a cycle of channel ends alive.
    Cycle,
}

/// What an end reports to an arming or a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) queued: usize,
    pub(crate) room: usize,
    pub(crate) rights: u8,
    pub(crate) peer_sends: bool,
    pub(crate) peer_receives: bool,
    pub(crate) peer_held: bool,
    /// The most bytes the next receive takes, and whether from a record.
    pub(crate) next: usize,
    pub(crate) next_record: bool,
    /// The record queue of the peer's direction has no free slot.
    pub(crate) records_full: bool,
}

impl Facts {
    /// Readable: bytes or a record queued, or no peer may send. Writable:
    /// room (and a record slot where records are kept), or no peer may
    /// receive. Hung up: no holder keeps the peer. Each only with the end's
    /// own right.
    fn readiness(self) -> (bool, bool, bool) {
        (
            self.rights & RECV != 0 && (self.queued != 0 || self.next_record || !self.peer_sends),
            self.rights & SEND != 0
                && (self.room != 0 && !self.records_full || !self.peer_receives),
            !self.peer_held,
        )
    }

    /// Use the same end and peer facts for data, shutdown and errors.
    /// A send-only end reports a missing reader as an error, not a hangup.
    pub(crate) fn poll_bits(self) -> u16 {
        use abi::poll_arm::{
            READY_ERR_V1, READY_HUP_V1, READY_READ_END_V1, READY_READ_V1, READY_WRITE_V1,
        };
        let (readable, writable, hung_up) = self.readiness();
        let mut bits = if readable { READY_READ_V1 } else { 0 };
        if writable {
            bits |= READY_WRITE_V1;
        }
        if self.rights & RECV != 0 {
            if hung_up {
                bits |= READY_HUP_V1;
            }
            if !self.peer_sends {
                bits |= READY_READ_END_V1;
            }
        } else if !self.peer_receives {
            bits |= READY_ERR_V1;
        }
        bits
    }
}

/// A run of queued bytes, at absolute positions of its direction's stream,
/// with what was sent with it.
#[derive(Debug)]
struct Record<O, S> {
    seq: u64,
    start: u64,
    end: u64,
    objects: Vec<O>,
    stamp: Option<S>,
    /// The first receive took the objects and the stamp.
    delivered: bool,
}

#[derive(Debug)]
struct Records<O, S> {
    /// Bytes taken since the queue began: the position of its head.
    taken: u64,
    next_seq: u64,
    list: VecDeque<Record<O, S>>,
}

impl<O, S> Records<O, S> {
    const fn new() -> Self {
        Self {
            taken: 0,
            next_seq: 0,
            list: VecDeque::new(),
        }
    }

    /// The segment the next receive takes from, given `queued` bytes: its
    /// length and the record it belongs to (else plain bytes before the
    /// next record).
    fn segment(&self, queued: usize) -> (usize, Option<&Record<O, S>>) {
        let head = self.taken;
        match self.list.front() {
            Some(r) if r.start <= head => (r.end.saturating_sub(head) as usize, Some(r)),
            Some(r) => (r.start.saturating_sub(head) as usize, None),
            None => (queued, None),
        }
    }
}

/// What one receive took.
#[derive(Debug)]
pub(crate) struct Taken<O, S> {
    pub(crate) count: usize,
    /// The whole length of the record it took from.
    pub(crate) record: Option<u64>,
    /// The record's objects (copies with a peek) and stamp, on its first
    /// receive.
    pub(crate) objects: Vec<O>,
    pub(crate) stamp: Option<S>,
    pub(crate) wake: Vec<u32>,
}

/// Serialize new record edges until the queue owns them. Removal only
/// deletes edges, so receives and retirement can proceed independently.
static RECORD_GRAPH: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy)]
pub(crate) struct ReceiveRequest {
    pub(crate) len: usize,
    pub(crate) peek: bool,
    pub(crate) truncate: bool,
    pub(crate) installs_objects: bool,
}

#[derive(Debug)]
pub(crate) enum ReceiveFailure<E> {
    Admission(E),
    Queue(Refusal),
}

type Charges = Mutex<BTreeMap<u32, (usize, u64)>>;

/// The channels and capacities each group created and has not seen gone.
static CHARGES: Charges = Mutex::new(BTreeMap::new());
/// The entries and key bytes each group published and has not seen gone.
static NAME_CHARGES: Charges = Mutex::new(BTreeMap::new());

/// A group's charge for one channel (or one entry of the table of names),
/// returned when it is gone.
#[derive(Debug)]
pub(crate) struct Charge {
    table: &'static Charges,
    group: u32,
    bytes: u64,
}

impl Charge {
    /// Charge `group` one channel of `bytes`, within `channels` channels and
    /// `limit` bytes.
    pub(crate) fn take(
        group: u32,
        bytes: u64,
        channels: usize,
        limit: u64,
    ) -> Result<Self, Refusal> {
        Self::take_in(&CHARGES, group, bytes, channels, limit)
    }

    /// Charge `group` one entry whose key has `bytes`, within `names`
    /// entries and `limit` bytes.
    pub(crate) fn take_name(
        group: u32,
        bytes: u64,
        names: usize,
        limit: u64,
    ) -> Result<Self, Refusal> {
        Self::take_in(&NAME_CHARGES, group, bytes, names, limit)
    }

    fn take_in(
        table: &'static Charges,
        group: u32,
        bytes: u64,
        most: usize,
        limit: u64,
    ) -> Result<Self, Refusal> {
        let mut charges = table.lock();
        let (count, held) = charges.get(&group).copied().unwrap_or((0, 0));
        if count >= most || held.saturating_add(bytes) > limit {
            return Err(Refusal::Quota);
        }
        charges.insert(group, (count + 1, held + bytes));
        Ok(Self {
            table,
            group,
            bytes,
        })
    }

    #[cfg(test)]
    pub(crate) fn held(group: u32) -> (usize, u64) {
        CHARGES.lock().get(&group).copied().unwrap_or((0, 0))
    }

    #[cfg(test)]
    pub(crate) fn names_held(group: u32) -> (usize, u64) {
        NAME_CHARGES.lock().get(&group).copied().unwrap_or((0, 0))
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut charges = self.table.lock();
        if let Some((count, held)) = charges.get_mut(&self.group) {
            *count = count.saturating_sub(1);
            *held = held.saturating_sub(self.bytes);
            if *count == 0 {
                charges.remove(&self.group);
            }
        }
    }
}

/// The number of the next channel. 0 and 1 name no object (a record without
/// one has 0, which a personality may show as 1).
static NUMBERS: AtomicU64 = AtomicU64::new(2);

/// The number may still name a retained range. Never wrap into a live
/// identity, even when its last descriptor is being detached.
fn next_number(numbers: &AtomicU64) -> Result<u64, Refusal> {
    numbers
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| Refusal::Quota)
}

#[test]
fn an_exhausted_channel_counter_never_reissues_a_number() {
    let numbers = AtomicU64::new(u64::MAX - 1);
    assert_eq!(next_number(&numbers), Ok(u64::MAX - 1));
    assert_eq!(next_number(&numbers), Err(Refusal::Quota));
    assert_eq!(next_number(&numbers), Err(Refusal::Quota));
    assert_eq!(numbers.load(Ordering::Relaxed), u64::MAX);
}

pub(crate) struct Channel<O = (), S = ()> {
    /// Its own number since the start, the same at both ends: only the
    /// Kernel can tell whether two descriptors name one channel.
    pub(crate) number: u64,
    /// The queue into each end.
    into: [Arc<Mutex<Pipe>>; 2],
    capacity: [usize; 2],
    rights: [AtomicU8; 2],
    /// The record queue into each end.
    records: [Mutex<Records<O, S>>; 2],
    record_limit: usize,
    /// Each end's creator.
    creators: [Option<S>; 2],
    /// The effective ids of a confined creator of a two-way channel: what
    /// its holders with the same ids may pass along.
    #[allow(dead_code, reason = "read by the Kernel's adapter, not the host tests")]
    pub(crate) private: Option<(u32, u32)>,
    /// The service a confined caller reached by its nomination (stage U-3):
    /// the server's process.
    #[allow(dead_code, reason = "read by the Kernel's adapter, not the host tests")]
    pub(crate) service: Option<u32>,
    /// The domain of an unrestricted maker of a one-way byte stream: its
    /// user may open either direction again there.
    maker: Option<u64>,
    /// An entry of the table of names is owned by each end.
    named: [AtomicBool; 2],
    _charge: Option<Charge>,
}

/// A poll enrollment retains the exact queue without retaining a channel
/// end, its records or the channel's resource charge.
#[derive(Clone)]
pub(crate) struct WaitQueue(Arc<Mutex<Pipe>>);

impl WaitQueue {
    pub(crate) fn same_queue(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn arm(&self, pid: u32, read: bool, write: bool) {
        let mut queue = self.0.lock();
        if read {
            queue.register_read_waiter(pid);
        }
        if write {
            queue.register_write_waiter(pid);
        }
    }

    pub(crate) fn disarm(&self, pid: u32, read: bool, write: bool) {
        let mut queue = self.0.lock();
        if read {
            queue.unregister_read_waiter(pid);
        }
        if write {
            queue.unregister_write_waiter(pid);
        }
    }
}

impl<O, S> core::fmt::Debug for Channel<O, S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Channel")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl<O: Clone, S: Clone> Channel<O, S> {
    pub(crate) fn with_records(
        capacity: [usize; 2],
        rights: [u8; 2],
        record_limit: usize,
        creators: [Option<S>; 2],
        private: Option<(u32, u32)>,
        charge: Option<Charge>,
    ) -> Result<Self, Refusal> {
        Ok(Self {
            number: next_number(&NUMBERS)?,
            into: [
                Arc::new(Mutex::new(Pipe::new())),
                Arc::new(Mutex::new(Pipe::new())),
            ],
            capacity,
            rights: [AtomicU8::new(rights[0]), AtomicU8::new(rights[1])],
            records: [Mutex::new(Records::new()), Mutex::new(Records::new())],
            record_limit,
            creators,
            private,
            service: None,
            maker: None,
            named: [AtomicBool::new(false), AtomicBool::new(false)],
            _charge: charge,
        })
    }

    /// The channel a confined caller made to the service it was nominated.
    pub(crate) fn reaching(mut self, server: Option<u32>) -> Self {
        self.service = server;
        self
    }

    pub(crate) fn made_in(mut self, domain: Option<u64>) -> Self {
        self.maker = domain;
        self
    }

    /// The queue into `end`.
    fn queue(&self, end: End) -> &Arc<Mutex<Pipe>> {
        &self.into[index(end)]
    }

    pub(crate) fn wait_queue(&self, end: End) -> WaitQueue {
        WaitQueue(self.queue(end).clone())
    }

    pub(crate) fn rights_of(&self, end: End) -> u8 {
        self.rights[index(end)].load(Ordering::Acquire)
    }

    /// One byte queue, no record stream. Both endpoints name it even
    /// after narrowing. Only the direction backed by that queue and the
    /// endpoint's current rights is available for new claims.
    pub(crate) fn byte_stream(&self, end: End) -> Option<(u64, bool, bool)> {
        let receives = self.capacity[index(end)] != 0;
        let sends = self.capacity[index(end.peer())] != 0;
        if receives == sends || self.takes_records() {
            return None;
        }
        let rights = self.rights_of(end);
        Some((
            self.number,
            receives && rights & RECV != 0,
            sends && rights & SEND != 0,
        ))
    }

    /// The end of this byte stream that a new description with a word
    /// `serves` answers for uses, for a holder of `end` in `domain`: its own
    /// end, or the other one where the maker's user holds it too.
    pub(crate) fn reopened(
        &self,
        end: End,
        domain: u64,
        serves: impl Fn(bool, bool) -> bool,
    ) -> Option<End> {
        let fits = |end| {
            self.byte_stream(end)
                .is_some_and(|(_, receives, sends)| serves(receives, sends))
        };
        if fits(end) {
            return Some(end);
        }
        (self.maker == Some(domain) && fits(end.peer())).then(|| end.peer())
    }

    /// Whether a holder keeps `end` (a table entry, a record, an entry of
    /// the table of names that holds it).
    pub(crate) fn held(&self, end: End) -> bool {
        self.queue(end).lock().read_end_refs != 0
    }

    /// Whether the queue into the end that receives from `end` keeps
    /// records.
    pub(crate) fn takes_records(&self) -> bool {
        self.record_limit != 0
    }

    /// `owner` owns an entry of the table of names: its last release looks
    /// the table up (`Names::forget`). Marked before the entry is checked,
    /// so a release that misses the mark came before the check.
    pub(crate) fn mark_named(&self, owner: End) {
        self.named[index(owner)].store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_named(&self, owner: End) -> bool {
        self.named[index(owner)].load(Ordering::SeqCst)
    }

    /// `end`'s creator.
    pub(crate) fn creator(&self, end: End) -> Option<&S> {
        self.creators[index(end)].as_ref()
    }

    /// One more holder of `end` (a table entry, or a record carrying it): a
    /// reader of its queue and a writer of its peer's.
    pub(crate) fn retain(&self, end: End) {
        self.queue(end).lock().retain_fd_end(PipeFdEndV1::Read);
        self.queue(end.peer())
            .lock()
            .retain_fd_end(PipeFdEndV1::Write);
    }

    /// One holder of `end` less; the threads to wake when it was the last
    /// (the peer's armed readers and writers). After the last, what was
    /// queued into `end` is dropped: the objects of its records are returned
    /// for the caller to release.
    pub(crate) fn release(&self, end: End) -> (Vec<u32>, Vec<O>) {
        let mut dropped = Vec::new();
        let mut wake = {
            let mut into = self.queue(end).lock();
            let wake = into.release_fd_end(PipeFdEndV1::Read);
            if into.read_end_refs == 0 {
                let mut records = self.records[index(end)].lock();
                records.taken = records.taken.wrapping_add(into.buf.len() as u64);
                into.buf.clear();
                for record in records.list.drain(..) {
                    if !record.delivered {
                        dropped.extend(record.objects);
                    }
                }
            }
            wake
        };
        wake.extend(
            self.queue(end.peer())
                .lock()
                .release_fd_end(PipeFdEndV1::Write),
        );
        (wake, dropped)
    }

    pub(crate) fn facts(&self, end: End) -> Facts {
        let (queued, held, next, next_record) = {
            let into = self.queue(end).lock();
            let records = self.records[index(end)].lock();
            let (next, record) = records.segment(into.buf.len());
            (
                into.buf.len(),
                into.write_end_refs != 0,
                next,
                record.is_some(),
            )
        };
        let (room, records_full) = {
            let into = self.queue(end.peer()).lock();
            let records = self.records[index(end.peer())].lock();
            (
                self.capacity[index(end.peer())].saturating_sub(into.buf.len()),
                self.record_limit != 0 && records.list.len() >= self.record_limit,
            )
        };
        let peer = self.rights_of(end.peer());
        Facts {
            queued,
            room,
            rights: self.rights_of(end),
            peer_sends: held && peer & SEND != 0,
            peer_receives: held && peer & RECV != 0,
            peer_held: held,
            next,
            next_record,
            records_full,
        }
    }

    /// How many of the caller's `length` bytes a send copies in now: at most
    /// the room in the queue into the peer, so a caller never makes the
    /// Kernel hold more than that queue's capacity. Decided before any
    /// allocation or copy: no right, no peer that may receive, a record
    /// where none may be, all or nothing beyond the capacity, or nothing
    /// that fits now (a record also needs a free slot).
    pub(crate) fn send_plan(
        &self,
        end: End,
        length: u64,
        all: bool,
        record: bool,
    ) -> Result<usize, Refusal> {
        let facts = self.facts(end);
        if facts.rights & SEND == 0 {
            return Err(Refusal::Right);
        }
        if !facts.peer_receives {
            return Err(Refusal::PeerGone);
        }
        if record && self.record_limit == 0 {
            return Err(Refusal::TooLong);
        }
        let capacity = self.capacity[index(end.peer())] as u64;
        if all && length > capacity {
            return Err(Refusal::TooLong);
        }
        if record && facts.records_full {
            return Err(Refusal::WouldBlock);
        }
        let take = length.min(facts.room as u64) as usize;
        if length != 0 && (take == 0 || all && (take as u64) < length) {
            return Err(Refusal::WouldBlock);
        }
        Ok(take)
    }

    /// The record's objects arrive with their held references. The caller
    /// receives them back on any refusal, outside the graph lock.
    #[allow(clippy::type_complexity)]
    pub(crate) fn send_acyclic(
        &self,
        end: End,
        bytes: &[u8],
        all: bool,
        record: Option<(Vec<O>, Option<S>)>,
        channel_of: impl Fn(&O) -> Option<&Arc<Self>>,
    ) -> Result<(usize, Vec<u32>), (Refusal, Option<Vec<O>>)> {
        let graph = record
            .as_ref()
            .filter(|(objects, _)| objects.iter().any(|object| channel_of(object).is_some()))
            .map(|_| RECORD_GRAPH.lock());
        if graph.is_some()
            && let Some((objects, _)) = &record
            && let Err(error) = self.check_graph(objects, &channel_of)
        {
            return Err((error, record.map(|(objects, _)| objects)));
        }
        let result = self.send_record(end, bytes, all, record);
        drop(graph);
        result
    }

    fn check_graph(
        &self,
        objects: &[O],
        channel_of: &impl Fn(&O) -> Option<&Arc<Self>>,
    ) -> Result<(), Refusal> {
        const MAX_REFERENCES: usize = 4096;
        let mut pending = Vec::new();
        let mut visited = Vec::new();
        let mut fault = false;
        let mut push = |pending: &mut Vec<Arc<Self>>, object: &O| {
            if let Some(channel) = channel_of(object) {
                if pending.len() >= MAX_REFERENCES || pending.try_reserve(1).is_err() {
                    fault = true;
                } else {
                    pending.push(channel.clone());
                }
            }
        };
        for object in objects {
            push(&mut pending, object);
        }
        while let Some(channel) = pending.pop() {
            if core::ptr::eq(self, channel.as_ref()) {
                return Err(Refusal::Cycle);
            }
            if visited.iter().any(|seen| Arc::ptr_eq(seen, &channel)) {
                continue;
            }
            if visited.len() >= MAX_REFERENCES || visited.try_reserve(1).is_err() {
                return Err(Refusal::Quota);
            }
            channel.each_object(|object| push(&mut pending, object));
            visited.push(channel);
        }
        if fault { Err(Refusal::Quota) } else { Ok(()) }
    }

    /// As `send`; with `record` = (objects, stamp) the queued bytes are one
    /// record carrying them (it may be empty). A refusal returns the
    /// objects.
    #[allow(clippy::type_complexity)]
    pub(crate) fn send_record(
        &self,
        end: End,
        bytes: &[u8],
        all_or_nothing: bool,
        record: Option<(Vec<O>, Option<S>)>,
    ) -> Result<(usize, Vec<u32>), (Refusal, Option<Vec<O>>)> {
        let back = |refusal, record: Option<(Vec<O>, Option<S>)>| {
            Err((refusal, record.map(|(objects, _)| objects)))
        };
        if self.rights_of(end) & SEND == 0 {
            return back(Refusal::Right, record);
        }
        if !self.facts(end).peer_receives {
            return back(Refusal::PeerGone, record);
        }
        if record.is_none() && bytes.is_empty() {
            return Ok((0, Vec::new()));
        }
        if record.is_some() && self.record_limit == 0 {
            return back(Refusal::TooLong, record);
        }
        let capacity = self.capacity[index(end.peer())];
        let mut into = self.queue(end.peer()).lock();
        let mut records = self.records[index(end.peer())].lock();
        let full = record.is_some() && records.list.len() >= self.record_limit;
        let free = capacity.saturating_sub(into.buf.len());
        let taken = match abi::fifo_bytes::write_prefix(bytes, free, all_or_nothing) {
            Some(taken) if !full => taken,
            _ => {
                drop(records);
                drop(into);
                return back(Refusal::WouldBlock, record);
            }
        };
        if record.is_none() && taken.is_empty() {
            return Ok((0, Vec::new()));
        }
        let start = records.taken.wrapping_add(into.buf.len() as u64);
        into.buf.extend(taken.iter().copied());
        if let Some((objects, stamp)) = record {
            let seq = records.next_seq;
            records.next_seq = seq.wrapping_add(1);
            records.list.push_back(Record {
                seq,
                start,
                end: start + taken.len() as u64,
                objects,
                stamp,
                delivered: false,
            });
        }
        Ok((taken.len(), into.read_waiters_snapshot()))
    }

    /// The objects the next receive of `end` would deliver (copies) and the
    /// record's sequence, when it would deliver any.
    pub(crate) fn head_objects(&self, end: End) -> Option<(u64, Vec<O>)> {
        let into = self.queue(end).lock();
        let records = self.records[index(end)].lock();
        match records.segment(into.buf.len()) {
            (_, Some(r)) if !r.delivered && !r.objects.is_empty() => {
                Some((r.seq, r.objects.clone()))
            }
            _ => None,
        }
    }

    /// Admit the exact head before the destructive copy. A peer may change
    /// it before commit, in which case both admission and preparation repeat.
    pub(crate) fn recv_checked<E, Write>(
        &self,
        end: End,
        request: ReceiveRequest,
        mut admit: impl FnMut(&[O]) -> Result<(), E>,
        prepare: impl Fn() -> Result<Write, E>,
    ) -> Result<Taken<O, S>, ReceiveFailure<E>>
    where
        Write: FnOnce(&[u8]) -> Result<(), ()>,
    {
        let mut retries = 0;
        loop {
            let head = if request.installs_objects {
                self.head_objects(end)
            } else {
                None
            };
            if let Some((_, objects)) = &head {
                admit(objects).map_err(ReceiveFailure::Admission)?;
            }
            let copy = prepare().map_err(ReceiveFailure::Admission)?;
            match self.recv(
                end,
                request.len,
                request.peek,
                request.truncate,
                request.installs_objects,
                head.map(|(seq, _)| seq),
                copy,
            ) {
                Err(Refusal::Changed) if retries < 8 => retries += 1,
                result => return result.map_err(ReceiveFailure::Queue),
            }
        }
    }

    /// Take (or with `peek` copy) up to `len` bytes queued for `end` through
    /// `copy`, which sees them in order and may refuse (nothing is taken),
    /// never past a record's boundary. With `truncate` the rest of the
    /// record is dropped. The first receive of a record takes its objects
    /// and stamp; a caller that `installs` them names with `expect` the
    /// record whose objects it checked (`head_objects`), else the receive is
    /// refused as `Changed`. Zero bytes and no record: the queue is empty
    /// and no holder keeps a peer that may send.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn recv(
        &self,
        end: End,
        len: usize,
        peek: bool,
        truncate: bool,
        installs: bool,
        expect: Option<u64>,
        copy: impl FnOnce(&[u8]) -> Result<(), ()>,
    ) -> Result<Taken<O, S>, Refusal> {
        if self.rights_of(end) & RECV == 0 {
            return Err(Refusal::Right);
        }
        let peer_sends = self.facts(end).peer_sends;
        let mut into = self.queue(end).lock();
        let mut records = self.records[index(end)].lock();
        let head = records.taken;
        let (available, record) = records.segment(into.buf.len());
        let record = record.map(|r| (r.seq, r.start, r.end, r.delivered, r.objects.is_empty()));
        let first = record.is_some_and(|(_, _, _, delivered, _)| !delivered);
        if installs
            && first
            && record.is_some_and(|(seq, _, _, _, none)| !none && expect != Some(seq))
        {
            return Err(Refusal::Changed);
        }
        let mut taken = Taken {
            count: 0,
            record: record.map(|(_, start, end, _, _)| end - start),
            objects: Vec::new(),
            stamp: None,
            wake: Vec::new(),
        };
        if record.is_none() && available == 0 {
            if len == 0 || !peer_sends {
                return Ok(taken);
            }
            return Err(Refusal::WouldBlock);
        }
        let count = len.min(available);
        if count != 0 {
            copy(&into.buf.make_contiguous()[..count]).map_err(|()| Refusal::Fault)?;
        }
        taken.count = count;
        if first {
            let r = records.list.front_mut().expect("the record just found");
            taken.stamp = r.stamp.clone();
            if peek {
                taken.objects = r.objects.clone();
            } else {
                taken.objects = core::mem::take(&mut r.objects);
                r.delivered = true;
            }
        }
        if peek {
            return Ok(taken);
        }
        let mut drop_bytes = count;
        if let Some((_, _, end, _, _)) = record
            && (truncate || head + count as u64 >= end)
        {
            drop_bytes = (end - head) as usize;
            records.list.pop_front();
        }
        into.buf.drain(..drop_bytes);
        records.taken = head.wrapping_add(drop_bytes as u64);
        taken.wake = into.write_waiters_snapshot();
        Ok(taken)
    }

    /// Keep only `keep` of `end`'s rights; the peer's armed threads to wake.
    pub(crate) fn narrow(&self, end: End, keep: u8) -> Vec<u32> {
        self.rights[index(end)].fetch_and(keep, Ordering::AcqRel);
        let mut wake = self.queue(end.peer()).lock().read_waiters_snapshot();
        wake.extend(self.queue(end).lock().write_waiters_snapshot());
        wake
    }

    #[cfg(test)]
    pub(crate) fn readiness(&self, end: End) -> (bool, bool, bool) {
        self.facts(end).readiness()
    }

    /// The objects queued into either end (to follow references).
    pub(crate) fn each_object(&self, mut each: impl FnMut(&O)) {
        for records in &self.records {
            for record in records.lock().list.iter() {
                record.objects.iter().for_each(&mut each);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn new(capacity: [usize; 2], rights: [u8; 2]) -> Self {
        Self::with_records(capacity, rights, 0, [None, None], None, None).unwrap()
    }

    #[cfg(test)]
    pub(crate) fn send(
        &self,
        end: End,
        bytes: &[u8],
        all_or_nothing: bool,
    ) -> Result<(usize, Vec<u32>), Refusal> {
        self.send_record(end, bytes, all_or_nothing, None)
            .map_err(|(refusal, _)| refusal)
    }
}

/// An entry of the table of names (stage U-3).
#[derive(Debug)]
pub(crate) struct Named<O, S> {
    pub(crate) channel: Arc<Channel<O, S>>,
    /// The end whose holders keep the entry.
    pub(crate) owner: End,
    /// The end an opening gets, with no right beyond `rights`.
    pub(crate) end: End,
    pub(crate) rights: u8,
    /// The entry is a holder of `end`.
    pub(crate) holds: bool,
    /// Who published it, as the Kernel saw it then, and its thread group.
    pub(crate) publisher: Option<S>,
    pub(crate) group: u32,
    _charge: Option<Charge>,
}

impl<O, S> Named<O, S> {
    pub(crate) fn new(
        channel: Arc<Channel<O, S>>,
        owner: End,
        peer: bool,
        holds: bool,
        publisher: (Option<S>, u32),
        charge: Option<Charge>,
    ) -> Self {
        let end = if peer { owner.peer() } else { owner };
        let rights = channel.rights[index(end)].load(Ordering::Acquire);
        Self {
            channel,
            owner,
            end,
            rights,
            holds,
            publisher: publisher.0,
            group: publisher.1,
            _charge: charge,
        }
    }

    /// Whether an opening may hold the named end: rights only narrow, so an
    /// end that kept a right the entry does not give is refused.
    pub(crate) fn opens(&self) -> Result<(), Refusal> {
        let now = self.channel.rights[index(self.end)].load(Ordering::Acquire);
        if now & !self.rights != 0 {
            Err(Refusal::Denied)
        } else {
            Ok(())
        }
    }
}

/// The table of names: opaque keys, each naming an end. The Kernel only
/// compares keys.
pub(crate) struct Names<O, S> {
    map: BTreeMap<Vec<u8>, Named<O, S>>,
}

impl<O: Clone, S: Clone> Names<O, S> {
    pub(crate) const fn new() -> Self {
        Self {
            map: BTreeMap::new(),
        }
    }

    /// Put `named` under `key`: refused while a live entry has the key, or
    /// when no holder keeps its owner end any more (the entry is returned).
    /// An entry that holds its end retains it here.
    #[allow(clippy::result_large_err)]
    pub(crate) fn publish(
        &mut self,
        key: Vec<u8>,
        named: Named<O, S>,
    ) -> Result<(), (Refusal, Named<O, S>)> {
        named.channel.mark_named(named.owner);
        if !named.channel.held(named.owner) {
            return Err((Refusal::Right, named));
        }
        if self.map.contains_key(&key) {
            return Err((Refusal::Exists, named));
        }
        if named.holds {
            named.channel.retain(named.end);
        }
        self.map.insert(key, named);
        Ok(())
    }

    pub(crate) fn get(&self, key: &[u8]) -> Option<&Named<O, S>> {
        self.map.get(key)
    }

    /// Whether a key starts with `prefix` (the bytes are only compared).
    pub(crate) fn has_prefix(&self, prefix: &[u8]) -> bool {
        self.map
            .range::<[u8], _>((Bound::Included(prefix), Bound::Unbounded))
            .next()
            .is_some_and(|(key, _)| key.starts_with(prefix))
    }

    /// Release a holder, all of the records it kept, and the names whose
    /// owners have gone. Dropping a transitive record never recurses.
    pub(crate) fn release_end(
        names: &Mutex<Self>,
        channel: &Channel<O, S>,
        end: End,
        edge_of: impl Fn(&O) -> Option<(&Arc<Channel<O, S>>, End)>,
        release_other: impl Fn(&O) -> Vec<u32>,
    ) -> Vec<u32> {
        let names_of = |channel: &Channel<O, S>, end| {
            if !channel.is_named(end) || channel.held(end) {
                Vec::new()
            } else {
                names.lock().forget(channel, end)
            }
        };
        let (mut wake, mut dropped) = channel.release(end);
        let mut gone = names_of(channel, end);
        loop {
            if let Some(named) = gone.pop() {
                if named.holds {
                    let (more_wake, more) = named.channel.release(named.end);
                    wake.extend(more_wake);
                    dropped.extend(more);
                    gone.extend(names_of(&named.channel, named.end));
                }
                continue;
            }
            let Some(entry) = dropped.pop() else { break };
            if let Some((channel, end)) = edge_of(&entry) {
                let (more_wake, more) = channel.release(end);
                wake.extend(more_wake);
                dropped.extend(more);
                gone.extend(names_of(channel, end));
            } else {
                wake.extend(release_other(&entry));
            }
        }
        wake
    }

    /// The entries `owner` of `channel` keeps, removed after its last holder
    /// went. The caller releases the ends they held, outside the table.
    pub(crate) fn forget(&mut self, channel: &Channel<O, S>, owner: End) -> Vec<Named<O, S>> {
        let mut gone = Vec::new();
        let keys: Vec<Vec<u8>> = self
            .map
            .iter()
            .filter(|(_, n)| core::ptr::eq(&*n.channel, channel) && n.owner == owner)
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            if let Some(named) = self.map.remove(&key) {
                gone.push(named);
            }
        }
        gone
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}
