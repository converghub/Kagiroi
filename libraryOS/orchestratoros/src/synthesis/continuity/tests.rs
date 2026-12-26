mod oracle;
use super::*;
use alloc::vec;

const UNITS: usize = 64_000_000;
fn step(next: usize, output: u64) -> Step {
    Step { next, output }
}
fn program(events: usize, rows: &[Step]) -> Program {
    Program::compile(events, rows, UNITS).unwrap()
}

/// Each bit has a read and a flip. A trailing cache bit participates in
/// updates but cannot affect any observation in the original language.
fn bits(n: usize) -> Vec<Step> {
    let cache = 1 << n;
    (0..cache * 2)
        .flat_map(|s: usize| {
            (0..2 * n).map(move |a| {
                let bit = 1 << (a / 2);
                let next = if a % 2 == 0 {
                    s | cache
                } else {
                    (s ^ bit) & !cache
                };
                step(next, u64::from(s & bit != 0))
            })
        })
        .collect()
}

fn future(rows: &[Step], width: usize, mut s: usize, word: &[usize]) -> Vec<u64> {
    word.iter()
        .map(|&a| {
            let x = rows[s * width + a];
            s = x.next;
            x.output
        })
        .collect()
}

#[test]
fn checkpoint_after_every_input_uses_only_the_current_rank() {
    let p = program(8, &bits(4));
    assert_eq!(
        (p.starts(), p.states(), p.bits(), p.factors()),
        (32, 16, 4, 4)
    );
    for a in 0..8 {
        assert_eq!(p.owner(a), Some(a / 2));
        assert_eq!(p.local_states(a / 2), Some(2));
    }
    let mut x = p.start(21).unwrap();
    let mut reference = x.branch().unwrap();
    for epoch in 1u64..=5000 {
        let a = (epoch.wrapping_mul(101) % 8) as usize;
        assert_eq!(x.advance(a), reference.advance(a));
        let mut store = x.archive([19; 32], epoch, 1, 5).unwrap();
        store.shards[0] = None;
        for i in [1, 3] {
            store.shards[i].as_mut().unwrap()[0] ^= 0x80;
        }
        let resume = |id, epoch| p.recover([id; 32], epoch, &store.seal, &store.shards);
        assert!(resume(18, epoch).is_err());
        assert!(resume(19, epoch + 1).is_err());
        x = resume(19, epoch).unwrap();
        assert_eq!(x.rank(), reference.rank());
    }
    let mut fork = x.branch().unwrap();
    fork.advance(1);
    assert_ne!(x.rank(), fork.rank());
    let mut other = bits(4);
    other[0].output = 5;
    let alternate = program(8, &other);
    let store = x.archive([23; 32], 127, 2, 3).unwrap();
    assert!(
        alternate
            .recover([23; 32], 127, &store.seal, &store.shards)
            .is_err()
    );
    let one = program(1, &[step(0, 42)]);
    assert_eq!(one.bits(), 0);
    let empty = one.start(0).unwrap().archive([7; 32], 1, 1, 2).unwrap();
    assert!(empty.shards.iter().flatten().all(Vec::is_empty));
    assert_eq!(
        one.recover([7; 32], 1, &empty.seal, &empty.shards)
            .unwrap()
            .advance(0),
        Some(42)
    );
}

#[test]
fn hidden_delayed_dependence_and_discarded_data_are_found_automatically() {
    // The first two events only change state. The third one observes
    // their order. Testing just the immediate outputs would split them.
    let rows = [
        step(1, 0),
        step(0, 0),
        step(0, 0),
        step(1, 0),
        step(0, 0),
        step(1, 1),
    ];
    let p = program(3, &rows);
    assert_eq!(p.factors(), 1);
    assert_ne!(
        future(&rows, 3, 0, &[0, 1, 2]),
        future(&rows, 3, 0, &[1, 0, 2])
    );
    assert_eq!(p.distinguish(0, 1, 100), Ok(Some(vec![2])));
    let old = program(1, &[step(0, 0), step(1, 0)]);
    let mixed = [
        step(0, 0),
        step(1, 0),
        step(0, 0),
        step(1, 0),
        step(1, 0),
        step(1, 0),
        step(2, 0),
        step(3, 0),
        step(2, 0),
        step(3, 0),
        step(3, 0),
        step(3, 1),
    ];
    let newer = program(3, &mixed);
    let mut live = old.start(1).unwrap();
    assert_eq!(
        old.migration(&newer, &[0, 2], &[0], UNITS).err(),
        Some(Conflict::Forgotten {
            first: 0,
            second: 1,
            word: vec![1, 2]
        })
    );
    assert_eq!(live.advance(0), Some(0));
    // An update can also break old semantics without disclosing a cache.
    let changed = program(1, &[step(1, 0), step(2, 0), step(2, 1)]);
    assert_eq!(
        old.migration(&changed, &[0, 0], &[0], UNITS).err(),
        Some(Conflict::Changed {
            start: 0,
            word: vec![0, 0, 0]
        })
    );
    // Permuting inputs of the exact same object is still an update.
    let two = program(2, &[step(0, 3), step(0, 4)]);
    assert!(matches!(
        two.migration(&two, &[0], &[1, 0], UNITS),
        Err(Conflict::Changed { .. })
    ));
    assert!(matches!(
        two.migration(&two, &[0], &[0, 0], UNITS),
        Err(Conflict::Check(Error::Invalid))
    ));
}

#[test]
fn a_new_feature_requires_only_its_specification_not_a_new_recovery_implementation() {
    let old = program(4, &bits(2));
    let new = program(6, &bits(3));
    let another = program(4, &bits(2));
    let base = [0, 1, 2, 3, 8, 9, 10, 11];
    let map = old.migration(&new, &base, &[0, 1, 2, 3], UNITS).unwrap();
    assert!(matches!(
        map.apply(&another.start(1).unwrap()),
        Err(Error::Foreign)
    ));
    let mut x = old.start(7).unwrap();
    for a in [3, 0, 1] {
        x.advance(a);
    }
    let mut y = map.apply(&x).unwrap();
    assert_eq!(y.program().factors(), 3);
    for a in [1, 2, 3, 0] {
        assert_eq!(x.advance(a), y.advance(a));
    }
    assert_eq!(y.advance(5), Some(0));
    let file = y.archive([9; 32], 49, 2, 3).unwrap();
    let mut z = new.recover([9; 32], 49, &file.seal, &file.shards).unwrap();
    assert_eq!(z.advance(4), Some(1));
    for a in [3, 1, 2] {
        assert_eq!(z.advance(a), x.advance(a));
    }
}

#[test]
fn exhausted_or_malformed_inputs_retain_the_current_continuation() {
    assert!(matches!(Program::compile(0, &[], 1), Err(Error::Invalid)));
    assert!(matches!(
        Program::compile(2, &[step(0, 1)], 20),
        Err(Error::Invalid)
    ));
    assert!(matches!(
        Program::compile(1, &[step(1, 1)], 20),
        Err(Error::Invalid)
    ));
    let wide: Vec<_> = (0..40).map(|i| step(0, i)).collect();
    assert_eq!(program(40, &wide).factors(), 40);
    assert!(matches!(
        Program::compile(40, &wide, 900),
        Err(Error::Budget)
    ));
    let p = program(4, &bits(2));
    let mut x = p.start(5).unwrap();
    assert!(matches!(
        p.migration(&p, &indices(8).unwrap(), &[0, 1, 2, 3], 1),
        Err(Conflict::Check(Error::Budget))
    ));
    assert_eq!(x.advance(0), Some(1));
}
