//! Compile the running researcher's own erasure equations. A register
//! name is exactly the set of input lanes that it XORs. A step can only
//! combine two earlier names. There are no branches, addresses or imports.
use super::{
    equation,
    layout::{Layout, Rules},
    method::Research,
    method_graph::{Graph, Trial},
};
use alloc::{boxed::Box, string::String, vec::Vec};
use core::fmt::Write;

#[derive(Clone, Debug)]
pub(super) struct Circuit {
    code: Vec<(u8, u8)>,
    costs: [usize; 3],
    selected: usize,
    direct: usize,
    layout: Option<Box<Layout>>,
    research: Option<Box<Research>>,
}

struct Builder {
    known: [bool; 256],
    gates: Vec<(u8, u8)>,
}

const LANES: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

impl Builder {
    fn new() -> Self {
        let mut known = [false; 256];
        for input in LANES {
            known[usize::from(input)] = true;
        }
        Self {
            known,
            gates: Vec::new(),
        }
    }
    fn put(&mut self, a: u8, b: u8) -> Option<u8> {
        if a == b || !self.known[a as usize] || !self.known[b as usize] {
            return None;
        }
        let id = a ^ b;
        if !self.known[id as usize] {
            self.known[id as usize] = true;
            self.gates.push((a.min(b), a.max(b)));
        }
        Some(id)
    }

    // A cached result can be closer to the target than any individual
    // input. Walk to the target by adding or cancelling input bits.
    fn walk(mut self, rows: &[u8], reverse: bool) -> Option<Self> {
        for &goal in rows {
            let mut at = (1..=255u8)
                .filter(|&r| self.known[r as usize])
                .min_by_key(|&r| (r ^ goal).count_ones())?;
            for index in 0..8 {
                let bit = LANES[if reverse { 7 - index } else { index }];
                if (at ^ goal) & bit != 0 {
                    at = self.put(at, bit)?;
                }
            }
            if at != goal {
                return None;
            }
        }
        Some(self)
    }

    // Consider all equations together. Merge the most common pair of
    // disjoint terms and make the new term available to all consumers.
    fn factor(mut self, rows: &[u8]) -> Option<Self> {
        let mut terms: Vec<Vec<u8>> = rows
            .iter()
            .map(|row| LANES.iter().copied().filter(|x| x & row != 0).collect())
            .collect();
        let mut pairs = Vec::new();
        loop {
            pairs.clear();
            for expr in &terms {
                for (i, &a) in expr.iter().enumerate() {
                    for &b in &expr[i + 1..] {
                        pairs.push((a.min(b), a.max(b)));
                    }
                }
            }
            if pairs.is_empty() {
                break;
            }
            pairs.sort_unstable();
            let mut best = (0, 0, 0);
            let mut i = 0;
            while i < pairs.len() {
                let (a, b) = pairs[i];
                let start = i;
                while i < pairs.len() && pairs[i] == (a, b) {
                    i += 1;
                }
                if i - start > best.0 {
                    best = (i - start, a, b);
                }
            }
            let (_, a, b) = best;
            let replacement = self.put(a, b)?;
            for expr in &mut terms {
                if expr.contains(&a) && expr.contains(&b) {
                    expr.retain(|&value| value != a && value != b);
                    expr.push(replacement);
                }
            }
        }
        Some(self)
    }
}

impl Circuit {
    #[cfg(any(test, all(target_arch = "aarch64", target_feature = "neon")))]
    pub(super) fn layout(&self) -> Option<&Layout> {
        self.layout.as_deref()
    }

