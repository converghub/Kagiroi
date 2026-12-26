//! The process's address ranges and the Linux meaning of its memory calls
//! (stage B3). The Kernel maps, unmaps and protects exactly the range it is
//! given (`abi::linux_memory`); every address is chosen here, from a table
//! of the ranges the address space holds, and so is the program break, what
//! a hint, an mremap and an madvise mean, and which errno a call returns.
//!
//! The table is a superset of the truth: a range the libOS thinks taken
//! that is free only wastes addresses, and one it thinks free that is
//! taken is refused by the Kernel (`MAP_FIXED_NOREPLACE`: EEXIST), after
//! which the image reads the Kernel's list of its regions again. Adjacent
//! taken ranges merge; when the table is full a new range swallows the
//! smallest neighbouring gap, and a release that would split a full table
//! keeps the range taken.
//!
//! Placement keeps the Kernel's former policy (its `select_mmap_start`):
//! from the bottom of the mapping window up, from a cursor that follows the
//! last automatic placement and falls back to the lowest released address,
//! first in the primary window, then (private mappings only) in the private
//! band. A large power-of-two no-access reservation prefers its own
//! alignment. The libraries stay right above the libOS image, in branch
//! reach of its trampolines.

use abi::aarch64_private_memory as layout;
use abi::linux_memory as wire;

pub const PAGE: u64 = wire::PAGE_BYTES_V1;
pub const MMAP_BASE: u64 = wire::MMAP_BASE_V1;
pub const PRIMARY_END: u64 = wire::MMAP_PRIMARY_END_V1;
pub const BREAK_BASE: u64 = wire::BREAK_BASE_V1;
pub const BREAK_END: u64 = wire::BREAK_END_V1;

const EINVAL: i64 = abi::errno::EINVAL as i64;
const ENOMEM: i64 = abi::errno::ENOMEM as i64;
const EOPNOTSUPP: i64 = abi::errno::EOPNOTSUPP as i64;

const fn band_range(first: usize, slots: usize) -> (u64, u64) {
    let bytes = layout::SLOT_BYTES;
    (first as u64 * bytes, (first + slots) as u64 * bytes - PAGE)
}

/// The private band of each Kernel layout (`abi::aarch64_private_memory`).
pub const STANDARD_BAND: (u64, u64) = band_range(
    layout::STANDARD_FIRST_PRIVATE_SLOT,
    layout::STANDARD_PRIVATE_SLOTS,
);
pub const WIDE_BAND: (u64, u64) =
    band_range(layout::WIDE_FIRST_PRIVATE_SLOT, layout::WIDE_PRIVATE_SLOTS);

/// Which layout the Kernel has: unknown until a mapping in a private band
/// is admitted or refused (EINVAL: outside the Kernel's windows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    Unknown,
    Standard,
    Wide,
}

impl Band {
    /// The band to try: an unknown layout is tried as the wide one first.
    pub const fn range(self) -> (u64, u64) {
        match self {
            Band::Standard => STANDARD_BAND,
            Band::Unknown | Band::Wide => WIDE_BAND,
        }
    }
}

/// Space below the application's SP reserved for the redirect frame,
/// SIMD state and the unmap handler. The handler may outlive this stack.
pub const UNMAP_STACK_BYTES: usize = 16 * 1024;

/// Is any page the call could release part of the redirect's stack?
/// Misaligned and overflowing ranges cannot be unmapped.
pub fn unmaps_stack(addr: u64, len: u64, sp: u64) -> bool {
    unmap_hits(addr, len, sp.saturating_sub(UNMAP_STACK_BYTES as u64), sp)
}

/// Include the last partial page of a valid munmap, and neither neighbour.
pub fn unmap_hits(addr: u64, len: u64, lo: u64, hi: u64) -> bool {
    addr.is_multiple_of(PAGE)
        && addr < hi
        && len != 0
        && align_up(len, PAGE)
            .and_then(|n| addr.checked_add(n))
            .is_some_and(|end| end > lo)
}

/// A return frame must stay intact until the Kernel consumes it. A later
/// call by its thread or a complete same-group census proves that it can
/// be reused. The IDs here are the full numbers in the caller's namespace.
pub fn unmap_frame_free(
    owner: (u32, u32),
    group: u32,
    tid: u32,
    live: &[u32],
    total: usize,
) -> bool {
    owner == (0, 0)
        || (owner.0 == group
            && (owner.1 == tid
                || (live.len() == total && live.contains(&tid) && !live.contains(&owner.1))))
}

