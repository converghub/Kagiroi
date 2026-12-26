//! The researcher's input is a straight-line XOR program. Learn where to
//! look, which expressions to introduce and in what order to delete them.
//! Definability, trial count and the observable outputs stay outside the
//! learned instructions.
use super::method::{TRIALS, expr};
use alloc::{vec, vec::Vec};
use core::cmp::Reverse;

const INPUTS: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

pub(super) struct Graph {
    original: Vec<(u8, u8)>,
    goals: Vec<u8>,
    basis: Vec<u8>,
    donor: Vec<u8>,
    signals: [bool; 256],
    // One row per possible name. Graph features fit in bytes: <=247
    // producers, <=127 pairs per name and <=32 requested outputs.
    facts: Vec<[u8; 8]>,
    candidates: Vec<[u8; 3]>,
}

struct Recipe {
    target: u8,
    family: usize,
    extra: Vec<u8>,
    order: Vec<u8>,
    features: [i64; 8],
}

pub(super) struct Trial {
    pub(super) family: usize,
    pub(super) code: Vec<(u8, u8)>,
}

// A name is the exact linear form it represents. Requiring previously
// defined operands proves the result symbolically for every input word.
fn validate(rows: &[u8], code: &[(u8, u8)]) -> Option<[bool; 256]> {
    if code.len() > 255 - INPUTS.len() {
        return None;
    }
    let mut known = [false; 256];
    for x in INPUTS {
        known[x as usize] = true;
    }
    for &(a, b) in code {
        if a >= b || !known[a as usize] || !known[b as usize] || known[(a ^ b) as usize] {
            return None;
        }
        known[(a ^ b) as usize] = true;
    }
    rows.iter().all(|&x| known[x as usize]).then_some(known)
}

impl Graph {
    pub(super) fn new(rows: &[u8], code: &[(u8, u8)], donor: &[(u8, u8)]) -> Option<Self> {
        if rows.is_empty() || rows.len() > 32 {
            return None;
        }
        let signals = validate(rows, code)?;
        let other = validate(rows, donor)?;
        let donor = (1..=u8::MAX)
            .filter(|&x| other[x as usize] && !signals[x as usize])
            .collect();
        let goals: Vec<_> = (1..=u8::MAX)
            .filter(|&x| !x.is_power_of_two() && rows.contains(&x))
            .collect();
        let mut basis = Vec::new();
        let mut facts = vec![[0u8; 8]; 256];
        let mut height = 0;
        for &(a, b) in code {
            let v = a ^ b;
            let output = u8::from(goals.contains(&v));
            if output == 0 {
                basis.push(v);
            }
            let depth = 1 + facts[a as usize][2].max(facts[b as usize][2]);
            height = height.max(depth);
            // Width, uses, depth, headroom, output reach, alternate
            // factorizations, output membership and cancelled bits.
            facts[v as usize] = [
                v.count_ones() as u8,
                0,
                depth,
                0,
                output,
                0,
                output,
                (a & b).count_ones() as u8,
            ];
            for x in [a, b] {
                facts[x as usize][1] += 1;
            }
        }
        let mut candidates = vec![[0u8; 3]; 256];
        let names: Vec<_> = (1..=u8::MAX).filter(|&v| signals[v as usize]).collect();
        for (i, &a) in names.iter().enumerate() {
            for &b in &names[..i] {
                candidates[(a ^ b) as usize][1] += 1;
            }
        }
        for &(a, b) in code.iter().rev() {
            let v = (a ^ b) as usize;
            facts[v][3] = height - facts[v][2];
            facts[v][5] = candidates[v][1].checked_sub(1)?;
            for x in [a, b] {
                let x = x as usize;
                facts[x][4] = facts[x][4].saturating_add(facts[v][4]);
            }
        }
        // Candidate features count connections to outputs, derivations
        // from known pairs, and connections to single-derivation outputs.
        for (v, data) in candidates.iter_mut().enumerate() {
            if !signals[v] {
                for &g in &goals {
                    if signals[v ^ g as usize] {
                        data[0] += 1;
                        data[2] += u8::from(facts[g as usize][5] == 0);
                    }
                }
            }
        }
        Some(Self {
            original: code.to_vec(),
            goals,
            basis,
            donor,
            signals,
            facts,
            candidates,
        })
    }

