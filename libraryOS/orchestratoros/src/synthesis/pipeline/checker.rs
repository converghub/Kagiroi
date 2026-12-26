//! Independent of the producer: check interval contents directly, then
//! derive suffix potentials using a heap and a separate feasibility scan.
//! The proposal supplies neither the graph nor the caps to examine.
use super::{Block, Error, Layout, Problem, Proposal, fill, reserved};
use alloc::{collections::BinaryHeap, vec::Vec};
use core::cmp::Reverse;

/// Maximal legal end for each start, independent of block size. A pair
/// becomes forbidden when a later stage needs a denied right or denies
/// a required one. Sweep once per right, then close under containment.
fn stops(p: Problem<'_>) -> Result<Vec<usize>, Error> {
    let n = p.stages.len();
    let mut last = fill(n, n)?;
    for &(a, b) in p.separate {
        let begin = a.min(b);
        last[begin] = last[begin].min(a.max(b));
    }
    for bit in 0..32 {
        let mut need = n;
        let mut deny = n;
        for (i, s) in p.stages.iter().enumerate().rev() {
            if s.needs & (1 << bit) != 0 {
                last[i] = last[i].min(deny);
                need = i;
            } else if s.ceiling & (1 << bit) == 0 {
                last[i] = last[i].min(need);
                deny = i;
            }
        }
    }
    for i in (1..n).rev() {
        last[i - 1] = last[i - 1].min(last[i]);
    }
    Ok(last)
}

fn optimal(p: Problem<'_>, layout: &Layout, floor: u64, mut cap: u64) -> Result<(), Error> {
    let n = p.stages.len();
    let last = stops(p)?;
    let mut suffix = fill(n + 1, 0_u64)?;
    for i in (0..n).rev() {
        suffix[i] = suffix[i + 1] + u64::from(p.stages[i].bytes);
    }
    let mut heap = BinaryHeap::new();
    heap.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
    let total = u128::from(layout.peak) + layout.crossing;
    loop {
        heap.clear();
        heap.push(Reverse((0_u128, n)));
        let mut lower = 0;
        for i in (0..n).rev() {
            // A suffix end that has expired can never become eligible
            // again as the start moves left. Only the minimum is needed.
            while heap
                .peek()
                .is_some_and(|&Reverse((_, j))| j > last[i] || suffix[i] - suffix[j] > cap)
            {
                heap.pop();
            }
            let &Reverse((best, _)) = heap.peek().ok_or(Error::InvalidProof)?;
            lower = best;
            if i > 0 {
                heap.push(Reverse((best + u128::from(p.traffic[i - 1]), i)));
            }
        }
        if (lower + u128::from(cap), cap) < (total, layout.peak) {
            return Err(Error::NotOptimal);
        }
        // Every path with peak ≤ cap pays ≥ lower. To beat the candidate
        // on price or on a peak tie, its peak must be strictly below
        // cutoff.
        if lower > total {
            return Ok(());
        }
        let cutoff = total - lower + u128::from(lower > layout.crossing);
        if cutoff <= u128::from(floor) {
            return Ok(());
        }
        if cutoff > u128::from(cap) {
            return Err(Error::InvalidProof);
        }
        cap = (cutoff - 1) as u64;
    }
}

pub fn verify(p: Problem<'_>, proof: &Proposal<'_>) -> Result<Layout, Error> {
    let (floor, total) = p.limits()?;
    let n = p.stages.len();
    if proof.input != p || proof.ends.len() > n || proof.ends.last() != Some(&n) {
        return Err(Error::InvalidProof);
    }
    let mut blocks = reserved(proof.ends.len())?;
    let mut start = 0;
    let mut peak = 0;
    let mut crossing = 0_u128;
    let mut owner = fill(n, 0)?;
    for &end in &proof.ends {
        if end <= start || end > n {
            return Err(Error::InvalidProof);
        }
        let group = &p.stages[start..end];
        let grants = group.iter().fold(0, |v, s| v | s.needs);
        if group.iter().any(|s| grants & !s.ceiling != 0) {
            return Err(Error::InvalidProof);
        }
        owner[start..end].fill(start);
        let bytes = group.iter().map(|s| u64::from(s.bytes)).sum();
        peak = peak.max(bytes);
        if end < n {
            crossing += u128::from(p.traffic[end - 1]);
        }
        blocks.push(Block {
            start,
            end,
            bytes,
            grants,
        });
        start = end;
    }
    if peak != proof.peak
        || crossing != proof.crossing
        || p.separate.iter().any(|&(i, j)| owner[i] == owner[j])
    {
        return Err(Error::InvalidProof);
    }
    let layout = Layout {
        epoch: p.epoch,
        blocks,
        peak,
        crossing,
    };
    optimal(p, &layout, floor, total)?;
    Ok(layout)
}
