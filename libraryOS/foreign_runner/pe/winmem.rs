//! Win64 virtual memory inside the PE interpreter. No guest address is a
//! pointer into the hosting process. A reservation owns the whole interval,
//! including decommitted pages. Only data pages allocated here can change.
use super::*;

pub(super) const NAMES: &[&str] = &[
    "VirtualAlloc",
    "VirtualFree",
    "VirtualProtect",
    "VirtualQuery",
];
pub(super) const SHARED: u64 = 0x7ffe_0000;
pub(super) const ALIGN: u64 = 65536;
const NOACCESS: u32 = 1;
const RO: u32 = 2;
const RW: u32 = 4;
const COMMIT: u32 = 0x1000;
const RESERVE: u32 = 0x2000;
const DECOMMIT: u32 = 0x4000;
const RELEASE: u32 = 0x8000;
const FREE: u32 = 0x10000;
const PRIVATE: u32 = 0x20000;
const TOP_DOWN: u32 = 0x100000;
const IMAGE: u32 = 0x1000000;
const INVALID_ADDRESS: u32 = 487;
const INVALID_PARAMETER: u32 = 87;
const NO_MEMORY: u32 = 8;
const UNSUPPORTED: u32 = 50;
const MAX_SPAN: u64 = 128 << 20;
type Win<T> = std::result::Result<T, u32>;

#[derive(Clone, Copy, Debug)]
struct Span {
    start: u64,
    end: u64,
    base: u64,
    initial: u32,
    state: u32,
    access: u32,
    kind: u32,
}

impl Span {
    fn encode(self) -> [u8; 48] {
        let mut data = [0; 48];
        data[..8].copy_from_slice(&self.start.to_le_bytes());
        data[8..16].copy_from_slice(&self.base.to_le_bytes());
        data[16..20].copy_from_slice(&self.initial.to_le_bytes());
        data[24..32].copy_from_slice(&(self.end - self.start).to_le_bytes());
        data[32..36].copy_from_slice(&self.state.to_le_bytes());
        data[36..40].copy_from_slice(&self.access.to_le_bytes());
        data[40..44].copy_from_slice(&self.kind.to_le_bytes());
        data
    }
}

#[derive(Default)]
enum Page {
    #[default]
    Reserved,
    Writable,
    Inaccessible(Option<Box<[u8]>>),
}

impl Page {
    fn access(&self) -> u32 {
        match self {
            Self::Reserved => 0,
            Self::Writable => RW,
            Self::Inaccessible(_) => NOACCESS,
        }
    }
}

struct Block {
    end: u64,
    initial: u32,
    pages: Vec<Page>,
}

// Track adapter mapping boundaries separately from VirtualQuery regions.
// Group adjacent committed pages so an ordinary multi-MiB allocation does
// not exhaust the CPU's 1024 region limit. Cap the cost of a partial split.
#[derive(Default)]
struct Backing {
    maps: BTreeMap<u64, u64>,
    poisoned: bool,
}
impl Backing {
    const CHUNK: u64 = 1 << 20;
    fn commit(&mut self, start: u64, pages: &[Page]) -> Win<()> {
        let mut added = Vec::new();
        let mut i = 0;
        while i < pages.len() {
            if pages[i].access() == RW {
                i += 1;
                continue;
            }
            let index = i;
            while i < pages.len()
                && pages[i].access() != RW
                && (i - index) as u64 * PAGE < Self::CHUNK
            {
                i += 1;
            }
            let lo = start + index as u64 * PAGE;
            let hi = start + i as u64 * PAGE;
            if !reserve(lo, hi - lo) {
                for (base, end) in added {
                    self.poisoned |= !cpu::release_data(base, (end - base) as usize);
                }
                return Err(NO_MEMORY);
            }
            added.push((lo, hi));
        }
        self.maps.extend(added);
        Ok(())
    }

