extern crate alloc;

#[path = "../src/runtime/tasks/wayland_runtime/pid_match.rs"]
mod pid_match;
use alloc::{vec, vec::Vec};
use core::cell::RefCell;
use pid_match::{
    ActivationPidMatch, activation_pid_match_with, normalize_runtime_tgid_with,
    related_pid_match_with,
};

// The callbacks replace only ProcStats observations. The decision/fallback
// functions below are the same bodies used by the production helpers; this is
// not evidence of Kernel ProcStats execution or PID authority acquisition.
fn activation(
    peer: u32,
    hint: u32,
    target: u32,
    mut lookup: impl FnMut(u32) -> Option<u32>,
) -> (ActivationPidMatch, Vec<u32>) {
    let mut queries = Vec::new();
    let observation = activation_pid_match_with(peer, hint, target, |pid| {
        normalize_runtime_tgid_with(pid, |pid| {
            queries.push(pid);
            lookup(pid)
        })
    });
    (observation, queries)
}

fn related(
    peer: u32,
    hint: u32,
    target: u32,
    mut lookup: impl FnMut(u32) -> Option<u32>,
) -> (bool, Vec<u32>) {
    let queries = RefCell::new(Vec::new());
    let normalize = RefCell::new(|pid| {
        normalize_runtime_tgid_with(pid, |pid| {
            queries.borrow_mut().push(pid);
            lookup(pid)
        })
    });
    let matched = related_pid_match_with(
        target,
        || activation_pid_match_with(peer, hint, target, |pid| normalize.borrow_mut()(pid)),
        |pid| normalize.borrow_mut()(pid),
    );
    drop(normalize);
    (matched, queries.into_inner())
}

fn old_activation(
    peer: u32,
    hint: u32,
    target: u32,
    normalize: &mut impl FnMut(u32) -> u32,
) -> bool {
    if target == 0 {
        return false;
    }
    let peer_tgid = normalize(peer);
    let hint_tgid = normalize(hint);
    peer == target || hint == target || peer_tgid == target || hint_tgid == target
}

fn old_related(peer: u32, hint: u32, target: u32, normalize: &mut impl FnMut(u32) -> u32) -> bool {
    if target == 0 {
        return false;
    }
    if old_activation(peer, hint, target, normalize) {
        return true;
    }
    let target_tgid = normalize(target);
    if target_tgid == 0 {
        return false;
    }
    let peer_tgid = normalize(peer);
    let hint_tgid = normalize(hint);
    (peer_tgid != 0 && target_tgid == peer_tgid) || (hint_tgid != 0 && target_tgid == hint_tgid)
}

#[test]
fn raw_match_and_absent_target_do_not_call_normalizer() {
    for (peer, hint, target, expected) in [
        (7, 8, 7, ActivationPidMatch::Matched),
        (8, 7, 7, ActivationPidMatch::Matched),
        (0, 7, 7, ActivationPidMatch::Matched),
        (7, 0, 0, ActivationPidMatch::NoTarget),
        (0, 0, 0, ActivationPidMatch::NoTarget),
    ] {
        let (actual, queries) = activation(peer, hint, target, |_| panic!("unexpected lookup"));
        assert_eq!(actual, expected);
        assert!(queries.is_empty());
        let (actual, queries) = related(peer, hint, target, |_| panic!("unexpected lookup"));
        assert_eq!(actual, expected == ActivationPidMatch::Matched);
        assert!(queries.is_empty());
    }
}

#[test]
fn peer_hit_skips_hint_and_equal_candidates_use_one_observation() {
    let (hit, queries) = activation(7, 8, 42, |pid| {
        assert_eq!(pid, 7);
        Some(42)
    });
    assert_eq!(hit, ActivationPidMatch::Matched);
    assert_eq!(queries, [7]);
    let (miss, queries) = activation(7, 7, 42, |_| Some(9));
    assert_eq!(
        miss,
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid: 9,
            hint_tgid: 9
        }
    );
    assert_eq!(queries, [7]);
    let (miss, queries) = activation(0, 0, 42, |_| panic!("zero PID lookup"));
    assert_eq!(
        miss,
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid: 0,
            hint_tgid: 0
        }
    );
    assert!(queries.is_empty());
    let (miss, queries) = activation(0, 7, 42, |_| Some(9));
    assert_eq!(
        miss,
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid: 0,
            hint_tgid: 9
        }
    );
    assert_eq!(queries, [7]);
}

