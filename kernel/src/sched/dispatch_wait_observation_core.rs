//! Bounded, policy-free latest registered-wait decision storage. A dropped
//! observation never changes eligibility, wakes a PID or retries dispatch.
//! The mutex is always acquired with try_lock, including diagnostic reads.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use abi::dispatch_wait::{self as dto, DispatchWaitObservationV1};

use super::blocked_wait_dispatch_core::{RegisteredWaitDecisionV1, RegisteredWaitResumeV1};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchWaitSourceV1 {
    // Current production hint selection first transfers to a real RunQueue
    // source. The historical diagnostic tag remains only in codec fixtures.
    #[cfg(test)]
    Hint,
    RunQueue,
    ExactTargetSelection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchWaitReceiptErrorV1 {
    InvalidPid,
    Capacity,
    Busy,
    InvalidDecision,
    SequenceExhausted,
    StaleDecision,
    ClockRegressed,
    LossUnattributed,
    ObserverExhausted,
    StaleTerminal,
    ForeignEntry,
    DuplicateEntry,
    InvalidEntry,
}

/// Diagnostic stamp on the existing handoff lease; no runnable/return authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EntryPublicationV3 {
    pub core: u32,
    pub generation: u32,
    pub source_pid: u32,
    pub target_pid: u32,
    pub sequence: u64,
    pub word: u64,
    pub tick: u64,
    pub budget_kind: u8,
    pub budget_remaining: u8,
    pub resume_elr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct El0EntryV3 {
    pub from_el0: bool,
    pub core: u32,
    pub pid: u32,
    pub kind: u8,
    pub tick: u64,
    pub elr: u64,
    pub esr: u64,
    pub far: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FirstMemoryFaultV1 {
    pub core: u32,
    pub pid: u32,
    pub elr: u64,
    pub esr: u64,
    pub far: u64,
}

/// One diagnostic update tied to the exact first abort. No cache guard or
/// runnable, mapping or return authority crosses the actual callbacks.
struct FirstMemoryFaultTokenV1<'a, const N: usize> {
    cache: &'a DispatchWaitReceiptCacheV1<N>,
    row: DispatchWaitObservationV1,
    exception_epoch: u64,
}
impl<const N: usize> FirstMemoryFaultTokenV1<'_, N> {
    fn complete(self, handled: bool, unhandled: Option<bool>, after: Option<u32>, tick: u64) {
        if self.cache.exception_epoch(self.row.entry_core) != Some(self.exception_epoch) {
            return;
        }
        let Ok(slot) = self.cache.slot(self.row.target_pid) else {
            return;
        };
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(self.row.target_pid);
            return;
        };
        if slot.exhausted.load(Ordering::Acquire)
            || slot.loss_epoch.load(Ordering::Acquire) != latest.captured_loss_epoch
            || slot.unattributed_epoch.load(Ordering::Acquire) != latest.captured_unattributed_epoch
        {
            return;
        }
        if latest.first_fault_epoch != self.exception_epoch {
            return;
        }
        let Some(row) = latest.row.as_mut() else {
            return;
        };
        // Exact whole row equality rejects replacement, another generation,
        // an intervening entry/result, and replay even at the same PC/FAR.
        if *row != self.row {
            return;
        }
        let mut observed = *row;
        observed.fault_flags &= !dto::FAULT_PROCESSING;
        observed.fault_flags |= dto::FAULT_MEMORY_RESULT | dto::FAULT_AFTER_PID_READ;
        if handled {
            observed.fault_flags |= dto::FAULT_MEMORY_HANDLED;
        }
        if let Some(returned) = unhandled {
            observed.fault_flags |= dto::FAULT_UNHANDLED_CALLED;
            if returned {
                observed.fault_flags |= dto::FAULT_UNHANDLED_RETURNED;
            }
        }
        if let Some(pid) = after {
            observed.fault_flags |= dto::FAULT_AFTER_PID_PRESENT;
            observed.fault_after_pid = pid;
        }
        observed.fault_result_tick = tick;
        observed.query_tick = core::cmp::max(observed.query_tick, tick);
        if !observed.valid() {
            slot.note_loss(self.row.target_pid);
            return;
        }
        *row = observed;
    }
}

/// A diagnostic identity borrowed from the exact cache that published the
/// guard row. It grants no scheduler/source custody and cannot be cloned.
#[must_use]
pub(crate) struct DispatchWaitTerminalTokenV1<'a, const N: usize> {
    cache: &'a DispatchWaitReceiptCacheV1<N>,
    pid: u32,
    sequence: u64,
    source: DispatchWaitSourceV1,
    armed: bool,
}
impl<const N: usize> DispatchWaitTerminalTokenV1<'_, N> {
    /// Called only after the selected owner's actual current publication.
    /// A lost update is diagnostic loss; it never rejects that publication.
    pub(crate) fn publication_sequence(&self) -> u64 {
        self.sequence
    }

    pub(crate) fn current_published(mut self, publication: Result<Option<EntryPublicationV3>, ()>) {
        self.armed = false;
        let publication = match publication {
            Ok(p) => p,
            Err(()) => {
                let _ = self.cache.note_entry_loss(self.pid);
                None
            }
        };
        let _ = self.cache.terminal(
            self.pid,
            self.sequence,
            self.source,
            dto::POST_GUARD_CURRENT_PUBLISHED,
            publication,
        );
    }
}
impl<const N: usize> Drop for DispatchWaitTerminalTokenV1<'_, N> {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            // Only this attempt ended without current publication. No wait,
            // source mutation, retry or failure propagation is introduced.
            let _ = self.cache.terminal(
                self.pid,
                self.sequence,
                self.source,
                dto::POST_GUARD_NOT_PUBLISHED,
                None,
            );
        }
    }
}