pub const fn align_up(value: u64, alignment: u64) -> Option<u64> {
    match value.checked_add(alignment - 1) {
        Some(v) => Some(v & !(alignment - 1)),
        None => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub start: u64,
    pub end: u64,
}

/// What a placement asks for: the page-rounded length, the hint (0: none),
/// whether the mapping is private, and whether it is a private no-access
/// reservation (which may prefer its own alignment).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub hint: u64,
    pub len: u64,
    pub private: bool,
    pub reservation: bool,
}

/// A chosen start. `auto`: not the hint (moves the cursor). `guess`: in the
/// private band of this layout, which is not known yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub start: u64,
    pub auto: bool,
    pub guess: Option<Band>,
}

/// All zero when new, so a static of it needs no initialized data.
pub struct Space<const N: usize> {
    runs: [Run; N],
    len: usize,
    /// Below `MMAP_BASE` (zero when new) reads as `MMAP_BASE`.
    cursor: u64,
    band: Band,
}

impl<const N: usize> Default for Space<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Space<N> {
    pub const fn new() -> Self {
        Self {
            runs: [Run { start: 0, end: 0 }; N],
            len: 0,
            cursor: 0,
            band: Band::Unknown,
        }
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs[..self.len]
    }

    pub const fn band(&self) -> Band {
        self.band
    }

    pub fn set_band(&mut self, band: Band) {
        self.band = band;
    }

    pub const fn cursor(&self) -> u64 {
        if self.cursor < MMAP_BASE {
            MMAP_BASE
        } else {
            self.cursor
        }
    }

    /// Forget every range below `limit` (before reading the Kernel's list
    /// of them again); the ranges above, the cursor and the layout stay.
    pub fn clear_below(&mut self, limit: u64) {
        let kept = self.runs().partition_point(|r| r.end <= limit);
        self.runs.copy_within(kept..self.len, 0);
        self.len -= kept;
        if let Some(first) = self.runs[..self.len].first_mut() {
            first.start = first.start.max(limit);
        }
    }

    /// Whether no known range meets `[start, end)`.
    pub fn free(&self, start: u64, end: u64) -> bool {
        let i = self.runs().partition_point(|r| r.end <= start);
        self.runs().get(i).is_none_or(|r| r.start >= end)
    }

    /// Mark `[start, end)` taken (never fails: a full table swallows the
    /// smaller neighbouring gap instead).
    pub fn occupy(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let i = self.runs().partition_point(|r| r.end < start);
        let j = self.runs().partition_point(|r| r.start <= end);
        if i < j {
            let merged = Run {
                start: start.min(self.runs[i].start),
                end: end.max(self.runs[j - 1].end),
            };
            self.runs[i] = merged;
            self.runs.copy_within(j..self.len, i + 1);
            self.len -= j - i - 1;
            return;
        }
        if self.len < N {
            self.runs.copy_within(i..self.len, i + 1);
            self.runs[i] = Run { start, end };
            self.len += 1;
            return;
        }
        // Full: extend the neighbour with the smaller gap over the range.
        let left = i.checked_sub(1).map(|k| (start - self.runs[k].end, k));
        let right = (i < self.len).then(|| (self.runs[i].start - end, i));
        match (left, right) {
            (Some((lg, l)), Some((rg, _))) if lg <= rg => self.runs[l].end = end,
            (Some((_, l)), None) => self.runs[l].end = end,
            (_, Some((_, r))) => self.runs[r].start = start,
            (None, None) => {}
        }
    }

    /// Mark `[start, end)` free. Whether anything was taken there; a split
    /// the full table cannot hold leaves the range taken.
    pub fn release(&mut self, start: u64, end: u64) -> bool {
        if start >= end {
            return false;
        }
        let i = self.runs().partition_point(|r| r.end <= start);
        let j = self.runs().partition_point(|r| r.start < end);
        if i >= j {
            return false;
        }
        let first = self.runs[i];
        let last = self.runs[j - 1];
        let left = (first.start < start).then_some(Run {
            start: first.start,
            end: start,
        });
        let right = (last.end > end).then_some(Run {
            start: end,
            end: last.end,
        });
        let kept = usize::from(left.is_some()) + usize::from(right.is_some());
        let new_len = self.len - (j - i) + kept;
        if new_len > N {
            return false;
        }
        let freed_from = first.start.max(start);
        self.runs.copy_within(j..self.len, i + kept);
        let mut at = i;
        for piece in [left, right].into_iter().flatten() {
            self.runs[at] = piece;
            at += 1;
        }
        self.len = new_len;
        // The Kernel's cursor fell back to the lowest released address.
        if freed_from >= MMAP_BASE {
            self.cursor = self.cursor().min(freed_from);
        }
        true
    }

