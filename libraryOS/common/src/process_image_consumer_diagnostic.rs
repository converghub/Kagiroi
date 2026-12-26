//! Bounded consumer-side elapsed observations. Copied deliveries are equality
//! keys, never replacement authority. No scheduler or CPU-time claim is made.
use crate::control_retirement_probe::Counter;
use abi::image_replacement::RawInputDeliveryV2;
use core::cell::RefCell;
use core::sync::atomic::{AtomicU64, Ordering, fence};

pub const SYMBOL: &str = "KAGIROI_PROCESS_IMAGE_CONSUMER_V1";
pub const VERSION: u64 = 3;
pub const ALIGN: usize = 64;
pub const HEADER_BYTES: usize = 256;
pub const RECORD_BYTES: usize = 768;
pub const CAPACITY: usize = 32;
pub const BYTES: usize = HEADER_BYTES + CAPACITY * RECORD_BYTES;
const MAGIC: u64 = u64::from_le_bytes(*b"KGPIC001");
const CLOCK_UNAVAILABLE: u64 = 1;
const CLOCK_INCONSISTENT: u64 = 2;
const ACCUMULATOR_OVERFLOW: u64 = 4;
const QUALITY: u64 = 7;
const READ_CLOCK_MISSING: u64 = 1;
const READ_OUTER_MISSING: u64 = 2;
const READ_CLOCK_ORDER: u64 = 4;
const READ_CLOCK_FREQUENCY: u64 = 8;
const READ_ACCUMULATOR_OVERFLOW: u64 = 16;
/// Body clocks returned, but not the same normal sync return frontier.
const READ_FRONTIER_MISSING: u64 = 32;
const READ_QUALITY: u64 = 63;
const READ_BOUNDARY_OFFSET: usize = 608;
const READ_BOUNDARY_BYTES: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadBoundarySample {
    /// One-based returned READ ordinal in this exact delivery, across files.
    pub ordinal: u64,
    pub offset: u64,
    pub requested: u64,
    pub call_entry: u64,
    pub kernel: Option<abi::rootfs::ReadClockV2>,
    pub call_return: u64,
}

