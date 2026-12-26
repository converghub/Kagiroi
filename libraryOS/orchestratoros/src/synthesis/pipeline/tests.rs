use super::*;
use alloc::{boxed::Box, vec};

const UNIT: Stage = Stage {
    bytes: 1,
    needs: 1,
    ceiling: u32::MAX,
};

fn chain<'a>(stages: &'a [Stage], traffic: &'a [u64]) -> Problem<'a> {
    Problem {
        epoch: 1,
        stages,
        separate: &[],
        traffic,
    }
}

/// Independent oracle. Assign each stage to any existing group or to a
/// fresh one. Noncontiguous owners are intentionally included here.
fn exhaustive(p: Problem<'_>) -> (u128, u64) {
    fn next(
        p: Problem<'_>,
        owners: &mut [usize; 8],
        pos: usize,
        count: usize,
        best: &mut (u128, u64),
    ) {
        if pos < p.stages.len() {
            for group in 0..=count {
                owners[pos] = group;
                next(p, owners, pos + 1, count.max(group + 1), best);
            }
            return;
        }
        if p.separate.iter().any(|&(a, b)| owners[a] == owners[b]) {
            return;
        }
        let mut bytes = [0_u64; 8];
        let mut rights = [0_u32; 8];
        for (i, s) in p.stages.iter().enumerate() {
            bytes[owners[i]] += u64::from(s.bytes);
            rights[owners[i]] |= s.needs;
        }
        if p.stages
            .iter()
            .enumerate()
            .any(|(i, s)| rights[owners[i]] & !s.ceiling != 0)
        {
            return;
        }
        let peak = *bytes.iter().max().unwrap();
        let mut total = u128::from(peak);
        for (i, &charge) in p.traffic.iter().enumerate() {
            if owners[i] != owners[i + 1] {
                total += u128::from(charge);
            }
        }
        *best = (*best).min((total, peak));
    }
    let mut best = (u128::MAX, u64::MAX);
    next(p, &mut [0; 8], 0, 0, &mut best);
    best
}

#[test]
fn prefix_and_suffix_agree_with_unrestricted_set_partitions() {
    let mut seed = 713_u64;
    let mut draw = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        seed >> 32
    };
    for n in 1..=8 {
        for trial in 0..48 {
            let mut stages = vec![UNIT; n];
            let mut traffic = vec![0; n - 1];
            let mut separate = Vec::new();
            for (i, stage) in stages.iter_mut().enumerate() {
                let bit = 1 << (draw() % 32);
                stage.needs = bit;
                if trial % 4 == 1 {
                    stage.ceiling = draw() as u32 | bit;
                }
                stage.bytes = match trial % 6 {
                    0 => 0,
                    1 => u32::MAX,
                    _ => (draw() % 25) as u32,
                };
                if i != 0 {
                    traffic[i - 1] = if trial % 6 == 1 {
                        u64::MAX
                    } else {
                        draw() % 46
                    };
                    if trial % 4 >= 2 && draw() % 2 == 0 {
                        separate.push((i, (draw() as usize) % i));
                    }
                }
            }
            let p = Problem {
                separate: &separate,
                ..chain(&stages, &traffic)
            };
            let layout = verify(p, &propose(p).unwrap()).unwrap();
            let key = (layout.crossing() + u128::from(layout.peak()), layout.peak());
            assert_eq!(key, exhaustive(p), "{p:?}");
        }
    }
}

#[test]
fn every_candidate_is_judged_by_its_price_and_peak_not_just_feasibility() {
    let stages = [UNIT; 7];
    let p = chain(&stages, &[3, 0, 2, 1, 3, 1]);
    let best = exhaustive(p);
    for cuts in 0..64 {
        let mut ends = Vec::new();
        let mut peak = 0;
        let mut prev = 0;
        let mut crossing = 0;
        for i in 1..=7 {
            if i == 7 || cuts & (1 << (i - 1)) != 0 {
                ends.push(i);
                peak = peak.max((i - prev) as u64);
                prev = i;
                if i < 7 {
                    crossing += u128::from(p.traffic[i - 1]);
                }
            }
        }
        let candidate = Proposal {
            input: p,
            ends,
            peak,
            crossing,
        };
        let answer = verify(p, &candidate);
        if (u128::from(peak) + crossing, peak) == best {
            assert!(answer.is_ok());
        } else {
            assert_eq!(answer, Err(Error::NotOptimal));
        }
    }
    let tied = chain(&[UNIT; 2], &[1]);
    assert_eq!(propose(tied).unwrap().ends, [1, 2]);
    let fused = Proposal {
        input: tied,
        ends: vec![2],
        peak: 2,
        crossing: 0,
    };
    assert_eq!(verify(tied, &fused), Err(Error::NotOptimal));
}

