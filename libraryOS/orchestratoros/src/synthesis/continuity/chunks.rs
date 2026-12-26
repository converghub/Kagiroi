//! Time partitioning for *one* certified Mealy machine, even when every
//! event conflicts. See Mytkowicz et al., Data-Parallel Finite-State Machines,
//! §2 (https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/asplos302-mytkowicz.pdf)
//! and Ogden et al., Scalable XML Query Processing using Parallel Pushdown
//! Transducers, §4.2 (https://lsds.doc.ic.ac.uk/sites/default/files/pptransducers-vldb14_0.pdf).
//!
//! Each chunk represents a function on every possible global rank. A short
//! serial prefix pass evaluates these functions in input order at the actual
//! start. Only then does each worker write the replies for its interval.
//! These are pure observations. External effects still need one authority.
//!
//! A complete table check can replace a function vector by two words:
//! independent unary bit maps first, then affine maps of ranks modulo the
//! state count. The latter include rotations, constants and non-invertible
//! steps. Neither shortcut constrains or predicts a reply.
//!
//! For general maps the image of a prefix can only shrink in cardinality
//! under further deterministic input. Factor through that image locally
//! even without a synchronizing word (see Schedule.lean, Image).
//!
//! The plan borrows the immutable input and program. Reuse it for other
//! starts of the same program, or drop it before commit to release scratch
//! storage. It cannot be deserialized or attached to a different program.

use super::{Error, Fuel, Program, Result, Run, Table, fill, reserve};
use alloc::vec::Vec;

// The four Boolean unary functions on each bit (copy, flip, clear, set).
// The next rank may have this form even with arbitrary dependent replies.
#[derive(Clone, Copy)]
struct Bits {
    keep: usize,
    flip: usize,
}

impl Bits {
    const ID: Self = Self {
        keep: usize::MAX,
        flip: 0,
    };

    fn apply(self, rank: usize) -> usize {
        (rank & self.keep) ^ self.flip
    }

    fn then(self, next: Self) -> Self {
        Self {
            keep: self.keep & next.keep,
            flip: next.apply(self.flip),
        }
    }
}

#[derive(Clone, Copy)]
struct Affine {
    scale: usize,
    shift: usize,
}

impl Affine {
    const ID: Self = Self { scale: 1, shift: 0 };

    fn propose(first: usize, last: usize, n: usize) -> Self {
        // f(0) = shift and f(n - 1) = shift - scale (mod n).
        let scale = if first >= last {
            first - last
        } else {
            n - (last - first)
        };
        Self {
            scale,
            shift: first,
        }
    }

    fn apply(self, rank: usize, n: usize) -> usize {
        // For powers of two only the low bits matter. Normalized operands
        // give at most n * (n - 1), so small tables fit in a machine word.
        // Otherwise widen *before* multiplying. Even MAX * MAX + MAX fits
        // in u128 for usize of up to 64 bits.
        if n.is_power_of_two() {
            self.scale.wrapping_mul(rank).wrapping_add(self.shift) & (n - 1)
        } else if n <= 1usize << (usize::BITS / 2) {
            (self.scale * rank + self.shift) % n
        } else {
            let wide = self.scale as u128 * rank as u128 + self.shift as u128;
            (wide % n as u128) as usize
        }
    }

    fn then(self, next: Self, n: usize) -> Self {
        // next(self(s)) has coefficients (next.a * a, next.a * b + next.b).
        let linear = Self { shift: 0, ..next };
        Self {
            scale: linear.apply(self.scale, n),
            shift: next.apply(self.shift, n),
        }
    }
}

// Endpoints propose coefficients. Every cell must agree before the fast path
// can be used. The test runs on canonical ranks, never on hidden raw state.
fn certify<T: Copy>(
    table: &Table,
    fuel: &mut Fuel,
    propose: impl Fn(usize, usize) -> T,
    apply: impl Fn(T, usize) -> usize,
) -> Result<Option<Vec<T>>> {
    let states = table.states();
    fuel.spend(2, table.width)?;
    fuel.spend(states, table.width)?;
    let mut atoms = reserve(table.width)?;
    for column in 0..table.width {
        let first = table.at(0, column).next;
        let last = table.at(states - 1, column).next;
        let candidate = propose(first, last);
        if (0..states).any(|s| apply(candidate, s) != table.at(s, column).next) {
            return Ok(None);
        }
        atoms.push(candidate);
    }
    Ok(Some(atoms))
}