    // Treat the stored schedule as source. Prove that every instruction
    // agrees with the winning compilation before executing the saved copy.
    pub(super) fn open(rows: &[u8], source: &str) -> Option<Self> {
        let mut verified = if source.starts_with("// KGLS5 ") {
            let (mut circuit, state) = Research::replay(rows, source)?;
            circuit.research = Some(Box::new(state));
            circuit
        } else {
            Self::synthesize(rows)?
        };
        let line = source.lines().find_map(|s| s.strip_prefix("// circuit "))?;
        let encoded = line.rsplit_once(' ')?.1;
        if !encoded.is_ascii() || encoded.len() != verified.code.len() * 4 {
            return None;
        }
        let mut code = Vec::with_capacity(verified.code.len());
        for pair in encoded.as_bytes().chunks_exact(4) {
            let number = |s| u8::from_str_radix(core::str::from_utf8(s).ok()?, 16).ok();
            code.push((number(&pair[..2])?, number(&pair[2..])?));
        }
        if code != verified.code {
            return None;
        }
        verified.code = code;
        if source.starts_with("// KGLS4 ") {
            verified.assign(rows, Layout::parent(source)?)?;
        }
        Some(verified)
    }

    pub(super) fn synthesize(rows: &[u8]) -> Option<Self> {
        if !(8..=32).contains(&rows.len()) || rows.contains(&0) {
            return None;
        }
        let direct = rows.iter().map(|row| row.count_ones() as usize - 1).sum();
        let programs = [
            Builder::new().walk(rows, false)?,
            Builder::new().walk(rows, true)?,
            Builder::new().factor(rows)?,
        ];
        let costs = core::array::from_fn(|i| programs[i].gates.len());
        let selected = (0..programs.len()).min_by_key(|&index| costs[index])?;
        if costs[selected] >= direct {
            return None;
        }
        let mut winner = None;
        for (index, program) in programs.into_iter().enumerate() {
            if rows.iter().any(|&row| !program.known[row as usize]) {
                return None;
            }
            let candidate = Self {
                code: program.gates,
                direct,
                costs,
                selected,
                layout: None,
                research: None,
            };
            // Execute every program on all 256 inputs, in batches of
            // 64 columns, before it may be used for actual repair.
            for chunk in 0..4 {
                let words = columns(chunk);
                let computed = candidate.run(&words);
                if rows
                    .iter()
                    .any(|&row| computed[row as usize] != equation(row, &words))
                {
                    return None;
                }
            }
            if index == selected {
                winner = Some(candidate);
            }
        }
        winner
    }

    fn assign(&mut self, rows: &[u8], previous: Rules) -> Option<()> {
        let layout = Layout::train(rows, &self.code, previous)?;
        self.install_layout(rows, layout)
    }

    fn reschedule(&mut self, rows: &[u8]) -> Option<()> {
        let mut layout = *self.layout.take()?;
        layout.reschedule(rows, &self.code)?;
        self.install_layout(rows, layout)
    }

    fn install_layout(&mut self, rows: &[u8], layout: Layout) -> Option<()> {
        for chunk in 0..4 {
            let words = columns(chunk);
            let mut valid = true;
            layout.evaluate(&words, rows, |i, value| {
                valid &= value == equation(rows[i], &words)
            });
            if !valid {
                return None;
            }
        }
        self.layout = Some(Box::new(layout));
        Some(())
    }

    pub(super) fn policy(&self) -> Option<Rules> {
        self.layout.as_deref().map(Layout::policy)
    }

    pub(super) fn append_transfer(
        &self,
        rows: &[u8],
        source: &[u8],
        challenge: u64,
        output: &mut String,
    ) -> Option<()> {
        if let Some(state) = &self.research {
            state.transfer(source, challenge, self.policy()?, output)?;
            if state.constructive() {
                // This is a proof about the selected graph, never a score
                // available to a generator or a shortcut through admission.
                let lower = super::lower_bound::minimum(rows)?;
                if self.code.len() < lower {
                    return None;
                }
                writeln!(output, "KGLB1 {} {}", lower, self.code.len()).ok()?;
            }
        }
        Some(())
    }

    pub(super) fn frontier(&self) -> Option<[u8; 4]> {
        self.research.as_ref()?.frontier()
    }

    pub(super) fn version(&self) -> u8 {
        if self.research.is_some() {
            5
        } else if self.layout.is_some() {
            4
        } else {
            3
        }
    }

    pub(super) fn code(&self) -> &[(u8, u8)] {
        &self.code
    }

