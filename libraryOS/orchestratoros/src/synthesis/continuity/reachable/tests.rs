use super::*;
use crate::synthesis::continuity::Conflict;

const BUDGET: usize = 128_000;

#[test]
fn revealing_a_new_observation_of_a_lost_cache_produces_a_concrete_word() {
    let build = |actions: &[u8]| {
        Reachable::compile(
            &[0u8],
            actions,
            BUDGET,
            |s, a| (s ^ 1, if a == 3 { s } else { 0 }),
            u64::from,
        )
        .unwrap()
    };
    let old = build(&[2]);
    let new = build(&[2, 3]);
    assert_eq!((old.program().starts(), old.program().states()), (2, 1));
    assert_eq!(new.program().states(), 2);
    let mut run = old.start(1).unwrap();
    assert_eq!(old.advance(&mut run, 3), Err(Error::Invalid));
    assert_eq!(new.advance(&mut run, 2), Err(Error::Foreign));
    assert_eq!(new.representative(&run), Err(Error::Foreign));
    assert_eq!(run.rank(), 0);
    let Err(Conflict::Forgotten {
        first,
        second,
        word,
    }) = old.migration_to(&new, BUDGET)
    else {
        panic!("old rank no longer suffices");
    };
    assert_eq!((first, second), (0, 1));
    assert_eq!(&*word, &[new.column(3).unwrap()]);
    let mut a = new.start(0).unwrap();
    let mut b = new.start(1).unwrap();
    assert_ne!(a.advance(word[0]), b.advance(word[0]));
}

#[test]
fn ambiguous_labels_empty_or_duplicate_inputs_and_exhaustion_are_not_features() {
    let step = |s: u8, a: u8| (s ^ a, a);
    for (s, a) in [
        (&[][..], &[1][..]),
        (&[0][..], &[][..]),
        (&[0][..], &[1, 1][..]),
    ] {
        assert!(matches!(
            Reachable::compile(s, a, BUDGET, step, u64::from),
            Err(Error::Invalid)
        ));
    }
    assert!(matches!(
        Reachable::compile(&[0], &[1, 2], BUDGET, step, |_| 0),
        Err(Error::Invalid)
    ));
    let mut seen = Vec::new();
    let mut fuel = Fuel(32);
    note(&mut seen, 5, 1, &mut fuel).unwrap();
    assert_eq!(note(&mut seen, 5, 2, &mut fuel), Err(Error::Invalid));
    for budget in [0, 1, 25, 100, 4096] {
        // An unbounded next-state function, despite a one-letter alphabet.
        assert!(matches!(
            Reachable::compile(&[0u64], &[()], budget, |s, ()| (s + 1, ()), |_| 0),
            Err(Error::Budget)
        ));
    }
}

#[test]
fn extending_and_permuting_the_alphabet_rebases_every_reachable_start() {
    let step = |s: u8, a: u8| ((s + a) % 3, s);
    let old = Reachable::compile(&[0], &[0, 1], BUDGET, step, u64::from).unwrap();
    let new = Reachable::compile(&[2], &[2, 1, 0], BUDGET, step, u64::from).unwrap();
    assert_ne!(old.discovered(), new.discovered());
    assert_ne!(old.alphabet(), new.alphabet());
    let upgrade = old.migration_to(&new, BUDGET).unwrap();
    for &s in old.discovered() {
        let mut previous = old.start(s).unwrap();
        let mut next = upgrade.apply(&previous).unwrap();
        assert_eq!(new.representative(&next), Ok(s));
        for &a in &[1, 1, 0, 1, 0, 0, 1] {
            assert_eq!(old.advance(&mut previous, a), new.advance(&mut next, a));
        }
    }
    assert!(matches!(
        new.migration_to(&old, BUDGET),
        Err(Conflict::Check(Error::Invalid))
    ));
    assert!(matches!(
        old.migration_to(&new, 1),
        Err(Conflict::Check(Error::Budget))
    ));
    let fewer = Reachable::compile(&[0], &[0, 1], BUDGET, |s, _| (s, s), u64::from).unwrap();
    assert!(matches!(
        old.migration_to(&fewer, BUDGET),
        Err(Conflict::Check(Error::Invalid))
    ));
}
