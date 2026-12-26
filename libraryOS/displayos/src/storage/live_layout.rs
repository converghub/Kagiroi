//! Learn a compiler for the next graph from the running program.
//! Each rule is an ordering on ready instructions. Splicing rules may
//! change register lifetimes, never the graph or its observable outputs.
use super::hex;
use alloc::{boxed::Box, string::String, vec, vec::Vec};
use core::{cell::RefCell, fmt::Write};

pub(super) type Rules = [u8; 3];
const INPUTS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
const ABSENT: u8 = u8::MAX;

#[derive(Clone, Debug)]
struct Schedule {
    policy: Rules,
    peak: usize,
    area: usize,
    order: Vec<u8>,
    steps: Vec<[u8; 3]>,
    positions: [u8; 256],
}

#[derive(Clone, Debug)]
pub(super) struct Layout {
    parent: Rules,
    programs: usize,
    selected: Schedule,
    // Private to this decoded program. There is no mutable global
    // register file, and no per-stripe allocation or clearing pass.
    buffer: RefCell<Box<[u64]>>,
}

fn variants(parent: Rules) -> Option<Vec<Rules>> {
    let mut result = vec![parent];
    if parent != [0; 3] {
        result.push([0; 3]);
    }
    for (i, &rule) in parent.iter().enumerate() {
        if rule > 9 || rule != 0 && (parent[..i].contains(&0) || parent[..i].contains(&rule)) {
            return None;
        }
    }
    for rule in 1..=9 {
        let mut rest = [0; 3];
        for (i, old) in parent
            .into_iter()
            .filter(|&k| k != 0 && k != rule)
            .enumerate()
        {
            rest[i] = old;
        }
        for option in [[rule, rest[0], rest[1]], [rest[0], rule, rest[1]]] {
            if option[0] != 0 && !result.contains(&option) {
                result.push(option);
            }
        }
    }
    Some(result)
}

// A gate belongs to the consumer lists of both inputs. Gate indices
// fit in a byte because each non-input linear form is defined once.
struct Gate {
    a: u8,
    b: u8,
    next: [u8; 2],
    scores: [u8; 10],
}

struct Ready {
    index: u8,
    a: u8,
    b: u8,
    key: u32,
}

struct Compiler {
    gates: Vec<Gate>,
    roots: Vec<u8>,
    first: [u8; 256],
    uses: [u8; 256],
    keep: [bool; 256],
    // Reuse scratch space only within one training run.
    ready: Vec<Ready>,
    gain: Vec<u32>,
}

impl Compiler {
    fn new(rows: &[u8], code: &[(u8, u8)]) -> Option<Self> {
        if code.len() > 255 - INPUTS.len() {
            return None;
        }
        let mut known = [false; 256];
        let mut uses = [0u8; 256];
        for x in INPUTS {
            known[x as usize] = true;
        }
        for &(a, b) in code {
            if a >= b || !known[a as usize] || !known[b as usize] || known[(a ^ b) as usize] {
                return None;
            }
            known[(a ^ b) as usize] = true;
            uses[a as usize] += 1;
            uses[b as usize] += 1;
        }
        let mut keep = [false; 256];
        for &name in rows {
            if !known[name as usize] {
                return None;
            }
            keep[name as usize] = true;
        }
        let mut gates = Vec::with_capacity(code.len());
        let mut roots = Vec::new();
        let mut first = [ABSENT; 256];
        let mut height = [0u8; 256];
        let releases = |v: usize| u8::from(uses[v] == 1 && !keep[v]);
        for (i, &(a, b)) in code.iter().enumerate().rev() {
            let (x, y, z) = (a as usize, b as usize, (a ^ b) as usize);
            let h = 1 + height[z];
            height[x] = height[x].max(h);
            height[y] = height[y].max(h);
            if a.is_power_of_two() && b.is_power_of_two() {
                roots.push(i as u8);
            }
            // Rule 5 cannot change before z is produced. Bias negative
            // rules without changing their order. Only this gate reads
            // both x and y, so uses[x] + uses[y] <= code.len() + 1.
            gates.push(Gate {
                a,
                b,
                next: [first[x], first[y]],
                scores: [
                    0,
                    releases(x) + releases(y),
                    u8::from(!keep[z]),
                    u8::from(keep[z]),
                    height[z],
                    uses[z],
                    255 - uses[x] - uses[y],
                    i as u8,
                    (a & b).count_ones() as u8,
                    8 - (a ^ b).count_ones() as u8,
                ],
            });
            first[x] = i as u8;
            first[y] = i as u8;
        }
        gates.reverse();
        Some(Self {
            gates,
            roots,
            first,
            uses,
            keep,
            ready: Vec::with_capacity(code.len()),
            gain: vec![0; 256],
        })
    }