    /// The lowest start at or after `from` aligned to `alignment` whose
    /// `len` bytes are free and end by `limit`.
    pub fn first_fit(&self, from: u64, len: u64, limit: u64, alignment: u64) -> Option<u64> {
        let mut at = align_up(from, alignment)?;
        let mut i = self.runs().partition_point(|r| r.end <= at);
        loop {
            let end = at.checked_add(len)?;
            if end > limit {
                return None;
            }
            match self.runs().get(i) {
                Some(run) if run.start < end => {
                    at = align_up(at.max(run.end), alignment)?;
                    i += 1;
                }
                _ => return Some(at),
            }
        }
    }

    /// Whether `[start, start + len)` lies in a window a mapping of this
    /// kind may use: `Some(None)` surely, `Some(Some(band))` if the unknown
    /// layout is `band`.
    fn window_of(&self, start: u64, len: u64, private: bool) -> Option<Option<Band>> {
        let end = start.checked_add(len)?;
        if start >= MMAP_BASE && end <= PRIMARY_END {
            return Some(None);
        }
        if !private {
            return None;
        }
        let within = |(lo, hi): (u64, u64)| start >= lo && end <= hi;
        match self.band {
            Band::Unknown if within(STANDARD_BAND) => Some(Some(Band::Standard)),
            Band::Unknown if within(WIDE_BAND) => Some(Some(Band::Wide)),
            Band::Standard if within(STANDARD_BAND) => Some(None),
            Band::Wide if within(WIDE_BAND) => Some(None),
            _ => None,
        }
    }

    pub fn place(&self, want: Want) -> Option<Spot> {
        let Want {
            hint,
            len,
            private,
            reservation,
        } = want;
        if len == 0 {
            return None;
        }
        let beyond_primary =
            private && len > PRIMARY_END - MMAP_BASE && self.band != Band::Standard;
        let arena = reservation
            && len.is_power_of_two()
            && len > PAGE
            && ((hint != 0 && hint % len == 0) || beyond_primary);
        let alignment = if arena { len } else { PAGE };
        if hint >= MMAP_BASE {
            let start = hint & !(alignment - 1);
            if let Some(guess) = self.window_of(start, len, private)
                && self.free(start, start + len)
            {
                return Some(Spot {
                    start,
                    auto: false,
                    guess,
                });
            }
        }
        if arena && let Some(spot) = self.auto(len, private, alignment) {
            return Some(spot);
        }
        self.auto(len, private, PAGE)
    }

    fn auto(&self, len: u64, private: bool, alignment: u64) -> Option<Spot> {
        let cursor = align_up(self.cursor(), PAGE)?;
        let band = self.band.range();
        let primary = (MMAP_BASE, PRIMARY_END);
        let order = if private && cursor >= band.0 {
            [band, primary]
        } else {
            [primary, band]
        };
        for (base, limit) in order {
            let in_band = base == band.0;
            if in_band && !private {
                continue;
            }
            let from = if (base..limit).contains(&cursor) {
                cursor
            } else {
                base
            };
            let found = self.first_fit(from, len, limit, alignment).or_else(|| {
                (from > base)
                    .then(|| self.first_fit(base, len, limit, alignment))
                    .flatten()
            });
            if let Some(start) = found {
                return Some(Spot {
                    start,
                    auto: true,
                    guess: (in_band && self.band == Band::Unknown).then_some(Band::Wide),
                });
            }
        }
        None
    }

