//! Recombine only the parts of the first eight offers that made a verified
//! improvement on training problems. Four greedy combinations can fill the
//! remaining slots. This code never compiles, scores or accepts a program.
use super::method::expr;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

type Genes = [u8; 8];
// Ranking expression, tie breaker, and comparison mode. Mode 4 projects
// two steps. Families are numbered by their role, not their execution order.
type Block = [u8; 3];
const TRAIN: usize = 16;

pub(super) fn enabled(policy: [u8; 3]) -> bool {
    policy.into_iter().any(|op| op >= 64)
}

fn parts(&[b, a, c, d, mode, e, _, f]: &Genes) -> [Block; 3] {
    if mode >= 0xe0 {
        [[a, b, 4], [e, f, mode & 3], [c, d, mode >> 2 & 3]]
    } else {
        [
            [a, b, mode & 3],
            [c, d, mode >> 2 & 3],
            [e, f, mode >> 4 & 3],
        ]
    }
}

fn pack([[a, b, x], [c, d, y], [e, f, z]]: [Block; 3], memory: u8, defer: bool) -> Genes {
    if x == 4 {
        [
            b,
            a,
            e,
            f,
            0xe0 | (u8::from(defer) << 4) | (z << 2) | y,
            c,
            memory,
            d,
        ]
    } else {
        [b, a, c, d, 0xc0 | (z << 4) | (y << 2) | x, e, memory, f]
    }
}

pub(super) fn design(
    epoch: u8,
    method: Genes,
    donor: Genes,
    memory: [u8; 4],
    veto: &[Genes],
    policy: [u8; 3],
) -> Vec<Genes> {
    let own = parts(&method);
    let other = parts(&donor);
    // Only count active blocks. A veto on a pruning-only genome must
    // not penalize any forward formula encoded in its unused fields.
    let frequency = |block: Block| {
        veto.iter()
            .flat_map(|m| parts(m).into_iter().take(usize::from(m[4] >> 6)))
            .filter(|b| *b == block)
            .count() as i64
    };
    let own_count = own.map(frequency);
    let donor_count = other.map(frequency);
    let [a, b, c, d] = memory.map(i64::from);
    let mut offers = Vec::with_capacity(8);
    for j in 0..8u8 {
        let src = Sha256::new()
            .chain_update(b"Kagiroi/portfolio/1/")
            .chain_update(policy)
            .chain_update([epoch, j])
            .chain_update(method)
            .chain_update(donor)
            .chain_update(memory)
            .finalize();
        let blocks = core::array::from_fn(|i| {
            let p = i as u8;
            let x = own_count[i];
            let y = donor_count[i];
            let z = expr(
                policy[i],
                [a, b, c, d, epoch.into(), j.into(), x, src[i].into()],
            );
            let t = expr(
                policy[(i + 1) % 3],
                [x, y, a, b, c, d, src[i + 3].into(), j.into()],
            );
            let parent = if y < x || z & 1 != 0 {
                other[i]
            } else {
                own[i]
            };
            let mut mode = (p + j) % 4;
            let r = z.rem_euclid(8) as u8;
            let h = t.rem_euclid(8) as u8 * 8;
            let (rank, tie) = match j {
                0 => {
                    mode = own[i][2];
                    (own[i][0], own[i][1])
                }
                1..=3 if p + 1 == j => (
                    if mode == 3 { 2 } else { r * 8 + 2 },
                    h + (parent[1].wrapping_add(j) & 7),
                ),
                1..=3 => {
                    mode = parent[2] & 3;
                    (parent[0], parent[1])
                }
                4 | 5 => (
                    if mode == 3 { 2 } else { 0x10 + r },
                    h + (z + i64::from(j)).rem_euclid(7) as u8,
                ),
                _ => (
                    p * 8 + (z + i64::from(src[i + 6])).rem_euclid(7) as u8,
                    64 * (1 + t.rem_euclid(3) as u8) + src[i + 9] % 64,
                ),
            };
            if i == 0 && matches!(j, 0 | 1 | 4 | 6) {
                mode = 4;
            } else if i == 2 {
                // A regular third block has one bit left for its mode.
                mode &= 1;
            }
            [rank, tie, mode]
        });
        let remember = if j < 4 { method[6] } else { src[14] };
        offers.push(pack(blocks, remember, matches!(j, 4 | 6)));
    }
    offers
}

