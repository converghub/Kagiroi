//! CRT initializers, exit callbacks and comparators are guest programs.
//! Run them through the same metered CPU, never during preflight. The saved
//! return PC and stack location belong to the loader, not guest metadata.
use super::*;

pub(super) const RETURN: u64 = crt::SLOTS - 16;

// A MinGW DLL owns an opaque _onexit_table_t (three pointers on Win64).
// Its registered callbacks belong to that table, never to the EXE's exit.
// The loader owns the actual lists and enforces one shared registration cap.
#[derive(Default)]
pub(super) struct Exits {
    process: Vec<u64>,
    tables: BTreeMap<u64, Vec<u64>>,
    count: usize,
}

impl Exits {
    pub(super) fn initialize(&mut self, table: u64) -> Result<u64> {
        if table == 0
            || !table.is_multiple_of(8)
            || self.tables.len() >= 2 * (MAX_LIBRARIES + 1)
            || self.tables.keys().any(|addr| table.abs_diff(*addr) < 24)
        {
            return Ok(u64::MAX);
        }
        write(table, &[0; 24])?;
        self.tables.insert(table, Vec::new());
        Ok(0)
    }

    pub(super) fn register(&mut self, table: Option<u64>, target: u64) -> u64 {
        if target == 0 || target >= CALLS || self.count >= 4096 {
            return u64::MAX;
        }
        let list = match table {
            Some(addr) => match self.tables.get_mut(&addr) {
                Some(list) => list,
                None => return u64::MAX,
            },
            None => &mut self.process,
        };
        list.push(target);
        self.count += 1;
        0
    }

    fn pop(&mut self, table: Option<u64>) -> Result<Option<u64>> {
        let next = match table {
            Some(addr) => self
                .tables
                .get_mut(&addr)
                .ok_or("invalid UCRT exit table")?
                .pop(),
            None => self.process.pop(),
        };
        if next.is_some() {
            self.count -= 1;
        } else if let Some(addr) = table {
            // Further registration requires a new initialization.
            self.tables.remove(&addr);
        }
        Ok(next)
    }
}

enum Kind {
    Initializers {
        next: u64,
        end: u64,
        checked: bool,
    },
    ProcessExit(Option<u32>),
    TableExit(u64),
    Search {
        key: u64,
        compare: u64,
        range: Search,
    },
    Sort {
        compare: u64,
        sort: Sort,
    },
}

// Keep the search interval in the suspended call. The guest can change
// its arguments during a comparison but cannot widen this checked range.
struct Search {
    base: u64,
    width: u64,
    remaining: u64,
    pending: Option<u64>,
}

impl Search {
    fn new(base: u64, count: u64, width: u64) -> Result<Self> {
        check(width != 0, "zero UCRT element size")?;
        region(base, count.checked_mul(width).ok_or(LAYOUT)?)?;
        Ok(Self {
            base,
            width,
            remaining: count,
            pending: None,
        })
    }

    // Return the address to compare, or the final result (zero on miss).
    fn step(&mut self, order: i32) -> std::ops::ControlFlow<u64, u64> {
        use std::ops::ControlFlow::{Break, Continue};
        if let Some(mid) = self.pending.take() {
            if order == 0 {
                return Break(mid);
            }
            let half = self.remaining / 2;
            if order < 0 {
                self.remaining = half;
            } else {
                self.base = mid + self.width;
                self.remaining -= half + 1;
            }
        }
        if self.remaining == 0 {
            return Break(0);
        }
        let mid = self.base + (self.remaining / 2) * self.width;
        self.pending = Some(mid);
        Continue(mid)
    }
}

// qsort permits equal elements to move. Use an in-place max heap: each
// comparison sees the actual elements in guest memory, the suspended frame
// has constant size, and even an inconsistent comparator cannot prevent
// progress. Every sift moves down the tree, every extraction shrinks it.
struct Sort {
    base: u64,
    width: u64,
    len: u64,
    parents: u64,
    phase: Phase,
}