enum Atoms {
    Bits(Vec<Bits>),
    Affine(Vec<Affine>),
    All,
}

impl Atoms {
    fn detect(table: &Table, fuel: &mut Fuel) -> Result<Self> {
        let n = table.states();
        if n.is_power_of_two() {
            let propose = |flip, last| Bits {
                keep: last ^ flip,
                flip,
            };
            if let Some(bits) = certify(table, fuel, propose, Bits::apply)? {
                return Ok(Self::Bits(bits));
            }
        }
        let propose = |first, last| Affine::propose(first, last, n);
        if let Some(maps) = certify(table, fuel, propose, |f, s| f.apply(s, n))? {
            return Ok(Self::Affine(maps));
        }
        Ok(Self::All)
    }
}

enum Map {
    Bits(Bits),
    Affine(Affine),
    All(Vec<usize>),
}

impl Map {
    /// Schedule.lean gives every predicted boundary the finite state type.
    /// Reestablish that invariant here, before the next worker indexes the
    /// trusted table. Commit still checks every in-range prediction.
    fn predict(&self, rank: usize, states: usize) -> Result<usize> {
        if rank >= states {
            return Err(Error::Certificate);
        }
        let next = match self {
            Self::Bits(b) => b.apply(rank),
            Self::Affine(f) if f.scale < states && f.shift < states => f.apply(rank, states),
            Self::All(rows) if rows.len() == states => rows[rank],
            _ => return Err(Error::Certificate),
        };
        (next < states).then_some(next).ok_or(Error::Certificate)
    }
}

struct Chunk<'a> {
    input: &'a [usize],
    map: Map,
    ready: bool,
}

pub struct Plan<'a> {
    program: &'a Program,
    chunks: Vec<Chunk<'a>>,
    atoms: Atoms,
    size: usize,
}

impl Program {
    /// Nonempty, contiguous intervals whose lengths cover the input exactly.
    /// For empty input use no intervals. The volume budget covers shape and
    /// event checks, optional table certification, map slots and the worst
    /// case transitions of all summary jobs, once. Each replay pays separately.
    /// Each attempted certification charges (states + 2) * events(), even
    /// on rejection. A failed bit test thus leaves a second pass to pay.
    pub fn chunks<'a>(
        &'a self,
        events: &'a [usize],
        lengths: &[usize],
        budget: usize,
    ) -> Result<Plan<'a>> {
        let mut fuel = Fuel(budget);
        fuel.spend(1, lengths.len())?;
        let mut remaining = events.len();
        for &n in lengths {
            if n == 0 || n > remaining {
                return Err(Error::Invalid);
            }
            remaining -= n;
        }
        if remaining != 0 {
            return Err(Error::Invalid);
        }
        fuel.spend(1, events.len())?;
        if events.iter().any(|&a| a >= self.events()) {
            return Err(Error::Invalid);
        }
        let atoms = if events.is_empty() {
            Atoms::All
        } else {
            Atoms::detect(&self.global.table, &mut fuel)?
        };
        let width = if matches!(atoms, Atoms::All) {
            self.states()
        } else {
            1
        };
        fuel.spend(width, lengths.len())?;
        fuel.spend(width, events.len())?;
        let mut chunks = reserve(lengths.len())?;
        let mut tail = events;
        for &n in lengths {
            let (input, rest) = tail.split_at(n);
            let map = match atoms {
                Atoms::Bits(_) => Map::Bits(Bits::ID),
                Atoms::Affine(_) => Map::Affine(Affine::ID),
                Atoms::All => Map::All(fill(width, 0)?),
            };
            chunks.push(Chunk {
                input,
                map,
                ready: false,
            });
            tail = rest;
        }
        Ok(Plan {
            program: self,
            chunks,
            atoms,
            size: events.len(),
        })
    }
}

