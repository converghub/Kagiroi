//! Choose one intermediate by projecting the next two XORs. A bit in
//! column w states whether an output becomes reachable with helper w.
//! Reuse one set of columns for every first helper v. This analysis emits
//! no circuits, tests no layouts, and cannot raise the trial budget.
use super::method::expr;
use alloc::{vec, vec::Vec};
use core::array::from_fn;

#[derive(Clone, Copy)]
struct Bits([u64; 4]);

impl Bits {
    const EMPTY: Self = Self([0; 4]);
    const ALL: Self = Self([u64::MAX; 4]);

    fn insert(&mut self, v: u8) {
        self.0[usize::from(v >> 6)] |= 1 << (v & 63);
    }

    fn remove(&mut self, v: u8) {
        self.0[usize::from(v >> 6)] &= !(1 << (v & 63));
    }

    fn has(self, v: u8) -> bool {
        self.0[usize::from(v >> 6)] & (1 << (v & 63)) != 0
    }

    fn shifted(known: &[u8], v: u8) -> Self {
        let mut bits = Self::EMPTY;
        for &k in known {
            bits.insert(k ^ v);
        }
        bits
    }

    fn union(self, other: Self) -> Self {
        Self(from_fn(|i| self.0[i] | other.0[i]))
    }

    fn intersect(self, other: Self) -> Self {
        Self(from_fn(|i| self.0[i] & other.0[i]))
    }

    fn any(self) -> bool {
        self.0 != [0; 4]
    }

    fn elements(self) -> impl Iterator<Item = u8> {
        self.0.into_iter().enumerate().flat_map(|(part, mut word)| {
            core::iter::from_fn(move || {
                if word == 0 {
                    return None;
                }
                let index = part * 64 + word.trailing_zeros() as usize;
                word &= word - 1;
                Some(index as u8)
            })
        })
    }
}

// Two outputs differing by d can each derive the other whenever d is
// known. For a triple g ^ h == z any two reachable outputs yield the third.
struct Relations {
    edges: Vec<[u8; 3]>,
    triples: Vec<[u8; 3]>,
    links: [u8; 256],
}

impl Relations {
    fn new(pending: &[u8], available: &[u8; 256]) -> Option<Self> {
        if !(1..=32).contains(&pending.len()) {
            return None;
        }
        let mut index = [u8::MAX; 256];
        for (i, &g) in pending.iter().enumerate() {
            if g == 0 || available[g as usize] != u8::MAX || index[g as usize] != u8::MAX {
                return None;
            }
            index[g as usize] = i as u8;
        }
        let mut rel = Self {
            edges: Vec::with_capacity(pending.len() * (pending.len() - 1) / 2),
            triples: Vec::new(),
            links: [0; 256],
        };
        for (i, &g) in pending.iter().enumerate() {
            for (j, &h) in pending[..i].iter().enumerate() {
                let d = g ^ h;
                let k = index[d as usize];
                if k != u8::MAX {
                    if (k as usize) < j {
                        rel.triples.push([i as u8, j as u8, k]);
                    }
                } else if available[d as usize] == 0 {
                    rel.edges.push([i as u8, j as u8, 0]);
                } else {
                    rel.edges.push([i as u8, j as u8, d]);
                    rel.links[d as usize] += 1;
                }
            }
        }
        Some(rel)
    }

    fn close(&self, live: &mut [Bits], first: u8) {
        self.propagate(live, |rows, i, j, d| {
            if d == 0 || d == first {
                if rows[i].0 == rows[j].0 {
                    return false;
                }
                let both = rows[i].union(rows[j]);
                rows[i] = both;
                rows[j] = both;
            } else {
                // Only the column whose helper equals d may cross.
                if rows[i].has(d) == rows[j].has(d) {
                    return false;
                }
                rows[i].insert(d);
                rows[j].insert(d);
            }
            true
        });
    }