    fn compile(&mut self, policy: Rules) -> Option<Schedule> {
        // Three big-endian score bytes followed by the original tie
        // breaker. The order of insertions and swap_remove is irrelevant.
        let weight = |rule: u8| {
            let [p, q, r] = policy.map(|k| u8::from(k == rule));
            u32::from_be_bytes([p, q, r, 0])
        };
        let release = weight(1);
        let fewer = weight(6);
        let candidate = |index: u8| {
            let gate = &self.gates[index as usize];
            let [p, q, r] = policy.map(|k| gate.scores[k as usize]);
            Ready {
                index,
                a: gate.a,
                b: gate.b,
                key: u32::from_be_bytes([p, q, r, !index]),
            }
        };
        let ready = &mut self.ready;
        ready.clear();
        ready.extend(self.roots.iter().copied().map(candidate));
        let gain = &mut self.gain;
        gain.fill(0);
        let mut uses = self.uses;
        let mut positions = [ABSENT; 256];
        for (i, &input) in INPUTS.iter().enumerate() {
            positions[input as usize] = i as u8;
        }
        let mut occupied = 0xffu64;
        let mut steps = Vec::with_capacity(self.gates.len());
        let mut order = Vec::with_capacity(self.gates.len());
        let mut peak = 8;
        let mut area = 0;
        for _ in &self.gates {
            let (winner, _) = ready
                .iter()
                .enumerate()
                .max_by_key(|(_, g)| g.key + gain[g.a as usize] + gain[g.b as usize])?;
            let Ready { index, a, b, .. } = ready.swap_remove(winner);
            let left = positions[a as usize];
            let right = positions[b as usize];
            for input in [a as usize, b as usize] {
                uses[input] -= 1;
                if uses[input] == 0 && !self.keep[input] {
                    occupied &= !(1u64 << positions[input]);
                    positions[input] = ABSENT;
                } else {
                    // An operand contributes +1 to rule 6 after each read,
                    // and +1 to rule 1 upon becoming releasable. Neither
                    // byte can carry, even when both operands change.
                    gain[input] += fewer;
                    if uses[input] == 1 && !self.keep[input] {
                        gain[input] += release;
                    }
                }
            }
            let dest = occupied.trailing_ones() as usize;
            if dest >= 64 {
                return None;
            }
            occupied |= 1u64 << dest;
            let name = a ^ b;
            positions[name as usize] = dest as u8;
            order.push(index);
            steps.push([left, right, dest as u8]);
            peak = peak.max(dest + 1);
            area += occupied.count_ones() as usize;
            // A pending reader keeps its other input live. It enters the
            // ready list exactly once, when the second input arrives.
            let mut user = self.first[name as usize];
            while user != ABSENT {
                let gate = &self.gates[user as usize];
                let other = if gate.a == name { gate.b } else { gate.a };
                if positions[other as usize] != ABSENT {
                    ready.push(candidate(user));
                }
                user = gate.next[usize::from(gate.b == name)];
            }
        }
        Some(Schedule {
            policy,
            peak,
            area,
            order,
            steps,
            positions,
        })
    }
}

