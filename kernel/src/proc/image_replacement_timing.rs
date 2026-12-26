//! Bounded scheduler and image timing. The legacy raw exec rows stay empty.

use abi::image_replacement_timing as w;
#[cfg(any(test, kagiroi_linux_personality_active))]
use abi::image_replacement_timing::CloneRecord;
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(4096))]
struct Mirror {
    header: [AtomicU64; w::HEADER_BYTES / 8],
    rows: [[AtomicU64; w::RECORD_BYTES / 8]; w::CAPACITY],
}
const _: () = {
    assert!(core::mem::size_of::<Mirror>() == w::BYTES);
    assert!(core::mem::offset_of!(Mirror, rows) == w::HEADER_BYTES);
};

impl Mirror {
    const fn new() -> Self {
        let mut header = [const { AtomicU64::new(0) }; w::HEADER_BYTES / 8];
        let initial = [
            w::MAGIC,
            w::VERSION,
            w::BYTES as u64,
            w::HEADER_BYTES as u64,
            w::RECORD_BYTES as u64,
            w::CAPACITY as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            w::CLONE_CAPACITY as u64,
            w::CLONE_RECORD_BYTES as u64,
            w::CLONE_OFFSET as u64,
            0,
        ];
        let mut i = 0;
        while i < initial.len() {
            header[i] = AtomicU64::new(initial[i]);
            i += 1;
        }
        header[w::NOTIFICATION_OFFSET / 8] = AtomicU64::new(w::NOTIFICATION_MAGIC);
        header[w::NOTIFICATION_OFFSET / 8 + 1] = AtomicU64::new(w::NOTIFICATION_VERSION);
        header[w::NOTIFICATION_OFFSET / 8 + 2] = AtomicU64::new(w::NOTIFICATION_BYTES as u64);
        header[w::TIMER_MAINTENANCE_OFFSET / 8] = AtomicU64::new(w::TIMER_MAINTENANCE_MAGIC);
        header[w::TIMER_MAINTENANCE_OFFSET / 8 + 1] = AtomicU64::new(w::TIMER_MAINTENANCE_VERSION);
        header[w::TIMER_MAINTENANCE_OFFSET / 8 + 2] =
            AtomicU64::new(w::TIMER_MAINTENANCE_BYTES as u64);
        header[w::CPU_DISPATCH_OFFSET / 8] = AtomicU64::new(w::CPU_DISPATCH_MAGIC);
        header[w::CPU_DISPATCH_OFFSET / 8 + 1] = AtomicU64::new(w::CPU_DISPATCH_VERSION);
        header[w::CPU_DISPATCH_OFFSET / 8 + 2] = AtomicU64::new(w::CPU_DISPATCH_BYTES as u64);
        header[w::INITIAL_RUN_COMMIT_FAILURE_OFFSET / 8] =
            AtomicU64::new(w::INITIAL_RUN_COMMIT_FAILURE_MAGIC);
        header[w::INITIAL_RUN_COMMIT_FAILURE_OFFSET / 8 + 1] =
            AtomicU64::new(w::INITIAL_RUN_COMMIT_FAILURE_VERSION);
        header[w::INITIAL_RUN_COMMIT_FAILURE_OFFSET / 8 + 2] =
            AtomicU64::new(w::INITIAL_RUN_COMMIT_FAILURE_BYTES as u64);
        header[w::MUTATION_QUIESCENCE_OFFSET / 8] = AtomicU64::new(w::MUTATION_QUIESCENCE_MAGIC);
        header[w::MUTATION_QUIESCENCE_OFFSET / 8 + 1] =
            AtomicU64::new(w::MUTATION_QUIESCENCE_VERSION);
        header[w::MUTATION_QUIESCENCE_OFFSET / 8 + 2] =
            AtomicU64::new(w::MUTATION_QUIESCENCE_BYTES as u64);
        header[w::EXECUTION_REJECTION_OFFSET / 8] = AtomicU64::new(w::EXECUTION_REJECTION_MAGIC);
        header[w::EXECUTION_REJECTION_OFFSET / 8 + 1] =
            AtomicU64::new(w::EXECUTION_REJECTION_VERSION);
        header[w::EXECUTION_REJECTION_OFFSET / 8 + 2] =
            AtomicU64::new(w::EXECUTION_REJECTION_BYTES as u64);
        Self {
            header,
            rows: [const { [const { AtomicU64::new(0) }; w::RECORD_BYTES / 8] }; w::CAPACITY],
        }
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn increment(&self, cell: usize) {
        // One attempt, never fetch_update's software CAS loop. Contention can
        // undercount; a positive value indicates an event, not an exact total.
        // A failed 0 -> 1 CAS means another updater already made it nonzero.
        let before = self.header[cell].load(Ordering::Relaxed);
        if let Some(after) = before.checked_add(1) {
            let _ = self.header[cell].compare_exchange(
                before,
                after,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }
    fn initial_run_commit_failure(&self, record: w::InitialRunCommitFailureRecord) {
        let cells = &self.header[w::INITIAL_RUN_COMMIT_FAILURE_OFFSET / 8
            ..(w::INITIAL_RUN_COMMIT_FAILURE_OFFSET + w::INITIAL_RUN_COMMIT_FAILURE_BYTES) / 8];
        // First refused branch only. No lock, allocation, clock or retry; this
        // observer never changes the original error or publication outcome.
        if cells[3]
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        for (cell, word) in cells[4..].iter().zip(record.words()[4..].iter()) {
            cell.store(*word, Ordering::Relaxed);
        }
        cells[3].store(2, Ordering::Release);
    }
    fn execution_rejection(&self, record: abi::execution_rejection::Record) {
        let Some(row) = record.row() else {
            return;
        };
        let start = w::EXECUTION_REJECTION_OFFSET / 8
            + abi::execution_rejection::HEADER_WORDS
            + row * abi::execution_rejection::ROW_WORDS;
        let cells = &self.header[start..start + abi::execution_rejection::ROW_WORDS];
        if cells[0]
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        for (cell, word) in cells[1..].iter().zip(record.words()[1..].iter()) {
            cell.store(*word, Ordering::Relaxed);
        }
        cells[0].store(2, Ordering::Release);
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn observe<T>(&self, change: impl FnOnce(&Self) -> T) -> Option<T> {
        let revision = self.header[w::REVISION_WORD].load(Ordering::Acquire);
        let Some(next) = revision.checked_add(2) else {
            self.increment(w::LOSS_WORD);
            return None;
        };
        if revision & 1 != 0
            || self.header[w::REVISION_WORD]
                .compare_exchange(revision, revision + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.increment(w::LOSS_WORD);
            return None;
        }
        let result = change(self);
        self.header[w::REVISION_WORD].store(next, Ordering::Release);
        Some(result)
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn read_clone(&self, row: usize) -> Option<CloneRecord> {
        if row >= self.header[w::CLONE_CLAIMED_WORD].load(Ordering::Acquire) as usize {
            return None;
        }
        let at = w::CLONE_OFFSET / 8 + row * w::CLONE_RECORD_BYTES / 8;
        let revision = self.header[at].load(Ordering::Acquire);
        if revision & 1 != 0 {
            return None;
        }
        let mut bytes = [0; w::CLONE_RECORD_BYTES];
        for (i, part) in bytes.chunks_exact_mut(8).enumerate() {
            part.copy_from_slice(&self.header[at + i].load(Ordering::Acquire).to_le_bytes());
        }
        if self.header[at].load(Ordering::Acquire) != revision {
            return None;
        }
        CloneRecord::decode(&bytes).ok()
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn put_clone(&self, row: usize, r: &CloneRecord) {
        let Ok(bytes) = r.encode() else {
            self.increment(w::INVALID_WORD);
            self.increment(w::LOSS_WORD);
            return;
        };
        let at = w::CLONE_OFFSET / 8 + row * w::CLONE_RECORD_BYTES / 8;
        self.header[at].store(r.revision - 1, Ordering::Release);
        core::sync::atomic::fence(Ordering::SeqCst);
        for (i, part) in bytes[8..].chunks_exact(8).enumerate() {
            self.header[at + 1 + i].store(
                u64::from_le_bytes(part.try_into().unwrap()),
                Ordering::Relaxed,
            );
        }
        self.header[at].store(r.revision, Ordering::Release);
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn clone_attempt(
        &self,
        pid: u32,
        flags: u64,
        frequency: u64,
        entry: u64,
        mode: Option<w::CloneMode>,
        errno: Option<i64>,
    ) -> Option<usize> {
        self.observe(|m| {
            let row = m.header[w::CLONE_CLAIMED_WORD].load(Ordering::Acquire) as usize;
            if row >= w::CLONE_CAPACITY {
                m.increment(w::OVERFLOW_WORD);
                m.increment(w::LOSS_WORD);
                return None;
            }
            let record = CloneRecord {
                revision: 2,
                ordinal: row as u64 + 1,
                parent_full_tid: pid,
                mode,
                original_flags: flags,
                child: None,
                entry,
                child_owned: None,
                returned: None,
                frequency,
                errno,
                fork_copy: None,
                fork_work: None,
            };
            if record.encode().is_err() {
                m.increment(w::INVALID_WORD);
                m.increment(w::LOSS_WORD);
                return None;
            }
            m.put_clone(row, &record);
            m.header[w::CLONE_CLAIMED_WORD].store(row as u64 + 1, Ordering::Release);
            Some(row)
        })
        .flatten()
    }
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn update_clone(&self, row: usize, change: impl FnOnce(&mut CloneRecord)) {
        self.observe(|m| {
            let Some(mut record) = m.read_clone(row) else {
                m.increment(w::LOSS_WORD);
                return;
            };
            let Some(revision) = record.revision.checked_add(2) else {
                m.increment(w::LOSS_WORD);
                return;
            };
            change(&mut record);
            record.revision = revision;
            m.put_clone(row, &record);
        });
    }
    #[cfg(test)]
    fn bytes(&self) -> [u8; w::BYTES] {
        let mut bytes = [0; w::BYTES];
        for (i, value) in self
            .header
            .iter()
            .chain(self.rows.iter().flatten())
            .enumerate()
        {
            bytes[i * 8..i * 8 + 8].copy_from_slice(&value.load(Ordering::Acquire).to_le_bytes());
        }
        bytes
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy)]
enum CloneAdmission {
    Unclassified,
    Excluded,
    Retained(Option<usize>),
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Shared production diagnostic state; no row is claimed before actual mode
/// classification. A failed publication is never retried by a later callback.
struct CloneObservation<'a> {
    mirror: &'a Mirror,
    parent: u32,
    flags: u64,
    frequency: u64,
    entry: u64,
    admission: core::cell::Cell<CloneAdmission>,
}
#[cfg(any(test, kagiroi_linux_personality_active))]
impl<'a> CloneObservation<'a> {
    fn new(mirror: &'a Mirror, parent: u32, flags: u64, frequency: u64, entry: u64) -> Self {
        Self {
            mirror,
            parent,
            flags,
            frequency,
            entry,
            admission: core::cell::Cell::new(CloneAdmission::Unclassified),
        }
    }
    fn admit(&self, mode: Option<w::CloneMode>, errno: Option<i64>) {
        let row = self.mirror.clone_attempt(
            self.parent,
            self.flags,
            self.frequency,
            self.entry,
            mode,
            errno,
        );
        self.admission.set(CloneAdmission::Retained(row));
    }
    fn mode(&self, mode: w::CloneMode) {
        if !matches!(self.admission.get(), CloneAdmission::Unclassified) {
            return;
        }
        if mode == w::CloneMode::ThreadGroup {
            self.admission.set(CloneAdmission::Excluded);
            self.mirror.increment(w::THREAD_GROUP_EXCLUDED_WORD);
        } else {
            self.admit(Some(mode), None);
        }
    }
    fn update(&self, change: impl FnOnce(&mut CloneRecord)) {
        if let CloneAdmission::Retained(Some(row)) = self.admission.get() {
            self.mirror.update_clone(row, change);
        }
    }
    fn rejected(&self, errno: i64) {
        if matches!(self.admission.get(), CloneAdmission::Unclassified) {
            self.admit(None, Some(errno));
        } else {
            self.update(|r| r.errno = Some(errno));
        }
    }
    fn fork_copy_returned(&self, start: u64, end: u64, work: w::ForkWork) {
        self.update(|r| {
            if r.fork_copy.is_none() {
                r.fork_copy = Some((start, end));
                r.fork_work = Some(work);
            }
        });
    }
    fn child(&self, child: w::CloneChildIdentity, at: u64) {
        self.update(|r| {
            r.child = Some(child);
            r.child_owned = Some(at);
        });
    }
    fn returned(&self, at: u64) {
        self.update(|r| r.returned = Some(at));
    }
}

#[cfg(all(target_arch = "aarch64", not(test)))]
#[unsafe(no_mangle)]
static KAGIROI_IMAGE_REPLACEMENT_TIMING_V1: Mirror = Mirror::new();

#[cfg(test)]
static NOTIFICATION_TEST_MIRROR: Mirror = Mirror::new();

pub(crate) fn initial_run_commit_failure(record: w::InitialRunCommitFailureRecord) {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    mirror.initial_run_commit_failure(record);
}

/// The failing resource decision itself supplies the subject and detail.
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) fn observe_release_admission(
    pid: u32,
    root: u64,
    phase: u8,
    error: crate::sched::execution_retirement_core::ExecutionRetirementErrorV1,
) {
    use crate::sched::execution_retirement_core::ExecutionRetirementErrorV1 as E;
    let (reason, held) = match error {
        E::CreationIntroductionsActive { active_count } => (1, Some(u64::from(active_count))),
        E::CreationPhaseNotCommitted { observed_phase } => (2, Some(u64::from(observed_phase))),
        E::CreationAdmissionConflict => (3, None),
        E::CreationAdmissionMismatch => (4, None),
        _ => (5, None),
    };
    let record = abi::execution_rejection::Record::new(
        abi::execution_rejection::Site::ReleaseAdmission,
        reason,
        crate::sched::arch::current_core_id(),
    )
    .identity(pid, root, 0, 0)
    .value(13, u64::from(phase));
    execution_rejection(match held {
        Some(value) => record.value(12, value),
        None => record,
    });
}

pub(crate) fn execution_rejection(record: abi::execution_rejection::Record) {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    mirror.execution_rejection(record);
}

#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
fn notification_cell(field: w::NotificationCounter) -> &'static AtomicU64 {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    &mirror.header[w::NOTIFICATION_OFFSET / 8 + field as usize]
}

/// Independent of the request observer's contended writer. Each primitive is
/// bounded atomic bookkeeping; no observer failure changes scheduling or I/O.
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn notification_add(field: w::NotificationCounter, value: u64) {
    if notification_cell(field)
        .fetch_add(value, Ordering::AcqRel)
        .checked_add(value)
        .is_none()
    {
        notification_cell(w::NotificationCounter::Quality).fetch_or(1, Ordering::Release);
    }
}

#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn notification_age_max(value: u64) {
    notification_cell(w::NotificationCounter::MaxObservedPendingAgeLowerBoundTicks)
        .fetch_max(value, Ordering::AcqRel);
}
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn notification_age_invalid() {
    notification_cell(w::NotificationCounter::Quality).fetch_or(2, Ordering::Release);
}

#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) struct NotificationActivity;
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
impl Drop for NotificationActivity {
    fn drop(&mut self) {
        if notification_cell(w::NotificationCounter::ActiveUpdates).fetch_sub(1, Ordering::AcqRel)
            == 0
        {
            notification_cell(w::NotificationCounter::Quality).fetch_or(1, Ordering::Release);
        }
    }
}
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn notification_activity() -> NotificationActivity {
    notification_add(w::NotificationCounter::ActiveUpdates, 1);
    NotificationActivity
}

/// One acquisition-local aggregate. Polling touches only these local scalars;
/// shared counters are published on admission/finish, never per spin iteration.
pub(crate) struct MutationAttempt<'a> {
    mirror: &'a Mirror,
    created: bool,
    pending: bool,
    first: bool,
    polls: u64,
    max_readers: u64,
    deferred: u64,
    quality: u64,
}
impl<'a> MutationAttempt<'a> {
    fn new(mirror: &'a Mirror) -> Self {
        let value = Self {
            mirror,
            created: false,
            pending: false,
            first: false,
            polls: 0,
            max_readers: 0,
            deferred: 0,
            quality: 0,
        };
        value.add(w::MutationQuiescenceCounter::ActiveCalls, 1);
        value.add(w::MutationQuiescenceCounter::Attempts, 1);
        value
    }
    fn cell(&self, index: usize) -> &AtomicU64 {
        &self.mirror.header[w::MUTATION_QUIESCENCE_OFFSET / 8 + index]
    }
    fn add(&self, counter: w::MutationQuiescenceCounter, value: u64) {
        if self
            .cell(counter as usize)
            .fetch_add(value, Ordering::AcqRel)
            .checked_add(value)
            .is_none()
        {
            self.cell(w::MutationQuiescenceCounter::Quality as usize)
                .fetch_or(1, Ordering::Release);
        }
    }
    fn decrement(&self, counter: w::MutationQuiescenceCounter) {
        if self.cell(counter as usize).fetch_sub(1, Ordering::AcqRel) == 0 {
            self.cell(w::MutationQuiescenceCounter::Quality as usize)
                .fetch_or(1, Ordering::Release);
        }
    }
    pub(crate) fn pending_started(&mut self, identity: w::MutationWriterIdentity, readers: u64) {
        if self.created {
            self.quality |= 2;
            return;
        }
        self.created = true;
        self.pending = true;
        self.max_readers = readers;
        self.add(w::MutationQuiescenceCounter::Created, 1);
        self.add(w::MutationQuiescenceCounter::ActivePending, 1);
        let first = self.cell(15);
        self.first = first.load(Ordering::Relaxed) == 0
            && first
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        if self.first {
            for (index, value) in [
                identity.core,
                u64::from(identity.full_pid),
                identity.root,
                identity.incarnation,
                identity.address_revision,
                identity.gate_generation,
                identity.nonce,
                identity.topology_generation,
                readers,
                0,
                0,
                readers,
            ]
            .into_iter()
            .enumerate()
            {
                self.cell(16 + index).store(value, Ordering::Relaxed);
            }
            self.cell(15).store(2, Ordering::Release);
        }
    }
    pub(crate) fn poll(&mut self, readers: u64) {
        match self.polls.checked_add(1) {
            Some(next) => self.polls = next,
            None => self.quality |= 1,
        }
        self.max_readers = self.max_readers.max(readers);
    }
    pub(crate) fn other_writer_deferred(&mut self) {
        match self.deferred.checked_add(1) {
            Some(next) => self.deferred = next,
            None => self.quality |= 1,
        }
    }
    fn finish(&mut self, outcome: u64, counter: w::MutationQuiescenceCounter) {
        if !self.pending {
            self.quality |= 2;
            return;
        }
        self.add(counter, 1);
        if self.first {
            self.cell(26).store(self.polls, Ordering::Relaxed);
            self.cell(27).store(self.max_readers, Ordering::Relaxed);
            self.cell(25).store(outcome, Ordering::Release);
        }
        self.pending = false;
        self.decrement(w::MutationQuiescenceCounter::ActivePending);
    }
    pub(crate) fn promoted(&mut self) {
        self.finish(1, w::MutationQuiescenceCounter::Promoted);
    }
    pub(crate) fn cancelled(&mut self) {
        self.finish(2, w::MutationQuiescenceCounter::Cancelled);
    }
    pub(crate) fn quarantined(&mut self) {
        self.finish(3, w::MutationQuiescenceCounter::Quarantined);
    }
}
impl Drop for MutationAttempt<'_> {
    fn drop(&mut self) {
        if !self.created {
            self.add(w::MutationQuiescenceCounter::Rejected, 1);
        }
        if self.pending {
            self.quality |= 4;
        } // No fabricated cancellation on lost custody.
        if self.polls != 0 {
            self.add(w::MutationQuiescenceCounter::Polls, self.polls);
        }
        if self.deferred != 0 {
            self.add(w::MutationQuiescenceCounter::Deferred, self.deferred);
        }
        if self.max_readers != 0 {
            self.cell(w::MutationQuiescenceCounter::MaxReaders as usize)
                .fetch_max(self.max_readers, Ordering::AcqRel);
        }
        if self.quality != 0 {
            self.cell(w::MutationQuiescenceCounter::Quality as usize)
                .fetch_or(self.quality, Ordering::Release);
        }
        self.decrement(w::MutationQuiescenceCounter::ActiveCalls);
    }
}
pub(crate) fn mutation_attempt() -> MutationAttempt<'static> {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    MutationAttempt::new(mirror)
}

fn cpu_dispatch_cells() -> &'static [AtomicU64] {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    &mirror.header[w::CPU_DISPATCH_OFFSET / 8..(w::CPU_DISPATCH_OFFSET + w::CPU_DISPATCH_BYTES) / 8]
}
fn cpu_dispatch_row(core: usize, change: impl FnOnce(&[AtomicU64])) {
    let all = cpu_dispatch_cells();
    if core >= w::CPU_DISPATCH_CAPACITY {
        all[3].fetch_or(2, Ordering::Release);
        return;
    }
    let start = w::CPU_DISPATCH_HEADER_WORDS + core * w::CPU_DISPATCH_CORE_WORDS;
    let row = &all[start..start + w::CPU_DISPATCH_CORE_WORDS];
    let before = row[0].load(Ordering::Acquire);
    let Some(after) = before.checked_add(2) else {
        all[3].fetch_or(1, Ordering::Release);
        return;
    };
    if before & 1 != 0
        || row[0]
            .compare_exchange(before, before + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        all[3].fetch_or(8, Ordering::Release);
        return;
    }
    change(row);
    row[0].store(after, Ordering::Release);
}
fn cpu_dispatch_add(row: &[AtomicU64], index: usize) {
    if let Some(after) = row[index].load(Ordering::Relaxed).checked_add(1) {
        row[index].store(after, Ordering::Relaxed);
    } else {
        cpu_dispatch_cells()[3].fetch_or(1, Ordering::Release);
    }
}
/// One BSP publication after the real boot current/ActiveEL0 frontier. This
/// is a diagnostic snapshot, not a topology reader or scheduling permission.
pub(crate) fn cpu_boot_ready(bitmap: u64, generation: u64) {
    let all = cpu_dispatch_cells();
    if bitmap == 0 || bitmap & 1 == 0 || generation == 0 || all[4].load(Ordering::Acquire) != 0 {
        all[3].fetch_or(4, Ordering::Release);
        return;
    }
    if bitmap >> w::CPU_DISPATCH_CAPACITY != 0 {
        all[3].fetch_or(2, Ordering::Release);
    }
    all[5].store(bitmap, Ordering::Relaxed);
    all[6].store(generation, Ordering::Relaxed);
    all[4].store(1, Ordering::Release);
}
pub(crate) fn cpu_timer_irq(core: usize, mpidr: u64) {
    let all = cpu_dispatch_cells();
    if core >= w::CPU_DISPATCH_CAPACITY {
        all[3].fetch_or(2, Ordering::Release);
        return;
    }
    let start = w::CPU_DISPATCH_HEADER_WORDS + core * w::CPU_DISPATCH_CORE_WORDS;
    if all[start + 1].load(Ordering::Acquire) & w::CPU_IRQ_OBSERVED != 0 {
        return;
    }
    cpu_dispatch_row(core, |row| {
        row[2].store(mpidr, Ordering::Relaxed);
        cpu_dispatch_add(row, 3);
        row[1].fetch_or(w::CPU_IRQ_OBSERVED, Ordering::Relaxed);
    });
}
pub(crate) fn cpu_idle_attempt(core: usize) {
    cpu_dispatch_row(core, |r| cpu_dispatch_add(r, 4));
}
pub(crate) fn cpu_idle_switched(core: usize) {
    cpu_dispatch_row(core, |r| cpu_dispatch_add(r, 5));
}
/// Called only after actual selected current/claim publication, while its
/// original Proc pin still owns the generation provenance. Until the first
/// actual SVC, a new complete tuple replaces the old projection atomically
/// with invalidation of that tuple's entry/SVC fields. Scalars grant no rights.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cpu_selected(
    core: usize,
    pid: u32,
    root: u64,
    root_generation: Result<
        crate::proc::execution_address_identity::PinnedProcRootGenerationV1,
        (),
    >,
    incarnation: u64,
    revision: u64,
) {
    let all = cpu_dispatch_cells();
    if core >= w::CPU_DISPATCH_CAPACITY {
        all[3].fetch_or(2, Ordering::Release);
        return;
    }
    let start = w::CPU_DISPATCH_HEADER_WORDS + core * w::CPU_DISPATCH_CORE_WORDS;
    if all[start + 1].load(Ordering::Acquire) & w::CPU_ACTUAL_SVC != 0 {
        return;
    }
    cpu_dispatch_row(core, |row| {
        let flags = row[1].load(Ordering::Relaxed);
        if flags & w::CPU_ACTUAL_SVC != 0 {
            return;
        }
        cpu_dispatch_add(row, 6);
        use crate::proc::execution_address_identity::PinnedProcRootGenerationV1 as P;
        let provenance = match root_generation {
            Ok(P::PublishedAtAcquisition(value)) if value != 0 => {
                Some((w::CPU_ROOT_GENERATION, value))
            }
            Ok(P::VerifiedUncohorted) => Some((w::CPU_VERIFIED_UNCOHORTED, 0)),
            _ => None,
        };
        let same = flags & w::CPU_SELECTED != 0
            && provenance.is_some()
            && provenance.map(|p| p.0)
                == Some(flags & (w::CPU_ROOT_GENERATION | w::CPU_VERIFIED_UNCOHORTED))
            && row[7].load(Ordering::Relaxed) == u64::from(pid)
            && row[8].load(Ordering::Relaxed) == root
            && Some(row[9].load(Ordering::Relaxed)) == provenance.map(|p| p.1)
            && row[10].load(Ordering::Relaxed) == incarnation
            && row[11].load(Ordering::Relaxed) == revision;
        if same {
            return;
        }
        // Do not attach an older tuple's IRQ arrival to a newly selected PID,
        // root generation, incarnation or saved-context revision.
        for i in 7..15 {
            row[i].store(0, Ordering::Relaxed);
        }
        for i in 17..20 {
            row[i].store(0, Ordering::Relaxed);
        }
        row[1].store(
            flags
                & !(w::CPU_SELECTED
                    | w::CPU_ROOT_GENERATION
                    | w::CPU_ACTUAL_ENTRY
                    | w::CPU_ACTUAL_SVC
                    | w::CPU_VERIFIED_UNCOHORTED),
            Ordering::Relaxed,
        );
        let Some((provenance_flag, generation)) = provenance else {
            cpu_dispatch_add(row, 15);
            return;
        };
        row[7].store(u64::from(pid), Ordering::Relaxed);
        row[8].store(root, Ordering::Relaxed);
        row[9].store(generation, Ordering::Relaxed);
        row[10].store(incarnation, Ordering::Relaxed);
        row[11].store(revision, Ordering::Relaxed);
        row[1].fetch_or(w::CPU_SELECTED | provenance_flag, Ordering::Relaxed);
    });
}
pub(crate) fn cpu_entry_observation_pending(core: usize) -> bool {
    let all = cpu_dispatch_cells();
    if core >= w::CPU_DISPATCH_CAPACITY {
        all[3].fetch_or(2, Ordering::Release);
        return false;
    }
    let start = w::CPU_DISPATCH_HEADER_WORDS + core * w::CPU_DISPATCH_CORE_WORDS;
    all[start + 1].load(Ordering::Acquire) & w::CPU_ACTUAL_SVC == 0
}
/// Projection after successful real ActiveEL0 release. An IRQ proves only
/// EL0 context arrival. Only an actual synchronous SVC (ESR.EC=0x15) proves
/// user instruction execution. No lookup, authority or CPU time is inferred.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cpu_actual_entry(
    core: usize,
    pid: u32,
    root: u64,
    incarnation: u64,
    revision: u64,
    tick: u64,
    kind: u64,
    elr: u64,
    esr: u64,
) {
    let all = cpu_dispatch_cells();
    if core >= w::CPU_DISPATCH_CAPACITY {
        all[3].fetch_or(2, Ordering::Release);
        return;
    }
    let start = w::CPU_DISPATCH_HEADER_WORDS + core * w::CPU_DISPATCH_CORE_WORDS;
    if all[start + 1].load(Ordering::Acquire) & w::CPU_ACTUAL_SVC != 0 {
        return;
    }
    cpu_dispatch_row(core, |row| {
        let flags = row[1].load(Ordering::Relaxed);
        if flags & w::CPU_ACTUAL_SVC != 0 {
            return;
        }
        if flags & w::CPU_SELECTED == 0
            || row[7].load(Ordering::Relaxed) != u64::from(pid)
            || row[8].load(Ordering::Relaxed) != root
            || row[10].load(Ordering::Relaxed) != incarnation
            || row[11].load(Ordering::Relaxed) != revision
        {
            cpu_dispatch_add(row, 16);
            return;
        }
        if elr == 0
            || !matches!(
                kind,
                w::CPU_ENTRY_IRQ_UNCLASSIFIED | w::CPU_ENTRY_SYNC | w::CPU_ENTRY_OTHER_EXCEPTION
            )
            || (flags & w::CPU_ACTUAL_ENTRY != 0 && tick < row[12].load(Ordering::Relaxed))
        {
            all[3].fetch_or(4, Ordering::Release);
            return;
        }
        if flags & w::CPU_ACTUAL_ENTRY == 0 {
            row[12].store(tick, Ordering::Relaxed);
            row[13].store(kind, Ordering::Relaxed);
            row[14].store(elr, Ordering::Relaxed);
            row[1].fetch_or(w::CPU_ACTUAL_ENTRY, Ordering::Relaxed);
        }
        if kind == w::CPU_ENTRY_SYNC && (esr >> 26) & 63 == 0x15 {
            row[17].store(tick, Ordering::Relaxed);
            row[18].store(elr, Ordering::Relaxed);
            row[19].store(esr, Ordering::Relaxed);
            row[1].fetch_or(w::CPU_ACTUAL_SVC, Ordering::Relaxed);
        }
    });
}

