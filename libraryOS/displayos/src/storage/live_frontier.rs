//! Complete a 28-equation recovery program with four more linear forms.
//! A locally best second equation can rule out every optimal four-row set.
//! Search unordered multisets first, then compare their possible prefixes.

const WORK_LIMIT: usize = 65_536;
type Bits = [u64; 4];
type Rows = [u8; 4];

// After subtracting the eight data bits, each parity row v contributes
// (1 - (-1)^<v,x>) / 2 to w[x]. Its Walsh transform is +128 at zero
// and -128 at v. Check that the table really describes 28 nonzero rows.
// Repeated rows are legal. No butterfly can exceed 28 * 256 in magnitude.
fn valid(weights: &[u8; 255]) -> bool {
    let mut spectrum = [0i16; 256];
    for (i, &w) in weights.iter().enumerate() {
        let n = i16::from(w) - (i + 1).count_ones() as i16;
        if !(0..=28).contains(&n) {
            return false;
        }
        spectrum[i + 1] = n;
    }
    for bit in 0..8 {
        let size = 1 << bit;
        for block in spectrum.chunks_exact_mut(2 * size) {
            let (a, b) = block.split_at_mut(size);
            for (x, y) in a.iter_mut().zip(b) {
                (*x, *y) = (*x + *y, *x - *y);
            }
        }
    }
    spectrum[0] == 28 * 128 && spectrum[1..].iter().all(|&v| v <= 0 && v % 128 == 0)
}

// A single row adds at most one to a weight and either zero or two
// to the sum on a triple {a, b, a XOR b}. Visit each triple only once.
fn upper_bound(weights: &[u8; 255]) -> Option<u8> {
    if !valid(weights) {
        return None;
    }
    let mut bound = *weights.iter().min()? + 4;
    for a in 2usize..=255 {
        for b in 1..a {
            let c = a ^ b;
            if c < b {
                let total = weights[a - 1] + weights[b - 1] + weights[c - 1];
                bound = bound.min((total + 8) / 3);
            }
        }
    }
    Some(bound)
}

// Bit x is set iff row v distinguishes delta x. By symmetry the same
// vector gives all rows that can distinguish a given delta. The high
// two bits only invert entire words, so the static table is 512 bytes.
fn hits(v: u8) -> Bits {
    static LOW: [u64; 64] = {
        let mut table = [0u64; 64];
        let mut i = 0usize;
        while i < 64 {
            let mut j = 0usize;
            while j < 64 {
                table[i] |= (((i & j).count_ones() & 1) as u64) << j;
                j += 1;
            }
            i += 1;
        }
        table
    };
    let word = LOW[usize::from(v & 63)];
    match v >> 6 {
        0 => [word; 4],
        1 => [word, !word, word, !word],
        2 => [word, word, !word, !word],
        _ => [word, !word, !word, word],
    }
}

// When three more rows alone cannot reach the required total on
// {a,b,a^b}, *every* row must contribute two, i.e. hit a or b.
// This is necessary regardless of ordering, even for repeated rows.
fn admissible(weights: &[u8; 255], target: u8) -> Bits {
    let mut rows = [u64::MAX; 4];
    rows[0] &= !1;
    for a in 2usize..=255 {
        for b in 1..a {
            let c = a ^ b;
            if c < b && weights[a - 1] + weights[b - 1] + weights[c - 1] + 6 < 3 * target {
                for ((word, left), right) in rows.iter_mut().zip(hits(a as u8)).zip(hits(b as u8)) {
                    *word &= left | right;
                }
            }
        }
    }
    rows
}

// levels[k] contains every delta whose weight is at most target - k.
// A level above the number of remaining rows would make a branch
// infeasible. Intersecting all the forced hits prevents that case.
#[derive(Default)]
struct Gaps {
    levels: [Bits; 5],
}

impl Gaps {
    fn new(weights: &[u8; 255], target: u8) -> Self {
        let mut gaps = Self::default();
        for (i, &weight) in weights.iter().enumerate() {
            if weight <= target {
                let x = i + 1;
                for bits in &mut gaps.levels[..=usize::from(target - weight)] {
                    bits[x >> 6] |= 1 << (x & 63);
                }
            }
        }
        gaps
    }

    fn first_minimum(&self) -> Option<u8> {
        let minima = self.levels.iter().rev().find(|v| **v != [0; 4])?;
        minima
            .iter()
            .enumerate()
            .find_map(|(j, w)| (*w != 0).then(|| (j * 64) as u8 + w.trailing_zeros() as u8))
    }

    fn choices(&self, remaining: usize, first: u8, mut choices: Bits) -> Bits {
        let start = usize::from(first >> 6);
        choices[..start].fill(0);
        choices[start] &= u64::MAX << (first & 63);
        for (index, &word) in self.levels[remaining].iter().enumerate() {
            let mut need = word;
            while need != 0 {
                let x = (64 * index) as u8 + need.trailing_zeros() as u8;
                for (out, valid) in choices.iter_mut().zip(hits(x)) {
                    *out &= valid;
                }
                if choices == [0; 4] {
                    return choices;
                }
                need &= need - 1;
            }
        }
        choices
    }

