//! Architecture-neutral core of the single Kernel stop primitive.
//!
//! The mirror is `KAGIROI_STOP_V1`: each core owns one stop slot and one
//! progress slot and is their only writer. A stop claims its slot
//! (`Empty -> Writing`), takes a global sequence number, writes the record and
//! publishes `Complete` with Release. A second stop on the same core never
//! overwrites the first: it observes a claimed slot and parks without writing.
//! Nothing here takes a lock, allocates, or looks up Proc state.
use abi::stop_record as w;
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(64))]
pub(crate) struct StopMirrorV1 {
    words: [AtomicU64; w::WORDS],
}

const _: () = assert!(core::mem::size_of::<StopMirrorV1>() == w::BYTES);
const _: () = assert!(core::mem::align_of::<StopMirrorV1>() == w::ALIGN);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StopClaimRefusalV1 {
    InvalidCore,
    AlreadyClaimed,
}

/// Exclusive right to publish this core's single stop record.
pub(crate) struct StopClaimV1<'a> {
    mirror: &'a StopMirrorV1,
    core: usize,
    seq: u64,
}

/// Progress words a lock wait overwrites: phase and the four wait words.
const SAVED_PROGRESS_WORDS: [usize; 5] = [
    w::progress::PHASE,
    w::progress::WAIT_LOCK,
    w::progress::WAIT_START,
    w::progress::WAIT_FILE,
    w::progress::WAIT_LINE,
];

#[derive(Clone, Copy, Debug)]
pub(crate) struct SavedProgressV1 {
    words: [u64; 5],
}

impl StopMirrorV1 {
    pub(crate) const fn new(build_flags: u64) -> Self {
        let header = w::initial_header(build_flags);
        let mut words = [const { AtomicU64::new(0) }; w::WORDS];
        let mut index = 0;
        while index < w::HEADER_WORDS {
            words[index] = AtomicU64::new(header[index]);
            index += 1;
        }
        Self { words }
    }

    fn stop_word(&self, core: usize, index: usize) -> &AtomicU64 {
        &self.words[w::stop_slot_word(core) + index]
    }

    fn progress_word(&self, core: usize, index: usize) -> &AtomicU64 {
        &self.words[w::progress_slot_word(core) + index]
    }

    /// Records the counter frequency once. A later different value is not
    /// written: the first observation stays the reported one.
    pub(crate) fn set_counter_frequency(&self, hz: u64) {
        if hz == 0 {
            return;
        }
        if self.words[w::header::COUNTER_FREQUENCY]
            .compare_exchange(0, hz, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.words[w::header::BUILD_FLAGS]
                .fetch_or(w::build_flag::COUNTER_FREQUENCY_PRESENT, Ordering::Release);
        }
    }

