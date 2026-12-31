//! Pending notifications and the one selected delivery of each task.
use abi::errno::{EBUSY, ESTALE};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use abi::signal_upcall::{SIGCHLD, TakenV1};

use alloc::vec::Vec;
use core::sync::atomic::AtomicUsize;

// This hint avoids a registry lookup on ordinary returns. It names no
// execution. Only events of the live task's bank are ever eligible.
static ARMED_COUNTERS: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn counters_active() -> bool {
    ARMED_COUNTERS.load(Ordering::Acquire) != 0
}

#[derive(Default)]
struct Bank {
    serial: u64,
    slots: Vec<Slot>,
    group: Option<Mailbox>,
    // A group still owns its offers when it did not request sender data.
    // A member taking one also invalidates its dormant sender record.
    pending: u64,
    // A plain group event and a child exit occupy the same pending bit.
    // Keep the first record until it is consumed, including across exec.
    notice: Option<Arc<Notice>>,
    // A user copy reserves the bit until its attempt is dropped. A
    // discard invalidates the attempt without freeing its reservation.
    copying: u64,
    valid: u64,
    saved: u64,
    reserved_for_successor: bool,
}

#[derive(Default)]
struct Slot {
    current: Option<Edge>,
    ready: Option<Edge>,
}

struct Edge {
    info: TakenV1,
    serial: u64,
    // A claim uses the latest generation, but an existing queue
    // position can predate it.
    arrival: u64,
    tick: u64,
    fold_offer: bool,
    join_earlier: bool,
    outcome: Option<Outcome>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Delivered,
    Joined,
    Discarded,
}

impl Edge {
    fn combined(&self, earlier: &Self) -> TakenV1 {
        let mut info = self.info;
        info.status = (info.status as u32)
            .saturating_add(earlier.info.status as u32)
            .saturating_add(1) as i32;
        info
    }

    fn due(&self, now: u64) -> bool {
        self.outcome.is_none() && self.tick <= now
    }

    fn retire(&mut self, outcome: Outcome) -> bool {
        if self.outcome.is_some() {
            return false;
        }
        self.outcome = Some(outcome);
        ARMED_COUNTERS.fetch_sub(1, Ordering::AcqRel);
        true
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        self.retire(Outcome::Discarded);
    }
}

impl Slot {
    fn claim(&mut self, serial: u64, paired: Option<u64>, outcome: Outcome) -> bool {
        if let Some(earlier) = paired {
            let (Some(a), Some(b)) = (&mut self.ready, &mut self.current) else {
                return false;
            };
            if a.serial != earlier
                || b.serial != serial
                || a.outcome.is_some()
                || b.outcome.is_some()
            {
                return false;
            }
            a.retire(outcome);
            return b.retire(outcome);
        }
        [&mut self.ready, &mut self.current]
            .into_iter()
            .flatten()
            .any(|edge| edge.serial == serial && edge.retire(outcome))
    }
}

// Both coordinates are part of a selection. An edge created between
// selection and completion of a user copy keeps its own delivery.
#[derive(Clone, Copy)]
pub(crate) struct Sample {
    tick: u64,
    through: u64,
}

impl Bank {
    fn clear_pending(&mut self, bit: u64) {
        self.pending &= !bit;
        self.saved &= !bit;
        self.valid &= !bit;
        if bit & (1 << (SIGCHLD - 1)) != 0 {
            self.notice = None;
        }
    }

    fn join(&mut self, sample: Sample, channel: u32, first: u64, discard: bool) {
        for slot in &mut self.slots {
            for edge in [&mut slot.ready, &mut slot.current].into_iter().flatten() {
                if edge.join_earlier
                    && edge.serial <= sample.through
                    && edge.info.signo == channel
                    && edge.tick >= first
                    && edge.due(sample.tick)
                {
                    edge.retire(if discard {
                        Outcome::Discarded
                    } else {
                        Outcome::Joined
                    });
                }
            }
        }
    }
}

// Only slot growth may allocate. A re-arm, cancellation, copy attempt or
// wake uses existing space. A copy attempt refers to an exact bank and
// serial. No guard crosses the copy or any wake.
#[derive(Clone, Default)]
pub(crate) struct Counters(Arc<spin::Mutex<Bank>>);

impl Counters {
    #[cfg(not(test))]
    pub(crate) fn prepare() -> Result<Self, isize> {
        Arc::try_new(spin::Mutex::new(Bank::default()))
            .map(Self)
            .map_err(|_| -abi::errno::ENOMEM)
    }