impl Schedule {
    // Replay actual destructive writes symbolically. This rejects the
    // reuse of a register whose previous occupant is still needed.
    fn verify(&self, rows: &[u8], code: &[(u8, u8)]) -> Option<()> {
        let mut slots = vec![0; self.peak];
        slots[..8].copy_from_slice(&INPUTS);
        let mut seen = vec![false; code.len()];
        for (&i, &[a, b, z]) in self.order.iter().zip(&self.steps) {
            let index = i as usize;
            let (left, right) = *code.get(index)?;
            if seen[index]
                || slots.get(a as usize) != Some(&left)
                || slots.get(b as usize) != Some(&right)
            {
                return None;
            }
            seen[index] = true;
            *slots.get_mut(z as usize)? = left ^ right;
        }
        (!seen.contains(&false)
            && rows
                .iter()
                .all(|&r| slots.get(self.positions[r as usize] as usize) == Some(&r)))
        .then_some(())
    }
}

impl Layout {
    pub(super) fn train(rows: &[u8], code: &[(u8, u8)], parent: Rules) -> Option<Self> {
        let programs = variants(parent)?;
        let mut compiler = Compiler::new(rows, code)?;
        let mut best: Option<Schedule> = None;
        for &policy in &programs {
            let next = compiler.compile(policy)?;
            next.verify(rows, code)?;
            if best
                .as_ref()
                .is_none_or(|prior| (next.peak, next.area) < (prior.peak, prior.area))
            {
                best = Some(next);
            }
        }
        let selected = best?;
        let buffer = RefCell::new(vec![0; selected.peak].into_boxed_slice());
        Some(Self {
            parent,
            programs: programs.len(),
            selected,
            buffer,
        })
    }
    // Retain the learned priority policy for other graphs. An exact
    // order here only applies to this verified, selected graph.
    pub(super) fn reschedule(&mut self, rows: &[u8], code: &[(u8, u8)]) -> Option<()> {
        let old = self.cost();
        let Some(plan) = super::order::schedule(rows, code, old) else {
            return Some(());
        };
        let ordered: Vec<_> = plan.order.iter().map(|&i| code[i as usize]).collect();
        let mut result = Compiler::new(rows, &ordered)?.compile([0; 3])?;
        if result.peak != plan.peak
            || result.area != plan.area
            || result.peak > old.0
            || result.area > old.1
            || (result.peak, result.area) >= old
            || result.order.iter().copied().ne(0..ordered.len() as u8)
        {
            return None;
        }
        result.order = plan.order;
        result.policy = self.selected.policy;
        result.verify(rows, code)?;
        self.buffer = RefCell::new(vec![0; result.peak].into_boxed_slice());
        self.selected = result;
        Some(())
    }

    pub(super) fn policy(&self) -> Rules {
        self.selected.policy
    }
    pub(super) fn inherited(&self) -> Rules {
        self.parent
    }
    pub(super) fn cost(&self) -> (usize, usize) {
        (self.selected.peak, self.selected.area)
    }
    pub(super) fn parent(source: &str) -> Option<Rules> {
        let line = source.lines().find_map(|s| s.strip_prefix("// layout "))?;
        let raw = line.split_once(' ')?.0;
        if !raw.is_ascii() || raw.len() != 6 {
            return None;
        }
        let mut parent = [0; 3];
        for (i, value) in parent.iter_mut().enumerate() {
            *value = u8::from_str_radix(&raw[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(parent)
    }
    pub(super) fn write(&self, text: &mut String, rows: &[u8]) -> Option<()> {
        let s = &self.selected;
        write!(
            text,
            "// layout {} {} {} {} {} {} ",
            hex(&self.parent),
            hex(&s.policy),
            self.programs,
            s.peak,
            s.area,
            hex(&s.order)
        )
        .ok()?;
        for &[a, b, c] in &s.steps {
            write!(text, "{a:02x}{b:02x}{c:02x}").ok()?;
        }
        text.push(' ');
        for &row in rows {
            write!(text, "{:02x}", s.positions[row as usize]).ok()?;
        }
        text.push('\n');
        Some(())
    }

    pub(super) fn evaluate(&self, words: &[u64; 8], rows: &[u8], output: impl FnMut(usize, u64)) {
        self.evaluate_into(&mut self.buffer.borrow_mut(), words, rows, output);
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_feature = "neon")))]
    pub(super) fn slots_for(&self, rows: &[u8]) -> Option<usize> {
        let peak = self.selected.peak;
        rows.iter()
            .all(|&r| (self.selected.positions[r as usize] as usize) < peak)
            .then_some(peak)
    }