    // Compute the least closure in source order. Defining a name unlocks
    // the same consumers regardless of which pair was used. During a
    // removal probe only the goals have to be reachable.
    fn closed(&self, basis: &[u8], omit: u8, names: &mut Vec<u8>) -> bool {
        names.clear();
        names.extend_from_slice(&INPUTS);
        let mut known = [false; 256];
        for x in INPUTS {
            known[x as usize] = true;
        }
        loop {
            let before = names.len();
            for &v in basis.iter().chain(&self.goals) {
                if v != omit && !known[v as usize] && names.iter().any(|&a| known[(a ^ v) as usize])
                {
                    known[v as usize] = true;
                    names.push(v);
                }
            }
            if before == names.len() {
                return self.goals.iter().all(|&g| known[g as usize]);
            }
        }
    }

    fn compress(&self, recipe: &Recipe) -> Option<Vec<(u8, u8)>> {
        let mut basis = recipe.extra.clone();
        basis.extend_from_slice(&self.basis);
        let mut names = Vec::with_capacity(INPUTS.len() + basis.len() + self.goals.len());
        for &v in &recipe.order {
            if self.closed(&basis, v, &mut names) {
                basis.retain(|&x| x != v);
            }
        }
        if !self.closed(&basis, 0, &mut names)
            || names.len() != INPUTS.len() + basis.len() + self.goals.len()
        {
            return None;
        }
        // Emit the lexicographically first pair available at each step,
        // never an operand chosen by the learned ranking.
        let mut known = [false; 256];
        let mut code = Vec::with_capacity(names.len() - INPUTS.len());
        for &v in &names {
            if !v.is_power_of_two() {
                let a = (1..=u8::MAX).find(|&x| known[x as usize] && known[(x ^ v) as usize])?;
                code.push((a, a ^ v));
            }
            known[v as usize] = true;
        }
        validate(&self.goals, &code)?;
        Some(code)
    }

    fn recipes(&self, method: &[u8; 8]) -> Vec<Recipe> {
        let [discover, analyze, cross, mutate, generate, ..] = *method;
        let mut analysis = vec![0i64; 256];
        for &v in &self.basis {
            analysis[v as usize] = expr(analyze, self.facts[v as usize].map(i64::from));
        }
        let mut targets = self.basis.clone();
        targets.sort_unstable_by_key(|&v| {
            let mut data = self.facts[v as usize].map(i64::from);
            let score = analysis[v as usize];
            data[3] = score;
            data[7] = -score;
            (Reverse(expr(discover, data)), Reverse(score), v)
        });
        let mut recipes: Vec<Recipe> = Vec::new();
        for (rank, &target) in targets.iter().take(3).enumerate() {
            let facts = self.facts[target as usize].map(i64::from);
            let traits = |v: u8| {
                let [links, pairs, fragile] = self.candidates[v as usize].map(i64::from);
                [
                    i64::from(v.count_ones()),
                    links,
                    pairs,
                    i64::from((v ^ target).count_ones()),
                    i64::from((v & target).count_ones()),
                    fragile,
                    facts[2],
                    rank as i64,
                ]
            };
            let width = 1 + expr(generate, facts).rem_euclid(3) as usize;
            let ranked = |mut names: Vec<u8>, op| {
                names.sort_unstable_by_key(|&v| (Reverse(expr(op, traits(v))), v));
                names.truncate(width);
                names
            };
            let immigrants = ranked(self.donor.clone(), cross);
            // With an existing target, every such mutation is necessarily
            // an XOR of two distinct existing signals.
            let mutants = ranked(
                (1..=u8::MAX)
                    .filter(|&v| !self.signals[v as usize] && self.signals[(v ^ target) as usize])
                    .collect(),
                mutate,
            );
            for family in 0..4 {
                let mut extra = Vec::new();
                if family & 1 != 0 {
                    if immigrants.is_empty() {
                        continue;
                    }
                    extra.extend_from_slice(&immigrants);
                }
                let crossed = extra.len();
                if family & 2 != 0 {
                    if mutants.is_empty() {
                        continue;
                    }
                    for &v in &mutants {
                        if !extra.contains(&v) {
                            extra.push(v);
                        }
                    }
                }
                let mut order = self.basis.clone();
                order.extend_from_slice(&extra);
                order.sort_unstable_by_key(|&v| {
                    let new = !self.signals[v as usize];
                    let mut data = if new {
                        traits(v)
                    } else {
                        self.facts[v as usize].map(i64::from)
                    };
                    data[3] = analysis[v as usize];
                    data[6] = i64::from(v == target);
                    data[7] = i64::from(new);
                    (new && generate & 128 != 0, Reverse(expr(generate, data)), v)
                });
                if recipes.iter().any(|r| r.extra == extra && r.order == order) {
                    continue;
                }
                let gain = extra.iter().map(|&v| traits(v)[1]).sum::<i64>();
                let variants = self
                    .goals
                    .iter()
                    .filter(|&&g| {
                        self.facts[g as usize][5] > 0
                            || extra.iter().any(|&v| self.signals[(v ^ g) as usize])
                    })
                    .count();
                let features = [
                    facts[5] + gain,
                    variants as i64,
                    self.basis.len() as i64,
                    extra.len() as i64,
                    crossed as i64,
                    facts[2],
                    0,
                    0,
                ];
                recipes.push(Recipe {
                    target,
                    family,
                    extra,
                    order,
                    features,
                });
            }
        }
        recipes
    }

