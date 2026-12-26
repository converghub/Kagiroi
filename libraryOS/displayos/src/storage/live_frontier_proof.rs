//! Replay shortest ambiguous erasures and all their one-packet repairs.
//! Source reconstruction is performed by the normal recovery engine. The
//! verifier independently checks rank and predicts each recovered hash.
use super::{codec::Circuit, hex, repair_with};
use alloc::{string::String, vec::Vec};
use core::fmt::Write;
use sha2::{Digest, Sha256};

fn unavailable(rows: &[u8], delta: u8) -> u32 {
    rows.iter().enumerate().fold(0, |bits, (i, &v)| {
        bits | (((delta & v).count_ones() & 1) << i)
    })
}

fn keep(rows: &[u8], mask: u32) -> Vec<u8> {
    rows.iter()
        .enumerate()
        .filter_map(|(i, &v)| (mask & (1 << i) == 0).then_some(v))
        .collect()
}

pub(super) fn append(
    rows: &[u8],
    original: &[u8],
    circuit: &Circuit,
    plan: [u8; 4],
    input: &[u8],
    challenge: u64,
    output: &mut String,
) -> Option<()> {
    if !(28..=32).contains(&rows.len()) || rows.get(28..)? != plan.get(..rows.len() - 28)? {
        return None;
    }
    let mut h = Sha256::new();
    h.update(b"Kagiroi/frontier/1/");
    h.update(challenge.to_be_bytes());
    h.update(Sha256::digest(input));
    h.update(plan);
    let weights = circuit.distances(rows);
    let distance = *weights.iter().min()?;
    let mut cases = 0usize;
    let mut rescued = 0usize;
    for delta in 1..=255u8 {
        if weights[usize::from(delta) - 1] != distance {
            continue;
        }
        let missing = unavailable(rows, delta);
        if repair_with(&keep(rows, missing), input, delta, Some(circuit)).is_some() {
            return None;
        }
        h.update([delta]);
        h.update(missing.to_le_bytes());
        cases += 1;
        let support = u64::from(delta) | (u64::from(missing) << 8);
        for j in 0..8 + rows.len() {
            if support & (1 << j) == 0 {
                continue;
            }
            let reduced = support ^ (1 << j);
            let remaining = keep(rows, (reduced >> 8) as u32);
            let restored = repair_with(&remaining, input, reduced as u8, Some(circuit))?;
            if restored != input {
                return None;
            }
            h.update([j as u8]);
            h.update(Sha256::digest(&restored));
            rescued += 1;
        }
    }
    if cases == 0 || rescued != cases * usize::from(distance) {
        return None;
    }
    let mut previous = 0;
    let mut fixed = 0;
    if rows.len() == 32 {
        if original.len() != rows.len() || original[..28] != rows[..28] {
            return None;
        }
        let weight = |x: u8| x.count_ones() + unavailable(original, x).count_ones();
        previous = (1..=255u8).map(weight).min()?;
        if u32::from(distance) <= previous {
            return None;
        }
        // Equal packet positions, equal loss pattern and byte-identical
        // payload. The old code must be ambiguous at every witness.
        for delta in 1..=255u8 {
            if weight(delta) != previous {
                continue;
            }
            let missing = unavailable(original, delta);
            if repair_with(&keep(original, missing), input, delta, None).is_some() {
                return None;
            }
            let restored = repair_with(&keep(rows, missing), input, delta, Some(circuit))?;
            if restored != input {
                return None;
            }
            h.update([delta]);
            h.update(missing.to_le_bytes());
            h.update(Sha256::digest(&restored));
            fixed += 1;
        }
    }
    writeln!(
        output,
        "KGLF1 {} {} {distance} {cases} {rescued} {previous} {fixed} {:x}",
        hex(&plan),
        rows.len() - 28,
        h.finalize()
    )
    .ok()
}