pub struct Summary<'a> {
    table: &'a Table,
    atoms: &'a Atoms,
    input: &'a [usize],
    map: &'a mut Map,
    ready: &'a mut bool,
}

// At most 16, 8, 4, 2 representatives on successive recursive calls.
// No allocation after dispatch. A failed probe leaves all rows intact.
const MAX_IMAGE: usize = 16;

fn project(rows: &mut [usize], image: &mut [usize; MAX_IMAGE]) -> Option<usize> {
    let limit = MAX_IMAGE.min(rows.len() / 2);
    let mut count = 0;
    for &state in rows.iter() {
        if !image[..count].contains(&state) {
            if count == limit {
                return None;
            }
            image[count] = state;
            count += 1;
        }
    }
    // Replace each endpoint with its index only once the entire image fits.
    for state in rows {
        *state = image[..count].iter().position(|s| s == state).unwrap();
    }
    Some(count)
}

// rows already holds the endpoints after one event. Check for further
// reductions at geometric intervals, so permutations pay logarithmically
// many probes. Each accepted projection at least halves the work per
// remaining event. Keep the original transition-volume charge as a bound.
fn suffix(rows: &mut [usize], rest: &[usize], next: &mut impl FnMut(usize, usize) -> usize) {
    for (i, &a) in rest.iter().enumerate() {
        if rows.iter().all(|&s| s == rows[0]) {
            let end = rest[i..].iter().fold(rows[0], |s, &event| next(s, event));
            rows.fill(end);
            return;
        }
        if (i + 1).is_power_of_two() && rows.len() >= 4 && rest.len() - i >= 16 {
            let mut image = [0; MAX_IMAGE];
            if let Some(count) = project(rows, &mut image) {
                suffix(&mut image[..count], &rest[i..], next);
                for state in rows {
                    *state = image[*state];
                }
                return;
            }
        }
        for state in &mut *rows {
            *state = next(*state, a);
        }
    }
}

impl Summary<'_> {
    /// Consuming the exclusive handle finishes its original slot, regardless
    /// of job order. No rank, reply or completion bit is supplied by callers.
    pub fn run(self) {
        match (self.map, self.atoms) {
            (Map::Bits(result), Atoms::Bits(atoms)) => {
                *result = self.input.iter().fold(Bits::ID, |f, &a| f.then(atoms[a]));
            }
            (Map::Affine(result), Atoms::Affine(atoms)) => {
                let n = self.table.states();
                *result = self
                    .input
                    .iter()
                    .fold(Affine::ID, |f, &a| f.then(atoms[a], n));
            }
            (Map::All(rows), Atoms::All) => {
                // Reissued jobs start at the original ranks, never at the
                // contents of a partially computed or previously used map.
                let (&first, rest) = self.input.split_first().unwrap();
                for (start, state) in rows.iter_mut().enumerate() {
                    *state = self.table.at(start, first).next;
                }
                suffix(rows, rest, &mut |s, a| self.table.at(s, a).next);
            }
            _ => return,
        }
        *self.ready = true;
    }
}

impl<'a> Plan<'a> {
    pub fn compressed(&self) -> bool {
        !matches!(self.atoms, Atoms::All)
    }

