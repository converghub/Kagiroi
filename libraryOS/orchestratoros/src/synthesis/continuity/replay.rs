//! Generate a shortest restart transcript for a pure finite machine.
//!
//! After a fresh start in the declared class, feed the inputs privately and
//! check every output before exposing the new instance. Discard that instance
//! on any mismatch. Never dispatch intents from this transcript. A physical
//! device, an implicit clock or an effectful application cannot be restarted
//! this way. Transcript agreement alone does not establish model fidelity.
//!
//! The index is shared by all runs from the same initial class. Only the
//! current rank is needed per checkpoint. Old inputs are never consulted.

use super::{Error, Fuel, Program, Result, Run, Table, fill, reserve};
use alloc::vec::Vec;

/// One input number and the exact observation symbol expected on replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayStep {
    pub input: usize,
    pub output: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Unreachable,
    Start,
    Via {
        distance: usize,
        from: usize,
        step: ReplayStep,
    },
}

impl Entry {
    fn distance(self) -> Option<usize> {
        match self {
            Self::Unreachable => None,
            Self::Start => Some(0),
            Self::Via { distance, .. } => Some(distance),
        }
    }
}

pub struct ReplayIndex<'p> {
    program: &'p Program,
    start: usize,
    tree: Vec<Entry>,
}

// Charge for the whole quotient, even when some classes are unreachable.
// Each pass charges one row and its edges. Reject before reserving memory.
fn charge(q: usize, width: usize, budget: usize) -> Result<()> {
    let mut fuel = Fuel(budget);
    for _ in 0..2 {
        fuel.spend(q, width)?;
        fuel.spend(q, 1)?;
    }
    Ok(())
}

impl Program {
    /// Build and check a shortest-word index from a raw initial state.
    /// For q observable classes and m inputs this needs 2q(m+1) budget
    /// units, O(qm) time and O(q) extra space, independent of uptime.
    pub fn replay_from(&self, start_raw: usize, budget: usize) -> Result<ReplayIndex<'_>> {
        let start = self.class(start_raw).ok_or(Error::Invalid)?;
        let table = &self.global.table;
        let q = table.states();
        charge(q, table.width, budget)?;
        let mut tree = fill(q, Entry::Unreachable)?;
        let mut order = reserve(q)?;
        let mut position = fill(q, usize::MAX)?;
        tree[start] = Entry::Start;
        order.push(start);
        let mut head = 0;
        while head < order.len() {
            let s = order[head];
            head += 1;
            let depth = tree[s].distance().ok_or(Error::Certificate)?;
            for input in 0..table.width {
                let edge = table.at(s, input);
                if tree[edge.next] == Entry::Unreachable {
                    tree[edge.next] = Entry::Via {
                        distance: depth.checked_add(1).ok_or(Error::Budget)?,
                        from: s,
                        step: ReplayStep {
                            input,
                            output: edge.output,
                        },
                    };
                    order.push(edge.next);
                }
            }
        }
        check(table, start, &tree, &order, &mut position)?;
        Ok(ReplayIndex {
            program: self,
            start,
            tree,
        })
    }
}

// Verify a distance potential and a matching rooted tree, without running
// another shortest-path search. Each parent edge realizes distance d in d
// steps by induction. Every outgoing edge satisfies d(next) <= d(here)+1,
// so no word can arrive in fewer steps. Closure rules out missing classes.
// Among ties, children follow (parent position, input) order and every
// incoming edge is at least that pair. This certifies shortlex order.
fn check(
    table: &Table,
    start: usize,
    tree: &[Entry],
    order: &[usize],
    position: &mut [usize],
) -> Result<()> {
    if tree.len() != table.states()
        || position.len() != tree.len()
        || tree.get(start) != Some(&Entry::Start)
        || order.first() != Some(&start)
    {
        return Err(Error::Certificate);
    }
    position.fill(usize::MAX);
    let mut last = None;
    for (index, &s) in order.iter().enumerate() {
        let slot = position.get_mut(s).ok_or(Error::Certificate)?;
        if *slot != usize::MAX {
            return Err(Error::Certificate);
        }
        *slot = index;
        if s == start {
            continue;
        }
        let Entry::Via {
            distance,
            from,
            step,
        } = tree[s]
        else {
            return Err(Error::Certificate);
        };
        if distance == 0
            || distance >= tree.len()
            || from >= tree.len()
            || position[from] >= index
            || tree[from].distance() != Some(distance - 1)
            || step.input >= table.width
        {
            return Err(Error::Certificate);
        }
        let edge = table.at(from, step.input);
        let key = (position[from], step.input);
        if edge.next != s || edge.output != step.output || last.is_some_and(|k| k >= key) {
            return Err(Error::Certificate);
        }
        last = Some(key);
    }
    for (s, &entry) in tree.iter().enumerate() {
        let Some(d) = entry.distance() else {
            continue;
        };
        if position[s] == usize::MAX {
            return Err(Error::Certificate);
        }
        let limit = d.checked_add(1).ok_or(Error::Certificate)?;
        for input in 0..table.width {
            let next = table.at(s, input).next;
            let dest = *tree.get(next).ok_or(Error::Certificate)?;
            if dest.distance().is_none_or(|n| n > limit) {
                return Err(Error::Certificate);
            }
            if let Entry::Via { from, step, .. } = dest {
                let parent = *position.get(from).ok_or(Error::Certificate)?;
                if (parent, step.input) > (position[s], input) {
                    return Err(Error::Certificate);
                }
            }
        }
    }
    Ok(())
}

impl ReplayIndex<'_> {
    fn target(&self, run: &Run<'_>) -> Result<(usize, usize)> {
        if !core::ptr::eq(self.program, run.program()) {
            return Err(Error::Foreign);
        }
        let rank = self.program.lookup(&run.slots).ok_or(Error::Certificate)?;
        let node = self.tree.get(rank).ok_or(Error::Certificate)?;
        let distance = node.distance().ok_or(Error::Invalid)?;
        if distance >= self.tree.len() {
            return Err(Error::Certificate);
        }
        Ok((rank, distance))
    }

    /// Select the lexicographically first shortest word. The length is
    /// at most q-1. A class outside the initial closure returns Invalid.
    pub fn restore(&self, target: &Run<'_>) -> Result<Vec<ReplayStep>> {
        let (mut at, distance) = self.target(target)?;
        let mut word = reserve(distance)?;
        for _ in 0..distance {
            let Some(&Entry::Via { from, step, .. }) = self.tree.get(at) else {
                return Err(Error::Certificate);
            };
            word.push(step);
            at = from;
        }
        if at != self.start {
            return Err(Error::Certificate);
        }
        word.reverse();
        self.verify(target, &word)?;
        Ok(word)
    }

    /// Check a complete private transcript, including responses. The
    /// factored interpreter must agree with the chosen quotient path.
    pub fn verify(&self, target: &Run<'_>, observed: &[ReplayStep]) -> Result<()> {
        let (rank, distance) = self.target(target)?;
        if observed.len() != distance {
            return Err(Error::Certificate);
        }
        let mut run = self.program.restore(self.start)?;
        let mut s = self.start;
        for &actual in observed {
            if run.advance(actual.input) != Some(actual.output) {
                return Err(Error::Certificate);
            }
            let next = self.program.global.table.at(s, actual.input).next;
            if !matches!(
                self.tree.get(next),
                Some(&Entry::Via { from, step, .. }) if from == s && step == actual
            ) {
                return Err(Error::Certificate);
            }
            s = next;
        }
        if s != rank || run.rank() != rank {
            return Err(Error::Certificate);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