struct LatestDecisionV1 {
    row: Option<DispatchWaitObservationV1>,
    sequence: u64,
    captured_loss_epoch: u64,
    captured_loss_tag: u64,
    captured_unattributed_epoch: u64,
    first_fault_epoch: u64,
}

struct ReceiptSlotV1 {
    latest: crate::sync::Mutex<LatestDecisionV1>,
    loss_epoch: AtomicU64,
    // High word is the full PID, low word the saturating count for that
    // identity. One CAS publishes a loss; an unsuccessful CAS is explicitly
    // unattributed, rather than borrowing another generation's loss count.
    loss_tag: AtomicU64,
    unattributed_epoch: AtomicU64,
    exhausted: AtomicBool,
}

impl ReceiptSlotV1 {
    const fn new() -> Self {
        Self {
            latest: crate::sync::Mutex::new(LatestDecisionV1 {
                row: None,
                sequence: 0,
                captured_loss_epoch: 0,
                captured_loss_tag: 0,
                captured_unattributed_epoch: 0,
                first_fault_epoch: 0,
            }),
            loss_epoch: AtomicU64::new(0),
            loss_tag: AtomicU64::new(0),
            unattributed_epoch: AtomicU64::new(0),
            exhausted: AtomicBool::new(false),
        }
    }

    fn note_loss(&self, pid: u32) {
        let previous = self.loss_tag.load(Ordering::Acquire);
        let count = if previous >> 32 == u64::from(pid) {
            if previous as u32 == u32::MAX {
                self.exhausted.store(true, Ordering::Release);
            }
            (previous as u32).saturating_add(1)
        } else {
            1
        };
        let next = (u64::from(pid) << 32) | u64::from(count);
        if self
            .loss_tag
            .compare_exchange(previous, next, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.note_unattributed_loss();
            return;
        }
        self.publish_loss_epoch();
    }

    fn note_unattributed_loss(&self) {
        if self.unattributed_epoch.fetch_add(1, Ordering::AcqRel) == u64::MAX {
            self.exhausted.store(true, Ordering::Release);
        }
        self.publish_loss_epoch();
    }

    fn publish_loss_epoch(&self) {
        // The epoch is the final loss-publication point. Overflow is sticky
        // and cannot make an incomplete observation look complete again.
        if self.loss_epoch.fetch_add(1, Ordering::AcqRel) == u64::MAX {
            self.exhausted.store(true, Ordering::Release);
        }
    }
}

pub(crate) struct DispatchWaitReceiptCacheV1<const N: usize> {
    slots: [ReceiptSlotV1; N],
    exception_epochs: [AtomicU64; dto::ENTRY_MAX_CORE as usize],
}

impl<const N: usize> DispatchWaitReceiptCacheV1<N> {
    pub(crate) const fn new() -> Self {
        Self {
            slots: [const { ReceiptSlotV1::new() }; N],
            exception_epochs: [const { AtomicU64::new(0) }; dto::ENTRY_MAX_CORE as usize],
        }
    }