fn timer_cell(index: usize) -> &'static AtomicU64 {
    #[cfg(test)]
    let mirror = &NOTIFICATION_TEST_MIRROR;
    #[cfg(not(test))]
    let mirror = &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1;
    &mirror.header[w::TIMER_MAINTENANCE_OFFSET / 8 + index]
}
fn timer_add(index: usize, value: u64) {
    if timer_cell(index)
        .fetch_add(value, Ordering::AcqRel)
        .checked_add(value)
        .is_none()
    {
        timer_cell(w::TimerMaintenanceCounter::Quality as usize).fetch_or(1, Ordering::Release);
    }
}
pub(crate) struct TimerTickActivity;
pub(crate) fn timer_tick_activity() -> TimerTickActivity {
    timer_add(w::TimerMaintenanceCounter::ActiveTicks as usize, 1);
    TimerTickActivity
}
pub(crate) fn timer_tick_publish(local: &w::TimerMaintenanceLocal) {
    let words = local.words();
    timer_cell(w::TimerMaintenanceCounter::Quality as usize).fetch_or(words[3], Ordering::Release);
    for (index, value) in words.iter().copied().enumerate().skip(5) {
        if value != 0 {
            timer_add(index, value);
        }
    }
}
impl Drop for TimerTickActivity {
    fn drop(&mut self) {
        if timer_cell(w::TimerMaintenanceCounter::ActiveTicks as usize)
            .fetch_sub(1, Ordering::AcqRel)
            == 0
        {
            timer_cell(w::TimerMaintenanceCounter::Quality as usize).fetch_or(1, Ordering::Release);
        }
    }
}