#[derive(Clone, Copy)]
enum Phase {
    Next,
    Sift(u64),
    Children(u64),
    Parent(u64, u64),
}

enum SortStep {
    Compare(u64, u64),
    Swap(u64, u64),
    Done,
}

impl Sort {
    fn new(base: u64, count: u64, width: u64) -> Result<Self> {
        check(
            width != 0 && (base != 0 || count == 0),
            "invalid UCRT sort array",
        )?;
        region(base, count.checked_mul(width).ok_or(LAYOUT)?)?;
        Ok(Self {
            base,
            width,
            len: count,
            parents: count / 2,
            phase: Phase::Next,
        })
    }

    fn at(&self, index: u64) -> u64 {
        // The original complete span was checked once. All indices are
        // derived from that count, never from a guest register on resumption.
        self.base + index * self.width
    }

    fn compare_parent(&mut self, root: u64, child: u64) -> SortStep {
        self.phase = Phase::Parent(root, child);
        SortStep::Compare(self.at(root), self.at(child))
    }

    fn step(&mut self, order: i32) -> SortStep {
        loop {
            match self.phase {
                Phase::Next if self.parents != 0 => {
                    self.parents -= 1;
                    self.phase = Phase::Sift(self.parents);
                }
                Phase::Next if self.len <= 1 => return SortStep::Done,
                Phase::Next => {
                    self.len -= 1;
                    self.phase = Phase::Sift(0);
                    return SortStep::Swap(self.base, self.at(self.len));
                }
                Phase::Sift(root) if root >= self.len / 2 => self.phase = Phase::Next,
                Phase::Sift(root) => {
                    let left = 2 * root + 1;
                    if left + 1 == self.len {
                        return self.compare_parent(root, left);
                    }
                    self.phase = Phase::Children(root);
                    return SortStep::Compare(self.at(left), self.at(left + 1));
                }
                Phase::Children(root) => {
                    let child = 2 * root + 1 + u64::from(order < 0);
                    return self.compare_parent(root, child);
                }
                Phase::Parent(root, child) if order < 0 => {
                    self.phase = Phase::Sift(child);
                    return SortStep::Swap(self.at(root), self.at(child));
                }
                Phase::Parent(..) => self.phase = Phase::Next,
            }
        }
    }
}

// Meter both copies before the first guest write. Scratch space stays
// bounded even when the elements themselves span several pages.
fn swap_elements(rt: &mut crt::Runtime, a: u64, b: u64, width: u64) -> Result<()> {
    rt.charge(width.checked_mul(2).ok_or(LAYOUT)?)?;
    let mut left = [0; 512];
    let mut right = [0; 512];
    let mut offset = 0;
    while offset < width {
        let n = (width - offset).min(left.len() as u64) as usize;
        read(a + offset, &mut left[..n])?;
        read(b + offset, &mut right[..n])?;
        write(a + offset, &right[..n])?;
        write(b + offset, &left[..n])?;
        offset += n as u64;
    }
    Ok(())
}

pub(super) struct Frame {
    kind: Kind,
    sp: u64,
    ip: u64,
    shadow: u64,
}

