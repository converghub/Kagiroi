//! Latest interaction state, never delivery/render authority or a transition log.
//! Code-defined bytes only; a paused reader rejects odd/changed revisions.
use crate::mac_graphics_gtk_surface::GtkSurfaceV1;
use core::sync::atomic::{AtomicU64, Ordering, fence};
pub const SYMBOL: &str = "KAGIROI_GTK_INTERACTION_PROGRESS_V1";
pub const BYTES: usize = 512;
pub const ACTIVE: u32 = 1;
pub const QUEUED: u32 = 2;
pub const KEY_WRITTEN: u32 = 4;
pub const CANDIDATE: u32 = 8;
pub const AFTER: u32 = 16;
pub const FLUSHED: u32 = 32;
pub const COMPLETE: u32 = 64;
pub const LOSS: u32 = 128;
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    Input = 1,
    Queue = 2,
    KeyWrite = 3,
    ChangedPixels = 4,
    SemanticRaster = 5,
    Delivery = 6,
    ReadinessUnobserved = 7,
    Frame = 8,
    Ack = 9,
    Complete = 10,
    Failed = 11,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub cycle: u32,
    pub delivered: u32,
    pub waiting: Waiting,
    pub failure: u32,
    pub flags: u32,
    pub first_key_start: u64,
    pub first_key_end: u64,
    pub first_key_written_end: u64,
    pub final_end: u64,
    pub input_digest: [u8; 32],
    pub scope: [u8; 32],
    pub latest: GtkSurfaceV1,
    pub before_commit: u64,
    pub before_revision: u64,
    pub before_pixels: [u8; 32],
    pub candidate_commit: u64,
    pub candidate_revision: u64,
    pub candidate_surface_digest: [u8; 32],
    pub after_commit: u64,
    pub after_revision: u64,
    pub raster_class: u32,
}
impl Progress {
    pub fn valid(&self) -> bool {
        (self.raster_class == 0 || self.raster_class == raster_class(&self.latest))
            && self.latest.valid()
            && (1..=12).contains(&self.cycle)
            && self.delivered <= 3
            && self.failure <= 7
            && self.flags & !255 == 0
            && self.scope != [0; 32]
            && (self.flags & ACTIVE == 0 || self.input_digest != [0; 32])
            && (self.flags & QUEUED != 0
                || [self.first_key_start, self.first_key_end, self.final_end] == [0; 3])
            && (self.flags & KEY_WRITTEN != 0) == (self.first_key_written_end != 0)
            && (self.flags & CANDIDATE != 0)
                == (self.candidate_commit != 0
                    && self.candidate_revision != 0
                    && self.candidate_surface_digest != [0; 32])
            && (self.flags & CANDIDATE != 0
                || (self.candidate_commit == 0
                    && self.candidate_revision == 0
                    && self.candidate_surface_digest == [0; 32]))
            && (self.flags & AFTER != 0) == (self.after_commit != 0 && self.after_revision != 0)
            && (self.flags & AFTER != 0 || (self.after_commit == 0 && self.after_revision == 0))
            && (self.flags & FLUSHED == 0 || self.flags & AFTER != 0)
            && (self.failure != 0) == (self.waiting == Waiting::Failed)
            && (self.flags & COMPLETE != 0) == (self.waiting == Waiting::Complete)
    }
    pub fn encode(&self, revision: u64) -> Option<[u8; BYTES]> {
        if !self.valid() || revision == 0 || revision & ((1 << 63) | 1) != 0 {
            return None;
        }
        Some(self.encode_unchecked(revision))
    }
    fn encode_unchecked(&self, revision: u64) -> [u8; BYTES] {
        let mut b = [0; BYTES];
        b[0..8].copy_from_slice(&revision.to_le_bytes());
        b[8..16].copy_from_slice(b"KGGIP001");
        b[16..18].copy_from_slice(&1u16.to_le_bytes());
        b[18..20].copy_from_slice(&(BYTES as u16).to_le_bytes());
        for (o, v) in [
            (20, self.cycle),
            (24, self.delivered),
            (28, self.waiting as u32),
            (32, self.failure),
            (36, self.flags),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (40, self.first_key_start),
            (48, self.first_key_end),
            (56, self.first_key_written_end),
            (64, self.final_end),
            (392, self.before_commit),
            (400, self.before_revision),
            (440, self.candidate_commit),
            (448, self.candidate_revision),
            (488, self.after_commit),
            (496, self.after_revision),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        b[504..508].copy_from_slice(&self.raster_class.to_le_bytes());
        b[72..104].copy_from_slice(&self.input_digest);
        b[104..136].copy_from_slice(&self.scope);
        b[136..392].copy_from_slice(&self.latest.encode());
        b[408..440].copy_from_slice(&self.before_pixels);
        b[456..488].copy_from_slice(&self.candidate_surface_digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<(u64, Self)> {
        if b.len() != BYTES
            || &b[8..16] != b"KGGIP001"
            || b[16..18] != 1u16.to_le_bytes()
            || b[18..20] != (BYTES as u16).to_le_bytes()
            || b[508..] != [0; 4]
        {
            return None;
        }
        let u = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let q = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let waiting = match u(28) {
            1 => Waiting::Input,
            2 => Waiting::Queue,
            3 => Waiting::KeyWrite,
            4 => Waiting::ChangedPixels,
            5 => Waiting::SemanticRaster,
            6 => Waiting::Delivery,
            7 => Waiting::ReadinessUnobserved,
            8 => Waiting::Frame,
            9 => Waiting::Ack,
            10 => Waiting::Complete,
            11 => Waiting::Failed,
            _ => return None,
        };
        let v = Self {
            cycle: u(20),
            delivered: u(24),
            waiting,
            failure: u(32),
            flags: u(36),
            first_key_start: q(40),
            first_key_end: q(48),
            first_key_written_end: q(56),
            final_end: q(64),
            input_digest: b[72..104].try_into().ok()?,
            scope: b[104..136].try_into().ok()?,
            latest: GtkSurfaceV1::decode(&b[136..392])?,
            before_commit: q(392),
            before_revision: q(400),
            before_pixels: b[408..440].try_into().ok()?,
            candidate_commit: q(440),
            candidate_revision: q(448),
            candidate_surface_digest: b[456..488].try_into().ok()?,
            after_commit: q(488),
            after_revision: q(496),
            raster_class: u(504),
        };
        (v.encode(q(0))?.as_slice() == b).then_some((q(0), v))
    }
}
#[repr(C, align(64))]
pub struct Memory {
    words: [AtomicU64; BYTES / 8],
}
impl Memory {
    pub const fn new() -> Self {
        Self {
            words: [const { AtomicU64::new(0) }; BYTES / 8],
        }
    }
    /// Single producer under the existing Wayland owner; never waits for a reader.
    pub fn publish(&self, value: &Progress) -> bool {
        let old = self.words[0].load(Ordering::Acquire);
        let Some(next) = old
            .checked_add(2)
            .filter(|next| old & ((1 << 63) | 1) == 0 && *next < 1 << 63)
        else {
            self.words[0].fetch_or(1 << 63, Ordering::AcqRel);
            return false;
        };
        let b = value.encode_unchecked(next);
        if self.words[0]
            .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.words[0].fetch_or(1 << 63, Ordering::AcqRel);
            return false;
        }
        // Seqlock writer: the odd revision is ordered before every body store.
        fence(Ordering::Release);
        for (w, bytes) in self.words[1..].iter().zip(b[8..].chunks_exact(8)) {
            w.store(
                u64::from_le_bytes(bytes.try_into().unwrap()),
                Ordering::Relaxed,
            );
        }
        self.words[0]
            .compare_exchange(old + 1, next, Ordering::Release, Ordering::Relaxed)
            .is_ok()
    }
}
impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}
const _: () = assert!(core::mem::size_of::<Memory>() == BYTES);

/// Existing exact semantic classifier only. No pixel read/hash or second oracle.
pub fn raster_class(surface: &GtkSurfaceV1) -> u32 {
    use crate::mac_graphics_gtk_search_state::{StateV1, classify};
    match classify(surface) {
        Some(StateV1::SearchA) => 1,
        Some(StateV1::Empty) => 2,
        None => 3,
    }
}

/// A bounded history for two consecutive cycles. The existing latest-state
/// object above remains a separate live diagnostic, never a history fallback.
///
/// `Profile::Warm` is the original V1 object for cycles 2 and 3; its bytes and
/// meaning are unchanged. `Profile::Cycle1` is an additive diagnostic object
/// for cycles 1 and 2 with its own symbol and magic, so neither decoder can
/// read the other object as its own.
pub mod commit_history {
    use super::GtkSurfaceV1;
    use core::sync::atomic::{AtomicU64, Ordering, fence};