    fn replace(
        &self,
        slot: usize,
        channel: u32,
        tick: u64,
        cookie: u64,
        flags: u64,
        now: u64,
    ) -> Result<isize, isize> {
        let keep = flags & abi::signal_upcall::COUNTER_KEEP_READY_V1 != 0;
        let mut bank = self.0.lock();
        if slot >= bank.slots.len() {
            if channel == 0 {
                return Ok(0);
            }
            let extra = slot + 1 - bank.slots.len();
            bank.slots
                .try_reserve_exact(extra)
                .map_err(|_| -abi::errno::ENOMEM)?;
            bank.slots.resize_with(slot + 1, Slot::default);
        }
        let event = if channel == 0 {
            None
        } else {
            let serial = bank.serial.checked_add(1).ok_or(-abi::errno::EAGAIN)?;
            bank.serial = serial;
            ARMED_COUNTERS.fetch_add(1, Ordering::AcqRel);
            Some(Edge {
                info: TakenV1 {
                    signo: channel,
                    code: abi::signal_upcall::COUNTER_EVENT_V1,
                    pid: cookie as u32,
                    uid: (cookie >> 32) as u32,
                    ..TakenV1::default()
                },
                serial,
                arrival: serial,
                tick,
                fold_offer: flags & abi::signal_upcall::COUNTER_FOLD_OFFER_V1 != 0,
                join_earlier: flags & abi::signal_upcall::COUNTER_JOIN_EARLIER_V1 != 0,
                outcome: None,
            })
        };
        let slot = &mut bank.slots[slot];
        let mut retained = 0;
        if !keep {
            slot.ready = None;
        } else {
            let ready = slot.ready.as_ref().filter(|edge| edge.due(now));
            if let Some(current) = slot.current.as_mut().filter(|edge| edge.due(now)) {
                if let Some(earlier) = ready {
                    if earlier.info.signo != current.info.signo {
                        return Err(-abi::errno::EAGAIN);
                    }
                    current.info = current.combined(earlier);
                    (current.tick, current.arrival) =
                        (current.tick, current.arrival).min((earlier.tick, earlier.arrival));
                }
                slot.ready = slot.current.take();
                retained = 1;
            } else if ready.is_some() {
                retained = 2;
            }
        }
        slot.current = event;
        Ok(retained)
    }

    fn discard_ready(&self, set: u64, now: u64) {
        if now == 0 {
            return;
        }
        for slot in &mut self.0.lock().slots {
            for edge in [&mut slot.ready, &mut slot.current].into_iter().flatten() {
                if edge.due(now) && set & (1u64 << (edge.info.signo - 1)) != 0 {
                    edge.retire(Outcome::Discarded);
                }
            }
        }
    }

    fn first(&self, set: u64, now: u64, include_group: bool) -> Option<Selection> {
        if set == 0 {
            return None;
        }
        let bank = self.0.lock();
        let sample = Sample {
            tick: now,
            through: bank.serial,
        };
        let direct = if include_group {
            bank.group
                .as_ref()
                .and_then(|mailbox| mailbox.first(set, Some((self.clone(), sample))))
        } else {
            None
        };
        if now == 0 {
            return direct;
        }
        let mut first: Option<(usize, &Edge)> = None;
        for (index, slot) in bank.slots.iter().enumerate() {
            for edge in [&slot.ready, &slot.current].into_iter().flatten() {
                if edge.due(now)
                    && set & (1u64 << (edge.info.signo - 1)) != 0
                    && first.is_none_or(|(_, old)| {
                        (edge.info.signo, edge.tick, edge.arrival)
                            < (old.info.signo, old.tick, old.arrival)
                    })
                {
                    first = Some((index, edge));
                }
            }
        }
        let counter = first.map(|(index, event)| {
            // A competing copy can still fail or claim an earlier edge.
            // Snapshot both serials without retiring either until commit.
            let slot = &bank.slots[index];
            let (serial, paired, info) = match (&slot.ready, &slot.current) {
                (Some(a), Some(b)) if a.due(now) && b.due(now) && a.info.signo == b.info.signo => {
                    (b.serial, Some(a.serial), b.combined(a))
                }
                _ => (event.serial, None, event.info),
            };
            Selection::Counter {
                bank: self.clone(),
                sample,
                index,
                tick: event.tick,
                serial,
                paired,
                info,
            }
        });
        counter
            .into_iter()
            .chain(direct)
            .min_by_key(Selection::order)
    }
}

pub(crate) enum Selection {
    Child(Arc<Notice>),
    Sender {
        mailbox: Mailbox,
        shared: Option<(Counters, Sample)>,
        serial: u64,
        tick: u64,
        info: TakenV1,
    },
    Counter {
        bank: Counters,
        sample: Sample,
        index: usize,
        tick: u64,
        serial: u64,
        paired: Option<u64>,
        info: TakenV1,
    },
}

impl Selection {
    pub(crate) fn info(&self) -> TakenV1 {
        match self {
            Self::Child(item) => item.info(),
            Self::Sender { info, .. } | Self::Counter { info, .. } => *info,
        }
    }

