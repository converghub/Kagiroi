//! Derive continuations from a registered, finite deterministic transducer.
//! Each state has one complete row. The output alphabet must include every
//! observable effect, not just the bytes visible on the screen.
//!
//! The quotient map h is a forward simulation with identical outputs:
//! for every (s,a), out(s,a)=out'(h(s),a) and h(next(s,a))=next'(h(s),a).
//! Induction on a future input word then gives identical output traces,
//! including across repeated changes between equivalent representatives.
//! The checker also distinguishes each pair of retained states by a finite
//! suffix. Thus no smaller state alphabet can work for all declared starts.
//! State elsewhere (parameters, timers, channel identity) remains required.
use super::{
    continuity::{Program, Step},
    repair::Register,
};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge<O> {
    pub next: u8,
    pub output: O,
}

type Row<O, const A: usize> = [Edge<O>; A];

pub struct Machine<O, const A: usize> {
    table: Vec<Row<O, A>>,
    state: u8,
}

impl<O: Copy + Eq, const A: usize> Machine<O, A> {
    /// Freeze the input once. Even if the caller uses interior mutability,
    /// generator and checker see exactly the same finite specification.
    pub fn derive(source: &[Row<O, A>], start: u8) -> Option<Self> {
        if source.is_empty()
            || source.len() > 128
            || A == 0
            || A > 32
            || usize::from(start) >= source.len()
            || source
                .iter()
                .flatten()
                .any(|e| usize::from(e.next) >= source.len())
        {
            return None;
        }
        let (classes, table) = refine(source)?;
        if !certifies(source, &classes, &table) {
            return None;
        }
        Some(Self {
            table,
            state: classes[usize::from(start)],
        })
    }
    /// Move the only mutable cursor into a redundant in-memory register.
    /// The transition table, channel, publication identity and current
    /// seal must survive. No entitlement to issue effects is transferred.
    pub fn protect(self, domain: [u8; 32], generation: u64) -> Option<Guarded<O, A>> {
        Some(Guarded {
            table: self.table,
            cursor: Register::new(domain, generation, self.state)?,
            blocked: false,
        })
    }
    pub fn states(&self) -> usize {
        self.table.len()
    }
    pub fn continuation(&self) -> u8 {
        self.state
    }
    pub fn advance(&mut self, event: usize) -> Option<O> {
        let step = self.table[usize::from(self.state)].get(event)?;
        self.state = step.next;
        Some(step.output)
    }
}

/// Trusted typed table with five fallible cursor symbols. No allocations
/// after an external request is handed to a transport.
pub struct Guarded<O, const A: usize> {
    table: Vec<Row<O, A>>,
    cursor: Register,
    blocked: bool,
}

impl<O: Copy, const A: usize> Guarded<O, A> {
    pub fn states(&self) -> usize {
        self.table.len()
    }
    /// Only the untrusted storage. Changing these bytes cannot change
    /// the independently retained commitment to the current state.
    pub fn cells(&mut self) -> &mut [u8; 5] {
        &mut self.cursor.rows
    }
    pub fn advance(&mut self, event: usize) -> Option<O> {
        if self.blocked || event >= A {
            return None;
        }
        let Some(state) = self.cursor.get() else {
            self.blocked = true;
            return None;
        };
        let x = self.table[usize::from(state)][event];
        if x.next == state {
            self.cursor.rows.fill(state);
        } else {
            self.cursor.set(x.next);
        }
        Some(x.output)
    }
}