    fn discard(&mut self, start: u64, end: u64) -> Win<()> {
        let targets: Vec<_> = self
            .maps
            .range(..end)
            .filter(|(_, hi)| **hi > start)
            .map(|(&lo, &hi)| (lo, hi))
            .collect();
        let mut changed = false;
        for (lo, hi) in targets {
            let mut parts = Vec::new();
            // Only the two edges can have survivors. A split into two
            // pieces is possible only when this is the sole affected map.
            for (a, b) in [(lo, start), (end, hi)] {
                if a >= b {
                    continue;
                }
                let mut bytes = vec![0; (b - a) as usize];
                if !cpu::read(a, &mut bytes) {
                    self.poisoned = true;
                    return Err(INVALID_ADDRESS);
                }
                parts.push((a, b, bytes));
            }
            let mut middle = Vec::new();
            if parts.len() == 2 {
                middle.resize((end - start) as usize, 0);
                if !cpu::read(start, &mut middle) {
                    self.poisoned = true;
                    return Err(INVALID_ADDRESS);
                }
            }
            if !cpu::release_data(lo, (hi - lo) as usize) {
                self.poisoned = true;
                return Err(INVALID_ADDRESS);
            }
            for (i, (a, b, data)) in parts.iter().enumerate() {
                if !reserve(*a, b - a) {
                    for &(x, y, _) in &parts[..i] {
                        self.poisoned |= !cpu::release_data(x, (y - x) as usize);
                    }
                    // A split can hit the adapter map limit. Reconstruct
                    // the original mapping, including the requested hole.
                    self.poisoned |= changed || parts.len() != 2 || !reserve(lo, hi - lo);
                    if !self.poisoned {
                        self.poisoned |= !cpu::write(start, &middle);
                        for (addr, _, buf) in &parts {
                            self.poisoned |= !cpu::write(*addr, buf);
                        }
                    }
                    return Err(NO_MEMORY);
                }
                if !cpu::write(*a, data) {
                    self.poisoned = true;
                    return Err(INVALID_ADDRESS);
                }
            }
            self.maps.remove(&lo);
            for (a, b, _) in parts {
                self.maps.insert(a, b);
            }
            changed = true;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Space {
    fixed: BTreeMap<u64, Span>,
    blocks: BTreeMap<u64, Block>,
    reserved: u64,
    hidden: u64,
    work: u64,
    backing: Backing,
}

fn rounded(address: u64, size: u64, align: u64) -> Win<(u64, u64)> {
    if size == 0 {
        return Err(INVALID_PARAMETER);
    }
    let end = address
        .checked_add(size)
        .and_then(|v| v.checked_add(PAGE - 1))
        .filter(|v| *v < CALLS + PAGE)
        .ok_or(INVALID_ADDRESS)?
        & !(PAGE - 1);
    Ok((address & !(align - 1), end))
}

impl Space {
    pub(super) fn budget(&self) -> (u64, u64) {
        let (total, free) = cpu::memory_budget();
        (total as u64, (free as u64).saturating_sub(self.hidden))
    }
    pub(super) fn available_virtual(&self) -> u64 {
        let mapped: u64 = self.fixed.values().map(|s| s.end - s.start).sum();
        (CALLS - ALIGN).saturating_sub(self.reserved + mapped)
    }
    pub(super) fn fixed(&mut self, start: u64, end: u64, access: u32) {
        self.fixed.insert(
            start,
            Span {
                start,
                end,
                base: start,
                initial: access,
                state: COMMIT,
                access,
                kind: PRIVATE,
            },
        );
    }
    pub(super) fn reserve_heap(&mut self, start: u64) {
        self.fixed.insert(
            start,
            Span {
                start,
                end: start + crt_heap::CAPACITY,
                base: start,
                initial: RW,
                state: RESERVE,
                access: 0,
                kind: PRIVATE,
            },
        );
    }
    pub(super) fn commit_heap(&mut self, start: u64) -> bool {
        let Some(span) = self.fixed.get_mut(&start) else {
            return false;
        };
        if span.state == COMMIT {
            return true;
        }
        let bytes = span.end - start;
        if (cpu::memory_budget().1 as u64) < self.hidden + bytes || !reserve(start, bytes) {
            return false;
        }
        span.access = RW;
        span.state = COMMIT;
        true
    }
    pub(super) fn image(
        &mut self,
        base: u64,
        span: u64,
        sections: impl Iterator<Item = (u64, u64, u32)>,
    ) {
        let mut cursor = base;
        let mut put = |start, end, access| {
            let entry = Span {
                start,
                end,
                base,
                initial: 0x80,
                state: if access == 0 { RESERVE } else { COMMIT },
                access,
                kind: IMAGE,
            };
            if let Some((_, prev)) = self.fixed.range_mut(..start).next_back()
                && prev.base == base
                && prev.access == access
                && prev.end == start
            {
                prev.end = end;
            } else {
                self.fixed.insert(start, entry);
            }
        };
        for (start, end, access) in sections {
            if cursor < start {
                put(cursor, start, 0);
            }
            put(
                start,
                end,
                match access {
                    1 => RO,
                    3 => RW,
                    5 => 0x20,
                    _ => NOACCESS,
                },
            );
            cursor = end;
        }
        if cursor < base + span {
            put(cursor, base + span, 0);
        }
    }

    fn interval(&self, at: u64) -> Win<Span> {
        let at = at & !(PAGE - 1);
        if at >= CALLS {
            return Err(INVALID_PARAMETER);
        }
        if let Some((_, s)) = self
            .fixed
            .range(..=at)
            .next_back()
            .filter(|(_, s)| s.end > at)
        {
            return Ok(Span { start: at, ..*s });
        }
        if let Some((&base, b)) = self
            .blocks
            .range(..=at)
            .next_back()
            .filter(|(_, b)| b.end > at)
        {
            let i = ((at - base) / PAGE) as usize;
            let access = b.pages[i].access();
            let len = b.pages[i..]
                .iter()
                .take_while(|p| p.access() == access)
                .count();
            return Ok(Span {
                start: at,
                end: at + len as u64 * PAGE,
                base,
                initial: b.initial,
                state: if access == 0 { RESERVE } else { COMMIT },
                access,
                kind: PRIVATE,
            });
        }
        let end = self
            .fixed
            .range(at..)
            .next()
            .map_or(CALLS, |(&a, _)| a)
            .min(self.blocks.range(at..).next().map_or(CALLS, |(&a, _)| a));
        Ok(Span {
            start: at,
            end,
            base: 0,
            initial: 0,
            state: FREE,
            access: 0,
            kind: 0,
        })
    }

    fn choose(&self, len: u64, top: bool) -> Win<u64> {
        let mut at = if top {
            (CALLS - len) & !(ALIGN - 1)
        } else {
            ALIGN
        };
        loop {
            if at < ALIGN || at + len > CALLS {
                return Err(NO_MEMORY);
            }
            let span = self
                .fixed
                .range(..at + len)
                .next_back()
                .map(|(_, s)| (s.start, s.end))
                .filter(|&(_, e)| e > at)
                .or_else(|| {
                    self.blocks
                        .range(..at + len)
                        .next_back()
                        .map(|(&s, b)| (s, b.end))
                        .filter(|&(_, e)| e > at)
                });
            let Some((s, e)) = span else { return Ok(at) };
            at = if top {
                s.checked_sub(len).ok_or(NO_MEMORY)? & !(ALIGN - 1)
            } else {
                (e + ALIGN - 1) & !(ALIGN - 1)
            };
        }
    }

    fn allocate(&mut self, addr: u64, size: u64, flags: u32, access: u32) -> Win<u64> {
        if flags & (COMMIT | RESERVE) == 0 || flags & !(RESERVE | COMMIT | TOP_DOWN) != 0 {
            return Err(INVALID_PARAMETER);
        }
        if !matches!(access, RW | NOACCESS) {
            return Err(UNSUPPORTED);
        }
        let reserve_new = addr == 0 || flags & RESERVE != 0;
        let (mut start, mut end) = rounded(addr, size, if reserve_new { ALIGN } else { PAGE })?;
        let len = end - start;
        if len > MAX_SPAN {
            return Err(NO_MEMORY);
        }
        if addr == 0 {
            start = self.choose(len, flags & TOP_DOWN != 0)?;
            end = start + len;
        }
        if reserve_new {
            let s = self.interval(start)?;
            if start < ALIGN || s.state != FREE || s.end < end {
                return Err(INVALID_ADDRESS);
            }
            if self.reserved + len > MAX_SPAN || self.blocks.len() >= 1024 {
                return Err(NO_MEMORY);
            }
            self.blocks.insert(
                start,
                Block {
                    end,
                    initial: access,
                    pages: (0..len / PAGE).map(|_| Page::Reserved).collect(),
                },
            );
            self.reserved += len;
        }
        if flags & COMMIT != 0
            && let Err(code) = self.change(start, end, access, false)
        {
            if reserve_new {
                self.blocks.remove(&start);
                self.reserved -= len;
            }
            return Err(code);
        }
        Ok(start)
    }

    // Make inaccessible bytes genuinely absent from the CPU's address space.
    // The CPU
    // cannot undo a read-only or executable seal; never emulate it with RW.
    fn change(&mut self, start: u64, end: u64, to: u32, protect: bool) -> Win<u32> {
        if end <= start || start % PAGE != 0 || end % PAGE != 0 || (protect && to == 0) {
            return Err(INVALID_PARAMETER);
        }
        if !matches!(to, 0 | RW | NOACCESS) {
            return Err(UNSUPPORTED);
        }
        let (&base, b) = self
            .blocks
            .range_mut(..=start)
            .next_back()
            .filter(|(_, b)| end <= b.end)
            .ok_or(INVALID_ADDRESS)?;
        let pages = &mut b.pages[((start - base) / PAGE) as usize..((end - base) / PAGE) as usize];
        if to != 0 {
            self.work = self.work.saturating_add(end - start);
            if self.work > 512 << 20 {
                return Err(NO_MEMORY);
            }
        }
        if protect && pages.iter().any(|p| p.access() == 0) {
            return Err(INVALID_ADDRESS);
        }
        let old = pages[0].access();
        if to == RW {
            // Pre-map every missing page, then publish metadata as one unit.
            let new_bytes = pages
                .iter()
                .filter(|page| matches!(page, Page::Reserved | Page::Inaccessible(None)))
                .count() as u64
                * PAGE;
            if (cpu::memory_budget().1 as u64) < self.hidden + new_bytes {
                return Err(NO_MEMORY);
            }
            self.backing.commit(start, pages)?;
        }
        let mut saves = BTreeMap::new();
        if to != RW {
            if to == NOACCESS {
                for (i, page) in pages.iter().enumerate() {
                    if !matches!(page, Page::Writable) {
                        continue;
                    }
                    let mut buf = vec![0; PAGE as usize].into_boxed_slice();
                    if !cpu::read(start + i as u64 * PAGE, &mut buf) {
                        self.backing.poisoned = true;
                        return Err(INVALID_ADDRESS);
                    }
                    saves.insert(i, buf);
                }
            }
            self.backing.discard(start, end)?;
        }
        for (i, page) in pages.iter_mut().enumerate() {
            if page.access() == to {
                continue;
            }
            let saved = saves.remove(&i);
            if saved.is_some() {
                self.hidden += PAGE;
            }
            if let Page::Inaccessible(Some(buf)) = page {
                if to == RW && !cpu::write(start + i as u64 * PAGE, buf) {
                    self.backing.poisoned = true;
                    return Err(INVALID_ADDRESS);
                }
                self.hidden -= PAGE;
            }
            *page = match to {
                RW => Page::Writable,
                NOACCESS => Page::Inaccessible(saved),
                _ => Page::Reserved,
            };
        }
        Ok(old)
    }

    fn free(&mut self, addr: u64, size: u64, flags: u32) -> Win<()> {
        let (start, end) = match flags {
            RELEASE if size != 0 => return Err(INVALID_PARAMETER),
            RELEASE | DECOMMIT if size == 0 => {
                (addr, self.blocks.get(&addr).ok_or(INVALID_ADDRESS)?.end)
            }
            DECOMMIT => rounded(addr, size, PAGE)?,
            _ => return Err(INVALID_PARAMETER),
        };
        self.change(start, end, 0, false)?;
        if flags == RELEASE {
            self.blocks.remove(&start);
            self.reserved -= end - start;
        }
        Ok(())
    }
}

impl Windows {
    pub(super) fn memory_call(&mut self, sp: u64, name: &str) -> Result<Action> {
        let (addr, size, kind, flags) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        let result = match name {
            "VirtualAlloc" => self
                .desktop
                .space
                .allocate(addr, size, kind as u32, flags as u32),
            "VirtualFree" => self.desktop.space.free(addr, size, kind as u32).map(|_| 1),
            "VirtualProtect" => {
                let mut prev = [0u8; 4];
                if flags == 0 || read(flags, &mut prev).is_err() || write(flags, &prev).is_err() {
                    return self.fail(sp, 998);
                }
                let status = rounded(addr, size, PAGE).and_then(|(start, end)| {
                    if flags < end && flags + 4 > start && kind as u32 == NOACCESS {
                        return Err(INVALID_PARAMETER);
                    }
                    self.desktop.space.change(start, end, kind as u32, true)
                });
                match status {
                    Ok(old) => {
                        write(flags, &old.to_le_bytes())?;
                        Ok(1)
                    }
                    Err(code) => Err(code),
                }
            }
            "VirtualQuery" if kind < 48 => Err(INVALID_PARAMETER),
            "VirtualQuery" => match self.desktop.space.interval(addr) {
                Ok(info) if nt::put(size, &info.encode()).is_ok() => Ok(48),
                Ok(_) => Err(998),
                Err(code) => Err(code),
            },
            _ => return Err("unknown virtual memory operation".into()),
        };
        // Continuing with inconsistent CPU mappings would expose bytes
        // outside the permissions represented by VirtualQuery.
        check(
            !self.desktop.space.backing.poisoned,
            "PE memory adapter lost a private mapping",
        )?;
        match result {
            Ok(v) => self.complete(sp, v),
            Err(code) => self.fail(sp, code),
        }
    }
}

pub(super) const NT_NAMES: &[&str] = &[
    "NtAllocateVirtualMemory",
    "NtFreeVirtualMemory",
    "NtProtectVirtualMemory",
    "NtQueryVirtualMemory",
];

impl Space {
    pub(super) fn consistent(&self) -> bool {
        !self.backing.poisoned
    }
    pub(super) fn native(&mut self, sp: u64, name: &str) -> nt::Nt<()> {
        use nt::{from_win, put, put64, stack, writable};
        let (process, addr, third, fourth) = (cpu::reg(1), cpu::reg(2), cpu::reg(8), cpu::reg(9));
        if process != u64::MAX {
            return Err(from_win(6));
        }
        if name == "NtQueryVirtualMemory" {
            if third as u32 != 0 {
                return Err(0xc000_0003);
            }
            let size = stack(sp, 40)?;
            let used = stack(sp, 48)?;
            if used != 0 {
                writable(used, 8)?;
            }
            if size < 48 {
                return Err(0xc0000004);
            }
            put(fourth, &self.interval(addr).map_err(from_win)?.encode())?;
            if used != 0 {
                put64(used, 48)?;
            }
            return Ok(());
        }
        let lengths = if name == "NtAllocateVirtualMemory" {
            fourth
        } else {
            third
        };
        writable(addr, 8)?;
        writable(lengths, 8)?;
        if addr.abs_diff(lengths) < 8 {
            return Err(from_win(87));
        }
        let input = stack(addr, 0)?;
        let size = stack(lengths, 0)?;
        let (base, span) = if name == "NtAllocateVirtualMemory" {
            if third != 0 {
                return Err(from_win(50));
            }
            let flags = stack(sp, 40)? as u32;
            let protection = stack(sp, 48)? as u32;
            let align = if input == 0 || flags & RESERVE != 0 {
                ALIGN
            } else {
                PAGE
            };
            let (lo, hi) = rounded(input, size, align).map_err(from_win)?;
            let base = self
                .allocate(input, size, flags, protection)
                .map_err(from_win)?;
            (base, hi - lo)
        } else {
            let free = name == "NtFreeVirtualMemory";
            let (lo, hi) = if free && size == 0 {
                (
                    input,
                    self.blocks
                        .get(&input)
                        .ok_or(from_win(INVALID_ADDRESS))?
                        .end,
                )
            } else {
                rounded(input, size, PAGE).map_err(from_win)?
            };
            let overlaps = |p: u64, n: u64| p < hi && p + n > lo;
            // A successful change must not remove its own output fields.
            if overlaps(addr, 8) || overlaps(lengths, 8) {
                return Err(from_win(87));
            }
            if free {
                self.free(input, size, fourth as u32).map_err(from_win)?;
            } else {
                let prior = stack(sp, 40)?;
                writable(prior, 4)?;
                if overlaps(prior, 4)
                    || (prior < addr + 8 && addr < prior + 4)
                    || (prior < lengths + 8 && lengths < prior + 4)
                {
                    return Err(from_win(87));
                }
                let old = self.change(lo, hi, fourth as u32, true).map_err(from_win)?;
                put(prior, &old.to_le_bytes())?;
            }
            (lo, hi - lo)
        };
        put64(addr, base)?;
        put64(lengths, span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reservations_cover_rounded_intervals_and_survive_decommit() {
        cpu::reset();
        let mut s = Space::default();
        let base = s.allocate(0x23456, 2, RESERVE, RW).unwrap();
        assert_eq!(base, 0x20000);
        assert_eq!(s.interval(base).unwrap().end, base + 4 * PAGE);
        assert_eq!(s.allocate(base + 1, 1, RESERVE, RW), Err(INVALID_ADDRESS));
        assert!(write(base, &[1]).is_err());
        assert_eq!(s.allocate(base + PAGE - 1, 2, COMMIT, RW).unwrap(), base);
        assert_eq!(s.interval(base + 3).unwrap().end, base + 2 * PAGE);
        write(base, &[0xaa]).unwrap();
        s.allocate(base, 1, COMMIT, RW).unwrap();
        assert_eq!(qword(base).unwrap(), 0xaa);
        assert_eq!(s.free(base, 1, RELEASE), Err(INVALID_PARAMETER));
        assert_eq!(s.free(base + PAGE, 0, RELEASE), Err(INVALID_ADDRESS));
        s.free(base, 0, DECOMMIT).unwrap();
        assert_eq!(s.interval(base).unwrap().state, RESERVE);
        assert!(qword(base).is_err());
        s.allocate(base, 1, COMMIT, RW).unwrap();
        assert_eq!(qword(base).unwrap(), 0);
        s.free(base, 0, RELEASE).unwrap();
        assert_eq!(s.interval(base).unwrap().state, FREE);
        assert_eq!(s.reserved, 0);
    }

    #[test]
    fn protection_is_atomic_and_hidden_bytes_are_charged() {
        cpu::reset();
        let mut s = Space::default();
        let base = s.allocate(0, 3 * PAGE, RESERVE | TOP_DOWN, RW).unwrap();
        assert_eq!(base, CALLS - ALIGN);
        s.allocate(base, 2 * PAGE, COMMIT, RW).unwrap();
        store(base, 42).unwrap();
        store(base + PAGE, 9).unwrap();
        let budget = s.budget();
        assert_eq!(
            s.change(base, base + 3 * PAGE, NOACCESS, true),
            Err(INVALID_ADDRESS)
        );
        assert_eq!(s.change(base, base + PAGE, 0, true), Err(INVALID_PARAMETER));
        assert_eq!(s.change(base, base + PAGE, 0x40, true), Err(UNSUPPORTED));
        assert_eq!(qword(base).unwrap(), 42);
        assert_eq!(s.change(base, base + PAGE * 2, NOACCESS, true).unwrap(), RW);
        assert_eq!(s.budget(), budget);
        assert!(qword(base).is_err() && write(base + PAGE, &[1]).is_err());
        s.free(base + PAGE, 1, DECOMMIT).unwrap();
        assert_eq!(s.change(base, base + PAGE, RW, true).unwrap(), NOACCESS);
        assert_eq!(qword(base).unwrap(), 42);
        s.allocate(base + PAGE, PAGE, COMMIT, RW).unwrap();
        assert_eq!(qword(base + PAGE).unwrap(), 0);
        assert_eq!(s.hidden, 0);
    }

    #[test]
    fn fixed_spans_and_queries_observe_guest_layout() {
        cpu::reset();
        let mut s = Space::default();
        s.fixed(SHARED, SHARED + PAGE, RO);
        s.image(
            ALIGN,
            5 * PAGE,
            [
                (ALIGN, ALIGN + PAGE, 1),
                (ALIGN + PAGE, ALIGN + 2 * PAGE, 1),
                (ALIGN + 3 * PAGE, ALIGN + 4 * PAGE, 5),
            ]
            .into_iter(),
        );
        assert_eq!(
            s.allocate(SHARED, PAGE, RESERVE | COMMIT, RW),
            Err(INVALID_ADDRESS)
        );
        assert_eq!(
            s.allocate(ALIGN + 2 * PAGE, 1, COMMIT, RW),
            Err(INVALID_ADDRESS)
        );
        assert_eq!(s.allocate(0, PAGE, RESERVE, RW).unwrap(), 2 * ALIGN);
        let first = s.interval(ALIGN + 17).unwrap();
        assert_eq!(
            (first.base, first.start, first.end, first.kind, first.access),
            (ALIGN, ALIGN, ALIGN + 2 * PAGE, IMAGE, RO)
        );
        assert_eq!(s.interval(ALIGN + 3 * PAGE).unwrap().access, 0x20);
        assert_eq!(s.interval(ALIGN + 4 * PAGE).unwrap().state, RESERVE);
        assert!(s.interval(CALLS).is_err());
        assert_eq!(s.allocate(u64::MAX, 4, COMMIT, RW), Err(INVALID_ADDRESS));
        assert_eq!(s.allocate(0, 0, RESERVE, RW), Err(INVALID_PARAMETER));
    }

    #[test]
    fn a_large_commit_can_split_without_losing_its_survivors() {
        cpu::reset();
        let mut space = Space::default();
        let base = space.allocate(0, 16 << 20, RESERVE | COMMIT, RW).unwrap();
        assert_eq!(space.backing.maps.len(), 16);
        store(base + PAGE - 4, 1234567).unwrap();
        store(base + 2 * PAGE, 42).unwrap();
        space
            .change(base + PAGE, base + 2 * PAGE, NOACCESS, true)
            .unwrap();
        assert!(qword(base + PAGE).is_err());
        assert_eq!(qword(base + 2 * PAGE).unwrap(), 42);
        space
            .change(base + PAGE, base + 2 * PAGE, RW, true)
            .unwrap();
        assert_eq!(qword(base + PAGE - 4).unwrap(), 1234567);
        space.free(base + PAGE, 3 << 20, DECOMMIT).unwrap();
        assert!(write(base + PAGE, &[1]).is_err());
        space.free(base, 0, RELEASE).unwrap();
        assert_eq!(space.budget().0, space.budget().1);
        assert!(space.backing.maps.is_empty());
    }

    #[test]
    fn map_limit_rolls_back_split_and_permissions() {
        cpu::reset();
        let mut space = Space::default();
        let base = space.allocate(0, 3 * PAGE, RESERVE | COMMIT, RW).unwrap();
        for i in 0..3 {
            store(base + i * PAGE, i + 1).unwrap();
        }
        for i in 0..1023 {
            map(0x1000000 + i * PAGE, PAGE).unwrap();
        }
        assert_eq!(space.free(base + PAGE, PAGE, DECOMMIT), Err(NO_MEMORY));
        for i in 0..3 {
            assert_eq!(qword(base + i * PAGE).unwrap(), i + 1);
        }
        assert_eq!(space.interval(base).unwrap().end, base + 3 * PAGE);
        assert!(!space.backing.poisoned);
    }

    #[test]
    fn failed_commit_unwinds_only_new_mappings() {
        cpu::reset();
        let mut s = Space::default();
        let base = s
            .allocate(0, Backing::CHUNK + 3 * PAGE, RESERVE, RW)
            .unwrap();
        s.allocate(base, 1, COMMIT, RW).unwrap();
        store(base, 123).unwrap();
        // Inject an adapter rejection on the last page.
        map(base + Backing::CHUNK + 2 * PAGE, PAGE).unwrap();
        let before = s.budget();
        assert_eq!(
            s.allocate(base, Backing::CHUNK + 3 * PAGE, COMMIT, RW),
            Err(NO_MEMORY)
        );
        assert_eq!(qword(base).unwrap(), 123);
        assert!(qword(base + PAGE).is_err());
        assert_eq!(s.interval(base + PAGE).unwrap().state, RESERVE);
        assert_eq!(s.budget(), before);
        assert!(!s.backing.poisoned);
    }
}