    fn order(&self) -> (u32, u64) {
        let tick = match self {
            Self::Sender { tick, .. } | Self::Counter { tick, .. } => *tick,
            Self::Child(_) => 0,
        };
        (self.info().signo, tick)
    }

    pub(crate) fn claim(&self) -> bool {
        self.finish(false)
    }

    fn finish(&self, discard: bool) -> bool {
        match self {
            Self::Child(item) => item.claim(),
            Self::Sender {
                mailbox,
                serial,
                tick,
                info,
                shared,
            } => {
                let Some((counters, sample)) = shared else {
                    return mailbox.claim(*serial);
                };
                // As at selection and registration, bank precedes mailbox.
                let mut bank = counters.0.lock();
                if !mailbox.claim(*serial) {
                    return false;
                }
                bank.join(*sample, info.signo, *tick, discard);
                true
            }
            Self::Counter {
                bank,
                sample,
                index,
                serial,
                paired,
                tick,
                info,
            } => {
                let mut bank = bank.0.lock();
                let result = if discard {
                    Outcome::Discarded
                } else {
                    Outcome::Delivered
                };
                if !bank.slots[*index].claim(*serial, *paired, result) {
                    return false;
                }
                bank.join(*sample, info.signo, *tick, discard);
                true
            }
        }
    }
}

/// A group-directed event may be offered to multiple tasks, but belongs
/// to exactly one task after successful consumption.
pub(crate) struct Notice {
    info: TakenV1,
    claimed: AtomicBool,
}

impl Notice {
    pub(crate) fn unrecorded() -> Self {
        Self {
            info: TakenV1 {
                signo: SIGCHLD,
                code: abi::signal_upcall::SI_USER,
                ..TakenV1::default()
            },
            claimed: AtomicBool::new(false),
        }
    }

    pub(crate) fn new(record: abi::child_exit::RecordV1, uid: u32) -> Self {
        Self {
            info: TakenV1 {
                signo: SIGCHLD,
                code: record.kind as i32,
                pid: record.pid,
                uid,
                status: record.status,
                reserved: 0,
            },
            claimed: AtomicBool::new(false),
        }
    }

    pub(crate) fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn info(&self) -> TakenV1 {
        self.info
    }
}

#[derive(Clone, Copy)]
pub(crate) enum PendingSignal {
    Fatal(u32),
    Handler {
        sig: u32,
        mask: u64,
        child: Option<TakenV1>,
    },
}

#[derive(Clone, Copy)]
struct Suspension<I> {
    identity: I,
    restore: u64,
    pending: Option<PendingSignal>,
}

/// Fate of an offered event after checking admission on the live state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    Queued,
    Discarded,
    Fatal,
}

/// Direct notifications are charged once at opt-in. One table per member
/// and one per execution group. Repeated channels cannot exhaust the
/// separate reservation for coalescing channels.
const BURST: usize = abi::signal_upcall::CAPTURE_BURST_V1;

struct Direct {
    info: TakenV1,
    serial: u64,
    tick: u64,
}

struct Offers {
    items: Vec<Direct>,
    serial: u64,
    multiple: u64,
}

#[derive(Clone)]
pub(crate) struct Mailbox(Arc<spin::Mutex<Offers>>);

impl Mailbox {
    fn prepare(multiple: u64) -> Result<Self, isize> {
        let mut items = Vec::new();
        items
            .try_reserve_exact(64 + BURST)
            .map_err(|_| -abi::errno::ENOMEM)?;
        let offers = spin::Mutex::new(Offers {
            items,
            serial: 0,
            multiple,
        });
        #[cfg(not(test))]
        let offers = Arc::try_new(offers).map_err(|_| -abi::errno::ENOMEM)?;
        #[cfg(test)]
        let offers = Arc::new(offers);
        Ok(Self(offers))
    }

    fn enqueue(&self, info: TakenV1, tick: u64) -> Result<(), isize> {
        let mut table = self.0.lock();
        let repeated = |item: &Direct| table.multiple & (1 << (item.info.signo - 1)) != 0;
        if table.multiple & (1 << (info.signo - 1)) == 0 {
            if table.items.iter().any(|item| item.info.signo == info.signo) {
                return Ok(());
            }
        } else if table.items.iter().filter(|item| repeated(item)).count() == BURST {
            return Err(-abi::errno::EAGAIN);
        }
        let serial = table.serial.checked_add(1).ok_or(-abi::errno::EAGAIN)?;
        table.serial = serial;
        table.items.push(Direct { info, serial, tick });
        Ok(())
    }

    fn mask(&self) -> u64 {
        self.0
            .lock()
            .items
            .iter()
            .fold(0, |mask, entry| mask | 1 << (entry.info.signo - 1))
    }