#[test]
fn forged_identity_layout_size_and_authority_never_install() {
    let p = chain(&[UNIT; 3], &[4, 4]);
    let good = propose(p).unwrap();
    assert_eq!(good.ends, [3]);
    for other in [
        Problem { epoch: 2, ..p },
        Problem {
            separate: &[(0, 2)],
            ..p
        },
        Problem {
            traffic: &[5, 4],
            ..p
        },
    ] {
        assert_eq!(verify(other, &good), Err(Error::InvalidProof));
    }
    for ends in [
        vec![],
        vec![0, 3],
        vec![2, 2, 3],
        vec![2],
        vec![usize::MAX, 3],
    ] {
        let bad = Proposal {
            ends,
            ..good.clone()
        };
        assert_eq!(verify(p, &bad), Err(Error::InvalidProof));
    }
    for bad in [
        Proposal {
            peak: u64::MAX,
            ..good.clone()
        },
        Proposal {
            crossing: u128::MAX,
            ..good.clone()
        },
    ] {
        assert_eq!(verify(p, &bad), Err(Error::InvalidProof));
    }
    let mut changed = [UNIT; 3];
    changed[0].needs = 1 << 31;
    changed[2].ceiling = 1;
    for other in [
        Problem {
            stages: &changed,
            ..p
        },
        Problem {
            separate: &[(2, 0), (0, 2)],
            ..p
        },
    ] {
        let bad = Proposal {
            input: other,
            ..good.clone()
        };
        assert_eq!(verify(other, &bad), Err(Error::InvalidProof));
        let checked = verify(other, &propose(other).unwrap()).unwrap();
        assert_eq!(checked.blocks().len(), 2);
        for block in checked.blocks() {
            assert!(
                other.stages[block.start..block.end]
                    .iter()
                    .all(|s| block.grants & !s.ceiling == 0)
            );
        }
    }
}

#[test]
fn invalid_contract_or_capacity_returns_all_initial_states() {
    let invalid = Stage { ceiling: 0, ..UNIT };
    let p = chain(&[UNIT; 2], &[0]);
    for bad in [
        chain(&[], &[]),
        Problem { epoch: 0, ..p },
        Problem { traffic: &[], ..p },
        Problem {
            separate: &[(0, 0)],
            ..p
        },
        Problem {
            separate: &[(2, 1)],
            ..p
        },
        chain(&[invalid, UNIT], &[0]),
    ] {
        assert_eq!(propose(bad), Err(Error::Invalid));
        let (e, states) = Pipeline::<_, ()>::new(bad, vec![3, 5]).err().unwrap();
        assert_eq!((e, states), (Error::Invalid, vec![3, 5]));
    }
    let (e, states) = Pipeline::<_, ()>::new(p, vec![9]).err().unwrap();
    assert_eq!((e, states), (Error::Invalid, vec![9]));
    assert_eq!(reserved::<u64>(usize::MAX), Err(Error::Allocation));
}

#[test]
fn enough_stages_to_rule_out_partition_enumeration() {
    let n = 1024;
    let stages = vec![UNIT; n];
    let traffic = vec![7; n - 1];
    let p = chain(&stages, &traffic);
    // At fixed cap h the least number of unit-width groups is ceil(n/h).
    let expected = (1..=n)
        .map(|h| (h + 7 * (n.div_ceil(h) - 1), h))
        .min()
        .unwrap();
    let layout = verify(p, &propose(p).unwrap()).unwrap();
    assert_eq!(layout.peak() as usize, expected.1);
    assert_eq!(layout.crossing() as usize + expected.1, expected.0);
}