    fn propagate(&self, live: &mut [Bits], cross: impl Fn(&mut [Bits], usize, usize, u8) -> bool) {
        // Each column advances independently and monotonically. A column
        // still changing must gain at least one output per pass.
        for _ in 0..live.len() {
            let mut changed = false;
            for &[a, b, d] in &self.edges {
                changed |= cross(live, a as usize, b as usize, d);
            }
            for &indices in &self.triples {
                let [a, b, c] = indices.map(usize::from);
                for part in 0..4 {
                    let (x, y, z) = (live[a].0[part], live[b].0[part], live[c].0[part]);
                    let both = (x & y) | (y & z) | (z & x);
                    if both != (x & y & z) {
                        live[a].0[part] |= both;
                        live[b].0[part] |= both;
                        live[c].0[part] |= both;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}

// Count reachable outputs vertically. Six bit planes hold counts 0..=32.
// Narrow the eligible columns by the most significant plane first.
fn best_columns(live: &[Bits], valid: Bits) -> (u8, u32) {
    let mut best = (0u8, 0u32);
    for (part, mut mask) in valid.0.into_iter().enumerate() {
        if mask == 0 {
            continue;
        }
        let mut planes = [0u64; 6];
        for row in live {
            let mut carry = row.0[part];
            for plane in &mut planes {
                if carry == 0 {
                    break;
                }
                let next = *plane & carry;
                *plane ^= carry;
                carry = next;
            }
        }
        let mut count = 0;
        for plane in planes.into_iter().rev() {
            count <<= 1;
            if mask & plane != 0 {
                mask &= plane;
                count |= 1;
            }
        }
        if count > best.0 {
            best = (count, mask.count_ones());
        } else if count == best.0 {
            best.1 += mask.count_ones();
        }
    }
    best
}

struct Projection<'a> {
    known: &'a [u8],
    pending: &'a [u8],
    pairs: Bits,
    allowed: Bits,
    direct: Bits,
    offsets: Vec<Bits>,
    initial: Vec<Bits>,
    relations: Relations,
}

impl<'a> Projection<'a> {
    fn new(known: &'a [u8], available: &[u8; 256], pending: &'a [u8]) -> Option<Self> {
        let relations = Relations::new(pending, available)?;
        let mut pairs = Bits::EMPTY;
        let mut allowed = Bits::ALL;
        allowed.remove(0);
        for &v in known.iter().chain(pending) {
            allowed.remove(v);
        }
        for v in 1..=u8::MAX {
            if matches!(available[v as usize], 1..=254) {
                pairs.insert(v);
            }
        }
        let offsets: Vec<_> = pending.iter().map(|&g| Bits::shifted(known, g)).collect();
        let mut initial: Vec<_> = offsets.iter().map(|row| row.intersect(pairs)).collect();
        let direct = initial.iter().fold(Bits::EMPTY, |x, &y| x.union(y));
        if direct.any() {
            relations.close(&mut initial, 0);
        }
        Some(Self {
            known,
            pending,
            pairs,
            allowed,
            direct,
            offsets,
            initial,
            relations,
        })
    }

    // For first helpers v opening nothing, overestimate what any second
    // helper w could unlock. A direct w can go first with at least the same
    // closure and strictly higher immediate span. Ignore those pairs only
    // when bounding v. Every surviving v is still scored with every legal w.
    fn indirect(&self, best_direct: u8, live: &mut [Bits]) -> Bits {
        // A seed goal g is either v ^ w for a ready w, or w ^ a for
        // w = v ^ b and known a, b. In both cases g ^ v is a ready pair:
        // it cannot be known, since v has no immediate opening.
        let indirect = Bits(from_fn(|i| self.pairs.0[i] & !self.direct.0[i]));
        let mut domain = Bits::EMPTY;
        for (&g, row) in self.pending.iter().zip(live.iter_mut()) {
            *row = Bits::EMPTY;
            for v in indirect.elements() {
                if self.pairs.has(g ^ v) {
                    row.insert(v);
                }
            }
            domain = domain.union(*row);
        }
        if best_direct == 0 || !domain.any() {
            return domain;
        }
        let openers = self.offsets.iter().fold(Bits::EMPTY, |x, &y| x.union(y));
        // Union possibilities from different w even when incompatible:
        // this can retain extra rows but cannot discard a winning row.
        self.relations.propagate(live, |rows, i, j, d| {
            if self.direct.has(d) || rows[i].0 == rows[j].0 {
                return false;
            }
            let allowed = if d == 0 {
                Bits::ALL
            } else if self.pairs.has(d) {
                // The edge label can be v itself, or a ready w with
                // v ^ w equal to a seed goal.
                let mut mask = Bits::shifted(self.pending, d);
                mask.insert(d);
                mask
            } else if openers.has(d) {
                // A new w has to be v ^ b and open a goal with a.
                Bits::shifted(self.known, d)
            } else {
                return false;
            };
            let add = Bits(from_fn(|k| (rows[i].0[k] ^ rows[j].0[k]) & allowed.0[k]));
            if !add.any() {
                return false;
            }
            rows[i] = rows[i].union(add);
            rows[j] = rows[j].union(add);
            true
        });
        let mut competitive = Bits::EMPTY;
        for v in domain.elements() {
            if live.iter().filter(|row| row.has(v)).count() > usize::from(best_direct) {
                competitive.insert(v);
            }
        }
        competitive
    }

    // Determine which second helpers can be computed from K, v and the
    // outputs already unlocked by v. Never use an output unlocked by w to
    // justify the same w. Then close the output relations for all w at once.
    fn second(&self, v: u8, live: &mut [Bits]) -> Bits {
        let mut valid = self.pairs.union(Bits::shifted(self.known, v));
        for (i, &g) in self.pending.iter().enumerate() {
            let mut next = self.offsets[i];
            next.insert(g ^ v);
            if self.initial[i].has(v) {
                valid = valid.union(next);
                for (j, &h) in self.pending[..i].iter().enumerate() {
                    if self.initial[j].has(v) {
                        valid.insert(g ^ h);
                    }
                }
                live[i] = Bits::ALL;
            } else {
                live[i] = next;
            }
        }
        valid = valid.intersect(self.allowed);
        valid.remove(v);
        self.relations.close(live, v);
        valid
    }
}

// Minimum number of currently known operands needed to express
// each output. With just the eight inputs, this is its Hamming weight.
fn distances(known: &[u8]) -> [u8; 256] {
    if known.len() == 8 {
        return from_fn(|x| x.count_ones() as u8);
    }
    let mut length = [u8::MAX; 256];
    let mut queue = Vec::with_capacity(256);
    length[0] = 0;
    queue.push(0u8);
    let mut head = 0;
    while head < queue.len() {
        let x = queue[head];
        head += 1;
        for &k in known {
            let v = x ^ k;
            if length[v as usize] == u8::MAX {
                length[v as usize] = length[x as usize] + 1;
                queue.push(v);
            }
        }
    }
    length
}

/// The frontier records zero for known signals, 1..=254 for the smaller
/// operand of an available pair, and 255 for an unreachable signal.
pub(super) fn choose(
    known: &[u8],
    available: &[u8; 256],
    pending: &[u8],
    basis: &[u8],
    donor: &[u8],
    policy: [u8; 3],
) -> Option<u8> {
    let [left, right, _] = policy;
    let view = Projection::new(known, available, pending)?;
    let direct = view.direct;
    let pairs = view.pairs;
    let done = view.initial.iter().fold(pairs, |x, &y| x.intersect(y));
    let features = |v: u8| {
        let span = view.initial.iter().filter(|row| row.has(v)).count() as i64;
        let reach = view.offsets.iter().filter(|row| row.has(v)).count() as i64;
        let affinity = i64::from(view.relations.links[v as usize]);
        let weight = i64::from(v.count_ones());
        let input = [
            span,
            reach,
            affinity,
            i64::from(basis.contains(&v)),
            i64::from(donor.contains(&v)),
            weight,
            8 - weight,
            1,
        ];
        (span, reach, affinity, expr(left, input), expr(right, input))
    };
    let first = if done.any() { done } else { direct };
    if first.any()
        || pairs
            .elements()
            .any(|v| pending.iter().any(|&g| pairs.has(g ^ v)))
    {
        let mut live = vec![Bits::EMPTY; if done.any() { 0 } else { pending.len() }];
        let mut best = None;
        let mut maximum = 0;
        let mut full_prefix = (0, 0, 0);
        for opening in [true, false] {
            let domain = if opening {
                first
            } else if usize::from(maximum) == pending.len() {
                // No indirect helper can match the positive immediate span.
                break;
            } else {
                view.indirect(maximum, &mut live)
            };
            for v in domain.elements() {
                // A full solution attains the largest possible count.
                // Equal prefixes still need their exact tie breakers.
                let (span, reach, affinity, x, y) = features(v);
                let prefix = (span, affinity, reach);
                if prefix < full_prefix {
                    continue;
                }
                let (count, ties) = if done.any() {
                    (pending.len() as u8, 1)
                } else {
                    let valid = view.second(v, &mut live);
                    best_columns(&live, valid)
                };
                if count == 0 {
                    continue;
                }
                maximum = maximum.max(count);
                if usize::from(count) == pending.len() {
                    full_prefix = prefix;
                }
                let key = (count, prefix, ties, x, y, core::cmp::Reverse(v));
                if best.is_none_or(|(other, _)| key > other) {
                    best = Some((key, v));
                }
            }
        }
        if let Some((_, v)) = best {
            return Some(v);
        }
    }

    // No two-step opening. Prefer moves shortening the largest number
    // of currently long shortest paths, then the longest paths.
    let distance = distances(known);
    pairs.elements().max_by_key(|&v| {
        let (_, _, affinity, x, y) = features(v);
        let (mut savings, mut distant) = (0u8, 0u32);
        for (i, &g) in pending.iter().enumerate() {
            let d = distance[g as usize];
            if d > 3 && distance[(g ^ v) as usize] <= d - 2 && !view.initial[i].has(v) {
                savings += 1;
                distant += u32::from(d - 2);
            }
        }
        (savings, distant, affinity, x, y, core::cmp::Reverse(v))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUTS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

    fn frontier(known: &[u8]) -> [u8; 256] {
        let mut first = [u8::MAX; 256];
        for (i, &v) in known.iter().enumerate() {
            first[v as usize] = 0;
            for &k in &known[..i] {
                let a = &mut first[(k ^ v) as usize];
                *a = (*a).min(v.min(k));
            }
        }
        first
    }

    #[test]
    fn projection_reference_vectors() {
        // Independent Python projection, including the tie at 3 outputs
        // where v=66 has six equally good continuations and v=6 has three.
        let check = |extra: &[u8], pending: &[u8], winner: u8| {
            let mut known = INPUTS.to_vec();
            known.extend_from_slice(extra);
            let chosen = choose(
                &known,
                &frontier(&known),
                pending,
                &[12, 14, 17, 6, 25],
                &[9, 18, 29, 34, 41, 42],
                [18, 10, 0],
            );
            assert_eq!(chosen, Some(winner));
        };
        check(&[], &[13, 22, 30, 31, 44, 46, 57, 60], 12);
        check(&[], &[70, 78, 89, 112, 121, 154, 195], 66);
        check(&[], &[30, 7, 25], 6);
        check(&[], &[193, 226, 227], 192);
        check(&[], &[15], 3);
        check(&[], &[255], 3);
        check(&[3], &[255], 7);
        check(&[3, 5], &[23, 29, 39, 240], 21);
        let full: Vec<_> = (1..=u8::MAX)
            .filter(|v| v.count_ones() == 3)
            .take(32)
            .collect();
        check(&[], &full, 3);
    }

    #[test]
    fn complete_projection_still_compares_better_prefixes_and_ties() {
        let first = frontier(&INPUTS);
        let pick = |goals: &[u8]| choose(&INPUTS, &first, goals, &[12, 6], &[5, 34], [31, 39, 0]);
        // Signal 3 already reaches every goal after a second step in
        // each case. The final decision must not stop at this witness.
        assert_eq!(pick(&[7, 13, 14]), Some(6)); // opens two goals immediately
        assert_eq!(pick(&[7, 15, 30]), Some(6)); // five continuations vs three
        assert_eq!(pick(&[7, 44]), Some(6)); // identical prefixes, policy decides
        assert_eq!(pick(&[15]), Some(6)); // no direct openings, policy still decides
    }

    #[test]
    fn indirect_opener_can_beat_every_direct_candidate() {
        let first = frontier(&INPUTS);
        let goals = [49, 154, 155, 170, 186];
        let view = Projection::new(&INPUTS, &first, &goals).unwrap();
        // Direct openings exist but none reaches all five outputs.
        // Indirect 10 followed by 138 can finish the entire system.
        assert!(view.direct.any());
        assert!(!view.direct.has(10));
        assert_eq!(choose(&INPUTS, &first, &goals, &[], &[], [0; 3]), Some(10));
    }

    #[test]
    fn indirect_bound_retains_all_three_kinds_of_conditional_edges() {
        let check = |extra: &[u8], goals: &[u8], challenger: u8, expected: u8| {
            let mut known = INPUTS.to_vec();
            known.extend_from_slice(extra);
            let first = frontier(&known);
            let view = Projection::new(&known, &first, goals).unwrap();
            let mut live = vec![Bits::EMPTY; goals.len()];
            let best_direct = view
                .direct
                .elements()
                .map(|v| {
                    let valid = view.second(v, &mut live);
                    best_columns(&live, valid).0
                })
                .max()
                .unwrap();
            let keep = view.indirect(best_direct, &mut live);
            assert!(keep.has(challenger));
            let upper = live.clone();
            let mut discarded = 0;
            for v in view.pairs.elements().filter(|&v| !view.direct.has(v)) {
                let valid = view.second(v, &mut live);
                let score = best_columns(&live, valid).0;
                if v == challenger {
                    assert!(score > best_direct);
                }
                if !keep.has(v) {
                    assert!(score <= best_direct);
                    discarded += 1;
                }
                for w in valid.elements().filter(|&w| !view.direct.has(w)) {
                    for (actual, possible) in live.iter().zip(&upper) {
                        assert!(!actual.has(w) || possible.has(v));
                    }
                }
            }
            assert!(discarded > 0);
            assert_eq!(
                choose(&known, &first, goals, &[], &[], [0; 3]),
                Some(expected)
            );
        };
        // The required edge difference is respectively v, an initially
        // ready w, and a w made available only by v.
        check(&[20], &[53, 209, 225, 245], 192, 192);
        check(&[10, 26], &[118, 126, 150, 214, 218, 220, 252], 20, 130);
        check(&[], &[15, 47, 97, 111, 117, 193], 6, 6);
    }

    #[test]
    fn policy_only_breaks_ties_and_signal_255_is_a_valid_choice() {
        let first = frontier(&INPUTS);
        for mode in [0, 1, 2, 3, 255] {
            let pick = |left, right| choose(&INPUTS, &first, &[7], &[6], &[5], [left, right, mode]);
            assert_eq!(pick(0, 0), Some(3));
            assert_eq!(pick(31, 39), Some(6));
            assert_eq!(pick(104, 60), Some(5));
        }
        let mut known = INPUTS.to_vec();
        known.extend_from_slice(&[3, 7, 15, 31, 63, 127]);
        assert_eq!(
            choose(&known, &frontier(&known), &[254], &[255], &[], [31, 39, 1]),
            Some(255)
        );
    }

    // Independent scalar reference. Only append a goal if it is the XOR
    // of two values already in the list. No graph or projected columns.
    fn derive(mut known: Vec<u8>, helper: u8, pending: &[u8]) -> Vec<u8> {
        known.push(helper);
        loop {
            let before = known.len();
            for &g in pending {
                if !known.contains(&g) && known.iter().any(|&x| known.contains(&(g ^ x))) {
                    known.push(g);
                }
            }
            if before == known.len() {
                return known;
            }
        }
    }

    #[test]
    fn projected_columns_match_scalar_closure_and_never_use_future_outputs() {
        let first = frontier(&INPUTS);
        let pending = [30, 7, 25, 193, 226, 227, 15];
        let view = Projection::new(&INPUTS, &first, &pending).unwrap();
        let mut live = [Bits::EMPTY; 7];
        for v in view.pairs.elements() {
            let opened = derive(INPUTS.to_vec(), v, &pending);
            for (i, g) in pending.iter().enumerate() {
                assert_eq!(view.initial[i].has(v), opened.contains(g));
            }
            let next = frontier(&opened);
            let valid = view.second(v, &mut live);
            let mut best = (0u8, 0u32);
            for w in 0..=u8::MAX {
                let ready = matches!(next[w as usize], 1..=254) && !pending.contains(&w);
                assert_eq!(valid.has(w), ready, "v={v} w={w}");
                if !ready {
                    continue;
                }
                let reached = derive(opened.clone(), w, &pending);
                let mut count = 0u8;
                for (i, g) in pending.iter().enumerate() {
                    let hit = reached.contains(g);
                    assert_eq!(live[i].has(w), hit, "v={v} w={w} g={g}");
                    count += u8::from(hit);
                }
                if count > best.0 {
                    best = (count, 1);
                } else if count == best.0 {
                    best.1 += 1;
                }
            }
            assert_eq!(best_columns(&live, valid), best);
        }
        // 14 would unlock 15 using input 1. But 15 cannot justify 14.
        let view = Projection::new(&INPUTS, &first, &[15]).unwrap();
        assert!(!view.second(3, &mut live[..1]).has(14));
        assert!(live[0].has(14));
    }

    #[test]
    fn all_six_count_planes_and_word_boundaries() {
        let mut valid = Bits::EMPTY;
        for v in [63, 64, 127, 128, 191, 192, 255] {
            valid.insert(v);
        }
        let mut live = [Bits::ALL; 32];
        assert_eq!(best_columns(&live, valid), (32, 7));
        live[31].0 = [0; 4];
        assert_eq!(best_columns(&live, valid), (31, 7));
        live[31].insert(255);
        assert_eq!(best_columns(&live, valid), (32, 1));
        let first = frontier(&INPUTS);
        for bad in [&[][..], &[0], &[3], &[7, 7], &[7; 33]] {
            assert_eq!(choose(&INPUTS, &first, bad, &[], &[], [0; 3]), None);
        }
    }
}