    fn discard(&self, set: u64) {
        self.0
            .lock()
            .items
            .retain(|entry| set & (1 << (entry.info.signo - 1)) == 0);
    }

    fn claim(&self, serial: u64) -> bool {
        let mut table = self.0.lock();
        let Some(index) = table.items.iter().position(|item| item.serial == serial) else {
            return false;
        };
        table.items.remove(index);
        true
    }

    fn first(&self, set: u64, shared: Option<(Counters, Sample)>) -> Option<Selection> {
        let table = self.0.lock();
        let first = table
            .items
            .iter()
            .filter(|entry| set & (1 << (entry.info.signo - 1)) != 0)
            .min_by_key(|entry| (entry.info.signo, entry.serial))?;
        Some(Selection::Sender {
            mailbox: self.clone(),
            shared,
            serial: first.serial,
            tick: first.tick,
            info: first.info,
        })
    }
}

#[derive(Clone, Default)]
struct Origins {
    active: bool,
    multiple: u64,
    member: Option<Mailbox>,
    carry: bool,
    // Member records from the immediate predecessor. Group records
    // have a separate survival mask, shared by every possible taker.
    saved: Option<u64>,
}

/// Plain bits retain the address that owns them, independently of the
/// optional record returned to userspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PendingSlot {
    Local,
    Member,
    Group,
}

/// A read pins its exact bank, never a lock. Dropping a failed attempt
/// releases only its reservation. It cannot republish a discarded event.
pub(crate) struct PendingCopy {
    bank: Counters,
    pub(crate) sig: u32,
    pub(crate) slot: PendingSlot,
    pub(crate) event: Option<Selection>,
    private_serial: u64,
}

impl PendingCopy {
    pub(crate) fn info(&self) -> TakenV1 {
        self.event.as_ref().map_or_else(
            || TakenV1 {
                signo: self.sig,
                code: abi::signal_upcall::SI_USER,
                ..TakenV1::default()
            },
            Selection::info,
        )
    }
}

impl Drop for PendingCopy {
    fn drop(&mut self) {
        if self.slot == PendingSlot::Group {
            let bit = 1u64 << (self.sig - 1);
            let mut bank = self.bank.0.lock();
            bank.copying &= !bit;
            bank.valid &= !bit;
        }
    }
}

/// Linux supplies its admissible signal set, default disposition and which
/// number carries a child event. The task owns the actual pending state,
/// temporary mask and selected delivery bound to its execution identity.
#[derive(Clone)]
pub(crate) struct TaskSignals<I> {
    mask: u64,
    handled: u64,
    ignored: u64,
    pending: u64,
    member_pending: u64,
    origins: Origins,
    counters: Counters,
    sampled: u64,
    // Only the owner of this execution can issue its OP_TAKE. A discard
    // during its copy must also invalidate the private selection.
    private_copy: u64,
    private_serial: u64,
    suspension: Option<Suspension<I>>,
}

impl<I: Copy + Eq> TaskSignals<I> {
    pub(crate) fn new() -> Self {
        Self {
            mask: 0,
            handled: 0,
            ignored: 0,
            pending: 0,
            member_pending: 0,
            origins: Origins::default(),
            counters: Counters::default(),
            sampled: 0,
            private_copy: 0,
            private_serial: 0,
            suspension: None,
        }
    }

    pub(crate) fn mask(&self) -> u64 {
        self.mask
    }

    pub(crate) fn replace_mask(&mut self, mask: u64) -> u64 {
        core::mem::replace(&mut self.mask, mask)
    }

    /// The surviving execution keeps its own mask and private inbox at
    /// the leader's slot. Group offers and child notices stay in the
    /// shared bank, regardless of which member was first notified.
    pub(crate) fn succeed(&mut self, other: &mut Self) {
        self.mask = other.mask;
        self.suspension = None;
        self.member_pending = other.member_pending;
        self.pending |= other.pending;
        self.private_copy = 0;
        if self.origins.active
            && other.origins.active
            && self.origins.multiple == other.origins.multiple
        {
            core::mem::swap(&mut self.origins.member, &mut other.origins.member);
        } else {
            // Incompatible registrations cannot exchange sender metadata.
            // Keep the allocation, but never expose the old member's offers.
            if let Some(member) = &self.origins.member {
                member.discard(!0);
            }
            if let Some(saved) = &mut self.origins.saved {
                *saved = 0;
            }
            if other.origins.active
                && let Some(member) = &other.origins.member
            {
                self.member_pending |= member.mask();
            }
        }
    }

    pub(crate) fn disposition_masks(&self) -> (u64, u64) {
        (self.handled, self.ignored)
    }

    pub(crate) fn observe(&mut self, now: u64) {
        self.sampled = now;
    }

    pub(crate) fn counter_due(&self) -> bool {
        self.counters
            .first(!self.mask, self.sampled, false)
            .is_some()
    }