/// Returned READs only; no publication inside the READ loop. The maximum is
/// the first returned call with that outer elapsed value (ties keep the first).
/// post_kernel_sum includes exception return, scheduling and wrapper work.
/// For sampled calls that also returned the normal sync return frontier, post
/// splits without overlap into return_prepare_sum (body return -> frontier:
/// exact return claim, handoff-timer hook and the frontier binding check) and
/// return_resume_sum (frontier -> caller return: register restore, ERET, any
/// interrupt or execution wait and the EL0 wrapper).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadBoundaryAggregate {
    pub calls: u64,
    pub sampled: u64,
    pub unavailable: u64,
    pub quality: u64,
    pub pre_kernel_sum: u64,
    pub kernel_sum: u64,
    pub post_kernel_sum: u64,
    pub maximum: Option<ReadBoundarySample>,
    pub frontier_sampled: u64,
    pub return_prepare_sum: u64,
    pub return_resume_sum: u64,
}
impl ReadBoundaryAggregate {
    pub fn complete(&self, reads: u64) -> bool {
        self.calls == reads
            && self.sampled == reads
            && self.frontier_sampled == reads
            && self.unavailable == 0
            && self.quality == 0
    }
    fn valid(&self, reads: Aggregate, frequency: u64) -> bool {
        if self.quality & !READ_QUALITY != 0 || self.calls > reads.calls {
            return false;
        }
        if self.quality & READ_ACCUMULATOR_OVERFLOW == 0
            && self.sampled.checked_add(self.unavailable) != Some(self.calls)
        {
            return false;
        }
        if (self.unavailable != 0 && self.quality == 0)
            || (self.sampled == 0
                && (self.pre_kernel_sum | self.kernel_sum | self.post_kernel_sum) != 0)
            || (self.frontier_sampled == 0
                && (self.return_prepare_sum | self.return_resume_sum) != 0)
        {
            return false;
        }
        if self.quality & READ_ACCUMULATOR_OVERFLOW == 0
            && (self.frontier_sampled > self.sampled
                || (self.frontier_sampled < self.sampled
                    && self.quality & READ_FRONTIER_MISSING == 0))
        {
            return false;
        }
        (match self.maximum {
            None => self.calls == 0 || self.quality & READ_OUTER_MISSING != 0,
            Some(max) => {
                if max.ordinal == 0
                    || max.ordinal > self.calls
                    || max.requested == 0
                    || max.requested > abi::rootfs::MAX_READ_BYTES as u64
                    || max.offset.checked_add(max.requested).is_none()
                    || max.call_return < max.call_entry
                    || frequency == 0
                {
                    return false;
                }
                match max.kernel {
                    None => self.quality & READ_CLOCK_MISSING != 0,
                    Some(kernel) => {
                        abi::rootfs::ReadClockV2::new(
                            kernel.kernel_entry,
                            kernel.kernel_return,
                            kernel.frequency,
                            kernel.return_frontier,
                        )
                        .is_some()
                            && (kernel.frequency == frequency
                                || self.quality & READ_CLOCK_FREQUENCY != 0)
                            && ((max.call_entry <= kernel.kernel_entry
                                && kernel.kernel_return <= max.call_return
                                && kernel.return_frontier.is_none_or(|f| f <= max.call_return))
                                || self.quality & READ_CLOCK_ORDER != 0)
                            && (kernel.return_frontier.is_some()
                                || self.quality & READ_FRONTIER_MISSING != 0)
                    }
                }
            }
        }) && if self.complete(reads.calls) {
            self.pre_kernel_sum
                .checked_add(self.kernel_sum)
                .and_then(|sum| sum.checked_add(self.post_kernel_sum))
                == Some(reads.ticks)
                && self.return_prepare_sum.checked_add(self.return_resume_sum)
                    == Some(self.post_kernel_sum)
                && match self.maximum {
                    None => reads.calls == 0 && reads.max_ticks == 0,
                    Some(max) => max.kernel.is_some_and(|k| {
                        k.return_frontier.is_some_and(|f| {
                            f - k.kernel_return <= self.return_prepare_sum
                                && max.call_return - f <= self.return_resume_sum
                        }) && max.call_return - max.call_entry == reads.max_ticks
                            && k.kernel_entry - max.call_entry <= self.pre_kernel_sum
                            && k.kernel_return - k.kernel_entry <= self.kernel_sum
                            && max.call_return - k.kernel_return <= self.post_kernel_sum
                    }),
                }
        } else {
            true
        }
    }
    fn observe(
        &mut self,
        offset: u64,
        requested: u64,
        start: Option<Counter>,
        end: Option<Counter>,
        kernel: Option<abi::rootfs::ReadClockV2>,
        frequency: u64,
    ) {
        let Some(calls) = self.calls.checked_add(1) else {
            self.quality |= READ_ACCUMULATOR_OVERFLOW;
            return;
        };
        self.calls = calls;
        let outer = match (start, end) {
            (Some(a), Some(b))
                if a.frequency != 0
                    && a.frequency == b.frequency
                    && b.frequency == frequency
                    && b.counter >= a.counter =>
            {
                Some((a.counter, b.counter))
            }
            _ => {
                self.quality |= READ_OUTER_MISSING;
                None
            }
        };
        if kernel.is_none() {
            self.quality |= READ_CLOCK_MISSING;
        }
        if let Some((start, end)) = outer {
            let elapsed = end - start;
            if self
                .maximum
                .is_none_or(|old| elapsed > old.call_return - old.call_entry)
            {
                self.maximum = Some(ReadBoundarySample {
                    ordinal: calls,
                    offset,
                    requested,
                    call_entry: start,
                    kernel,
                    call_return: end,
                });
            }
        }
        let intervals = outer.zip(kernel).and_then(|((start, end), k)| {
            if k.frequency != frequency {
                self.quality |= READ_CLOCK_FREQUENCY;
                None
            } else if start > k.kernel_entry
                || k.kernel_return < k.kernel_entry
                || end < k.kernel_return
                || k.return_frontier
                    .is_some_and(|f| f < k.kernel_return || end < f)
            {
                self.quality |= READ_CLOCK_ORDER;
                None
            } else {
                Some((
                    k.kernel_entry - start,
                    k.kernel_return - k.kernel_entry,
                    end - k.kernel_return,
                    k.return_frontier.map(|f| (f - k.kernel_return, end - f)),
                ))
            }
        });
        let target = if intervals.is_some() {
            &mut self.sampled
        } else {
            &mut self.unavailable
        };
        if let Some(next) = target.checked_add(1) {
            *target = next;
        } else {
            self.quality |= READ_ACCUMULATOR_OVERFLOW;
        }
        if let Some((pre, body, post, split)) = intervals {
            if let (Some(a), Some(b), Some(c)) = (
                self.pre_kernel_sum.checked_add(pre),
                self.kernel_sum.checked_add(body),
                self.post_kernel_sum.checked_add(post),
            ) {
                (self.pre_kernel_sum, self.kernel_sum, self.post_kernel_sum) = (a, b, c);
            } else {
                self.quality |= READ_ACCUMULATOR_OVERFLOW;
            }
            // Missing is explicit quality, never a zero-length split.
            match split {
                None => self.quality |= READ_FRONTIER_MISSING,
                Some((prepare, resume)) => {
                    if let (Some(n), Some(a), Some(b)) = (
                        self.frontier_sampled.checked_add(1),
                        self.return_prepare_sum.checked_add(prepare),
                        self.return_resume_sum.checked_add(resume),
                    ) {
                        (
                            self.frontier_sampled,
                            self.return_prepare_sum,
                            self.return_resume_sum,
                        ) = (n, a, b);
                    } else {
                        self.quality |= READ_ACCUMULATOR_OVERFLOW;
                    }
                }
            }
        }
    }
    fn words(&self) -> [u64; READ_BOUNDARY_BYTES / 8] {
        let mut w = [0; READ_BOUNDARY_BYTES / 8];
        w[..7].copy_from_slice(&[
            self.calls,
            self.sampled,
            self.unavailable,
            self.quality,
            self.pre_kernel_sum,
            self.kernel_sum,
            self.post_kernel_sum,
        ]);
        if let Some(max) = self.maximum {
            w[7] = 1;
            w[8..12].copy_from_slice(&[max.ordinal, max.offset, max.requested, max.call_entry]);
            w[15] = max.call_return;
            if let Some(k) = max.kernel {
                w[7] |= 2;
                w[12..15].copy_from_slice(&[k.kernel_entry, k.kernel_return, k.frequency]);
                if let Some(frontier) = k.return_frontier {
                    w[7] |= 4;
                    w[19] = frontier;
                }
            }
        }
        w[16..19].copy_from_slice(&[
            self.frontier_sampled,
            self.return_prepare_sum,
            self.return_resume_sum,
        ]);
        w
    }
    fn from_words(w: [u64; READ_BOUNDARY_BYTES / 8]) -> Option<Self> {
        if w[7] & !7 != 0
            || w[7] & 3 == 2
            || w[7] & 6 == 4
            || (w[7] == 0 && w[8..16].iter().any(|v| *v != 0))
            || (w[7] & 2 == 0 && w[12..15].iter().any(|v| *v != 0))
            || (w[7] & 4 == 0 && w[19] != 0)
        {
            return None;
        }
        Some(Self {
            calls: w[0],
            sampled: w[1],
            unavailable: w[2],
            quality: w[3],
            pre_kernel_sum: w[4],
            kernel_sum: w[5],
            post_kernel_sum: w[6],
            maximum: (w[7] & 1 != 0).then(|| ReadBoundarySample {
                ordinal: w[8],
                offset: w[9],
                requested: w[10],
                call_entry: w[11],
                kernel: (w[7] & 2 != 0).then(|| abi::rootfs::ReadClockV2 {
                    kernel_entry: w[12],
                    kernel_return: w[13],
                    frequency: w[14],
                    return_frontier: (w[7] & 4 != 0).then_some(w[19]),
                }),
                call_return: w[15],
            }),
            frontier_sampled: w[16],
            return_prepare_sum: w[17],
            return_resume_sum: w[18],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Point {
    CopyReturned,
    InputDecoded,
    ResolveEntered,
    ResolveReturned,
    BufferReady,
    BeginEnter,
    BeginReturned,
    FirstBatchEnter,
    LastBatchReturned,
    LoaderReturned,
    FinishEnter,
    FinishReturned,
}
const POINTS: usize = 12;
pub const POINT_NAMES: [&str; POINTS] = [
    "copy_returned",
    "input_decoded",
    "resolve_entered",
    "resolve_returned",
    "buffer_ready",
    "begin_enter",
    "begin_returned",
    "first_batch_enter",
    "last_batch_returned",
    "loader_returned",
    "finish_enter",
    "finish_returned",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Group {
    Metadata,
    Read,
    Sha,
    Snapshot,
    Encode,
    Validate,
    Invoke,
    Reset,
}
const GROUPS: usize = 8;
pub const GROUP_NAMES: [&str; GROUPS] = [
    "rootfs_metadata",
    "rootfs_read",
    "rootfs_sha",
    "snapshot_build",
    "wire_encode",
    "wire_validate",
    "batch_invoke",
    "buffer_reset",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum Outcome {
    Active = 1,
    Prepared = 2,
    Aborted = 3,
    Partial = 4,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aggregate {
    /// Returned calls, including a returned error. An unreturned call is absent.
    pub calls: u64,
    pub ticks: u64,
    pub bytes: u64,
    pub max_ticks: u64,
}
#[derive(Clone, Copy)]
pub struct Record {
    pub reached: u64,
    pub clock_present: u64,
    pub frequency: u64,
    pub outcome: Outcome,
    pub errno: u64,
    pub quality: u64,
    pub delivery: RawInputDeliveryV2,
    pub points: [u64; POINTS],
    pub groups: [Aggregate; GROUPS],
    pub read_boundary: ReadBoundaryAggregate,
}
fn get(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn put(b: &mut [u8], at: usize, value: u64) {
    b[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
impl Record {
    pub fn new(delivery: RawInputDeliveryV2) -> Self {
        Self {
            reached: 0,
            clock_present: 0,
            frequency: 0,
            outcome: Outcome::Active,
            errno: 0,
            quality: 0,
            delivery,
            points: [0; POINTS],
            groups: [Aggregate::default(); GROUPS],
            read_boundary: ReadBoundaryAggregate::default(),
        }
    }
    pub fn complete(&self) -> bool {
        self.valid()
            && self.quality == 0
            && self.outcome != Outcome::Active
            && self.outcome != Outcome::Partial
            && self.reached == self.clock_present
            && self
                .read_boundary
                .complete(self.groups[Group::Read as usize].calls)
    }
    pub fn valid(&self) -> bool {
        if self.reached >> POINTS != 0
            || self.clock_present & !self.reached != 0
            || self.quality & !QUALITY != 0
            || (self.clock_present != 0 && self.frequency == 0)
            || (self.outcome == Outcome::Aborted && !(1..=4095).contains(&self.errno))
            || (self.outcome != Outcome::Aborted && self.errno != 0)
            || (self.outcome == Outcome::Prepared
                && self.reached & (1 << Point::FinishReturned as usize) == 0)
        {
            return false;
        }
        let dependencies = [
            (1, 0),
            (2, 1),
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 5),
            (7, 6),
            (8, 7),
            (9, 6),
            (10, 9),
            (11, 10),
        ];
        if dependencies.iter().any(|&(later, earlier)| {
            self.reached & (1 << later) != 0 && self.reached & (1 << earlier) == 0
        }) {
            return false;
        }
        let mut previous = None;
        for (i, &tick) in self.points.iter().enumerate() {
            if self.clock_present & (1 << i) == 0 {
                if tick != 0 {
                    return false;
                }
            } else {
                if previous.is_some_and(|old| old > tick) {
                    return false;
                }
                previous = Some(tick);
            }
        }
        self.read_boundary
            .valid(self.groups[Group::Read as usize], self.frequency)
            && self.groups.iter().all(|a| {
                (a.ticks == 0 || self.frequency != 0)
                    && a.max_ticks <= a.ticks
                    && (a.calls != 0 || *a == Aggregate::default())
            })
    }
    pub fn encode(&self) -> [u8; RECORD_BYTES] {
        let mut b = [0; RECORD_BYTES];
        for (i, v) in [
            self.reached,
            self.clock_present,
            self.frequency,
            self.outcome as u64,
            self.errno,
            self.quality,
        ]
        .into_iter()
        .enumerate()
        {
            put(&mut b, i * 8, v);
        }
        b[64..256].copy_from_slice(self.delivery.bytes());
        for (i, v) in self.points.iter().enumerate() {
            put(&mut b, 256 + i * 8, *v);
        }
        for (i, a) in self.groups.iter().enumerate() {
            for (j, v) in [a.calls, a.ticks, a.bytes, a.max_ticks]
                .into_iter()
                .enumerate()
            {
                put(&mut b, 352 + i * 32 + j * 8, v);
            }
        }
        for (i, value) in self.read_boundary.words().into_iter().enumerate() {
            put(&mut b, READ_BOUNDARY_OFFSET + i * 8, value);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != RECORD_BYTES
            || b[48..64]
                .iter()
                .chain(&b[READ_BOUNDARY_OFFSET + READ_BOUNDARY_BYTES..])
                .any(|v| *v != 0)
        {
            return None;
        }
        let r = Self {
            reached: get(b, 0),
            clock_present: get(b, 8),
            frequency: get(b, 16),
            outcome: match get(b, 24) {
                1 => Outcome::Active,
                2 => Outcome::Prepared,
                3 => Outcome::Aborted,
                4 => Outcome::Partial,
                _ => return None,
            },
            errno: get(b, 32),
            quality: get(b, 40),
            delivery: RawInputDeliveryV2::decode(&b[64..256]).ok()?,
            points: core::array::from_fn(|i| get(b, 256 + i * 8)),
            groups: core::array::from_fn(|i| {
                let at = 352 + i * 32;
                Aggregate {
                    calls: get(b, at),
                    ticks: get(b, at + 8),
                    bytes: get(b, at + 16),
                    max_ticks: get(b, at + 24),
                }
            }),
            read_boundary: ReadBoundaryAggregate::from_words(core::array::from_fn(|i| {
                get(b, READ_BOUNDARY_OFFSET + i * 8)
            }))?,
        };
        r.valid().then_some(r)
    }
}
#[derive(Debug)]
pub struct View<'a> {
    bytes: &'a [u8],
    pub revision: u64,
    pub count: usize,
    pub overflow: u64,
    pub loss: u64,
    pub invalid: u64,
    pub consumer_pid: u32,
}
impl<'a> View<'a> {
    pub fn decode(b: &'a [u8]) -> Option<Self> {
        if b.len() != BYTES
            || get(b, 0) & 1 != 0
            || get(b, 8) != MAGIC
            || get(b, 16) != VERSION
            || get(b, 24) != BYTES as u64
            || get(b, 32) != HEADER_BYTES as u64
            || get(b, 40) != RECORD_BYTES as u64
            || get(b, 48) != CAPACITY as u64
            || b[96..HEADER_BYTES].iter().any(|v| *v != 0)
        {
            return None;
        }
        let count = usize::try_from(get(b, 56)).ok()?;
        if count > CAPACITY || get(b, 88) > u32::MAX as u64 || get(b, 72) > 1 || get(b, 80) > 1 {
            return None;
        }
        get(b, 56).checked_add(get(b, 64))?;
        let v = Self {
            bytes: b,
            revision: get(b, 0),
            count,
            overflow: get(b, 64),
            loss: get(b, 72),
            invalid: get(b, 80),
            consumer_pid: get(b, 88) as u32,
        };
        if (count == 0 && v.consumer_pid != 0)
            || (count != 0 && !abi::proc::exact_pid_identity_is_valid_v1(v.consumer_pid))
            || b[HEADER_BYTES + count * RECORD_BYTES..]
                .iter()
                .any(|v| *v != 0)
        {
            return None;
        }
        for i in 0..count {
            let r = v.record(i)?;
            if r.delivery.binding().consumer_pid != v.consumer_pid
                || (0..i).any(|j| {
                    v.record(j)
                        .is_some_and(|p| p.delivery.binding() == r.delivery.binding())
                })
            {
                return None;
            }
        }
        Some(v)
    }
    pub fn record(&self, index: usize) -> Option<Record> {
        if index >= self.count {
            return None;
        }
        let at = HEADER_BYTES + index * RECORD_BYTES;
        Record::decode(&self.bytes[at..at + RECORD_BYTES])
    }
    pub fn complete(&self) -> bool {
        self.count > 0
            && self.overflow == 0
            && self.loss == 0
            && self.invalid == 0
            && (0..self.count).all(|i| self.record(i).is_some_and(|r| r.complete()))
    }
}
#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; BYTES / 8],
}
#[derive(Clone, Copy)]
struct Token {
    index: usize,
    delivery: RawInputDeliveryV2,
}
struct Writer<'a> {
    memory: &'a Memory,
    next: u64,
}
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.memory.words[0].store(self.next, Ordering::Release);
    }
}
impl Memory {
    pub const fn new() -> Self {
        let mut words = [const { AtomicU64::new(0) }; BYTES / 8];
        words[1] = AtomicU64::new(MAGIC);
        words[2] = AtomicU64::new(VERSION);
        words[3] = AtomicU64::new(BYTES as u64);
        words[4] = AtomicU64::new(HEADER_BYTES as u64);
        words[5] = AtomicU64::new(RECORD_BYTES as u64);
        words[6] = AtomicU64::new(CAPACITY as u64);
        Self { words }
    }
    fn writer(&self) -> Option<Writer<'_>> {
        let old = self.words[0].load(Ordering::Acquire);
        let Some(next) = old.checked_add(2).filter(|_| old & 1 == 0) else {
            self.words[9].store(1, Ordering::Relaxed);
            return None;
        };
        if self.words[0]
            .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.words[9].store(1, Ordering::Relaxed);
            return None;
        }
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        Some(Writer { memory: self, next })
    }
    fn read<const N: usize>(&self, at: usize) -> [u8; N] {
        let mut b = [0; N];
        for (p, w) in b.chunks_exact_mut(8).zip(&self.words[at / 8..]) {
            p.copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes());
        }
        b
    }
    fn store(&self, at: usize, b: &[u8]) {
        for (w, p) in self.words[at / 8..].iter().zip(b.chunks_exact(8)) {
            w.store(u64::from_le_bytes(p.try_into().unwrap()), Ordering::Relaxed);
        }
    }
    fn begin(&self, delivery: RawInputDeliveryV2) -> Option<Token> {
        let _guard = self.writer()?;
        let count = usize::try_from(self.words[7].load(Ordering::Relaxed)).ok()?;
        if count > CAPACITY
            || self.words[11].load(Ordering::Relaxed) != 0
                && self.words[11].load(Ordering::Relaxed) != delivery.binding().consumer_pid as u64
            || (0..count).any(|i| {
                self.read::<192>(HEADER_BYTES + i * RECORD_BYTES + 64) == *delivery.bytes()
            })
        {
            self.words[10].store(1, Ordering::Relaxed);
            return None;
        }
        if count == CAPACITY {
            let old = self.words[8].load(Ordering::Relaxed);
            if let Some(next) = old.checked_add(1) {
                self.words[8].store(next, Ordering::Relaxed);
            } else {
                self.words[9].store(1, Ordering::Relaxed);
            }
            return None;
        }
        self.store(
            HEADER_BYTES + count * RECORD_BYTES,
            &Record::new(delivery).encode(),
        );
        self.words[11].store(delivery.binding().consumer_pid as u64, Ordering::Relaxed);
        self.words[7].store((count + 1) as u64, Ordering::Relaxed);
        Some(Token {
            index: count,
            delivery,
        })
    }
    fn publish(&self, token: Token, record: &Record) {
        let Some(_guard) = self.writer() else {
            return;
        };
        let at = HEADER_BYTES + token.index * RECORD_BYTES;
        if token.index >= CAPACITY
            || token.index as u64 >= self.words[7].load(Ordering::Relaxed)
            || record.delivery.bytes() != token.delivery.bytes()
            || !record.valid()
            || self.read::<192>(at + 64) != *token.delivery.bytes()
        {
            self.words[10].store(1, Ordering::Relaxed);
            return;
        }
        self.store(at, &record.encode());
    }
    pub fn snapshot(&self) -> Option<[u8; BYTES]> {
        let before = self.words[0].load(Ordering::Acquire);
        if before & 1 != 0 {
            return None;
        }
        let b = self.read::<BYTES>(0);
        fence(Ordering::Acquire);
        (before == self.words[0].load(Ordering::Acquire)).then_some(b)
    }
}
impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}
struct State {
    token: Token,
    record: Record,
}
/// One request's call-local aggregates. No READ-loop telemetry publication.
pub struct Collector<'a> {
    memory: Option<&'a Memory>,
    clock: fn() -> Option<Counter>,
    state: RefCell<Option<State>>,
}
impl<'a> Collector<'a> {
    pub fn new(memory: Option<&'a Memory>, clock: fn() -> Option<Counter>) -> Self {
        Self {
            memory,
            clock,
            state: RefCell::new(None),
        }
    }
    pub fn begin(&self, actual_pid: u32, delivery: RawInputDeliveryV2) {
        if actual_pid != delivery.binding().consumer_pid {
            return;
        }
        if let Some(token) = self.memory.and_then(|m| m.begin(delivery)) {
            *self.state.borrow_mut() = Some(State {
                token,
                record: Record::new(delivery),
            });
        }
    }
    pub fn mark(&self, point: Point) {
        if self.state.borrow().is_none() {
            return;
        }
        let sample = (self.clock)();
        let mut state = self.state.borrow_mut();
        let s = state.as_mut().unwrap();
        let i = point as usize;
        if point != Point::LastBatchReturned && s.record.reached & (1 << i) != 0 {
            return;
        }
        s.record.reached |= 1 << i;
        match sample {
            Some(c)
                if c.frequency != 0
                    && (s.record.frequency == 0 || s.record.frequency == c.frequency) =>
            {
                s.record.frequency = c.frequency;
                s.record.clock_present |= 1 << i;
                s.record.points[i] = c.counter;
            }
            Some(_) => s.record.quality |= CLOCK_INCONSISTENT,
            None => s.record.quality |= CLOCK_UNAVAILABLE,
        }
        if let Some(m) = self.memory {
            m.publish(s.token, &s.record);
        }
    }
    pub fn measure<T>(
        &self,
        group: Group,
        call: impl FnOnce() -> T,
        bytes: impl FnOnce(&T) -> u64,
    ) -> T {
        if self.state.borrow().is_none() {
            return call();
        }
        let start = (self.clock)();
        let result = call();
        let end = (self.clock)();
        let amount = bytes(&result);
        self.account(group, start, end, amount);
        result
    }
    /// Same outer samples/accounting as Group::Read, with a response from that
    /// very native invocation. No counter is inferred for a missing response.
    pub fn measure_read<T>(
        &self,
        offset: u64,
        requested: u64,
        call: impl FnOnce() -> (T, Option<abi::rootfs::ReadClockV2>),
        bytes: impl FnOnce(&T) -> u64,
    ) -> T {
        if self.state.borrow().is_none() {
            return call().0;
        }
        let start = (self.clock)();
        let (result, kernel) = call();
        let end = (self.clock)();
        self.account(Group::Read, start, end, bytes(&result));
        let mut state = self.state.borrow_mut();
        let s = state.as_mut().unwrap();
        let frequency = s.record.frequency;
        s.record
            .read_boundary
            .observe(offset, requested, start, end, kernel, frequency);
        result
    }
    fn account(&self, group: Group, start: Option<Counter>, end: Option<Counter>, amount: u64) {
        let mut state = self.state.borrow_mut();
        let s = state.as_mut().unwrap();
        let a = &mut s.record.groups[group as usize];
        if let (Some(calls), Some(nbytes)) = (a.calls.checked_add(1), a.bytes.checked_add(amount)) {
            a.calls = calls;
            a.bytes = nbytes;
        } else {
            s.record.quality |= ACCUMULATOR_OVERFLOW;
        }
        match (start, end) {
            (Some(a0), Some(b))
                if a0.frequency != 0
                    && a0.frequency == b.frequency
                    && (s.record.frequency == 0 || s.record.frequency == b.frequency)
                    && b.counter >= a0.counter =>
            {
                s.record.frequency = b.frequency;
                let elapsed = b.counter - a0.counter;
                if let Some(total) = a.ticks.checked_add(elapsed) {
                    a.ticks = total;
                    a.max_ticks = a.max_ticks.max(elapsed);
                } else {
                    s.record.quality |= ACCUMULATOR_OVERFLOW;
                }
            }
            (None, _) | (_, None) => s.record.quality |= CLOCK_UNAVAILABLE,
            _ => s.record.quality |= CLOCK_INCONSISTENT,
        }
    }
    pub fn finish(&self, outcome: Outcome, errno: u64) {
        if let Some(s) = self.state.borrow_mut().as_mut() {
            s.record.outcome = outcome;
            s.record.errno = errno;
            if let Some(m) = self.memory {
                m.publish(s.token, &s.record);
            }
        }
    }
}
impl Drop for Collector<'_> {
    fn drop(&mut self) {
        if self
            .state
            .borrow()
            .as_ref()
            .is_some_and(|s| s.record.outcome == Outcome::Active)
        {
            self.finish(Outcome::Partial, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn delivery(n: u64) -> RawInputDeliveryV2 {
        RawInputDeliveryV2::build(4103, n, n, 4102, 7, [3; 32]).unwrap()
    }
    fn clock() -> Option<Counter> {
        static TICK: AtomicU64 = AtomicU64::new(100);
        Some(Counter {
            counter: TICK.fetch_add(10, Ordering::Relaxed),
            frequency: 24_000_000,
        })
    }
    fn absent() -> Option<Counter> {
        None
    }
    #[test]
    fn consumer_elapsed_publisher_retains_partial_and_exact_delivery_without_rewriting_other_slots()
    {
        let memory = Memory::new();
        {
            let c = Collector::new(Some(&memory), clock);
            c.begin(4102, delivery(1));
            c.mark(Point::CopyReturned);
            let result = c.measure(
                Group::Read,
                || Err::<usize, _>(13),
                |r| r.as_ref().copied().unwrap_or(0) as u64,
            );
            assert_eq!(result, Err(13));
        }
        let before = memory.snapshot().unwrap();
        let v = View::decode(&before).unwrap();
        let r = v.record(0).unwrap();
        assert_eq!(r.outcome, Outcome::Partial);
        assert_eq!(r.groups[Group::Read as usize].calls, 1);
        assert_eq!(r.groups[Group::Read as usize].bytes, 0);
        assert!(r.groups[Group::Read as usize].ticks > 0);
        assert!(!v.complete());
        {
            let c = Collector::new(Some(&memory), absent);
            c.begin(4102, delivery(2));
            c.mark(Point::CopyReturned);
            c.finish(Outcome::Aborted, 2);
        }
        let after = memory.snapshot().unwrap();
        assert_eq!(
            &before[HEADER_BYTES..HEADER_BYTES + RECORD_BYTES],
            &after[HEADER_BYTES..HEADER_BYTES + RECORD_BYTES]
        );
        let v = View::decode(&after).unwrap();
        let r = v.record(1).unwrap();
        assert_eq!(r.clock_present, 0);
        assert_eq!(r.quality, CLOCK_UNAVAILABLE);
        assert!(!r.complete());
        let token = Token {
            index: 0,
            delivery: delivery(2),
        };
        memory.publish(token, &Record::new(delivery(2)));
        let b = memory.snapshot().unwrap();
        assert_eq!(View::decode(&b).unwrap().invalid, 1);
        assert_eq!(
            &b[HEADER_BYTES..HEADER_BYTES + RECORD_BYTES],
            &before[HEADER_BYTES..HEADER_BYTES + RECORD_BYTES]
        );
    }
}