    /// Record a placement the Kernel admitted at `start`.
    pub fn commit(&mut self, spot: Spot, start: u64, len: u64, want: Want) {
        let end = start.saturating_add(len);
        self.occupy(start, end);
        if let Some(band) = spot.guess
            && start == spot.start
        {
            self.band = band;
        }
        let band = self.band.range();
        let large_reservation = start >= band.0
            && self.cursor() < band.0
            && want.reservation
            && len > PRIMARY_END - MMAP_BASE;
        if spot.auto && start == spot.start && !large_reservation {
            self.cursor = end;
        }
    }
}

/// An mmap call's Linux meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapArgs {
    pub hint: u64,
    /// Page-rounded.
    pub len: u64,
    pub prot: u32,
    /// The type and the mechanism flags the Kernel keeps (no fixed bit).
    pub flags: u32,
    /// `Some(no_replace)`: the caller named the address.
    pub fixed: Option<bool>,
    pub anonymous: bool,
}

impl MapArgs {
    pub const fn shared(&self) -> bool {
        self.flags & wire::MAP_TYPE == wire::MAP_SHARED
    }

    pub const fn want(&self) -> Want {
        Want {
            hint: if self.hint >= MMAP_BASE { self.hint } else { 0 },
            len: self.len,
            private: !self.shared(),
            reservation: self.anonymous && !self.shared() && self.prot == 0,
        }
    }
}

/// Flags `MAP_SHARED_VALIDATE` admits (Linux's `LEGACY_MAP_MASK` and
/// `MAP_SYNC`, which no mapping here supports).
const VALIDATED: u32 = wire::MAP_SHARED_VALIDATE
    | wire::MAP_FIXED
    | wire::MAP_ANONYMOUS
    | wire::MAP_GROWSDOWN
    | wire::MAP_DENYWRITE
    | wire::MAP_EXECUTABLE
    | wire::MAP_LOCKED
    | wire::MAP_NORESERVE
    | wire::MAP_POPULATE
    | wire::MAP_NONBLOCK
    | wire::MAP_STACK
    | wire::MAP_HUGETLB
    | wire::MAP_FIXED_NOREPLACE;

/// Validate an mmap call as Linux does and keep what the Kernel needs.
/// `MAP_STACK`, `MAP_NORESERVE`, `MAP_GROWSDOWN`, `MAP_DENYWRITE` and the
/// other hints mean nothing here; protection bits other than read, write
/// and execute (`PROT_BTI`, `PROT_MTE`) are dropped.
pub fn map_args(addr: u64, len: u64, prot: u64, flags: u64, offset: u64) -> Result<MapArgs, i64> {
    let flags = flags as u32;
    if len == 0 {
        return Err(-EINVAL);
    }
    let len = align_up(len, PAGE).ok_or(-ENOMEM)?;
    let shared = match flags & wire::MAP_TYPE {
        wire::MAP_SHARED => true,
        wire::MAP_PRIVATE => false,
        wire::MAP_SHARED_VALIDATE => {
            if flags & !VALIDATED != 0 {
                return Err(-EOPNOTSUPP);
            }
            true
        }
        _ => return Err(-EINVAL),
    };
    let anonymous = flags & wire::MAP_ANONYMOUS != 0;
    let fixed = if flags & wire::MAP_FIXED != 0 {
        Some(false)
    } else if flags & wire::MAP_FIXED_NOREPLACE != 0 {
        Some(true)
    } else {
        None
    };
    if fixed.is_some() && (addr == 0 || addr & (PAGE - 1) != 0) {
        return Err(-EINVAL);
    }
    if fixed.is_some() && addr.checked_add(len).is_none() {
        return Err(-ENOMEM);
    }
    if !anonymous && offset & (PAGE - 1) != 0 {
        return Err(-EINVAL);
    }
    let kept =
        flags & (wire::MAP_ANONYMOUS | wire::MAP_POPULATE | wire::MAP_LOCKED | wire::MAP_HUGETLB);
    Ok(MapArgs {
        hint: if fixed.is_some() {
            addr
        } else {
            addr & !(PAGE - 1)
        },
        len,
        prot: prot as u32 & wire::PROT_MASK_V1,
        flags: kept
            | if shared {
                wire::MAP_SHARED
            } else {
                wire::MAP_PRIVATE
            },
        fixed,
        anonymous,
    })
}

/// The program break: the break the process asked for and the end of the
/// pages mapped for it (both start at `BREAK_BASE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Break {
    pub current: u64,
    pub mapped_end: u64,
}

impl Break {
    pub const fn new() -> Self {
        Self {
            current: BREAK_BASE,
            mapped_end: BREAK_BASE,
        }
    }

