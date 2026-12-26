//! Fixed diagnostic aggregates. These values are elapsed counter observations,
//! never execution authority, CPU time, rollback proof, or complete history.

use crate::image_replacement::{RawInputDeliveryV2, RequestBindingV1};

pub const SYMBOL: &str = "KAGIROI_IMAGE_REPLACEMENT_TIMING_V1";
pub const MAGIC: u64 = u64::from_le_bytes(*b"KXTIME01");
pub const VERSION: u64 = 13;
pub const HEADER_BYTES: usize = 8192;
pub const RECORD_BYTES: usize = 640;
pub const CAPACITY: usize = 32;
pub const BYTES: usize = HEADER_BYTES + RECORD_BYTES * CAPACITY;
pub const CLONE_OFFSET: usize = 128;
pub const CLONE_RECORD_BYTES: usize = 272;
pub const CLONE_CAPACITY: usize = 16;
pub const CLONE_END: usize = CLONE_OFFSET + CLONE_RECORD_BYTES * CLONE_CAPACITY;
pub const BATCH_PROLOGUE_OFFSET: usize = CLONE_END;
pub const BATCH_PROLOGUE_BYTES: usize = 128;
pub const NOTIFICATION_OFFSET: usize = BATCH_PROLOGUE_OFFSET + BATCH_PROLOGUE_BYTES;
pub const NOTIFICATION_WORDS: usize = 32;
pub const NOTIFICATION_BYTES: usize = NOTIFICATION_WORDS * 8;
pub const NOTIFICATION_MAGIC: u64 = u64::from_le_bytes(*b"KWNOT159");
pub const NOTIFICATION_VERSION: u64 = 1;
pub const TIMER_MAINTENANCE_OFFSET: usize = NOTIFICATION_OFFSET + NOTIFICATION_BYTES;
pub const TIMER_MAINTENANCE_WORDS: usize = 32;
pub const TIMER_MAINTENANCE_BYTES: usize = TIMER_MAINTENANCE_WORDS * 8;
pub const TIMER_MAINTENANCE_MAGIC: u64 = u64::from_le_bytes(*b"KWTMR160");
pub const TIMER_MAINTENANCE_VERSION: u64 = 1;
pub const CPU_DISPATCH_OFFSET: usize = TIMER_MAINTENANCE_OFFSET + TIMER_MAINTENANCE_BYTES;
pub const CPU_DISPATCH_HEADER_WORDS: usize = 8;
pub const CPU_DISPATCH_CORE_WORDS: usize = 20;
pub const CPU_DISPATCH_CAPACITY: usize = 4;
pub const CPU_DISPATCH_WORDS: usize =
    CPU_DISPATCH_HEADER_WORDS + CPU_DISPATCH_CORE_WORDS * CPU_DISPATCH_CAPACITY;
pub const CPU_DISPATCH_BYTES: usize = CPU_DISPATCH_WORDS * 8;
pub const CPU_DISPATCH_MAGIC: u64 = u64::from_le_bytes(*b"KCPU0162");
pub const CPU_DISPATCH_VERSION: u64 = 1;
pub const INITIAL_RUN_COMMIT_FAILURE_OFFSET: usize = CPU_DISPATCH_OFFSET + CPU_DISPATCH_BYTES;
pub const INITIAL_RUN_COMMIT_FAILURE_WORDS: usize = 16;
pub const INITIAL_RUN_COMMIT_FAILURE_BYTES: usize = INITIAL_RUN_COMMIT_FAILURE_WORDS * 8;
pub const INITIAL_RUN_COMMIT_FAILURE_MAGIC: u64 = u64::from_le_bytes(*b"KICF0162");
pub const INITIAL_RUN_COMMIT_FAILURE_VERSION: u64 = 1;
pub const MUTATION_QUIESCENCE_OFFSET: usize =
    INITIAL_RUN_COMMIT_FAILURE_OFFSET + INITIAL_RUN_COMMIT_FAILURE_BYTES;
pub const MUTATION_QUIESCENCE_WORDS: usize = 32;
pub const MUTATION_QUIESCENCE_BYTES: usize = MUTATION_QUIESCENCE_WORDS * 8;
pub const MUTATION_QUIESCENCE_MAGIC: u64 = u64::from_le_bytes(*b"KUMQ0162");
pub const MUTATION_QUIESCENCE_VERSION: u64 = 1;
pub const EXECUTION_REJECTION_OFFSET: usize =
    MUTATION_QUIESCENCE_OFFSET + MUTATION_QUIESCENCE_BYTES;
pub const EXECUTION_REJECTION_BYTES: usize = 672;
pub const EXECUTION_REJECTION_MAGIC: u64 = u64::from_le_bytes(*b"KXRE11SR");
pub const EXECUTION_REJECTION_VERSION: u64 = 11;
const _: () = assert!(EXECUTION_REJECTION_BYTES == crate::execution_rejection::BYTES);
const _: () = assert!(EXECUTION_REJECTION_MAGIC == crate::execution_rejection::MAGIC);
const _: () = assert!(EXECUTION_REJECTION_VERSION == crate::execution_rejection::VERSION);
const _: () = assert!(EXECUTION_REJECTION_OFFSET + EXECUTION_REJECTION_BYTES <= HEADER_BYTES);
pub const CPU_IRQ_OBSERVED: u64 = 1;
pub const CPU_SELECTED: u64 = 2;
pub const CPU_ACTUAL_ENTRY: u64 = 4;
pub const CPU_ROOT_GENERATION: u64 = 8;
pub const CPU_ACTUAL_SVC: u64 = 16;
pub const CPU_VERIFIED_UNCOHORTED: u64 = 32;
// Raw execution_on_exception_entry values: presence is CPU_ACTUAL_ENTRY.
// IRQ subtype is not yet known at this point.
pub const CPU_ENTRY_IRQ_UNCLASSIFIED: u64 = 0;
pub const CPU_ENTRY_SYNC: u64 = 1;
pub const CPU_ENTRY_OTHER_EXCEPTION: u64 = 4;
pub const REVISION_WORD: usize = 10;
pub const CLAIMED_WORD: usize = 6;
pub const LOSS_WORD: usize = 7;
pub const INVALID_WORD: usize = 8;
pub const OVERFLOW_WORD: usize = 9;
pub const CLONE_CLAIMED_WORD: usize = 11;
pub const THREAD_GROUP_EXCLUDED_WORD: usize = 15;
pub const CLONE_SCOPE: &str = "non_thread_group_and_classification_errors";
const _: () = assert!(CLONE_END <= HEADER_BYTES);
const _: () = assert!(BATCH_PROLOGUE_OFFSET + BATCH_PROLOGUE_BYTES <= HEADER_BYTES);
const _: () = assert!(NOTIFICATION_OFFSET + NOTIFICATION_BYTES <= HEADER_BYTES);
const _: () = assert!(TIMER_MAINTENANCE_OFFSET + TIMER_MAINTENANCE_BYTES <= HEADER_BYTES);
const _: () = assert!(CPU_DISPATCH_OFFSET + CPU_DISPATCH_BYTES <= HEADER_BYTES);
const _: () =
    assert!(INITIAL_RUN_COMMIT_FAILURE_OFFSET + INITIAL_RUN_COMMIT_FAILURE_BYTES <= HEADER_BYTES);
const _: () = assert!(MUTATION_QUIESCENCE_OFFSET + MUTATION_QUIESCENCE_BYTES <= HEADER_BYTES);