    // A hit moves a delta one level closer to the bound. The next
    // higher level is always a subset of this one, hit or not.
    fn add(&self, row: u8, remaining: usize, work: &mut usize) -> Option<Self> {
        *work = work.checked_sub(1)?;
        let mask = hits(row);
        let mut next = Self::default();
        for k in 0..remaining {
            for (j, hit) in mask.into_iter().enumerate() {
                next.levels[k][j] = (self.levels[k][j] & !hit) | self.levels[k + 1][j];
            }
        }
        Some(next)
    }

    fn shortfall(&self) -> u8 {
        self.levels[1..].iter().filter(|&&v| v != [0; 4]).count() as u8
    }
}

// Original one-row policy used by older histories. A row must separate
// the first worst ambiguity, then as many other worst cases as possible.
pub(super) fn greedy(weights: &[u8; 255]) -> Option<u8> {
    let minimum = *weights.iter().min()?;
    let mut peers = [0u64; 4];
    let mut first = 0;
    for (i, &value) in weights.iter().enumerate() {
        if value == minimum {
            let x = i + 1;
            if first == 0 {
                first = x as u8;
            }
            peers[x >> 6] |= 1 << (x & 63);
        }
    }
    (1..=255u8)
        .filter(|r| (r & first).count_ones() & 1 == 1)
        .min_by_key(|&r| {
            let missed: u32 = peers
                .into_iter()
                .zip(hits(r))
                .map(|(w, h)| (w & !h).count_ones())
                .sum();
            (missed, r.count_ones(), r)
        })
}

fn sequential(mut weights: [u8; 255]) -> Option<Rows> {
    let mut rows = [0; 4];
    for r in &mut rows {
        *r = greedy(&weights)?;
        for (i, w) in weights.iter_mut().enumerate() {
            *w += ((*r & (i + 1) as u8).count_ones() & 1) as u8;
        }
    }
    Some(rows)
}

struct Search {
    // Fewest shortest failures. At equal distance and count prefer fewer
    // newly lost supports, then better prefix distances and lower row bytes.
    allowed: Bits,
    control: Rows,
    best: Option<(u32, u32, [u8; 3], Rows)>,
    work: usize,
}

impl Search {
    fn order(
        &mut self,
        gaps: &Gaps,
        rows: Rows,
        shortest: Bits,
        prefix: [u8; 3],
        at: usize,
    ) -> Option<()> {
        let first = gaps.first_minimum()?;
        let separates = |r: u8| (r & first).count_ones() & 1 != 0;
        if at == 3 {
            if !separates(rows[at]) {
                return Some(());
            }
            // At this distance the identical prefix has weight > bound/2
            // on every nonzero input. An old support contained in a new
            // shortest one must belong to the same delta: otherwise their
            // prefix difference has weight below the prefix minimum.
            let mut shared = shortest;
            for (old, new) in self.control.into_iter().zip(rows) {
                for ((word, prior), next) in shared.iter_mut().zip(hits(old)).zip(hits(new)) {
                    *word &= !prior | next;
                }
            }
            let ties: u32 = shortest.into_iter().map(u64::count_ones).sum();
            let regressions = ties - shared.into_iter().map(u64::count_ones).sum::<u32>();
            let key = (ties, regressions, prefix, rows);
            if self.best.is_none_or(|old| key < old) {
                self.best = Some(key);
            }
            return Some(());
        }
        for i in at..4 {
            if rows[at..i].contains(&rows[i]) || !separates(rows[i]) {
                continue;
            }
            // The final distance is invariant under permutations, but
            // each next row still has to resolve the first worst loss.
            let next = gaps.add(rows[i], 4 - at, &mut self.work)?;
            let mut arranged = rows;
            arranged.swap(at, i);
            let mut progress = prefix;
            progress[at] = next.shortfall();
            self.order(&next, arranged, shortest, progress, at + 1)?;
        }
        Some(())
    }

    fn visit(&mut self, start: &Gaps, gaps: &Gaps, rows: Rows, at: usize) -> Option<()> {
        if at == 4 {
            return self.order(start, rows, gaps.levels[0], [0; 3], 0);
        }
        let first = if at == 0 { 1 } else { rows[at - 1] };
        for (index, mut word) in gaps
            .choices(4 - at, first, self.allowed)
            .into_iter()
            .enumerate()
        {
            while word != 0 {
                let row = (64 * index) as u8 + word.trailing_zeros() as u8;
                let next = gaps.add(row, 4 - at, &mut self.work)?;
                let mut path = rows;
                path[at] = row;
                self.visit(start, &next, path, at + 1)?;
                word &= word - 1;
            }
        }
        Some(())
    }
}