    /// Only chunks without a completion marker are issued. A reissued
    /// handle recomputes the whole map from the same immutable input.
    pub fn summaries(&mut self) -> impl Iterator<Item = Summary<'_>> {
        let table = &self.program.global.table;
        let atoms = &self.atoms;
        self.chunks
            .iter_mut()
            .filter(|c| !c.ready)
            .map(move |c| Summary {
                table,
                atoms,
                input: c.input,
                map: &mut c.map,
                ready: &mut c.ready,
            })
    }

    /// Prefix evaluation costs one map lookup per chunk. Also charge each
    /// actual transition, the binary search for the initial rank and the
    /// final expansion into factors. No original state is modified here.
    pub fn begin<'r, 'p>(
        &self,
        target: &'r mut Run<'p>,
        budget: usize,
    ) -> Result<Replay<'a, 'r, 'p>> {
        if !core::ptr::eq(self.program, target.program()) {
            return Err(Error::Foreign);
        }
        let mut fuel = Fuel(budget);
        if self.size > 0 {
            fuel.spend(1, self.chunks.len())?;
            fuel.spend(1, self.size)?;
            fuel.spend(self.program.factors(), self.program.bits() as usize + 2)?;
        }
        if !self.chunks.iter().all(|c| c.ready) {
            return Err(Error::Incomplete);
        }
        let mut parts = reserve(self.chunks.len())?;
        if self.size > 0 {
            let mut rank = target.rank();
            for chunk in &self.chunks {
                let initial = rank;
                rank = chunk.map.predict(rank, self.program.states())?;
                parts.push(Part {
                    input: chunk.input,
                    initial,
                    end: rank,
                    observed: None,
                });
            }
        }
        Ok(Replay {
            target,
            parts,
            output: fill(self.size, 0)?,
        })
    }
}

struct Part<'a> {
    input: &'a [usize],
    initial: usize,
    end: usize,
    observed: Option<usize>,
}

#[must_use = "Dropping an uncommitted replay preserves the prior continuation"]
pub struct Replay<'a, 'r, 'p> {
    target: &'r mut Run<'p>,
    parts: Vec<Part<'a>>,
    output: Vec<u64>,
}

pub struct Emit<'a> {
    table: &'a Table,
    input: &'a [usize],
    initial: usize,
    output: &'a mut [u64],
    observed: &'a mut Option<usize>,
}

impl Emit<'_> {
    pub fn run(self) {
        let mut state = self.initial;
        for (&a, reply) in self.input.iter().zip(self.output) {
            let step = self.table.at(state, a);
            *reply = step.output;
            state = step.next;
        }
        *self.observed = Some(state);
    }
}

impl Replay<'_, '_, '_> {
    /// Disjoint output slices in original order. Even a completed interval
    /// must consume its slice when reissuing later work.
    pub fn jobs(&mut self) -> impl Iterator<Item = Emit<'_>> {
        let table = &self.target.program.global.table;
        let mut remaining = self.output.as_mut_slice();
        self.parts.iter_mut().filter_map(move |part| {
            let (output, rest) = core::mem::take(&mut remaining).split_at_mut(part.input.len());
            remaining = rest;
            if part.observed.is_some() {
                return None;
            }
            Some(Emit {
                table,
                input: part.input,
                initial: part.initial,
                output,
                observed: &mut part.observed,
            })
        })
    }

    /// No output or new continuation escapes until every independently
    /// replayed interval confirms its predicted endpoint.
    pub fn commit(self) -> Result<Vec<u64>> {
        for part in &self.parts {
            if part.observed.ok_or(Error::Incomplete)? != part.end {
                return Err(Error::Certificate);
            }
        }
        if let Some(last) = self.parts.last() {
            *self.target = self.target.program.restore(last.end)?;
        }
        Ok(self.output)
    }
}

#[test]
fn reissued_full_map_overwrites_previous_endpoints_after_losing_completion() {
    use super::Step;
    // Ranks 0 and 1 exchange places, and rank 2 joins rank 1's path.
    // On three states this is neither an affine map nor a constant.
    let cells = [
        Step { next: 1, output: 0 },
        Step { next: 0, output: 1 },
        Step { next: 0, output: 2 },
    ];
    let p = Program::compile(1, &cells, 1024).unwrap();
    assert_eq!(p.states(), 3);
    // Shape 2 + events 4 + certification 5 + slots 6 + transitions 12.
    let mut plan = p.chunks(&[0; 4], &[1, 3], 29).unwrap();
    assert!(!plan.compressed());
    plan.summaries().for_each(Summary::run);
    for lost in [0, 1, 0] {
        assert_eq!(plan.summaries().count(), 0);
        plan.chunks[lost].ready = false;
        let mut untouched = p.start(0).unwrap();
        assert!(matches!(
            plan.begin(&mut untouched, 1024),
            Err(Error::Incomplete)
        ));
        assert_eq!(Some(untouched.rank()), p.class(0));
        assert_eq!(plan.summaries().count(), 1);
        plan.summaries().next().unwrap().run();
        for initial in 0..3 {
            let mut run = p.start(initial).unwrap();
            let mut batch = plan.begin(&mut run, 1024).unwrap();
            batch.jobs().for_each(Emit::run);
            let replies = batch.commit().unwrap();
            assert_eq!(replies.len(), 4);
            let mut raw = initial;
            for reply in replies {
                assert_eq!(reply, cells[raw].output);
                raw = cells[raw].next;
            }
            assert_eq!(Some(run.rank()), p.class(raw));
        }
    }
}