#[test]
fn observe_local_handoffs_and_preserve_every_private_state_across_repeated_switches() {
    #[derive(Debug)]
    struct Actor(u64, Box<u64>);
    let states: Vec<_> = (1..=4).map(|i| Actor(i, Box::new(0))).collect();
    let addresses: Vec<_> = states.iter().map(|s| &*s.1 as *const u64).collect();
    let p = chain(&[UNIT; 4], &[0; 3]);
    let mut pipeline = Pipeline::new(p, states).unwrap();
    for t in 0_u64..65_537 {
        let high = t % 8 < 4;
        let previous_high = t > 0 && (t - 1) % 8 < 4;
        let round = pipeline.run(
            t,
            |s, x| {
                *s.1 += 1;
                10 * x + s.0
            },
            |_| if high { 13 } else { 0 },
        );
        assert_eq!(round.output, t * 10_000 + 1234);
        assert_eq!(
            (round.sends, round.local),
            if previous_high { (0, 3) } else { (3, 0) }
        );
        assert_eq!(round.replan, Ok(t % 4 == 1));
        assert_eq!(round.crossing, if high && !previous_high { 39 } else { 0 });
        assert_eq!(round.drift, if high != previous_high { 39 } else { 0 });
        let hindsight = if high { 4 } else { 1 };
        assert!(u128::from(pipeline.layout().peak()) + round.crossing <= hindsight + round.drift);
        assert_eq!(pipeline.traffic(), &[if high { 13 } else { 0 }; 3]);
    }
    for (i, address) in addresses.iter().enumerate() {
        let actor = pipeline.state(i).unwrap();
        assert_eq!(&*actor.1 as *const u64, *address);
        assert_eq!(*actor.1, 65_537);
    }
    assert!(pipeline.state(usize::MAX).is_none());
}

#[test]
fn epoch_exhaustion_keeps_the_last_checked_routing() {
    let p = Problem {
        epoch: u64::MAX,
        ..chain(&[UNIT; 2], &[0])
    };
    let mut chain = Pipeline::new(p, vec![1, 2]).unwrap();
    for turn in 0..3 {
        let res = chain.run(
            0,
            |s, x| {
                *s += 1;
                x + *s
            },
            |_| u64::MAX,
        );
        assert_eq!(res.output, 5 + 2 * turn);
        assert_eq!(res.sends, 1);
        assert_eq!(
            res.replan,
            if turn == 0 {
                Ok(false)
            } else {
                Err(Error::Overflow)
            }
        );
        assert_eq!(chain.layout().epoch(), u64::MAX);
        assert_eq!(chain.layout().blocks().len(), 2);
    }
}

#[test]
fn current_working_sets_change_the_optimum_even_with_constant_traffic() {
    let mut stages = [UNIT; 3];
    stages[2].bytes = 9;
    let p = Problem {
        separate: &[(2, 0)],
        ..chain(&stages, &[10, 10])
    };
    let mut live = Pipeline::new(p, vec![1, 1, 9]).unwrap();
    assert_eq!(live.layout().blocks()[0].end, 2);
    let step = |v: &mut u32, x: u32| {
        let previous = *v;
        *v = 10 - previous;
        x * 10_u32 + previous
    };
    let a = live.run_sized(0, step, |_| 10, |s| *s);
    assert_eq!((a.output, a.replan), (119, Ok(false)));
    let b = live.run_sized(0, step, |_| 10, |s| *s);
    assert_eq!((b.output, b.replan), (991, Ok(true)));
    assert_eq!(live.layout().blocks()[0].end, 1);
    assert_eq!(live.layout().peak(), 10);
    assert_eq!(live.layout().epoch(), 2);
    let c = live.run_sized(0, step, |_| 10, |s| *s);
    assert_eq!((c.output, c.replan), (119, Ok(true)));
    assert_eq!(live.layout().blocks()[0].end, 2);
    assert_eq!(live.layout().epoch(), 3);
}

#[test]
fn failed_resize_retains_both_the_policy_and_the_prior_quote() {
    let p = Problem {
        epoch: u64::MAX,
        ..chain(&[UNIT; 2], &[4])
    };
    let mut live = Pipeline::new(p, vec![19_u32, 20]).unwrap();
    let step = |s: &mut u32, x: u32| x + *s;
    let a = live.run_sized(0, step, |_| 4, |s| *s);
    assert_eq!((a.output, a.replan), (39, Err(Error::Overflow)));
    assert_eq!(live.layout().peak(), 2);
    let b = live.run_sized(0, step, |_| 4, |_| 1);
    assert_eq!((b.output, b.replan), (39, Ok(false)));
    assert_eq!(live.layout().peak(), 2);
}