/// Paused-snapshot counters for the explicit safe mutation entry. These are
/// observations only, never address pins, reader permits or writer authority.
#[repr(usize)]
#[derive(Clone, Copy, Debug)]
pub enum MutationQuiescenceCounter {
    Quality = 3,
    ActiveCalls = 4,
    Attempts = 5,
    Created = 6,
    Promoted = 7,
    Cancelled = 8,
    Quarantined = 9,
    Deferred = 10,
    Rejected = 11,
    Polls = 12,
    MaxReaders = 13,
    ActivePending = 14,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MutationWriterIdentity {
    pub core: u64,
    pub full_pid: u32,
    pub root: u64,
    pub incarnation: u64,
    pub address_revision: u64,
    pub gate_generation: u64,
    pub nonce: u64,
    pub topology_generation: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MutationQuiescenceStats {
    words: [u64; MUTATION_QUIESCENCE_WORDS],
}

impl MutationQuiescenceStats {
    pub fn raw_words(&self) -> &[u64; MUTATION_QUIESCENCE_WORDS] {
        &self.words
    }
    pub fn get(&self, counter: MutationQuiescenceCounter) -> u64 {
        self.words[counter as usize]
    }
    pub fn first_publication(&self) -> u64 {
        self.words[15]
    }
    pub fn first(&self) -> Option<MutationWriterIdentity> {
        (self.words[15] == 2).then(|| MutationWriterIdentity {
            core: self.words[16],
            full_pid: self.words[17] as u32,
            root: self.words[18],
            incarnation: self.words[19],
            address_revision: self.words[20],
            gate_generation: self.words[21],
            nonce: self.words[22],
            topology_generation: self.words[23],
        })
    }
    pub fn first_outcome(&self) -> Option<u64> {
        self.first().map(|_| self.words[25])
    }
    pub fn unresolved(&self) -> Option<u64> {
        use MutationQuiescenceCounter::*;
        self.count_coherent()
            .then(|| {
                self.get(Created)
                    .checked_sub(self.get(Promoted).checked_add(self.get(Cancelled))?)
            })
            .flatten()
    }
    pub fn count_coherent(&self) -> bool {
        use MutationQuiescenceCounter::*;
        self.get(Quality) == 0
            && self.get(ActiveCalls) == 0
            && self.get(ActivePending) == 0
            && self.words[15] != 1
            && self
                .get(Promoted)
                .checked_add(self.get(Cancelled))
                .and_then(|v| v.checked_add(self.get(Quarantined)))
                == Some(self.get(Created))
            && self.get(Created).checked_add(self.get(Rejected)) == Some(self.get(Attempts))
            && (self.get(Created) == 0 || (self.words[15] == 2 && self.words[25] != 0))
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != MUTATION_QUIESCENCE_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|b| *b == 0) {
            return Ok(None);
        }
        let mut words = [0; MUTATION_QUIESCENCE_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            *word = get(bytes, i * 8);
        }
        if words[..3]
            != [
                MUTATION_QUIESCENCE_MAGIC,
                MUTATION_QUIESCENCE_VERSION,
                MUTATION_QUIESCENCE_BYTES as u64,
            ]
            || words[15] > 2
            || words[28..].iter().any(|v| *v != 0)
        {
            return Err(Error::Shape);
        }
        if words[15] == 0 && words[16..28].iter().any(|v| *v != 0) {
            return Err(Error::Reserved);
        }
        if words[15] == 2 {
            if words[16] >= CPU_DISPATCH_CAPACITY as u64
                || words[17] == 0
                || words[17] > u32::MAX as u64
                || words[18..24].iter().any(|v| *v == 0)
                || words[21] == u64::MAX
                || words[22] >= (1 << 61) - 1
                || words[24] >= 1 << 61
                || words[25] > 3
                || words[27] >= 1 << 61
                || words[24] > words[27]
            {
                return Err(Error::Shape);
            }
        }
        let stats = Self { words };
        use MutationQuiescenceCounter::*;
        if stats.get(Quality) == 0
            && stats.get(ActiveCalls) == 0
            && stats.get(ActivePending) == 0
            && words[15] != 1
            && (!stats.count_coherent()
                || (words[15] == 2
                    && (words[26] > stats.get(Polls) || words[27] > stats.get(MaxReaders)))
                || (stats.get(Created) == 0 && words[15] != 0))
        {
            return Err(Error::Shape);
        }
        Ok(Some(stats))
    }
}

/// Independent diagnostic counters, read only in the existing all-CPU-paused
/// snapshot. Active updates/overflow make derived totals unavailable. These
/// counters are never readiness, registration or dispatch authority.
#[repr(usize)]
#[derive(Clone, Copy, Debug)]
pub enum NotificationCounter {
    Quality = 3,
    ActiveUpdates = 4,
    Notifications = 5,
    Recorded = 6,
    RetiredBeforeRecord = 7,
    Exhausted = 8,
    SignalAttempts = 9,
    SignalRejected = 10,
    PublisherBusy = 11,
    PublicationClosed = 12,
    Queued = 13,
    ExistingSource = 14,
    Deferred = 15,
    WakeRejected = 16,
    AcknowledgedNotifications = 17,
    TerminalCancelledNotifications = 18,
    ServiceCalls = 19,
    ServiceItems = 20,
    AgeCoveredHandoffs = 21,
    AgeUnobservedHandoffs = 22,
    MaxObservedPendingAgeLowerBoundTicks = 23,
    AgeSamples = 24,
    IoAttempts = 25,
    IoBodyReturned = 26,
    IoUnavailable = 27,
    IoCompleted = 28,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationStats {
    words: [u64; NOTIFICATION_WORDS],
}
impl NotificationStats {
    pub fn counter(&self, field: NotificationCounter) -> u64 {
        self.words[field as usize]
    }
    pub fn complete(&self) -> bool {
        self.counter(NotificationCounter::Quality) == 0
            && self.counter(NotificationCounter::ActiveUpdates) == 0
    }
    pub fn unresolved_notifications(&self) -> Option<u64> {
        self.complete().then(|| {
            self.counter(NotificationCounter::Recorded)
                .checked_sub(self.counter(NotificationCounter::AcknowledgedNotifications))?
                .checked_sub(self.counter(NotificationCounter::TerminalCancelledNotifications))
        })?
    }
    pub fn max_observed_pending_age_lower_bound_ticks(&self) -> Option<u64> {
        (self.complete() && self.counter(NotificationCounter::AgeSamples) != 0)
            .then_some(self.counter(NotificationCounter::MaxObservedPendingAgeLowerBoundTicks))
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != NOTIFICATION_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let mut words = [0; NOTIFICATION_WORDS];
        for (index, value) in words.iter_mut().enumerate() {
            *value = get(bytes, index * 8);
        }
        if words[..3]
            != [
                NOTIFICATION_MAGIC,
                NOTIFICATION_VERSION,
                NOTIFICATION_BYTES as u64,
            ]
            || words[29..].iter().any(|value| *value != 0)
            || words[NotificationCounter::Quality as usize] & !3 != 0
        {
            return Err(Error::Shape);
        }
        let stats = Self { words };
        if stats.complete() {
            use NotificationCounter as C;
            let total = stats
                .counter(C::Recorded)
                .checked_add(stats.counter(C::RetiredBeforeRecord))
                .and_then(|v| v.checked_add(stats.counter(C::Exhausted)));
            let handoffs = stats
                .counter(C::Queued)
                .checked_add(stats.counter(C::ExistingSource))
                .and_then(|v| v.checked_add(stats.counter(C::Deferred)));
            let coverage = stats
                .counter(C::AgeCoveredHandoffs)
                .checked_add(stats.counter(C::AgeUnobservedHandoffs));
            let signal_total = handoffs
                .and_then(|v| v.checked_add(stats.counter(C::WakeRejected)))
                .and_then(|v| v.checked_add(stats.counter(C::SignalRejected)));
            if total != Some(stats.counter(C::Notifications))
                || coverage != handoffs
                || signal_total != Some(stats.counter(C::SignalAttempts))
                || stats.unresolved_notifications().is_none()
                || stats.counter(C::SignalRejected) > stats.counter(C::SignalAttempts)
                || stats
                    .counter(C::IoBodyReturned)
                    .checked_add(stats.counter(C::IoUnavailable))
                    != Some(stats.counter(C::IoAttempts))
                || stats.counter(C::IoCompleted) > stats.counter(C::IoBodyReturned)
                || (stats.counter(C::AgeSamples) == 0
                    && stats.counter(C::MaxObservedPendingAgeLowerBoundTicks) != 0)
                || stats.counter(C::AgeCoveredHandoffs) > stats.counter(C::AgeSamples)
            {
                return Err(Error::Arithmetic);
            }
        }
        Ok(Some(stats))
    }
}

/// Finite timer-maintenance counts, independent of timestamps and authority.
#[repr(usize)]
#[derive(Clone, Copy, Debug)]
pub enum TimerMaintenanceCounter {
    Quality = 3,
    ActiveTicks = 4,
    Ticks = 5,
    Slots = 6,
    NoWork = 7,
    MaybeWork = 8,
    Unknown = 9,
    ProbeBusy = 10,
    ProbeChanged = 11,
    WriterAttempts = 12,
    WritersAcquired = 13,
    WriterErrors = 14,
    CompletedWriterSequenceSteps = 15,
    DueUnderWriter = 16,
    DebtUnderWriter = 17,
    Queued = 18,
    ExistingSource = 19,
    Deferred = 20,
    WakeRejected = 21,
    NoPublication = 22,
    DriveErrors = 23,
    NoWorkUnderWriter = 24,
}

/// Stack-local bookkeeping; one bounded publication per completed tick.
#[derive(Default)]
pub struct TimerMaintenanceLocal {
    words: [u64; TIMER_MAINTENANCE_WORDS],
}
impl TimerMaintenanceLocal {
    pub fn add(&mut self, field: TimerMaintenanceCounter, value: u64) {
        let cell = &mut self.words[field as usize];
        if let Some(next) = cell.checked_add(value) {
            *cell = next;
        } else {
            self.words[TimerMaintenanceCounter::Quality as usize] |= 1;
        }
    }
    pub fn words(&self) -> &[u64; TIMER_MAINTENANCE_WORDS] {
        &self.words
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimerMaintenanceStats {
    words: [u64; TIMER_MAINTENANCE_WORDS],
}
impl TimerMaintenanceStats {
    pub fn counter(&self, field: TimerMaintenanceCounter) -> u64 {
        self.words[field as usize]
    }
    pub fn complete(&self) -> bool {
        self.counter(TimerMaintenanceCounter::Quality) == 0
            && self.counter(TimerMaintenanceCounter::ActiveTicks) == 0
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != TIMER_MAINTENANCE_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let mut words = [0; TIMER_MAINTENANCE_WORDS];
        for (index, word) in words.iter_mut().enumerate() {
            *word = get(bytes, index * 8);
        }
        if words[..3]
            != [
                TIMER_MAINTENANCE_MAGIC,
                TIMER_MAINTENANCE_VERSION,
                TIMER_MAINTENANCE_BYTES as u64,
            ]
            || words[25..].iter().any(|word| *word != 0)
            || words[TimerMaintenanceCounter::Quality as usize] & !1 != 0
        {
            return Err(Error::Shape);
        }
        let stats = Self { words };
        if stats.complete() {
            use TimerMaintenanceCounter as C;
            let sum = |fields: &[C]| {
                fields
                    .iter()
                    .try_fold(0u64, |v, field| v.checked_add(stats.counter(*field)))
            };
            let driven = sum(&[C::MaybeWork, C::Unknown]);
            if sum(&[C::NoWork, C::MaybeWork, C::Unknown]) != Some(stats.counter(C::Slots))
                || sum(&[C::ProbeBusy, C::ProbeChanged])
                    .is_none_or(|v| v > stats.counter(C::Unknown))
                || sum(&[C::WritersAcquired, C::WriterErrors])
                    != Some(stats.counter(C::WriterAttempts))
                || driven.is_none_or(|v| stats.counter(C::WriterAttempts) > v)
                || stats.counter(C::WritersAcquired).checked_mul(2)
                    != Some(stats.counter(C::CompletedWriterSequenceSteps))
                || stats.counter(C::DueUnderWriter) > stats.counter(C::WritersAcquired)
                || stats.counter(C::DebtUnderWriter) > stats.counter(C::WritersAcquired)
                || sum(&[C::NoWorkUnderWriter, C::DueUnderWriter])
                    .is_none_or(|v| v > stats.counter(C::WritersAcquired))
                || sum(&[C::NoWorkUnderWriter, C::DebtUnderWriter])
                    .is_none_or(|v| v > stats.counter(C::WritersAcquired))
                || sum(&[
                    C::Queued,
                    C::ExistingSource,
                    C::Deferred,
                    C::WakeRejected,
                    C::NoPublication,
                    C::DriveErrors,
                ]) != driven
            {
                return Err(Error::Arithmetic);
            }
        }
        Ok(Some(stats))
    }
}

/// Two generation-bound bookkeeping loads, not an atomic CPU-time snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RuntimeSample {
    pub charged_ticks: u64,
    pub last_run_tick: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct BatchEntrySample {
    pub full_pid: u32,
    pub counter: u64,
    pub runtime: Option<RuntimeSample>,
}

pub const PROLOGUE_ENTRY_MISSING: u64 = 1;
pub const PROLOGUE_ENTRY_IDENTITY: u64 = 2;
pub const PROLOGUE_CLOCK: u64 = 4;
pub const PROLOGUE_RUNTIME_MISSING: u64 = 8;
pub const PROLOGUE_RUNTIME_REGRESSED: u64 = 16;
pub const PROLOGUE_FOREIGN_CONSUMER: u64 = 32;
pub const PROLOGUE_ARITHMETIC: u64 = 64;
pub const PROLOGUE_FREQUENCY: u64 = 128;
const PROLOGUE_QUALITY_MASK: u64 = 255;

/// One first-consumer aggregate. It has no per-request elapsed partition and
/// does not independently witness an image generation or published selector.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatchPrologue {
    pub consumer_full_pid: u32,
    pub consumer_lease: u64,
    pub frequency: u64,
    pub quality: u64,
    pub entries: u64,
    pub elapsed_sum: u64,
    pub elapsed_max: u64,
    pub runtime_samples: u64,
    pub same_delivery_pairs: u64,
    pub charged_ticks_delta: u64,
    pub last_run_tick_changed_pairs: u64,
    pub last_request_seq: u64,
    pub last_delivery_seq: u64,
    pub last_target_full_pid: u32,
    pub last_charged_ticks: u64,
    pub last_run_tick: u64,
}
impl BatchPrologue {
    pub fn new(binding: RequestBindingV1, frequency: u64) -> Self {
        Self {
            consumer_full_pid: binding.consumer_pid,
            consumer_lease: binding.consumer_lease,
            frequency,
            quality: 0,
            entries: 0,
            elapsed_sum: 0,
            elapsed_max: 0,
            runtime_samples: 0,
            same_delivery_pairs: 0,
            charged_ticks_delta: 0,
            last_run_tick_changed_pairs: 0,
            last_request_seq: 0,
            last_delivery_seq: 0,
            last_target_full_pid: 0,
            last_charged_ticks: 0,
            last_run_tick: 0,
        }
    }
    fn clear_baseline(&mut self) {
        self.last_request_seq = 0;
        self.last_delivery_seq = 0;
        self.last_target_full_pid = 0;
        self.last_charged_ticks = 0;
        self.last_run_tick = 0;
    }
    pub fn observe(
        &mut self,
        binding: RequestBindingV1,
        frequency: u64,
        entry: Option<BatchEntrySample>,
        transport_start: u64,
    ) {
        if (binding.consumer_pid, binding.consumer_lease)
            != (self.consumer_full_pid, self.consumer_lease)
        {
            self.quality |= PROLOGUE_FOREIGN_CONSUMER;
            self.clear_baseline();
            return;
        }
        if frequency != self.frequency {
            self.quality |= PROLOGUE_FREQUENCY;
            self.clear_baseline();
            return;
        }
        let Some(entry) = entry else {
            self.quality |= PROLOGUE_ENTRY_MISSING;
            self.clear_baseline();
            return;
        };
        if entry.full_pid != self.consumer_full_pid {
            self.quality |= PROLOGUE_ENTRY_IDENTITY;
            self.clear_baseline();
            return;
        }
        let Some(elapsed) = transport_start.checked_sub(entry.counter) else {
            self.quality |= PROLOGUE_CLOCK;
            self.clear_baseline();
            return;
        };
        // Arithmetic failure retains the preceding aggregate and makes all
        // completeness claims unavailable; no wrapping or partially added pair.
        let mut next = *self;
        let result = (|| -> Result<(), Error> {
            next.entries = next.entries.checked_add(1).ok_or(Error::Arithmetic)?;
            next.elapsed_sum = next
                .elapsed_sum
                .checked_add(elapsed)
                .ok_or(Error::Arithmetic)?;
            next.elapsed_max = next.elapsed_max.max(elapsed);
            let Some(runtime) = entry.runtime else {
                next.quality |= PROLOGUE_RUNTIME_MISSING;
                next.clear_baseline();
                return Ok(());
            };
            next.runtime_samples = next
                .runtime_samples
                .checked_add(1)
                .ok_or(Error::Arithmetic)?;
            if (
                next.last_target_full_pid,
                next.last_request_seq,
                next.last_delivery_seq,
            ) == (binding.full_pid, binding.request_seq, binding.delivery_seq)
            {
                if let Some(delta) = runtime
                    .charged_ticks
                    .checked_sub(next.last_charged_ticks)
                    .filter(|_| runtime.last_run_tick >= next.last_run_tick)
                {
                    next.same_delivery_pairs = next
                        .same_delivery_pairs
                        .checked_add(1)
                        .ok_or(Error::Arithmetic)?;
                    next.charged_ticks_delta = next
                        .charged_ticks_delta
                        .checked_add(delta)
                        .ok_or(Error::Arithmetic)?;
                    next.last_run_tick_changed_pairs = next
                        .last_run_tick_changed_pairs
                        .checked_add(u64::from(runtime.last_run_tick != next.last_run_tick))
                        .ok_or(Error::Arithmetic)?;
                } else {
                    next.quality |= PROLOGUE_RUNTIME_REGRESSED;
                }
            }
            next.last_target_full_pid = binding.full_pid;
            next.last_request_seq = binding.request_seq;
            next.last_delivery_seq = binding.delivery_seq;
            next.last_charged_ticks = runtime.charged_ticks;
            next.last_run_tick = runtime.last_run_tick;
            Ok(())
        })();
        if result.is_ok() {
            *self = next;
        } else {
            self.quality |= PROLOGUE_ARITHMETIC;
            self.clear_baseline();
        }
    }
    pub fn encode(self) -> Result<[u8; BATCH_PROLOGUE_BYTES], Error> {
        let mut bytes = [0; BATCH_PROLOGUE_BYTES];
        for (i, value) in [
            self.consumer_full_pid as u64,
            self.consumer_lease,
            self.frequency,
            self.quality,
            self.entries,
            self.elapsed_sum,
            self.elapsed_max,
            self.runtime_samples,
            self.same_delivery_pairs,
            self.charged_ticks_delta,
            self.last_run_tick_changed_pairs,
            self.last_request_seq,
            self.last_delivery_seq,
            self.last_target_full_pid as u64,
            self.last_charged_ticks,
            self.last_run_tick,
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut bytes, i * 8, value);
        }
        Self::decode(&bytes)?;
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != BATCH_PROLOGUE_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|v| *v == 0) {
            return Ok(None);
        }
        let consumer_full_pid = u32::try_from(get(bytes, 0)).map_err(|_| Error::Binding)?;
        let last_target_full_pid = u32::try_from(get(bytes, 104)).map_err(|_| Error::Binding)?;
        let r = Self {
            consumer_full_pid,
            consumer_lease: get(bytes, 8),
            frequency: get(bytes, 16),
            quality: get(bytes, 24),
            entries: get(bytes, 32),
            elapsed_sum: get(bytes, 40),
            elapsed_max: get(bytes, 48),
            runtime_samples: get(bytes, 56),
            same_delivery_pairs: get(bytes, 64),
            charged_ticks_delta: get(bytes, 72),
            last_run_tick_changed_pairs: get(bytes, 80),
            last_request_seq: get(bytes, 88),
            last_delivery_seq: get(bytes, 96),
            last_target_full_pid,
            last_charged_ticks: get(bytes, 112),
            last_run_tick: get(bytes, 120),
        };
        if !crate::proc::exact_pid_identity_is_valid_v1(r.consumer_full_pid)
            || r.consumer_lease == 0
            || r.frequency == 0
        {
            return Err(Error::Binding);
        }
        let baseline = r.last_target_full_pid != 0;
        if r.quality & !PROLOGUE_QUALITY_MASK != 0
            || r.runtime_samples > r.entries
            || r.same_delivery_pairs > r.runtime_samples.saturating_sub(1)
            || r.last_run_tick_changed_pairs > r.same_delivery_pairs
            || (r.same_delivery_pairs == 0 && r.charged_ticks_delta != 0)
            || !(OperationAggregate {
                count: r.entries,
                elapsed_sum: r.elapsed_sum,
                elapsed_max: r.elapsed_max,
            })
            .valid()
            || (baseline
                && (!crate::proc::exact_pid_identity_is_valid_v1(r.last_target_full_pid)
                    || r.runtime_samples == 0
                    || r.last_request_seq == 0
                    || r.last_delivery_seq == 0))
            || (!baseline
                && [
                    r.last_request_seq,
                    r.last_delivery_seq,
                    r.last_charged_ticks,
                    r.last_run_tick,
                ]
                .iter()
                .any(|v| *v != 0))
        {
            return Err(Error::Shape);
        }
        Ok(Some(r))
    }
}

pub const MILESTONE_COUNT: usize = 24;
pub const OPERATION_COUNT: usize = 5;
const OLD: u64 = 1 << 23;
const DELIVERY: u64 = 1 << 24;
const CLONE: u64 = 1 << 25;
const ERROR: u64 = 1 << 26;
const ACTIVE: u64 = 1 << 27;
const FLAG_MASK: u64 = (1 << 29) - 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum Milestone {
    ExecEntry,
    CaptureReturn,
    DispatchEntry,
    Queued,
    OriginReleased,
    Received,
    CopyInputReturn,
    BeginEnter,
    BeginReturn,
    FirstBatchEnter,
    LastBatchReturn,
    FinishEnter,
    FinishReturn,
    FirstCommitEnter,
    LastCommitReturn,
    CommittedRecord,
    GuardsReleased,
    NotificationsReturn,
    WakeReturn,
    ReplyCopyReturn,
    FirstNewRootSvc,
    ExitEnter,
    ExitCleanupReturn,
    CommitPrepared,
}
impl Milestone {
    pub const ALL: [Self; MILESTONE_COUNT] = [
        Self::ExecEntry,
        Self::CaptureReturn,
        Self::DispatchEntry,
        Self::Queued,
        Self::OriginReleased,
        Self::Received,
        Self::CopyInputReturn,
        Self::BeginEnter,
        Self::BeginReturn,
        Self::FirstBatchEnter,
        Self::LastBatchReturn,
        Self::FinishEnter,
        Self::FinishReturn,
        Self::FirstCommitEnter,
        Self::LastCommitReturn,
        Self::CommittedRecord,
        Self::GuardsReleased,
        Self::NotificationsReturn,
        Self::WakeReturn,
        Self::ReplyCopyReturn,
        Self::FirstNewRootSvc,
        Self::ExitEnter,
        Self::ExitCleanupReturn,
        Self::CommitPrepared,
    ];
    pub const fn name(self) -> &'static str {
        [
            "exec_entry",
            "capture_return",
            "dispatch_entry",
            "queued",
            "origin_released",
            "received",
            "copy_input_return",
            "begin_enter",
            "begin_return",
            "first_batch_enter",
            "last_batch_return",
            "finish_enter",
            "finish_return",
            "first_commit_enter",
            "last_commit_return",
            "committed_record",
            "all_guards_released",
            "notifications_return",
            "wake_return",
            "reply_copy_return",
            "actual_first_new_root_svc",
            "actual_exit_enter",
            "actual_exit_cleanup_return",
            "commit_prepared",
        ][self as usize]
    }
    const fn wire_offset(self) -> usize {
        match self {
            Self::CommitPrepared => 632,
            _ => 272 + self as usize * 8,
        }
    }
    const fn presence(self) -> u64 {
        match self {
            Self::CommitPrepared => 1 << 28,
            _ => 1 << self as usize,
        }
    }
    pub const fn keeps_latest(self) -> bool {
        matches!(
            self,
            Self::LastBatchReturn | Self::LastCommitReturn | Self::ReplyCopyReturn
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum Operation {
    Begin,
    Batch,
    Finish,
    Commit,
    Abort,
}
impl Operation {
    pub const ALL: [Self; OPERATION_COUNT] = [
        Self::Begin,
        Self::Batch,
        Self::Finish,
        Self::Commit,
        Self::Abort,
    ];
    pub const fn from_wire(op: u64) -> Option<Self> {
        use crate::image_replacement as w;
        Some(match op {
            w::OP_BEGIN_V1 => Self::Begin,
            w::OP_APPLY_IMAGE_BATCH_V1 => Self::Batch,
            w::OP_FINISH_IMAGE_V1 => Self::Finish,
            w::OP_COMMIT_V1 => Self::Commit,
            w::OP_ABORT_V1 => Self::Abort,
            _ => return None,
        })
    }
    pub const fn wire(self) -> u64 {
        use crate::image_replacement as w;
        [
            w::OP_BEGIN_V1,
            w::OP_APPLY_IMAGE_BATCH_V1,
            w::OP_FINISH_IMAGE_V1,
            w::OP_COMMIT_V1,
            w::OP_ABORT_V1,
        ][self as usize]
    }
    pub const fn name(self) -> &'static str {
        ["begin", "batch", "finish", "commit", "abort"][self as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OperationAggregate {
    pub count: u64,
    pub elapsed_sum: u64,
    pub elapsed_max: u64,
}
impl OperationAggregate {
    pub fn add(&mut self, start: u64, end: u64) -> Result<(), Error> {
        let elapsed = end.checked_sub(start).ok_or(Error::Clock)?;
        let count = self.count.checked_add(1).ok_or(Error::Arithmetic)?;
        let sum = self
            .elapsed_sum
            .checked_add(elapsed)
            .ok_or(Error::Arithmetic)?;
        *self = Self {
            count,
            elapsed_sum: sum,
            elapsed_max: self.elapsed_max.max(elapsed),
        };
        Ok(())
    }
    fn valid(self) -> bool {
        if self.count == 0 {
            self.elapsed_sum == 0 && self.elapsed_max == 0
        } else {
            self.elapsed_max <= self.elapsed_sum
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OldIdentity {
    pub root: u64,
    pub root_generation: u64,
    pub incarnation: u64,
    pub address_revision: u64,
}
impl OldIdentity {
    fn valid(self) -> bool {
        self.root != 0
            && self.root & 4095 == 0
            && self.root_generation != 0
            && self.incarnation != 0
            && self.address_revision != 0
    }
}

#[derive(Clone, Copy)]
pub struct RequestRecord {
    pub revision: u64,
    pub ordinal: u64,
    pub full_pid: u32,
    pub old: Option<OldIdentity>,
    pub clone_ordinal: Option<u64>,
    pub frequency: u64,
    pub delivery: Option<RawInputDeliveryV2>,
    pub milestones: [Option<u64>; MILESTONE_COUNT],
    pub operations: [OperationAggregate; OPERATION_COUNT],
    pub deferred_count: u64,
    pub attempted_maps: u64,
    pub attempted_writes: u64,
    pub attempted_write_bytes: u64,
    /// Actual capture/dispatch return only; operation/abort errno stays in V4.
    pub first_errno: Option<i64>,
    pub active_operation: Option<(Operation, u64)>,
}
impl RequestRecord {
    pub fn new(ordinal: u64, full_pid: u32, frequency: u64, entry: u64) -> Self {
        let mut milestones = [None; MILESTONE_COUNT];
        milestones[Milestone::ExecEntry as usize] = Some(entry);
        Self {
            revision: 2,
            ordinal,
            full_pid,
            old: None,
            clone_ordinal: None,
            frequency,
            delivery: None,
            milestones,
            operations: [OperationAggregate::default(); OPERATION_COUNT],
            deferred_count: 0,
            attempted_maps: 0,
            attempted_writes: 0,
            attempted_write_bytes: 0,
            first_errno: None,
            active_operation: None,
        }
    }
    pub fn mark(&mut self, point: Milestone, counter: u64) {
        let cell = &mut self.milestones[point as usize];
        if cell.is_none() || point.keeps_latest() {
            *cell = Some(counter);
        }
    }
    pub fn encode(&self) -> Result<[u8; RECORD_BYTES], Error> {
        self.validate()?;
        let mut b = [0; RECORD_BYTES];
        let mut flags = 0;
        for point in Milestone::ALL {
            if let Some(value) = self.milestones[point as usize] {
                flags |= point.presence();
                put(&mut b, point.wire_offset(), value);
            }
        }
        put(&mut b, 0, self.revision);
        put(&mut b, 8, self.ordinal);
        put(&mut b, 24, self.full_pid as u64);
        if let Some(old) = self.old {
            flags |= OLD;
            for (i, value) in [
                old.root,
                old.root_generation,
                old.incarnation,
                old.address_revision,
            ]
            .iter()
            .enumerate()
            {
                put(&mut b, 32 + i * 8, *value);
            }
        }
        if let Some(ordinal) = self.clone_ordinal {
            flags |= CLONE;
            put(&mut b, 64, ordinal);
        }
        put(&mut b, 72, self.frequency);
        if let Some(delivery) = self.delivery {
            flags |= DELIVERY;
            b[80..272].copy_from_slice(delivery.bytes());
        }
        for (i, value) in self.operations.iter().enumerate() {
            for (j, word) in [value.count, value.elapsed_sum, value.elapsed_max]
                .iter()
                .enumerate()
            {
                put(&mut b, 456 + i * 24 + j * 8, *word);
            }
        }
        for (i, value) in [
            self.deferred_count,
            self.attempted_maps,
            self.attempted_writes,
            self.attempted_write_bytes,
        ]
        .iter()
        .enumerate()
        {
            put(&mut b, 576 + i * 8, *value);
        }
        if let Some(errno) = self.first_errno {
            flags |= ERROR;
            put(&mut b, 608, errno as u64);
        }
        if let Some((op, start)) = self.active_operation {
            flags |= ACTIVE;
            put(&mut b, 616, op.wire());
            put(&mut b, 624, start);
        }
        put(&mut b, 16, flags);
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self, Error> {
        if b.len() != RECORD_BYTES {
            return Err(Error::Reserved);
        }
        let flags = get(b, 16);
        if flags & !FLAG_MASK != 0 {
            return Err(Error::Shape);
        }
        let mut r = Self::new(
            get(b, 8),
            u32::try_from(get(b, 24)).map_err(|_| Error::Binding)?,
            get(b, 72),
            0,
        );
        r.revision = get(b, 0);
        r.milestones = [None; MILESTONE_COUNT];
        for point in Milestone::ALL {
            let word = get(b, point.wire_offset());
            if flags & point.presence() != 0 {
                r.milestones[point as usize] = Some(word);
            } else if word != 0 {
                return Err(Error::Reserved);
            }
        }
        if flags & OLD != 0 {
            r.old = Some(OldIdentity {
                root: get(b, 32),
                root_generation: get(b, 40),
                incarnation: get(b, 48),
                address_revision: get(b, 56),
            });
        } else if b[32..64].iter().any(|v| *v != 0) {
            return Err(Error::Reserved);
        }
        if flags & CLONE != 0 {
            r.clone_ordinal = Some(get(b, 64));
        } else if get(b, 64) != 0 {
            return Err(Error::Reserved);
        }
        if flags & DELIVERY != 0 {
            r.delivery = Some(RawInputDeliveryV2::decode(&b[80..272]).map_err(|_| Error::Binding)?);
        } else if b[80..272].iter().any(|v| *v != 0) {
            return Err(Error::Reserved);
        }
        for (i, value) in r.operations.iter_mut().enumerate() {
            *value = OperationAggregate {
                count: get(b, 456 + i * 24),
                elapsed_sum: get(b, 464 + i * 24),
                elapsed_max: get(b, 472 + i * 24),
            };
        }
        r.deferred_count = get(b, 576);
        r.attempted_maps = get(b, 584);
        r.attempted_writes = get(b, 592);
        r.attempted_write_bytes = get(b, 600);
        if flags & ERROR != 0 {
            r.first_errno = Some(get(b, 608) as i64);
        } else if get(b, 608) != 0 {
            return Err(Error::Reserved);
        }
        if flags & ACTIVE != 0 {
            r.active_operation = Some((
                Operation::from_wire(get(b, 616)).ok_or(Error::Shape)?,
                get(b, 624),
            ));
        } else if get(b, 616) != 0 || get(b, 624) != 0 {
            return Err(Error::Reserved);
        }
        r.validate()?;
        Ok(r)
    }
    fn validate(&self) -> Result<(), Error> {
        revision(self.revision)?;
        if !(1..=CAPACITY as u64).contains(&self.ordinal)
            || !crate::proc::exact_pid_identity_is_valid_v1(self.full_pid)
        {
            return Err(Error::Binding);
        }
        if self.frequency == 0 {
            return Err(Error::Clock);
        }
        if self.old.is_some_and(|old| !old.valid())
            || self
                .clone_ordinal
                .is_some_and(|n| !(1..=CLONE_CAPACITY as u64).contains(&n) || self.old.is_none())
        {
            return Err(Error::Binding);
        }
        if self
            .delivery
            .is_some_and(|d| d.binding().full_pid != self.full_pid || self.old.is_none())
        {
            return Err(Error::Binding);
        }
        if self.milestones[Milestone::ExecEntry as usize].is_none()
            || self.first_errno.is_some_and(|e| !(-4095..=-1).contains(&e))
            || self.operations.iter().any(|v| !v.valid())
        {
            return Err(Error::Shape);
        }
        for point in Milestone::ALL {
            if self.milestones[point as usize].is_some()
                && point as usize >= Milestone::Queued as usize
                && self.delivery.is_none()
            {
                return Err(Error::Binding);
            }
        }
        if self.milestones[Milestone::CommitPrepared as usize].is_some()
            && self.milestones[Milestone::FirstCommitEnter as usize].is_none()
        {
            return Err(Error::Shape);
        }
        for (begin, end) in [
            (Milestone::ExecEntry, Milestone::CaptureReturn),
            (Milestone::BeginEnter, Milestone::BeginReturn),
            (Milestone::FirstBatchEnter, Milestone::LastBatchReturn),
            (Milestone::FinishEnter, Milestone::FinishReturn),
            (Milestone::FirstCommitEnter, Milestone::LastCommitReturn),
            (Milestone::FirstCommitEnter, Milestone::CommitPrepared),
            (Milestone::CommitPrepared, Milestone::CommittedRecord),
            (Milestone::ExitEnter, Milestone::ExitCleanupReturn),
        ] {
            if let (Some(a), Some(b)) = (
                self.milestones[begin as usize],
                self.milestones[end as usize],
            ) {
                if b < a {
                    return Err(Error::Clock);
                }
            }
        }
        if !matches!(self.active_operation, Some((Operation::Commit, _)))
            && let (Some(prepared), Some(returned)) = (
                self.milestones[Milestone::CommitPrepared as usize],
                self.milestones[Milestone::LastCommitReturn as usize],
            )
            && returned < prepared
        {
            return Err(Error::Clock);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u64)]
pub enum CloneMode {
    ThreadGroup = 1,
    ForkLike = 2,
    VforkLikeSharedVm = 3,
}
impl CloneMode {
    pub const fn decode(n: u64) -> Option<Self> {
        Some(match n {
            1 => Self::ThreadGroup,
            2 => Self::ForkLike,
            3 => Self::VforkLikeSharedVm,
            _ => return None,
        })
    }
    pub const fn name(self) -> &'static str {
        match self {
            Self::ThreadGroup => "thread_group",
            Self::ForkLike => "fork_like",
            Self::VforkLikeSharedVm => "vfork_like_shared_vm",
        }
    }
}
/// Borrowed descriptive values from the real retained fresh-child owner.
/// This type deliberately cannot construct or replace any runtime owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CloneChildIdentity {
    pub full_pid: u32,
    pub root: u64,
    pub root_generation: u64,
    pub address_revision: u64,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum ForkMilestone {
    MemoryEnter,
    PageStageEnter,
    PageStageComplete,
    MappingStageComplete,
    MappingApplyReturned,
    MemoryReturned,
}
impl ForkMilestone {
    pub const ALL: [Self; 6] = [
        Self::MemoryEnter,
        Self::PageStageEnter,
        Self::PageStageComplete,
        Self::MappingStageComplete,
        Self::MappingApplyReturned,
        Self::MemoryReturned,
    ];
    pub const fn name(self) -> &'static str {
        match self {
            Self::MemoryEnter => "memory_enter",
            Self::PageStageEnter => "page_stage_enter",
            Self::PageStageComplete => "page_stage_complete",
            Self::MappingStageComplete => "mapping_stage_complete",
            Self::MappingApplyReturned => "mapping_apply_returned",
            Self::MemoryReturned => "memory_returned",
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(usize)]
pub enum ForkCount {
    MaximumLogicalPageBound,
    PageStageCallsObserved,
    Resident4kDescriptorsObserved,
    Owned4kAllocationsAfterStage,
    Owned2mAllocationsAfterStage,
    MappingEntriesAfterStage,
    ParentL3ValidationCalls,
    ParentL3ValidationFreeEntriesSum,
    ParentL3ValidationFreeEntriesMax,
    ParentL3ValidationElapsedTicks,
}
impl ForkCount {
    pub const ALL: [Self; 10] = [
        Self::MaximumLogicalPageBound,
        Self::PageStageCallsObserved,
        Self::Resident4kDescriptorsObserved,
        Self::Owned4kAllocationsAfterStage,
        Self::Owned2mAllocationsAfterStage,
        Self::MappingEntriesAfterStage,
        Self::ParentL3ValidationCalls,
        Self::ParentL3ValidationFreeEntriesSum,
        Self::ParentL3ValidationFreeEntriesMax,
        Self::ParentL3ValidationElapsedTicks,
    ];
    pub const fn name(self) -> &'static str {
        match self {
            Self::MaximumLogicalPageBound => "maximum_logical_page_bound",
            Self::PageStageCallsObserved => "page_stage_calls_observed",
            Self::Resident4kDescriptorsObserved => "resident_4k_descriptors_observed",
            Self::Owned4kAllocationsAfterStage => "owned_4k_allocations_after_stage",
            Self::Owned2mAllocationsAfterStage => "owned_2m_allocations_after_stage",
            Self::MappingEntriesAfterStage => "mapping_entries_after_stage",
            Self::ParentL3ValidationCalls => "parent_l3_validation_calls",
            Self::ParentL3ValidationFreeEntriesSum => "parent_l3_validation_free_entries_sum",
            Self::ParentL3ValidationFreeEntriesMax => "parent_l3_validation_free_entries_max",
            Self::ParentL3ValidationElapsedTicks => "parent_l3_validation_elapsed_ticks",
        }
    }
}
/// Call-local diagnostic values. No allocation, authority or implicit publication.
/// Increment overflow leaves that count unknown and cannot affect the operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub struct ForkWork {
    pub milestones: [Option<u64>; 6],
    pub counts: [Option<u64>; 10],
}
impl ForkWork {
    pub const fn new() -> Self {
        Self {
            milestones: [None; 6],
            counts: [None; 10],
        }
    }
    pub fn mark(&mut self, point: ForkMilestone, at: u64) {
        if self.milestones[point as usize].is_none() {
            self.milestones[point as usize] = Some(at);
        }
    }
    pub fn count(&mut self, count: ForkCount, value: u64) {
        self.counts[count as usize] = Some(value);
    }
    pub fn increment(&mut self, count: ForkCount) {
        let value = &mut self.counts[count as usize];
        *value = value.and_then(|n| n.checked_add(1));
    }
    /// Only the fork's explicit parent descriptor reads contribute. Zero is
    /// published after page-stage entry, never for an unentered phase.
    pub fn begin_parent_l3_validation(&mut self) {
        self.counts[6..10].fill(Some(0));
    }
    pub fn observe_parent_l3_validation(&mut self, free: usize, start: u64, end: u64) {
        let next = (|| {
            let free = u64::try_from(free).ok()?;
            Some([
                self.counts[6]?.checked_add(1)?,
                self.counts[7]?.checked_add(free)?,
                self.counts[8]?.max(free),
                self.counts[9]?.checked_add(end.checked_sub(start)?)?,
            ])
        })();
        match next {
            Some(values) => {
                for (slot, value) in self.counts[6..10].iter_mut().zip(values) {
                    *slot = Some(value);
                }
            }
            None => self.counts[6..10].fill(None),
        }
    }
    fn validate(&self, start: u64, end: u64) -> Result<(), Error> {
        let mut previous = start;
        for at in self.milestones.iter().flatten() {
            if *at < previous || *at > end {
                return Err(Error::Clock);
            }
            previous = *at;
        }
        let m = &self.milestones;
        for (child, parent) in [(1, 0), (2, 1), (3, 2), (4, 3), (5, 0)] {
            if m[child].is_some() && m[parent].is_none() {
                return Err(Error::Binding);
            }
        }
        for (index, required) in [(0, 0), (1, 1), (2, 1), (3, 2), (4, 2), (5, 2)] {
            if self.counts[index].is_some() && m[required].is_none() {
                return Err(Error::Binding);
            }
        }
        let l3 = &self.counts[6..10];
        if l3.iter().any(Option::is_some) {
            let [Some(calls), Some(free_sum), Some(free_max), Some(elapsed)] = l3 else {
                return Err(Error::Binding);
            };
            if m[1].is_none()
                || *free_max > 1024
                || *free_max > *free_sum
                || *free_sum > calls.checked_mul(*free_max).ok_or(Error::Arithmetic)?
                || (*calls == 0 && (*free_sum != 0 || *free_max != 0 || *elapsed != 0))
                || m[1]
                    .zip(m[2])
                    .is_some_and(|(start, end)| *elapsed > end - start)
            {
                return Err(Error::Binding);
            }
        }
        if let (Some(calls), Some(resident)) = (self.counts[1], self.counts[2]) {
            if resident > calls {
                return Err(Error::Binding);
            }
        }
        if let (Some(pages), Some(blocks), Some(mappings)) =
            (self.counts[3], self.counts[4], self.counts[5])
        {
            if pages.checked_add(blocks).ok_or(Error::Arithmetic)? > mappings {
                return Err(Error::Binding);
            }
        }
        if m[3].is_some() && self.counts[5] == Some(0) {
            return Err(Error::Binding);
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CloneRecord {
    pub revision: u64,
    pub ordinal: u64,
    pub parent_full_tid: u32,
    pub mode: Option<CloneMode>,
    pub original_flags: u64,
    pub child: Option<CloneChildIdentity>,
    pub entry: u64,
    pub child_owned: Option<u64>,
    pub returned: Option<u64>,
    pub frequency: u64,
    pub errno: Option<i64>,
    /// Call-local observations published only after fork_copy_from returned.
    pub fork_copy: Option<(u64, u64)>,
    pub fork_work: Option<ForkWork>,
}
impl CloneRecord {
    pub fn encode(&self) -> Result<[u8; CLONE_RECORD_BYTES], Error> {
        self.validate()?;
        let mut b = [0; CLONE_RECORD_BYTES];
        let flags = u64::from(self.child.is_some())
            | (u64::from(self.returned.is_some()) << 1)
            | (u64::from(self.errno.is_some()) << 2)
            | (u64::from(self.mode.is_some()) << 3)
            | (u64::from(self.fork_copy.is_some()) << 4)
            | (u64::from(self.fork_work.is_some()) << 5);
        let work_values = self.fork_work.map_or([None; 16], |work| {
            core::array::from_fn(|i| {
                if i < 6 {
                    work.milestones[i]
                } else {
                    work.counts[i - 6]
                }
            })
        });
        let work_mask = work_values
            .iter()
            .enumerate()
            .fold(0u64, |mask, (i, value)| {
                mask | (u64::from(value.is_some()) << i)
            });
        for (i, n) in [
            self.revision,
            self.ordinal,
            flags,
            self.mode.map_or(0, |v| v as u64),
            self.parent_full_tid as u64,
            self.child.map_or(0, |v| v.full_pid as u64),
            self.child.map_or(0, |v| v.root),
            self.child.map_or(0, |v| v.root_generation),
            self.child.map_or(0, |v| v.address_revision),
            self.entry,
            self.child_owned.unwrap_or(0),
            self.returned.unwrap_or(0),
            self.frequency,
            self.original_flags,
            self.errno.unwrap_or(0) as u64,
            self.fork_copy.map_or(0, |pair| pair.0),
            self.fork_copy.map_or(0, |pair| pair.1),
            work_mask,
        ]
        .iter()
        .enumerate()
        {
            put(&mut b, i * 8, *n);
        }
        for (i, value) in work_values.iter().enumerate() {
            put(&mut b, 144 + i * 8, value.unwrap_or(0));
        }
        Ok(b)
    }
    pub fn decode(b: &[u8]) -> Result<Self, Error> {
        if b.len() != CLONE_RECORD_BYTES {
            return Err(Error::Reserved);
        }
        let flags = get(b, 16);
        if flags & !63 != 0 {
            return Err(Error::Shape);
        }
        let mode = if flags & 8 != 0 {
            Some(CloneMode::decode(get(b, 24)).ok_or(Error::Shape)?)
        } else {
            if get(b, 24) != 0 {
                return Err(Error::Reserved);
            }
            None
        };
        let child = if flags & 1 != 0 {
            Some(CloneChildIdentity {
                full_pid: u32::try_from(get(b, 40)).map_err(|_| Error::Binding)?,
                root: get(b, 48),
                root_generation: get(b, 56),
                address_revision: get(b, 64),
            })
        } else {
            if b[40..72].iter().any(|v| *v != 0) || get(b, 80) != 0 {
                return Err(Error::Reserved);
            }
            None
        };
        let returned = if flags & 2 != 0 {
            Some(get(b, 88))
        } else {
            if get(b, 88) != 0 {
                return Err(Error::Reserved);
            }
            None
        };
        let errno = if flags & 4 != 0 {
            Some(get(b, 112) as i64)
        } else {
            if get(b, 112) != 0 {
                return Err(Error::Reserved);
            }
            None
        };
        let fork_copy = if flags & 16 != 0 {
            Some((get(b, 120), get(b, 128)))
        } else {
            if b[120..136].iter().any(|v| *v != 0) {
                return Err(Error::Reserved);
            }
            None
        };
        let fork_work = if flags & 32 != 0 {
            let mask = get(b, 136);
            if mask & !65535 != 0 {
                return Err(Error::Reserved);
            }
            let mut values = [None; 16];
            for (i, value) in values.iter_mut().enumerate() {
                let n = get(b, 144 + i * 8);
                if mask & (1 << i) != 0 {
                    *value = Some(n);
                } else if n != 0 {
                    return Err(Error::Reserved);
                }
            }
            Some(ForkWork {
                milestones: core::array::from_fn(|i| values[i]),
                counts: core::array::from_fn(|i| values[i + 6]),
            })
        } else {
            if b[136..].iter().any(|v| *v != 0) {
                return Err(Error::Reserved);
            }
            None
        };
        let r = Self {
            revision: get(b, 0),
            ordinal: get(b, 8),
            parent_full_tid: u32::try_from(get(b, 32)).map_err(|_| Error::Binding)?,
            mode,
            original_flags: get(b, 104),
            child,
            entry: get(b, 72),
            child_owned: child.map(|_| get(b, 80)),
            returned,
            frequency: get(b, 96),
            errno,
            fork_copy,
            fork_work,
        };
        r.validate()?;
        Ok(r)
    }
    fn validate(&self) -> Result<(), Error> {
        revision(self.revision)?;
        if !(1..=CLONE_CAPACITY as u64).contains(&self.ordinal)
            || !crate::proc::exact_pid_identity_is_valid_v1(self.parent_full_tid)
        {
            return Err(Error::Binding);
        }
        if self.frequency == 0
            || self.returned.is_some_and(|t| t < self.entry)
            || self
                .child_owned
                .is_some_and(|t| t < self.entry || self.returned.is_some_and(|end| t > end))
            || self.fork_copy.is_some_and(|(start, end)| {
                start < self.entry
                    || end < start
                    || self.returned.is_some_and(|returned| end > returned)
                    || self.child_owned.is_some_and(|owned| end > owned)
            })
        {
            return Err(Error::Clock);
        }
        if self.mode == Some(CloneMode::ThreadGroup)
            || (self.mode.is_none() && self.errno.is_none())
            || (self.fork_copy.is_some() && self.mode != Some(CloneMode::ForkLike))
            || self.child.is_some() != self.child_owned.is_some()
            || self.child.is_some_and(|c| {
                self.mode.is_none()
                    || !crate::proc::exact_pid_identity_is_valid_v1(c.full_pid)
                    || c.root == 0
                    || c.root & 4095 != 0
                    || c.root_generation == 0
                    || c.address_revision == 0
            })
            || self.errno.is_some_and(|e| !(-4095..=-1).contains(&e))
        {
            return Err(Error::Binding);
        }
        if let Some(work) = self.fork_work {
            let (start, end) = self.fork_copy.ok_or(Error::Binding)?;
            work.validate(start, end)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Shape,
    Reserved,
    Writing,
    Binding,
    Clock,
    Arithmetic,
}
fn revision(value: u64) -> Result<(), Error> {
    if value & 1 != 0 {
        Err(Error::Writing)
    } else if value == 0 {
        Err(Error::Shape)
    } else {
        Ok(())
    }
}
fn get(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn put(b: &mut [u8], at: usize, value: u64) {
    b[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

/// A refused branch only, never permission to retry a commit or proof that the
/// whole syscall had no effect. Identity provenance is explicit: an outer
/// request is not the authenticated owner retained by an inner branch.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialRunCommitFailureSite {
    ConfigFreeze = 1,
    QueueSources = 2,
    UnclassifiedLocalSyscall = 3,
}
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialRunCommitFailureReason {
    Unclassified = 0,
    ConfigInvalidPid = 1,
    ConfigWrongOwner = 2,
    ConfigPhaseUnavailable = 3,
    ConfigActiveOperationsPending = 4,
    QueueInvalidAdmission = 16,
    QueueIrqUnavailable = 17,
    QueuePidUnavailable = 18,
    QueueSelectionUnavailable = 19,
    QueueSourcePresent = 20,
    QueueObservationUnavailable = 21,
    QueueUnavailable = 22,
    QueueCapacityUnavailable = 23,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitialRunCommitFailureRecord {
    pub core: u32,
    pub creator_pid: u32,
    pub target_pid: u32,
    pub root: u64,
    pub admission_generation: u64,
    pub site: InitialRunCommitFailureSite,
    pub reason: InitialRunCommitFailureReason,
    pub authenticated_owner: bool,
    pub reported_pid: Option<u32>,
    /// Actual error phase/count, never a read-after-rollback value.
    pub detail: Option<u32>,
    /// Exact lower branch. Missing is different from an observed code zero.
    pub subreason: Option<u32>,
    /// The rejected ledger/hint core, not the observing caller core.
    pub rejected_core: Option<u32>,
}
impl InitialRunCommitFailureRecord {
    pub fn words(self) -> [u64; INITIAL_RUN_COMMIT_FAILURE_WORDS] {
        let mut words = [0; INITIAL_RUN_COMMIT_FAILURE_WORDS];
        words[..4].copy_from_slice(&[
            INITIAL_RUN_COMMIT_FAILURE_MAGIC,
            INITIAL_RUN_COMMIT_FAILURE_VERSION,
            INITIAL_RUN_COMMIT_FAILURE_BYTES as u64,
            2,
        ]);
        words[5] = u64::from(self.core);
        words[6] = u64::from(self.creator_pid) | (u64::from(self.target_pid) << 32);
        words[7] = self.root;
        words[8] = self.admission_generation;
        words[9] = self.site as u64 | ((self.reason as u64) << 32);
        words[10] = u64::from(self.authenticated_owner)
            | (u64::from(self.reported_pid.is_some()) << 1)
            | (u64::from(self.detail.is_some()) << 2)
            | (u64::from(self.subreason.is_some()) << 3)
            | (u64::from(self.rejected_core.is_some()) << 4);
        words[11] = u64::from(self.reported_pid.unwrap_or(0));
        words[12] = u64::from(self.detail.unwrap_or(0));
        words[13] = u64::from(self.subreason.unwrap_or(0));
        words[14] = u64::from(self.rejected_core.unwrap_or(0));
        words
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InitialRunCommitFailure {
    words: [u64; INITIAL_RUN_COMMIT_FAILURE_WORDS],
}
impl InitialRunCommitFailure {
    pub fn publication(&self) -> u64 {
        self.words[3]
    }
    pub fn quality(&self) -> u64 {
        self.words[4]
    }
    pub fn raw_words(&self) -> &[u64; INITIAL_RUN_COMMIT_FAILURE_WORDS] {
        &self.words
    }
    pub fn record(&self) -> Option<InitialRunCommitFailureRecord> {
        if self.publication() != 2 || self.quality() != 0 {
            return None;
        }
        use InitialRunCommitFailureReason as R;
        use InitialRunCommitFailureSite as S;
        let site = match self.words[9] as u32 {
            1 => S::ConfigFreeze,
            2 => S::QueueSources,
            3 => S::UnclassifiedLocalSyscall,
            _ => return None,
        };
        let reason = match (self.words[9] >> 32) as u32 {
            0 => R::Unclassified,
            1 => R::ConfigInvalidPid,
            2 => R::ConfigWrongOwner,
            3 => R::ConfigPhaseUnavailable,
            4 => R::ConfigActiveOperationsPending,
            16 => R::QueueInvalidAdmission,
            17 => R::QueueIrqUnavailable,
            18 => R::QueuePidUnavailable,
            19 => R::QueueSelectionUnavailable,
            20 => R::QueueSourcePresent,
            21 => R::QueueObservationUnavailable,
            22 => R::QueueUnavailable,
            23 => R::QueueCapacityUnavailable,
            _ => return None,
        };
        let flags = self.words[10];
        let authenticated_owner = flags & 1 != 0;
        let reported_pid = (flags & 2 != 0).then_some(self.words[11] as u32);
        let detail = (flags & 4 != 0).then_some(self.words[12] as u32);
        let subreason = (flags & 8 != 0).then_some(self.words[13] as u32);
        let rejected_core = (flags & 16 != 0).then_some(self.words[14] as u32);
        let exact_site = match site {
            S::ConfigFreeze => {
                authenticated_owner
                    && reported_pid.is_some()
                    && subreason.is_none()
                    && rejected_core.is_none()
                    && match reason {
                        R::ConfigInvalidPid | R::ConfigWrongOwner => detail.is_none(),
                        R::ConfigPhaseUnavailable | R::ConfigActiveOperationsPending => {
                            detail.is_some()
                        }
                        _ => false,
                    }
            }
            S::QueueSources => {
                authenticated_owner
                    && reported_pid.is_none()
                    && match reason {
                        R::QueueSelectionUnavailable => {
                            matches!(subreason, Some(1..=4))
                                && rejected_core.is_some()
                                && detail.is_none()
                        }
                        R::QueueObservationUnavailable => match subreason {
                            Some(16) => rejected_core.is_none() && detail.is_none(),
                            Some(17..=24) => {
                                rejected_core.is_some()
                                    && if subreason == Some(22) {
                                        matches!(detail, Some(0..=4))
                                    } else {
                                        detail.is_none()
                                    }
                            }
                            _ => false,
                        },
                        R::QueueInvalidAdmission
                        | R::QueueIrqUnavailable
                        | R::QueuePidUnavailable
                        | R::QueueSourcePresent
                        | R::QueueUnavailable
                        | R::QueueCapacityUnavailable => {
                            subreason.is_none() && rejected_core.is_none() && detail.is_none()
                        }
                        _ => false,
                    }
            }
            S::UnclassifiedLocalSyscall => {
                !authenticated_owner
                    && reported_pid.is_none()
                    && detail.is_none()
                    && subreason.is_none()
                    && rejected_core.is_none()
                    && reason == R::Unclassified
            }
        };
        exact_site.then_some(InitialRunCommitFailureRecord {
            core: self.words[5] as u32,
            creator_pid: self.words[6] as u32,
            target_pid: (self.words[6] >> 32) as u32,
            root: self.words[7],
            admission_generation: self.words[8],
            site,
            reason,
            authenticated_owner,
            reported_pid,
            detail,
            subreason,
            rejected_core,
        })
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != INITIAL_RUN_COMMIT_FAILURE_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|byte| *byte == 0) {
            return Ok(None);
        }
        let mut words = [0; INITIAL_RUN_COMMIT_FAILURE_WORDS];
        for (i, word) in words.iter_mut().enumerate() {
            *word = get(bytes, i * 8);
        }
        if words[..3]
            != [
                INITIAL_RUN_COMMIT_FAILURE_MAGIC,
                INITIAL_RUN_COMMIT_FAILURE_VERSION,
                INITIAL_RUN_COMMIT_FAILURE_BYTES as u64,
            ]
            || words[3] > 2
            || words[4] & !1 != 0
            || words[15] != 0
        {
            return Err(Error::Shape);
        }
        let value = Self { words };
        if value.publication() == 0 && words[4..].iter().any(|word| *word != 0) {
            return Err(Error::Shape);
        }
        if value.publication() == 2
            && (words[5] > u64::from(u32::MAX)
                || words[10] & !31 != 0
                || words[11] > u64::from(u32::MAX)
                || words[12] > u64::from(u32::MAX)
                || (words[10] & 2 == 0 && words[11] != 0)
                || (words[10] & 4 == 0 && words[12] != 0)
                || words[13] > u64::from(u32::MAX)
                || words[14] > u64::from(u32::MAX)
                || (words[10] & 8 == 0 && words[13] != 0)
                || (words[10] & 16 == 0 && words[14] != 0)
                || (value.quality() == 0 && value.record().is_none()))
        {
            return Err(Error::Shape);
        }
        Ok(Some(value))
    }
}

/// A bounded per-core diagnostic row. Values never grant dispatch authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuDispatchRecord {
    pub words: [u64; CPU_DISPATCH_CORE_WORDS],
}
impl CpuDispatchRecord {
    pub fn stable(&self) -> bool {
        self.words[0] & 1 == 0
    }
    pub fn actual_entry_with_verified_identity(&self) -> bool {
        self.stable()
            && self.words[1] & 7 == 7
            && self.words[1] & (CPU_ROOT_GENERATION | CPU_VERIFIED_UNCOHORTED) != 0
    }
    pub fn actual_svc_with_verified_identity(&self) -> bool {
        self.actual_entry_with_verified_identity() && self.words[1] & CPU_ACTUAL_SVC != 0
    }
    pub fn actual_entry_with_generation(&self) -> bool {
        self.stable() && self.words[1] & 15 == 15
    }
    pub fn actual_svc_with_generation(&self) -> bool {
        self.actual_entry_with_generation() && self.words[1] & CPU_ACTUAL_SVC != 0
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuDispatchStats {
    words: [u64; CPU_DISPATCH_WORDS],
}
impl CpuDispatchStats {
    pub fn quality(&self) -> u64 {
        self.words[3]
    }
    pub fn boot_ready(&self) -> bool {
        self.words[4] == 1
    }
    pub fn online_bitmap(&self) -> u64 {
        self.words[5]
    }
    pub fn online_generation(&self) -> u64 {
        self.words[6]
    }
    pub fn record(&self, core: usize) -> Option<CpuDispatchRecord> {
        if core >= CPU_DISPATCH_CAPACITY {
            return None;
        }
        let start = CPU_DISPATCH_HEADER_WORDS + core * CPU_DISPATCH_CORE_WORDS;
        let mut words = [0; CPU_DISPATCH_CORE_WORDS];
        words.copy_from_slice(&self.words[start..start + CPU_DISPATCH_CORE_WORDS]);
        Some(CpuDispatchRecord { words })
    }
    pub fn complete(&self) -> bool {
        self.quality() == 0 && (0..CPU_DISPATCH_CAPACITY).all(|i| self.record(i).unwrap().stable())
    }
    pub fn four_core_entry_complete(&self) -> bool {
        self.complete()
            && self.boot_ready()
            && self.online_bitmap() == 15
            && self.online_generation() != 0
            && (0..CPU_DISPATCH_CAPACITY).all(|i| {
                self.record(i)
                    .unwrap()
                    .actual_entry_with_verified_identity()
            })
    }
    pub fn four_core_root_generation_known(&self) -> bool {
        self.four_core_entry_complete()
            && (0..CPU_DISPATCH_CAPACITY)
                .all(|i| self.record(i).unwrap().actual_entry_with_generation())
    }
    /// Fixed four-CPU qualification is stricter than a coherent diagnostic
    /// snapshot or EL0 context arrival: each secondary used Parked exactly
    /// once and every core executed an actual EL0 SVC on its recorded tuple.
    pub fn four_core_idle_dispatch_complete(&self) -> bool {
        self.four_core_entry_complete()
            && (0..CPU_DISPATCH_CAPACITY).all(|i| {
                let row = self.record(i).unwrap();
                row.actual_svc_with_verified_identity()
                    && if i == 0 {
                        row.words[5] == 0
                    } else {
                        row.words[4] >= 1 && row.words[5] == 1
                    }
            })
    }
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, Error> {
        if bytes.len() != CPU_DISPATCH_BYTES {
            return Err(Error::Shape);
        }
        if bytes.iter().all(|b| *b == 0) {
            return Ok(None);
        }
        let mut words = [0; CPU_DISPATCH_WORDS];
        for (i, v) in words.iter_mut().enumerate() {
            *v = get(bytes, i * 8);
        }
        if words[..3]
            != [
                CPU_DISPATCH_MAGIC,
                CPU_DISPATCH_VERSION,
                CPU_DISPATCH_BYTES as u64,
            ]
            || words[3] & !15 != 0
            || words[4] > 1
            || words[7] != 0
            || (words[4] == 0 && (words[5] != 0 || words[6] != 0))
            || (words[4] == 1 && (words[5] & 1 == 0 || words[6] == 0))
        {
            return Err(Error::Shape);
        }
        let value = Self { words };
        for i in 0..CPU_DISPATCH_CAPACITY {
            let r = value.record(i).unwrap();
            let a = r.words;
            // An interrupted writer is retained as incomplete raw data; its
            // fields cannot be interpreted as a coherent identity.
            if !r.stable() {
                continue;
            }
            if a[1] & !63 != 0
                || a[5] > a[4]
                || (a[1] & CPU_IRQ_OBSERVED != 0) != (a[3] != 0)
                || (a[1] & CPU_SELECTED == 0 && a[7..15].iter().any(|v| *v != 0))
                || (a[1] & CPU_SELECTED != 0
                    && (a[6] == 0
                        || a[7] == 0
                        || a[7] > u32::MAX as u64
                        || a[8] == 0
                        || a[8] & 4095 != 0
                        || a[10] == 0
                        || a[11] == 0))
                || (a[1] & CPU_ROOT_GENERATION != 0 && (a[1] & CPU_SELECTED == 0 || a[9] == 0))
                || (a[1] & CPU_ROOT_GENERATION == 0 && a[9] != 0)
                || (a[1] & CPU_VERIFIED_UNCOHORTED != 0
                    && (a[1] & CPU_SELECTED == 0 || a[1] & CPU_ROOT_GENERATION != 0 || a[9] != 0))
                || (a[1] & CPU_ACTUAL_ENTRY != 0
                    && (a[1] & CPU_SELECTED == 0
                        || !matches!(
                            a[13],
                            CPU_ENTRY_IRQ_UNCLASSIFIED | CPU_ENTRY_SYNC | CPU_ENTRY_OTHER_EXCEPTION
                        )
                        || a[14] == 0))
                || (a[1] & CPU_ACTUAL_ENTRY == 0 && a[12..15].iter().any(|v| *v != 0))
                || (a[1] & CPU_ACTUAL_SVC != 0
                    && (a[1] & CPU_ACTUAL_ENTRY == 0
                        || a[17] < a[12]
                        || a[18] == 0
                        || (a[19] >> 26) & 63 != 0x15))
                || (a[1] & CPU_ACTUAL_SVC == 0 && a[17..].iter().any(|v| *v != 0))
            {
                return Err(Error::Shape);
            }
        }
        Ok(Some(value))
    }
}

pub struct Snapshot<'a> {
    bytes: &'a [u8],
    pub revision: u64,
    pub claimed: usize,
    pub clone_claimed: usize,
    pub loss: u64,
    pub invalid: u64,
    pub overflow: u64,
    pub thread_group_excluded: u64,
    pub batch_prologue: Option<BatchPrologue>,
    pub notification_publication: Option<NotificationStats>,
    pub timer_maintenance: Option<TimerMaintenanceStats>,
    pub cpu_dispatch: Option<CpuDispatchStats>,
    pub initial_run_commit_failure: Option<InitialRunCommitFailure>,
    pub mutation_quiescence: Option<MutationQuiescenceStats>,
    pub execution_rejections:
        Option<[crate::execution_rejection::Row; crate::execution_rejection::ROWS]>,
}
impl Snapshot<'_> {
    pub fn record(&self, index: usize) -> Option<RequestRecord> {
        (index < self.claimed)
            .then(|| {
                RequestRecord::decode(
                    &self.bytes[HEADER_BYTES + index * RECORD_BYTES
                        ..HEADER_BYTES + (index + 1) * RECORD_BYTES],
                )
                .ok()
            })
            .flatten()
    }
    pub fn clone_record(&self, index: usize) -> Option<CloneRecord> {
        (index < self.clone_claimed)
            .then(|| {
                CloneRecord::decode(
                    &self.bytes[CLONE_OFFSET + index * CLONE_RECORD_BYTES
                        ..CLONE_OFFSET + (index + 1) * CLONE_RECORD_BYTES],
                )
                .ok()
            })
            .flatten()
    }
}
pub fn decode(bytes: &[u8]) -> Result<Snapshot<'_>, Error> {
    if bytes.len() != BYTES
        || [
            MAGIC,
            VERSION,
            BYTES as u64,
            HEADER_BYTES as u64,
            RECORD_BYTES as u64,
            CAPACITY as u64,
        ]
        .iter()
        .enumerate()
        .any(|(i, v)| get(bytes, i * 8) != *v)
        || get(bytes, 96) != CLONE_CAPACITY as u64
        || get(bytes, 104) != CLONE_RECORD_BYTES as u64
        || get(bytes, 112) != CLONE_OFFSET as u64
    {
        return Err(Error::Shape);
    }
    let revision = get(bytes, REVISION_WORD * 8);
    if revision & 1 != 0 {
        return Err(Error::Writing);
    }
    let claimed = usize::try_from(get(bytes, CLAIMED_WORD * 8)).map_err(|_| Error::Shape)?;
    let clone_claimed =
        usize::try_from(get(bytes, CLONE_CLAIMED_WORD * 8)).map_err(|_| Error::Shape)?;
    if bytes[EXECUTION_REJECTION_OFFSET + EXECUTION_REJECTION_BYTES..HEADER_BYTES]
        .iter()
        .any(|v| *v != 0)
        || claimed > CAPACITY
        || clone_claimed > CLONE_CAPACITY
        || bytes[CLONE_OFFSET + clone_claimed * CLONE_RECORD_BYTES..CLONE_END]
            .iter()
            .any(|v| *v != 0)
        || bytes[HEADER_BYTES + claimed * RECORD_BYTES..]
            .iter()
            .any(|v| *v != 0)
    {
        return Err(Error::Reserved);
    }
    let snapshot = Snapshot {
        bytes,
        revision,
        claimed,
        clone_claimed,
        loss: get(bytes, LOSS_WORD * 8),
        invalid: get(bytes, INVALID_WORD * 8),
        overflow: get(bytes, OVERFLOW_WORD * 8),
        thread_group_excluded: get(bytes, THREAD_GROUP_EXCLUDED_WORD * 8),
        batch_prologue: BatchPrologue::decode(
            &bytes[BATCH_PROLOGUE_OFFSET..BATCH_PROLOGUE_OFFSET + BATCH_PROLOGUE_BYTES],
        )?,
        notification_publication: NotificationStats::decode(
            &bytes[NOTIFICATION_OFFSET..NOTIFICATION_OFFSET + NOTIFICATION_BYTES],
        )?,
        timer_maintenance: TimerMaintenanceStats::decode(
            &bytes[TIMER_MAINTENANCE_OFFSET..TIMER_MAINTENANCE_OFFSET + TIMER_MAINTENANCE_BYTES],
        )?,
        cpu_dispatch: CpuDispatchStats::decode(
            &bytes[CPU_DISPATCH_OFFSET..CPU_DISPATCH_OFFSET + CPU_DISPATCH_BYTES],
        )?,
        initial_run_commit_failure: InitialRunCommitFailure::decode(
            &bytes[INITIAL_RUN_COMMIT_FAILURE_OFFSET
                ..INITIAL_RUN_COMMIT_FAILURE_OFFSET + INITIAL_RUN_COMMIT_FAILURE_BYTES],
        )?,
        mutation_quiescence: MutationQuiescenceStats::decode(
            &bytes[MUTATION_QUIESCENCE_OFFSET
                ..MUTATION_QUIESCENCE_OFFSET + MUTATION_QUIESCENCE_BYTES],
        )?,
        execution_rejections: {
            let raw = &bytes[EXECUTION_REJECTION_OFFSET
                ..EXECUTION_REJECTION_OFFSET + EXECUTION_REJECTION_BYTES];
            if raw.iter().all(|v| *v == 0) {
                None
            } else {
                Some(crate::execution_rejection::decode(raw).map_err(|_| Error::Shape)?)
            }
        },
    };
    for index in 0..clone_claimed {
        let row = CloneRecord::decode(
            &bytes[CLONE_OFFSET + index * CLONE_RECORD_BYTES
                ..CLONE_OFFSET + (index + 1) * CLONE_RECORD_BYTES],
        )?;
        if row.ordinal != index as u64 + 1 {
            return Err(Error::Binding);
        }
    }
    for index in 0..claimed {
        let row = RequestRecord::decode(
            &bytes[HEADER_BYTES + index * RECORD_BYTES..HEADER_BYTES + (index + 1) * RECORD_BYTES],
        )?;
        if row.ordinal != index as u64 + 1 {
            return Err(Error::Binding);
        }
        if let Some(ordinal) = row.clone_ordinal {
            let clone = snapshot
                .clone_record(ordinal as usize - 1)
                .ok_or(Error::Binding)?;
            let child = clone.child.ok_or(Error::Binding)?;
            let old = row.old.ok_or(Error::Binding)?;
            if child.full_pid != row.full_pid
                || child.root != old.root
                || child.root_generation != old.root_generation
                || child.address_revision != old.address_revision
                || clone.frequency != row.frequency
                || clone.child_owned.is_none_or(|t| {
                    row.milestones[Milestone::ExecEntry as usize].is_none_or(|entry| t > entry)
                })
            {
                return Err(Error::Binding);
            }
        }
        if let Some(delivery) = row.delivery {
            if (0..index).any(|prior| {
                snapshot
                    .record(prior)
                    .and_then(|p| p.delivery)
                    .is_some_and(|p| p.binding() == delivery.binding())
            }) {
                return Err(Error::Binding);
            }
        }
    }
    if let Some(p) = snapshot.batch_prologue {
        let mut consumer_found = false;
        let mut baseline_found = p.last_target_full_pid == 0;
        let mut batches = 0u64;
        for i in 0..claimed {
            let row = snapshot.record(i).ok_or(Error::Binding)?;
            if let Some(b) = row.delivery.map(|d| d.binding()).filter(|b| {
                (b.consumer_pid, b.consumer_lease) == (p.consumer_full_pid, p.consumer_lease)
            }) {
                consumer_found = true;
                baseline_found |= (b.full_pid, b.request_seq, b.delivery_seq)
                    == (
                        p.last_target_full_pid,
                        p.last_request_seq,
                        p.last_delivery_seq,
                    );
                batches = batches
                    .checked_add(row.operations[Operation::Batch as usize].count)
                    .and_then(|v| {
                        v.checked_add(u64::from(
                            row.active_operation
                                .is_some_and(|(op, _)| op == Operation::Batch),
                        ))
                    })
                    .ok_or(Error::Arithmetic)?;
            }
        }
        if !consumer_found || !baseline_found || p.entries > batches {
            return Err(Error::Binding);
        }
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn old() -> OldIdentity {
        OldIdentity {
            root: 0x4000,
            root_generation: 3,
            incarnation: 7,
            address_revision: 9,
        }
    }
    fn row() -> RequestRecord {
        let mut r = RequestRecord::new(1, 4103, 24_000_000, 0);
        r.old = Some(old());
        r.delivery = Some(RawInputDeliveryV2::build(4103, 1, 1, 4102, 2, [1; 32]).unwrap());
        r
    }
    #[test]
    fn timing_record_rejects_foreign_delivery_unknown_operation_reserved_and_writing() {
        let mut r = row();
        r.mark(Milestone::BeginEnter, 10);
        r.mark(Milestone::BeginReturn, 20);
        assert!(RequestRecord::decode(&r.encode().unwrap()).is_ok());
        r.delivery = Some(RawInputDeliveryV2::build(4104, 1, 1, 4102, 2, [1; 32]).unwrap());
        assert!(r.encode().is_err());
        r = row();
        r.active_operation = Some((Operation::Batch, 0));
        let bytes = r.encode().unwrap();
        for (at, value) in [(0, 3), (632, 1), (616, 10), (16, 1 << 63)] {
            let mut bad = bytes;
            put(&mut bad, at, value);
            assert!(RequestRecord::decode(&bad).is_err());
        }
        r.mark(Milestone::BeginEnter, 20);
        r.mark(Milestone::BeginReturn, 10);
        assert!(r.encode().is_err());
    }
    #[test]
    fn clone_record_requires_actual_child_tuple_and_keeps_incomplete_return_unknown() {
        let mut r = CloneRecord {
            revision: 2,
            ordinal: 1,
            parent_full_tid: 4103,
            mode: Some(CloneMode::ForkLike),
            original_flags: 17,
            child: None,
            entry: 0,
            child_owned: None,
            returned: None,
            frequency: 24_000_000,
            errno: None,
            fork_copy: None,
            fork_work: None,
        };
        assert_eq!(CloneRecord::decode(&r.encode().unwrap()).unwrap(), r);
        r.child = Some(CloneChildIdentity {
            full_pid: 4104,
            root: 0x8000,
            root_generation: 5,
            address_revision: 9,
        });
        assert!(r.encode().is_err());
        r.child_owned = Some(1);
        r.returned = Some(2);
        assert_eq!(CloneRecord::decode(&r.encode().unwrap()).unwrap(), r);
        for (at, value) in [(0, 1), (24, 4), (40, 1 << 28 | 4104), (56, 0), (136, 1)] {
            let mut bad = r.encode().unwrap();
            put(&mut bad, at, value);
            assert!(CloneRecord::decode(&bad).is_err());
        }
    }
    #[test]
    fn timing_v5_header_rejects_older_versions_and_preserves_scoped_exclusion_count() {
        let mut bytes = [0; BYTES];
        for (word, value) in [
            MAGIC,
            VERSION,
            BYTES as u64,
            HEADER_BYTES as u64,
            RECORD_BYTES as u64,
            CAPACITY as u64,
            0,
            0,
            0,
            0,
            0,
            0,
            CLONE_CAPACITY as u64,
            CLONE_RECORD_BYTES as u64,
            CLONE_OFFSET as u64,
            7,
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut bytes, word * 8, value);
        }
        assert_eq!(decode(&bytes).unwrap().thread_group_excluded, 7);
        for (at, value) in [
            (8, 1),
            (8, 2),
            (8, 3),
            (8, 4),
            (8, 5),
            (104, 128),
            (CLONE_END, 1),
            (HEADER_BYTES - 8, 1),
        ] {
            let mut bad = bytes;
            put(&mut bad, at, value);
            assert!(decode(&bad).is_err());
        }
    }
}
