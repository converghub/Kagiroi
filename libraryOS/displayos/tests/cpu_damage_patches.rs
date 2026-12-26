//! Host oracle. Enumerate all assignments to two DMA requests,
//! independently of the driver's separating-line algorithm.
#[path = "../src/drivers/virtio/gpu/patches.rs"]
mod patches;
use patches::{Bounds as B, Step::*};
fn rect(x: u32, y: u32, w: u32, h: u32) -> B {
    B {
        lo: [x, y],
        hi: [x + w, y + h],
    }
}

fn hull(rs: &[B]) -> B {
    let bound = |axis| {
        (
            rs.iter().map(|r| r.lo[axis]).min().unwrap(),
            rs.iter().map(|r| r.hi[axis]).max().unwrap(),
        )
    };
    B {
        lo: [bound(0).0, bound(1).0],
        hi: [bound(0).1, bound(1).1],
    }
}
fn inside(a: B, b: B) -> bool {
    (0..2).all(|i| b.lo[i] <= a.lo[i] && a.hi[i] <= b.hi[i])
}
fn disjoint(a: B, b: B) -> bool {
    (0..2).any(|i| a.hi[i] <= b.lo[i] || b.hi[i] <= a.lo[i])
}
fn area(b: B) -> u128 {
    u128::from(b.hi[1] - b.lo[1]) * u128::from(b.hi[0] - b.lo[0])
}
fn compare(rs: &[B], fee: u64) {
    let original = hull(rs);
    let one = 4 * area(original);
    let mut least = one;
    for mask in 1..(1usize << (rs.len() - 1)) {
        let mut sides = [Vec::new(), Vec::new()];
        for (i, r) in rs.iter().enumerate() {
            sides[(mask >> i) & 1].push(*r);
        }
        let a = hull(&sides[0]);
        let b = hull(&sides[1]);
        if disjoint(a, b) {
            least = least.min(4 * (area(a) + area(b)) + u128::from(fee));
        }
    }
    if let Some([a, b]) = patches::cheaper(rs, fee) {
        assert!(least < one);
        assert_eq!(4 * (area(a) + area(b)) + u128::from(fee), least);
        assert_eq!(hull(&[a, b]), original);
        assert!(disjoint(a, b));
        assert!(rs.iter().all(|&r| inside(r, a) || inside(r, b)));
    } else {
        assert_eq!(one, least, "input {rs:?}");
    }
}

#[test]
fn every_ordered_triple_on_a_three_by_three_square() {
    let mut list = vec![];
    for x in 0..3 {
        for y in 0..3 {
            for w in 1..=3 - x {
                for h in 1..=3 - y {
                    list.push(rect(x, y, w, h));
                }
            }
        }
    }
    assert_eq!(list.len(), 36);
    for &a in &list {
        for &b in &list {
            for &c in &list {
                for fee in [0, 4, 9, 16] {
                    compare(&[a, b, c], fee);
                }
            }
        }
    }
}

#[test]
fn six_or_more_damage_inputs_uneven_sizes_duplicates_and_edges() {
    let mut seed = 7_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as u32
    };
    for case in 0..3000 {
        let rs: Vec<_> = (0..2 + case % 7)
            .map(|_| {
                rect(
                    next() % 1000,
                    next() % 600,
                    1 + next() % 250,
                    1 + next() % 100,
                )
            })
            .collect();
        compare(&rs, u64::from(next() % 500000));
    }
    let n = u32::MAX;
    compare(&[rect(0, 0, n / 3, n), rect(n - 1, 0, 1, n)], u64::MAX);
    compare(&[rect(0, 0, n, n), rect(0, 0, n, n)], 0);
    assert!(patches::cheaper(&[], 0).is_none());
    assert!(patches::cheaper(&[rect(0, 0, 1, 1)], 0).is_none());
    assert!(patches::cheaper(&[rect(0, 0, 1, 1), B::EMPTY], 0).is_none());
    assert!(
        patches::cheaper(
            &[
                B {
                    lo: [5, 5],
                    hi: [4, 6]
                },
                rect(0, 0, 1, 1)
            ],
            0
        )
        .is_none()
    );
    let equal = [rect(0, 0, 1, 1), rect(2, 0, 1, 1)];
    assert!(patches::cheaper(&equal, 4).is_none());
    assert!(patches::cheaper(&equal, 3).is_some());
}