struct Observed {
    block: Block,
    gains: [u8; TRAIN],
    solved: u16,
}

#[derive(Default)]
pub(super) struct Coverage(Vec<Observed>);

impl Coverage {
    pub(super) fn observe(
        &mut self,
        method: &Genes,
        family: usize,
        task: usize,
        gain: u8,
        solved: bool,
    ) -> Option<()> {
        if method[4] < 0xc0 || !(1..=3).contains(&family) || task >= TRAIN || gain == 0 {
            return None;
        }
        let block = parts(method)[family - 1];
        let entry = if let Some(i) = self.0.iter().position(|r| r.block == block) {
            &mut self.0[i]
        } else {
            if self.0.len() >= 8 * 3 {
                return None;
            }
            self.0.push(Observed {
                block,
                gains: [0; TRAIN],
                solved: 0,
            });
            self.0.last_mut()?
        };
        let bit = 1u16 << task;
        // The same block on the same task always builds the same circuit.
        if entry.gains[task] != 0
            && (entry.gains[task] != gain || (entry.solved & bit != 0) != solved)
        {
            return None;
        }
        entry.gains[task] = gain;
        if solved {
            entry.solved |= bit;
        }
        Some(())
    }

    pub(super) fn derive(
        &self,
        epoch: u8,
        method: Genes,
        memory: [u8; 4],
        policy: [u8; 3],
    ) -> Vec<Genes> {
        let mut offers = Vec::with_capacity(4);
        'offer: for j in 0..4u8 {
            let src = Sha256::new()
                .chain_update(b"Kagiroi/marginal/1/")
                .chain_update(policy)
                .chain_update([epoch, j])
                .chain_update(method)
                .chain_update(memory)
                .finalize();
            let mut chosen = [[0u8; 3]; 3];
            let mut best = [0u8; TRAIN];
            let mut solved = 0u16;
            for i in 0..3 {
                // Reverse to retain the first observation on an exact tie.
                let winner = self
                    .0
                    .iter()
                    .rev()
                    .filter(|r| {
                        let mode = r.block[2];
                        !chosen[..i].contains(&r.block)
                            && (mode == 4) == (i == 0 && j < 3)
                            && !(j == 3 && i == 2 && mode >= 2)
                    })
                    .max_by_key(|r| {
                        let new = i64::from((r.solved & !solved).count_ones());
                        let added = r
                            .gains
                            .iter()
                            .zip(best)
                            .map(|(&x, y)| i64::from(x.saturating_sub(y)))
                            .sum::<i64>();
                        let bonus = expr(
                            policy[(i + usize::from(j)) % 3],
                            [
                                new,
                                added,
                                r.solved.count_ones().into(),
                                r.gains.iter().copied().map(i64::from).sum(),
                                memory[i + 1].into(),
                                r.block[0].into(),
                                r.block[1].into(),
                                j.into(),
                            ],
                        );
                        // Alternate marginal coverage and marginal XOR savings.
                        let tie = -i64::from(r.block[0].wrapping_add(src[i]));
                        if j % 2 == 0 {
                            [new, added, bonus, tie]
                        } else {
                            [added, new, bonus, tie]
                        }
                    });
                let Some(r) = winner else { continue 'offer };
                chosen[i] = r.block;
                solved |= r.solved;
                for (v, x) in best.iter_mut().zip(r.gains) {
                    *v = (*v).max(x);
                }
            }
            offers.push(pack(chosen, src[7], j == 1));
        }
        offers
    }
}

#[cfg(test)]
mod tests {
    use super::super::hex;
    use super::*;

    const BASE: Genes = [255, 250, 254, 255, 255, 254, 252, 254];
    const MEMORY: [u8; 4] = [0, 255, 254, 253];
    const RULES: [u8; 3] = [0x47, 0x43, 0x76];

    fn compare(got: &[Genes], expected: &[&str]) {
        assert_eq!(got.len(), expected.len());
        for (row, text) in got.iter().zip(expected) {
            assert_eq!(hex(row), *text);
        }
    }

