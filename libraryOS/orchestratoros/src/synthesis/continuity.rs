//! Compile a complete Mealy table once. Recover, split, fuse, move, copy,
//! or upgrade a continuation without retaining its execution history.
//!
//! The only input is the *complete* transition relation. Every event
//! returns a stable symbol for its whole observation, including any ordered
//! intent. Do not execute external effects in a worker. A single authority
//! must settle those intents separately. Ambient clocks, hidden storage
//! and unmodelled observations invalidate this contract.
//!
//! Comparing just today's outputs is insufficient for both splitting and
//! updating.

use alloc::vec::Vec;
use core::cmp::Ordering;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod binary_tables;
pub mod chunks;
mod compile;
pub mod reachable;
mod replay;
mod update;
pub use update::{Conflict, Migration};

/// Row-major input, one row per possible starting state. The caller
/// provides a stable interpretation for event and output numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub next: usize,
    pub output: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Budget,
    Allocation,
    Certificate,
    Incomplete,
    Foreign,
}

type Result<T> = core::result::Result<T, Error>;

/// A table-volume budget, not a deadline. Each refinement round is
/// charged for its input volume, each conflict test for all starts,
/// and each reachable pair in an equivalence search for its edges.
/// Sorting a charged volume can take O(log n) comparisons per entry.
struct Fuel(usize);

impl Fuel {
    fn spend(&mut self, states: usize, events: usize) -> Result<()> {
        let cost = states.checked_mul(events).ok_or(Error::Budget)?;
        self.0 = self.0.checked_sub(cost).ok_or(Error::Budget)?;
        Ok(())
    }
}

fn reserve<T>(size: usize) -> Result<Vec<T>> {
    let mut slots = Vec::new();
    slots
        .try_reserve_exact(size)
        .map_err(|_| Error::Allocation)?;
    Ok(slots)
}

fn fill<T: Copy>(size: usize, value: T) -> Result<Vec<T>> {
    let mut slots = reserve(size)?;
    slots.resize(size, value);
    Ok(slots)
}

fn indices(n: usize) -> Result<Vec<usize>> {
    let mut v = reserve(n)?;
    v.extend(0..n);
    Ok(v)
}

struct Table {
    width: usize,
    cells: Vec<Step>,
}

impl Table {
    fn states(&self) -> usize {
        self.cells.len() / self.width
    }
    fn at(&self, s: usize, a: usize) -> Step {
        self.cells[s * self.width + a]
    }
}

struct Factor {
    /// One class for each global state. This is an immutable lookup table.
    map: Vec<usize>,
    table: Table,
}

#[derive(Clone, Copy)]
struct Route {
    part: usize,
    column: usize,
}

/// Reusable, immutable. Identical rows in different contexts share no
/// execution rights. The hash binds the input table, not the meaning of
/// its symbols or the freshness of any application-level checkpoint.
pub struct Program {
    global: Factor,
    route: Vec<Route>,
    factors: Vec<Factor>,
    /// Global state numbers ordered by their joint local codes. The
    /// image can be smaller than the Cartesian product of the factors.
    order: Vec<usize>,
    binding: [u8; 32],
}

/// Only pure state. Owning two continuations never duplicates a channel.
pub struct Run<'p> {
    program: &'p Program,
    slots: Vec<usize>,
}

impl Program {
    pub fn compile(events: usize, rows: &[Step], budget: usize) -> Result<Self> {
        compile::compile(events, rows, &mut Fuel(budget))
    }
    // Drop the dependency graph after compilation for the compact typed
    // facade. Its independent pair checker validates the typed lowering.
    pub(super) fn into_global(self) -> (Vec<usize>, Vec<Step>) {
        (self.global.map, self.global.table.cells)
    }
    pub fn events(&self) -> usize {
        self.route.len()
    }
    pub fn starts(&self) -> usize {
        self.global.map.len()
    }
    pub fn states(&self) -> usize {
        self.global.table.states()
    }
    pub fn factors(&self) -> usize {
        self.factors.len()
    }
    pub fn local_states(&self, part: usize) -> Option<usize> {
        Some(self.factors.get(part)?.table.states())
    }
    pub fn owner(&self, event: usize) -> Option<usize> {
        Some(self.route.get(event)?.part)
    }
    pub fn class(&self, raw: usize) -> Option<usize> {
        self.global.map.get(raw).copied()
    }
    pub fn bits(&self) -> u32 {
        usize::BITS - (self.states() - 1).leading_zeros()
    }
    pub fn start(&self, raw: usize) -> Result<Run<'_>> {
        self.restore(self.class(raw).ok_or(Error::Invalid)?)
    }
    /// For trusted, in-memory ranks. Use recover for untrusted rows.
    pub fn restore(&self, rank: usize) -> Result<Run<'_>> {
        if rank >= self.states() {
            return Err(Error::Invalid);
        }
        let mut slots = reserve(self.factors())?;
        slots.extend(self.factors.iter().map(|f| f.map[rank]));
        Ok(Run {
            program: self,
            slots,
        })
    }
    fn lookup(&self, slots: &[usize]) -> Option<usize> {
        if slots.len() != self.factors() {
            return None;
        }
        let index = self
            .order
            .binary_search_by(|&rank| {
                self.factors
                    .iter()
                    .map(|f| f.map[rank])
                    .cmp(slots.iter().copied())
            })
            .ok()?;
        Some(self.order[index])
    }
    /// Also bind the caller's event/output schema and job identity.
    fn domain(&self, context: [u8; 32]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"kagiroi.continuation.v1");
        h.update(context);
        h.update(self.binding);
        h.finalize().into()
    }
    /// The trusted seal and the expected generation must come from an
    /// independent current authority. A stale but consistent set of all
    /// three cannot be distinguished from the original past.
    pub fn recover(
        &self,
        context: [u8; 32],
        generation: u64,
        seal: &super::repair::Seal,
        rows: &[Option<Vec<u8>>],
    ) -> Result<Run<'_>> {
        let bytes = seal
            .recover(self.domain(context), generation, rows)
            .map_err(|e| match e {
                super::repair::Error::Allocation => Error::Allocation,
                _ => Error::Foreign,
            })?;
        let len = self.bits().div_ceil(8) as usize;
        if bytes.len() != len {
            return Err(Error::Invalid);
        }
        let mut raw = [0u8; core::mem::size_of::<usize>()];
        raw[..len].copy_from_slice(&bytes);
        self.restore(usize::from_le_bytes(raw))
    }
}

impl<'p> Run<'p> {
    pub fn program(&self) -> &'p Program {
        self.program
    }
    pub fn rank(&self) -> usize {
        self.program
            .lookup(&self.slots)
            .expect("closed image of the certified product")
    }
    pub fn branch(&self) -> Result<Run<'p>> {
        self.program.restore(self.rank())
    }
    pub fn advance(&mut self, event: usize) -> Option<u64> {
        let r = *self.program.route.get(event)?;
        let slot = &mut self.slots[r.part];
        let step = self.program.factors[r.part].table.at(*slot, r.column);
        *slot = step.next;
        Some(step.output)
    }
    /// The number of application bits depends only on the observable
    /// classes. Byte padding and the independent seal cost extra space.
    pub fn archive(
        &self,
        context: [u8; 32],
        generation: u64,
        data: u8,
        parity: u8,
    ) -> core::result::Result<super::repair::Archive, super::repair::Error> {
        let len = self.program.bits().div_ceil(8) as usize;
        super::repair::Archive::encode(
            self.program.domain(context),
            generation,
            &self.rank().to_le_bytes()[..len],
            data,
            parity,
        )
    }
}

#[cfg(test)]
mod tests;
