//! Compare the compiled machine directly with raw binary transitions,
//! including shortest restart sequences and independent columns.
use super::reachable::Reachable;
use alloc::{format, string::String, vec, vec::Vec};

const STATES: usize = 8;

// An independent relation on pairs of raw states. A differing reply
// refutes equality. Exhaustion gives a closed relation on successors.
fn same(rows: &[[usize; 4]], a: usize, b: usize) -> bool {
    let mut seen = [[false; STATES]; STATES];
    let mut pairs = vec![(a, b)];
    while let Some((s, t)) = pairs.pop() {
        if seen[s][t] {
            continue;
        }
        seen[s][t] = true;
        for j in [0, 2] {
            if rows[s][j + 1] != rows[t][j + 1] {
                return false;
            }
            pairs.push((rows[s][j], rows[t][j]));
        }
    }
    true
}

fn check(raw: &str) -> bool {
    let rows: Vec<[usize; 4]> = raw
        .as_bytes()
        .chunks_exact(4)
        .map(|row| core::array::from_fn(|i| usize::from(row[i] - b'0')))
        .collect();
    let n = rows.len();
    let machine = Reachable::compile(
        &[0],
        &[0, 1],
        4096,
        |state: usize, input: usize| {
            let row = rows[state];
            (row[2 * input], row[2 * input + 1] as u8)
        },
        u64::from,
    )
    .unwrap();
    let program = machine.program();
    let q = program.states();
    assert!((1..=n).contains(&q));
    let rank_of = |state| program.class(machine.raw(state).unwrap()).unwrap();
    let paths = program.replay_from(machine.raw(0).unwrap(), 6 * q).unwrap();

    // Binary numerals after removing their leading 1 enumerate words
    // in shortlex order. Every reachable raw state has a simple path.
    let mut reached = [false; STATES];
    let mut representatives = Vec::new();
    for number in 1..(1usize << n) {
        let bits = format!("{number:b}");
        let word = &bits[1..];
        let mut s = 0;
        for b in word.bytes() {
            s = rows[s][if b == b'0' { 0 } else { 2 }];
        }
        if reached[s] {
            continue;
        }
        reached[s] = true;
        let rank = representatives
            .iter()
            .position(|&t| same(&rows, s, t))
            .unwrap_or_else(|| {
                let r = representatives.len();
                let target = program.restore(r).unwrap();
                let steps = paths.restore(&target).unwrap();
                paths.verify(&target, &steps).unwrap();
                assert_eq!(steps.len(), word.len());
                let mut at = 0;
                for (step, bit) in steps.iter().zip(word.bytes()) {
                    let input = usize::from(bit - b'0');
                    assert_eq!(step.input, input);
                    assert_eq!(step.output, rows[at][2 * input + 1] as u64);
                    at = rows[at][2 * input];
                }
                assert_eq!(at, s);
                representatives.push(s);
                r
            });
        assert_eq!(rank_of(s), rank);
        for input in 0..2 {
            let mut run = program.restore(rank).unwrap();
            assert_eq!(run.advance(input), Some(rows[s][2 * input + 1] as u64));
            assert_eq!(run.rank(), rank_of(rows[s][2 * input]));
        }
    }
    assert_eq!(representatives.len(), q);
    // Compare against raw-state continuations, independently of
    // the component finder. Invisible differences are permitted.
    let independent = (0..n).filter(|&s| reached[s]).all(|s| {
        let [a, x, b, y] = rows[s];
        x == rows[b][1] && y == rows[a][3] && same(&rows, rows[a][2], rows[b][0])
    });
    let separated = program.owner(0).unwrap() != program.owner(1).unwrap();
    assert_eq!(separated, independent, "{raw}");
    for (state, &reachable) in reached.iter().enumerate().take(n) {
        assert_eq!(machine.raw(state).is_some(), reachable);
    }
    separated
}

#[test]
fn all_two_state_binary_tables() {
    for i in 0..256 {
        check(&format!("{i:08b}"));
    }
}

#[test]
fn cycles_with_skipped_and_indistinguishable_states() {
    // Depending on gcd(n, a, b), the only emitting row may be unreachable.
    for n in 1..=STATES {
        for a in 0..n {
            for b in 0..n {
                let mut raw = String::new();
                for s in 0..n {
                    for step in [a, b] {
                        raw.push(char::from(b'0' + ((s + step) % n) as u8));
                        raw.push(if s == n - 1 { '1' } else { '0' });
                    }
                }
                check(&raw);
            }
        }
    }
}

#[test]
fn ties_state_permutations_and_invisible_rows() {
    for raw in [
        "0001",
        "101110110001",
        "00000001",
        "1020013030012111",
        "201010102121",
    ] {
        check(raw);
    }
}

#[test]
fn deepest_access_words_and_alarm() {
    assert!(check("10600170304121511060017030412151"));
    assert!(!check("00100020103020413041"));
    check("00100020103020403050406050716071");
}