#[test]
fn affine_arithmetic_at_word_boundaries() {
    // No table this large is required to exercise both overflow paths.
    let high_bit = 1usize << (usize::BITS - 1);
    let split = 1usize << (usize::BITS / 2);
    for n in [
        split - 1,
        split,
        split + 1,
        high_bit,
        high_bit + 1,
        usize::MAX - 1,
        usize::MAX,
    ] {
        let f = Affine::propose(n - 2, n - 1, n); // -s - 2
        let g = Affine::propose(n - 1, 1, n); // -2s - 1
        assert_eq!(f.apply(n - 1, n), n - 1);
        assert_eq!(g.apply(n - 1, n), 1);
        let fg = f.then(g, n);
        let gf = g.then(f, n);
        assert_eq!((fg.scale, fg.shift), (2, 3));
        assert_eq!((gf.scale, gf.shift), (2, n - 1));
        assert_eq!(fg.apply(n - 1, n), 1);
        assert_eq!(gf.apply(n - 1, n), n - 3);
    }
}

#[test]
fn invalid_summary_words_cannot_start_an_out_of_range_replay() {
    use super::Step;
    let p = Program::compile(
        1,
        &[Step { next: 0, output: 0 }, Step { next: 0, output: 1 }],
        1024,
    )
    .unwrap();
    let mut x = p.start(1).unwrap();
    let mut plan = p.chunks(&[0, 0], &[1, 1], 1024).unwrap();
    plan.summaries().for_each(Summary::run);
    // This explicitly corrupts private summaries. Inputs and the transition
    // table remain trusted. No job or response can escape the failed begin.
    for bad in [
        Map::Bits(Bits { keep: 0, flip: 2 }),
        Map::Affine(Affine {
            scale: usize::MAX,
            shift: 0,
        }),
        Map::Affine(Affine {
            scale: 1,
            shift: usize::MAX,
        }),
        Map::All(Vec::new()),
        Map::All(Vec::from([1, 2])),
    ] {
        plan.chunks[0].map = bad;
        assert!(matches!(plan.begin(&mut x, 1024), Err(Error::Certificate)));
        assert_eq!(x.rank(), 1);
    }
    assert_eq!(
        Map::Affine(Affine {
            scale: usize::MAX,
            shift: usize::MAX
        })
        .predict(2, 3),
        Err(Error::Certificate)
    );
    assert_eq!(Map::Bits(Bits::ID).predict(1, 1), Err(Error::Certificate));
    assert_eq!(Map::All(Vec::new()).predict(0, 0), Err(Error::Certificate));
}

#[test]
fn bad_intermediate_summary_aborts_even_if_last_rank_agrees() {
    use super::Step;
    let p = Program::compile(
        1,
        &[Step { next: 0, output: 0 }, Step { next: 0, output: 1 }],
        1024,
    )
    .unwrap();
    let mut x = p.start(1).unwrap();
    let mut plan = p.chunks(&[0, 0], &[1, 1], 1024).unwrap();
    plan.summaries().for_each(Summary::run);
    // Every actual transition ends in zero. A forged first end changes the
    // next reply without changing the last end, so a final-only check fails.
    plan.chunks[0].map = Map::Bits(Bits::ID);
    let mut work = plan.begin(&mut x, 1024).unwrap();
    work.jobs().for_each(Emit::run);
    assert_eq!(work.commit(), Err(Error::Certificate));
    assert_eq!(x.rank(), 1);
}
