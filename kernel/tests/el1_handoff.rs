#[path = "../src/arch/aarch64/live_entry.rs"]
mod live_entry;

use live_entry::{Sample, Slot, Table};
use std::cell::Cell;

const A: u64 = 0x40200000;
const B: u64 = 0x40600000;

#[test]
fn every_transfer_partition_covers_the_whole_bank_and_checks_both_sites() {
    let size = (B - A) as usize;
    for recipe in 0..=65536 {
        let valid = recipe & 255 <= 17 && recipe >> 8 <= 17;
        for backup in [false, true] {
            let value = live_entry::copy_granule(recipe, backup);
            assert_eq!(value.is_some(), valid);
            if let Some(chunk) = value {
                let selected = if backup { recipe >> 8 } else { recipe & 255 };
                assert_eq!(chunk == 0, selected == 0);
                if chunk != 0 {
                    assert!(chunk.is_power_of_two() && (64..=size).contains(&chunk));
                    assert_eq!(size % chunk, 0);
                    assert_eq!(chunk, 32 << selected);
                }
            }
        }
    }
    assert_eq!(live_entry::copy_granule(u64::MAX, true), None);
}

#[test]
fn cold_boot_keeps_the_code_generation_only_if_all_cores_agree() {
    for n in [1, 2, 65535] {
        assert_eq!(live_entry::cold_version([n; 4]), Some(n));
    }
    for readings in [[0; 4], [65536; 4], [4, 4, 1, 4]] {
        assert_eq!(live_entry::cold_version(readings), None);
    }
}

fn sample(base: u64, tick: u64) -> Sample {
    Sample {
        owner: [0, 4102, 0x50000000, 1, 1],
        marker: base,
        installed: base,
        tick,
        pc: base - 256,
        svc: true,
    }
}

fn step(s: &Slot, base: &Cell<u64>, n: u64) {
    let select = |table| {
        let new = if table == Table::Original { A } else { B };
        base.set(new);
        new
    };
    let current = base.get();
    s.observe(sample(current, n), [A, B], select);
    assert_eq!(current, base.get());
    s.returned(current + 0x900, 4102, 0, [A, B], false, select);
}

fn enter_second() -> (Slot, Cell<u64>) {
    let s = Slot::new();
    let bank = Cell::new(A);
    for i in 1..=64 {
        step(&s, &bank, i);
    }
    assert_eq!(bank.get(), B);
    (s, bank)
}

#[test]
fn only_successful_dispatches_publish_the_next_table() {
    let (s, bank) = enter_second();
    for i in 65..=128 {
        assert_eq!(bank.get(), B);
        step(&s, &bank, i);
    }
    assert_eq!(bank.get(), A);
    assert_eq!(s.get(0), 2);
    step(&s, &bank, 129);
    step(&s, &bank, 130);
    assert_eq!(s.get(0), 3);
    assert_eq!([s.get(22), s.get(23), s.get(24)], [64, 64, 2]);
    assert_eq!(
        [s.get(19), s.get(20), s.get(21)],
        [A + 0x900, B + 0x900, A + 0x900]
    );
    step(&s, &bank, 131);
    assert_eq!(s.get(1), 130);
}

#[test]
fn a_changed_process_or_mapping_restores_locally_and_cannot_complete() {
    for i in 0..5 {
        let (s, bank) = enter_second();
        let mut changed = sample(B, 65);
        changed.owner[i] += 1;
        s.observe(changed, [A, B], |t| {
            assert!(t == Table::Original);
            bank.set(A);
            A
        });
        assert_eq!(bank.get(), A);
        assert_eq!(s.get(0), 4);
        assert_eq!(s.get(27), A);
        assert_eq!(s.get(1), 64);
    }
}

#[test]
fn wrong_vector_bad_return_and_watchdog_all_preserve_the_original() {
    for fault in 0..7 {
        let (s, bank) = enter_second();
        let select = |t| {
            assert!(t == Table::Original);
            bank.set(A);
            A
        };
        let mut v = sample(B, 65);
        match fault {
            0 => v.marker = A,
            1 => v.installed = A,
            2 => v.tick = 64,
            3 => v.svc = false,
            4 => v.pc = 0,
            5 => {
                s.timeout(70, 10, select);
                assert_eq!(bank.get(), B);
                s.timeout(74, 10, select);
            }
            _ => {}
        }
        s.observe(v, [A, B], select);
        if fault == 6 {
            s.returned(B + 0x900, 4102, 1, [A, B], false, select);
        }
        assert_eq!(bank.get(), A);
        assert_eq!(s.get(0), 4);
        assert_eq!(s.get(27), A);
    }
}

