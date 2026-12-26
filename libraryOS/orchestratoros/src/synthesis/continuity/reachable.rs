//! Register the pure transition of a finite feature without numbering its
//! states. Explore from every admitted start, breadth first in event order.
//!
//! Equality must cover everything the transition reads. The caller supplies
//! the complete alphabet and stable, distinct observation symbols. Include
//! a read event when the current state is observable without another edit.
//! Do not make requests or read live data in either callback. External
//! parameters and callback versions belong to the caller's archive context.
//!
//! Every reached state is visited once. Following any word from a seed stays
//! inside the completed table by induction on its length. Program checks
//! that each row and output survives quotienting and factorization. Thus a
//! representative can replace a raw state for all registered future words.
//! Exhaustion before closure returns no program. Unregistered operations
//! require extending the alphabet and checking migration first.

use super::{Conflict, Error, Fuel, Migration, Program, Result, Run, Step, reserve};
use alloc::vec::Vec;

pub struct Reachable<S, A> {
    program: Program,
    starts: Vec<S>,
    events: Vec<A>,
}

fn insert<S: Copy + Eq>(rows: &mut Vec<S>, state: S, fuel: &mut Fuel) -> Result<usize> {
    fuel.spend(rows.len(), 1)?;
    if let Some(i) = rows.iter().position(|s| *s == state) {
        return Ok(i);
    }
    fuel.spend(1, 1)?;
    rows.try_reserve(1).map_err(|_| Error::Allocation)?;
    let id = rows.len();
    rows.push(state);
    Ok(id)
}

// Reject both accidental collisions and an inconsistent encoding of the
// same observation. Never infer equality just from a digest or discriminant.
fn note<O: Copy + Eq>(
    seen: &mut Vec<(O, u64)>,
    value: O,
    code: u64,
    fuel: &mut Fuel,
) -> Result<()> {
    fuel.spend(seen.len(), 1)?;
    for &(old, key) in seen.iter() {
        if (value == old) != (code == key) {
            return Err(Error::Invalid);
        }
        if code == key {
            return Ok(());
        }
    }
    seen.try_reserve(1).map_err(|_| Error::Allocation)?;
    seen.push((value, code));
    Ok(())
}

impl<S: Copy + Eq, A: Copy + Eq> Reachable<S, A> {
    /// Charge for event checks, state and symbol scans, and one step per
    /// cell before handing the remaining volume to Program. As with any
    /// supplied Eq implementation, this does not bound callback cost.
    pub fn compile<O: Copy + Eq>(
        seeds: &[S],
        events: &[A],
        budget: usize,
        step: impl Fn(S, A) -> (S, O),
        encode: impl Fn(O) -> u64,
    ) -> Result<Self> {
        if seeds.is_empty() || events.is_empty() {
            return Err(Error::Invalid);
        }
        let mut fuel = Fuel(budget);
        fuel.spend(events.len(), events.len())?;
        if events
            .iter()
            .enumerate()
            .any(|(i, a)| events[..i].contains(a))
        {
            return Err(Error::Invalid);
        }
        let mut starts = Vec::new();
        for &seed in seeds {
            insert(&mut starts, seed, &mut fuel)?;
        }
        let mut rows = Vec::new();
        let mut seen = Vec::new();
        let mut index = 0;
        while index < starts.len() {
            let state = starts[index];
            fuel.spend(1, events.len())?;
            rows.try_reserve(events.len())
                .map_err(|_| Error::Allocation)?;
            for &a in events {
                let (target, value) = step(state, a);
                let output = encode(value);
                note(&mut seen, value, output, &mut fuel)?;
                let next = insert(&mut starts, target, &mut fuel)?;
                rows.push(Step { next, output });
            }
            index += 1;
        }
        drop(seen);
        let program = Program::compile(events.len(), &rows, fuel.0)?;
        let mut alphabet = reserve(events.len())?;
        alphabet.extend_from_slice(events);
        Ok(Self {
            program,
            starts,
            events: alphabet,
        })
    }

    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Decode source-state indices and target words in migration witnesses.
    pub fn discovered(&self) -> &[S] {
        &self.starts
    }

    pub fn alphabet(&self) -> &[A] {
        &self.events
    }

    /// Match typed states and operations regardless of enumeration order.
    /// Observation codes must retain their meaning across versions. For a
    /// change of schema use Program::migration with explicit translations.
    pub fn migration_to<'a, 'b>(
        &'a self,
        target: &'b Self,
        budget: usize,
    ) -> core::result::Result<Migration<'a, 'b>, Conflict> {
        let mut fuel = Fuel(budget);
        fuel.spend(self.starts.len(), target.starts.len())?;
        fuel.spend(self.events.len(), target.events.len())?;
        let mut translate = reserve(self.starts.len())?;
        let mut include = reserve(self.events.len())?;
        for &s in &self.starts {
            translate.push(target.raw(s).ok_or(Error::Invalid)?);
        }
        for &a in &self.events {
            include.push(target.column(a).ok_or(Error::Invalid)?);
        }
        self.program
            .migration(target.program(), &translate, &include, fuel.0)
    }

    /// Index in the raw (pre-quotient) table, also used to map updates.
    pub fn raw(&self, state: S) -> Option<usize> {
        self.starts.iter().position(|s| *s == state)
    }

    pub fn column(&self, event: A) -> Option<usize> {
        self.events.iter().position(|a| *a == event)
    }

    pub fn start(&self, state: S) -> Result<Run<'_>> {
        self.program.start(self.raw(state).ok_or(Error::Invalid)?)
    }

    pub fn advance(&self, run: &mut Run<'_>, event: A) -> Result<u64> {
        if !core::ptr::eq(run.program(), self.program()) {
            return Err(Error::Foreign);
        }
        run.advance(self.column(event).ok_or(Error::Invalid)?)
            .ok_or(Error::Certificate)
    }

    /// Pick a raw representative of this exact program's recovered rank.
    /// Caches or other differences invisible to all events may be lost.
    pub fn representative(&self, run: &Run<'_>) -> Result<S> {
        if !core::ptr::eq(run.program(), self.program()) {
            return Err(Error::Foreign);
        }
        let rank = run.rank();
        let raw = (0..self.starts.len())
            .find(|&i| self.program.class(i) == Some(rank))
            .ok_or(Error::Certificate)?;
        Ok(self.starts[raw])
    }
}

#[cfg(test)]
mod tests;