    /// A break kept as zeros (a static not initialized yet) is a new one.
    pub const fn or_new(self) -> Self {
        if self.current == 0 { Self::new() } else { self }
    }
}

impl Default for Break {
    fn default() -> Self {
        Self::new()
    }
}

/// What a brk call needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BreakStep {
    /// The break stays; brk returns it.
    Stay,
    /// Map `[start, end)` (private, read-write, nothing replaced).
    Map { start: u64, end: u64 },
    /// Unmap `[start, end)`.
    Unmap { start: u64, end: u64 },
    /// Within the mapped pages: only the value moves.
    Move,
}

/// brk(`request`): 0, a break below the window's start or past its end
/// leaves the break; Linux returns the break either way.
pub const fn break_step(at: Break, request: u64) -> BreakStep {
    if request < BREAK_BASE || request > BREAK_END {
        return BreakStep::Stay;
    }
    let end = (request + PAGE - 1) & !(PAGE - 1);
    if end > at.mapped_end {
        BreakStep::Map {
            start: at.mapped_end,
            end,
        }
    } else if end < at.mapped_end {
        BreakStep::Unmap {
            start: end,
            end: at.mapped_end,
        }
    } else {
        BreakStep::Move
    }
}

/// An madvise call: answered here, or the Kernel's discard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advice {
    Answer(i64),
    Discard,
}

/// The advice the libOS accepts and ignores: the hints (`MADV_NORMAL`
/// through `MADV_WILLNEED`, `MADV_FREE` and the later ones the Kernel
/// accepted). `MADV_DONTNEED` discards; anything else is EINVAL.
pub const fn advice(addr: u64, len: u64, advice: u64) -> Advice {
    if len == 0 {
        return Advice::Answer(0);
    }
    if addr & (PAGE - 1) != 0 {
        return Advice::Answer(-EINVAL);
    }
    match advice {
        wire::MADV_DONTNEED => Advice::Discard,
        0..=3 | 5 | 6 | 8..=24 => Advice::Answer(0),
        _ => Advice::Answer(-EINVAL),
    }
}

/// An mremap call's Linux meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RemapArgs {
    pub old: u64,
    pub old_len: u64,
    pub new_len: u64,
    pub may_move: bool,
    /// `MREMAP_FIXED`: the new address.
    pub to: Option<u64>,
    pub keep_old: bool,
}

impl RemapArgs {
    pub const fn old_end(&self) -> u64 {
        self.old + self.old_len
    }
}

/// Validate an mremap call (old address, old size, new size, flags, new
/// address) as the Kernel did.
pub fn remap_args(
    old: u64,
    old_size: u64,
    new_size: u64,
    flags: u64,
    new_addr: u64,
) -> Result<RemapArgs, i64> {
    let known = wire::MREMAP_MAYMOVE | wire::MREMAP_FIXED | wire::MREMAP_DONTUNMAP;
    if old == 0 || old & (PAGE - 1) != 0 || flags & !known != 0 {
        return Err(-EINVAL);
    }
    let may_move = flags & wire::MREMAP_MAYMOVE != 0;
    let fixed = flags & wire::MREMAP_FIXED != 0;
    let keep_old = flags & wire::MREMAP_DONTUNMAP != 0;
    if (keep_old || fixed) && !may_move {
        return Err(-EINVAL);
    }
    if fixed && (new_addr == 0 || new_addr & (PAGE - 1) != 0) {
        return Err(-EINVAL);
    }
    if old_size == 0 || new_size == 0 {
        return Err(-EINVAL);
    }
    let old_len = align_up(old_size, PAGE).ok_or(-EINVAL)?;
    let new_len = align_up(new_size, PAGE).ok_or(-EINVAL)?;
    old.checked_add(old_len).ok_or(-EINVAL)?;
    if keep_old && new_len != old_len {
        return Err(-EINVAL);
    }
    if fixed {
        let end = new_addr.checked_add(new_len).ok_or(-EINVAL)?;
        if end > old && old + old_len > new_addr {
            return Err(-EINVAL);
        }
    }
    Ok(RemapArgs {
        old,
        old_len,
        new_len,
        may_move,
        to: fixed.then_some(new_addr),
        keep_old,
    })
}

#[cfg(test)]
mod tests;