    #[test]
    fn encoding_preserves_each_forward_block_and_the_projected_order() {
        assert!(!enabled([0, 63, 1]));
        assert!(enabled([0, 64, 0]));
        assert!(enabled([255, 0, 1]));
        let mut m = BASE;
        for mode in 0xc0..=0xff {
            m[4] = mode;
            assert_eq!(pack(parts(&m), m[6], mode & 16 != 0), m);
        }
        assert_eq!(parts(&BASE), [[250, 255, 4], [254, 254, 3], [254, 255, 3]]);
    }

    #[test]
    fn negative_expressions_and_marginal_coverage_match_python() {
        let donor = [90, 51, 240, 184, 203, 61, 255, 251];
        let mut partial = donor;
        partial[4] = 134;
        let veto = [BASE, BASE, BASE, donor, partial];
        // Three subtraction expressions, including negative remainders.
        let rows = design(16, BASE, donor, MEMORY, &veto, RULES);
        compare(
            &rows,
            &[
                "fffafeffe7fefcfe",
                "23223dfbe2f0fcb8",
                "5a330202cf3dfcfb",
                "5a33f0b8db02fc06",
                "2216103cf1131803",
                "23111304d9020335",
                "49011166f30b2258",
                "5f030b6cd31283f7",
            ],
        );
        let mut data = Coverage::default();
        assert!(data.derive(16, BASE, MEMORY, RULES).is_empty());
        for i in 0..TRAIN {
            data.observe(&rows[0], 1, i, 5, i < 8).unwrap();
            data.observe(&rows[0], 2, i, 2, i < 8).unwrap();
            data.observe(&rows[1], 1, i, 4, i >= 9).unwrap();
            data.observe(&rows[2], 3, i, i as u8 + 1, i >= 10).unwrap();
            data.observe(&rows[3], 1, i, 3, i < 6).unwrap();
            data.observe(&rows[4], 2, i, 4, i >= 8).unwrap();
            data.observe(&rows[5], 2, i, 3, (6..10).contains(&i))
                .unwrap();
        }
        let expected = ["fffa3dfbe113b303", "fffa1303f43d78fb", "fffa3dfbe113ee03"];
        compare(&data.derive(16, BASE, MEMORY, RULES), &expected);
        data.observe(&rows[2], 3, 15, 16, true).unwrap();
        assert_eq!(data.0.len(), 7);
        assert!(data.observe(&rows[2], 3, 15, 15, true).is_none());
        assert!(data.observe(&rows[2], 3, 15, 16, false).is_none());
        compare(&data.derive(16, BASE, MEMORY, RULES), &expected);
    }

    #[test]
    fn ties_keep_the_first_observation_even_on_repeated_blocks() {
        let a = [0, 50, 30, 1, 192, 20, 0, 34];
        let mut b = a;
        b[7] = 35;
        for (order, expected) in [([a, b], "22141423c01ec501"), ([b, a], "23141422c01ec501")] {
            let mut data = Coverage::default();
            for m in order {
                for family in 1..=3 {
                    data.observe(&m, family, 0, 255, true).unwrap();
                }
            }
            assert_eq!(data.0.len(), 4);
            compare(&data.derive(16, BASE, [0; 4], [0; 3]), &[expected]);
        }
    }

    #[test]
    fn only_training_slots_and_improving_full_width_offers_can_be_recorded() {
        let mut data = Coverage::default();
        for (family, task, gain) in [(0, 0, 1), (4, 0, 1), (1, 16, 1), (1, 0, 0)] {
            assert!(data.observe(&BASE, family, task, gain, false).is_none());
        }
        assert!(data.observe(&[0; 8], 1, 1, 1, true).is_none());
        assert!(data.0.is_empty());
        let mut m = BASE;
        for i in 0..24 {
            m[1] = i;
            data.observe(&m, 1, 15, 1, false).unwrap();
        }
        data.observe(&m, 1, 15, 1, false).unwrap();
        assert!(data.observe(&BASE, 1, 15, 1, false).is_none());
        assert_eq!(data.0.len(), 24);
        assert!(data.derive(16, BASE, MEMORY, RULES).is_empty());
    }
}
