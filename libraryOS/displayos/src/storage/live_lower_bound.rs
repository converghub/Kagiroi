//! Independent lower bound for two-input XOR programs with eight inputs.
//! Each signal is the byte of coefficients of a linear form over GF(2).
//! Reuse its first occurrence, remove zero sums and replace XOR with zero
//! by a wire. This normalization never adds a gate. Free reuse ignores
//! register pressure, so the bound also applies to scheduled circuits.

const INPUTS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
const MAX_ROWS: usize = 32;
// Each branch inserts inputs, distinct requested outputs and at most two
// additional signals, each exactly once.
const CAPACITY: usize = INPUTS.len() + MAX_ROWS + 2;

#[derive(Clone)]
struct Closure {
    values: [u8; CAPACITY],
    known: [bool; 256],
    len: usize,
}

impl Closure {
    fn push(&mut self, v: u8) {
        self.known[v as usize] = true;
        self.values[self.len] = v;
        self.len += 1;
    }

    // Every missing goal must be produced anyway. Producing it as soon as
    // possible cannot disable another gate. Pair each newly appended signal
    // with all preceding signals, including goals reached in this pass.
    fn saturate(&mut self, goals: &[bool; 256], mut next: usize) {
        while next < self.len {
            for i in 0..next {
                let v = self.values[next] ^ self.values[i];
                if goals[v as usize] && !self.known[v as usize] {
                    self.push(v);
                }
            }
            next += 1;
        }
    }

    fn with_extra(&self, v: u8, goals: &[bool; 256]) -> Self {
        let mut more = self.clone();
        more.push(v);
        more.saturate(goals, self.len);
        more
    }

    // At a fixed point every new pair sum is a non-output. Enumerating
    // all of them covers the next intermediate of every possible program.
    fn extras(&self) -> impl Iterator<Item = u8> {
        let mut possible = [false; 256];
        for (i, &a) in self.values[..self.len].iter().enumerate() {
            for &b in &self.values[..i] {
                possible[(a ^ b) as usize] = true;
            }
        }
        (1..=u8::MAX).filter(move |&v| possible[v as usize] && !self.known[v as usize])
    }
}

/// Return the exact minimum capped at the number of distinct non-input
/// outputs plus three. At the cap, a matching circuit proves optimality.
pub(super) fn minimum(rows: &[u8]) -> Option<usize> {
    if rows.is_empty() || rows.len() > MAX_ROWS || rows.contains(&0) {
        return None;
    }
    let mut goals = [false; 256];
    for &v in rows {
        goals[v as usize] = !v.is_power_of_two();
    }
    let count = goals.iter().filter(|&&needed| needed).count();
    let required = INPUTS.len() + count;
    let mut initial = Closure {
        values: [0; CAPACITY],
        known: [false; 256],
        len: 0,
    };
    for v in INPUTS {
        initial.push(v);
    }
    initial.saturate(&goals, 0);
    if initial.len == required {
        return Some(count);
    }
    let mut two = false;
    for x in initial.extras() {
        let first = initial.with_extra(x, &goals);
        if first.len == required + 1 {
            return Some(count + 1);
        }
        // Even after finding a two-extra witness, check every remaining
        // single extra before declaring it necessary to use two.
        if !two {
            two = first
                .extras()
                .any(|y| first.with_extra(y, &goals).len == required + 2);
        }
    }
    Some(count + if two { 2 } else { 3 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_compulsory_gates_once_and_saturates_in_any_order() {
        assert_eq!(minimum(&INPUTS), Some(0));
        assert_eq!(minimum(&[3; MAX_ROWS]), Some(1));
        assert_eq!(minimum(&[31, 15, 7, 3, 1, 31, 128]), Some(4));
        assert_eq!(minimum(&[11, 7]), Some(3)); // Share 1 XOR 2.
        assert_eq!(minimum(&[3, 14]), Some(3)); // Two extras work before a single one does.
    }

    #[test]
    fn single_output_of_weight_w_needs_w_minus_one_gates_until_capped() {
        for row in 1..=u8::MAX {
            let bound = (row.count_ones() as usize - 1).min(4);
            assert_eq!(minimum(&[row]), Some(bound));
        }
    }

    #[test]
    fn generation_56_needs_at_least_three_non_output_gates() {
        let rows = [
            0xff, 0x1d, 0x2b, 0x47, 0x03, 0x05, 0x09, 0x01, 0x80, 0xf0, 0x30, 0x50, 0x80, 0xee,
            0x96, 0x4a, 0x20, 0xfc, 0x9a, 0x34, 0x42, 0xed, 0xe3, 0x26, 0x58, 0x9d, 0x75, 0x0e,
        ];
        assert_eq!(minimum(&rows), Some(27));
    }

    #[test]
    fn rejects_unrepresentable_demands() {
        assert_eq!(minimum(&[]), None);
        assert_eq!(minimum(&[0, 7]), None);
        assert_eq!(minimum(&[1; MAX_ROWS + 1]), None);
    }
}