    #[inline(always)]
    pub(super) fn evaluate_into<W: Copy + core::ops::BitXor<Output = W>>(
        &self,
        cells: &mut [W],
        words: &[W; 8],
        rows: &[u8],
        mut output: impl FnMut(usize, W),
    ) {
        cells[..8].copy_from_slice(words);
        for &[a, b, c] in &self.selected.steps {
            cells[c as usize] = cells[a as usize] ^ cells[b as usize];
        }
        for (i, &row) in rows.iter().enumerate() {
            output(i, cells[self.selected.positions[row as usize] as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_defined_policies_and_dead_slots_can_be_reused() {
        for refused in [[0, 1, 0], [2, 2, 0], [1, 10, 0], [255, 0, 0]] {
            assert!(variants(refused).is_none());
        }
        let steps = [(1, 2), (3, 4), (3, 8)];
        let program = Layout::train(&[7, 11], &steps, [1, 0, 0]).unwrap();
        let mut corrupt = program.selected.clone();
        corrupt.steps[0][2] = 2;
        assert_eq!(corrupt.verify(&[7, 11], &steps), None);
        for input in [0, 1, 23, u64::MAX] {
            let words = [input, 7, 43, 51, 0, 0, 0, 2];
            let mut out = [0; 3];
            program.evaluate(&words, &[11, 7, 7], |i, v| out[i] = v);
            assert_eq!(out, [input ^ 7 ^ 51, input ^ 7 ^ 43, input ^ 7 ^ 43]);
        }
    }

    // Independent reference: rescan every unexecuted gate, compare signed
    // scores, and find the lowest unoccupied register by linear search.
    fn check_scan(rows: &[u8], code: &[(u8, u8)], result: &Schedule) {
        let mut uses = [0i16; 256];
        let mut height = [0i16; 256];
        for &(a, b) in code.iter().rev() {
            for v in [a, b] {
                uses[v as usize] += 1;
                height[v as usize] = height[v as usize].max(1 + height[(a ^ b) as usize]);
            }
        }
        let mut positions = [ABSENT; 256];
        for (i, &v) in INPUTS.iter().enumerate() {
            positions[v as usize] = i as u8;
        }
        let mut seen = vec![false; code.len()];
        let (mut peak, mut area) = (8, 0);
        for (&index, &step) in result.order.iter().zip(&result.steps) {
            let ready = code.iter().enumerate().filter(|&(i, &(a, b))| {
                !seen[i] && positions[a as usize] != ABSENT && positions[b as usize] != ABSENT
            });
            let (i, &(a, b)) = ready
                .max_by_key(|&(i, &(a, b))| {
                    let releases = |v: u8| i16::from(uses[v as usize] == 1 && !rows.contains(&v));
                    let z = a ^ b;
                    let scores = [
                        0,
                        releases(a) + releases(b),
                        i16::from(!rows.contains(&z)),
                        i16::from(rows.contains(&z)),
                        height[z as usize],
                        uses[z as usize],
                        -uses[a as usize] - uses[b as usize],
                        i as i16,
                        (a & b).count_ones() as i16,
                        -(z.count_ones() as i16),
                    ];
                    (
                        result.policy.map(|k| scores[k as usize]),
                        core::cmp::Reverse(i),
                    )
                })
                .unwrap();
            assert_eq!(index as usize, i, "policy {:?}", result.policy);
            seen[i] = true;
            let (x, y) = (positions[a as usize], positions[b as usize]);
            for v in [a, b] {
                uses[v as usize] -= 1;
                if uses[v as usize] == 0 && !rows.contains(&v) {
                    positions[v as usize] = ABSENT;
                }
            }
            let dest = (0..64).find(|k| !positions.contains(k)).unwrap();
            assert_eq!(step, [x, y, dest]);
            positions[(a ^ b) as usize] = dest;
            peak = peak.max(dest as usize + 1);
            area += positions.iter().filter(|&&v| v != ABSENT).count();
        }
        assert_eq!(positions, result.positions);
        assert_eq!((peak, area), (result.peak, result.area));
    }

    #[test]
    fn ready_list_matches_the_scan_for_every_policy() {
        // Same fan-out and repeated outputs as the host differential test.
        let rows = [147, 3, 69, 25, 1, 3, 142, 162, 206, 159, 65, 215, 3, 128];
        let code = [
            (1, 2),
            (4, 128),
            (3, 16),
            (8, 132),
            (1, 64),
            (2, 140),
            (1, 8),
            (2, 32),
            (4, 65),
            (9, 16),
            (19, 64),
            (19, 128),
            (19, 140),
            (34, 128),
            (64, 142),
            (83, 132),
        ];
        let mut compiler = Compiler::new(&rows, &code).unwrap();
        let mut count = 0;
        for a in 0..=9 {
            for b in 0..=9 {
                for c in 0..=9 {
                    let policy = [a, b, c];
                    if variants(policy).is_some() {
                        let result = compiler.compile(policy).unwrap();
                        result.verify(&rows, &code).unwrap();
                        check_scan(&rows, &code, &result);
                        count += 1;
                    }
                }
            }
        }
        assert_eq!(count, 586);
    }

    #[test]
    fn even_a_losing_policy_must_fit_and_failure_does_not_leak_state() {
        let mut rows = vec![1, 2];
        let mut code = Vec::new();
        for (i, &a) in INPUTS.iter().enumerate() {
            for &b in &INPUTS[i + 1..] {
                code.push((a, b));
                if ![3, 12].contains(&(a ^ b)) {
                    rows.push(a ^ b);
                }
            }
        }
        rows.sort_unstable();
        // Dead intermediates still occupy slots. Only the final gate
        // can release signals 3 and 12 before the 65th slot is needed.
        for z in (16..=255u8).filter(|v| v.count_ones() == 4).take(35) {
            let a = rows
                .iter()
                .copied()
                .find(|&a| rows.contains(&(a ^ z)))
                .unwrap();
            code.push((a, a ^ z));
        }
        rows.push(15);
        code.push((3, 12));
        let mut compiler = Compiler::new(&rows, &code).unwrap();
        assert!(compiler.compile([0; 3]).is_none());
        let result = compiler.compile([1, 0, 0]).unwrap();
        result.verify(&rows, &code).unwrap();
        assert_eq!((result.peak, result.area), (64, 2256));
        assert!(Layout::train(&rows, &code, [1, 0, 0]).is_none());
    }

    #[test]
    fn dependencies_require_defined_inputs_and_unique_non_input_results() {
        assert_eq!(Layout::train(&INPUTS, &[], [0; 3]).unwrap().cost(), (8, 0));
        assert!(Layout::train(&[3], &[], [0; 3]).is_none());
        assert!(Layout::train(&[3], &[(1, 3)], [0; 3]).is_none());
        assert!(Layout::train(&[3], &[(2, 1)], [0; 3]).is_none());
        assert!(Layout::train(&[3], &[(1, 2), (1, 2)], [0; 3]).is_none());
        assert!(Layout::train(&[3], &[(1, 2), (1, 3)], [0; 3]).is_none());
        assert!(Layout::train(&[3], &[(1, 2); 248], [0; 3]).is_none());
    }
}