#[test]
fn related_reuses_completed_client_observations_and_bounds_distinct_queries() {
    let (hit, queries) = related(7, 8, 42, |_| Some(9));
    assert!(hit);
    assert_eq!(queries, [7, 8, 42]);
    let (hit, queries) = related(7, 7, 42, |_| Some(9));
    assert!(hit);
    assert_eq!(queries, [7, 42]);
    let (hit, queries) = related(7, 8, 42, |pid| {
        assert_eq!(pid, 7);
        Some(42)
    });
    assert!(hit);
    assert_eq!(queries, [7]);
    assert!(!related_pid_match_with(
        42,
        || ActivationPidMatch::NoTarget,
        |_| panic!("inconsistent observation must fail closed"),
    ));
}

#[test]
fn missing_normalization_preserves_raw_fallback_and_next_call_requeries() {
    assert_eq!(normalize_runtime_tgid_with(0, |_| panic!("zero PID")), 0);
    assert_eq!(normalize_runtime_tgid_with(7, |_| None), 7);
    assert_eq!(normalize_runtime_tgid_with(7, |_| Some(0)), 0);
    assert_eq!(related(7, 8, 42, |_| None), (false, vec![7, 8, 42]));
    let (first, first_queries) = activation(7, 8, 42, |_| Some(42));
    let (second, second_queries) = activation(7, 8, 42, |_| Some(9));
    assert_eq!(first, ActivationPidMatch::Matched);
    assert_eq!(first_queries, [7]);
    assert_eq!(
        second,
        ActivationPidMatch::NormalizedNonMatch {
            peer_tgid: 9,
            hint_tgid: 9
        }
    );
    assert_eq!(second_queries, [7, 8]);
}

#[test]
fn stable_observation_table_preserves_old_decisions_with_less_work() {
    let inputs = [0, 1, 2, 3, 7];
    for mode in 0..4 {
        let lookup = |pid| match mode {
            0 => Some(pid),
            1 => Some(1),
            2 => None,
            _ => Some(0),
        };
        for peer in inputs {
            for hint in inputs {
                for target in inputs {
                    let mut old_queries = Vec::new();
                    let mut normalize = |pid| {
                        normalize_runtime_tgid_with(pid, |pid| {
                            old_queries.push(pid);
                            lookup(pid)
                        })
                    };
                    let old = old_activation(peer, hint, target, &mut normalize);
                    let (new, queries) = activation(peer, hint, target, lookup);
                    assert_eq!(
                        new == ActivationPidMatch::Matched,
                        old,
                        "{mode} {peer} {hint} {target}"
                    );
                    assert!(queries.len() <= old_queries.len());
                    old_queries.clear();
                    let old = old_related(peer, hint, target, &mut |pid| {
                        normalize_runtime_tgid_with(pid, |pid| {
                            old_queries.push(pid);
                            lookup(pid)
                        })
                    });
                    let (new, queries) = related(peer, hint, target, lookup);
                    assert_eq!(new, old, "{mode} {peer} {hint} {target}");
                    assert!(queries.len() <= old_queries.len());
                    let mut unique = queries.clone();
                    unique.sort_unstable();
                    unique.dedup();
                    assert_eq!(queries.len(), unique.len());
                    assert!(queries.len() <= 3);
                }
            }
        }
    }
    // Same deterministic workload: old related does five real lookups,
    // including two repeated PID observations; the product body needs three.
    let mut old_queries = Vec::new();
    assert!(old_related(7, 8, 42, &mut |pid| {
        normalize_runtime_tgid_with(pid, |pid| {
            old_queries.push(pid);
            Some(9)
        })
    }));
    assert_eq!(old_queries, [7, 8, 42, 7, 8]);
    assert_eq!(related(7, 8, 42, |_| Some(9)), (true, vec![7, 8, 42]));
}
