//! A small, closed assembler and the S3 eight-fragment recovery language.
//! The guest can propose bytes, never install them. A VM owner independently
//! checks both compilations before offering an image to the EL1 rendezvous.
use alloc::{format, string::String, vec, vec::Vec};
use core::fmt::Write;
use sha2::{Digest, Sha256};

#[path = "live_codec.rs"]
mod codec;
#[path = "live_construct.rs"]
mod construct;
#[path = "live_frontier.rs"]
mod frontier;
#[path = "live_frontier_proof.rs"]
mod frontier_proof;
#[path = "live_horizon.rs"]
mod horizon;
#[path = "live_layout.rs"]
mod layout;
#[path = "live_lower_bound.rs"]
mod lower_bound;
#[path = "live_method.rs"]
mod method;
#[path = "live_method_graph.rs"]
mod method_graph;
#[path = "live_order.rs"]
mod order;
#[path = "live_portfolio.rs"]
mod portfolio;
#[path = "live_research.rs"]
mod research;
#[cfg(any(test, all(target_arch = "aarch64", target_feature = "neon")))]
#[path = "live_stripes.rs"]
mod stripes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Request {
    parent: u16,
    next: u16,
    challenge: u64,
    fault: bool,
    research: Option<research::Task>,
}

fn hex(data: &[u8]) -> String {
    let mut s = String::new();
    for b in data {
        write!(s, "{b:02x}").unwrap();
    }
    s
}

// Pivot on the least significant unknown. Known symbols are subtracted
// before entry. A dependent system must not produce a repaired word.
fn solve(rows: &[u8], lost: u8, parity: impl IntoIterator<Item = u64>) -> Option<[u64; 8]> {
    let mut basis = [(0u8, 0u64); 8];
    for (&row, mut y) in rows.iter().zip(parity) {
        let mut x = row & lost;
        while x != 0 {
            let cell = &mut basis[x.trailing_zeros() as usize];
            if cell.0 == 0 {
                *cell = (x, y);
                break;
            }
            x ^= cell.0;
            y ^= cell.1;
        }
        if x == 0 && y != 0 {
            return None;
        }
    }
    let mut words = [0; 8];
    for i in (0..8).rev() {
        if lost & (1 << i) != 0 {
            let (mask, value) = basis[i];
            if mask == 0 {
                return None;
            }
            words[i] = value ^ equation(mask, &words);
        }
    }
    Some(words)
}

fn equation<W: Copy + Default + core::ops::BitXor<Output = W>>(mask: u8, words: &[W; 8]) -> W {
    words
        .iter()
        .enumerate()
        .filter(|(i, _)| mask & (1 << i) != 0)
        .fold(W::default(), |x, (_, word)| x ^ *word)
}

// Same objective as s3_features.choose. Find a real unsolved erasure,
// then maximize coverage at that weight without removing a previous row.
fn extend(rows: &mut Vec<u8>) -> Option<()> {
    let mut misses: Vec<_> = (1..=255u8)
        .filter(|&m| solve(rows, m, [0; 8]).is_none())
        .collect();
    let first = *misses.iter().min_by_key(|m| (m.count_ones(), **m))?;
    misses.retain(|m| m.count_ones() == first.count_ones());
    let mut best = None;
    for row in 1..=255u8 {
        rows.push(row);
        if solve(rows, first, [0; 8]).is_some() {
            let left = misses
                .iter()
                .filter(|&&m| solve(rows, m, [0; 8]).is_none())
                .count();
            let score = (left, row.count_ones(), row);
            if best.is_none_or(|old| score < old) {
                best = Some(score);
            }
        }
        rows.pop();
    }
    rows.push(best?.2);
    Some(())
}

// Repair a source transfer stripe by stripe. All eight input lanes are
// erased as requested before the decoder sees the surviving words.
fn repair(rows: &[u8], input: &[u8], lost: u8) -> Option<Vec<u8>> {
    repair_with(rows, input, lost, None)
}

fn repair_with(
    rows: &[u8],
    input: &[u8],
    lost: u8,
    program: Option<&codec::Circuit>,
) -> Option<Vec<u8>> {
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    if input.len() >= 128
        && let Some(layout) = program.and_then(codec::Circuit::layout)
    {
        return stripes::repair(rows, input, lost, layout);
    }
    repair_scalar(rows, input, lost, program)
}