    pub(super) fn graph(&self, rows: &[u8]) -> Option<Graph> {
        Graph::new(rows, &self.code, &Builder::new().walk(rows, true)?.gates)
    }

    pub(super) fn scheduled(rows: &[u8], previous: Rules) -> Option<Self> {
        let mut result = Self::synthesize(rows)?;
        result.assign(rows, previous)?;
        Some(result)
    }

    fn cost(&self) -> Option<(usize, usize, usize)> {
        let (slots, area) = self.layout.as_deref()?.cost();
        Some((self.code.len(), slots, area))
    }

    // Keep the componentwise baseline on the *same* equations. Selection
    // always runs the independent allocator and checks all 256 columns.
    pub(super) fn select(
        mut self,
        rows: &[u8],
        previous: Rules,
        trials: Vec<Trial>,
        ordered: bool,
    ) -> Option<Self> {
        let original = self.cost()?;
        if ordered {
            self.reschedule(rows)?;
        }
        for trial in trials {
            let mut next = Self {
                code: trial.code,
                costs: self.costs,
                selected: 3,
                direct: self.direct,
                layout: None,
                research: None,
            };
            next.assign(rows, previous)?;
            if ordered {
                next.reschedule(rows)?;
            }
            let cost = next.cost()?;
            if cost.0 <= original.0
                && cost.1 <= original.1
                && cost.2 <= original.2
                && cost < self.cost()?
            {
                self = next;
            }
        }
        if self.selected == 3 {
            let legacy = Self::synthesize(rows)?;
            if legacy.code == self.code {
                self.selected = legacy.selected;
            }
        }
        Some(self)
    }

    pub(super) fn evolve(
        &self,
        rows: &[u8],
        challenge: u64,
        advice: Option<[u8; 2]>,
        flags: u8,
    ) -> Option<Self> {
        let mut event = advice.map_or([0; 3], |[a, b]| [2, a, b]);
        event[0] |= flags;
        let mut base = self.clone();
        let mut state = match base.research.take() {
            Some(r) => r,
            None => Box::new(Research::new(
                rows,
                self.layout.as_deref()?.inherited(),
                challenge.to_be_bytes(),
            )),
        };
        let mut child = state.step(rows, base, event)?;
        child.research = Some(state);
        Some(child)
    }

    pub(super) fn next(rows: &[u8], parent: Option<&Self>, train: bool) -> Option<Self> {
        if let Some(p) = parent.filter(|p| p.research.is_some()) {
            if train {
                return None;
            }
            let mut base = p.clone();
            let mut state = base.research.take()?;
            let mut child = state.step(rows, base, [1, 0, 0])?;
            child.research = Some(state);
            return Some(child);
        }
        let mut child = Self::synthesize(rows)?;
        if let Some(previous) = parent.and_then(Self::policy) {
            child.assign(rows, previous)?;
        } else if train {
            parent?;
            child.assign(rows, [0; 3])?;
        }
        Some(child)
    }

    pub(super) fn write(&self, output: &mut String, rows: &[u8]) -> Option<()> {
        let [a, b, c] = self.costs;
        write!(
            output,
            "// circuit {} {a} {b} {c} {} ",
            self.direct, self.selected
        )
        .ok()?;
        for &(x, y) in &self.code {
            write!(output, "{x:02x}{y:02x}").ok()?;
        }
        output.push('\n');
        if let Some(layout) = &self.layout {
            layout.write(output, rows)?;
        }
        if let Some(research) = &self.research {
            research.write(output)?;
        }
        Some(())
    }

    fn run(&self, words: &[u64; 8]) -> [u64; 256] {
        let mut registers = [0; 256];
        for (&lane, &word) in LANES.iter().zip(words) {
            registers[lane as usize] = word;
        }
        for &(a, b) in &self.code {
            registers[(a ^ b) as usize] = registers[a as usize] ^ registers[b as usize];
        }
        registers
    }

    #[inline(never)]
    fn wide(&self, rows: &[u8], words: &[u64; 8], mut f: impl FnMut(usize, u64)) {
        let output = self.run(words);
        for (i, &row) in rows.iter().enumerate() {
            f(i, output[row as usize]);
        }
    }