    pub const SYMBOL: &str = "KAGIROI_GTK_COMMIT_HISTORY_V1";
    pub const SYMBOL_CYCLE1: &str = "KAGIROI_GTK_COMMIT_HISTORY_CYCLE1_V1";
    pub const VERSION: u16 = 1;
    pub const ALIGN: usize = 64;
    pub const HEADER_BYTES: usize = 512;
    pub const RECORD_BYTES: usize = 128;
    pub const PER_CYCLE: usize = 32;
    pub const CAPACITY: usize = PER_CYCLE * 2;
    pub const BYTES: usize = HEADER_BYTES + RECORD_BYTES * CAPACITY;
    pub const ENTRY_CLOCK: u32 = 1;
    pub const OWNED: u32 = 2;
    pub const OWNED_CLOCK: u32 = 4;
    pub const RETURNED: u32 = 8;
    pub const RETURN_CLOCK: u32 = 16;
    pub const CLASSIFIED: u32 = 32;
    const BOUND: u32 = 1;
    /// Header offset of the profile marker. V1 keeps zero here.
    const PROFILE_AT: usize = 452;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Profile {
        /// Original V1: cycles 2 and 3.
        Warm,
        /// Additive diagnostic: cycles 1 and 2.
        Cycle1,
    }
    impl Profile {
        pub const fn first_cycle(self) -> u32 {
            match self {
                Self::Warm => 2,
                Self::Cycle1 => 1,
            }
        }
        pub const fn cycles(self) -> [u32; 2] {
            [self.first_cycle(), self.first_cycle() + 1]
        }
        pub const fn symbol(self) -> &'static str {
            match self {
                Self::Warm => SYMBOL,
                Self::Cycle1 => SYMBOL_CYCLE1,
            }
        }
        const fn magic(self) -> [u8; 8] {
            match self {
                Self::Warm => *b"KGGCH001",
                Self::Cycle1 => *b"KGGCH101",
            }
        }
        const fn marker(self) -> u32 {
            match self {
                Self::Warm => 0,
                Self::Cycle1 => 1,
            }
        }
        fn from_header(b: &[u8]) -> Option<Self> {
            [Self::Warm, Self::Cycle1].into_iter().find(|profile| {
                b[8..16] == profile.magic() && read_u32_le(b, PROFILE_AT) == profile.marker()
            })
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Binding {
        pub scope: [u8; 32],
        pub run_scope: [u8; 32],
        pub source: GtkSurfaceV1,
    }
    impl Binding {
        pub fn valid(&self) -> bool {
            self.scope != [0; 32] && self.run_scope != [0; 32] && self.source.valid()
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Record {
        pub ordinal: u64,
        pub cycle: u32,
        pub flags: u32,
        pub entry_ms: u64,
        pub owned_ms: u64,
        pub returned_ms: u64,
        /// The original service argument, not the physical-counter clock.
        pub service_now_ms: u64,
        pub commit: u64,
        pub revision: u64,
        pub buffer: u32,
        /// 0=NotClassified, 1=SearchA, 2=Empty, 3=unrecognized raster.
        pub raster_class: u32,
        pub pixels: [u8; 32],
        /// 0=NotClassified, 1=classified but not accepted, 2=semantic accepted.
        pub decision: u32,
        /// Existing Run error code, 0 when none was returned.
        pub error: u32,
    }
    impl Record {
        pub fn valid(&self) -> bool {
            self.ordinal != 0
                && (1..=3).contains(&self.cycle)
                && self.flags & !63 == 0
                && self.error <= 7
                && (self.error == 0 || (self.flags & RETURNED != 0 && self.flags & CLASSIFIED == 0))
                && (self.flags & ENTRY_CLOCK != 0 || self.entry_ms == 0)
                && (self.flags & OWNED_CLOCK == 0 || self.flags & OWNED != 0)
                && (self.flags & OWNED_CLOCK != 0 || self.owned_ms == 0)
                && (self.flags & RETURN_CLOCK == 0 || self.flags & RETURNED != 0)
                && (self.flags & RETURN_CLOCK != 0 || self.returned_ms == 0)
                && if self.flags & OWNED != 0 {
                    self.commit != 0
                        && self.revision != 0
                        && self.buffer != 0
                        && self.pixels != [0; 32]
                } else {
                    self.commit == 0
                        && self.revision == 0
                        && self.buffer == 0
                        && self.pixels == [0; 32]
                        && self.flags & CLASSIFIED == 0
                }
                && if self.flags & CLASSIFIED != 0 {
                    (1..=3).contains(&self.raster_class)
                        && (1..=2).contains(&self.decision)
                        && (self.decision == 2)
                            == (self.raster_class == if self.cycle % 2 == 0 { 2 } else { 1 })
                } else {
                    self.raster_class == 0 && self.decision == 0
                }
                && (self.flags & (ENTRY_CLOCK | OWNED_CLOCK) != ENTRY_CLOCK | OWNED_CLOCK
                    || self.entry_ms <= self.owned_ms)
                && (self.flags & (ENTRY_CLOCK | RETURN_CLOCK) != ENTRY_CLOCK | RETURN_CLOCK
                    || self.entry_ms <= self.returned_ms)
                && (self.flags & (OWNED_CLOCK | RETURN_CLOCK) != OWNED_CLOCK | RETURN_CLOCK
                    || self.owned_ms <= self.returned_ms)
        }
        fn encode(self, publication: u64) -> [u8; RECORD_BYTES] {
            let mut b = [0; RECORD_BYTES];
            for (at, v) in [
                (0, publication),
                (8, self.ordinal),
                (24, self.entry_ms),
                (32, self.owned_ms),
                (40, self.returned_ms),
                (48, self.service_now_ms),
                (56, self.commit),
                (64, self.revision),
            ] {
                put64(&mut b, at, v);
            }
            for (at, v) in [
                (16, self.cycle),
                (20, self.flags),
                (72, self.buffer),
                (76, self.raster_class),
                (112, self.decision),
                (116, self.error),
            ] {
                put32(&mut b, at, v);
            }
            b[80..112].copy_from_slice(&self.pixels);
            b
        }
        fn decode(b: &[u8]) -> Option<Self> {
            if b.len() != RECORD_BYTES || !matches!(read_u64_le(b, 0), 2 | 4) || b[120..] != [0; 8]
            {
                return None;
            }
            let r = Self {
                ordinal: read_u64_le(b, 8),
                cycle: read_u32_le(b, 16),
                flags: read_u32_le(b, 20),
                entry_ms: read_u64_le(b, 24),
                owned_ms: read_u64_le(b, 32),
                returned_ms: read_u64_le(b, 40),
                service_now_ms: read_u64_le(b, 48),
                commit: read_u64_le(b, 56),
                revision: read_u64_le(b, 64),
                buffer: read_u32_le(b, 72),
                raster_class: read_u32_le(b, 76),
                pixels: b[80..112].try_into().ok()?,
                decision: read_u32_le(b, 112),
                error: read_u32_le(b, 116),
            };
            (r.valid()
                && (read_u64_le(b, 0) == 4) == (r.flags & RETURNED != 0)
                && (read_u64_le(b, 0) != 2 || r.flags & !ENTRY_CLOCK == 0))
                .then_some(r)
        }
    }

    /// A diagnostic locator, not execution authority. Its constructor is private.
    pub struct Token {
        publisher_address: usize,
        binding: Binding,
        input: [u8; 32],
        index: usize,
        initial: Record,
        prior_commit: u64,
    }
    impl Token {
        pub fn initial(&self) -> Record {
            self.initial
        }
        pub fn matches(&self, source: &GtkSurfaceV1) -> bool {
            self.binding.source.same_source(source) && source.commit_sequence > self.prior_commit
        }
    }

    pub struct Observation {
        pub profile: Profile,
        pub binding: Binding,
        pub counts: [u32; 2],
        pub attempts: u64,
        pub overflow: u64,
        pub loss: u64,
        pub inputs: [[u8; 32]; 2],
        pub records: [Option<Record>; CAPACITY],
    }
    impl Observation {
        pub fn complete(&self) -> bool {
            self.counts.iter().all(|n| *n != 0)
                && self.overflow == 0
                && self.loss == 0
                && self.records.iter().flatten().all(|r| {
                    r.error == 0
                        && r.flags
                            & (ENTRY_CLOCK
                                | OWNED
                                | OWNED_CLOCK
                                | RETURNED
                                | RETURN_CLOCK
                                | CLASSIFIED)
                            == ENTRY_CLOCK
                                | OWNED
                                | OWNED_CLOCK
                                | RETURNED
                                | RETURN_CLOCK
                                | CLASSIFIED
                })
        }
    }

    pub fn decode(b: &[u8]) -> Option<(u64, Observation)> {
        if b.len() != BYTES {
            return None;
        }
        let profile = Profile::from_header(b)?;
        let initial = initial_header(profile);
        if b[8..32] != initial[8..32]
            || read_u32_le(b, 32) != BOUND
            || b[448..HEADER_BYTES] != initial[448..HEADER_BYTES]
        {
            return None;
        }
        let revision = read_u64_le(b, 0);
        if revision == 0 || revision & 1 != 0 {
            return None;
        }
        let binding = Binding {
            scope: b[64..96].try_into().ok()?,
            run_scope: b[352..384].try_into().ok()?,
            source: GtkSurfaceV1::decode(&b[96..352])?,
        };
        if !binding.valid() {
            return None;
        }
        let counts = [
            u16::from_le_bytes(b[36..38].try_into().ok()?) as u32,
            u16::from_le_bytes(b[38..40].try_into().ok()?) as u32,
        ];
        let inputs = [b[384..416].try_into().ok()?, b[416..448].try_into().ok()?];
        let mut records = [None; CAPACITY];
        let attempts = read_u64_le(b, 40);
        let overflow = read_u64_le(b, 48);
        if u64::from(counts[0])
            .checked_add(u64::from(counts[1]))?
            .checked_add(overflow)?
            != attempts
            || read_u64_le(b, 56) & !1 != 0
        {
            return None;
        }
        for cycle in 0..2 {
            if counts[cycle] as usize > PER_CYCLE
                || (counts[cycle] == 0) != (inputs[cycle] == [0; 32])
            {
                return None;
            }
            let mut previous = 0;
            for local in 0..PER_CYCLE {
                let i = cycle * PER_CYCLE + local;
                let row =
                    &b[HEADER_BYTES + i * RECORD_BYTES..HEADER_BYTES + (i + 1) * RECORD_BYTES];
                if local < counts[cycle] as usize {
                    let r = Record::decode(row)?;
                    if r.cycle != cycle as u32 + profile.first_cycle()
                        || r.ordinal <= previous
                        || r.ordinal > attempts
                    {
                        return None;
                    }
                    previous = r.ordinal;
                    records[i] = Some(r);
                } else if row.iter().any(|v| *v != 0) {
                    return None;
                }
            }
        }
        if records.iter().flatten().enumerate().any(|(i, a)| {
            records
                .iter()
                .flatten()
                .skip(i + 1)
                .any(|b| a.ordinal == b.ordinal)
        }) {
            return None;
        }
        Some((
            revision,
            Observation {
                profile,
                binding,
                counts,
                attempts,
                overflow,
                loss: read_u64_le(b, 56),
                inputs,
                records,
            },
        ))
    }

    #[repr(C, align(64))]
    pub struct Memory {
        words: [AtomicU64; BYTES / 8],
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
        /// The original V1 object (cycles 2 and 3).
        pub const fn new() -> Self {
            Self::with_profile(Profile::Warm)
        }
        /// The additive cycle 1/2 diagnostic object.
        pub const fn new_cycle1() -> Self {
            Self::with_profile(Profile::Cycle1)
        }
        const fn with_profile(profile: Profile) -> Self {
            let mut words = [const { AtomicU64::new(0) }; BYTES / 8];
            words[1] = AtomicU64::new(u64::from_le_bytes(profile.magic()));
            words[2] = AtomicU64::new(
                VERSION as u64 | ((HEADER_BYTES as u64) << 16) | ((BYTES as u64) << 32),
            );
            words[3] = AtomicU64::new(
                RECORD_BYTES as u64
                    | ((CAPACITY as u64) << 16)
                    | ((PER_CYCLE as u64) << 32)
                    | (12u64 << 48),
            );
            words[56] = AtomicU64::new(2 | ((profile.marker() as u64) << 32));
            Self { words }
        }
        pub fn profile(&self) -> Option<Profile> {
            Profile::from_header(&self.bytes::<HEADER_BYTES>(0))
        }
        fn lose(&self) {
            self.words[7].fetch_or(1, Ordering::Relaxed);
        }
        pub fn note_loss(&self) {
            self.lose();
        }
        fn writer(&self) -> Option<Writer<'_>> {
            let old = self.words[0].load(Ordering::Acquire);
            let Some(next) = old.checked_add(2).filter(|_| old & 1 == 0) else {
                self.lose();
                return None;
            };
            if self.words[0]
                .compare_exchange(old, old + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                self.lose();
                return None;
            }
            // Seqlock writer: the odd revision is ordered before every body store.
            fence(Ordering::Release);
            Some(Writer { memory: self, next })
        }
        fn bytes<const N: usize>(&self, offset: usize) -> [u8; N] {
            let mut b = [0; N];
            for (dst, w) in b.chunks_exact_mut(8).zip(self.words[offset / 8..].iter()) {
                dst.copy_from_slice(&w.load(Ordering::Relaxed).to_le_bytes());
            }
            b
        }
        fn store(&self, offset: usize, bytes: &[u8]) {
            for (word, b) in self.words[offset / 8..].iter().zip(bytes.chunks_exact(8)) {
                word.store(u64::from_le_bytes(b.try_into().unwrap()), Ordering::Relaxed);
            }
        }
        fn bound(&self, binding: &Binding) -> bool {
            let b = self.bytes::<HEADER_BYTES>(0);
            read_u32_le(&b, 32) == BOUND
                && b[64..96] == binding.scope
                && b[96..352] == binding.source.encode()
                && b[352..384] == binding.run_scope
        }
        pub fn bind(&self, binding: Binding) -> bool {
            let Some(_writer) = self.writer() else {
                return false;
            };
            if !binding.valid() {
                self.lose();
                return false;
            }
            if self.words[4].load(Ordering::Relaxed) != 0 {
                let same = self.bound(&binding);
                if !same {
                    self.lose();
                }
                return same;
            }
            self.store(64, &binding.scope);
            self.store(96, &binding.source.encode());
            self.store(352, &binding.run_scope);
            self.words[4].store(BOUND as u64, Ordering::Relaxed);
            true
        }
        pub fn begin(
            &self,
            binding: Binding,
            input: [u8; 32],
            cycle: u32,
            prior_commit: u64,
            entry_ms: Option<u64>,
            service_now_ms: u64,
        ) -> Option<Token> {
            let bin = capture_cycle_index(self.profile()?, cycle)?;
            let _writer = self.writer()?;
            if !self.bound(&binding) || input == [0; 32] {
                self.lose();
                return None;
            }
            let mut head = self.bytes::<HEADER_BYTES>(0);
            let input_at = 384 + bin * 32;
            if head[input_at..input_at + 32] != [0; 32] && head[input_at..input_at + 32] != input {
                self.lose();
                return None;
            }
            let Some(ordinal) = read_u64_le(&head, 40).checked_add(1) else {
                self.lose();
                return None;
            };
            let count_at = 36 + bin * 2;
            let count =
                u16::from_le_bytes(head[count_at..count_at + 2].try_into().unwrap()) as usize;
            put64(&mut head, 40, ordinal);
            if count == PER_CYCLE {
                let Some(overflow) = read_u64_le(&head, 48).checked_add(1) else {
                    self.lose();
                    return None;
                };
                put64(&mut head, 48, overflow);
                self.store(32, &head[32..56]);
                return None;
            }
            let initial = Record {
                ordinal,
                cycle,
                flags: if entry_ms.is_some() { ENTRY_CLOCK } else { 0 },
                entry_ms: entry_ms.unwrap_or(0),
                owned_ms: 0,
                returned_ms: 0,
                service_now_ms,
                commit: 0,
                revision: 0,
                buffer: 0,
                raster_class: 0,
                pixels: [0; 32],
                decision: 0,
                error: 0,
            };
            let index = bin * PER_CYCLE + count;
            self.store(HEADER_BYTES + index * RECORD_BYTES, &initial.encode(2));
            head[count_at..count_at + 2].copy_from_slice(&((count + 1) as u16).to_le_bytes());
            head[input_at..input_at + 32].copy_from_slice(&input);
            self.store(32, &head[32..56]);
            self.store(input_at, &input);
            Some(Token {
                publisher_address: self as *const Self as usize,
                binding,
                input,
                index,
                initial,
                prior_commit,
            })
        }
        pub fn finish(&self, token: Token, record: Record, owned: Option<GtkSurfaceV1>) -> bool {
            let Some(_writer) = self.writer() else {
                return false;
            };
            let at = HEADER_BYTES + token.index * RECORD_BYTES;
            let Some(bin) = self
                .profile()
                .and_then(|profile| capture_cycle_index(profile, token.initial.cycle))
            else {
                self.lose();
                return false;
            };
            let input_at = 384 + bin * 32;
            if token.publisher_address != self as *const Self as usize
                || !self.bound(&token.binding)
                || self.bytes::<32>(input_at) != token.input
                || self.bytes::<RECORD_BYTES>(at) != token.initial.encode(2)
                || record.ordinal != token.initial.ordinal
                || record.cycle != token.initial.cycle
                || record.entry_ms != token.initial.entry_ms
                || record.service_now_ms != token.initial.service_now_ms
                || record.flags & ENTRY_CLOCK != token.initial.flags
                || record.flags & RETURNED == 0
                || !record.valid()
                || match owned {
                    Some(source) => {
                        record.flags & OWNED == 0
                            || !source.valid()
                            || !token.matches(&source)
                            || record.commit != source.commit_sequence
                            || record.revision != source.owned_revision
                            || record.buffer != source.buffer_id
                            || record.pixels != source.pixels_bgra_digest
                    }
                    None => record.flags & OWNED != 0,
                }
            {
                self.lose();
                return false;
            }
            self.store(at, &record.encode(4));
            true
        }
        pub fn snapshot(&self) -> Option<[u8; BYTES]> {
            let revision = self.words[0].load(Ordering::Acquire);
            if revision & 1 != 0 {
                return None;
            }
            let b = self.bytes::<BYTES>(0);
            fence(Ordering::Acquire);
            (self.words[0].load(Ordering::Acquire) == revision && read_u64_le(&b, 0) == revision)
                .then_some(b)
        }
    }
    impl Default for Memory {
        fn default() -> Self {
            Self::new()
        }
    }
    const _: () = assert!(
        core::mem::size_of::<Memory>() == BYTES && core::mem::align_of::<Memory>() == ALIGN
    );
    fn initial_header(profile: Profile) -> [u8; HEADER_BYTES] {
        let mut b = [0; HEADER_BYTES];
        b[8..16].copy_from_slice(&profile.magic());
        b[16..18].copy_from_slice(&VERSION.to_le_bytes());
        b[18..20].copy_from_slice(&(HEADER_BYTES as u16).to_le_bytes());
        put32(&mut b, 20, BYTES as u32);
        b[24..26].copy_from_slice(&(RECORD_BYTES as u16).to_le_bytes());
        b[26..28].copy_from_slice(&(CAPACITY as u16).to_le_bytes());
        b[28..30].copy_from_slice(&(PER_CYCLE as u16).to_le_bytes());
        b[30..32].copy_from_slice(&12u16.to_le_bytes());
        put32(&mut b, 448, 2);
        put32(&mut b, PROFILE_AT, profile.marker());
        b
    }
    fn capture_cycle_index(profile: Profile, cycle: u32) -> Option<usize> {
        let index = cycle.checked_sub(profile.first_cycle())? as usize;
        (index < 2).then_some(index)
    }
    fn read_u64_le(b: &[u8], at: usize) -> u64 {
        u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
    }
    fn read_u32_le(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }
    fn put64(b: &mut [u8], at: usize, v: u64) {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
}
