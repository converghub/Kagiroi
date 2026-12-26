//! A fixed-event mailbox tied to the actual full-PID slot lifetime. Recording
//! notification duty is separate from readiness admission, source publication,
//! and real I/O completion. The single event mask is supplied by the adapter.
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use super::timer_wake_core::WakePublicationV1;

const CLOSED: u32 = 1 << 31;
const COUNT_MASK: u32 = CLOSED - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotificationErrorV1 {
    Retired,
    PublicationClosed,
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotificationPublicationV1 {
    Idle,
    PublisherBusy,
    SignalDeferred,
    Wake(WakePublicationV1),
}

fn word(pid: u32, sequence: u32) -> u64 {
    u64::from(pid) | (u64::from(sequence) << 32)
}
fn owner(word: u64) -> u32 {
    word as u32
}

pub(crate) struct NotificationWakeSlotV1 {
    // Low 32 bits: actual full PID, high 32: checked monotonic notification seq.
    // One CAS binds record admission to lifetime. Only irreversible terminal
    // reset removes this owner; reversible publisher close never changes it.
    mailbox: AtomicU64,
    acknowledged: AtomicU64,
    operations: AtomicU32,
    publisher: AtomicBool,
    // Diagnostic lower-bound only, set at first consumer observation. No
    // authority or arrival timestamp is reconstructed from this value.
    observed_since: AtomicU64,
}

impl NotificationWakeSlotV1 {
    pub(crate) const fn new() -> Self {
        Self {
            mailbox: AtomicU64::new(0),
            acknowledged: AtomicU64::new(0),
            operations: AtomicU32::new(CLOSED),
            publisher: AtomicBool::new(false),
            observed_since: AtomicU64::new(0),
        }
    }

    /// Actual slot claimant only, after the previous terminal's bounded reset.
    pub(crate) fn claim(&self, pid: u32) -> Result<(), NotificationErrorV1> {
        if pid == 0
            || self.operations.load(Ordering::Acquire) != CLOSED
            || self.publisher.load(Ordering::Acquire)
        {
            return Err(NotificationErrorV1::Retired);
        }
        self.mailbox
            .compare_exchange(0, word(pid, 0), Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| NotificationErrorV1::Retired)?;
        self.acknowledged.store(word(pid, 0), Ordering::Release);
        self.observed_since.store(0, Ordering::Release);
        self.operations.store(0, Ordering::Release);
        Ok(())
    }

    /// Reversible terminal preparation closes only publication. A pipe's last
    /// notifier can still record while terminal preparation is Pending/Armed.
    pub(crate) fn begin_close(&self) {
        self.operations.fetch_or(CLOSED, Ordering::AcqRel);
    }

    pub(crate) fn closed_and_drained(&self) -> bool {
        self.operations.load(Ordering::Acquire) == CLOSED && !self.publisher.load(Ordering::Acquire)
    }

    /// Actual terminal abort only. Existing pins can finish, new pins reopen,
    /// and all notifications recorded while closed retain their original seq.
    pub(crate) fn reopen(&self) {
        self.operations.fetch_and(COUNT_MASK, Ordering::AcqRel);
    }

    /// Post-frontier bounded suffix. No spin, external effect, or fallible
    /// acquisition. New record CAS either precedes this terminal reset or sees
    /// owner0/a different full PID and cannot write into a reused slot.
    pub(crate) fn retire_closed_infallible(&self) -> u64 {
        assert!(self.closed_and_drained());
        // A producer can record after publisher close. Count exactly the last
        // packed seq returned by this irreversible terminal linearization.
        let last = self.mailbox.swap(0, Ordering::AcqRel);
        let ack = self.acknowledged.swap(0, Ordering::AcqRel);
        self.observed_since.store(0, Ordering::Release);
        if last == 0 {
            return 0;
        }
        assert_eq!(owner(last), owner(ack));
        ((last >> 32) as u32)
            .checked_sub((ack >> 32) as u32)
            .expect("publication ACK is a captured earlier seq") as u64
    }

    /// Used only by ordinary terminal clear/hidden rollback, before any
    /// infallible commit frontier. Group terminal uses Pending/retry instead.
    pub(crate) fn close_and_drain(&self) {
        self.begin_close();
        while !self.closed_and_drained() {
            core::hint::spin_loop();
        }
    }

    pub(crate) fn record(&self, pid: u32) -> Result<(), NotificationErrorV1> {
        let mut observed = self.mailbox.load(Ordering::Acquire);
        loop {
            if pid == 0 || owner(observed) != pid {
                return Err(NotificationErrorV1::Retired);
            }
            let sequence = (observed >> 32) as u32;
            let next = sequence
                .checked_add(1)
                .ok_or(NotificationErrorV1::Exhausted)?;
            match self.mailbox.compare_exchange_weak(
                observed,
                word(pid, next),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(current) => observed = current,
            }
        }
    }

    pub(crate) fn pin(&self, pid: u32) -> Result<NotificationPinV1<'_>, NotificationErrorV1> {
        if pid == 0 || self.owner() != pid {
            return Err(NotificationErrorV1::Retired);
        }
        let mut operations = self.operations.load(Ordering::Acquire);
        loop {
            if operations & CLOSED != 0 {
                return Err(NotificationErrorV1::PublicationClosed);
            }
            if operations == COUNT_MASK {
                return Err(NotificationErrorV1::Exhausted);
            }
            match self.operations.compare_exchange_weak(
                operations,
                operations + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => operations = observed,
            }
        }
        if self.owner() != pid {
            self.operations.fetch_sub(1, Ordering::Release);
            return Err(NotificationErrorV1::Retired);
        }
        Ok(NotificationPinV1 { slot: self, pid })
    }

    pub(crate) fn owner(&self) -> u32 {
        owner(self.mailbox.load(Ordering::Acquire))
    }

    pub(crate) fn has_work(&self) -> bool {
        let current = self.mailbox.load(Ordering::Acquire);
        owner(current) != 0 && current != self.acknowledged.load(Ordering::Acquire)
    }
}

