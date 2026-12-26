//! Host tests of the CPU use of programs. They run the production arithmetic
//! on made-up samples. Included by `idle_window_contract_tests`.

#[path = "../../src/runtime/cpu_usage_core.rs"]
mod cpu_usage_core;

use cpu_usage_core::{CpuUsage, MAX_ROWS};

fn sample(usage: &mut CpuUsage, at_ms: u64, rows: &[(u32, u32, u64)]) -> bool {
    usage.sample(at_ms, rows.iter().copied(), false)
}

#[test]
fn one_sample_says_nothing_and_two_say_the_share() {
    let mut usage = CpuUsage::new();
    assert_eq!((usage.usage(2), usage.busy_permille()), (None, None));
    assert!(sample(&mut usage, 10_000, &[(2, 2, 900), (3, 3, 40)]));
    assert_eq!((usage.usage(2), usage.busy_permille()), (None, None));
    assert!(sample(&mut usage, 11_000, &[(2, 2, 925), (3, 3, 40)]));
    assert_eq!(usage.usage(2), Some(25));
    assert_eq!(usage.usage(3), Some(0));
    assert_eq!(usage.usage(4), None);
    assert_eq!(usage.busy_permille(), Some(25));
}

#[test]
fn threads_count_for_their_program_and_can_exceed_one_core() {
    let mut usage = CpuUsage::new();
    sample(&mut usage, 0, &[(10, 10, 0), (11, 10, 0), (20, 0, 0)]);
    sample(
        &mut usage,
        2_000,
        &[(10, 10, 2_000), (11, 10, 1_500), (20, 0, 100)],
    );
    assert_eq!(usage.usage(10), Some(1_750));
    // The same program, asked for by one of its threads.
    assert_eq!(usage.usage(11), Some(1_750));
    // No thread group: the process itself.
    assert_eq!(usage.usage(20), Some(50));
    assert_eq!(usage.busy_permille(), Some(1_800));
}

#[test]
fn ended_new_and_reused_processes_never_make_a_negative_or_impossible_share() {
    let mut usage = CpuUsage::new();
    sample(&mut usage, 0, &[(10, 10, 5_000), (11, 10, 9_000)]);
    // The thread 11 ended, 12 started, and 10 was replaced by a process that
    // has executed less than its predecessor.
    sample(&mut usage, 1_000, &[(10, 10, 30), (12, 10, 400)]);
    assert_eq!(usage.usage(10), Some(400));
    // A process that appears with more time than the interval had.
    sample(&mut usage, 2_000, &[(13, 13, 60_000)]);
    assert_eq!(usage.usage(13), Some(1_000));
    assert_eq!(usage.usage(10), None);
}

#[test]
fn an_interval_too_short_for_the_counter_keeps_the_last_result() {
    let mut usage = CpuUsage::new();
    sample(&mut usage, 0, &[(2, 2, 0)]);
    sample(&mut usage, 1_000, &[(2, 2, 500)]);
    assert!(!sample(&mut usage, 1_100, &[(2, 2, 600)]));
    assert_eq!(usage.usage(2), Some(500));
    // The next usable interval starts where the last usable sample was.
    assert!(sample(&mut usage, 2_000, &[(2, 2, 600)]));
    assert_eq!(usage.usage(2), Some(100));
}

#[test]
fn a_sample_that_does_not_hold_everything_is_no_result() {
    let mut usage = CpuUsage::new();
    sample(&mut usage, 0, &[(2, 2, 0)]);
    sample(&mut usage, 1_000, &[(2, 2, 10)]);
    assert!(!usage.sample(2_000, [(2, 2, 20)].into_iter(), true));
    assert_eq!((usage.usage(2), usage.busy_permille()), (None, None));
    let all: Vec<_> = (1..=MAX_ROWS as u32).map(|pid| (pid, pid, 0)).collect();
    assert!(sample(&mut usage, 3_000, &all));
    assert!(sample(&mut usage, 4_000, &all));
    assert_eq!(usage.usage(MAX_ROWS as u32), Some(0));
}

#[test]
fn only_the_matched_leader_carries_a_group_share_into_a_process_list() {
    let mut cpu = CpuUsage::new();
    let start = [(2, 0, 1), (4103, 4103, 5), (4104, 4103, 3)];
    let end = [(2, 0, 1), (4103, 4103, 805), (4104, 4103, 603)];
    let read = |cpu: &CpuUsage, tick, items: &[(u32, u32, u64)]| {
        cpu.display_shares(tick, 1000, items.iter().copied())
    };
    assert!(sample(&mut cpu, 10, &start));
    assert_eq!(read(&cpu, 10, &start), None);
    assert!(sample(&mut cpu, 1010, &end));
    assert_eq!(
        &read(&cpu, 1012, &end).unwrap()[..3],
        &[Some(0), Some(1400), None]
    );
    assert_eq!(read(&cpu, 1009, &end), None);
    assert_eq!(read(&cpu, 2010, &end), None);
    assert_eq!(read(&cpu, 1012, &end[..2]), None);
    for invalid in [(8200, 4103, 603), (4104, 4104, 603), (4104, 4103, 602)] {
        let mut changed = end;
        changed[2] = invalid;
        assert!(read(&cpu, 1012, &changed).is_none());
    }
    assert!(sample(&mut cpu, 2010, &start));
    assert_eq!(read(&cpu, 2011, &start), None);
    assert!(sample(&mut cpu, 3010, &end));
    assert!(read(&cpu, 3010, &end).is_some());
    let mut replaced = end;
    replaced[2].0 += 1 << 12;
    assert!(sample(&mut cpu, 4010, &replaced));
    assert_eq!(read(&cpu, 4010, &replaced), None);
    assert!(sample(&mut cpu, 5010, &replaced));
    assert!(read(&cpu, 5010, &replaced).is_some());
    assert!(!cpu.sample(6010, replaced.iter().copied(), true));
    assert_eq!(read(&cpu, 6010, &replaced), None);
}

#[test]
fn no_zero_percentage_when_a_counter_is_missing_or_ambiguous() {
    let mut cpu = CpuUsage::new();
    let first = [(1, 0, 0), (2, 2, 11), (3, 2, 0), (4, 0, 10)];
    let second = [(1, 0, 0), (2, 2, 14), (3, 2, 9), (4, 0, 10)];
    sample(&mut cpu, 0, &first);
    sample(&mut cpu, 1000, &second);
    let read = cpu
        .display_shares(1010, 1000, second.iter().copied())
        .unwrap();
    assert_eq!(&read[..4], &[None, None, None, Some(0)]);
    let repeated = [(2, 2, 16), (2, 2, 16)];
    sample(&mut cpu, 2000, &repeated);
    sample(&mut cpu, 3000, &repeated);
    assert!(
        cpu.display_shares(3010, 1000, repeated.iter().copied())
            .is_none()
    );
}