#[cfg(all(target_arch = "aarch64", not(test), kagiroi_linux_personality_active))]
mod runtime {
    use super::*;
    fn mirror() -> &'static Mirror {
        &KAGIROI_IMAGE_REPLACEMENT_TIMING_V1
    }
    pub(crate) fn counter() -> u64 {
        // Read in place where the virtual clock is sealed; a physical counter
        // read leaves the guest for every timing record.
        crate::arch::aarch64::timer::linux_monotonic_counter()
    }
    fn frequency() -> u64 {
        crate::arch::aarch64::timer::read_cntfrq()
    }
    pub(crate) struct CloneAttempt {
        observation: CloneObservation<'static>,
    }
    impl CloneAttempt {
        pub(crate) fn new(parent: u32, flags: u64) -> Self {
            Self {
                observation: CloneObservation::new(mirror(), parent, flags, frequency(), counter()),
            }
        }
        pub(crate) fn mode(&self, mode: w::CloneMode) {
            self.observation.mode(mode);
        }
        pub(crate) fn fork_copy_returned(&self, start: u64, end: u64, work: w::ForkWork) {
            self.observation.fork_copy_returned(start, end, work);
        }
        pub(crate) fn child(&self, child: Option<w::CloneChildIdentity>) {
            if let Some(child) = child {
                self.observation.child(child, counter());
            }
        }
        pub(crate) fn rejected(&self, errno: isize) {
            self.observation.rejected(errno as i64);
        }
    }
    impl Drop for CloneAttempt {
        fn drop(&mut self) {
            self.observation.returned(counter());
        }
    }
}
#[cfg(all(target_arch = "aarch64", not(test), kagiroi_linux_personality_active))]
pub(crate) use runtime::CloneAttempt;
#[cfg(all(target_arch = "aarch64", not(test), kagiroi_linux_personality_active))]
pub(crate) use runtime::counter;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actual_clone_scope_excludes_threads_without_consuming_process_capacity() {
        let m = Mirror::new();
        for _ in 0..64 {
            let attempt = CloneObservation::new(&m, 4103, 4001536, 24_000_000, 1);
            attempt.mode(w::CloneMode::ThreadGroup);
            attempt.rejected(-22);
            attempt.returned(2);
        }
        assert_eq!(w::decode(&m.bytes()).unwrap().clone_claimed, 0);
        for i in 0..w::CLONE_CAPACITY {
            let start = i as u64 * 10;
            let attempt = CloneObservation::new(&m, 4103, 18874385, 24_000_000, start);
            attempt.mode(w::CloneMode::ForkLike);
            attempt.fork_copy_returned(start + 1, start + 3, w::ForkWork::new());
            attempt.child(
                w::CloneChildIdentity {
                    full_pid: 4104,
                    root: 0x8000,
                    root_generation: 2,
                    address_revision: 3,
                },
                start + 4,
            );
            attempt.returned(start + 5);
        }
        let overflow = CloneObservation::new(&m, 4103, 17, 24_000_000, 200);
        overflow.mode(w::CloneMode::ForkLike);
        overflow.rejected(-12);
        overflow.returned(201);
        let bytes = m.bytes();
        let snapshot = w::decode(&bytes).unwrap();
        assert_eq!(snapshot.clone_claimed, w::CLONE_CAPACITY);
        assert_eq!(snapshot.thread_group_excluded, 64);
        assert_eq!(
            (snapshot.loss, snapshot.overflow, snapshot.invalid),
            (1, 1, 0)
        );
        for i in 0..w::CLONE_CAPACITY {
            let row = snapshot.clone_record(i).unwrap();
            assert_eq!(row.mode, Some(w::CloneMode::ForkLike));
            assert_eq!(row.fork_copy, Some((i as u64 * 10 + 1, i as u64 * 10 + 3)));
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    #[test]
    fn execution_rejection_keeps_independent_first_rows_and_inflight_missing() {
        use abi::execution_rejection::{Record, Row, Site};
        let mirror = Mirror::new();
        let read = || {
            let mut bytes = [0; w::EXECUTION_REJECTION_BYTES];
            for (i, cell) in mirror.header[w::EXECUTION_REJECTION_OFFSET / 8
                ..(w::EXECUTION_REJECTION_OFFSET + w::EXECUTION_REJECTION_BYTES) / 8]
                .iter()
                .enumerate()
            {
                bytes[i * 8..i * 8 + 8]
                    .copy_from_slice(&cell.load(Ordering::Acquire).to_le_bytes());
            }
            abi::execution_rejection::decode(&bytes).unwrap()
        };
        assert_eq!(read(), [Row::Empty; abi::execution_rejection::ROWS]);
        let first = Record::new(Site::PathCopyIn, 4, 1)
            .identity(4103, 0x123000, 9, 2)
            .value(12, 8)
            .value(14, (-14i64) as u64);
        mirror.execution_rejection(first);
        mirror.execution_rejection(Record::new(Site::PollInitialRead, 12, 0));
        assert_eq!(
            read(),
            [
                Row::Complete(first),
                Row::Empty,
                Row::Empty,
                Row::Empty,
                Row::Empty
            ]
        );
        let waitset = Record::new(Site::WaitsetCompletion, 2, 2);
        mirror.execution_rejection(waitset);
        mirror.execution_rejection(Record::new(Site::WaitsetRegistration, 3, 0));
        assert_eq!(read()[1], Row::Complete(waitset));
        let busy = Record::new(Site::CloneBusy, 2, 0)
            .identity(32777, 0, 0, 0)
            .value(12, 0)
            .value(13, 0x100)
            .value(14, (-abi::errno::EBUSY) as u64);
        let pressure = Record::new(Site::CloneAdmission, 3, 1)
            .identity(32778, 0, 0, 0)
            .value(14, (-abi::errno::EAGAIN) as u64);
        mirror.execution_rejection(busy);
        mirror.execution_rejection(pressure);
        mirror.execution_rejection(busy.value(13, 0x101));
        assert_eq!(read()[2], Row::Complete(pressure));
        assert_eq!(read()[4], Row::Complete(busy));
        let fresh = Mirror::new();
        let start = w::EXECUTION_REJECTION_OFFSET / 8
            + abi::execution_rejection::HEADER_WORDS
            + abi::execution_rejection::ROW_WORDS;
        fresh.header[start].store(1, Ordering::Release);
        fresh.execution_rejection(Record::new(Site::WaitsetRegistration, 3, 0));
        assert_eq!(fresh.header[start].load(Ordering::Acquire), 1);
        execution_rejection(first);
        assert_eq!(read()[0], Row::Complete(first));
    }
}