pub(crate) struct NotificationPinV1<'a> {
    slot: &'a NotificationWakeSlotV1,
    pid: u32,
}

impl NotificationPinV1<'_> {
    #[cfg(test)]
    pub(crate) fn publish(
        &self,
        signal: impl FnOnce(u32) -> bool,
        wake: impl FnOnce(u32) -> WakePublicationV1,
    ) -> NotificationPublicationV1 {
        self.publish_observed(None, false, signal, wake).outcome
    }

    pub(crate) fn publish_observed(
        &self,
        now_tick: Option<u64>,
        consumer: bool,
        signal: impl FnOnce(u32) -> bool,
        wake: impl FnOnce(u32) -> WakePublicationV1,
    ) -> NotificationReportV1 {
        let empty = |outcome| NotificationReportV1 {
            outcome,
            acknowledged: 0,
            observed_age_lower_bound_ticks: None,
            age_clock_invalid: false,
        };
        if self
            .slot
            .publisher
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return empty(NotificationPublicationV1::PublisherBusy);
        }
        struct Publisher<'a>(&'a AtomicBool);
        impl Drop for Publisher<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _publisher = Publisher(&self.slot.publisher);
        let captured = self.slot.mailbox.load(Ordering::Acquire);
        assert_eq!(owner(captured), self.pid);
        if captured == self.slot.acknowledged.load(Ordering::Acquire) {
            self.slot.observed_since.store(0, Ordering::Release);
            return empty(NotificationPublicationV1::Idle);
        }
        let mut report = empty(NotificationPublicationV1::SignalDeferred);
        if consumer && self.slot.observed_since.load(Ordering::Acquire) == 0 {
            if let Some(encoded) = now_tick.and_then(|tick| tick.checked_add(1)) {
                self.slot.observed_since.store(encoded, Ordering::Release);
            } else {
                report.age_clock_invalid = true;
            }
        }
        let since = self.slot.observed_since.load(Ordering::Acquire);
        if since != 0 {
            report.observed_age_lower_bound_ticks =
                now_tick.and_then(|now| now.checked_sub(since - 1));
            report.age_clock_invalid |= report.observed_age_lower_bound_ticks.is_none();
        }
        if !signal(self.pid) {
            return report;
        }
        let outcome = wake(self.pid);
        if !matches!(outcome, WakePublicationV1::Rejected(_)) {
            // ACK never writes the mailbox. A newer seq from the same event
            // cannot be erased, even during an old signal/publication attempt.
            let ack = self.slot.acknowledged.swap(captured, Ordering::AcqRel);
            report.acknowledged = ((captured >> 32) as u32)
                .checked_sub((ack >> 32) as u32)
                .expect("serialized captured ACK") as u64;
            // The captured debt was handed off. A newer notification must
            // start its own consumer observation, even if it arrived during
            // this publication; inheriting the old start would overstate age.
            self.slot.observed_since.store(0, Ordering::Release);
        }
        report.outcome = NotificationPublicationV1::Wake(outcome);
        report
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotificationReportV1 {
    pub outcome: NotificationPublicationV1,
    pub acknowledged: u64,
    pub observed_age_lower_bound_ticks: Option<u64>,
    pub age_clock_invalid: bool,
}