fn repair_scalar(
    rows: &[u8],
    input: &[u8],
    lost: u8,
    program: Option<&codec::Circuit>,
) -> Option<Vec<u8>> {
    let accumulate = |words: &[u64; 8], parity: &mut [u64]| {
        if let Some(circuit) = program {
            circuit.accumulate(rows, words, parity);
        } else {
            for (&mask, slot) in rows.iter().zip(parity) {
                *slot ^= equation(mask, words);
            }
        }
    };
    let mut output = Vec::with_capacity(input.len());
    let mut parity = vec![0; rows.len()];
    for stripe in input.chunks(64) {
        let mut padded = [0; 64];
        padded[..stripe.len()].copy_from_slice(stripe);
        let mut words = core::array::from_fn(|i| {
            u64::from_le_bytes(padded[i * 8..i * 8 + 8].try_into().unwrap())
        });
        parity.fill(0);
        accumulate(&words, &mut parity);
        for (i, word) in words.iter_mut().enumerate() {
            if lost & (1 << i) != 0 {
                *word = 0;
            }
        }
        accumulate(&words, &mut parity);
        let decoded = solve(rows, lost, parity.iter().copied())?;
        for (dst, (word, missing)) in padded.chunks_exact_mut(8).zip(words.iter().zip(decoded)) {
            dst.copy_from_slice(&(word ^ missing).to_le_bytes());
        }
        output.extend_from_slice(&padded[..stripe.len()]);
    }
    Some(output)
}

const INITIAL: &str = "movz x2, #0\nadd x0, x0, x1\nadd x0, x0, x2\nret\n";
const FAULT: &str = "movz x2, #1\nadd x0, x0, x1\nadd x0, x0, x2\nret\n";

fn optimize(body: &str) -> Option<String> {
    // One proven rewrite per build. Keep a constant 16-byte footprint.
    match body {
        INITIAL => Some(body.replace("add x0, x0, x2\nret\n", "ret\nnop\n")),
        "movz x2, #0\nadd x0, x0, x1\nret\nnop\n" => {
            Some(format!("{}nop\n", body.strip_prefix("movz x2, #0\n")?))
        }
        "add x0, x0, x1\nret\nnop\nnop\n" => Some(body.into()),
        _ => None,
    }
}

fn assemble(version: u16, body: &str) -> Option<String> {
    let mut words = vec![0xd2800000u32 | (u32::from(version) << 5), 0xd65f03c0];
    for line in body.lines() {
        words.push(match line {
            "movz x2, #0" => 0xd2800002,
            "movz x2, #1" => 0xd2800022,
            "add x0, x0, x1" => 0x8b010000,
            "add x0, x0, x2" => 0x8b020000,
            "ret" => 0xd65f03c0,
            "nop" => 0xd503201f,
            _ => return None,
        });
    }
    (words.len() == 6).then(|| {
        hex(&words
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>())
    })
}

fn source(n: u16, parent: &str, challenge: u64, body: &str, rows: &[u8]) -> Option<String> {
    let mut text = format!(
        "// KGLS1 {parent} {challenge:016x}\nkagiroi_body_version:\nmovz x0, #{n}\nret\nkagiroi_count_read:\n{body}"
    );
    for row in rows {
        writeln!(text, "// xor {row:02x}").ok()?;
    }
    writeln!(text, "// object {}", assemble(n, body)?).ok()?;
    Some(text)
}

fn read_parent(n: u16, text: &str) -> Option<(&str, Vec<u8>)> {
    let (parent, nonce) = text
        .lines()
        .next()?
        .strip_prefix("// KGLS1 ")?
        .split_once(' ')?;
    if parent.len() != 64 || !parent.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let body = text
        .split_once("kagiroi_count_read:\n")?
        .1
        .split_once("//")?
        .0;
    let mut rows = Vec::new();
    for line in text.lines().filter_map(|s| s.strip_prefix("// xor ")) {
        if rows.len() == 8 {
            return None;
        }
        extend(&mut rows)?;
        if rows.last() != Some(&u8::from_str_radix(line, 16).ok()?) {
            return None;
        }
    }
    let mut expected = String::from(INITIAL);
    for _ in &rows {
        expected = optimize(&expected)?;
    }
    if body != expected
        || (n == 1) != rows.is_empty()
        || text != source(n, parent, u64::from_str_radix(nonce, 16).ok()?, body, &rows)?
    {
        return None;
    }
    Some((body, rows))
}

// One explicitly armed developer trial. The shell supplies only the two
// challenges. Neither an expected value nor a replacement instruction is
// supplied by the author of the trial.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RepairWatch {
    restored: u16,
    failed: u16,
    correction: u64,
}

impl RepairWatch {
    pub(super) fn arm(parent: u32, next: u32, token: &str) -> Option<(Request, Self)> {
        let pair = token.strip_prefix('g')?;
        if pair.len() != 32
            || !pair
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || parent == 0
            || parent >= next
            || next >= u16::MAX.into()
        {
            return None;
        }
        let (test, fix) = pair.split_at(16);
        if test == fix {
            return None;
        }
        let request = Request::new(parent, next, &format!("x{test}"))?;
        Some((
            request,
            Self {
                restored: request.parent,
                failed: request.next,
                correction: u64::from_str_radix(fix, 16).ok()?,
            },
        ))
    }

