use super::*;
use crate::synthesis::continuity::Step;
use alloc::vec;

const BUDGET: usize = 1_000_000;

fn edge(next: usize, output: u64) -> Step {
    Step { next, output }
}

fn symbol(input: usize, output: u64) -> ReplayStep {
    ReplayStep { input, output }
}

#[test]
fn every_three_state_graph_matches_shortlex_enumeration_on_the_raw_machine() {
    // A simple path in the quotient has length at most two. Exercise
    // distinct states, latent distinctions and total collapse.
    let words: &[&[usize]] = &[&[], &[0], &[1], &[0, 0], &[0, 1], &[1, 0], &[1, 1]];
    for code in 0..3usize.pow(6) {
        for outputs in [[0u64, 1, 2], [0, 0, 1], [8, 8, 8]] {
            let mut digits = code;
            let table: [Step; 6] = core::array::from_fn(|i| {
                let to = digits % 3;
                digits /= 3;
                edge(to, outputs[i / 2] + 10 * (i % 2) as u64)
            });
            let p = Program::compile(2, &table, BUDGET).unwrap();
            for init in 0..3 {
                let index = p.replay_from(init, 6 * p.states()).unwrap();
                for raw in 0..3 {
                    let mut expected = Err(Error::Invalid);
                    for &word in words {
                        let mut current = init;
                        let mut transcript = Vec::new();
                        for &a in word {
                            let e = table[2 * current + a];
                            current = e.next;
                            transcript.push(symbol(a, e.output));
                        }
                        if p.class(current) == p.class(raw) {
                            expected = Ok(transcript);
                            break;
                        }
                    }
                    let target = p.start(raw).unwrap();
                    assert_eq!(index.restore(&target), expected, "{code} {init} {raw}");
                }
            }
        }
    }
}

#[test]
fn a_million_inputs_need_two_private_steps_and_no_cache_bit() {
    // Two independent flips. The third bit changes on every flip but
    // can never appear in the observation alphabet.
    let cells: [Step; 16] = core::array::from_fn(|i| {
        let (s, a) = (i / 2, i % 2);
        edge(s ^ (1 << a) ^ 4, u64::MAX - ((s >> a) & 1) as u64)
    });
    let p = Program::compile(2, &cells, BUDGET).unwrap();
    assert_eq!((p.starts(), p.states(), p.factors()), (8, 4, 2));
    let index = p.replay_from(4, 24).unwrap();
    let mut run = p.start(0).unwrap();
    assert!(index.restore(&run).unwrap().is_empty());
    for i in 0..1_048_578 {
        run.advance(i % 2).unwrap();
    }
    let rank = run.rank();
    assert_eq!(Some(rank), p.class(3));
    let mut copy = run.branch().unwrap();
    let archive = run.archive([11; 32], 9, 1, 2).unwrap();
    let recovered = p
        .recover([11; 32], 9, &archive.seal, &archive.shards)
        .unwrap();
    let word = index.restore(&recovered).unwrap();
    assert_eq!(word, [symbol(0, u64::MAX), symbol(1, u64::MAX)]);
    let mut fresh = p.start(4).unwrap();
    for step in &word {
        assert_eq!(fresh.advance(step.input), Some(step.output));
    }
    for a in [1, 1, 0, 1, 0, 0] {
        assert_eq!(fresh.advance(a), copy.advance(a));
    }
    assert_eq!(fresh.rank(), copy.rank());
    assert_eq!(index.verify(&run, &word), Ok(()));
    for i in 0..2 {
        let mut wrong = word.clone();
        wrong[i].output ^= 1;
        assert_eq!(index.verify(&run, &wrong), Err(Error::Certificate));
        wrong[i] = symbol(usize::MAX, word[i].output);
        assert_eq!(index.verify(&run, &wrong), Err(Error::Certificate));
    }
    // The other order is an equally short route to the same rank.
    for wrong in [
        vec![word[1], word[0]],
        vec![word[0]],
        vec![word[0], word[1], word[0]],
    ] {
        assert_eq!(index.verify(&run, &wrong), Err(Error::Certificate));
    }
    let other_goal = p.start(2).unwrap();
    assert_eq!(
        index.verify(&other_goal, &word[..1]),
        Err(Error::Certificate)
    );
    assert_eq!(run.rank(), rank);
}

