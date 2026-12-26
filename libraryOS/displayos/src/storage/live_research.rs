//! In-guest compiler for the two private transfers of an EL1 exchange.
//! The host supplies timings, never source, addresses, opcodes or a winner.
//! All source comes from the previous StorageOS transaction. Each offer
//! carries its own next search and a new erasure-recovery instruction.
use super::{
    FAULT, INITIAL, assemble, codec::Circuit, extend, hex, optimize, read_parent, repair_with,
};
use alloc::{format, string::String, vec::Vec};
use core::fmt::Write;
use sha2::{Digest, Sha256};

const SOUND: &str = "add x0, x0, x1\nret\nnop\nnop\n";
const INITIAL_SEARCH: [u8; 2] = [0, 0];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Task {
    challenge: u64,
    kind: Kind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Learn {
        train: bool,
    },
    Methods {
        pair: Option<[u8; 2]>,
        flags: u8,
    },
    Observe {
        costs: [u32; 2],
        excluded: [u32; 2],
        suggestion: Option<u8>,
        evaluation: Evaluation,
    },
    Replica,
    Rehearse,
    Diagnose {
        expected: u64,
        observed: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Evaluation {
    Catalog,
    Trial(usize),
    Compare([[u16; 2]; 3]),
}

#[derive(Clone)]
struct Program {
    rows: Vec<u8>,
    circuit: Option<Circuit>,
    order: [u8; 2],
    // First probe and spacing of the search performed by this version.
    search: [u8; 2],
}

fn changed(mask: u8, delta: u8) -> bool {
    (mask & delta).count_ones() % 2 == 1
}

// Find a minimum-weight collision: if two possible sources differ by
// "delta", losing those lanes plus every distinguishing parity packet
// makes the sources indistinguishable. Synthesize one more equation.
fn improve(rows: &mut Vec<u8>, evaluator: Option<&Circuit>) -> Option<u8> {
    if rows.len() < 8 {
        extend(rows)?;
        return rows.last().copied();
    }
    let table = evaluator.map_or_else(
        || {
            core::array::from_fn(|i| {
                let x = (i + 1) as u8;
                x.count_ones() as u8 + rows.iter().filter(|&&r| changed(r, x)).count() as u8
            })
        },
        |c| c.distances(rows),
    );
    let mask = if let Some(plan) = evaluator.and_then(Circuit::frontier) {
        let minimum = table.iter().min()?;
        let lost = table.iter().position(|w| w == minimum)? as u8 + 1;
        let row = *plan.get(rows.len().checked_sub(28)?)?;
        if !changed(row, lost) {
            return None;
        }
        row
    } else {
        super::frontier::greedy(&table)?
    };
    rows.push(mask);
    Some(mask)
}

impl Program {
    fn open(n: u16, text: &str, broken: bool) -> Option<Self> {
        if text.len() > 4000 {
            return None;
        }
        if text.starts_with("// KGLS1 ") && !broken {
            let (_, rows) = read_parent(n, text)?;
            return Some(Self {
                rows,
                circuit: None,
                order: [0; 2],
                search: INITIAL_SEARCH,
            });
        }
        let methods = text.starts_with("// KGLS5 ");
        let allocated = methods || text.starts_with("// KGLS4 ");
        let compiled = allocated || text.starts_with("// KGLS3 ");
        let mut header = text
            .lines()
            .next()?
            .strip_prefix(if methods {
                "// KGLS5 "
            } else if allocated {
                "// KGLS4 "
            } else if compiled {
                "// KGLS3 "
            } else {
                "// KGLS2 "
            })?
            .split(' ');
        let parent = header.next()?;
        let nonce = u64::from_str_radix(header.next()?, 16).ok()?;
        if parent.len() != 64
            || !parent
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        let mut rows = Vec::new();
        for value in text.lines().filter_map(|s| s.strip_prefix("// xor ")) {
            let row = u8::from_str_radix(value, 16).ok()?;
            if rows.len() >= 32 || row == 0 {
                return None;
            }
            if methods && rows.len() >= 28 {
                // The method transcript chooses which extension rule to
                // rederive. No row is accepted until both checks below.
                rows.push(row);
            } else if improve(&mut rows, None)? != row {
                return None;
            }
        }
        let at = text.split_once("kagiroi_transfer_plan:\nmovz x0, #")?.1;
        let order = at.lines().next()?.parse::<u16>().ok()?.to_le_bytes();
        let search_line = text.split_once("// search ")?.1.lines().next()?;
        let (center, step) = search_line.split_once(' ')?;
        let search = [center.parse().ok()?, step.parse().ok()?];
        let result = Self {
            circuit: if compiled {
                Some(Circuit::open(&rows, text)?)
            } else {
                None
            },
            rows,
            order,
            search,
        };
        if methods && result.rows.len() > 28 && result.circuit.as_ref()?.frontier().is_none() {
            // Older transcripts have no plan. Check every deferred row
            // against the original one-step generator.
            let mut prefix = result.rows[..28].to_vec();
            for &v in &result.rows[28..] {
                if improve(&mut prefix, None)? != v {
                    return None;
                }
            }
        }
        if result.rows.is_empty()
            || order.iter().any(|v| *v > 17)
            || !order.contains(&search[0])
            || !(1..=17).contains(&search[0])
            || !(1..=6).contains(&search[1])
            || text != result.compile(n, parent, nonce, broken)?
        {
            return None;
        }
        Some(result)
    }

    fn compile(&self, n: u16, parent: &str, nonce: u64, broken: bool) -> Option<String> {
        let mut body = String::from(INITIAL);
        for _ in 0..self.rows.len().min(2) {
            body = optimize(&body)?;
        }
        if broken {
            body = FAULT.into();
        }
        self.emit(n, parent, nonce, &body)
    }

    fn emit(&self, n: u16, parent: &str, nonce: u64, body: &str) -> Option<String> {
        let plan = u16::from_le_bytes(self.order);
        let version = self.circuit.as_ref().map_or(2, Circuit::version);
        let mut text = format!(
            "// KGLS{version} {parent} {nonce:016x}\nkagiroi_body_version:\nmovz x0, #{n}\nret\nkagiroi_count_read:\n{body}kagiroi_transfer_plan:\nmovz x0, #{plan}\nret\n// search {} {}\n",
            self.search[0], self.search[1]
        );
        for row in &self.rows {
            writeln!(text, "// xor {row:02x}").ok()?;
        }
        if let Some(circuit) = &self.circuit {
            circuit.write(&mut text, &self.rows)?;
        }
        let select = 0xd2800000u32 | (u32::from(plan) << 5);
        writeln!(
            text,
            "// object {}{}c0035fd6",
            assemble(n, body)?,
            hex(&select.to_le_bytes())
        )
        .ok()?;
        (text.len() <= 4000).then_some(text)
    }

    fn propose(
        &self,
        costs: [u32; 2],
        excluded: [u32; 2],
        suggestion: Option<u8>,
    ) -> Option<(usize, Vec<Self>)> {
        // Prefer a remaining portable site. If both have the same status
        // retune the more expensive one. No fixed generation order.
        let site = (0..2)
            .filter(|&i| {
                (1..=17u8)
                    .filter(|&k| k != self.order[i] && excluded[i] & (1 << k) == 0)
                    .count()
                    >= 3
            })
            .max_by_key(|&i| (self.order[i] == 0, costs[i], i == 0))?;
        let [mut center, mut step] = self.search;
        if self.search == INITIAL_SEARCH {
            center = costs[site].ilog2().saturating_sub(8).clamp(5, 14) as u8;
            step = 4;
        }
        let mut offers = Vec::new();
        let mut rows = self.rows.clone();
        improve(&mut rows, self.circuit.as_ref())?;
        let circuit = if self.circuit.is_some() {
            Some(Circuit::next(&rows, self.circuit.as_ref(), false)?)
        } else {
            None
        };
        // Follow the previous winner, then explore whole-bank, smaller
        // and larger chunks. Never re-offer a rejected grouping at a site.
        for chunk in [center, 17, center.saturating_sub(step), center + step]
            .into_iter()
            .chain(1..=17)
        {
            if !(1..=17).contains(&chunk)
                || chunk == self.order[site]
                || excluded[site] & (1 << chunk) != 0
                || offers.iter().any(|p: &Self| p.order[site] == chunk)
            {
                continue;
            }
            // A local invitation can fill the last test position. It
            // cannot select the bottleneck, revive a failed setting or
            // influence the order of the first two automatic candidates.
            let chunk = match suggestion {
                Some(k)
                    if offers.len() == 2
                        && (1..=17).contains(&k)
                        && k != self.order[site]
                        && excluded[site] & (1 << k) == 0
                        && !offers.iter().any(|p| p.order[site] == k) =>
                {
                    k
                }
                _ => chunk,
            };
            let mut order = self.order;
            order[site] = chunk;
            offers.push(Self {
                rows: rows.clone(),
                circuit: circuit.clone(),
                order,
                search: [chunk, step.div_ceil(2)],
            });
            if offers.len() == 3 {
                return Some((site, offers));
            }
        }
        None
    }
}

impl Task {
    pub(super) fn parse(token: &str) -> Option<Self> {
        let (tag, input) = token.as_bytes().split_first()?;
        if !input
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
        {
            return None;
        }
        let input = core::str::from_utf8(input).ok()?;
        let number = |start, end| u64::from_str_radix(input.get(start..end)?, 16).ok();
        let challenge = number(0, 16)?;
        let kind = match (tag, input.len()) {
            (b't' | b'a'..=b'c', 48 | 50) | (b'w', 72 | 74) => {
                let suggestion = if matches!(input.len(), 50 | 74) {
                    let k = number(48, 50)? as u8;
                    if !(1..=17).contains(&k) {
                        return None;
                    }
                    Some(k)
                } else {
                    None
                };
                let costs = [number(16, 24)? as u32, number(24, 32)? as u32];
                let excluded = [number(32, 40)? as u32, number(40, 48)? as u32];
                if costs.contains(&0) || excluded.iter().any(|v| v & !0x3fffe != 0) {
                    return None;
                }
                let evaluation = if *tag == b'w' {
                    let mut pairs = [[0; 2]; 3];
                    let scores = input.len() - 24;
                    for (i, value) in pairs.iter_mut().flatten().enumerate() {
                        *value = number(scores + i * 4, scores + 4 + i * 4)? as u16;
                        if *value == 0 {
                            return None;
                        }
                    }
                    Evaluation::Compare(pairs)
                } else if *tag == b't' {
                    Evaluation::Catalog
                } else {
                    Evaluation::Trial(usize::from(*tag - b'a'))
                };
                Kind::Observe {
                    costs,
                    excluded,
                    suggestion,
                    evaluation,
                }
            }
            (b'v', 16) => Kind::Learn { train: false },
            (b'j', 16) => Kind::Learn { train: true },
            (b'm' | b'h' | b'p' | b'q' | b'k' | b'z', 16 | 20) => Kind::Methods {
                pair: if input.len() == 20 {
                    Some([number(16, 18)? as u8, number(18, 20)? as u8])
                } else {
                    None
                },
                flags: match *tag {
                    b'z' => 124,
                    b'k' => 60,
                    b'q' => 28,
                    b'p' => 12,
                    b'h' => 4,
                    _ => 0,
                },
            },
            (b'd', 16) => Kind::Replica,
            (b'x', 16) => Kind::Rehearse,
            (b'r', 48) => Kind::Diagnose {
                expected: number(16, 32)?,
                observed: number(32, 48)?,
            },
            _ => return None,
        };
        Some(Self { challenge, kind })
    }

    pub(super) fn run(self, parent: u16, next: u16, input: &[u8]) -> Option<(String, String)> {
        let text = core::str::from_utf8(input).ok()?;
        let program = Program::open(parent, text, matches!(self.kind, Kind::Diagnose { .. }))?;
        let hash = hex(&Sha256::digest(input));
        let file = format!("el1.{next}");
        match self.kind {
            Kind::Learn { .. } | Kind::Methods { .. } => {
                if program.rows.len() < 8 || program.search == INITIAL_SEARCH {
                    return None;
                }
                // Determine the next collision using the parent's own
                // evaluator. The new program compiles both its recovery
                // equations and the evaluator for the following search.
                let mut rows = program.rows.clone();
                let circuit = match self.kind {
                    // Hold the equations fixed to compare search methods on
                    // the same work, including a full 32-equation program.
                    Kind::Methods { pair, flags } => {
                        program
                            .circuit
                            .as_ref()?
                            .evolve(&rows, self.challenge, pair, flags)?
                    }
                    Kind::Learn { train } if rows.len() < 32 => {
                        improve(&mut rows, program.circuit.as_ref())?;
                        Circuit::next(&rows, program.circuit.as_ref(), train)?
                    }
                    _ => return None,
                };
                let child = Program {
                    circuit: Some(circuit),
                    rows,
                    order: program.order,
                    search: program.search,
                };
                let source = child.compile(next, &hash, self.challenge, false)?;
                let restored = repair_with(
                    &program.rows,
                    source.as_bytes(),
                    1,
                    program.circuit.as_ref(),
                )?;
                if restored != source.as_bytes() {
                    return None;
                }
                Some((file, String::from_utf8(restored).ok()?))
            }
            Kind::Observe {
                costs,
                excluded,
                suggestion,
                evaluation,
            } => {
                let (site, offers) = program.propose(costs, excluded, suggestion)?;
                let compile = |p: &Program| p.compile(next, &hash, self.challenge, false);
                let scores = match evaluation {
                    Evaluation::Catalog => {
                        // Three KGLS5 programs can exceed one StorageOS page.
                        // The verifier recompiles each exact offer separately.
                        let compact = program.circuit.as_ref().is_some_and(|c| c.version() == 5);
                        let tag = if compact { "KGLAB2" } else { "KGLAB1" };
                        let mut catalog = format!("{tag} {site} {hash} {:016x}\n", self.challenge);
                        for offer in &offers {
                            let source = compile(offer)?;
                            if compact {
                                writeln!(
                                    catalog,
                                    "// offer {:x}",
                                    Sha256::digest(source.as_bytes())
                                )
                                .ok()?;
                            } else {
                                catalog.push_str(&source);
                            }
                        }
                        return (catalog.len() <= 4000).then(|| ("el1.plan".into(), catalog));
                    }
                    // A disposable guest reassembles the exact proposal it
                    // ran. Trial disks are never selected for publication.
                    Evaluation::Trial(index) => {
                        return Some((file, compile(offers.get(index)?)?));
                    }
                    Evaluation::Compare(pairs) => pairs,
                };
                // Per-mille of the control in both orders. The independent
                // auditor recomputes each ratio from the two execution pages.
                let best = scores
                    .iter()
                    .enumerate()
                    .filter(|(_, pair)| pair.iter().all(|&cost| cost <= 950))
                    .min_by_key(|(_, pair)| (pair[0] + pair[1], pair[0].max(pair[1])))?
                    .0;
                let source = compile(&offers[best])?;
                if !program.rows.is_empty()
                    && repair_with(
                        &program.rows,
                        source.as_bytes(),
                        1,
                        program.circuit.as_ref(),
                    )? != source.as_bytes()
                {
                    return None;
                }
                Some((file, source))
            }
            Kind::Rehearse | Kind::Replica => {
                if program.rows.len() < 2 || program.search == INITIAL_SEARCH {
                    return None;
                }
                Some((
                    file,
                    program.compile(next, &hash, self.challenge, self.kind == Kind::Rehearse)?,
                ))
            }
            Kind::Diagnose { expected, observed } => {
                // Recover the bias from the observed postcondition failure.
                // Only diagnose the actual offending instruction. Never
                // substitute a known good binary for an unexplained fault.
                let body = text
                    .split_once("kagiroi_count_read:\n")?
                    .1
                    .split_once("kagiroi_transfer_plan:")?
                    .0;
                let amount: u64 = body
                    .lines()
                    .next()?
                    .strip_prefix("movz x2, #")?
                    .parse()
                    .ok()?;
                if expected == 0 || observed.checked_sub(expected)? != amount || amount == 0 {
                    return None;
                }
                let fixed = optimize(&optimize(
                    &body.replace(&format!("movz x2, #{amount}"), "movz x2, #0"),
                )?)?;
                if fixed != SOUND {
                    return None;
                }
                // The stable version remains the parent. The rejected hash
                // is recorded in the diagnosis, not in the adopted lineage.
                let stable = text.split_whitespace().nth(2)?;
                let patched = program.emit(next, stable, self.challenge, &fixed)?;
                Program::open(next, &patched, false)?;
                Some((file, patched))
            }
        }
    }
}

pub(super) fn prove(n: u16, input: &[u8], challenge: u64) -> Option<(String, String)> {
    let program = Program::open(n, core::str::from_utf8(input).ok()?, false)?;
    let mut h = Sha256::new();
    h.update(challenge.to_le_bytes());
    h.update(input);
    let version = if let Some(circuit) = &program.circuit {
        h.update(circuit.distances(&program.rows));
        circuit.version()
    } else {
        2
    };
    let repair = |rows: &[u8], lost| repair_with(rows, input, lost, program.circuit.as_ref());
    let mut count = 0;
    let mut extra = 0;
    for lost in 1..=255 {
        if let Some(bytes) = repair(&program.rows, lost) {
            if bytes != input {
                return None;
            }
            h.update([lost]);
            h.update(bytes);
            count += 1;
        }
        if program.rows.len() > 8 {
            let (last, prior) = program.rows.split_last()?;
            let mut kept: Vec<_> = prior
                .iter()
                .copied()
                .filter(|&r| !changed(r, lost))
                .collect();
            if repair(&kept, lost).is_some() {
                return None;
            }
            kept.push(*last);
            if let Some(bytes) = repair(&kept, lost) {
                if bytes != input {
                    return None;
                }
                h.update([0, lost]);
                h.update(bytes);
                extra += 1;
            }
        }
    }
    let mut proof = format!(
        "KGLP{version} {n} {:x} {challenge:016x} {count} {extra} {:x}\n",
        Sha256::digest(input),
        h.finalize()
    );
    if let Some(circuit) = &program.circuit {
        circuit.append_transfer(&program.rows, input, challenge, &mut proof)?;
        if let Some(plan) = circuit.frontier() {
            let rows = &program.rows;
            let mut original = rows.get(..28)?.to_vec();
            if rows.len() == 32 {
                for _ in 0..4 {
                    improve(&mut original, None)?;
                }
            }
            super::frontier_proof::append(
                rows, &original, circuit, plan, input, challenge, &mut proof,
            )?;
        }
    }
    Some(("el1.proof".into(), proof))
}

#[cfg(test)]
mod tests {
    use super::super::Request;
    use super::*;

    fn run(parent: u16, n: u16, query: &str, input: &str) -> Option<String> {
        Request::new(parent.into(), n.into(), query)?
            .build(input.as_bytes())
            .map(|v| v.1)
    }

    fn full() -> String {
        let mut seed = String::new();
        for n in 1..=9 {
            seed = run(n - 1, n, "u0000000000000042", &seed).unwrap();
        }
        seed
    }

    fn allocated_parent() -> String {
        let mut rows = Vec::new();
        while rows.len() < 28 {
            improve(&mut rows, None).unwrap();
        }
        let parent = Program {
            circuit: Circuit::scheduled(&rows, [1, 2, 6]),
            rows,
            order: [6, 9],
            search: [6, 1],
        };
        parent
            .compile(
                56,
                "351f6a02241a6fb79ec0b6be7680b1b18945e1c3fce766022014e5e62a9dc4ef",
                0xab6b794ccdbf9794,
                false,
            )
            .unwrap()
    }

    #[test]
    fn repair_midway_does_not_advance_the_recovery_plan() {
        use super::super::RepairWatch;
        let first = run(56, 57, "z0000000000000000", &allocated_parent()).unwrap();
        let row1 = run(57, 58, "v0101010101010101", &first).unwrap();
        let row2 = run(58, 59, "v0202020202020202", &row1).unwrap();
        let (attempt, watch) =
            RepairWatch::arm(59, 60, "g00000000000000350000000000000036").unwrap();
        let (file, failed) = attempt.build(row2.as_bytes()).unwrap();
        let (target, request) = watch.observe([59, 60, 424039, 424040]).unwrap();
        assert_eq!(file, target);
        let (_, fixed) = request.build(failed.as_bytes()).unwrap();
        let hash = |code: &str| hex(&Sha256::digest(code.as_bytes()));
        assert_eq!(
            hash(&fixed),
            "a67a6dd52ba2a0a509f2f4134627fccacd09616cc3f464ad2d5176cb657b5adb"
        );
        // Refusal consumes a generation number, never a row or the parent.
        let copy = run(61, 62, "d0000000000000037", &fixed).unwrap();
        assert_eq!(
            hash(&copy),
            "267052435d131cf60547b690f5a2abc370c385421bd0f6a74d71b4de6032f170"
        );
        let row3 = run(61, 63, "v0000000000000038", &fixed).unwrap();
        let row4 = run(63, 64, "v0000000000000039", &row3).unwrap();
        assert_eq!(
            hash(&row4),
            "ecb0f0073d90653305f578b61b16798956d688f5a31ca5020d9d0e0529fc2309"
        );
        assert!(
            Program::open(64, &row4, false)
                .unwrap()
                .rows
                .ends_with(&[0xb1, 0xaa, 0xcf, 0xd6])
        );
    }

    #[test]
    fn exact_order_is_replayed_only_when_earned_by_this_lineage() {
        let first = run(56, 57, "p0000000000000000", &allocated_parent()).unwrap();
        assert_eq!(
            hex(&Sha256::digest(first.as_bytes())),
            "2f11f27de64b110bd4f61ac7c4a8073d282b8b1485341775af6a9354b98d1b80"
        );
        assert!(first.contains(" 27 471 "));
        assert!(first.contains(" 0c0000 "));
        assert!(run(57, 58, "p0101010101010101", &first).is_none());
        for changed in [
            first.replace(" 0c0000 ", " 040000 "),
            first.replace(" 0c0000 ", " 080000 "),
            first.replace(" 27 471 ", " 27 470 "),
        ] {
            assert_ne!(first, changed);
            assert!(run(57, 57, "u0123456789abcdef", &changed).is_none());
        }
        let second = run(57, 58, "m01010101010101012094", &first).unwrap();
        assert!(second.contains(" 27 467 "));
        assert_eq!(
            hex(&Sha256::digest(second.as_bytes())),
            "9cc11ddfefa93a7f947add8a88f8abe64872d0a8afc7312543f201f634476a2f"
        );
        assert!(
            run(58, 58, "u0123456789abcdef", &second)
                .unwrap()
                .ends_with("KGLB1 27 27\n")
        );
    }

    #[test]
    fn method_programs_are_rederived_and_cannot_change_repair_or_select_a_trial() {
        let learn = "m0000000000000000";
        assert!(run(9, 10, learn, &full()).is_none());
        for bad in [
            "m",
            "m0000000000000000ab",
            "m0000000000000000ABCD",
            "m0000000000000000abcde",
        ] {
            assert!(Task::parse(bad).is_none());
        }
        let prior = run(56, 57, learn, &allocated_parent()).unwrap();
        for (from, to) in [
            ("// KGLS5 3220ba49", "// KGLS5 3220BA49"),
            (" 000000 221248", " 000001 221248"),
            (" 000000 221248", " 010000 221248"),
            (" 000000 221248", " 040000 221248"),
            (" 000000 221248", " 000000 231248"),
            (" 00040a10 f71c", " 00040a11 f71c"),
            (" 00040a10 f71c", " 00040a10 f71d"),
            ("// inventor 0a310c", "// inventor 2e31f5"),
            ("// layout 080102", "// layout 000000"),
            ("// KGLS5 ", "// KGLS4 "),
        ] {
            let altered = prior.replace(from, to);
            assert_ne!(prior, altered);
            assert!(run(57, 57, "u0000000000000001", &altered).is_none());
        }
        assert!(run(57, 58, "j0123456789abcdef", &prior).is_none());
        let bad = run(57, 58, "x0123456789abcdef", &prior).unwrap();
        let fixed = run(
            58,
            59,
            "r0123456789abcdef00000000000000420000000000000043",
            &bad,
        )
        .unwrap();
        let method = prior.lines().find(|s| s.starts_with("// method ")).unwrap();
        assert!(fixed.contains(method));
        let query = "0123456789abcdef00080000000100000000000000000000";
        let catalog = run(59, 60, &format!("t{query}"), &fixed).unwrap();
        assert!(catalog.starts_with("KGLAB2 ") && catalog.len() <= 4000);
        for tag in ['a', 'b', 'c'] {
            let offer = run(59, 60, &format!("{tag}{query}"), &fixed).unwrap();
            assert!(catalog.contains(&format!(
                "// offer {:x}\n",
                Sha256::digest(offer.as_bytes())
            )));
        }
        assert!(run(59, 60, &format!("w{query}{}", "03b7".repeat(6)), &fixed).is_none());
    }

    #[test]
    fn the_guest_repairs_only_the_exact_trial_from_a_matching_rollback_observation() {
        use super::super::{RepairWatch, fingerprint};
        let seed = full();
        let code = run(
            9,
            10,
            "a0123456789abcdef00080000000100000000000000000000",
            &seed,
        )
        .unwrap();
        let token = "g00000000000000350000000000000036";
        let (test, watch) = RepairWatch::arm(10, 13, token).unwrap();
        let (file, bad) = test.build(code.as_bytes()).unwrap();
        assert_eq!(file, "el1.13");
        assert!(bad.contains("movz x2, #1"));
        let (read, request) = watch.observe([10, 13, 424039, 424040]).unwrap();
        assert_eq!(read, file);
        let (name, repaired) = request.build(bad.as_bytes()).unwrap();
        assert_eq!(name, "el1.14");
        assert_ne!(
            fingerprint(repaired.as_bytes()),
            fingerprint(bad.as_bytes())
        );
        assert!(repaired.contains(SOUND));
        assert!(
            repaired
                .lines()
                .next()
                .unwrap()
                .ends_with("0000000000000036")
        );
        assert!(run(14, 15, "v0000000000000037", &repaired).is_some());
        assert!(
            watch
                .observe([10, 13, 2, 9])
                .unwrap()
                .1
                .build(bad.as_bytes())
                .is_none()
        );
        for mismatch in [
            [9, 13, 2, 3],
            [10, 12, 2, 3],
            [10, 13, 2, 2],
            [10, 13, 0, 1],
        ] {
            assert!(watch.observe(mismatch).is_none());
        }
        for (a, b, text) in [
            (0, 13, token),
            (13, 13, token),
            (10, 65535, token),
            (10, 13, "g"),
            (10, 13, "g00000000000000350000000000000035"),
            (10, 13, "g0000000000000035000000000000003F"),
        ] {
            assert!(RepairWatch::arm(a, b, text).is_none());
        }
    }

    #[test]
    fn the_synthesized_program_selects_its_own_next_equation_and_survives_repair() {
        let event = "v0123456789abcdef";
        let seed = full();
        let mut code = run(
            9,
            10,
            "a0123456789abcdef00080000000100000000000000000000",
            &seed,
        )
        .unwrap();
        assert!(run(9, 10, event, &seed).is_none());
        let mut rows = Program::open(10, &code, false).unwrap().rows;
        for n in 11..=15 {
            let old = code;
            code = run(n - 1, n, event, &old).unwrap();
            assert!(code.starts_with("// KGLS3 "));
            improve(&mut rows, None).unwrap();
            let compiled = Program::open(n, &code, false).unwrap();
            assert_eq!(compiled.rows, rows);
            let circuit = compiled.circuit.unwrap();
            let counts = circuit.distances(&rows);
            for delta in 1..=255u8 {
                assert_eq!(
                    counts[delta as usize - 1] as usize,
                    delta.count_ones() as usize
                        + rows.iter().filter(|&&r| changed(r, delta)).count()
                );
                let data = &code.as_bytes()[..(usize::from(delta) + 1)];
                assert_eq!(
                    repair_with(&rows, data, delta, Some(&circuit)).unwrap(),
                    data
                );
            }
            if n == 11 {
                assert!(code.contains("// circuit 22 16 20 14 2 "));
                assert!(
                    run(
                        n,
                        n + 1,
                        event,
                        &code.replace("// circuit 22", "// circuit 21")
                    )
                    .is_none()
                );
                let mut forged = code.clone();
                let at = forged.find(" 14 2 ").unwrap() + 6;
                forged.replace_range(at..at + 4, "0101");
                assert!(run(n, n + 1, event, &forged).is_none());
            }
        }
        let proof = run(15, 15, "u000000000000000f", &code).unwrap();
        assert!(proof.starts_with("KGLP3 15 ") && proof.contains(" 255 "));
        let bad = run(15, 16, "x0000000000000042", &code).unwrap();
        let good = run(
            16,
            17,
            "r00000000000000420000000000000009000000000000000a",
            &bad,
        )
        .unwrap();
        let saved =
            |s: &str| String::from(s.lines().find(|l| l.starts_with("// circuit ")).unwrap());
        assert_eq!(saved(&code), saved(&good));
        assert!(run(17, 18, event, &good).is_some());
        let catalog = run(
            17,
            18,
            "t0123456789abcdef00080000000100000000000000000000",
            &good,
        )
        .unwrap();
        assert_eq!(catalog.matches("// circuit ").count(), 3);
    }

    #[test]
    fn the_learner_replaces_its_allocator_and_uses_it_for_the_next_search() {
        let learn = "v0123456789abcdef";
        let schedule = "j0123456789abcdef";
        let mut prior = run(
            9,
            10,
            "a0123456789abcdef00080000000100000000000000000000",
            &full(),
        )
        .unwrap();
        assert!(run(10, 11, schedule, &prior).is_none());
        for n in 11..=24 {
            prior = run(n - 1, n, learn, &prior).unwrap();
        }
        for (i, expected) in [
            "000000 060000 10 24 605",
            "060000 010600 18 24 651",
            "010600 010206 17 25 583",
            "010206 010206 17 26 631",
            "010206 080102 17 27 675",
        ]
        .iter()
        .enumerate()
        {
            let n = 25 + i as u16;
            let current = run(n - 1, n, if i == 0 { schedule } else { learn }, &prior).unwrap();
            assert!(current.starts_with("// KGLS4 "));
            assert!(current.contains(&format!("// layout {expected} ")));
            let altered = current.replace(
                &format!("// layout {expected} "),
                "// layout 000000 000000 10 1 1 ",
            );
            assert!(run(n, n, "u0123456789abcdef", &altered).is_none());
            let proof = run(n, n, "u0123456789abcdef", &current).unwrap();
            assert!(proof.starts_with("KGLP4 ") && proof.contains(" 255 "));
            let compiled = Program::open(n, &current, false).unwrap();
            let circuit = compiled.circuit.unwrap();
            let counts = circuit.distances(&compiled.rows);
            for delta in 1..=255u8 {
                let expected = delta.count_ones() as usize
                    + compiled.rows.iter().filter(|&&r| changed(r, delta)).count();
                assert_eq!(counts[delta as usize - 1] as usize, expected);
            }
            prior = current;
        }
        let bad = run(29, 30, "x0123456789abcdef", &prior).unwrap();
        let fixed = run(
            30,
            31,
            "r0123456789abcdef00000000000000420000000000000043",
            &bad,
        )
        .unwrap();
        let line = |s: &str| {
            s.lines()
                .find(|l| l.starts_with("// layout "))
                .map(String::from)
                .unwrap()
        };
        assert_eq!(line(&prior), line(&fixed));
        assert!(
            run(
                31,
                32,
                "t0123456789abcdef00080000000100000000000000000000",
                &fixed
            )
            .unwrap()
            .len()
                <= 4000
        );
    }

    #[test]
    fn the_guest_targets_the_expensive_site_and_carries_the_learned_search() {
        let seed = full();
        let task = "0123456789abcdef00080000000100000000000000000000";
        let catalog = run(9, 10, &format!("t{task}"), &seed).unwrap();
        assert!(catalog.starts_with("KGLAB1 0 "));
        assert_eq!(catalog.matches("// KGLS2 ").count(), 3);
        // One offer wins only one order. The second wins both.
        let decision = format!("w{task}00010400030002ff03e803e8");
        let program = run(9, 10, &decision, &seed).unwrap();
        assert_eq!(run(9, 10, &format!("b{task}"), &seed).unwrap(), program);
        for tag in ['a', 'c'] {
            let other = run(9, 10, &format!("{tag}{task}"), &seed).unwrap();
            assert_ne!(other, program);
            assert!(catalog.contains(&other));
        }
        assert!(run(9, 10, &format!("d{task}"), &seed).is_none());
        assert!(
            run(10, 11, "d0000000000000088", &program)
                .unwrap()
                .contains(SOUND)
        );
        assert!(catalog.contains(&program));
        assert!(program.contains("// search 17 2\n"));
        assert!(program.contains("kagiroi_transfer_plan:\nmovz x0, #17\n"));
        let proof = run(10, 10, "u0000000000000043", &program).unwrap();
        assert!(proof.starts_with("KGLP2 10 "));
        let fields = proof.split_whitespace().collect::<Vec<_>>();
        assert_eq!(fields[4], "255");
        assert!(fields[5].parse::<u32>().unwrap() > 0);
        let future = run(10, 11, &format!("t{task}"), &program).unwrap();
        assert!(future.starts_with("KGLAB1 1 "));
        assert!(future.contains("// search 17 1\n"));
        assert!(future.contains("movz x0, #4369\n"));
        assert!(run(9, 10, &format!("w{task}000104000400000103e803e8"), &seed).is_none());
        let history = run(
            9,
            10,
            "t0123456789abcdef00080000000100000002000000000000",
            &seed,
        )
        .unwrap();
        assert!(!history.contains("// search 17 "));
        let other = run(
            9,
            10,
            "t0123456789abcdef00080000000100000003fffe00000000",
            &seed,
        )
        .unwrap();
        assert!(other.starts_with("KGLAB1 1 "));
        assert!(
            run(
                9,
                10,
                "t0123456789abcdef00080000000100000003fffe0003fffe",
                &seed
            )
            .is_none()
        );
        assert!(
            run(
                9,
                10,
                "t0123456789abcdef00000000000100000000000000000000",
                &seed
            )
            .is_none()
        );
    }

    #[test]
    fn an_invitation_can_supply_a_trial_but_never_select_a_winner() {
        let seed = full();
        let task = "0123456789abcdef00080000000100000000000000000000";
        for tag in ['a', 'b'] {
            assert_eq!(
                run(9, 10, &format!("{tag}{task}0d"), &seed),
                run(9, 10, &format!("{tag}{task}"), &seed)
            );
        }
        let third = run(9, 10, &format!("c{task}0d"), &seed).unwrap();
        assert!(third.contains("// search 13 2\n"));
        let plan = run(9, 10, &format!("t{task}0d"), &seed).unwrap();
        assert!(plan.starts_with("KGLAB1 0 ") && plan.contains(&third));
        assert_eq!(
            run(9, 10, &format!("w{task}0d03e803e803e803e803000300"), &seed).unwrap(),
            third
        );
        assert!(run(9, 10, &format!("w{task}0d03e803e803e803e803000400"), &seed).is_none());
        for invalid in ["00", "12", "ff", "0", "x1"] {
            assert!(run(9, 10, &format!("t{task}{invalid}"), &seed).is_none());
        }
        let blocked = "0123456789abcdef00080000000100000000200000000000";
        assert_eq!(
            run(9, 10, &format!("t{blocked}0d"), &seed),
            run(9, 10, &format!("t{blocked}"), &seed)
        );
        assert_eq!(
            run(9, 10, &format!("t{task}11"), &seed),
            run(9, 10, &format!("t{task}"), &seed)
        );
    }

    #[test]
    fn a_quarantined_version_must_be_diagnosed_before_recompilation() {
        let seed = full();
        let task = "w0123456789abcdef0008000000010000000000000000000000010400030002ff03e803e8";
        let good = run(9, 10, task, &seed).unwrap();
        let bad = run(10, 11, "x0000000000000088", &good).unwrap();
        let repair = "r000000000000004500000000000000420000000000000043";
        assert!(run(11, 12, task, &bad).is_none());
        assert!(run(11, 12, &repair.replace("0043", "0044"), &bad).is_none());
        assert!(run(10, 11, repair, &good).is_none());
        assert!(run(11, 12, repair, &bad.replace("movz x2, #1", "movz x2, #2")).is_none());
        let fixed = run(11, 12, repair, &bad).unwrap();
        assert!(fixed.contains(&hex(&Sha256::digest(good.as_bytes()))));
        assert!(fixed.contains(SOUND));
        assert!(run(12, 13, task, &fixed).is_some());
        assert!(run(12, 13, task, &fixed.replace("ret", "nop")).is_none());
    }
}