    pub(super) fn observe(
        self,
        [parent, failed, expected, observed]: [u64; 4],
    ) -> Option<(String, Request)> {
        if parent != u64::from(self.restored)
            || failed != u64::from(self.failed)
            || expected == 0
            || expected == observed
        {
            return None;
        }
        let name = format!("el1.{failed}");
        let token = format!("r{:016x}{expected:016x}{observed:016x}", self.correction);
        let request = Request::new(failed as u32, failed as u32 + 1, &token)?;
        Some((name, request))
    }
}

pub(super) fn fingerprint(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data).into()
}

impl Request {
    pub(super) fn new(parent: u32, next: u32, token: &str) -> Option<Self> {
        if parent > 0 && next > parent && !token.starts_with(['u', 'f']) {
            return Some(Self {
                parent: parent.try_into().ok()?,
                next: next.try_into().ok()?,
                challenge: 0,
                fault: false,
                research: Some(research::Task::parse(token)?),
            });
        }
        let fault = token.starts_with('f');
        if token.len() != 17
            || !(token.starts_with('u') || fault)
            || next == 0
            || next < parent
            || (parent == 0 && next != 1)
            || (fault && (parent == 0 || parent == next))
        {
            return None;
        }
        Some(Self {
            parent: parent.try_into().ok()?,
            next: next.try_into().ok()?,
            challenge: u64::from_str_radix(&token[1..], 16).ok()?,
            fault,
            research: None,
        })
    }

    pub(super) fn build(self, input: &[u8]) -> Option<(String, String)> {
        if let Some(task) = self.research {
            return task.run(self.parent, self.next, input);
        }
        if self.parent == self.next
            && (input.starts_with(b"// KGLS2 ")
                || input.starts_with(b"// KGLS3 ")
                || input.starts_with(b"// KGLS4 ")
                || input.starts_with(b"// KGLS5 "))
        {
            return research::prove(self.next, input, self.challenge);
        }
        let hash = hex(&Sha256::digest(input));
        let next = self.next;
        let mut rows = Vec::new();
        let mut body = String::from(INITIAL);
        if self.parent == 0 {
            if !input.is_empty() {
                return None;
            }
        } else {
            let text = core::str::from_utf8(input).ok()?;
            let (old, program) = read_parent(self.parent, text)?;
            rows = program;
            if self.parent == next {
                // A fresh, boot-specific challenge covers all recovered bytes
                // and the exact set of decodable erasures.
                let mut h = Sha256::new();
                h.update(self.challenge.to_le_bytes());
                h.update(input);
                let mut count = 0;
                for lost in 1..=255 {
                    if let Some(bytes) = repair(&rows, input, lost) {
                        if bytes != input {
                            return None;
                        }
                        h.update([lost]);
                        h.update(bytes);
                        count += 1;
                    }
                }
                return Some((
                    "el1.proof".into(),
                    format!(
                        "KGLP1 {next} {hash} {:016x} {count} {:x}\n",
                        self.challenge,
                        h.finalize()
                    ),
                ));
            }
            body = optimize(old)?;
            extend(&mut rows)?;
            if self.fault {
                body = FAULT.into();
            }
        }
        let output = source(next, &hash, self.challenge, &body, &rows)?;
        // Transfer the child's source through the running parent's codec.
        if rows.len() > 1 {
            let recovered = repair(&rows[..rows.len() - 1], output.as_bytes(), 1)?;
            if recovered != output.as_bytes() {
                return None;
            }
            return Some((format!("el1.{next}"), String::from_utf8(recovered).ok()?));
        }
        Some((format!("el1.{next}"), output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TOKEN: &str = "u0123456789abcdef";

    #[test]
    fn parent_rebuilds_the_next_source_and_eventually_exhausts_repair() {
        let mut text = String::new();
        let mut solved = 0;
        for n in 1..=9 {
            text = Request::new(n - 1, n, TOKEN)
                .unwrap()
                .build(text.as_bytes())
                .unwrap()
                .1;
            let proof = Request::new(n, n, TOKEN)
                .unwrap()
                .build(text.as_bytes())
                .unwrap()
                .1;
            let count = proof
                .split_whitespace()
                .nth(4)
                .unwrap()
                .parse::<u32>()
                .unwrap();
            assert!(n == 1 || count > solved);
            solved = count;
        }
        assert_eq!(solved, 255);
        assert!(
            Request::new(9, 10, TOKEN)
                .unwrap()
                .build(text.as_bytes())
                .is_none()
        );
    }

    #[test]
    fn changed_code_and_faults_cannot_become_parents() {
        let seed = Request::new(0, 1, TOKEN).unwrap().build(&[]).unwrap().1;
        let broken = Request::new(1, 2, "f0123456789abcdef")
            .unwrap()
            .build(seed.as_bytes())
            .unwrap()
            .1;
        for input in [seed.replace("ret", "nop"), broken] {
            assert!(
                Request::new(2, 3, TOKEN)
                    .unwrap()
                    .build(input.as_bytes())
                    .is_none()
            );
        }
        assert!(Request::new(2, 1, TOKEN).is_none());
        assert!(Request::new(2, 65536, TOKEN).is_none());
    }
}