    pub(super) fn projection_distance(&self) -> Option<usize> {
        if self.basis.is_empty() {
            return None;
        }
        self.goals.iter().map(|v| v.count_ones() as usize).min()
    }

    fn forward(&self, family: usize, policy: [u8; 3], project: bool) -> Option<Trial> {
        let build = if project {
            super::construct::projected
        } else {
            super::construct::build
        };
        // A failed attempt still consumes a trial. No new signal escapes
        // symbolic validation, even if allocation will later reject it.
        let code = build(&self.goals, &self.basis, &self.donor, policy)
            .unwrap_or_else(|| self.original.clone());
        validate(&self.goals, &code)?;
        Some(Trial { family, code })
    }

    pub(super) fn projected_trial(
        &self,
        method: &[u8; 8],
        distance: usize,
        i: usize,
        portfolio: bool,
    ) -> Option<Trial> {
        // No output of weight > 4 is reachable with two extra signals
        // and one combining XOR. Defer the expensive pass in that case.
        let order = if distance > 4 {
            [2, 1, 0]
        } else if !portfolio {
            [0, 1, 2]
        } else if method[4] & 16 == 0 {
            [1, 0, 2]
        } else {
            [1, 2, 0]
        };
        match *order.get(i)? {
            0 => self.forward(1, [method[1], method[0], method[4] & 3], true),
            1 if portfolio => self.forward(2, [method[5], method[7], method[4] & 3], false),
            1 => self.forward(2, [0x12, 0x0a, 0], false),
            2 => self.forward(3, [method[2], method[3], (method[4] >> 2) & 3], false),
            _ => None,
        }
    }

