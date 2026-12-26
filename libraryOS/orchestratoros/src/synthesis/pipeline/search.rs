//! Prefix min-plus contraction. For each cap, the set of legal starts
//! of a block ending at j is a suffix of 0..j. Its lower bound never
//! decreases as j advances. The minimum queue discards each start once.
use super::{Error, Problem, Proposal, fill, reserved};
use alloc::{collections::VecDeque, vec::Vec};

fn starts(p: Problem<'_>) -> Result<Vec<usize>, Error> {
    let mut first = fill(p.stages.len(), 0)?;
    for &(a, b) in p.separate {
        let end = a.max(b);
        first[end] = first[end].max(a.min(b) + 1);
    }
    // One past the most recent incompatible partner for each right.
    let mut needed = [0; 32];
    let mut denied = [0; 32];
    let mut lower = 0;
    for (i, s) in p.stages.iter().enumerate() {
        for bit in 0..32 {
            if s.needs & (1 << bit) != 0 {
                lower = lower.max(denied[bit]);
                needed[bit] = i + 1;
            }
            if s.ceiling & (1 << bit) == 0 {
                lower = lower.max(needed[bit]);
                denied[bit] = i + 1;
            }
        }
        lower = lower.max(first[i]);
        first[i] = lower;
    }
    Ok(first)
}

/// Any k blocks pay at least the cheapest k-1 edges. The peak is at
/// least the rounded-up average and the largest stage. Minimize this
/// relaxation and try its width before wider caps. On
/// unit-width chains with uniform fees and no sharing restrictions
/// the first path attains the bound.
fn relaxation(p: Problem<'_>, floor: u64, total: u64) -> Result<(u128, u64), Error> {
    let mut fees = reserved(p.traffic.len())?;
    fees.extend_from_slice(p.traffic);
    fees.sort_unstable();
    let mut lower = (u128::MAX, u64::MAX);
    let mut paid = 0_u128;
    for k in 1..=p.stages.len() {
        let peak = floor.max(total.div_ceil(k as u64));
        lower = lower.min((paid + u128::from(peak), peak));
        if let Some(&fee) = fees.get(k - 1) {
            paid += u128::from(fee);
        }
    }
    Ok(lower)
}

pub fn propose(p: Problem<'_>) -> Result<Proposal<'_>, Error> {
    let (floor, total) = p.limits()?;
    let lower = relaxation(p, floor, total)?;
    let mut cap = lower.1;
    let mut seed = cap < total;
    let n = p.stages.len();
    let first = starts(p)?;
    let mut prefix = reserved(n + 1)?;
    prefix.push(0_u64);
    for (i, stage) in p.stages.iter().enumerate() {
        // Nonnegative partial sums are bounded by the checked total.
        prefix.push(prefix[i] + u64::from(stage.bytes));
    }
    let mut previous = fill(n + 1, 0)?;
    let mut queue = VecDeque::new();
    queue.try_reserve_exact(n).map_err(|_| Error::Allocation)?;
    let mut best = Proposal {
        input: p,
        ends: reserved(n)?,
        peak: 0,
        crossing: 0,
    };
    let mut score = (u128::MAX, u64::MAX);
    loop {
        queue.clear();
        let mut cost = 0_u128;
        for end in 1..=n {
            let start = end - 1;
            let fee = if start == 0 { 0 } else { p.traffic[start - 1] };
            // Each path price is a sum of at most n u64 values. Even
            // including its peak it fits u128 on 32- and 64-bit systems.
            let price = cost + u128::from(fee);
            while queue.back().is_some_and(|&(v, _)| v >= price) {
                queue.pop_back();
            }
            queue.push_back((price, start));
            while queue
                .front()
                .is_some_and(|&(_, i)| i < first[start] || prefix[end] - prefix[i] > cap)
            {
                queue.pop_front();
            }
            // Every singleton fits at or above the floor.
            (cost, previous[end]) = *queue.front().ok_or(Error::Invalid)?;
        }
        let mut peak = 0;
        let mut end = n;
        while end != 0 {
            let start = previous[end];
            peak = peak.max(prefix[end] - prefix[start]);
            end = start;
        }
        let key = (cost + u128::from(peak), peak);
        if key < score {
            score = key;
            best.peak = peak;
            best.crossing = cost;
            best.ends.clear();
            end = n;
            while end != 0 {
                best.ends.push(end);
                end = previous[end];
            }
            best.ends.reverse();
        }
        if score == lower || score.0 == 0 {
            return Ok(best);
        }
        if seed {
            // A competitor on price or peak has width < best price,
            // even if it can remove every transfer. Start a full sweep
            // below that upper bound, including widths above the seed.
            seed = false;
            cap = u128::from(total).min(score.0 - 1) as u64;
            if cap < floor {
                return Ok(best);
            }
            continue;
        }
        if peak == floor || (cost + u128::from(floor), floor) >= score {
            return Ok(best);
        }
        // The path attained 'cost' with this actual peak. Every path
        // in [peak,cap] pays at least 'cost'. No smaller peak can pay
        // less crossing traffic. Jump to the next unresolved band.
        let gap = score.0 - cost;
        let last = gap - u128::from(gap >= u128::from(score.1));
        cap = u128::from(peak - 1).min(last) as u64;
    }
}