impl Windows {
    pub(super) fn crt_callbacks(&mut self, sp: u64, name: &str) -> Result<Action> {
        let kind = match name {
            "qsort" => {
                check(
                    sp >= self.stack_base && sp <= STACK_TOP - 40 && (sp + 8).is_multiple_of(16),
                    "invalid UCRT sort stack",
                )?;
                let compare = pointer(9)?;
                check(compare != 0, "missing UCRT sort comparator")?;
                Kind::Sort {
                    compare,
                    sort: Sort::new(pointer(1)?, cpu::reg(2), cpu::reg(8))?,
                }
            }
            "bsearch" => {
                check(
                    sp >= self.stack_base && sp <= STACK_TOP - 48,
                    "invalid UCRT search stack",
                )?;
                Kind::Search {
                    key: pointer(1)?,
                    compare: qword(sp + 40)?,
                    range: Search::new(pointer(2)?, cpu::reg(8), cpu::reg(9))?,
                }
            }
            "_initterm" | "_initterm_e" => {
                let next = pointer(1)?;
                let end = pointer(2)?;
                check(
                    next.is_multiple_of(8)
                        && end.is_multiple_of(8)
                        && next <= end
                        && end - next <= 4096 * 8,
                    "invalid UCRT initializer table",
                )?;
                Kind::Initializers {
                    next,
                    end,
                    checked: name == "_initterm_e",
                }
            }
            "_cexit" => Kind::ProcessExit(None),
            "exit" => {
                check(
                    self.pending.is_none(),
                    "unexpected process exit inside a module callback",
                )?;
                Kind::ProcessExit(Some(cpu::reg(1) as u32))
            }
            "_execute_onexit_table" => {
                let table = cpu::reg(1);
                if !self.runtime.exits.tables.contains_key(&table)
                    || self
                        .runtime
                        .frames
                        .iter()
                        .any(|f| matches!(f.kind, Kind::TableExit(addr) if addr == table))
                {
                    return self.complete(sp, u64::MAX);
                }
                Kind::TableExit(table)
            }
            _ => return Err("unknown UCRT callback type".into()),
        };
        let shadow = (sp & !15).checked_sub(40).ok_or(LAYOUT)?;
        check(
            shadow >= self.stack_base && sp <= STACK_TOP - 8 && self.runtime.frames.len() < 16,
            "invalid or nested UCRT callback stack",
        )?;
        self.next_crt(
            Frame {
                kind,
                sp: sp + 8,
                ip: qword(sp)?,
                shadow,
            },
            0,
        )
    }

    pub(super) fn return_from_crt(&mut self, sp: u64) -> Result<Action> {
        let plan = self
            .runtime
            .frames
            .pop()
            .ok_or("unexpected UCRT callback return")?;
        check(sp == plan.shadow + 8, "unbalanced UCRT callback stack")?;
        self.next_crt(plan, cpu::reg(0) as u32)
    }