// Lower the shared compiler's canonical ranks to the original u8 wire
// contract. Interning here requires only equality and never serializes O.
fn refine<O: Copy + Eq, const A: usize>(source: &[Row<O, A>]) -> Option<(Vec<u8>, Vec<Row<O, A>>)> {
    let cells = source.len().checked_mul(A)?;
    let mut observations = Vec::new();
    let mut flat = Vec::new();
    flat.try_reserve_exact(cells).ok()?;
    observations.try_reserve_exact(cells).ok()?;
    for x in source.iter().flatten() {
        let i = match observations.iter().position(|o| o == &x.output) {
            Some(id) => id,
            None => {
                observations.push(x.output);
                observations.len() - 1
            }
        };
        flat.push(Step {
            next: usize::from(x.next),
            output: i as u64,
        });
    }
    // At most n passes over each table, including the checker, plus
    // the cross-column tests and idle checks. This compact API admits
    // n <= 128, A <= 32. The public Program API has no such dimensions.
    let (map, table) = Program::compile(A, &flat, 8 * 128 * 128 * 32)
        .ok()?
        .into_global();
    let mut rows = Vec::new();
    rows.try_reserve_exact(table.len() / A).ok()?;
    for row in table.chunks_exact(A) {
        rows.push(core::array::from_fn(|i| Edge {
            next: row[i].next as u8,
            output: observations[row[i].output as usize],
        }));
    }
    let mut ranks = Vec::new();
    ranks.try_reserve_exact(map.len()).ok()?;
    for s in map {
        ranks.push(u8::try_from(s).ok()?);
    }
    Some((ranks, rows))
}

/// No dependency on refinement, enumeration order or the chosen numbering.
/// Pair marking computes the least relation containing one-step differences
/// and closed under taking predecessors. Every mark has a finite witness.
fn certifies<O: Copy + Eq, const A: usize>(
    source: &[Row<O, A>],
    map: &[u8],
    table: &[Row<O, A>],
) -> bool {
    if map.len() != source.len() || table.is_empty() || table.len() > source.len() {
        return false;
    }
    if (0..table.len()).any(|i| !map.contains(&(i as u8))) {
        return false;
    }
    for (s, row) in source.iter().enumerate() {
        let Some(target) = table.get(usize::from(map[s])) else {
            return false;
        };
        for (old, new) in row.iter().zip(target) {
            if old.output != new.output || map.get(usize::from(old.next)) != Some(&new.next) {
                return false;
            }
        }
    }
    let mut different = Vec::new();
    if different.try_reserve_exact(table.len()).is_err() {
        return false;
    }
    different.resize(table.len(), 0_u128);
    let mut missing = table.len() * (table.len() - 1) / 2;
    while missing > 0 {
        let before = missing;
        for i in 1..table.len() {
            for j in 0..i {
                if different[i] & (1 << j) != 0 {
                    continue;
                }
                if table[i].iter().zip(&table[j]).any(|(a, b)| {
                    a.output != b.output || different[usize::from(a.next)] & (1u128 << b.next) != 0
                }) {
                    different[i] |= 1 << j;
                    different[j] |= 1 << i;
                    missing -= 1;
                }
            }
        }
        if before == missing {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invisible_now_but_a_three_step_future_requires_an_extra_state() {
        let step = |next, output| [Edge { next, output }];
        let input = [
            step(1, 0),
            step(2, 0),
            step(3, 1),
            step(3, 0),
            step(0, 0),
            step(2, 0),
        ];
        let mut m = Machine::derive(&input, 0).unwrap();
        assert_eq!(m.states(), 5);
        assert_eq!(m.advance(1), None);
        assert_eq!(m.continuation(), 0);
        assert_eq!(
            [m.advance(0), m.advance(0), m.advance(0)],
            [Some(0), Some(0), Some(1)]
        );
        let (mut map, mut rows) = refine(&input).unwrap();
        assert!(certifies(&input, &map, &rows));
        map[0] = map[3];
        assert!(!certifies(&input, &map, &rows));
        assert!(!certifies(&input, &[0, 1, 2, 3, 4, 5], &input)); // redundant representation
        rows[2][0].output = 0;
        assert!(!certifies(&input, &[0, 1, 2, 3, 4, 1], &rows));
        assert!(Machine::derive(&[step(1, 0)], 0).is_none());
        assert!(Machine::derive(&[step(0, 0); 129], 0).is_none());
    }
}
