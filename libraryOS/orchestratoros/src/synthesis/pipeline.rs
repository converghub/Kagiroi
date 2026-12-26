//! Exact synthesis for an ordered chain of any addressable length.
//!
//! The objective is peak group bytes plus logical bytes crossing a cut in
//! one round. Ties prefer a smaller peak. Only adjacent transfers contribute.
//! Splitting an arbitrary owner into maximal consecutive runs preserves
//! *every* cut on this chain, decreases no separation and never increases
//! the peak or a grant set. An interval optimum is therefore optimal even
//! among unrestricted partitions of this chain.
//! For traffic that skips stages use the general graph solver instead.
//!
//! For a fixed peak cap, permitted intervals form a DAG on boundaries.
//! The producer minimizes transfer cost over prefixes and the checker over
//! suffixes. Both eliminate bands of caps but use different certificates.
//! They use linear scratch space. At most O(n²) distinct interval widths
//! bound the number of sweeps: O(n³) producer and O(n³ log n) checker,
//! plus reading the separation list. Neither enumerates partitions.
//!
//! Widths price a declared working set. They do not measure RSS or create
//! backups. Owners here are in-process groups of trusted handlers. No kernel
//! capabilities are issued, and a split cannot revoke prior observations.

use alloc::vec::Vec;

mod checker;
mod runtime;
mod search;

pub use checker::verify;
pub use runtime::Pipeline;
pub use search::propose;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stage {
    pub bytes: u32,
    pub needs: u32,
    pub ceiling: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Problem<'a> {
    pub epoch: u64,
    pub stages: &'a [Stage],
    /// Unordered pairs of distinct stage indices. Neither may share a
    /// group with the other. Duplicate or reversed edges are harmless.
    pub separate: &'a [(usize, usize)],
    /// Logical volume between stage i and stage i+1, including local edges.
    pub traffic: &'a [u64],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Overflow,
    Allocation,
    InvalidProof,
    NotOptimal,
}

impl Problem<'_> {
    fn limits(self) -> Result<(u64, u64), Error> {
        let n = self.stages.len();
        if n == 0
            || self.epoch == 0
            || self.traffic.len() != n - 1
            || self
                .separate
                .iter()
                .any(|&(i, j)| i >= n || j >= n || i == j)
        {
            return Err(Error::Invalid);
        }
        let mut floor = 0;
        let mut total = 0_u64;
        for s in self.stages {
            if s.needs & !s.ceiling != 0 {
                return Err(Error::Invalid);
            }
            floor = floor.max(u64::from(s.bytes));
            total = total
                .checked_add(u64::from(s.bytes))
                .ok_or(Error::Overflow)?;
        }
        Ok((floor, total))
    }
}

/// Untrusted. Ends are strictly increasing, exclusive, and include n.
/// Reusing the immutable input slice avoids a copy on every measurement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal<'a> {
    pub input: Problem<'a>,
    pub ends: Vec<usize>,
    pub peak: u64,
    pub crossing: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub end: usize,
    pub bytes: u64,
    /// Union of needs. No member may exceed its ceiling.
    pub grants: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    epoch: u64,
    peak: u64,
    crossing: u128,
    blocks: Vec<Block>,
}

impl Layout {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn peak(&self) -> u64 {
        self.peak
    }
    pub fn crossing(&self) -> u128 {
        self.crossing
    }
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }
}

fn reserved<T>(n: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
    Ok(v)
}

fn fill<T: Copy>(n: usize, value: T) -> Result<Vec<T>, Error> {
    let mut v = reserved(n)?;
    v.resize(n, value);
    Ok(v)
}

#[cfg(test)]
mod tests;