/// Return a plan only if the bound is attained and the complete search
/// finishes. Running out of work discards even a feasible incumbent.
pub(super) fn plan(distances: &[u8; 255]) -> Option<[u8; 4]> {
    let target = upper_bound(distances)?;
    if *distances.iter().min()? * 2 <= target {
        return None;
    }
    let initial = Gaps::new(distances, target);
    let mut search = Search {
        allowed: admissible(distances, target),
        control: sequential(*distances)?,
        best: None,
        work: WORK_LIMIT,
    };
    search.visit(&initial, &initial, [0; 4], 0)?;
    search.best.map(|(_, _, _, rows)| rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    const G56: [u8; 28] = [
        0xff, 0x1d, 0x2b, 0x47, 0x03, 0x05, 0x09, 0x01, 0x80, 0xf0, 0x30, 0x50, 0x80, 0xee, 0x96,
        0x4a, 0x20, 0xfc, 0x9a, 0x34, 0x42, 0xed, 0xe3, 0x26, 0x58, 0x9d, 0x75, 0x0e,
    ];

    fn distances(rows: &[u8]) -> [u8; 255] {
        core::array::from_fn(|i| {
            let x = (i + 1) as u8;
            x.count_ones() as u8
                + rows
                    .iter()
                    .filter(|&&r| (x & r).count_ones() % 2 != 0)
                    .count() as u8
        })
    }

    #[test]
    fn all_parity_bits_match_the_scalar_definition() {
        for v in 0..=255 {
            let mask = hits(v);
            for x in 0usize..256 {
                let bit = (mask[x >> 6] >> (x & 63)) & 1;
                assert_eq!(bit, u64::from((v & x as u8).count_ones() % 2));
            }
        }
    }

    #[test]
    fn choose_the_complete_extension_even_when_the_second_row_cannot_raise_the_minimum() {
        let w = distances(&G56);
        assert_eq!(upper_bound(&w), Some(15));
        let choice = plan(&w).unwrap();
        assert_eq!(sequential(w), Some([0xa1, 0xda, 0xcf, 0x19]));
        assert_eq!(choice, [0xb1, 0xaa, 0xcf, 0xd6]);
        let mut rows = [0; 32];
        rows[..28].copy_from_slice(&G56);
        rows[28..].copy_from_slice(&choice);
        for (n, d) in (28..=32).zip([12, 13, 13, 14, 15]) {
            assert_eq!(distances(&rows[..n]).into_iter().min(), Some(d));
        }
        assert_eq!(distances(&rows).iter().filter(|&&v| v == 15).count(), 21);
    }

    #[test]
    fn permuting_input_columns_recomputes_the_tie_breaker() {
        for (rows, expected) in [
            (
                G56.map(|r| (r & !0x60) | (r & 0x20) << 1 | (r & 0x40) >> 1),
                [0xd1, 0xca, 0xb6, 0xaf],
            ),
            (G56.map(u8::reverse_bits), [0xf3, 0x8d, 0x6b, 0x55]),
            (G56.map(|v| v.rotate_left(1)), [0x63, 0x55, 0x9f, 0xad]),
        ] {
            assert_eq!(plan(&distances(&rows)), Some(expected));
        }
    }

    #[test]
    fn an_interrupted_search_cannot_return_an_incumbent() {
        let weights = distances(&G56);
        let initial = Gaps::new(&weights, 15);
        let allowed = admissible(&weights, 15);
        assert_eq!(allowed.into_iter().map(u64::count_ones).sum::<u32>(), 43);
        let run = |allowed, work| Search {
            best: None,
            allowed,
            control: sequential(weights).unwrap(),
            work,
        };
        let mut full = run([u64::MAX; 4], WORK_LIMIT);
        assert_eq!(full.visit(&initial, &initial, [0; 4], 0), Some(()));
        let mut reduced = run(allowed, WORK_LIMIT);
        assert_eq!(reduced.visit(&initial, &initial, [0; 4], 0), Some(()));
        assert_eq!(reduced.best, full.best);
        assert!(WORK_LIMIT - reduced.work < (WORK_LIMIT - full.work) / 10);
        let mut search = run(allowed, WORK_LIMIT - reduced.work - 1);
        assert!(search.visit(&initial, &initial, [0; 4], 0).is_none());
        assert!(search.best.is_some());
    }

    #[test]
    fn reject_unrealizable_tables_and_unattainable_bounds() {
        assert!(plan(&[0; 255]).is_none());
        assert!(plan(&[255; 255]).is_none());
        let mut fake = distances(&G56);
        fake[0] += 1;
        fake[1] -= 1;
        assert!(plan(&fake).is_none());
        // Seven uncovered inputs need different columns of weight
        // at least three. Only five such four-bit columns exist.
        let impossible = distances(&[1; 28]);
        assert_eq!(upper_bound(&impossible), Some(4));
        assert!(plan(&impossible).is_none());
    }
}