    pub(crate) fn counter_event(
        &self,
        slot: u64,
        channel: u64,
        tick: u64,
        cookie: u64,
        flags: u64,
    ) -> Result<isize, isize> {
        if !abi::signal_upcall::counter_event_valid_v1(slot, channel, tick, cookie, flags) {
            return Err(-abi::errno::EINVAL);
        }
        self.counters.replace(
            slot as usize,
            channel as u32,
            tick,
            cookie,
            flags,
            self.sampled,
        )
    }

    pub(crate) fn counter_discarded(&self, slot: usize, cookie: u64) -> bool {
        self.counter_outcome(slot, cookie, Outcome::Discarded)
    }

    pub(crate) fn counter_joined(&self, slot: usize, cookie: u64) -> bool {
        self.counter_outcome(slot, cookie, Outcome::Joined)
    }

    fn counter_outcome(&self, slot: usize, cookie: u64, outcome: Outcome) -> bool {
        let bank = self.counters.0.lock();
        bank.slots.get(slot).is_some_and(|s| {
            [&s.current, &s.ready].into_iter().flatten().any(|event| {
                event.outcome == Some(outcome)
                    && cookie == (u64::from(event.info.pid) | (u64::from(event.info.uid) << 32))
            })
        })
    }

    pub(crate) fn same_counters(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.counters.0, &other.counters.0)
    }

    /// A new group starts empty. In particular, a fork cannot copy
    /// anonymous offers which a sibling in the parent can still take.
    pub(crate) fn fork_group(&mut self, empty: Counters) {
        self.counters = empty;
        self.sampled = 0;
    }

    pub(crate) fn separate_group(&mut self, empty: Counters) -> Counters {
        self.origins.saved = None;
        let (pending, group, notice) = {
            let bank = self.counters.0.lock();
            let group = if bank.reserved_for_successor {
                None
            } else {
                bank.group.clone()
            };
            (bank.pending, group, bank.notice.clone())
        };
        {
            let mut next = empty.0.lock();
            next.pending = pending;
            next.notice = notice;
        }
        self.private_copy = 0;
        if let Some(group) = group {
            let shared = group.mask();
            // A selection in progress holds either the member mailbox
            // or a reference to the bank. Transfer neither in that case.
            // At an exclusive exchange the only references to the group
            // mailbox are this local and the bank itself.
            if self.origins.active
                && self.origins.carry
                && Arc::strong_count(&self.counters.0) == 1
                && Arc::strong_count(&group.0) == 2
                && let Some(member) = &self.origins.member
                && Arc::strong_count(&member.0) == 1
            {
                let private = member.mask() & !self.member_pending;
                let public = shared & !pending;
                if private | public != 0 {
                    let mailbox = self.counters.0.lock().group.take();
                    let mut next = empty.0.lock();
                    next.group = mailbox;
                    next.saved = public;
                    next.reserved_for_successor = true;
                    self.origins.saved = Some(private);
                }
            }
            empty.0.lock().pending |= shared;
        }
        self.sampled = 0;
        core::mem::replace(&mut self.counters, empty)
    }

    pub(crate) fn reset_caught(&mut self) {
        self.suspension = None;
        self.handled = 0;
        // No allocation or deallocation during image exchange. A V1
        // registration never exposes origins from the prior image.
        if let Some(member) = &self.origins.member {
            if self.origins.active {
                self.member_pending |= member.mask();
            }
            if self.origins.saved.is_none() {
                member.discard(!0);
            }
        }
        self.origins.active = false;
        self.origins.carry = false;
    }

    pub(crate) fn after_clone(&mut self) {
        self.pending = 0;
        self.member_pending = 0;
        self.origins = Origins {
            carry: self.origins.active && self.origins.carry,
            ..Origins::default()
        };
        self.private_copy = 0;
        self.suspension = None;
    }

    fn group_mailbox(&self) -> Option<Mailbox> {
        if !self.origins.active {
            return None;
        }
        self.counters.0.lock().group.clone()
    }

    pub(crate) fn capture_origins(&mut self, multiple: u64) -> Result<(), isize> {
        // after_clone preserves the registration mode alone.
        self.capture_origins_for(multiple, self.origins.carry)
    }

    pub(crate) fn capture_origins_for(&mut self, multiple: u64, carry: bool) -> Result<(), isize> {
        if self.origins.active {
            return if self.origins.multiple == multiple && self.origins.carry == carry {
                Ok(())
            } else {
                Err(-EBUSY)
            };
        }
        if self.origins.member.is_none() {
            self.origins.member = Some(Mailbox::prepare(multiple)?);
        }
        let mut bank = self.counters.0.lock();
        if bank.reserved_for_successor && self.origins.saved.is_none() {
            return Err(-EBUSY);
        }
        if let Some(group) = &bank.group {
            if self.origins.saved.is_none() && group.0.lock().multiple != multiple {
                return Err(-EBUSY);
            }
        } else {
            bank.group = Some(Mailbox::prepare(multiple)?);
        }
        if let Some(saved) = self.origins.saved.take() {
            // Re-register on the same mask, or fall back to the ordinary
            // pending bits. An intervening take or discard is final.
            let (private, shared) = if carry && self.origins.multiple == multiple {
                (saved & self.member_pending, bank.saved & bank.pending)
            } else {
                (0, 0)
            };
            if let Some(group) = &bank.group {
                group.discard(!shared);
                group.0.lock().multiple = multiple;
            }
            if let Some(member) = &self.origins.member {
                member.discard(!private);
            }
            self.private_copy &= !private;
            self.member_pending &= !private;
            bank.clear_pending(shared);
            bank.saved = 0;
            bank.reserved_for_successor = false;
        }
        if let Some(member) = &self.origins.member {
            member.0.lock().multiple = multiple;
        }
        self.origins.multiple = multiple;
        self.origins.carry = carry;
        self.origins.active = true;
        Ok(())
    }

    pub(crate) fn captures_origins(&self) -> bool {
        self.origins.active
    }

    pub(crate) fn origin_mask(&self) -> u64 {
        self.origins.multiple
    }

    /// Commit the admitted bit to its address, even without a sender
    /// registration. The registry guard spans admission, counter folding
    /// and this transfer. An older group notice keeps its own record.
    pub(crate) fn record_origin(
        &mut self,
        bit: u64,
        existed: bool,
        member: bool,
        sender: Option<(u32, u32)>,
        tick: u64,
    ) -> Result<(), isize> {
        if self.pending & bit == 0 {
            return Ok(());
        }
        if !existed {
            self.clear_pending(bit);
        }
        let Some(sender) = sender.filter(|_| self.origins.active) else {
            if member {
                self.raise(bit);
            } else if !existed {
                let mut bank = self.counters.0.lock();
                if bank.reserved_for_successor
                    || bank.group.as_ref().is_none_or(|m| m.mask() & bit == 0)
                {
                    bank.pending |= bit;
                }
            }
            return Ok(());
        };
        let anonymous = if member {
            self.member_pending & bit != 0
        } else {
            existed || self.counters.0.lock().pending & bit != 0
        };
        if anonymous && self.origins.multiple & bit == 0 {
            return Ok(());
        }
        let mailbox = if member {
            self.origins.member.clone()
        } else {
            self.group_mailbox()
        }
        .ok_or(-abi::errno::EAGAIN)?;
        mailbox.enqueue(
            TakenV1 {
                signo: bit.trailing_zeros() + 1,
                pid: sender.0,
                uid: sender.1,
                code: if member {
                    abi::signal_upcall::MEMBER_OFFER_V1
                } else {
                    abi::signal_upcall::SI_USER
                },
                ..TakenV1::default()
            },
            tick,
        )
    }

    pub(crate) fn set_disposition(
        &mut self,
        bit: u64,
        has_handler: bool,
        ignored: bool,
        discard: bool,
    ) {
        self.handled = (self.handled & !bit) | if has_handler { bit } else { 0 };
        self.ignored = (self.ignored & !bit) | if ignored { bit } else { 0 };
        if discard {
            self.clear_pending(bit);
            self.clear_member(bit);
            {
                let mut bank = self.counters.0.lock();
                if bit & (1 << (SIGCHLD - 1)) != 0
                    && let Some(event) = &bank.notice
                {
                    event.claim();
                }
                bank.clear_pending(bit);
            }
            if let Some(member) = &self.origins.member {
                member.discard(bit);
            }
            if let Some(group) = self.group_mailbox() {
                group.discard(bit);
            }
            self.counters.discard_ready(bit, self.sampled);
        }
    }

    pub(crate) fn handler_mask(&self, bit: u64) -> Option<u64> {
        (self.mask & bit == 0 && self.handled & bit != 0).then_some(self.mask)
    }

    /// Authorize against the same disposition and mask that will own the
    /// notification. A blocked event remains pending even if ignored now.
    pub(crate) fn offer(
        &mut self,
        bit: u64,
        forced: bool,
        default_fatal: bool,
        admit: impl FnOnce(bool) -> Result<(), isize>,
    ) -> Result<Offer, isize> {
        let handled = self.handled & bit != 0;
        admit(handled)?;
        if forced {
            return Ok(Offer::Fatal);
        }
        if handled || self.mask & bit != 0 {
            self.queue(bit);
            Ok(Offer::Queued)
        } else if self.ignored & bit != 0 || !default_fatal {
            Ok(Offer::Discarded)
        } else {
            Ok(Offer::Fatal)
        }
    }

    /// An event returned by the caller belongs to that caller alone.
    /// Preserve an earlier coalescing member record, if any.
    pub(crate) fn raise(&mut self, bit: u64) {
        if self.origins.active
            && self.origins.multiple & bit == 0
            && self
                .origins
                .member
                .as_ref()
                .is_some_and(|m| m.mask() & bit != 0)
        {
            return;
        }
        self.member_pending |= bit;
    }

    pub(crate) fn queue(&mut self, bit: u64) {
        self.pending |= bit;
    }

    pub(crate) fn ordinary_pending(&self, bit: u64) -> bool {
        self.pending & bit != 0
    }

    fn clear_pending(&mut self, bit: u64) {
        self.pending &= !bit;
    }

    fn clear_member(&mut self, bit: u64) {
        self.private_copy &= !bit;
        self.member_pending &= !bit;
        if let Some(saved) = &mut self.origins.saved {
            *saved &= !bit;
        }
    }

    /// Only called for a newly admitted group offer. A thread-directed
    /// event has its own recipient and cannot use the group's edge.
    pub(crate) fn fold_group_offer(&mut self, bit: u64, now: u64) {
        let folded = self.counters.0.lock().slots.iter().any(|slot| {
            [&slot.ready, &slot.current]
                .into_iter()
                .flatten()
                .any(|edge| {
                    edge.fold_offer && bit == 1u64 << (edge.info.signo - 1) && edge.due(now)
                })
        });
        if folded {
            self.clear_pending(bit);
        }
    }

    pub(crate) fn queue_notice(&mut self, bit: u64, event: &Arc<Notice>) {
        // The parent notification visits each live member. Coalesce once
        // per bank, even if the first arrival is consumed before the last
        // visit. A member-directed offer never competes for this slot.
        let mut bank = self.counters.0.lock();
        if event.claimed.load(Ordering::Acquire)
            || bank
                .notice
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, event))
        {
            return;
        }
        if bank
            .notice
            .as_ref()
            .is_some_and(|old| old.claimed.load(Ordering::Acquire))
        {
            bank.clear_pending(bit);
        }
        if bank.pending & bit != 0
            || (!bank.reserved_for_successor
                && bank.group.as_ref().is_some_and(|m| m.mask() & bit != 0))
        {
            event.claim();
            return;
        }
        bank.notice = Some(event.clone());
        bank.pending |= bit;
    }

    // Every slot is independent unless it opts in to following an
    // earlier shared event. The selection itself retires nothing.
    fn oldest(&self, set: u64) -> Option<(u32, Option<Selection>)> {
        // Private offers precede shared offers, even for the same
        // channel. Within a group, order equal channels by eligibility.
        let private = self.member_pending & set;
        let first = private.trailing_zeros() + 1;
        if self.origins.active
            && let Some(event) = self
                .origins
                .member
                .as_ref()
                .and_then(|m| m.first(set, None))
            && event.info().signo < first
        {
            return Some((event.info().signo, Some(event)));
        }
        if private != 0 {
            return Some((first, None));
        }
        let pending = {
            let bank = self.counters.0.lock();
            (self.pending | (bank.pending & !bank.valid)) & set
        };
        let first = pending.trailing_zeros() + 1;
        if let Some(event) = self.counters.first(set, self.sampled, self.origins.active)
            && event.info().signo < first
        {
            return Some((event.info().signo, Some(event)));
        }
        (pending != 0).then_some((first, None))
    }

    pub(crate) fn peek(&self, set: u64) -> Option<u32> {
        self.oldest(set).map(|entry| entry.0)
    }

    fn choose(&self, set: u64, notice_signo: u32) -> Option<(u32, Option<Selection>, PendingSlot)> {
        let (sig, selected) = self.oldest(set)?;
        if selected.is_some() {
            return Some((sig, selected, PendingSlot::Local));
        }
        let bit = 1u64 << (sig - 1);
        if self.member_pending & bit != 0 {
            return Some((sig, None, PendingSlot::Member));
        }
        if self.pending & bit != 0 {
            return Some((sig, None, PendingSlot::Local));
        }
        let notice = if sig == notice_signo {
            self.counters.0.lock().notice.clone().map(Selection::Child)
        } else {
            None
        };
        Some((sig, notice, PendingSlot::Group))
    }

    // In-kernel consumers take the bit in one registry critical section.
    pub(crate) fn take(
        &mut self,
        set: u64,
        notice_signo: u32,
    ) -> Option<(u32, Option<Selection>, PendingSlot)> {
        let (sig, selected, slot) = self.choose(set, notice_signo)?;
        let bit = 1u64 << (sig - 1);
        match slot {
            PendingSlot::Group => self.counters.0.lock().clear_pending(bit),
            PendingSlot::Member => self.clear_member(bit),
            PendingSlot::Local if selected.is_none() => self.clear_pending(bit),
            PendingSlot::Local => {}
        }
        Some((sig, selected, slot))
    }

    /// Reserve a plain group address across the user write. Its saved
    /// origin remains valid until the successful claim or a discard. A
    /// sender or counter selection already names its own exact serial.
    pub(crate) fn begin_copy(&mut self, set: u64, notice_signo: u32) -> Option<PendingCopy> {
        let (sig, event, slot) = self.choose(set, notice_signo)?;
        let bit = 1u64 << (sig - 1);
        match slot {
            PendingSlot::Group => {
                let mut bank = self.counters.0.lock();
                if bank.copying & bit != 0 {
                    return None;
                }
                bank.copying |= bit;
                bank.valid |= bit;
            }
            PendingSlot::Member => {
                self.private_serial = self.private_serial.checked_add(1)?;
                self.private_copy = bit;
            }
            // An ordinary admission in progress cannot cross the registry
            // guard. A completed direct offer always has its own address.
            PendingSlot::Local if event.is_none() => return None,
            PendingSlot::Local => {}
        }
        Some(PendingCopy {
            bank: self.counters.clone(),
            sig,
            slot,
            event,
            private_serial: self.private_serial,
        })
    }

    pub(crate) fn commit_copy(&mut self, read: PendingCopy) -> bool {
        if !Arc::ptr_eq(&read.bank.0, &self.counters.0) {
            return false;
        }
        let bit = 1u64 << (read.sig - 1);
        match read.slot {
            PendingSlot::Group => {
                let mut bank = self.counters.0.lock();
                if bank.valid & bit == 0 {
                    return false;
                }
                bank.clear_pending(bit);
            }
            PendingSlot::Member => {
                if self.private_copy & bit == 0 || read.private_serial != self.private_serial {
                    return false;
                }
                self.clear_member(bit);
            }
            PendingSlot::Local => {}
        }
        read.event.as_ref().is_none_or(Selection::claim)
    }

    fn select_pending(
        &mut self,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Option<PendingSignal> {
        while let Some((sig, notice, _)) = self.take(!self.mask & active, notice_signo) {
            let bit = 1u64 << (sig - 1);
            let fatal = self.ignored & bit == 0 && default_fatal(sig);
            let discard = self.handled & bit == 0 && !fatal;
            let child = match notice {
                Some(notice) if notice.finish(discard) => Some(notice.info()),
                Some(_) => continue,
                None => None,
            };
            if self.handled & bit != 0 {
                return Some(PendingSignal::Handler {
                    sig,
                    mask: self.mask,
                    child,
                });
            }
            if fatal {
                return Some(PendingSignal::Fatal(sig));
            }
        }
        None
    }

    pub(crate) fn suspend(
        &mut self,
        identity: I,
        begin_mask: Option<u64>,
        cancel: bool,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Result<bool, isize> {
        if let Some(mask) = begin_mask {
            if self.suspension.is_some() {
                return Err(-EBUSY);
            }
            self.suspension = Some(Suspension {
                identity,
                restore: self.mask,
                pending: None,
            });
            self.mask = mask;
        }
        let mut wait = self
            .suspension
            .filter(|wait| wait.identity == identity)
            .ok_or(-ESTALE)?;
        if cancel {
            if wait.pending.is_some() {
                return Err(-EBUSY);
            }
            self.mask = wait.restore;
            self.suspension = None;
            return Ok(false);
        }
        if wait.pending.is_none() {
            wait.pending = self.select_pending(active, notice_signo, default_fatal);
            self.suspension = Some(wait);
        }
        Ok(wait.pending.is_some())
    }

    pub(crate) fn interrupt(
        &mut self,
        identity: I,
        restore: Option<u64>,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> bool {
        if let Some(wait) = self.suspension.filter(|wait| wait.identity == identity) {
            return wait.pending.is_some();
        }
        let Some(pending) = self.select_pending(active, notice_signo, default_fatal) else {
            return false;
        };
        self.suspension = Some(Suspension {
            identity,
            restore: restore.unwrap_or(self.mask),
            pending: Some(pending),
        });
        true
    }

    pub(crate) fn dequeue(
        &mut self,
        identity: I,
        active: u64,
        notice_signo: u32,
        default_fatal: impl Fn(u32) -> bool,
    ) -> Option<(PendingSignal, Option<u64>)> {
        let Some(wait) = self.suspension.filter(|wait| wait.identity == identity) else {
            return self
                .select_pending(active, notice_signo, default_fatal)
                .map(|event| (event, None));
        };
        let pending = wait
            .pending
            .or_else(|| self.select_pending(active, notice_signo, default_fatal))?;
        self.suspension = None;
        self.mask = wait.restore;
        Some((pending, Some(wait.restore)))
    }
}
