//! Forward synthesis of an XOR circuit. The learned policy chooses only
//! new intermediates. The available operands, cost bound and requested
//! linear forms are fixed by the original program.
use super::method::expr;
use alloc::vec::Vec;

const INPUTS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
const KNOWN: u8 = 0;
const UNAVAILABLE: u8 = u8::MAX;

struct Frontier {
    names: [u8; 255],
    len: usize,
    // The smaller operand of a distinct nonzero pair lies in 1..=254.
    // This leaves both sentinels free, even for a result of 255.
    first: [u8; 256],
}

impl Frontier {
    fn add(&mut self, v: u8) {
        self.first[v as usize] = KNOWN;
        for &u in &self.names[..self.len] {
            let a = &mut self.first[(u ^ v) as usize];
            *a = (*a).min(u.min(v));
        }
        self.names[self.len] = v;
        self.len += 1;
    }

    fn ready(&self, v: u8) -> bool {
        matches!(self.first[v as usize], 1..=254)
    }

    fn choose(
        &self,
        pending: &[u8],
        basis: &[u8],
        donor: &[u8],
        [left, right, mode]: [u8; 3],
    ) -> Option<u8> {
        // If g ^ h is known, making g also makes h reachable. Propagate
        // this equivalence across chains of pending outputs.
        let mut components = [0u32; 32];
        let mut links = [0u8; 256];
        for (i, &g) in pending.iter().enumerate() {
            components[i] = 1 << i;
            for (j, &h) in pending[..i].iter().enumerate() {
                let v = (g ^ h) as usize;
                links[v] += 1;
                if self.first[v] == KNOWN && components[i] != components[j] {
                    let union = components[i] | components[j];
                    for group in &mut components[..=i] {
                        if *group & union != 0 {
                            *group = union;
                        }
                    }
                }
            }
        }

        // Prefer a signal that directly unlocks an output. Only when
        // none exists, look one intermediate further. If even that
        // fails, rank all available signals with zero reach and span.
        let mut hits = [0u32; 256];
        let mut any = false;
        for (i, &g) in pending.iter().enumerate() {
            for &u in &self.names[..self.len] {
                let v = g ^ u;
                if self.ready(v) {
                    hits[v as usize] |= 1 << i;
                    any = true;
                }
            }
        }
        if !any {
            for v in 1..=u8::MAX {
                if self.ready(v) {
                    for (i, &g) in pending.iter().enumerate() {
                        if self.ready(g ^ v) {
                            hits[v as usize] |= 1 << i;
                            any = true;
                        }
                    }
                }
            }
        }
        (1..=u8::MAX)
            .filter(|&v| self.ready(v) && (!any || hits[v as usize] != 0))
            .max_by_key(|&v| {
                let mut mask = hits[v as usize];
                let reach = i64::from(mask.count_ones());
                let mut touched = 0u32;
                while mask != 0 {
                    let group = components[mask.trailing_zeros() as usize];
                    touched |= group;
                    mask &= !group;
                }
                let span = i64::from(touched.count_ones());
                let pairs = i64::from(links[v as usize]);
                let reuse = i64::from(basis.contains(&v));
                let weight = i64::from(v.count_ones());
                let features = [
                    span,
                    reach,
                    pairs,
                    reuse,
                    i64::from(donor.contains(&v)),
                    weight,
                    8 - weight,
                    1,
                ];
                let x = expr(left, features);
                let y = expr(right, features);
                let name = i64::from(v);
                match mode {
                    0 => [reach, span, x, y, -name],
                    1 => [span, reach, x, y, -name],
                    2 => [span + reach + pairs + reuse, x, y, name, 0],
                    _ => [x, y, reach, span, -name],
                }
            })
    }
}

pub(super) fn build(
    goals: &[u8],
    basis: &[u8],
    donor: &[u8],
    policy: [u8; 3],
) -> Option<Vec<(u8, u8)>> {
    synthesize(goals, basis, donor, policy, false)
}

pub(super) fn projected(
    goals: &[u8],
    basis: &[u8],
    donor: &[u8],
    policy: [u8; 3],
) -> Option<Vec<(u8, u8)>> {
    synthesize(goals, basis, donor, policy, true)
}