    /// Claims `core`'s stop slot and assigns the next global sequence number.
    /// The number is stored before any other field so a slot left `Writing`
    /// by a nested fault still orders against completed stops.
    pub(crate) fn claim(&self, core: usize) -> Result<StopClaimV1<'_>, StopClaimRefusalV1> {
        if core >= w::CORES {
            return Err(StopClaimRefusalV1::InvalidCore);
        }
        self.stop_word(core, w::slot::STATE)
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| StopClaimRefusalV1::AlreadyClaimed)?;
        let seq = self.words[w::header::STOP_SEQ].fetch_add(1, Ordering::AcqRel) + 1;
        self.stop_word(core, w::slot::SEQ)
            .store(seq, Ordering::Release);
        Ok(StopClaimV1 {
            mirror: self,
            core,
            seq,
        })
    }

    /// The stackless EL1 fatal vector claims the slot word itself before it
    /// has a stack. This completes that claim: the slot must be `Writing`
    /// with no sequence yet; anything else is a nested stop that must not
    /// write.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn claimed_by_entry(&self, core: usize) -> Option<StopClaimV1<'_>> {
        if core >= w::CORES
            || self.stop_word(core, w::slot::STATE).load(Ordering::Acquire) != 1
            || self.stop_word(core, w::slot::SEQ).load(Ordering::Acquire) != 0
        {
            return None;
        }
        let seq = self.words[w::header::STOP_SEQ].fetch_add(1, Ordering::AcqRel) + 1;
        self.stop_word(core, w::slot::SEQ)
            .store(seq, Ordering::Release);
        Some(StopClaimV1 {
            mirror: self,
            core,
            seq,
        })
    }

    /// Single-writer progress stamp of `core`. Fields are stored before the
    /// sequence so a reader that sees a new sequence sees its fields.
    pub(crate) fn stamp_progress(
        &self,
        core: usize,
        phase: w::ProgressPhase,
        pid: Option<u32>,
        syscall: Option<u64>,
        tick: u64,
    ) {
        if core >= w::CORES {
            return;
        }
        self.progress_word(core, w::progress::PHASE)
            .store(phase as u64, Ordering::Relaxed);
        self.progress_word(core, w::progress::PID)
            .store(pid.map_or(0, u64::from), Ordering::Relaxed);
        self.progress_word(core, w::progress::SYSCALL).store(
            syscall.map_or(0, |nr| nr.saturating_add(1)),
            Ordering::Relaxed,
        );
        self.progress_word(core, w::progress::TICK)
            .store(tick, Ordering::Relaxed);
        self.progress_word(core, w::progress::SEQ)
            .fetch_add(1, Ordering::Release);
    }

    /// Publishes the contended lock this core is about to spin on and stamps
    /// `LockWait`. Returns what it replaced: an interrupt handler may wait on
    /// a lock while the interrupted code was itself waiting.
    pub(crate) fn begin_lock_wait(
        &self,
        core: usize,
        lock: u64,
        start: u64,
        file: u64,
        line: u32,
    ) -> SavedProgressV1 {
        let mut saved = SavedProgressV1 { words: [0; 5] };
        if core >= w::CORES || lock == 0 {
            return saved;
        }
        for (slot, index) in saved.words.iter_mut().zip(SAVED_PROGRESS_WORDS) {
            *slot = self.progress_word(core, index).load(Ordering::Relaxed);
        }
        // A wait before this core's first stamp restores `Boot`, never an
        // undecodable zero phase.
        if saved.words[0] == 0 {
            saved.words[0] = w::ProgressPhase::Boot as u64;
        }
        for (index, value) in [
            (w::progress::PHASE, w::ProgressPhase::LockWait as u64),
            (w::progress::TICK, start),
            (w::progress::WAIT_START, start),
            (w::progress::WAIT_FILE, file),
            (w::progress::WAIT_LINE, u64::from(line)),
        ] {
            self.progress_word(core, index)
                .store(value, Ordering::Relaxed);
        }
        self.progress_word(core, w::progress::WAIT_LOCK)
            .store(lock, Ordering::Relaxed);
        self.progress_word(core, w::progress::SEQ)
            .fetch_add(1, Ordering::Release);
        saved
    }

    /// Restores the phase and wait `begin_lock_wait` replaced, with a fresh
    /// tick: the core made progress by acquiring the lock.
    pub(crate) fn end_lock_wait(&self, core: usize, saved: SavedProgressV1, tick: u64) {
        if core >= w::CORES {
            return;
        }
        for (value, index) in saved.words.iter().zip(SAVED_PROGRESS_WORDS) {
            self.progress_word(core, index)
                .store(*value, Ordering::Relaxed);
        }
        self.progress_word(core, w::progress::TICK)
            .store(tick, Ordering::Relaxed);
        self.progress_word(core, w::progress::SEQ)
            .fetch_add(1, Ordering::Release);
    }

    /// The lock wait this core published, if any: (lock, start, file, line).
    #[cfg(test)]
    pub(crate) fn lock_wait(&self, core: usize) -> Option<(u64, u64, u64, u64)> {
        if core >= w::CORES {
            return None;
        }
        let lock = self
            .progress_word(core, w::progress::WAIT_LOCK)
            .load(Ordering::Acquire);
        (lock != 0).then(|| {
            (
                lock,
                self.progress_word(core, w::progress::WAIT_START)
                    .load(Ordering::Relaxed),
                self.progress_word(core, w::progress::WAIT_FILE)
                    .load(Ordering::Relaxed),
                self.progress_word(core, w::progress::WAIT_LINE)
                    .load(Ordering::Relaxed),
            )
        })
    }

    /// Byte image in wire order (little-endian words).
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> [u8; w::BYTES] {
        let mut bytes = [0u8; w::BYTES];
        for (index, word) in self.words.iter().enumerate() {
            bytes[index * 8..index * 8 + 8]
                .copy_from_slice(&word.load(Ordering::Acquire).to_le_bytes());
        }
        bytes
    }
}

impl StopClaimV1<'_> {
    pub(crate) const fn core(&self) -> usize {
        self.core
    }

    pub(crate) const fn seq(&self) -> u64 {
        self.seq
    }

    /// Writes every field of `record` and then publishes `Complete`. The
    /// record must belong to this claim's core and sequence number.
    pub(crate) fn publish(self, record: &w::StopRecordV1) -> bool {
        if record.core != self.core as u64 || record.seq != self.seq {
            return false;
        }
        let words = record.words();
        for (index, value) in words.iter().enumerate().skip(w::slot::SEQ + 1) {
            self.mirror
                .stop_word(self.core, index)
                .store(*value, Ordering::Relaxed);
        }
        self.mirror
            .stop_word(self.core, w::slot::STATE)
            .store(2, Ordering::Release);
        true
    }
}