impl Drop for NotificationPinV1<'_> {
    fn drop(&mut self) {
        let old = self.slot.operations.fetch_sub(1, Ordering::Release);
        assert!(old & COUNT_MASK != 0);
    }
}

/// A pending-only, allocation-free cursor. Clear precedes the callback, so a
/// producer OR cannot be erased by an old ACK. Reentry never waits.
pub(crate) struct NotificationWorklistV1<const WORDS: usize> {
    words: [AtomicU64; WORDS],
    marked_words: AtomicU64,
    cursor: AtomicUsize,
    servicing: AtomicBool,
}

impl<const WORDS: usize> NotificationWorklistV1<WORDS> {
    pub(crate) const fn new() -> Self {
        assert!(WORDS <= u64::BITS as usize);
        Self {
            words: [const { AtomicU64::new(0) }; WORDS],
            marked_words: AtomicU64::new(0),
            cursor: AtomicUsize::new(0),
            servicing: AtomicBool::new(false),
        }
    }
    pub(crate) fn mark(&self, index: usize) {
        assert!(index / 64 < WORDS);
        let word = index / 64;
        self.words[word].fetch_or(1u64 << (index % 64), Ordering::Release);
        self.marked_words.fetch_or(1u64 << word, Ordering::Release);
    }

    pub(crate) fn has_marked_words(&self) -> bool {
        self.marked_words.load(Ordering::Acquire) != 0
    }

    fn clear_empty_word(&self, word: usize) {
        let mask = 1u64 << word;
        // One consumer owns the cursor. If a producer already published its
        // hint, this RMW acquires its word update and the recheck restores the
        // hint. A producer still between its two updates sets the hint itself.
        self.marked_words.fetch_and(!mask, Ordering::AcqRel);
        if self.words[word].load(Ordering::Acquire) != 0 {
            self.marked_words.fetch_or(mask, Ordering::Release);
        }
    }
    pub(crate) fn service(
        &self,
        max_items: usize,
        max_words: usize,
        mut pending: impl FnMut(usize) -> bool,
    ) -> usize {
        if WORDS == 0
            || max_items == 0
            || max_words == 0
            || !self.has_marked_words()
            || self
                .servicing
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return 0;
        }
        struct Service<'a>(&'a AtomicBool);
        impl Drop for Service<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _service = Service(&self.servicing);
        let mut position = self.cursor.load(Ordering::Acquire);
        // Visit just the marked words, starting at the round-robin cursor.
        // This snapshot is a hint: new marks persist for the next call. Each
        // chosen word is read live and remains subject to the clear/recheck.
        let mut candidates = self.marked_words.load(Ordering::Acquire);
        let mut items = 0;
        for _ in 0..max_words.min(WORDS) {
            if candidates == 0 || items == max_items {
                break;
            }
            let from = position / 64;
            let distance = candidates.rotate_right(from as u32).trailing_zeros() as usize;
            let word = (from + distance) % 64;
            let mut offset = if word == from { position % 64 } else { 0 };
            candidates &= !(1u64 << word);
            loop {
                let bits = self.words[word].load(Ordering::Acquire);
                let available = bits & (u64::MAX << offset);
                if available == 0 {
                    if bits == 0 && self.marked_words.load(Ordering::Relaxed) & (1u64 << word) != 0
                    {
                        self.clear_empty_word(word);
                    }
                    break;
                }
                let bit = available.trailing_zeros() as usize;
                let index = word * 64 + bit;
                let mask = 1u64 << bit;
                if self.words[word].fetch_and(!mask, Ordering::AcqRel) == mask {
                    self.clear_empty_word(word);
                }
                if pending(index) {
                    self.mark(index);
                }
                items += 1;
                position = (index + 1) % (WORDS * 64);
                if items == max_items || bit == 63 {
                    break;
                }
                offset = bit + 1;
            }
            if items < max_items {
                position = ((word + 1) % WORDS) * 64;
            }
        }
        self.cursor.store(position, Ordering::Release);
        items
    }
}