fn synthesize(
    goals: &[u8],
    basis: &[u8],
    donor: &[u8],
    policy: [u8; 3],
    project: bool,
) -> Option<Vec<(u8, u8)>> {
    if policy[2] > 3
        || goals.len() > 32
        || basis.len() > 255 - INPUTS.len() - goals.len()
        || goals.iter().any(|g| *g == 0 || g.is_power_of_two())
        || goals.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return None;
    }
    let mut frontier = Frontier {
        names: [0; 255],
        len: 0,
        first: [UNAVAILABLE; 256],
    };
    for v in INPUTS {
        frontier.add(v);
    }
    let mut pending = [0u8; 32];
    let mut count = goals.len();
    pending[..count].copy_from_slice(goals);
    let mut code = Vec::with_capacity(goals.len() + basis.len());
    let mut remaining = basis.len();
    while count > 0 {
        let todo = &mut pending[..count];
        let v = if let Some(i) = todo.iter().position(|&g| frontier.ready(g)) {
            let g = todo[i];
            todo.copy_within(i + 1.., i);
            count -= 1;
            g
        } else {
            remaining = remaining.checked_sub(1)?;
            if project {
                super::horizon::choose(
                    &frontier.names[..frontier.len],
                    &frontier.first,
                    todo,
                    basis,
                    donor,
                    policy,
                )?
            } else {
                frontier.choose(todo, basis, donor, policy)?
            }
        };
        let a = frontier.first[v as usize];
        code.push((a, a ^ v));
        frontier.add(v);
    }
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::super::hex;
    use super::*;

    #[test]
    fn consume_outputs_in_order_with_the_smallest_available_operand() {
        let code = build(&[3, 5, 6, 7], &[], &[], [0; 3]).unwrap();
        assert_eq!(code, [(1, 2), (1, 4), (2, 4), (1, 6)]);
        assert!(build(&[], &[], &[], [0; 3]).unwrap().is_empty());
    }

    #[test]
    fn stalled_outputs_require_a_bounded_number_of_intermediates() {
        assert!(build(&[15], &[3], &[], [0; 3]).is_none());
        assert_eq!(
            build(&[15], &[3, 7], &[], [0; 3]).unwrap(),
            [(1, 2), (3, 4), (7, 8)]
        );
        // No first signal can get within one pair of the full parity.
        let chain = [3, 7, 15, 31, 63, 127];
        let code = build(&[255], &chain, &[], [0, 0, 2]).unwrap();
        assert_eq!(code.len(), 7);
        assert_eq!(code.last(), Some(&(127, 128)));
        assert!(build(&[3], &[], &[], [0, 0, 4]).is_none());
        for goals in [[0, 3], [1, 3], [3, 3], [7, 3]] {
            assert!(build(&goals, &[], &[], [0; 3]).is_none());
        }
    }

    #[test]
    fn a_direct_opening_must_not_hide_a_complete_two_helper_solution() {
        let goals = [49, 154, 155, 170, 186];
        let code = projected(&goals, &[24, 130], &[], [0; 3]).unwrap();
        assert_eq!(
            code,
            [
                (2, 8),
                (10, 128),
                (16, 138),
                (1, 154),
                (32, 138),
                (155, 170),
                (16, 170)
            ]
        );
        assert!(projected(&goals, &[24], &[], [0; 3]).is_none());
        assert!(projected(&goals, &[24, 130], &[], [0, 0, 4]).is_none());
    }

    #[test]
    fn all_32_output_bits_participate_in_selection() {
        let goals: Vec<_> = (1..=u8::MAX).filter(|g| g.count_ones() == 3).collect();
        let basis: Vec<_> = (1..=u8::MAX).filter(|g| g.count_ones() == 2).collect();
        assert!(build(&goals[..33], &basis, &[], [0; 3]).is_none());
        let code = build(&goals[..32], &basis, &[], [0; 3]).unwrap();
        assert_eq!(code.len(), 37);
        for g in &goals[..32] {
            assert!(code.iter().any(|&(a, b)| a ^ b == *g));
        }
    }

    #[test]
    fn reproduce_four_distinct_forward_rankings() {
        let goals = [13, 22, 30, 31, 44, 46, 57, 60];
        let basis = [12, 14, 17, 6, 25];
        let donor = [9, 18, 29, 34, 41, 42];
        for (mode, expected) in [
            (0, "0408010c0c20022c102c021004120816011e0104053c"),
            (1, "0408010c0c20022c102c0d3c2e31011f081e0831"),
            (2, "0408010c0c20022c102c021004120816011e013c043d"),
            (3, "021004120816011e121f1e20123e022c023e0104053c"),
        ] {
            let compile = || build(&goals, &basis, &donor, [0x12, 0x0a, mode]).unwrap();
            let code = compile();
            assert_eq!(code, compile());
            let raw: Vec<_> = code.iter().flat_map(|&(a, b)| [a, b]).collect();
            assert_eq!(hex(&raw), expected);
        }
    }
}
