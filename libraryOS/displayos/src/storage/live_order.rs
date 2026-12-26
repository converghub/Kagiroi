//! Exact instruction scheduling for small sets of last uses.
//!
//! Gate t leaves 8 + t - releases(t) slots live. At the k-th last use
//! (time t_k), 8 + t_k - k bounds the preceding occupancy from below.
//! Together with the initial and final sizes these bounds give the peak,
//! even when two values die at once. Summed occupancy equals the sum of
//! last-use times plus a constant independent of order.
//!
//! For any k values their consumers and dependencies must all have run
//! by release k. Conversely, take a chain of subsets and emit the newly
//! required gates of each prefix in topological order. All k values
//! are dead by that prefix, possibly earlier. Thus these bounds are tight
//! at the optimum. Enumerate subsets of values, keeping the old peak
//! and area as independent upper bounds.
use alloc::{vec, vec::Vec};

const MAX_RELEASES: usize = 11;
const MAX_GATES: usize = 56; // Even with no releases, 8 + 56 slots suffice.

pub(super) struct Order {
    pub order: Vec<u8>,
    pub peak: usize,
    pub area: usize,
}

// The caller supplies a verified straight-line program. Output signals,
// unused inputs and never-read intermediates are never released.
pub(super) fn schedule(
    rows: &[u8],
    code: &[(u8, u8)],
    (peak, area): (usize, usize),
) -> Option<Order> {
    let n = code.len();
    if n > MAX_GATES {
        return None;
    }
    let mut predecessors = vec![0u64; 256];
    let mut consumers = vec![0u64; 256];
    for (i, &(a, b)) in code.iter().enumerate() {
        let cone = (1u64 << i) | predecessors[a as usize] | predecessors[b as usize];
        predecessors[(a ^ b) as usize] = cone;
        consumers[a as usize] |= cone;
        consumers[b as usize] |= cone;
    }
    for &r in rows {
        consumers[r as usize] = 0;
    }
    consumers.retain(|&mask| mask != 0);
    let m = consumers.len();
    if m == 0 || m > MAX_RELEASES {
        return None;
    }
    let full = (1usize << m) - 1;
    let mut prefixes = vec![0u64; full + 1];
    for s in 1..=full {
        prefixes[s] = prefixes[s & (s - 1)] | consumers[s.trailing_zeros() as usize];
    }
    // At most 11 * 56 units. Invalid prefixes stay unreachable.
    let mut cost = vec![u16::MAX; full + 1];
    let mut last = vec![0u16; full + 1];
    cost[0] = 0;
    for cap in (8 + n - m).max(8)..=peak {
        for s in 1..=full {
            let time = prefixes[s].count_ones() as u16;
            cost[s] = u16::MAX;
            if 8 + usize::from(time) > cap + s.count_ones() as usize {
                continue;
            }
            let mut choices = s;
            while choices != 0 {
                let bit = 1usize << choices.trailing_zeros();
                let remaining = cost[s ^ bit];
                if remaining != u16::MAX && remaining + time < cost[s] {
                    cost[s] = remaining + time;
                    last[s] = bit as u16;
                }
                choices ^= bit;
            }
        }
        if cost[full] == u16::MAX {
            continue;
        }
        let total = 8 * n + n * (n + 1) / 2 + usize::from(cost[full]) - m * (n + 1);
        if total > area {
            continue;
        }
        if (cap, total) == (peak, area) {
            return None;
        }
        let mut batches = vec![((1u64 << n) - 1) ^ prefixes[full]];
        let mut s = full;
        while s != 0 {
            let prev = s ^ usize::from(last[s]);
            batches.push(prefixes[s] ^ prefixes[prev]);
            s = prev;
        }
        let mut ordered = Vec::with_capacity(n);
        for mut mask in batches.into_iter().rev() {
            while mask != 0 {
                ordered.push(mask.trailing_zeros() as u8);
                mask &= mask - 1;
            }
        }
        return Some(Order {
            order: ordered,
            peak: cap,
            area: total,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::layout::Layout;
    use super::*;

    #[test]
    fn a_lower_peak_must_not_buy_a_larger_area() {
        let rows = [3, 4, 6, 9, 54, 97, 139, 144, 147, 178];
        let graph = [
            (2, 4),
            (2, 32),
            (16, 34),
            (1, 2),
            (50, 128),
            (1, 32),
            (3, 128),
            (8, 131),
            (1, 8),
            (4, 50),
            (33, 178),
            (34, 178),
            (33, 64),
        ];
        let mut layout = Layout::train(&rows, &graph, [8, 1, 2]).unwrap();
        assert_eq!(layout.cost(), (11, 127));
        let relaxed = schedule(&rows, &graph, (11, 129)).unwrap();
        assert_eq!((relaxed.peak, relaxed.area), (10, 129));
        assert_eq!(relaxed.order, [3, 6, 7, 8, 5, 1, 2, 4, 12, 9, 11, 10, 0]);
        assert!(schedule(&rows, &graph, layout.cost()).is_none());
        layout.reschedule(&rows, &graph).unwrap();
        assert_eq!(layout.cost(), (11, 127));
    }

    #[test]
    fn simultaneous_release_and_duplicate_results_keep_the_same_meaning() {
        let code = [(1, 2), (4, 8), (3, 12), (16, 32), (48, 64)];
        let rows = [15, 112, 112, 128];
        let proposed = schedule(&rows, &code, (8, 40)).unwrap();
        assert_eq!(proposed.peak, 8);
        let ordered: Vec<_> = proposed.order.iter().map(|&i| code[i as usize]).collect();
        let mut layout = Layout::train(&rows, &ordered, [0; 3]).unwrap();
        layout.reschedule(&rows, &ordered).unwrap();
        assert_eq!(layout.cost(), (proposed.peak, proposed.area));
        let mut out = [0u64; 4];
        layout.evaluate(&[1, 2, 4, 8, 16, 32, 64, 128], &rows, |i, v| out[i] = v);
        assert_eq!(out, [15, 112, 112, 128]);
        assert!(schedule(&rows, &code, layout.cost()).is_none());
    }
}