#[test]
fn repricing_does_not_report_a_handoff_if_the_groups_are_unchanged() {
    let mut live = Pipeline::new(chain(&[UNIT; 2], &[99]), vec![2_u32, 3]).unwrap();
    let first = live.run_sized(0_u32, |s, x| x + *s, |_| 99, |s| *s);
    assert_eq!((first.output, first.replan), (5, Ok(false)));
    assert_eq!(live.layout().peak(), 5);
    assert_eq!(live.layout().epoch(), 2);
    let second = live.run(0, |s, x| x + *s, |_| 99);
    assert_eq!(second, first);
    assert_eq!(live.layout().epoch(), 2);
}

/// A skip edge can make the only optimum noncontiguous. Dropping that
/// edge raises the price from 2 to 101 when the fee is counted again.
#[test]
fn skip_edge_requires_the_general_solver() {
    use crate::synthesis::{self as graph, Contract, Role};

    let mut input = Contract {
        epoch: 1,
        roles: [Role {
            bytes: 1,
            needs: 1,
            ceiling: 1,
            separate: 0,
        }; 3],
        traffic: [[0; 3]; 3],
    };
    input.roles[1].separate = 0b101;
    input.traffic[0][2] = 100;
    let plan = graph::verify(&input, &graph::propose(&input).unwrap()).unwrap();
    assert_eq!(plan.owners(), [0, 1, 0]);
    assert_eq!((plan.parity(), plan.crossing()), (2, 0));
    let p = Problem {
        separate: &[(0, 1), (1, 2)],
        ..chain(&[UNIT; 3], &[0, 0])
    };
    let intervals = verify(p, &propose(p).unwrap()).unwrap();
    assert_eq!(intervals.blocks().len(), 3);
    assert_eq!(intervals.peak() + u64::from(input.traffic[0][2]), 101);
}

#[test]
fn explicit_prices_advance_even_on_identical_turns_and_keep_observations_separate() {
    let p = chain(&[UNIT; 2], &[0]);
    let mut live = Pipeline::new(p, vec![1_u32, 1]).unwrap();
    let step = |state: &mut u32, value: u32| value + *state;
    for epoch in 2..=4 {
        let r = live.run_forecast(0, step, |_| 9, |s| *s, &[0]);
        assert_eq!((r.output, r.drift, r.sends, r.replan), (2, 9, 1, Ok(false)));
        assert_eq!(live.problem(), Problem { epoch, ..p });
        assert_eq!(live.traffic(), &[9]);
    }
    *live.state_mut(1).unwrap() = 2;
    assert!(live.state_mut(usize::MAX).is_none());
    let r = live.run_forecast(1, step, |_| 7, |s| *s, &[4]);
    assert_eq!((r.output, r.drift, r.local, r.replan), (4, 3, 1, Ok(true)));
    assert_eq!(live.problem().traffic, &[4]);
    assert_eq!(live.problem().stages[1], Stage { bytes: 2, ..UNIT });
    assert_eq!(live.layout().epoch(), 5);
    // Re-enter automatic mode with the measured local edge.
    let r = live.run(1, step, |_| 7);
    assert_eq!((r.output, r.drift, r.local, r.replan), (4, 0, 1, Ok(false)));
    assert_eq!(live.problem().traffic, &[7]);
    assert_eq!(live.layout().epoch(), 6);
}

#[test]
fn bad_explicit_quotes_preserve_the_last_certificate_and_execute_each_action_once() {
    let p = Problem {
        epoch: u64::MAX - 1,
        separate: &[(0, 1)],
        ..chain(&[UNIT; 2], &[4])
    };
    let mut live = Pipeline::new(p, vec![0_u64, 0]).unwrap();
    let step = |s: &mut u64, x: u64| {
        *s += 1;
        x + *s
    };
    for (i, bad) in [&[][..], &[11, 12][..]].into_iter().enumerate() {
        let r = live.run_forecast(0, step, |_| 5, |_| 99, bad);
        assert_eq!(
            (r.output, r.replan),
            (2 + 2 * i as u64, Err(Error::Invalid))
        );
        assert_eq!((r.sends, r.crossing, r.drift), (1, 5, 1));
        assert_eq!(live.problem(), p);
    }
    let r = live.run_forecast(0, step, |_| 5, |_| 1, &[4]);
    assert_eq!((r.output, r.replan), (6, Ok(false)));
    let r = live.run_forecast(0, step, |_| 5, |_| 1, &[4]);
    assert_eq!((r.output, r.replan), (8, Err(Error::Overflow)));
    assert_eq!(
        live.problem(),
        Problem {
            epoch: u64::MAX,
            ..p
        }
    );
}