/// Walks a frame-record chain (`[fp] = caller fp`, `[fp + 8] = return
/// address`, identical on AArch64 and x86_64) inside one stack range,
/// dropping the first `skip` return addresses (the stop primitive itself).
/// Stops at the first misaligned, out-of-range, non-increasing or zero entry.
pub(crate) fn walk_frames(
    start_fp: u64,
    low: u64,
    high: u64,
    skip: usize,
    read: impl Fn(u64) -> u64,
) -> [Option<u64>; w::FRAME_CAPACITY] {
    let mut frames = [None; w::FRAME_CAPACITY];
    let mut fp = start_fp;
    let mut index = 0;
    while index < skip + w::FRAME_CAPACITY {
        if fp % 16 != 0 || fp < low || fp.checked_add(16).is_none_or(|end| end > high) {
            break;
        }
        let next = read(fp);
        let ret = read(fp + 8);
        if ret == 0 {
            break;
        }
        if index >= skip {
            frames[index - skip] = Some(ret);
        }
        index += 1;
        if next <= fp {
            break;
        }
        fp = next;
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::stop_record::{
        Arch, CounterKind, SlotV1, StopClass, StopDomain, StopRecordV1, decode,
    };

    fn record(claim: &StopClaimV1<'_>) -> StopRecordV1 {
        let mut record = StopRecordV1::new(
            claim.seq(),
            StopClass::Invariant,
            claim.core() as u64,
            w::file_id(b"kernel/src/cap/res_table.rs"),
            726,
            9,
            StopDomain::Cap,
            1,
            Arch::Aarch64,
        );
        record.counter = Some(77);
        record.counter_kind = Some(CounterKind::PhysicalCount);
        record
    }

    #[test]
    fn first_stop_per_core_wins_and_a_reentered_stop_cannot_overwrite_it() {
        let mirror = StopMirrorV1::new(w::build_flag::FRAME_POINTERS);
        let claim = mirror.claim(1).unwrap();
        assert_eq!(claim.seq(), 1);
        // A nested stop on the same core observes Writing and must park.
        assert_eq!(
            mirror.claim(1).err(),
            Some(StopClaimRefusalV1::AlreadyClaimed)
        );
        let snapshot = decode(&mirror.bytes()).unwrap();
        let SlotV1::Writing(partial) = snapshot.cores[1].stop else {
            panic!("claimed slot must stay partial");
        };
        assert_eq!(partial[w::slot::SEQ], 1);
        let first = record(&claim);
        assert!(claim.publish(&first));
        assert_eq!(
            mirror.claim(1).err(),
            Some(StopClaimRefusalV1::AlreadyClaimed)
        );
        let snapshot = decode(&mirror.bytes()).unwrap();
        assert_eq!(snapshot.cores[1].stop, SlotV1::Complete(first));
        assert_eq!(snapshot.stop_seq, 1);
        assert_eq!(mirror.claim(4).err(), Some(StopClaimRefusalV1::InvalidCore));
    }

    #[test]
    fn entry_claim_is_completed_once_and_never_overrides_a_primitive_claim() {
        let mirror = StopMirrorV1::new(0);
        // The vector's ldaxr/stlxr claim: Empty -> Writing, no sequence.
        mirror
            .stop_word(2, w::slot::STATE)
            .store(1, Ordering::Release);
        let claim = mirror.claimed_by_entry(2).unwrap();
        assert_eq!(claim.seq(), 1);
        assert!(mirror.claimed_by_entry(2).is_none());
        let completed = record(&claim);
        assert!(claim.publish(&completed));
        assert!(mirror.claimed_by_entry(2).is_none());
        // A slot claimed by the primitive already has its sequence.
        let primitive = mirror.claim(0).unwrap();
        assert!(mirror.claimed_by_entry(0).is_none());
        drop(primitive);
        assert!(mirror.claimed_by_entry(1).is_none());
        assert!(mirror.claimed_by_entry(4).is_none());
    }

    #[test]
    fn stop_sequence_is_monotonic_across_cores_and_bound_to_the_claim() {
        let mirror = StopMirrorV1::new(0);
        let a = mirror.claim(2).unwrap();
        let b = mirror.claim(0).unwrap();
        assert!(b.seq() > a.seq());
        let mut wrong = record(&a);
        wrong.seq = b.seq();
        assert!(!a.publish(&wrong));
        let b_record = record(&b);
        assert!(b.publish(&b_record));
        let snapshot = decode(&mirror.bytes()).unwrap();
        assert_eq!(snapshot.stop_seq, 2);
        assert!(matches!(snapshot.cores[2].stop, SlotV1::Writing(_)));
        assert_eq!(snapshot.cores[0].stop, SlotV1::Complete(b_record));
    }

    #[test]
    fn frame_walk_stops_at_range_alignment_order_and_capacity() {
        // Synthetic stack: frame records at 0x1000, 0x1040, 0x1080 ...
        let read = |address: u64| -> u64 {
            let base = address & !0xf;
            let index = (base - 0x1000) / 0x40;
            if address % 16 == 0 {
                0x1000 + (index + 1) * 0x40
            } else {
                0x4000_0000 + index
            }
        };
        let frames = walk_frames(0x1000, 0x1000, 0x2000, 0, read);
        assert_eq!(
            frames,
            core::array::from_fn(|i| Some(0x4000_0000 + i as u64))
        );
        // Out of range start and misaligned start record nothing.
        assert_eq!(walk_frames(0x900, 0x1000, 0x2000, 0, read), [None; 8]);
        assert_eq!(walk_frames(0x1008, 0x1000, 0x2000, 0, read), [None; 8]);
        // The primitive's own frames are skipped before capacity is counted.
        let skipped = walk_frames(0x1000, 0x1000, 0x2000, 1, read);
        assert_eq!(
            skipped,
            core::array::from_fn(|i| Some(0x4000_0001 + i as u64))
        );
        // The chain leaving the range truncates after the last in-range frame.
        let short = walk_frames(0x1000, 0x1000, 0x1090, 0, read);
        assert_eq!(
            short[..3],
            [Some(0x4000_0000), Some(0x4000_0001), Some(0x4000_0002)]
        );
        assert_eq!(short[3], None);
        // A non-increasing caller fp ends the walk after its return address.
        let looped = walk_frames(0x1000, 0x1000, 0x2000, 0, |a| {
            if a % 16 == 0 { 0x1000 } else { 7 }
        });
        assert_eq!(looped[0], Some(7));
        assert_eq!(looped[1], None);
        let zero_ret = walk_frames(0x1000, 0x1000, 0x2000, 0, |a| {
            if a % 16 == 0 { 0x1040 } else { 0 }
        });
        assert_eq!(zero_ret, [None; 8]);
    }

    #[test]
    fn progress_and_lock_wait_are_single_writer_stamps() {
        let mirror = StopMirrorV1::new(w::build_flag::PROGRESS_SLOTS);
        let progress = |mirror: &StopMirrorV1| decode(&mirror.bytes()).unwrap().cores[0].progress;
        // A wait before the first stamp restores Boot, never phase zero.
        let saved = mirror.begin_lock_wait(0, 0x4100_0080, 3, 4, 5);
        mirror.end_lock_wait(0, saved, 6);
        assert_eq!(progress(&mirror).unwrap().phase, w::ProgressPhase::Boot);
        mirror.stamp_progress(
            0,
            w::ProgressPhase::SyscallDispatch,
            Some(0x1006),
            Some(63),
            10,
        );
        let outer = mirror.begin_lock_wait(0, 0x4100_0040, 11, 5, 99);
        assert_eq!(mirror.lock_wait(0), Some((0x4100_0040, 11, 5, 99)));
        let waiting = progress(&mirror).unwrap();
        assert_eq!(waiting.phase, w::ProgressPhase::LockWait);
        assert_eq!(waiting.syscall, Some(63));
        assert_eq!(waiting.wait.unwrap().line, 99);
        // An interrupt handler's nested wait restores the outer wait.
        let inner = mirror.begin_lock_wait(0, 0x4100_00c0, 12, 6, 7);
        assert_eq!(mirror.lock_wait(0), Some((0x4100_00c0, 12, 6, 7)));
        mirror.end_lock_wait(0, inner, 13);
        assert_eq!(mirror.lock_wait(0), Some((0x4100_0040, 11, 5, 99)));
        mirror.end_lock_wait(0, outer, 14);
        assert_eq!(mirror.lock_wait(0), None);
        let done = progress(&mirror).unwrap();
        assert_eq!(
            (done.phase, done.tick, done.wait, done.seq),
            (w::ProgressPhase::SyscallDispatch, 14, None, 7)
        );
        // An invalid core or a zero lock id writes nothing.
        let ignored = mirror.begin_lock_wait(w::CORES, 0x4100_0040, 1, 1, 1);
        mirror.end_lock_wait(w::CORES, ignored, 1);
        assert_eq!(mirror.begin_lock_wait(1, 0, 1, 1, 1).words, [0; 5]);
        assert_eq!(decode(&mirror.bytes()).unwrap().cores[1].progress, None);
        mirror.set_counter_frequency(24_000_000);
        mirror.set_counter_frequency(1);
        assert_eq!(
            decode(&mirror.bytes()).unwrap().counter_frequency,
            Some(24_000_000)
        );
    }
}