#[test]
fn disconnected_classes_foreign_runs_and_arithmetic_exhaustion_fail_closed() {
    let table = [edge(1, 0), edge(1, 1), edge(3, 2), edge(2, 3)];
    let p = Program::compile(1, &table, BUDGET).unwrap();
    assert!(matches!(p.replay_from(4, BUDGET), Err(Error::Invalid)));
    for limit in [0, 1, 8, 15] {
        assert!(matches!(p.replay_from(0, limit), Err(Error::Budget)));
    }
    for width in [1, 2, usize::MAX] {
        assert_eq!(charge(usize::MAX, width, usize::MAX), Err(Error::Budget));
    }
    let index = p.replay_from(0, 16).unwrap();
    assert_eq!(index.restore(&p.start(1).unwrap()), Ok(vec![symbol(0, 0)]));
    let impossible = p.start(2).unwrap();
    assert_eq!(index.restore(&impossible), Err(Error::Invalid));
    assert_eq!(index.verify(&impossible, &[]), Err(Error::Invalid));
    let other = Program::compile(1, &table, BUDGET).unwrap();
    let outside = other.start(0).unwrap();
    assert_eq!(index.restore(&outside), Err(Error::Foreign));
    assert_eq!(index.verify(&outside, &[]), Err(Error::Foreign));
}

#[test]
fn longest_chain_attains_the_q_minus_one_bound() {
    let cells: [Step; 32] = core::array::from_fn(|i| edge((i + 1).min(31), i as u64));
    let p = Program::compile(1, &cells, BUDGET).unwrap();
    let index = p.replay_from(0, 128).unwrap();
    let word = index.restore(&p.start(31).unwrap()).unwrap();
    assert_eq!(word.len(), p.states() - 1);
    for (i, &step) in word.iter().enumerate() {
        assert_eq!(step, symbol(0, i as u64));
    }
}

fn via(distance: usize, from: usize, input: usize, output: u64) -> Entry {
    Entry::Via {
        distance,
        from,
        step: symbol(input, output),
    }
}

#[test]
fn the_checker_refuses_forged_potentials_edges_replies_and_ties() {
    let table = Table {
        width: 2,
        cells: vec![
            edge(1, 0),
            edge(2, 1),
            edge(2, 10),
            edge(3, 11),
            edge(2, 20),
            edge(3, 21),
            edge(3, 30),
            edge(3, 31),
        ],
    };
    let good = [
        Entry::Start,
        via(1, 0, 0, 0),
        via(1, 0, 1, 1),
        via(2, 1, 1, 11),
    ];
    let order = [0, 1, 2, 3];
    let validate = |root, tree: &[Entry], list: &[usize]| {
        check(&table, root, tree, list, &mut [usize::MAX; 4])
    };
    assert_eq!(validate(0, &good, &order), Ok(()));
    for (s, value) in [
        (0, Entry::Unreachable),
        (0, via(0, 0, 0, 0)),
        (1, Entry::Start),
        (1, via(usize::MAX, 0, 0, 0)),
        (1, via(1, usize::MAX, 0, 0)),
        (1, via(1, 0, usize::MAX, 0)),
        (1, via(1, 0, 1, 1)),
        (2, via(1, 0, 1, 8)),
        (2, via(2, 1, 0, 10)), // Real parent edge, but the start has a shortcut.
        (3, via(2, 2, 1, 21)), // Equally short but later lexicographically.
        (3, via(1, 1, 1, 11)),
        (3, via(0, 1, 1, 11)),
        (3, via(2, 3, 1, 31)),
    ] {
        let mut bad = good;
        bad[s] = value;
        assert_eq!(validate(0, &bad, &order), Err(Error::Certificate));
    }
    for forged in [[0, 2, 1, 3], [0, 1, 2, 2], [0, 1, 2, usize::MAX]] {
        assert_eq!(validate(0, &good, &forged), Err(Error::Certificate));
    }
    assert_eq!(validate(1, &good, &order), Err(Error::Certificate));
    assert_eq!(validate(0, &good, &order[..3]), Err(Error::Certificate));
    assert_eq!(validate(0, &good[..3], &order), Err(Error::Certificate));
    let mut missing = good;
    missing[3] = Entry::Unreachable;
    assert_eq!(validate(0, &missing, &order[..3]), Err(Error::Certificate));
}