    fn evaluate(&self, rows: &[u8], words: &[u64; 8], f: impl FnMut(usize, u64)) {
        if let Some(layout) = &self.layout {
            layout.evaluate(words, rows, f);
        } else {
            self.wide(rows, words, f);
        }
    }

    pub(super) fn accumulate(&self, rows: &[u8], words: &[u64; 8], parity: &mut [u64]) {
        self.evaluate(rows, words, |i, value| parity[i] ^= value);
    }

    // This is also the objective evaluator for the NEXT improvement.
    // Count the differing data+parity lanes for every nonzero delta.
    pub(super) fn distances(&self, rows: &[u8]) -> [u8; 255] {
        let mut counts = [0u8; 255];
        for chunk in 0..4 {
            // Each byte accumulates one position. A verified program
            // has at most 32 outputs, so no carry can cross byte lanes.
            let mut lanes = [0u64; 8];
            self.evaluate(rows, &columns(chunk), |_, bits| {
                for (shift, total) in lanes.iter_mut().enumerate() {
                    *total += (bits >> shift) & 0x0101_0101_0101_0101;
                }
            });
            for (low, lane) in lanes.into_iter().enumerate() {
                for (high, n) in lane.to_le_bytes().into_iter().enumerate() {
                    let delta = 64 * chunk + 8 * high + low;
                    if delta != 0 {
                        counts[delta - 1] = delta.count_ones() as u8 + n;
                    }
                }
            }
        }
        counts
    }
}

fn columns(chunk: usize) -> [u64; 8] {
    core::array::from_fn(|bit| match bit {
        0 => 0xaaaa_aaaa_aaaa_aaaa,
        1 => 0xcccc_cccc_cccc_cccc,
        2 => 0xf0f0_f0f0_f0f0_f0f0,
        3 => 0xff00_ff00_ff00_ff00,
        4 => 0xffff_0000_ffff_0000,
        5 => 0xffff_ffff_0000_0000,
        _ => {
            if chunk & (1 << (bit - 6)) == 0 {
                0
            } else {
                u64::MAX
            }
        }
    })
}

#[cfg(test)]
mod distance_tests {
    use super::*;

    const ROWS: [u8; 32] = [
        0xff, 0x1d, 0x2b, 0x47, 0x03, 0x05, 0x09, 0x01, 0x80, 0xf0, 0x30, 0x50, 0x80, 0xee, 0x96,
        0x4a, 0x20, 0xfc, 0x9a, 0x34, 0x42, 0xed, 0xe3, 0x26, 0x58, 0x9d, 0x75, 0x0e, 0x23, 0xe7,
        0x55, 0xaa,
    ];

    fn per_bit(c: &Circuit, rows: &[u8]) -> [u8; 255] {
        let mut counts = core::array::from_fn(|i| (i + 1).count_ones() as u8);
        for chunk in 0..4 {
            c.evaluate(rows, &columns(chunk), |_, mut bits| {
                while bits != 0 {
                    let bit = chunk * 64 + bits.trailing_zeros() as usize;
                    counts[bit - 1] += 1;
                    bits &= bits - 1;
                }
            });
        }
        counts
    }

    #[test]
    fn packed_positions_preserve_all_deltas_multiplicities_and_layouts() {
        let mut cases: Vec<&[u8]> = (8..=32).map(|n| &ROWS[..n]).collect();
        let repeats = [0xff; 32];
        cases.push(&repeats);
        for rows in cases {
            for c in [
                Circuit::synthesize(rows).unwrap(),
                Circuit::scheduled(rows, [1, 2, 6]).unwrap(),
            ] {
                let d = c.distances(rows);
                assert_eq!(d, per_bit(&c, rows));
                for x in 1..=255u8 {
                    let weight = rows
                        .iter()
                        .filter(|&&r| (x & r).count_ones() % 2 == 1)
                        .count();
                    assert_eq!(d[x as usize - 1], x.count_ones() as u8 + weight as u8);
                }
            }
        }
    }
}