    /// Every actual EL0 exception invalidates a previous pending abort token,
    /// even when the next exception has the same PC/ESR/FAR or no lease stamp.
    pub(crate) fn note_el0_exception_entry(&self, core: u32, pid: u32) {
        let Some(epoch) = self.exception_epochs.get(core as usize) else {
            return;
        };
        if epoch
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| v.checked_add(1))
            .is_err()
        {
            let _ = self.note_entry_loss(pid);
        }
    }
    fn exception_epoch(&self, core: u32) -> Option<u64> {
        self.exception_epochs
            .get(core as usize)
            .map(|v| v.load(Ordering::Acquire))
            .filter(|v| *v != 0 && *v != u64::MAX)
    }

    fn slot(&self, pid: u32) -> Result<&ReceiptSlotV1, DispatchWaitReceiptErrorV1> {
        if !abi::proc::exact_pid_identity_is_valid_v1(pid) {
            return Err(DispatchWaitReceiptErrorV1::InvalidPid);
        }
        self.slots
            .get(abi::proc::pid_slot_v1(pid))
            .ok_or(DispatchWaitReceiptErrorV1::Capacity)
    }

    #[cfg(test)]
    pub(crate) fn record(
        &self,
        pid: u32,
        source: DispatchWaitSourceV1,
        decision: RegisteredWaitDecisionV1,
    ) -> Result<(), DispatchWaitReceiptErrorV1> {
        self.record_with_hook(pid, source, decision, || {})
    }

    pub(crate) fn record_guard(
        &self,
        pid: u32,
        source: DispatchWaitSourceV1,
        decision: RegisteredWaitDecisionV1,
    ) -> Result<DispatchWaitTerminalTokenV1<'_, N>, DispatchWaitReceiptErrorV1> {
        let sequence = self.publish_with_hook(pid, source, decision, || {})?;
        Ok(DispatchWaitTerminalTokenV1 {
            cache: self,
            pid,
            sequence,
            source,
            armed: true,
        })
    }

    pub(crate) fn record_exact_target(
        &self,
        pid: u32,
        tick: u64,
    ) -> Result<DispatchWaitTerminalTokenV1<'_, N>, DispatchWaitReceiptErrorV1> {
        let source = DispatchWaitSourceV1::ExactTargetSelection;
        let sequence = self.publish_decision_with_hook(pid, source, None, tick, || {})?;
        Ok(DispatchWaitTerminalTokenV1 {
            cache: self,
            pid,
            sequence,
            source,
            armed: true,
        })
    }

    #[cfg(test)]
    fn record_with_hook(
        &self,
        pid: u32,
        source: DispatchWaitSourceV1,
        decision: RegisteredWaitDecisionV1,
        after_lock: impl FnOnce(),
    ) -> Result<(), DispatchWaitReceiptErrorV1> {
        self.publish_with_hook(pid, source, decision, after_lock)
            .map(|_| ())
    }

    fn publish_with_hook(
        &self,
        pid: u32,
        source: DispatchWaitSourceV1,
        decision: RegisteredWaitDecisionV1,
        after_lock: impl FnOnce(),
    ) -> Result<u64, DispatchWaitReceiptErrorV1> {
        let tick = decision.decision_tick;
        self.publish_decision_with_hook(pid, source, Some(decision), tick, after_lock)
    }

    fn publish_decision_with_hook(
        &self,
        pid: u32,
        source: DispatchWaitSourceV1,
        decision: Option<RegisteredWaitDecisionV1>,
        tick: u64,
        after_lock: impl FnOnce(),
    ) -> Result<u64, DispatchWaitReceiptErrorV1> {
        let slot = self.slot(pid)?;
        // A later dropped publication must not be swallowed into this
        // successful writer's baseline. This is publication order only;
        // observing every guard attempt or its execution is outside scope.
        let captured_unattributed_epoch = slot.unattributed_epoch.load(Ordering::Acquire);
        let captured_loss_epoch = slot.loss_epoch.load(Ordering::Acquire);
        let captured_loss_tag = slot.loss_tag.load(Ordering::Acquire);
        let mut row = DispatchWaitObservationV1 {
            status: dto::STATUS_OBSERVED,
            source: match source {
                #[cfg(test)]
                DispatchWaitSourceV1::Hint => dto::SOURCE_HINT,
                DispatchWaitSourceV1::RunQueue => dto::SOURCE_RUN_QUEUE,
                DispatchWaitSourceV1::ExactTargetSelection => dto::SOURCE_EXACT_TARGET_SELECTION,
            },
            wait_guard_verdict: match decision.as_ref().map(|d| d.verdict) {
                Some(RegisteredWaitResumeV1::StateUnavailable) => dto::GUARD_STATE_UNAVAILABLE,
                Some(RegisteredWaitResumeV1::NotReady) => dto::GUARD_NOT_READY,
                Some(RegisteredWaitResumeV1::Pending) => dto::GUARD_PENDING,
                Some(RegisteredWaitResumeV1::Prepared) => dto::GUARD_PREPARED,
                None => dto::GUARD_UNOBSERVED,
            },
            sequence: 1,
            decision_tick: tick,
            ..DispatchWaitObservationV1::absent(pid, tick, 0)
        };
        if let Some(decision) = decision {
            match decision.input {
                Ok(input) => {
                    row.blocked = u8::from(input.blocked);
                    row.blocked_reason = input.blocked_reason;
                    row.wait_mask = input.wait_mask;
                    row.ready_mask = input.ready_mask;
                    row.deadline_tick = input.deadline_tick;
                }
                Err(error) => row.wait_query_error = error,
            }
        }
        if !row.valid() {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::InvalidDecision);
        }
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::Busy);
        };
        after_lock();
        if latest.row.is_some_and(|previous| {
            previous.target_pid == pid && previous.decision_tick > row.decision_tick
        }) {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::StaleDecision);
        }
        let Some(sequence) = latest.sequence.checked_add(1) else {
            slot.exhausted.store(true, Ordering::Release);
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::SequenceExhausted);
        };
        if slot.exhausted.load(Ordering::Acquire) {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::SequenceExhausted);
        }
        row.sequence = sequence;
        latest.sequence = sequence;
        // A complete new latest row supersedes older missing observations.
        // Both known and unattributed losses after record entry remain
        // versioned. Publication never clears a concurrent failed-CAS loss.
        latest.captured_loss_epoch = captured_loss_epoch;
        latest.captured_loss_tag = captured_loss_tag;
        latest.captured_unattributed_epoch = captured_unattributed_epoch;
        latest.row = Some(row);
        Ok(sequence)
    }

    fn terminal(
        &self,
        pid: u32,
        sequence: u64,
        source: DispatchWaitSourceV1,
        status: u8,
        publication: Option<EntryPublicationV3>,
    ) -> Result<(), DispatchWaitReceiptErrorV1> {
        let slot = self.slot(pid)?;
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::Busy);
        };
        let expected_source = match source {
            #[cfg(test)]
            DispatchWaitSourceV1::Hint => dto::SOURCE_HINT,
            DispatchWaitSourceV1::RunQueue => dto::SOURCE_RUN_QUEUE,
            DispatchWaitSourceV1::ExactTargetSelection => dto::SOURCE_EXACT_TARGET_SELECTION,
        };
        let row_matches = latest.row.is_some_and(|r| {
            r.target_pid == pid
                && r.sequence == sequence
                && r.source == expected_source
                && r.post_guard_status == dto::POST_GUARD_UNOBSERVED
                && (status == dto::POST_GUARD_NOT_PUBLISHED
                    || (status == dto::POST_GUARD_CURRENT_PUBLISHED
                        && (r.wait_guard_verdict == dto::GUARD_PREPARED
                            || r.source == dto::SOURCE_EXACT_TARGET_SELECTION)))
        });
        if !row_matches {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::StaleTerminal);
        }
        if slot.exhausted.load(Ordering::Acquire)
            || slot.loss_epoch.load(Ordering::Acquire) != latest.captured_loss_epoch
            || slot.unattributed_epoch.load(Ordering::Acquire) != latest.captured_unattributed_epoch
        {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
        }
        let mut row = latest.row.expect("exact row checked under guard");
        row.post_guard_status = status;
        if let Some(p) = publication {
            if p.target_pid != pid || p.sequence != sequence {
                slot.note_loss(pid);
                return Err(DispatchWaitReceiptErrorV1::StaleTerminal);
            }
            row.entry_status = dto::ENTRY_ARMED;
            row.entry_core = p.core;
            row.entry_handoff_generation = p.generation;
            row.entry_source_pid = p.source_pid;
            row.entry_publication_word = p.word;
            row.entry_publication_tick = p.tick;
            row.entry_budget_kind = p.budget_kind;
            row.entry_budget_remaining = p.budget_remaining;
            row.entry_resume_elr = p.resume_elr;
            row.query_tick = p.tick;
        }
        if !row.valid() {
            slot.note_loss(pid);
            return Err(DispatchWaitReceiptErrorV1::InvalidEntry);
        }
        latest.row = Some(row);
        Ok(())
    }

    pub(crate) fn note_entry_loss(&self, pid: u32) -> Result<(), DispatchWaitReceiptErrorV1> {
        self.slot(pid)?.note_loss(pid);
        Ok(())
    }

    pub(crate) fn observe_entry(
        &self,
        p: EntryPublicationV3,
        entry: El0EntryV3,
    ) -> Result<(), DispatchWaitReceiptErrorV1> {
        if !entry.from_el0 || entry.pid != p.target_pid || entry.core != p.core {
            return Err(DispatchWaitReceiptErrorV1::ForeignEntry);
        }
        let slot = self.slot(entry.pid)?;
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(entry.pid);
            return Err(DispatchWaitReceiptErrorV1::Busy);
        };
        if slot.exhausted.load(Ordering::Acquire)
            || slot.loss_epoch.load(Ordering::Acquire) != latest.captured_loss_epoch
            || slot.unattributed_epoch.load(Ordering::Acquire) != latest.captured_unattributed_epoch
        {
            return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
        }
        let Some(row) = latest.row.as_mut() else {
            return Err(DispatchWaitReceiptErrorV1::ForeignEntry);
        };
        if row.target_pid != p.target_pid
            || row.sequence != p.sequence
            || row.post_guard_status != dto::POST_GUARD_CURRENT_PUBLISHED
            || row.entry_core != p.core
            || row.entry_handoff_generation != p.generation
            || row.entry_source_pid != p.source_pid
            || row.entry_publication_word != p.word
            || row.entry_publication_tick != p.tick
            || row.entry_resume_elr != p.resume_elr
            || row.entry_budget_kind != p.budget_kind
            || row.entry_budget_remaining != p.budget_remaining
        {
            return Err(DispatchWaitReceiptErrorV1::StaleTerminal);
        }
        if row.entry_status == dto::ENTRY_OBSERVED {
            return Err(DispatchWaitReceiptErrorV1::DuplicateEntry);
        }
        if row.entry_status != dto::ENTRY_ARMED {
            return Err(DispatchWaitReceiptErrorV1::ForeignEntry);
        }
        let mut observed = *row;
        observed.entry_status = dto::ENTRY_OBSERVED;
        observed.entry_kind = entry.kind;
        observed.entry_tick = entry.tick;
        observed.entry_elr = entry.elr;
        observed.entry_esr = entry.esr;
        if entry.kind == dto::ENTRY_SYNC && dto::is_lower_el_abort(entry.esr) {
            observed.fault_far = entry.far;
            observed.fault_flags = dto::FAULT_OBSERVED
                | if dto::abort_far_is_valid(entry.esr) {
                    dto::FAULT_FAR_VALID
                } else {
                    0
                };
        }
        observed.query_tick = entry.tick;
        if !observed.valid() {
            slot.note_loss(entry.pid);
            return Err(DispatchWaitReceiptErrorV1::InvalidEntry);
        }
        *row = observed;
        latest.first_fault_epoch = self.exception_epoch(entry.core).unwrap_or(0);
        Ok(())
    }

    fn begin_first_memory_fault(
        &self,
        fault: FirstMemoryFaultV1,
    ) -> Result<Option<FirstMemoryFaultTokenV1<'_, N>>, DispatchWaitReceiptErrorV1> {
        let slot = self.slot(fault.pid)?;
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(fault.pid);
            return Err(DispatchWaitReceiptErrorV1::Busy);
        };
        if slot.exhausted.load(Ordering::Acquire)
            || slot.loss_epoch.load(Ordering::Acquire) != latest.captured_loss_epoch
            || slot.unattributed_epoch.load(Ordering::Acquire) != latest.captured_unattributed_epoch
        {
            return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
        }
        let epoch = latest.first_fault_epoch;
        if epoch == 0 || self.exception_epoch(fault.core) != Some(epoch) {
            return Ok(None);
        }
        let Some(row) = latest.row.as_mut() else {
            return Ok(None);
        };
        if row.target_pid != fault.pid
            || row.entry_core != fault.core
            || row.entry_status != dto::ENTRY_OBSERVED
            || row.entry_kind != dto::ENTRY_SYNC
            || row.entry_elr != fault.elr
            || row.entry_esr != fault.esr
            || row.fault_far != fault.far
            || row.fault_flags & dto::FAULT_OBSERVED == 0
            || row.fault_flags & (dto::FAULT_PROCESSING | dto::FAULT_MEMORY_RESULT) != 0
        {
            return Ok(None);
        }
        row.fault_flags |= dto::FAULT_PROCESSING;
        let captured = *row;
        Ok(Some(FirstMemoryFaultTokenV1 {
            cache: self,
            row: captured,
            exception_epoch: epoch,
        }))
    }

    /// Actual resource callbacks are each executed at most once, regardless
    /// of missing, busy, stale or replaced diagnostic state.
    pub(crate) fn first_memory_fault_call(
        &self,
        fault: FirstMemoryFaultV1,
        memory: impl FnOnce() -> bool,
        unhandled: impl FnOnce() -> bool,
        after: impl FnOnce() -> Option<u32>,
        clock: impl FnOnce() -> u64,
    ) -> (bool, bool) {
        let token = self.begin_first_memory_fault(fault).ok().flatten();
        let handled = memory();
        let returned = if handled { None } else { Some(unhandled()) };
        if let Some(token) = token {
            token.complete(handled, returned, after(), clock());
        }
        (handled, returned.unwrap_or(false))
    }

    /// Execute the existing wake and switch callbacks exactly once. Cache
    /// guards are acquired only after both effects; diagnostic failure cannot
    /// change or retry either callback or its raw return value.
    pub(crate) fn queue_return_call(
        &self,
        publication: Option<EntryPublicationV3>,
        tick: u64,
        candidate_pid: u32,
        wake: impl FnOnce() -> Option<(u8, u8, u8, u32)>,
        switch: impl FnOnce() -> Option<isize>,
    ) -> Option<isize> {
        let wake_result = wake();
        let returned = switch();
        if let (Some(p), Some((outcome, rejected, introduction, introduction_detail))) =
            (publication, wake_result)
        {
            let observation = dto::QueueWakeAttemptV1 {
                tick,
                candidate_pid,
                status: dto::QUEUE_WAKE_OBSERVED,
                outcome,
                rejected,
                introduction,
                introduction_detail,
                switch_status: if returned.is_some() {
                    dto::QUEUE_SWITCH_RETURNED
                } else {
                    dto::QUEUE_SWITCH_NOT_EXECUTED
                },
                switch_result: returned.map_or(0, |raw| raw as i64),
                reserved: [0; 3],
            };
            let _ = self.observe_queue_wake(p, observation);
        }
        returned
    }

    pub(crate) fn observe_queue_wake(
        &self,
        p: EntryPublicationV3,
        wake: dto::QueueWakeAttemptV1,
    ) -> Result<(), DispatchWaitReceiptErrorV1> {
        let slot = self.slot(p.target_pid)?;
        let Some(mut latest) = slot.latest.try_lock() else {
            slot.note_loss(p.target_pid);
            return Err(DispatchWaitReceiptErrorV1::Busy);
        };
        if slot.exhausted.load(Ordering::Acquire)
            || slot.loss_epoch.load(Ordering::Acquire) != latest.captured_loss_epoch
            || slot.unattributed_epoch.load(Ordering::Acquire) != latest.captured_unattributed_epoch
        {
            return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
        }
        let Some(row) = latest.row.as_mut() else {
            return Err(DispatchWaitReceiptErrorV1::ForeignEntry);
        };
        if row.target_pid != p.target_pid
            || row.sequence != p.sequence
            || row.post_guard_status != dto::POST_GUARD_CURRENT_PUBLISHED
            || !matches!(row.entry_status, dto::ENTRY_ARMED | dto::ENTRY_OBSERVED)
            || row.entry_core != p.core
            || row.entry_handoff_generation != p.generation
            || row.entry_source_pid != p.source_pid
            || row.entry_publication_word != p.word
            || row.entry_publication_tick != p.tick
            || row.entry_resume_elr != p.resume_elr
            || row.entry_budget_kind != p.budget_kind
            || row.entry_budget_remaining != p.budget_remaining
        {
            return Err(DispatchWaitReceiptErrorV1::StaleTerminal);
        }
        if row.queue_wake.status != dto::QUEUE_WAKE_UNOBSERVED {
            return Err(DispatchWaitReceiptErrorV1::DuplicateEntry);
        }
        let mut observed = *row;
        observed.queue_wake = wake;
        observed.query_tick = observed.query_tick.max(wake.tick);
        if wake.status != dto::QUEUE_WAKE_OBSERVED || !observed.valid() {
            slot.note_loss(p.target_pid);
            return Err(DispatchWaitReceiptErrorV1::InvalidEntry);
        }
        *row = observed;
        Ok(())
    }

    /// Sample the immutable trap registers and tick only when the active lease
    /// actually owns a first-entry receipt. Taking the stamp never schedules.
    pub(crate) fn sample_first_from_lease(
        &self,
        from_el0: bool,
        pid: u32,
        take: impl FnOnce() -> Result<Option<EntryPublicationV3>, ()>,
        sample: impl FnOnce() -> El0EntryV3,
    ) -> Result<bool, DispatchWaitReceiptErrorV1> {
        if !from_el0 {
            return Err(DispatchWaitReceiptErrorV1::ForeignEntry);
        }
        match take() {
            Ok(Some(stamp)) => self.observe_entry(stamp, sample()).map(|()| true),
            Ok(None) => Ok(false),
            Err(()) => {
                self.note_entry_loss(pid)?;
                Err(DispatchWaitReceiptErrorV1::Busy)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn observe_first_from_lease(
        &self,
        entry: El0EntryV3,
        take: impl FnOnce() -> Result<Option<EntryPublicationV3>, ()>,
    ) -> Result<bool, DispatchWaitReceiptErrorV1> {
        self.sample_first_from_lease(entry.from_el0, entry.pid, take, || entry)
    }

    /// The caller validates the exact target's lifecycle before staging these
    /// bytes. A slot alias never supplies another generation's observation.
    pub(crate) fn read(
        &self,
        pid: u32,
        clock: impl FnOnce() -> u64,
    ) -> Result<DispatchWaitObservationV1, DispatchWaitReceiptErrorV1> {
        let slot = self.slot(pid)?;
        let mut row = {
            let Some(latest) = slot.latest.try_lock() else {
                return Err(DispatchWaitReceiptErrorV1::Busy);
            };
            let candidate = latest.row.filter(|row| row.target_pid == pid);
            let loss_epoch = slot.loss_epoch.load(Ordering::Acquire);
            let loss_tag = slot.loss_tag.load(Ordering::Acquire);
            if slot.exhausted.load(Ordering::Acquire) {
                // Overflow destroys count/sequence fidelity. Preserve that
                // typed unknown; u32::MAX is not an observed loss count.
                return Err(DispatchWaitReceiptErrorV1::ObserverExhausted);
            } else if slot.unattributed_epoch.load(Ordering::Acquire)
                != latest.captured_unattributed_epoch
            {
                return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
            } else if candidate.is_none() || loss_epoch != latest.captured_loss_epoch {
                if loss_tag >> 32 == u64::from(pid) {
                    let count = loss_tag as u32;
                    let before = if candidate.is_some()
                        && latest.captured_loss_tag >> 32 == u64::from(pid)
                    {
                        latest.captured_loss_tag as u32
                    } else {
                        0
                    };
                    let Some(loss) = count.checked_sub(before).filter(|loss| *loss != 0) else {
                        return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
                    };
                    DispatchWaitObservationV1::absent(pid, 0, loss)
                } else if candidate.is_some() {
                    return Err(DispatchWaitReceiptErrorV1::LossUnattributed);
                } else {
                    DispatchWaitObservationV1::absent(pid, 0, 0)
                }
            } else {
                candidate.unwrap()
            }
        };
        // Acquire the timestamp after the coherent copy and cache-guard
        // release. A concurrent newer writer cannot create a false backwards
        // clock result from a timestamp sampled before that writer's row.
        let query_tick = clock();
        if row.status == dto::STATUS_OBSERVED && query_tick < row.decision_tick {
            return Err(DispatchWaitReceiptErrorV1::ClockRegressed);
        }
        row.query_tick = query_tick;
        Ok(row)
    }

    #[cfg(test)]
    fn read_at(
        &self,
        pid: u32,
        tick: u64,
    ) -> Result<DispatchWaitObservationV1, DispatchWaitReceiptErrorV1> {
        self.read(pid, || tick)
    }
}

#[cfg(test)]
mod tests {
    fn first_entry_fixture(
        cache: &super::DispatchWaitReceiptCacheV1<32>,
    ) -> super::EntryPublicationV3 {
        let token = cache.record_exact_target(PID, 10).unwrap();
        let p = super::EntryPublicationV3 {
            core: 0,
            generation: 7,
            source_pid: 2,
            target_pid: PID,
            sequence: token.publication_sequence(),
            word: (1u64 << 32) | u64::from(PID),
            tick: 11,
            budget_kind: abi::dispatch_wait::ENTRY_BUDGET_SYSCALLS,
            budget_remaining: 3,
            resume_elr: 0x1230,
        };
        token.current_published(Ok(Some(p)));
        p
    }
    fn first_entry(pid: u32, core: u32, kind: u8) -> super::El0EntryV3 {
        super::El0EntryV3 {
            from_el0: true,
            pid,
            core,
            kind,
            tick: 12,
            elr: 0x1234,
            esr: if kind == abi::dispatch_wait::ENTRY_SYNC {
                0x54000000
            } else {
                0
            },
            far: 0,
        }
    }

    fn first_fault_fixture(
        cache: &super::DispatchWaitReceiptCacheV1<32>,
    ) -> (super::EntryPublicationV3, super::FirstMemoryFaultV1) {
        let p = first_entry_fixture(cache);
        cache.note_el0_exception_entry(0, PID);
        let mut e = first_entry(PID, 0, abi::dispatch_wait::ENTRY_SYNC);
        e.esr = 0x92000007;
        e.far = 0x330004000;
        cache.observe_entry(p, e).unwrap();
        (
            p,
            super::FirstMemoryFaultV1 {
                core: e.core,
                pid: e.pid,
                elr: e.elr,
                esr: e.esr,
                far: e.far,
            },
        )
    }
    #[test]
    fn first_memory_fault_actual_callbacks_run_once_without_guard_and_preserve_branches() {
        use abi::dispatch_wait as d;
        use core::cell::Cell;
        for (handled, returned) in [(true, false), (false, false), (false, true)] {
            let cache = super::DispatchWaitReceiptCacheV1::<32>::new();
            let (_, fault) = first_fault_fixture(&cache);
            let m = Cell::new(0);
            let u = Cell::new(0);
            let actual = cache.first_memory_fault_call(
                fault,
                || {
                    assert!(cache.slot(PID).unwrap().latest.try_lock().is_some());
                    m.set(m.get() + 1);
                    handled
                },
                || {
                    u.set(u.get() + 1);
                    returned
                },
                || Some(if handled { PID } else { 2 }),
                || 13,
            );
            assert_eq!(actual, (handled, !handled && returned));
            assert_eq!((m.get(), u.get()), (1, u32::from(!handled)));
            let row = cache.read_at(PID, 14).unwrap();
            assert_eq!(row.fault_far, fault.far);
            assert_ne!(row.fault_flags & d::FAULT_MEMORY_RESULT, 0);
            assert_eq!(row.fault_flags & d::FAULT_MEMORY_HANDLED != 0, handled);
            assert_eq!(
                row.fault_flags & d::FAULT_UNHANDLED_RETURNED != 0,
                !handled && returned
            );
            assert_eq!(
                d::DispatchWaitObservationV1::decode(&row.encode().unwrap()),
                Some(row)
            );
            // A second same-PC/FAR callback cannot replace the original result.
            cache.first_memory_fault_call(
                fault,
                || !handled,
                || !returned,
                || panic!("no second metadata read"),
                || panic!("no second clock"),
            );
            assert_eq!(cache.read_at(PID, 14).unwrap(), row);
        }
    }
    #[test]
    fn first_memory_fault_busy_and_epoch_saturation_never_change_effect_or_accept_old_identity() {
        use abi::dispatch_wait as d;
        let cache = super::DispatchWaitReceiptCacheV1::<32>::new();
        let (_, fault) = first_fault_fixture(&cache);
        let held = cache.slot(PID).unwrap().latest.lock();
        assert_eq!(
            cache.first_memory_fault_call(
                fault,
                || false,
                || true,
                || panic!("busy metadata"),
                || panic!()
            ),
            (false, true)
        );
        drop(held);
        assert_eq!(cache.read_at(PID, 14).unwrap().status, d::STATUS_LOST);
        let cache = super::DispatchWaitReceiptCacheV1::<32>::new();
        cache.exception_epochs[0].store(u64::MAX - 2, core::sync::atomic::Ordering::Release);
        let (_, fault) = first_fault_fixture(&cache);
        let token = cache.begin_first_memory_fault(fault).unwrap().unwrap();
        cache.note_el0_exception_entry(0, 2); // MAX is unavailable even without PID loss
        cache.note_el0_exception_entry(0, 2); // exhausted entry belongs to another PID
        token.complete(true, None, Some(PID), 13);
        assert_eq!(
            cache.read_at(PID, 14).unwrap().fault_flags & d::FAULT_MEMORY_RESULT,
            0
        );
        assert!(cache.begin_first_memory_fault(fault).unwrap().is_none());
    }

    fn queue_wake() -> abi::dispatch_wait::QueueWakeAttemptV1 {
        use abi::dispatch_wait as d;
        d::QueueWakeAttemptV1 {
            tick: 13,
            candidate_pid: 2,
            status: d::QUEUE_WAKE_OBSERVED,
            outcome: d::QUEUE_OUTCOME_QUEUED,
            switch_status: d::QUEUE_SWITCH_RETURNED,
            switch_result: -16,
            ..d::QueueWakeAttemptV1::default()
        }
    }
    #[test]
    fn queue_return_cache_loss_does_not_retry_effects_or_adopt_later_result() {
        use core::cell::Cell;
        let cache = super::DispatchWaitReceiptCacheV1::<32>::new();
        let p = first_entry_fixture(&cache);
        let held = cache.slot(PID).unwrap().latest.lock();
        let count = Cell::new(0);
        let raw = cache.queue_return_call(
            Some(p),
            13,
            2,
            || {
                count.set(count.get() + 1);
                Some((abi::dispatch_wait::QUEUE_OUTCOME_QUEUED, 0, 0, 0))
            },
            || {
                count.set(count.get() + 1);
                Some(-7)
            },
        );
        assert_eq!(raw, Some(-7));
        assert_eq!(count.get(), 2);
        drop(held);
        assert_eq!(
            cache.read_at(PID, 20).unwrap().status,
            abi::dispatch_wait::STATUS_LOST
        );
        assert_eq!(
            cache.observe_queue_wake(p, queue_wake()),
            Err(super::DispatchWaitReceiptErrorV1::LossUnattributed)
        );
    }
    use super::*;
    use crate::sched::blocked_wait_dispatch_core::{
        RegisteredWaitSnapshotV1, prepare_registered_wait_resume_from_snapshot,
    };

    const PID: u32 = 0x1007;
    fn decision() -> RegisteredWaitDecisionV1 {
        prepare_registered_wait_resume_from_snapshot(
            Ok(RegisteredWaitSnapshotV1 {
                blocked: true,
                blocked_reason: 42,
                wait_mask: abi::waitset::WAITSET_EVENTFD | abi::waitset::WAITSET_TIMER0,
                ready_mask: abi::waitset::WAITSET_IPC_STOR,
                deadline_tick: 100,
            }),
            99,
            || panic!("foreign domain must not invoke callback"),
        )
    }

    fn prepared() -> RegisteredWaitDecisionV1 {
        prepare_registered_wait_resume_from_snapshot(
            Ok(RegisteredWaitSnapshotV1 {
                blocked: false,
                blocked_reason: 0,
                wait_mask: 0,
                ready_mask: 0,
                deadline_tick: 0,
            }),
            99,
            || true,
        )
    }

    #[test]
    fn lost_terminal_update_never_blocks_or_retries_as_not_published() {
        for publish in [false, true] {
            let cache = DispatchWaitReceiptCacheV1::<8>::new();
            let token = cache
                .record_guard(PID, DispatchWaitSourceV1::RunQueue, prepared())
                .unwrap();
            let guard = cache.slot(PID).unwrap().latest.lock();
            if publish {
                token.current_published(Ok(None));
            } else {
                drop(token);
            }
            assert_eq!(
                guard.row.unwrap().post_guard_status,
                dto::POST_GUARD_UNOBSERVED
            );
            drop(guard);
            let loss = cache.read_at(PID, 100).unwrap();
            // One failed try-update, without a second Drop update.
            assert_eq!(
                (loss.status, loss.loss_count, loss.post_guard_status),
                (dto::STATUS_LOST, 1, dto::POST_GUARD_UNOBSERVED)
            );
        }
    }

    #[test]
    fn slot_reuse_never_returns_old_pid_and_latest_is_bounded_to_one_row() {
        let cache = DispatchWaitReceiptCacheV1::<8>::new();
        cache
            .record(PID, DispatchWaitSourceV1::Hint, decision())
            .unwrap();
        let replacement = 0x2007;
        assert_eq!(
            cache.read_at(replacement, 100).unwrap().status,
            dto::STATUS_NOT_OBSERVED
        );
        cache
            .record(replacement, DispatchWaitSourceV1::RunQueue, decision())
            .unwrap();
        assert_eq!(
            cache.read_at(PID, 100).unwrap().status,
            dto::STATUS_NOT_OBSERVED
        );
        let latest = cache.read_at(replacement, 100).unwrap();
        assert_eq!(
            (latest.target_pid, latest.sequence, latest.source),
            (replacement, 2, dto::SOURCE_RUN_QUEUE)
        );
    }

    #[test]
    fn concurrent_queries_never_read_a_torn_tuple() {
        let cache = DispatchWaitReceiptCacheV1::<8>::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for value in 1..=2000 {
                    let input = RegisteredWaitSnapshotV1 {
                        blocked: false,
                        blocked_reason: value as u32,
                        wait_mask: value,
                        ready_mask: value ^ 0x55,
                        deadline_tick: value + 10,
                    };
                    let captured =
                        prepare_registered_wait_resume_from_snapshot(Ok(input), value, || false);
                    let _ = cache.record(PID, DispatchWaitSourceV1::RunQueue, captured);
                }
            });
            for _ in 0..2000 {
                match cache.read_at(PID, 3000) {
                    Ok(row) if row.status == dto::STATUS_OBSERVED => {
                        assert_eq!(row.wait_mask, row.decision_tick);
                        assert_eq!(row.blocked_reason as u64, row.decision_tick);
                        assert_eq!(row.ready_mask, row.decision_tick ^ 0x55);
                        assert_eq!(row.deadline_tick, row.decision_tick + 10);
                        assert!(row.valid());
                    }
                    Ok(row) => assert!(row.valid()),
                    Err(DispatchWaitReceiptErrorV1::Busy) => {}
                    Err(DispatchWaitReceiptErrorV1::LossUnattributed) => {}
                    Err(error) => panic!("unexpected read error: {error:?}"),
                }
            }
        });
    }
}