#[test]
fn bad_geometry_and_bad_readback_are_never_success() {
    for invalid in [[A, A], [A, B + 4], [0, B]] {
        let s = Slot::new();
        s.observe(sample(A, 1), invalid, |_| {
            panic!("unverified table selected")
        });
        assert_eq!(s.get(0), 4);
    }
    let s = Slot::new();
    for i in 1..=64 {
        s.observe(sample(A, i), [A, B], |_| unreachable!());
        s.returned(A + 0x900, 4102, 0, [A, B], false, |_| A);
    }
    assert_eq!(s.get(0), 4);
    assert_eq!(s.get(27), A);
}

#[test]
fn failed_dispatch_is_not_replayed_or_counted_as_normal_completion() {
    let (s, bank) = enter_second();
    for i in 65..=72 {
        step(&s, &bank, i);
    }
    s.observe(sample(B, 73), [A, B], |_| unreachable!());
    s.returned(B + 0x900, 4102, (-22i64) as u64, [A, B], false, |t| {
        assert!(t == Table::Original);
        bank.set(A);
        A
    });
    assert_eq!(bank.get(), A);
    assert_eq!(s.get(1), 72);
    assert_eq!(s.get(28) as i64, -22);
    step(&s, &bank, 74);
    assert_eq!(s.get(0), 2);
    step(&s, &bank, 75);
    assert_eq!(s.get(0), 5);
    assert_eq!([s.get(22), s.get(23), s.get(24)], [64, 8, 2]);
    assert_eq!(s.get(29), B + 0x900);
}

#[test]
fn swap_is_an_involution_and_only_active_virtual_blocks_execute() {
    for second in [true, false] {
        for i in 0..4 {
            let old = live_entry::descriptor(!second, i ^ 2);
            let new = live_entry::descriptor(second, i);
            assert_eq!(new, old ^ (1 << 53));
            assert_ne!(new & (1 << 54), 0);
            assert_eq!(new & (1 << 53) != 0, i >= 2);
            assert_eq!(new & 0xfff, 0x701);
        }
    }
}

#[test]
fn irreversible_retirement_requires_the_full_trial_and_stays_on_b() {
    for success in [true, false] {
        let (s, bank) = enter_second();
        for i in 65..128 {
            step(&s, &bank, i);
        }
        s.observe(sample(B, 128), [A, B], |_| unreachable!());
        s.returned(B + 0x900, 4102, 0, [A, B], true, |t| {
            assert!(t == Table::Retire);
            if success { B } else { 0 }
        });
        assert_eq!(s.get(30), u64::from(success));
        step(&s, &bank, 129);
        step(&s, &bank, 130);
        assert_eq!(s.get(0), if success { 3 } else { 4 });
        assert_eq!(s.get(24), if success { 2 } else { 0 });
        assert_eq!(bank.get(), B);
    }
}

#[test]
fn only_a_completed_and_healthy_return_reports_the_exact_counter_pair() {
    let mut page = [0; 31];
    for (slot, value) in [
        (0, 2),
        (1, 31),
        (5, 710),
        (6, 711),
        (7, 700),
        (8, 32),
        (9, 1),
        (12, 424039),
        (13, 424040),
        (30, 32),
    ] {
        page[slot] = value;
    }
    let sample = |s, row: &[u64; 31]| live_entry::rollback_sample(|| s, |i| row[i]);
    assert_eq!(sample(5, &page), Some([31, 32, 424039, 424040]));
    for state in [0, 1, 2, 3, 4, 6, u64::MAX] {
        assert_eq!(sample(state, &page), None);
    }
    for (slot, value) in [
        (0, 1),
        (1, 0),
        (1, 32),
        (5, 0),
        (6, 709),
        (7, 0),
        (8, 65536),
        (9, 0),
        (13, 424039),
        (30, 33),
    ] {
        let mut wrong = page;
        wrong[slot] = value;
        assert_eq!(sample(5, &wrong), None);
    }
    let state = Cell::new(5);
    assert_eq!(
        live_entry::rollback_sample(|| state.replace(2), |i| page[i]),
        None
    );
    let epoch = Cell::new(2);
    assert_eq!(
        live_entry::rollback_sample(|| 5, |i| if i == 0 { epoch.replace(4) } else { page[i] }),
        None
    );
}