/// Shared production adapter. Duty exists before either admission attempt.
/// A reversible publication close keeps the just-recorded notification owed.
pub(crate) fn notify_with<const WORDS: usize>(
    slot: &NotificationWakeSlotV1,
    worklist: &NotificationWorklistV1<WORDS>,
    index: usize,
    pid: u32,
    now_tick: Option<u64>,
    recorded: impl FnOnce(Result<(), NotificationErrorV1>),
    signal: impl FnOnce(u32) -> bool,
    wake: impl FnOnce(u32) -> WakePublicationV1,
) -> Result<NotificationReportV1, NotificationErrorV1> {
    let result = slot.record(pid);
    recorded(result);
    result?;
    worklist.mark(index);
    let pin = slot.pin(pid)?;
    let outcome = pin.publish_observed(now_tick, false, signal, wake);
    if slot.has_work() {
        worklist.mark(index);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::super::timer_wake_core::WakeRejectReasonV1;
    use super::*;
    use alloc::vec::Vec;
    use core::cell::Cell;
    const PID: u32 = 4108;

    #[test]
    fn first_admission_rejection_retains_notification_until_consumer_publishes() {
        let slot = NotificationWakeSlotV1::new();
        slot.claim(PID).unwrap();
        let list = NotificationWorklistV1::<1>::new();
        let ready = Cell::new(false);
        assert_eq!(
            notify_with(
                &slot,
                &list,
                12,
                PID,
                None,
                |_| {},
                |_| false,
                |_| panic!("no readiness admission")
            )
            .map(|r| r.outcome),
            Ok(NotificationPublicationV1::SignalDeferred)
        );
        let mut sources = 0;
        list.service(8, 4, |index| {
            assert_eq!(index, 12);
            let pin = slot.pin(PID).unwrap();
            assert_eq!(
                pin.publish(
                    |_| {
                        ready.set(true);
                        true
                    },
                    |_| {
                        sources += 1;
                        WakePublicationV1::Deferred
                    }
                ),
                NotificationPublicationV1::Wake(WakePublicationV1::Deferred)
            );
            slot.has_work()
        });
        assert!(ready.get());
        assert_eq!(sources, 1);
        assert!(!slot.has_work());
    }

    #[test]
    fn old_publication_and_rejection_never_ack_new_notification() {
        let slot = NotificationWakeSlotV1::new();
        slot.claim(PID).unwrap();
        slot.record(PID).unwrap();
        let pin = slot.pin(PID).unwrap();
        let rejected = WakePublicationV1::Rejected(WakeRejectReasonV1::RunQueueOwnerBusy);
        assert_eq!(
            pin.publish(|_| true, |_| rejected),
            NotificationPublicationV1::Wake(rejected)
        );
        assert!(slot.has_work());
        pin.publish(
            |_| true,
            |_| {
                slot.record(PID).unwrap();
                assert_eq!(
                    slot.pin(PID)
                        .unwrap()
                        .publish(|_| panic!("one publisher"), |_| unreachable!()),
                    NotificationPublicationV1::PublisherBusy
                );
                WakePublicationV1::Queued
            },
        );
        assert!(slot.has_work());
        pin.publish(|_| true, |_| WakePublicationV1::ExistingSource);
        assert!(!slot.has_work());
    }

    #[test]
    fn reversible_terminal_close_accepts_last_notification_and_abort_keeps_it() {
        let slot = NotificationWakeSlotV1::new();
        let list = NotificationWorklistV1::<1>::new();
        slot.claim(PID).unwrap();
        let active = slot.pin(PID).unwrap();
        slot.begin_close();
        assert!(!slot.closed_and_drained());
        assert_eq!(
            notify_with(
                &slot,
                &list,
                12,
                PID,
                None,
                |_| {},
                |_| panic!("closed publisher"),
                |_| unreachable!()
            ),
            Err(NotificationErrorV1::PublicationClosed)
        );
        assert!(slot.has_work());
        drop(active);
        assert!(slot.closed_and_drained());
        slot.reopen();
        let mut handed_off = false;
        list.service(8, 4, |_| {
            slot.pin(PID).unwrap().publish(
                |_| true,
                |_| {
                    handed_off = true;
                    WakePublicationV1::Queued
                },
            );
            slot.has_work()
        });
        assert!(handed_off);
        assert!(!slot.has_work());
    }

    #[test]
    fn full_pid_reuse_and_sequence_exhaustion_do_not_relabel_old_duty() {
        let slot = NotificationWakeSlotV1::new();
        slot.claim(PID).unwrap();
        slot.record(PID).unwrap();
        slot.close_and_drain();
        slot.retire_closed_infallible();
        slot.claim(PID + 4096).unwrap();
        assert_eq!(slot.record(PID), Err(NotificationErrorV1::Retired));
        assert!(!slot.has_work());
        slot.mailbox
            .store(word(PID + 4096, u32::MAX), Ordering::Release);
        assert_eq!(slot.record(PID + 4096), Err(NotificationErrorV1::Exhausted));
        assert_eq!(
            slot.mailbox.load(Ordering::Acquire),
            word(PID + 4096, u32::MAX)
        );
    }

    #[test]
    fn bounded_pending_cursor_does_not_starve_later_items_or_erase_new_marks() {
        let list = NotificationWorklistV1::<4>::new();
        for index in 0..20 {
            list.mark(index);
        }
        list.mark(200);
        let mut seen = Vec::new();
        for _ in 0..4 {
            assert!(
                list.service(8, 4, |index| {
                    seen.push(index);
                    assert_eq!(list.service(8, 4, |_| panic!("reentry")), 0);
                    if index == 19 {
                        list.mark(201);
                    }
                    index < 20
                }) <= 8
            );
        }
        assert!(seen.contains(&200));
        assert!(seen.contains(&201));
        assert_eq!(&seen[..20], &(0..20).collect::<Vec<_>>());
    }

    #[test]
    fn empty_service_skips_the_cursor_and_a_late_word_remains_reachable() {
        let list = NotificationWorklistV1::<64>::new();
        assert_eq!(list.service(8, 4, |_| unreachable!()), 0);
        assert_eq!(list.cursor.load(Ordering::Relaxed), 0);
        list.mark(4095);
        // A delayed consumer removing an old hint must restore a newer bit.
        list.clear_empty_word(63);
        assert!(list.has_marked_words());
        // One marked word consumes just one word of the service budget.
        assert_eq!(
            list.service(8, 4, |index| {
                assert_eq!(index, 4095);
                false
            }),
            1
        );
        assert!(!list.has_marked_words());

        // A producer may complete its hint after a different service already
        // consumed the bit. The stale hint must clear on the next bounded tour.
        list.marked_words.fetch_or(1 << 63, Ordering::Release);
        assert_eq!(list.service(8, 1, |_| unreachable!()), 0);
        assert!(!list.has_marked_words());
    }

    #[test]
    fn old_worklist_claim_cannot_remove_mark_published_during_callback() {
        let list = NotificationWorklistV1::<1>::new();
        list.mark(7);
        assert_eq!(
            list.service(1, 1, |index| {
                list.mark(index);
                false
            }),
            1
        );
        assert_eq!(
            list.service(1, 1, |_| panic!("cursor has passed this bit")),
            0
        );
        assert_eq!(
            list.service(1, 1, |index| {
                assert_eq!(index, 7);
                false
            }),
            1
        );
    }
}