    fn next_crt(&mut self, mut frame: Frame, result: u32) -> Result<Action> {
        let mut value = 0u64;
        let code = match &mut frame.kind {
            Kind::Sort { compare, sort } => loop {
                match sort.step(result as i32) {
                    SortStep::Compare(a, b) => {
                        self.runtime.charge(1)?;
                        cpu::set_reg(1, a);
                        cpu::set_reg(2, b);
                        break Some(*compare);
                    }
                    SortStep::Swap(a, b) => swap_elements(&mut self.runtime, a, b, sort.width)?,
                    SortStep::Done => break None,
                }
            },
            Kind::Search {
                key,
                compare,
                range,
            } => match range.step(result as i32) {
                std::ops::ControlFlow::Break(found) => {
                    value = found;
                    None
                }
                std::ops::ControlFlow::Continue(mid) => {
                    self.runtime.charge(1)?;
                    cpu::set_reg(1, *key);
                    cpu::set_reg(2, mid);
                    Some(*compare)
                }
            },
            Kind::Initializers { next, end, checked } => {
                // _initterm_e stops at the first initializer reporting error.
                if *checked && result != 0 {
                    value = u64::from(result);
                    None
                } else {
                    let mut callback = None;
                    while *next < *end {
                        self.runtime.charge(8)?;
                        let ip = qword(*next)?;
                        *next += 8;
                        if ip != 0 {
                            callback = Some(ip);
                            break;
                        }
                    }
                    callback
                }
            }
            Kind::TableExit(addr) => self.runtime.exits.pop(Some(*addr))?,
            Kind::ProcessExit(status) => match self.runtime.exits.pop(None)? {
                Some(ip) => Some(ip),
                None => {
                    if let Some(status) = *status {
                        return self.stop(status);
                    }
                    None
                }
            },
        };
        if let Some(ip) = code {
            region(ip, 1)?;
            cpu::set_reg(16, ip);
            check(cpu::entry_ok(), "invalid UCRT callback address")?;
            write(frame.shadow, &[0; 40])?;
            store(frame.shadow, RETURN)?;
            cpu::set_reg(4, frame.shadow);
            self.runtime.frames.push(frame);
            Ok(Action::Return(0))
        } else {
            cpu::set_reg(4, frame.sp);
            cpu::set_reg(16, frame.ip);
            Ok(Action::Return(value))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ops::ControlFlow::{Break, Continue};

    fn sort_values(values: &mut [i32], mut compare: impl FnMut(i32, i32) -> i32) -> usize {
        let base = (1 << 36) + 7;
        let width = 1025;
        let len = values.len();
        let index = |ptr| {
            assert!(ptr >= base && ptr < base + width * len as u64);
            assert_eq!((ptr - base) % width, 0);
            ((ptr - base) / width) as usize
        };
        let mut sort = Sort::new(base, len as u64, width).unwrap();
        let mut result = 0;
        let mut calls = 0;
        for _ in 0..=8 * len * (len + 1).ilog2().max(1) as usize {
            match sort.step(result) {
                SortStep::Done => return calls,
                SortStep::Compare(left, right) => {
                    assert_ne!(left, right);
                    calls += 1;
                    result = compare(values[index(left)], values[index(right)]);
                }
                SortStep::Swap(left, right) => {
                    assert_ne!(left, right);
                    values.swap(index(left), index(right));
                }
            }
        }
        panic!("UCRT sort did not terminate");
    }

    #[test]
    fn sort_uses_comparator_sign_for_duplicates_and_both_orders() {
        for len in 0..=97 {
            let mut values: Vec<i32> = (0..len).map(|i| (i * 37) % 17 - 8).collect();
            let mut expected = values.clone();
            expected.sort_unstable();
            let calls = sort_values(&mut values, |a, b| match a.cmp(&b) {
                std::cmp::Ordering::Less => i32::MIN,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => i32::MAX,
            });
            assert_eq!(calls == 0, len < 2);
            assert_eq!(values, expected);
            expected.reverse();
            sort_values(&mut values, |a, b| b - a);
            assert_eq!(values, expected);
        }
    }

    #[test]
    fn sort_terminates_with_inconsistent_comparisons_and_rejects_bad_spans() {
        for order in [-1, 0, 1] {
            let mut values: Vec<i32> = (0..511).collect();
            let original = values.clone();
            sort_values(&mut values, |_, _| order);
            values.sort_unstable();
            assert_eq!(values, original);
        }
        assert!(matches!(
            Sort::new(0, 0, 1).unwrap().step(0),
            SortStep::Done
        ));
        assert!(Sort::new(0, 1, 1).is_err());
        assert!(Sort::new(16, 1, 0).is_err());
        assert!(Sort::new(16, u64::MAX, 2).is_err());
        assert!(Sort::new(CALLS - 5, 2, 3).is_err());
        assert!(Sort::new(CALLS - 6, 2, 3).is_ok());
    }

    #[test]
    fn search_preserves_full_pointers_and_checks_the_complete_span() {
        let base = 1 << 35;
        for count in 0..=32 {
            for key in -1..=2 * count {
                let mut range = Search::new(base, count as u64, 3).unwrap();
                let mut order = 0;
                let found = loop {
                    match range.step(order) {
                        Break(value) => break value,
                        Continue(at) => {
                            assert!(at >= base && at < base + 3 * count as u64);
                            assert_eq!((at - base) % 3, 0);
                            order = key - 2 * ((at - base) / 3) as i32;
                        }
                    }
                };
                let hit = key >= 0 && key < 2 * count && key % 2 == 0;
                assert_eq!(found, if hit { base + 3 * (key / 2) as u64 } else { 0 });
            }
        }
        assert!(Search::new(base, 1, 0).is_err());
        assert!(Search::new(base, u64::MAX, 3).is_err());
        assert!(Search::new(CALLS - 4, 2, 3).is_err());
    }
}