#[test]
fn memo_and_status_keep_every_intervening_pixel_even_with_padding() {
    let inputs = [rect(310, 121, 16, 25), rect(753, 637, 56, 10)];
    let parts = patches::cheaper(&inputs, 128 * 1024).unwrap();
    assert_eq!(parts[0].bytes() + parts[1].bytes(), 3840);
    assert_eq!(hull(&inputs).bytes(), 1_049_896);
    let stride = 1296;
    let old: Vec<u32> = (0..stride * 720).map(|k| k as u32).collect();
    let mut current = old.clone();
    let update = |b: B, f: &mut dyn FnMut(usize)| {
        for y in b.lo[1]..b.hi[1] {
            for x in b.lo[0]..b.hi[0] {
                f(y as usize * stride + x as usize);
            }
        }
    };
    for r in inputs {
        update(r, &mut |k| current[k] ^= 0xff00);
    }
    let mut staging = old.clone();
    let mut output = old;
    assert!(patches::prepare(parts, |step, part| {
        update(part, &mut |k| match step {
            Stage => staging[k] = current[k],
            Transfer => output[k] = staging[k],
        });
        true
    }));
    assert_eq!(output, current);
    assert_eq!(staging, current);
}

#[test]
fn either_partial_copy_or_transfer_stops_before_the_flush_permit() {
    let ops = [(Stage, 0), (Stage, 1), (Transfer, 0), (Transfer, 1)];
    for fail in 0..=4 {
        let mut seen = vec![];
        let may_flush = patches::prepare([0, 1], |step, index| {
            seen.push((step, index));
            fail + 1 != seen.len()
        });
        assert_eq!(may_flush, fail == 4);
        assert_eq!(seen, &ops[..(fail + 1).min(4)]);
    }
}

#[test]
fn repeated_failure_keeps_the_whole_region_until_empty_damage_retries() {
    let parts = [rect(2, 2, 2, 4), rect(700, 615, 60, 15)];
    let full = hull(&parts);
    for stop in 0..4 {
        let mut steps = 0;
        let done = patches::prepare(parts, |_, _| {
            steps += 1;
            steps != stop + 1
        });
        assert!(!done);
        let mut deferred = patches::pending(true, true, full);
        for attempt in 1..=4 {
            let damage = deferred.take().unwrap(); // nothing new
            assert_eq!(full, damage);
            if attempt < 4 {
                deferred = patches::pending(true, true, damage);
            }
        }
        assert!(deferred.is_none());
        assert_eq!(patches::pending(true, false, full), None);
        assert_eq!(patches::pending(false, true, full), None);
    }
}

#[test]
fn changed_unreported_hud_or_shadow_pixel_forces_full_hull() {
    for pair in [
        [rect(5, 0, 7, 4), rect(0, 8, 6, 2)],
        [rect(0, 0, 2, 8), rect(8, 4, 4, 6)],
        [rect(1, 1, 2, 3), rect(3, 1, 4, 3)],
    ] {
        let full = hull(&pair);
        let mut visited = [0; 120];
        assert!(patches::gap_intact(full, pair, |y, start, end| {
            assert!(start < end && end <= 12);
            for x in start..end {
                visited[(y * 12 + x) as usize] += 1;
            }
            true
        }));
        for y in 0..10 {
            for x in 0..12 {
                let dot = rect(x, y, 1, 1);
                let omitted = inside(dot, full) && !pair.iter().any(|b| inside(dot, *b));
                assert_eq!(visited[(y * 12 + x) as usize], u8::from(omitted));
                assert_eq!(
                    patches::gap_intact(full, pair, |row, l, r| row != y || x < l || x >= r),
                    !omitted
                );
            }
        }
    }
    let old = rect(100, 12, 700, 550);
    assert_eq!(patches::normalize(100, 12, 700, 550, 1024, 768), old);
    assert_eq!(
        patches::normalize(100, 12, 700, 550, 640, 480),
        rect(0, 0, 640, 480)
    );
    assert_eq!(
        patches::normalize(u32::MAX, 0, 10, 10, 640, 480),
        rect(0, 0, 640, 480)
    );
}

#[test]
fn never_run_out_of_fences_between_the_two_commands_and_the_flush() {
    assert_eq!(patches::budget(0), Some(true));
    assert_eq!(patches::budget(u64::MAX - 3), Some(true));
    assert_eq!(patches::budget(u64::MAX - 2), Some(false));
    assert_eq!(patches::budget(u64::MAX - 1), None);
    assert_eq!(patches::budget(u64::MAX), None);
}