    pub(super) fn trials(
        &self,
        method: &[u8; 8],
        memory: &[u8; 4],
        constructive: bool,
    ) -> Option<Vec<Trial>> {
        if self.basis.is_empty() {
            return Some(Vec::new());
        }
        // The generator byte divides the existing budget. Its high two
        // bits buy forward constructions by relinquishing pruning trials.
        // Its other bits each select one ranking of the current frontier.
        let width = if constructive {
            usize::from(method[4] >> 6)
        } else {
            0
        };
        let [.., prioritize, remember, instruct] = *method;
        let mut recipes = if width < TRIALS {
            self.recipes(method)
        } else {
            Vec::new()
        };
        let mut trials = Vec::with_capacity(TRIALS);
        let mut failed = *memory;
        let mut best = self.basis.len() + self.goals.len();
        for _ in 0..(TRIALS - width).min(recipes.len()) {
            let (i, _) = recipes.iter().enumerate().max_by_key(|(i, r)| {
                let fresh = recipes
                    .iter()
                    .filter(|other| other.target == r.target)
                    .count() as i64;
                let mut context = r.features;
                context[6] = i64::from(failed[r.family]);
                context[7] = fresh;
                let [a, b, c, d] = failed.map(i64::from);
                let history = [
                    context[6],
                    a,
                    b,
                    c,
                    d,
                    context[3],
                    trials.len() as i64,
                    fresh,
                ];
                (
                    expr(prioritize, context) - expr(remember, history),
                    expr(instruct, context),
                    Reverse(*i),
                )
            })?;
            let recipe = recipes.remove(i);
            let family = recipe.family;
            let code = self.compress(&recipe)?;
            if code.len() >= best {
                failed[family] = failed[family].saturating_add(1);
            }
            best = best.min(code.len());
            trials.push(Trial { family, code });
        }
        for (i, (a, b)) in [(1, 0), (2, 3), (5, 7)].into_iter().take(width).enumerate() {
            let policy = [method[a], method[b], (method[4] >> (2 * i)) & 3];
            trials.push(self.forward(i + 1, policy, false)?);
        }
        Some(trials)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{codec::Circuit, hex};
    use super::*;

    #[test]
    fn both_parents_must_define_each_requested_output_once() {
        let valid = [(1, 2), (3, 4)];
        for bad in [
            [(1, 1), (3, 4)], // zero
            [(2, 1), (3, 4)], // noncanonical
            [(3, 4), (1, 2)], // forward reference
            [(1, 2), (1, 3)], // overwrite an input
            [(1, 2), (1, 2)], // duplicate
            [(1, 2), (3, 8)], // missing output
        ] {
            assert!(Graph::new(&[7], &bad, &valid).is_none());
            assert!(Graph::new(&[7], &valid, &bad).is_none());
        }
        assert!(Graph::new(&[0], &valid, &valid).is_none());
        assert!(Graph::new(&[7], &[(1, 2); 248], &valid).is_none());
        let direct = Graph::new(&[1, 3, 3, 7], &valid, &valid).unwrap();
        assert!(direct.trials(&[0; 8], &[0; 4], false).unwrap().is_empty());
    }

    #[test]
    fn probes_require_all_goals_but_can_discard_unreachable_temporaries() {
        let code = [(1, 2), (3, 4)];
        let graph = Graph::new(&[7], &code, &code).unwrap();
        let mut names = Vec::new();
        assert!(graph.closed(&[255, 3], 0, &mut names));
        assert!(!names.contains(&255));
        assert!(!graph.closed(&[255, 3], 3, &mut names));
        // Both 6 XOR 1 and 3 XOR 4 give 7. The first pair has the
        // smaller left operand, even though 6 was produced first.
        let recipe = Recipe {
            target: 3,
            family: 2,
            extra: vec![6],
            order: Vec::new(),
            features: [0; 8],
        };
        assert_eq!(graph.compress(&recipe).unwrap(), [(2, 4), (1, 2), (1, 6)]);
    }

    #[test]
    fn match_independent_compilations_and_charge_repeated_results() {
        let rows = [255, 29, 43, 71, 3, 5, 9, 1];
        let graph = Circuit::synthesize(&rows).unwrap().graph(&rows).unwrap();
        assert_eq!(graph.facts[3], [2, 2, 1, 4, 4, 2, 1, 0]);
        assert_eq!(graph.facts[127], [7, 1, 4, 1, 1, 1, 0, 0]);
        let method = [0x0a, 0x12, 0x31, 0x0c, 0x00, 0x11, 0x00, 0x03];
        let first = "081018200102010401080518092005400229024538477f80";
        let second = "081018200102010401080518020502090b20074038477f80";
        for (memory, families, programs) in [
            ([0; 4], [3, 1, 2], [first, first, second]),
            ([0, 0, 0, 255], [1, 2, 0], [first, second, second]),
            ([255; 4], [3, 1, 3], [first, first, second]),
        ] {
            let trials = graph.trials(&method, &memory, false).unwrap();
            assert_eq!(trials.len(), 3);
            for ((trial, family), program) in trials.iter().zip(families).zip(programs) {
                let bytes: Vec<_> = trial.code.iter().flat_map(|&(a, b)| [a, b]).collect();
                assert_eq!(trial.family, family);
                assert_eq!(hex(&bytes), program);
            }
        }
    }
}
